//! What the MediaTek MT7921/MT7922/MT7925 driver needs that does not touch
//! the card: the register map of BAR 0, the two firmware files (the ROM
//! patch and the RAM code) taken apart, the descriptors of the DMA rings,
//! the messages to the card's MCU and the frames it hands back.
//!
//! The MT7921 family speaks "connac2": its own command set, 36-byte event
//! headers, the connac2 transmit and receive descriptors. The MT7925 speaks
//! "connac3": unified commands only, 44-byte event headers, the connac3
//! descriptors, another register map; what differs is in [`c3`] or behind
//! a `c3` argument.
//!
//! The layouts come from the Linux mt76 driver (mt7921/, mt7925/,
//! mt792x_*.c, mt76_connac*.c, mt76_connac2_mac.h, mt76_connac3_mac.h),
//! Copyright (C) 2016-2024 MediaTek Inc., Felix Fietkau, Lorenzo Bianconi,
//! Sean Wang, Deren Wu and others, licensed ISC; written again in Rust, no
//! code copied.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

// ---------------------------------------------------------------------
// Registers

/// The window through which the rest of the chip's address space is seen
/// (the "L1 remap"): the high half of the address goes to `L1_REMAP`, the
/// low half is the offset in the window at `L1_WINDOW`.
pub const L1_REMAP: u32 = 0xfe24c;
pub const L1_WINDOW: u32 = 0x40000;

/// Where a chip address is in BAR 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// At this offset of the BAR.
    Bar(u32),
    /// Through the L1 window: base (the high 16 bits), then the offset in
    /// the window.
    Window(u16, u16),
}

/// The fixed part of the map: chip address, BAR offset, size.
static FIXED_MAP: [(u32, u32, u32); 44] = [
    (0x820d0000, 0x30000, 0x10000),
    (0x820ed000, 0x24800, 0x800),
    (0x820e4000, 0x21000, 0x400),
    (0x820e7000, 0x21e00, 0x200),
    (0x820eb000, 0x24200, 0x400),
    (0x820e2000, 0x20800, 0x400),
    (0x820e3000, 0x20c00, 0x400),
    (0x820e5000, 0x21400, 0x800),
    (0x00400000, 0x80000, 0x10000),
    (0x00410000, 0x90000, 0x10000),
    (0x40000000, 0x70000, 0x10000),
    (0x54000000, 0x02000, 0x1000),
    (0x55000000, 0x03000, 0x1000),
    (0x58000000, 0x06000, 0x1000),
    (0x59000000, 0x07000, 0x1000),
    (0x7c000000, 0xf0000, 0x10000),
    (0x7c020000, 0xd0000, 0x10000),
    (0x7c060000, 0xe0000, 0x10000),
    (0x80020000, 0xb0000, 0x10000),
    (0x81020000, 0xc0000, 0x10000),
    (0x820c0000, 0x08000, 0x4000),
    (0x820c8000, 0x0c000, 0x2000),
    (0x820cc000, 0x0e000, 0x1000),
    (0x820cd000, 0x0f000, 0x1000),
    (0x74030000, 0x10000, 0x10000),
    (0x820ce000, 0x21c00, 0x200),
    (0x820cf000, 0x22000, 0x1000),
    (0x820e0000, 0x20000, 0x400),
    (0x820e1000, 0x20400, 0x200),
    (0x820e9000, 0x23400, 0x200),
    (0x820ea000, 0x24000, 0x200),
    (0x820ec000, 0x24600, 0x200),
    (0x820f0000, 0xa0000, 0x400),
    (0x820f1000, 0xa0600, 0x200),
    (0x820f2000, 0xa0800, 0x400),
    (0x820f3000, 0xa0c00, 0x400),
    (0x820f4000, 0xa1000, 0x400),
    (0x820f5000, 0xa1400, 0x800),
    (0x820f7000, 0xa1e00, 0x200),
    (0x820f9000, 0xa3400, 0x200),
    (0x820fa000, 0xa4000, 0x200),
    (0x820fb000, 0xa4200, 0x400),
    (0x820fc000, 0xa4600, 0x200),
    (0x820fd000, 0xa4800, 0x800),
];

/// The MT7925's fixed map (its BAR is 2 MiB, the map is another).
static FIXED_MAP_7925: [(u32, u32, u32); 51] = [
    (0x830c0000, 0x00000, 0x1000),
    (0x54000000, 0x02000, 0x1000),
    (0x55000000, 0x03000, 0x1000),
    (0x56000000, 0x04000, 0x1000),
    (0x57000000, 0x05000, 0x1000),
    (0x58000000, 0x06000, 0x1000),
    (0x59000000, 0x07000, 0x1000),
    (0x820c0000, 0x08000, 0x4000),
    (0x820c8000, 0x0c000, 0x2000),
    (0x820cc000, 0x0e000, 0x2000),
    (0x74030000, 0x10000, 0x1000),
    (0x820e0000, 0x20000, 0x0400),
    (0x820e1000, 0x20400, 0x0200),
    (0x820e2000, 0x20800, 0x0400),
    (0x820e3000, 0x20c00, 0x0400),
    (0x820e4000, 0x21000, 0x0400),
    (0x820e5000, 0x21400, 0x0800),
    (0x820ce000, 0x21c00, 0x0200),
    (0x820e7000, 0x21e00, 0x0200),
    (0x820cf000, 0x22000, 0x1000),
    (0x820e9000, 0x23400, 0x0200),
    (0x820ea000, 0x24000, 0x0200),
    (0x820eb000, 0x24200, 0x0400),
    (0x820ec000, 0x24600, 0x0200),
    (0x820ed000, 0x24800, 0x0800),
    (0x820ca000, 0x26000, 0x2000),
    (0x820d0000, 0x30000, 0x10000),
    (0x40000000, 0x70000, 0x10000),
    (0x00400000, 0x80000, 0x10000),
    (0x00410000, 0x90000, 0x10000),
    (0x820f0000, 0xa0000, 0x0400),
    (0x820f1000, 0xa0600, 0x0200),
    (0x820f2000, 0xa0800, 0x0400),
    (0x820f3000, 0xa0c00, 0x0400),
    (0x820f4000, 0xa1000, 0x0400),
    (0x820f5000, 0xa1400, 0x0800),
    (0x820f7000, 0xa1e00, 0x0200),
    (0x820f9000, 0xa3400, 0x0200),
    (0x820fa000, 0xa4000, 0x0200),
    (0x820fb000, 0xa4200, 0x0400),
    (0x820fc000, 0xa4600, 0x0200),
    (0x820fd000, 0xa4800, 0x0800),
    (0x820c4000, 0xa8000, 0x4000),
    (0x820b0000, 0xae000, 0x1000),
    (0x80020000, 0xb0000, 0x10000),
    (0x81020000, 0xc0000, 0x10000),
    (0x7c020000, 0xd0000, 0x10000),
    (0x7c060000, 0xe0000, 0x10000),
    (0x7c000000, 0xf0000, 0x10000),
    (0x70020000, 0x1f0000, 0x10000),
    (0x7c500000, 0x60000, 0x2000000),
];

/// The MT7925's L1 window: the high half of the address goes to bits
/// 31:16 of `L1_REMAP_7925`, the low half is the offset in the window.
pub const L1_REMAP_7925: u32 = 0x155024;
pub const L1_WINDOW_7925: u32 = 0x130000;

fn in_l1(addr: u32) -> bool {
    (0x18000000..0x18c00000).contains(&addr) || (0x70000000..0x78000000).contains(&addr) || (0x7c000000..0x7c400000).contains(&addr)
}

/// Where `addr` is: the BAR's own registers (below 1 MiB), the fixed
/// map, or the L1 window for the ranges it serves. `None` for the rest
/// (the driver uses none of it).
pub fn locate(addr: u32) -> Option<Where> {
    if addr < 0x100000 {
        return Some(Where::Bar(addr));
    }
    for &(phys, maps, size) in FIXED_MAP.iter() {
        if addr >= phys && addr - phys <= size {
            return Some(Where::Bar(maps + (addr - phys)));
        }
    }
    if in_l1(addr) {
        return Some(Where::Window((addr >> 16) as u16, addr as u16));
    }
    None
}

/// The same for the MT7925: its own registers below 2 MiB, its own fixed
/// map, the same L1 ranges (through another window).
pub fn locate_7925(addr: u32) -> Option<Where> {
    if addr < 0x200000 {
        return Some(Where::Bar(addr));
    }
    for &(phys, maps, size) in FIXED_MAP_7925.iter() {
        if addr >= phys && addr - phys <= size {
            return Some(Where::Bar(maps + (addr - phys)));
        }
    }
    if in_l1(addr) {
        return Some(Where::Window((addr >> 16) as u16, addr as u16));
    }
    None
}

/// [`locate`] or [`locate_7925`].
pub fn locate_for(c3: bool, addr: u32) -> Option<Where> {
    if c3 { locate_7925(addr) } else { locate(addr) }
}

/// Registers, by chip address (see [`locate`]).
pub mod reg {
    pub const WFDMA0: u32 = 0xd4000;
    pub const HOST_INT_STA: u32 = WFDMA0 + 0x200;
    pub const HOST_INT_ENA: u32 = WFDMA0 + 0x204;
    pub const GLO_CFG: u32 = WFDMA0 + 0x208;
    pub const RST_DTX_PTR: u32 = WFDMA0 + 0x20c;
    pub const GLO_CFG_EXT0: u32 = WFDMA0 + 0x2b0;
    pub const PRI_DLY_INT_CFG0: u32 = WFDMA0 + 0x2f0;
    pub const RST: u32 = WFDMA0 + 0x100;
    pub const MCU_CMD: u32 = WFDMA0 + 0x1f0;
    pub const MCU2HOST_SW_INT_ENA: u32 = WFDMA0 + 0x1f4;
    pub const TX_RING_BASE: u32 = WFDMA0 + 0x300;
    pub const RX_EVENT_RING: u32 = WFDMA0 + 0x500;
    pub const RX_DATA_RING: u32 = WFDMA0 + 0x520;
    pub const RX_WA_RING: u32 = WFDMA0 + 0x540;
    pub const RX_PREFETCH: u32 = WFDMA0 + 0x680;
    pub const TX_PREFETCH: u32 = WFDMA0 + 0x600;
    pub const PCIE_MAC_INT_ENABLE: u32 = 0x10188;
    pub const PCIE_MAC_PM: u32 = 0x10194;
    pub const WFDMA_DUMMY_CR: u32 = 0x54000120;
    pub const DMASHDL_SW_CONTROL: u32 = 0x7c026004;
    pub const CONN_ON_LPCTL: u32 = 0x7c060010;
    pub const CONN_ON_MISC: u32 = 0x7c0600f0;
    pub const TOP_LPCR_HOST_BAND0: u32 = 0x70010010;
    pub const HW_BOUND: u32 = 0x70010020;
    pub const HW_CHIPID: u32 = 0x70010200;
    pub const HW_REV: u32 = 0x70010204;
    pub const WFSYS_RST_7921: u32 = 0x18000140;
    pub const WFSYS_RST_7922: u32 = 0x7c000140;
    pub const SWDEF_MODE: u32 = 0x41f23c;
    pub const MDP_DCR0: u32 = 0x820cd000;
    pub const MDP_DCR1: u32 = 0x820cd004;
    pub const WTBL_UPDATE: u32 = 0x820d4230;
    pub const DMA_DCR0: u32 = 0x820e7000;
    pub const WTBLOFF_RSCR: u32 = 0x820e9008;

    // GLO_CFG
    pub const TX_DMA_EN: u32 = 1 << 0;
    pub const TX_DMA_BUSY: u32 = 1 << 1;
    pub const RX_DMA_EN: u32 = 1 << 2;
    pub const RX_DMA_BUSY: u32 = 1 << 3;
    pub const TX_WB_DDONE: u32 = 1 << 6;
    pub const FIFO_LITTLE_ENDIAN: u32 = 1 << 12;
    pub const CSR_DISP_BASE_PTR_CHAIN_EN: u32 = 1 << 15;
    pub const OMIT_RX_INFO_PFET2: u32 = 1 << 21;
    pub const OMIT_RX_INFO: u32 = 1 << 27;
    pub const OMIT_TX_INFO: u32 = 1 << 28;
    pub const CLK_GAT_DIS: u32 = 1 << 30;
    pub const DMA_SIZE_3: u32 = 3 << 4;
    pub const FIFO_DIS_CHECK: u32 = 1 << 11;
    pub const RX_WB_DDONE: u32 = 1 << 13;

    // Interrupts (HOST_INT_STA / HOST_INT_ENA).
    pub const INT_RX_DONE_WM: u32 = 1 << 0;
    pub const INT_RX_DONE_DATA: u32 = 1 << 2;
    pub const INT_TX_DONE_BAND0: u32 = 1 << 4;
    pub const INT_RX_DONE_WM2: u32 = 1 << 22;
    pub const INT_TX_DONE_FWDL: u32 = 1 << 26;
    pub const INT_TX_DONE_MCU_WM: u32 = 1 << 27;
    pub const INT_MCU_CMD: u32 = 1 << 29;
    pub const INT_ALL: u32 =
        INT_RX_DONE_WM | INT_RX_DONE_DATA | INT_TX_DONE_BAND0 | INT_RX_DONE_WM2 | INT_TX_DONE_FWDL | INT_TX_DONE_MCU_WM | INT_MCU_CMD;

    // The MT7925's own.
    /// Interrupt enable (set) and disable (clear) registers.
    pub const HOST_INT_ENA_7925: u32 = WFDMA0 + 0x228;
    pub const HOST_INT_DIS_7925: u32 = WFDMA0 + 0x22c;
    pub const RST_DRX_PTR: u32 = WFDMA0 + 0x280;
    pub const INT_RX_PRI: u32 = WFDMA0 + 0x298;
    pub const INT_TX_PRI: u32 = WFDMA0 + 0x29c;
    pub const UWFDMA0_GLO_CFG_EXT1: u32 = 0x7c0242b4;
    pub const HW_EMI_CTL: u32 = 0x18011100;
    pub const MDP_DCR0_7925: u32 = 0x820cc800;
    pub const MDP_DCR1_7925: u32 = 0x820cc804;
    pub const WTBL_UPDATE_7925: u32 = 0x820d4380;
    /// The fixed rate table: control, then the two data words.
    pub const WTBL_ITCR: u32 = 0x820d43b0;
    pub const WTBL_ITDR0: u32 = 0x820d43b8;
    pub const WTBL_ITDR1: u32 = 0x820d43bc;
    pub const INT_RX_DONE_WM2_7925: u32 = 1 << 1;
    pub const INT_TX_DONE_MCU_WM_7925: u32 = (1 << 25) | (1 << 27);
    pub const INT_ALL_7925: u32 = INT_RX_DONE_WM
        | INT_RX_DONE_WM2_7925
        | INT_RX_DONE_DATA
        | INT_TX_DONE_BAND0
        | INT_TX_DONE_MCU_WM_7925
        | INT_TX_DONE_FWDL
        | INT_MCU_CMD;
}

// ---------------------------------------------------------------------
// Chips and firmware files

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    Mt7921,
    Mt7922,
    Mt7920,
    Mt7925,
}

impl Chip {
    /// From the chip id register (and, for the MT7921, the strapping that
    /// tells the MT7920 apart).
    pub fn from_id(id: u32, bound: u32) -> Option<Chip> {
        match id & 0xffff {
            0x7961 if bound & (1 << 7) != 0 => Some(Chip::Mt7920),
            0x7961 => Some(Chip::Mt7921),
            0x7922 => Some(Chip::Mt7922),
            0x7920 => Some(Chip::Mt7920),
            0x7925 => Some(Chip::Mt7925),
            _ => None,
        }
    }

    /// Whether the PCI device id is an MT7925's: the register map must be
    /// known before the chip id can be read.
    pub fn connac3_device(device: u16) -> bool {
        matches!(device, 0x7925 | 0x0717)
    }

    /// Whether the chip speaks connac3 (the MT7925).
    pub fn c3(self) -> bool {
        self == Chip::Mt7925
    }

    pub fn name(self) -> &'static str {
        match self {
            Chip::Mt7921 => "MT7921",
            Chip::Mt7922 => "MT7922",
            Chip::Mt7920 => "MT7920",
            Chip::Mt7925 => "MT7925",
        }
    }

    /// The ROM patch and the RAM code, under `system/firmware`.
    pub fn firmware(self) -> (&'static str, &'static str) {
        match self {
            Chip::Mt7921 => ("mediatek/WIFI_MT7961_patch_mcu_1_2_hdr.bin", "mediatek/WIFI_RAM_CODE_MT7961_1.bin"),
            Chip::Mt7922 => ("mediatek/WIFI_MT7922_patch_mcu_1_1_hdr.bin", "mediatek/WIFI_RAM_CODE_MT7922_1.bin"),
            Chip::Mt7920 => ("mediatek/WIFI_MT7961_patch_mcu_1a_2_hdr.bin", "mediatek/WIFI_RAM_CODE_MT7961_1a.bin"),
            Chip::Mt7925 => ("mediatek/mt7925/WIFI_MT7925_PATCH_MCU_1_1_hdr.bin", "mediatek/mt7925/WIFI_RAM_CODE_MT7925_1_1.bin"),
        }
    }

    pub fn wfsys_reset(self) -> u32 {
        if matches!(self, Chip::Mt7922 | Chip::Mt7925) { reg::WFSYS_RST_7922 } else { reg::WFSYS_RST_7921 }
    }
}

// Download modes.
pub const DL_ENCRYPT: u32 = 1 << 0;
pub const DL_RESET_IV: u32 = 1 << 3;
pub const DL_ENCRY_MODE_SEL: u32 = 1 << 6;
pub const DL_NEED_RSP: u32 = 1 << 31;

/// One piece of a firmware file to copy to the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// Where it goes in the card.
    pub addr: u32,
    /// Where it is in the file, and its length.
    pub offset: usize,
    pub len: usize,
    pub mode: u32,
}

fn be32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn le32(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn le16(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

fn text(d: &[u8]) -> String {
    d.iter().take_while(|&&b| b != 0).map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '?' }).collect()
}

/// The ROM patch: a 96-byte header, then 64-byte section records.
#[derive(Debug)]
pub struct Patch {
    pub build: String,
    pub sections: Vec<Piece>,
}

pub fn parse_patch(d: &[u8]) -> Result<Patch, &'static str> {
    if d.len() < 96 {
        return Err("patch shorter than its header");
    }
    let n = be32(d, 44) as usize;
    if n == 0 || n > 16 || 96 + n * 64 > d.len() {
        return Err("patch: bad region count");
    }
    let mut sections = Vec::new();
    for i in 0..n {
        let s = 96 + i * 64;
        if be32(d, s) & 0xffff != 2 {
            return Err("patch: section of unknown type");
        }
        let offset = be32(d, s + 4) as usize;
        let addr = be32(d, s + 12);
        let len = be32(d, s + 16) as usize;
        let key = be32(d, s + 20);
        if offset.checked_add(len).is_none_or(|e| e > d.len()) {
            return Err("patch: section beyond the end of the file");
        }
        let mut mode = DL_NEED_RSP;
        if key != 0xffff_ffff {
            match key >> 24 {
                1 => mode |= DL_ENCRYPT | ((key & 0xff) << 1 & 6) | DL_RESET_IV,
                2 => mode |= DL_ENCRYPT | DL_ENCRY_MODE_SEL | DL_RESET_IV,
                _ => {}
            }
        }
        sections.push(Piece { addr, offset, len, mode });
    }
    Ok(Patch { build: text(&d[..16]), sections })
}

/// The RAM code: the regions' data from the start of the file, then 40-byte
/// region records, then a 36-byte trailer.
#[derive(Debug)]
pub struct Ram {
    pub version: String,
    pub build: String,
    pub regions: Vec<Piece>,
    /// The address the firmware starts at, if one region says so.
    pub start: Option<u32>,
}

const FEATURE_ENCRYPT: u8 = 1 << 0;
const FEATURE_KEY_IDX: u8 = 3 << 1;
const FEATURE_ENCRY_MODE: u8 = 1 << 4;
const FEATURE_OVERRIDE_ADDR: u8 = 1 << 5;
const FEATURE_NON_DL: u8 = 1 << 6;

pub fn parse_ram(d: &[u8]) -> Result<Ram, &'static str> {
    if d.len() < 36 {
        return Err("RAM code shorter than its trailer");
    }
    let t = d.len() - 36;
    let n = d[t + 2] as usize;
    if n == 0 || t < n * 40 {
        return Err("RAM code: bad region count");
    }
    let first = t - n * 40;
    let mut regions = Vec::new();
    let mut start = None;
    let mut offset = 0usize;
    for i in 0..n {
        let r = first + i * 40;
        let addr = le32(d, r + 16);
        let len = le32(d, r + 20) as usize;
        let fs = d[r + 24];
        if fs & FEATURE_NON_DL == 0 {
            if offset + len > first {
                return Err("RAM code: region beyond its data");
            }
            if fs & FEATURE_OVERRIDE_ADDR != 0 {
                start = Some(addr);
            }
            let mut mode = DL_NEED_RSP | ((((fs & FEATURE_KEY_IDX) >> 1) as u32) << 1);
            if fs & FEATURE_ENCRYPT != 0 {
                mode |= DL_ENCRYPT | DL_RESET_IV;
            }
            if fs & FEATURE_ENCRY_MODE != 0 {
                mode |= DL_ENCRY_MODE_SEL;
            }
            regions.push(Piece { addr, offset, len, mode });
        }
        offset += len;
    }
    Ok(Ram { version: text(&d[t + 7..t + 17]), build: text(&d[t + 17..t + 32]), regions, start })
}

// ---------------------------------------------------------------------
// DMA descriptors

/// The control word of a ring descriptor.
pub const DESC_LEN0_SHIFT: u32 = 16;
pub const DESC_LEN0_MASK: u32 = 0x3fff;
pub const DESC_LAST_SEC0: u32 = 1 << 30;
pub const DESC_DONE: u32 = 1 << 31;

// ---------------------------------------------------------------------
// MCU messages

/// How a command is addressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    /// A plain command (the firmware download ones).
    Plain(u8),
    /// A "CE" command; `true` for a query.
    Ce(u8, bool),
    /// An extended command (id 0xed, the real id in ext_cid).
    Ext(u8),
    /// A "unified" command (its own, smaller header).
    Uni(u16),
}

pub mod cmd {
    use super::Cmd;
    pub const TARGET_ADDRESS_LEN_REQ: Cmd = Cmd::Plain(0x01);
    pub const FW_START_REQ: Cmd = Cmd::Plain(0x02);
    pub const PATCH_START_REQ: Cmd = Cmd::Plain(0x05);
    pub const PATCH_FINISH_REQ: Cmd = Cmd::Plain(0x07);
    pub const PATCH_SEM_CONTROL: Cmd = Cmd::Plain(0x10);
    pub const FW_SCATTER: Cmd = Cmd::Plain(0xee);
    pub const SET_RX_FILTER: Cmd = Cmd::Ce(0x0a, false);
    pub const SET_CHAN_DOMAIN: Cmd = Cmd::Ce(0x0f, false);
    pub const GET_NIC_CAPAB: Cmd = Cmd::Ce(0x8a, false);
    pub const RADIO_ON_OFF_CTRL: Cmd = Cmd::Ext(0x05);
    pub const CHANNEL_SWITCH: Cmd = Cmd::Ext(0x08);
    pub const EFUSE_BUFFER_MODE: Cmd = Cmd::Ext(0x21);
    pub const MAC_INIT_CTRL: Cmd = Cmd::Ext(0x46);
    pub const SET_RX_PATH: Cmd = Cmd::Ext(0x4e);
    pub const DEV_INFO_UPDATE: Cmd = Cmd::Uni(1);
    pub const BSS_INFO_UPDATE: Cmd = Cmd::Uni(2);
    pub const STA_REC_UPDATE: Cmd = Cmd::Uni(3);
}

/// The MCU's packet id.
const MCU_PKT_ID: u8 = 0xa0;

/// A message to the MCU: the header for `c`, then `payload`. The firmware
/// download chunks (`FW_SCATTER`) go without one. `c3` for the MT7925,
/// whose first header words have the connac3 layout.
pub fn mcu_message(c: Cmd, seq: u8, payload: &[u8], c3: bool) -> Vec<u8> {
    if c == cmd::FW_SCATTER {
        return payload.to_vec();
    }
    let hdr = if matches!(c, Cmd::Uni(_)) { 48 } else { 64 };
    let total = hdr + payload.len();
    let mut m = alloc::vec![0u8; total];
    // TXD0: length, packet format "command", queue "MCU port RX Q0".
    let txd0 = total as u32 | (2 << 23) | (0x20 << 25);
    // TXD1: header format "command" (connac2: bits 17:16, with the long
    // format bit; connac3: bits 15:14).
    let txd1 = if c3 { 1u32 << 14 } else { (1u32 << 31) | (1 << 16) };
    m[0..4].copy_from_slice(&txd0.to_le_bytes());
    m[4..8].copy_from_slice(&txd1.to_le_bytes());
    m[32..34].copy_from_slice(&((total - 32) as u16).to_le_bytes());
    match c {
        Cmd::Uni(id) => {
            m[34..36].copy_from_slice(&id.to_le_bytes());
            m[37] = MCU_PKT_ID;
            m[39] = seq;
            // s2d_index 0 (host to N9), option: ack, unified, set.
            m[43] = 7;
        }
        _ => {
            // pq_id: port MCU, queue RX Q0.
            m[34..36].copy_from_slice(&0x8000u16.to_le_bytes());
            let (id, ext, set_query) = match c {
                Cmd::Plain(id) => (id, 0, 3),
                Cmd::Ce(id, query) => (id, 0, if query { 0 } else { 1 }),
                Cmd::Ext(ext) => (0xed, ext, 1),
                Cmd::Uni(_) => unreachable!(),
            };
            m[36] = id;
            m[37] = MCU_PKT_ID;
            m[38] = set_query;
            m[39] = seq;
            m[41] = ext;
            m[43] = (ext != 0) as u8;
        }
    }
    m[hdr..].copy_from_slice(payload);
    m
}

/// What a received packet is (bits 31:27 of its first word).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packet {
    /// A received frame.
    Frame,
    /// Sent frames the card is done with.
    TxFree,
    /// A message from the MCU.
    Event,
    Other(u8),
}

pub fn packet_kind(d: &[u8]) -> Packet {
    if d.len() < 4 {
        return Packet::Other(0xff);
    }
    let w = le32(d, 0);
    match (w >> 27) as u8 {
        2 | 8 => Packet::Frame,
        6 => Packet::TxFree,
        7 if (w >> 16) & 0xf == 1 => Packet::Frame,
        7 => Packet::Event,
        k => Packet::Other(k),
    }
}

/// An MCU event's header fields (36 bytes; 44 on the MT7925, whose
/// receive descriptor is 8 bytes longer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub eid: u8,
    pub seq: u8,
    pub ext_eid: u8,
    /// Bit 2: an event the firmware sends on its own.
    pub option: u8,
}

pub const EVENT_HDR: usize = 36;
pub const EVENT_HDR_7925: usize = 44;

/// Where an event's payload starts.
pub fn event_hdr(c3: bool) -> usize {
    if c3 { EVENT_HDR_7925 } else { EVENT_HDR }
}

pub fn event(d: &[u8], c3: bool) -> Option<Event> {
    let h = event_hdr(c3);
    if d.len() < h {
        return None;
    }
    Some(Event { eid: d[h - 8], seq: d[h - 7], option: d[h - 6], ext_eid: d[h - 4] })
}

/// How a response to `c` (already matched on its sequence number) says
/// how the command went: `Ok(())`, `Err(status)`, or `None` if it is
/// another command's (the device, BSS and station updates carry their id
/// and status back; other unified commands are answered by any event with
/// the sequence number).
pub fn response_status(c: Cmd, d: &[u8], c3: bool) -> Option<Result<(), u32>> {
    let h = event_hdr(c3);
    match c {
        cmd::PATCH_FINISH_REQ => Some(match d.get(h - 4) {
            Some(0) => Ok(()),
            Some(&s) => Err(s as u32),
            None => Err(u32::MAX),
        }),
        Cmd::Uni(id @ 1..=3) => {
            if d.len() < h + 8 {
                return Some(Err(u32::MAX));
            }
            if d[h] as u16 != id {
                return None;
            }
            let s = le32(d, h + 4);
            Some(if s == 0 { Ok(()) } else { Err(s) })
        }
        _ => Some(Ok(())),
    }
}

/// The byte PATCH_SEM_CONTROL answers with.
pub fn sem_status(d: &[u8], c3: bool) -> u8 {
    d.get(event_hdr(c3) - 4).copied().unwrap_or(0xff)
}

pub const SEM_GET: u32 = 1;
pub const SEM_RELEASE: u32 = 0;
pub const SEM_ALREADY: u8 = 1;
pub const SEM_TAKEN: u8 = 2;
pub const SEM_RELEASED: u8 = 3;

/// The command that announces a download to `addr`.
pub fn download_cmd(addr: u32) -> Cmd {
    if matches!(addr, 0x200000 | 0x900000 | 0xe0002800) { cmd::PATCH_START_REQ } else { cmd::TARGET_ADDRESS_LEN_REQ }
}

/// Little helper to build payloads.
#[derive(Default)]
pub struct Buf(pub Vec<u8>);

impl Buf {
    pub fn u8(mut self, v: u8) -> Buf {
        self.0.push(v);
        self
    }
    pub fn u16(mut self, v: u16) -> Buf {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u32(mut self, v: u32) -> Buf {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn bytes(mut self, v: &[u8]) -> Buf {
        self.0.extend_from_slice(v);
        self
    }
    pub fn zero(mut self, n: usize) -> Buf {
        self.0.resize(self.0.len() + n, 0);
        self
    }
}

pub fn u32s(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The first channel numbers of 5 GHz.
pub fn band(ch: u8) -> u8 {
    if ch > 14 { 1 } else { 0 }
}

/// CHANNEL_SWITCH and SET_RX_PATH: 20 MHz on `ch`, two antennas.
pub fn chan_info(ch: u8, rx_path: bool) -> Vec<u8> {
    let antennas = 3u8;
    Buf::default()
        .u8(ch) // control channel
        .u8(ch) // centre channel
        .u8(0) // 20 MHz
        .u8(antennas.count_ones() as u8)
        .u8(if rx_path { antennas } else { antennas.count_ones() as u8 })
        .u8(0) // switch reason: normal
        .u8(0) // band index
        .u8(0) // centre channel 2
        .u16(0) // CAC case
        .u8(band(ch))
        .u8(0)
        .u32(0) // out-of-band frequency
        .u8(0) // TX power drop
        .u8(0)
        .u8(0)
        .zero(57)
        .0
}

/// SET_RX_FILTER: frames of other networks too (the station scans by
/// listening), none with a bad checksum.
pub fn rx_filter() -> Vec<u8> {
    const ENABLE: u32 = 1 << 31;
    const OTHER_BSS: u32 = 1 << 6;
    Buf::default().zero(4).u8(1).zero(3).u32(ENABLE | OTHER_BSS).u32(0).u8(0).zero(51).0
}

/// SET_CHAN_DOMAIN: the channels the radio may use (world domain "00").
pub fn chan_domain(channels: &[u8]) -> Vec<u8> {
    let n2 = channels.iter().filter(|&&c| c <= 14).count() as u8;
    let n5 = channels.len() as u8 - n2;
    let mut b = Buf::default().bytes(b"00\0\0").u8(0).u8(3).u8(3).u8(0).u8(n2).u8(n5).u8(0).u8(0);
    for &c in channels {
        b = b.u16(c as u16).u16(0).u32(0);
    }
    b.0
}

/// The MAC address out of GET_NIC_CAPAB's answer (the whole event).
pub fn nic_mac(d: &[u8]) -> Option<[u8; 6]> {
    if d.len() < EVENT_HDR + 4 {
        return None;
    }
    let n = le16(d, EVENT_HDR);
    let mut o = EVENT_HDR + 4;
    for _ in 0..n {
        if o + 8 > d.len() {
            return None;
        }
        let kind = le32(d, o);
        let len = le32(d, o + 4) as usize;
        o += 8;
        if o + len > d.len() {
            return None;
        }
        if kind == 7 && len >= 6 {
            let mut m = [0u8; 6];
            m.copy_from_slice(&d[o..o + 6]);
            return Some(m);
        }
        o += len;
    }
    None
}

// Indexes of the hardware's station table.
/// The access point.
pub const WCID_PEER: u16 = 1;
/// Our own interface's entry (broadcast and frames before there is a peer).
pub const WCID_VIF: u16 = 19;

/// DEV_INFO_UPDATE: our interface (own MAC 0) with address `mac`.
pub fn dev_info(mac: &[u8; 6], active: bool) -> Vec<u8> {
    Buf::default().u8(0).u8(0).u16(0).u16(0).u16(12).u8(active as u8).u8(0).bytes(mac).0
}

const CONNECTION_INFRA_STA: u32 = 0x10001;
const CONNECTION_INFRA_AP: u32 = 0x10002;

/// BSS_INFO_UPDATE, basic and QoS: the network we are a station of.
/// `connected` false while authenticating and once left.
pub fn bss_basic(bssid: &[u8; 6], ch: u8, connected: bool) -> Vec<u8> {
    // PHY modes: 802.11b/g/n or a/n; basic PHY: DSSS+ERP or OFDM.
    let (phymode, basic_phy) = if band(ch) == 0 { (0x0e, 0x03) } else { (0x11, 0x08) };
    Buf::default()
        .u8(0)
        .zero(3)
        .u16(0) // tag: basic
        .u16(32)
        .u8(1) // active
        .u8(0) // own MAC index
        .u8(0) // hardware BSS index
        .u8(0) // band index
        .u32(CONNECTION_INFRA_STA)
        .u8(!connected as u8)
        .u8(0) // WMM index
        .bytes(bssid)
        .u16(WCID_VIF)
        .u16(100) // beacon interval
        .u8(1) // DTIM period
        .u8(phymode)
        .u16(WCID_VIF)
        .u16(basic_phy)
        .u8(0)
        .u8(0)
        .u16(15) // tag: QBSS
        .u16(8)
        .u8(1)
        .zero(3)
        .0
}

/// BSS_INFO_UPDATE, RLM: the channel of the network.
pub fn bss_rlm(ch: u8) -> Vec<u8> {
    Buf::default().u8(0).zero(3).u16(2).u16(16).u8(ch).u8(ch).u8(0).u8(0).u8(2).u8(3).u8(1).u8(0).u8(0).u8(band(ch)).zero(2).0
}

/// The station's state, as STA_REC_STATE says it.
pub const STA_NONE: u8 = 0;
pub const STA_ASSOC: u8 = 2;

/// STA_REC_UPDATE. `peer` is the access point's address for its entry
/// (WCID_PEER); `None` for our own entry (WCID_VIF), whose peer is the
/// network's address `bssid`. `enable` false takes the entry down.
pub fn sta_rec(peer: Option<&[u8; 6]>, bssid: &[u8; 6], ch: u8, aid: u16, enable: bool, state: u8, newly: bool) -> Vec<u8> {
    let wcid = if peer.is_some() { WCID_PEER } else { WCID_VIF };
    let mut tlvs: Vec<u8> = Vec::new();
    let mut n = 0u16;
    if let Some(addr) = peer {
        let conn_state = if enable { 2 } else { 0 };
        let mut extra = 1u16;
        if newly && enable {
            extra |= 2;
        }
        tlvs.extend(Buf::default().u16(0).u16(20).u32(CONNECTION_INFRA_AP).u8(conn_state).u8(1).u16(aid).bytes(addr).u16(extra).0);
        n += 1;
        if enable {
            let (basic_rate, phy_type, legacy) =
                if band(ch) == 0 { (0x000f, 0x03u8, (0xffu16 << 6) | 0xf) } else { (0x0015, 0x08, 0xff << 6) };
            // STA_REC_PHY
            tlvs.extend(Buf::default().u16(0x15).u16(12).u16(basic_rate).u8(phy_type).u8(0).u8(0).u8(0).u8(0).u8(0).0);
            // STA_REC_RA
            tlvs.extend(Buf::default().u16(1).u16(16).u16(legacy).zero(10).0);
            // STA_REC_STATE
            tlvs.extend(Buf::default().u16(7).u16(12).u32(0).u8(state).u8(0).u8(0).u8(0).0);
            n += 3;
        }
    }
    // STA_REC_WTBL with its own header and, when enabled, the nested
    // generic, RX and header translation entries.
    let mut nested: Vec<u8> = Vec::new();
    let mut wn = 0u16;
    if enable {
        let (addr, muar) = match peer {
            Some(a) => (a, 0u8),
            None => (bssid, 0xe),
        };
        nested.extend(Buf::default().u16(0).u16(20).bytes(addr).u8(muar).u8(0).u8(0).u8(1).u8(0).u8(0).u16(aid).u8(0).u8(0).0);
        nested.extend(Buf::default().u16(1).u16(12).u8(0).u8(peer.is_some() as u8).u8(1).u8(1).zero(4).0);
        nested.extend(Buf::default().u16(6).u16(8).u8(1).u8(0).u8(1).u8(0).0);
        wn = 3;
    }
    let wtbl_len = 4 + 8 + nested.len();
    tlvs.extend(Buf::default().u16(13).u16(wtbl_len as u16).u8(wcid as u8).u8(1).u16(wn).u8((wcid >> 8) as u8).zero(3).0);
    tlvs.extend(nested);
    n += 1;
    let muar = if peer.is_some() { 0 } else { 0xe };
    let mut m = Buf::default().u8(0).u8(wcid as u8).u16(n).u8(1).u8(muar).u8((wcid >> 8) as u8).u8(0).0;
    m.extend(tlvs);
    m
}

/// The MT7925 (connac3): its commands, all unified, and its descriptors.
pub mod c3 {
    use super::{band, le16, le32, Buf, Cmd, Frame, CONNECTION_INFRA_AP, CONNECTION_INFRA_STA, EVENT_HDR_7925, STA_ASSOC, WCID_PEER, WCID_VIF};
    use alloc::vec::Vec;

    pub const BAND_CONFIG: Cmd = Cmd::Uni(0x08);
    pub const CHIP_CONFIG: Cmd = Cmd::Uni(0x0e);
    pub const SET_DOMAIN_INFO: Cmd = Cmd::Uni(0x15);
    pub const ROC: Cmd = Cmd::Uni(0x27);
    pub const EFUSE_CTRL: Cmd = Cmd::Uni(0x2d);

    /// The event of a granted channel (remain on channel).
    pub const EVENT_ROC: u8 = 0x27;

    /// A unified command's TLV: tag, length (header included), data.
    fn tlv(tag: u16, data: &[u8]) -> Vec<u8> {
        Buf::default().u16(tag).u16(4 + data.len() as u16).bytes(data).0
    }

    /// CHIP_CONFIG, NIC capability.
    pub fn nic_capab() -> Vec<u8> {
        Buf::default().zero(4).bytes(&tlv(3, &[0; 0])).0
    }

    /// The MAC address out of the NIC capability's answer (the whole
    /// event): a count, then TLVs whose length counts their header.
    pub fn nic_mac(d: &[u8]) -> Option<[u8; 6]> {
        let h = EVENT_HDR_7925;
        if d.len() < h + 4 {
            return None;
        }
        let n = le16(d, h);
        let mut o = h + 4;
        for _ in 0..n {
            if o + 4 > d.len() {
                return None;
            }
            let tag = le16(d, o);
            let len = le16(d, o + 2) as usize;
            if len < 4 || o + len > d.len() {
                return None;
            }
            if tag == 7 && len >= 10 {
                let mut m = [0u8; 6];
                m.copy_from_slice(&d[o + 4..o + 10]);
                return Some(m);
            }
            o += len;
        }
        None
    }

    /// EFUSE_CTRL, buffer mode: calibration from the eFuse, whole.
    pub fn eeprom() -> Vec<u8> {
        Buf::default().zero(4).bytes(&tlv(2, &Buf::default().u8(0).u8(1).u16(0).0)).0
    }

    /// SET_DOMAIN_INFO: the channels the radio may use (no country).
    pub fn chan_domain(channels: &[u8]) -> Vec<u8> {
        let n2 = channels.iter().filter(|&&c| c <= 14).count() as u8;
        let n5 = channels.len() as u8 - n2;
        let mut b = Buf::default().zero(4).u8(0).u8(3).u8(3).u8(0);
        b = b.u16(2).u16(8 + 8 * channels.len() as u16).u8(n2).u8(n5).u8(0).u8(0);
        for &c in channels {
            b = b.u16(c as u16).u16(0).u32(0);
        }
        b.0
    }

    /// A BAND_CONFIG of band 0.
    fn band_config(tag: u16, data: &[u8]) -> Vec<u8> {
        Buf::default().zero(4).bytes(&tlv(tag, data)).0
    }

    /// BAND_CONFIG: the RTS threshold Linux sets at start.
    pub fn rts_thresh() -> Vec<u8> {
        band_config(8, &Buf::default().u32(0x92b).u32(2).0)
    }

    /// BAND_CONFIG: the receive filter, open to other networks.
    pub fn rx_filter() -> Vec<u8> {
        const ENABLE: u32 = 1 << 31;
        const OTHER_BSS: u32 = 1 << 6;
        band_config(0x0c, &Buf::default().u8(0).zero(3).u32(ENABLE | OTHER_BSS).u32(0).u8(0).zero(51).0)
    }

    /// DEV_INFO_UPDATE: our interface (own MAC 0, any band) with `mac`.
    pub fn dev_info(mac: &[u8; 6], active: bool) -> Vec<u8> {
        Buf::default().u8(0).u8(0xff).u16(0).bytes(&tlv(0, &Buf::default().u8(active as u8).u8(0).bytes(mac).0)).0
    }

    /// What the BSS basic TLV says about the network.
    struct Basic<'a> {
        bssid: &'a [u8; 6],
        connected: bool,
        sta: u16,
        bcn: u16,
        dtim: u8,
        phymode: u8,
        basic_phy: u16,
    }

    /// The BSS basic TLV.
    fn bss_basic_tlv(b: Basic<'_>) -> Vec<u8> {
        let d = Buf::default()
            .u8(1) // active
            .u8(0) // own MAC index
            .u8(0) // hardware BSS index
            .u8(0xff) // band: any
            .u32(CONNECTION_INFRA_STA)
            .u8(!b.connected as u8)
            .u8(0) // WMM index
            .bytes(b.bssid)
            .u16(WCID_VIF) // broadcast and multicast station
            .u16(b.bcn)
            .u8(b.dtim)
            .u8(b.phymode)
            .u16(b.sta)
            .u16(b.basic_phy)
            .u8(0) // phymode ext
            .u8(0) // link index
            .0;
        tlv(0, &d)
    }

    /// BSS_INFO_UPDATE when the interface comes up: basic only, no
    /// network yet.
    pub fn bss_add_dev(active: bool) -> Vec<u8> {
        let mut m = Buf::default().u8(0).zero(3).0;
        let mut b = bss_basic_tlv(Basic { bssid: &[0; 6], connected: false, sta: WCID_VIF, bcn: 0, dtim: 0, phymode: 0, basic_phy: 0 });
        b[4] = active as u8;
        m.extend(b);
        m
    }

    /// The fixed rate table index of a band's lowest basic rate: CCK
    /// 1 Mb/s, OFDM 6 Mb/s (see [`fixed_rates`]).
    pub fn basic_rate_idx(ch: u8) -> u8 {
        if band(ch) == 0 { RATE_IDX_CCK_1M } else { RATE_IDX_OFDM_6M }
    }

    /// BSS_INFO_UPDATE: the network `bssid` on `ch` we are a station of,
    /// with our address `own`; `connected` once associated (it adds the
    /// channel, which keeps the radio there).
    pub fn bss_info(own: &[u8; 6], bssid: &[u8; 6], ch: u8, connected: bool) -> Vec<u8> {
        let g = band(ch) == 0;
        // PHY modes: 802.11b/g/n or a/n; basic PHY: ERP or OFDM index.
        let (phymode, basic_phy) = if g { (0x0e, 1) } else { (0x11, 3) };
        let mut m = Buf::default().u8(0).zero(3).0;
        m.extend(bss_basic_tlv(Basic { bssid, connected, sta: WCID_PEER, bcn: 100, dtim: 1, phymode, basic_phy }));
        // Security: open (the station encrypts in software).
        m.extend(tlv(16, &[0, 1, 0, 0]));
        // Rates for broadcast and multicast.
        let idx = basic_rate_idx(ch);
        let basic = if g { 0x000f } else { (1 << 6) | (1 << 8) | (1 << 10) };
        m.extend(tlv(11, &Buf::default().zero(2).u16(basic).u16(0).u16(0).u8(g as u8).u8(idx).u8(idx).u8(0).0));
        // QoS.
        m.extend(tlv(15, &[1, 0, 0, 0]));
        // MLD: none (a single link).
        m.extend(tlv(26, &Buf::default().u8(0xff).u8(32).bytes(own).u8(0xff).u8(0xff).u8(0).u8(0).u8(0).zero(3).0));
        // Slot time.
        m.extend(tlv(23, &Buf::default().u8(1).zero(3).u16(if g { 20 } else { 9 }).zero(6).u8(0).u8(0).u16(0).0));
        if connected {
            m.extend(rlm_tlv(ch));
        }
        m
    }

    /// The channel TLV: 20 MHz on `ch`, two streams.
    fn rlm_tlv(ch: u8) -> Vec<u8> {
        tlv(2, &Buf::default().u8(ch).u8(ch).u8(0).u8(0).u8(2).u8(2).u8(0).u8(0).u8(band(ch)).zero(3).0)
    }

    /// STA_REC_UPDATE. `peer` is the access point's address for its entry
    /// (WCID_PEER); `None` for our own entry (WCID_VIF). `enable` false
    /// takes the entry down.
    pub fn sta_rec(peer: Option<&[u8; 6]>, ch: u8, aid: u16, enable: bool, state: u8) -> Vec<u8> {
        let wcid = if peer.is_some() { WCID_PEER } else { WCID_VIF };
        let mut tlvs: Vec<u8> = Vec::new();
        let mut n = 0u16;
        if let Some(addr) = peer {
            let conn_state = if enable { 2 } else { 0 };
            let mut extra = 1u16;
            if state != STA_ASSOC {
                extra |= 2;
            }
            tlvs.extend(tlv(0, &Buf::default().u32(CONNECTION_INFRA_AP).u8(conn_state).u8(1).u16(aid).bytes(addr).u16(extra).0));
            n += 1;
            if enable {
                let (basic_rate, phy_type, legacy) =
                    if band(ch) == 0 { (0x000f, 0x03u8, (0xffu16 << 6) | 0xf) } else { (0x0015, 0x08, 0xff << 6) };
                // PHY
                tlvs.extend(tlv(0x15, &Buf::default().u16(basic_rate).u8(phy_type).zero(5).0));
                // Rate control: the legacy rates.
                tlvs.extend(tlv(1, &Buf::default().u16(legacy).zero(10).0));
                // State (version 2).
                tlvs.extend(tlv(7, &Buf::default().u8(state).zero(3).u32(0).u8(0).u8(0).zero(2).0));
                // MLD: the station alone.
                tlvs.extend(tlv(0x20, &Buf::default().bytes(addr).u16(wcid).u16(0).u16(wcid).u8(0).zero(3).zero(8).0));
                n += 4;
            }
        }
        if enable {
            // Header translation: to the DS, none on receive.
            tlvs.extend(tlv(0x2b, &[0, 1, 1, 0]));
            n += 1;
        }
        let muar = if peer.is_some() { 0 } else { 0xe };
        let mut m = Buf::default().u8(0).u8(wcid as u8).u16(n).u8(1).u8(muar).u8((wcid >> 8) as u8).u8(0).0;
        m.extend(tlvs);
        m
    }

    /// Kinds of channel request.
    pub const ROC_JOIN: u8 = 0;
    pub const ROC_LISTEN: u8 = 1;

    /// ROC: the radio on `ch` (20 MHz) for up to `ms` milliseconds.
    pub fn roc_acquire(ch: u8, token: u8, kind: u8, ms: u32) -> Vec<u8> {
        let rf_band = if band(ch) == 0 { 1 } else { 2 };
        let d = Buf::default()
            .u8(0) // BSS index
            .u8(token)
            .u8(ch)
            .u8(0) // no secondary channel
            .u8(rf_band)
            .u8(0) // 20 MHz
            .u8(ch)
            .u8(0)
            .u8(0) // the access point's width: 20 MHz
            .u8(ch)
            .u8(0)
            .u8(kind)
            .u32(ms)
            .u8(0xff) // band: any
            .zero(3)
            .0;
        Buf::default().zero(4).bytes(&tlv(0, &d)).0
    }

    /// ROC: gives the channel request `token` back.
    pub fn roc_abort(token: u8) -> Vec<u8> {
        Buf::default().zero(4).bytes(&tlv(1, &Buf::default().u8(0).u8(token).u8(0xff).zero(5).0)).0
    }

    /// The grant in a ROC event: token, status, channel.
    pub fn roc_grant(d: &[u8]) -> Option<(u8, u8, u8)> {
        let mut o = EVENT_HDR_7925 + 4;
        while o + 4 <= d.len() {
            let tag = le16(d, o);
            let len = le16(d, o + 2) as usize;
            if len < 4 || o + len > d.len() {
                return None;
            }
            if tag == 0 && len >= 8 {
                return Some((d[o + 5], d[o + 6], d[o + 7]));
            }
            o += len;
        }
        None
    }

    /// The fixed rate table entries Linux writes (index, rate as mode << 6
    /// | index): CCK 1, 2, 5.5, 11, then OFDM 6 to 54 Mb/s.
    pub fn fixed_rates() -> [(u8, u16); 12] {
        let hw = [0u16, 1, 2, 3, 11 | 64, 15 | 64, 10 | 64, 14 | 64, 9 | 64, 13 | 64, 8 | 64, 12 | 64];
        let mut t = [(0u8, 0u16); 12];
        for (i, (e, r)) in t.iter_mut().zip(hw).enumerate() {
            *e = (RATE_IDX_CCK_1M + i as u8, r);
        }
        t
    }

    pub const RATE_IDX_CCK_1M: u8 = 11;
    pub const RATE_IDX_OFDM_6M: u8 = 15;
    pub const RATE_IDX_OFDM_24M: u8 = 19;

    /// Fills `out` (TXWI_LEN bytes) for `frame` at `frame_phys` from
    /// station entry `wcid`, with `token` for the "done" reports. `fixed`
    /// is the fixed rate table index for frames that need one (all but
    /// unicast data, whose rate the firmware picks).
    pub fn txwi(out: &mut [u8], frame: &[u8], frame_phys: u32, wcid: u16, fixed: Option<u8>, token: u16) {
        let fc0 = frame[0];
        let ftype = ((fc0 >> 2) & 3) as u32;
        let stype = (fc0 >> 4) as u32;
        let group = frame[4] & 1 != 0;
        let data = ftype == 2;
        let hl = super::header_len(frame);
        let qos_at = if frame[1] & 0x80 != 0 { hl - 6 } else { hl - 2 };
        let tid = if data && fc0 & 0x80 != 0 { (frame[qos_at] & 7) as u32 } else { 0 };
        // Management frames go to the "always TX" queue, data to best effort.
        let q_idx = if data { 1u32 } else { 0x10 };
        let mut w1 = (wcid as u32 & 0xfff) | (2 << 14) | (((hl / 2) as u32) << 16) | (tid << 21);
        let mut w3 = (15u32 << 11) | ((group as u32) << 4);
        let mut w6 = (1u32 << 2) | (1 << 3) | (1 << 4);
        if let Some(idx) = fixed {
            w1 |= 1 << 31;
            w3 |= 1 << 28;
            w6 |= (idx as u32) << 16;
        }
        let w = [(frame.len() as u32 + 32) | (q_idx << 25), w1, (ftype << 4) | stype, w3, 0, 0, w6, 0];
        out[..32].copy_from_slice(&super::u32s(&w));
        // The hardware TX pointer, as on the MT7921.
        out[32..34].copy_from_slice(&(token | 0x8000).to_le_bytes());
        out[34..40].fill(0);
        out[40..44].copy_from_slice(&frame_phys.to_le_bytes());
        out[44..46].copy_from_slice(&((frame.len() as u16 & 0xfff) | 0x8000).to_le_bytes());
        out[46..64].fill(0);
    }

    /// The tokens a connac3 "TX free" report gives back: a count, a
    /// version (4 and up), then words that are a station marker, a
    /// header (retries) or two 15-bit tokens (0x7fff: none).
    pub fn tx_free(d: &[u8]) -> Vec<u16> {
        let mut out = Vec::new();
        if d.len() < 8 || (le32(d, 4) >> 16) & 0xf < 4 {
            return out;
        }
        let total = ((le32(d, 0) >> 16) & 0x3ff) as usize;
        let mut o = 8;
        while out.len() < total && o + 4 <= d.len() {
            let w = le32(d, o);
            o += 4;
            if w & (3 << 30) != 0 {
                continue;
            }
            for i in 0..2 {
                let t = ((w >> (15 * i)) & 0x7fff) as u16;
                if t != 0x7fff {
                    out.push(t);
                }
            }
        }
        out
    }

    /// A received 802.11 frame out of a connac3 "normal" packet: a 32-byte
    /// descriptor, then the groups the descriptor says (4, 1, 2, 3 and 5,
    /// in that order), then padding.
    pub fn rx_frame(d: &[u8]) -> Option<Frame<'_>> {
        if d.len() < 32 {
            return None;
        }
        let len = (le32(d, 0) & 0xffff) as usize;
        let d = if len >= 32 && len <= d.len() { &d[..len] } else { d };
        let rxd1 = le32(d, 4);
        let rxd2 = le32(d, 8);
        let rxd3 = le32(d, 12);
        // A bad MIC or ICV, an A-MSDU or length error, a bad checksum, or
        // a frame the hardware translated.
        if rxd1 & ((1 << 25) | (1 << 26)) != 0 || rxd2 & ((1 << 7) | (1 << 23) | (1 << 24)) != 0 || rxd3 & (1 << 24) != 0 {
            return None;
        }
        let mut o = 32;
        for bit in [19, 16, 17] {
            if rxd1 & (1 << bit) != 0 {
                o += 16;
            }
        }
        let mut rssi = -100i8;
        if rxd1 & (1 << 18) != 0 {
            if o + 16 > d.len() {
                return None;
            }
            let rcpi = (le32(d, o + 12) & 0xff) as i32;
            rssi = ((rcpi - 220) / 2).clamp(-127, 0) as i8;
            o += 16;
            if rxd1 & (1 << 20) != 0 {
                o += 96;
            }
        }
        o += 2 * ((rxd2 >> 13) & 7) as usize;
        if o + 10 > d.len() {
            return None;
        }
        Some(Frame { data: &d[o..], channel: ((rxd3 >> 8) & 0xff) as u8, rssi })
    }
}

// ---------------------------------------------------------------------
// Data path

/// The transmit descriptor and the pointer to the frame: what the ring
/// descriptor points to.
pub const TXWI_LEN: usize = 64;

/// 802.11 header length of a frame (no QoS padding, no HT control past
/// the QoS field unless the order bit says so).
pub fn header_len(f: &[u8]) -> usize {
    let fc0 = f[0];
    let fc1 = f.get(1).copied().unwrap_or(0);
    let ftype = (fc0 >> 2) & 3;
    match ftype {
        0 => 24,
        1 => match fc0 >> 4 {
            0xb | 0xa | 0x8 | 0x9 | 0xe | 0xf => 16, // RTS, PS-Poll, BAR, BA, CF-End
            _ => 10,
        },
        _ => {
            let mut n = if fc1 & 3 == 3 { 30 } else { 24 };
            if fc0 & 0x80 != 0 {
                n += 2;
                if fc1 & 0x80 != 0 {
                    n += 4;
                }
            }
            n
        }
    }
}

/// The rate for a frame: mode << 6 | index; CCK 1 Mb/s, OFDM 6 or 24 Mb/s.
pub const RATE_CCK_1M: u16 = 0;
pub const RATE_OFDM_6M: u16 = (1 << 6) | 11;
pub const RATE_OFDM_24M: u16 = (1 << 6) | 9;

/// Fills `out` (TXWI_LEN bytes) for `frame` at `frame_phys`, sent at
/// `rate` from station entry `wcid`, with `token` to find it again in
/// the card's "done" reports.
pub fn txwi(out: &mut [u8], frame: &[u8], frame_phys: u32, wcid: u16, rate: u16, token: u16) {
    let fc0 = frame[0];
    let ftype = ((fc0 >> 2) & 3) as u32;
    let stype = (fc0 >> 4) as u32;
    let group = frame[4] & 1 != 0;
    let data = ftype == 2;
    let tid = if data && fc0 & 0x80 != 0 { (frame[header_len(frame) - 2] & 7) as u32 } else { 0 };
    // Management frames go to the "always TX" queue, data to best effort.
    let q_idx = if data { 1u32 } else { 0x10 };
    let w = [
        (frame.len() as u32 + 32) | (q_idx << 25),
        (1u32 << 31) | (wcid as u32 & 0x3ff) | (2 << 16) | (((header_len(frame) / 2) as u32) << 11) | (tid << 20),
        (ftype << 4) | stype | ((group as u32) << 10) | (1 << 31) | (1 << 13),
        (15 << 11) | (1 << 28) | if group { 1 } else { 0 },
        0,
        0,
        (1 << 2) | ((rate as u32) << 16),
        (ftype << 20) | (stype << 16),
    ];
    out[..32].copy_from_slice(&u32s(&w));
    // The hardware TX pointer: the token, then the one buffer.
    out[32..34].copy_from_slice(&(token | 0x8000).to_le_bytes());
    out[34..40].fill(0);
    out[40..44].copy_from_slice(&frame_phys.to_le_bytes());
    out[44..46].copy_from_slice(&((frame.len() as u16 & 0xfff) | 0x8000).to_le_bytes());
    out[46..64].fill(0);
}

/// The tokens a "TX free" report gives back.
pub fn tx_free(d: &[u8]) -> Vec<u16> {
    let mut out = Vec::new();
    if d.len() < 8 {
        return out;
    }
    let count = (le16(d, 2) & 0x3ff) as usize;
    let mut o = 8;
    let mut i = 0;
    while i < count && o + 4 <= d.len() {
        let w = le32(d, o);
        o += 4;
        i += 1;
        if w & (1 << 31) != 0 {
            // A station marker, not a frame; it does not count.
            continue;
        }
        out.push(((w >> 16) & 0x7fff) as u16);
    }
    out
}

/// A received 802.11 frame out of a "normal" packet.
#[derive(Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub data: &'a [u8],
    pub channel: u8,
    pub rssi: i8,
}

pub fn rx_frame(d: &[u8]) -> Option<Frame<'_>> {
    if d.len() < 24 {
        return None;
    }
    let len = (le32(d, 0) & 0xffff) as usize;
    let d = if len >= 24 && len <= d.len() { &d[..len] } else { d };
    let rxd1 = le32(d, 4);
    let rxd2 = le32(d, 8);
    let rxd3 = le32(d, 12);
    if rxd1 & ((1 << 27) | (1 << 25)) != 0 || rxd2 & ((1 << 13) | (1 << 24) | (1 << 23)) != 0 {
        return None;
    }
    let mut o = 24;
    if rxd1 & (1 << 14) != 0 {
        o += 16;
    }
    if rxd1 & (1 << 11) != 0 {
        o += 16;
    }
    if rxd1 & (1 << 12) != 0 {
        o += 8;
    }
    let mut rssi = -100i8;
    if rxd1 & (1 << 13) != 0 {
        if o + 8 > d.len() {
            return None;
        }
        let rcpi = (le32(d, o + 4) & 0xff) as i32;
        rssi = ((rcpi - 220) / 2).clamp(-127, 0) as i8;
        o += 8;
        if rxd1 & (1 << 15) != 0 {
            o += 72;
        }
    }
    o += 2 * ((rxd2 >> 14) & 3) as usize;
    if o + 10 > d.len() {
        return None;
    }
    Some(Frame { data: &d[o..], channel: ((rxd3 >> 8) & 0xff) as u8, rssi })
}

// ---------------------------------------------------------------------
// USB dongles (MT7921U, MT7925U)

/// What changes on the USB dongles (Linux mt792x_usb.c, mt7921/usb.c,
/// mt7925/usb.c, usb.c): registers through vendor requests, the WFDMA
/// set up for the USB DMA engine, messages and frames as bulk transfers
/// with a 4-byte header, frames with their transmit descriptor in front.
pub mod usb {
    use alloc::vec::Vec;

    /// Vendor requests.
    pub const VEND_DEV_MODE: u8 = 0x01;
    pub const VEND_WRITE: u8 = 0x02;
    pub const VEND_POWER_ON: u8 = 0x04;
    pub const VEND_READ_EXT: u8 = 0x63;
    pub const VEND_WRITE_EXT: u8 = 0x66;
    /// The low bits of the request type: the chip's registers, or the
    /// USB block's own ("UHW").
    pub const TYPE_CHIP: u8 = 0x1f;
    pub const TYPE_UHW: u8 = 0x1e;

    pub const UDMA_TX_QSEL: u32 = 0x74000008;
    pub const FW_DL_EN: u32 = 1 << 3;
    pub const UDMA_WLCFG_1: u32 = 0x7400000c;
    pub const UDMA_WLCFG_0: u32 = 0x74000018;
    pub const WL_RX_AGG_TO: u32 = 0xff;
    pub const WL_RX_AGG_LMT: u32 = 0xff << 8;
    pub const WL_RX_AGG_PKT_LMT: u32 = 0xff;
    pub const WL_TX_TMOUT_LMT: u32 = 0xfffff << 8;
    pub const WL_TX_TMOUT_FUNC_EN: u32 = 1 << 16;
    pub const WL_RX_MPSZ_PAD0: u32 = 1 << 18;
    pub const WL_RX_FLUSH: u32 = 1 << 19;
    pub const TICK_1US_EN: u32 = 1 << 20;
    pub const WL_RX_EN: u32 = 1 << 22;
    pub const WL_TX_EN: u32 = 1 << 23;
    pub const WL_RX_BUSY: u32 = 1 << 30;
    pub const WL_TX_BUSY: u32 = 1 << 31;
    pub const UDMA_CONN_INFRA_STATUS: u32 = 0x74000a20;
    pub const CONN_WFSYS_INIT_DONE: u32 = 1 << 22;
    pub const UDMA_CONN_INFRA_STATUS_SEL: u32 = 0x74000a24;
    pub const EPCTL_RST_OPT: u32 = 0x74011890;
    /// Endpoint reset options: bulk OUT 4-9, bulk IN 4-5, interrupt IN 6.
    pub const EPCTL_RST_BITS: u32 = (0x3f << 4) | (7 << 20);
    pub const UWFDMA0_GLO_CFG: u32 = 0x7c024208;
    pub const fn uwfdma0_tx_ring_ext_ctrl(n: u32) -> u32 {
        0x7c024600 + (n << 2)
    }
    pub const DMASHDL_PAGE: u32 = 0x7c02600c;
    pub const DMASHDL_REFILL: u32 = 0x7c026010;
    pub const DMASHDL_PKT_MAX_SIZE: u32 = 0x7c02601c;
    pub const fn dmashdl_group_quota(n: u32) -> u32 {
        0x7c026020 + (n << 2)
    }
    pub const fn dmashdl_q_map(n: u32) -> u32 {
        0x7c026060 + (n << 2)
    }
    pub const fn dmashdl_sched_set(n: u32) -> u32 {
        0x7c026070 + (n << 2)
    }
    pub const WFDMA_HOST_CONFIG: u32 = 0x7c027030;
    pub const USB_RXEVT_EP4_EN: u32 = 1 << 6;
    /// Wi-Fi subsystem reset (through the USB block's registers) and how
    /// its end shows.
    pub const CBTOP_RGU_WF_SUBSYS_RST: u32 = 0x70002600;
    pub const CBTOP_RGU_WF_SUBSYS_RST_7925: u32 = 0x70028600;
    pub const WFSYS_INIT_DONE_7925: u32 = 0x184c1604;
    pub const WFSYS_INIT_DONE_VALUE_7925: u32 = 0x1d1e;
    pub const TX_TIMEOUT_LIMIT: u32 = 50000;

    // GLO_CFG bits that differ from the PCIe set up.
    pub const FW_DWLD_BYPASS_DMASHDL: u32 = 1 << 9;

    /// Bulk OUT endpoints, in descriptor order: commands, then the access
    /// categories (BE first), then HCCA.
    pub const EP_OUT_CMD: usize = 0;
    pub const EP_OUT_BE: usize = 1;

    /// The header and the tail a USB transfer carries.
    pub const HDR: usize = 4;
    pub const TAIL: usize = 4;
    /// The transmit descriptor of a frame sent over USB: 32 bytes, then 32
    /// bytes the hardware ignores (no TX pointer: the frame follows).
    pub const TXD: usize = 64;
    /// The firmware download chunks: 4096 bytes less the room Linux keeps
    /// for the header and the command descriptor.
    pub const FW_CHUNK: usize = 4096 - HDR - 64;

    /// The USB dongles: vendor, product, MT7925 or not.
    pub static IDS: [(u16, u16, bool); 8] = [
        (0x0e8d, 0x7961, false),
        (0x3574, 0x6211, false), // Comfast CF-952AX
        (0x0846, 0x9060, false), // Netgear A8000, AXE3000
        (0x0846, 0x9065, false), // Netgear A7500
        (0x35bc, 0x0107, false), // TP-Link TXE50UH
        (0x0e8d, 0x7925, true),
        (0x0846, 0x9050, true), // Netgear A8500
        (0x0846, 0x9072, true), // Netgear A9000
    ];

    /// Whether a USB id is one of ours, and whether it is an MT7925.
    pub fn from_usb(vendor: u16, product: u16) -> Option<bool> {
        IDS.iter().find(|i| i.0 == vendor && i.1 == product).map(|i| i.2)
    }

    /// A bulk transfer: the header (the length of what follows, type 0),
    /// the packet, zeros up to a multiple of 4, then the 4-byte tail.
    pub fn frame(packet: &[u8]) -> Vec<u8> {
        let len = packet.len();
        let total = HDR + len;
        let padded = total.div_ceil(4) * 4 + TAIL;
        let mut v = Vec::with_capacity(padded);
        v.extend_from_slice(&((len as u32) & 0xffff).to_le_bytes());
        v.extend_from_slice(packet);
        v.resize(padded, 0);
        v
    }

    /// A frame's transmit descriptor for USB from the PCIe one (`pcie`,
    /// TXWI_LEN bytes): the length counts the 64-byte descriptor, the
    /// format is "store and forward", and the TX pointer goes.
    pub fn txd_from_pcie(pcie: &[u8], frame_len: usize) -> [u8; TXD] {
        let mut d = [0u8; TXD];
        d[..32].copy_from_slice(&pcie[..32]);
        let w0 = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
        let w0 = (w0 & !(0xffff | (3 << 23))) | ((frame_len + TXD) as u32 & 0xffff) | (1 << 23);
        d[..4].copy_from_slice(&w0.to_le_bytes());
        d
    }

    /// The length a received transfer gives in its first word, if it fits
    /// in what came.
    pub fn rx_len(d: &[u8]) -> usize {
        if d.len() < 4 {
            return 0;
        }
        let n = u16::from_le_bytes([d[0], d[1]]) as usize;
        if n == 0 || n > d.len() { d.len() } else { n }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn ids() {
            assert_eq!(from_usb(0x0e8d, 0x7961), Some(false));
            assert_eq!(from_usb(0x0846, 0x9072), Some(true));
            assert_eq!(from_usb(0x0e8d, 0x1234), None);
        }

        #[test]
        fn frames() {
            let f = frame(&[1, 2, 3, 4, 5]);
            // 4 + 5 = 9, up to 12, then the tail.
            assert_eq!(f.len(), 16);
            assert_eq!(&f[..4], &[5, 0, 0, 0]);
            assert_eq!(&f[4..9], &[1, 2, 3, 4, 5]);
            assert!(f[9..].iter().all(|&b| b == 0));
            assert_eq!(frame(&[0; 8]).len(), 16);
        }

        #[test]
        fn txd() {
            let mut p = [0u8; 64];
            let w0: u32 = (100 + 32) | (1 << 25);
            p[..4].copy_from_slice(&w0.to_le_bytes());
            p[4] = 7;
            p[40] = 0xaa;
            let d = txd_from_pcie(&p, 100);
            let w = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
            assert_eq!(w & 0xffff, 164);
            assert_eq!((w >> 23) & 3, 1);
            assert_eq!(w >> 25, 1);
            assert_eq!(d[4], 7);
            assert!(d[32..].iter().all(|&b| b == 0));
        }

        #[test]
        fn rx_lengths() {
            let mut b = [0u8; 16];
            b[0] = 12;
            assert_eq!(rx_len(&b), 12);
            b[0] = 0;
            assert_eq!(rx_len(&b), 16);
            b[0] = 40;
            assert_eq!(rx_len(&b), 16);
        }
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
    fn register_map() {
        assert_eq!(locate(0xd4208), Some(Where::Bar(0xd4208)));
        assert_eq!(locate(reg::CONN_ON_LPCTL), Some(Where::Bar(0xe0010)));
        assert_eq!(locate(reg::CONN_ON_MISC), Some(Where::Bar(0xe00f0)));
        assert_eq!(locate(reg::WFDMA_DUMMY_CR), Some(Where::Bar(0x2120)));
        assert_eq!(locate(reg::DMASHDL_SW_CONTROL), Some(Where::Bar(0xd6004)));
        assert_eq!(locate(reg::SWDEF_MODE), Some(Where::Bar(0x9f23c)));
        assert_eq!(locate(reg::MDP_DCR1), Some(Where::Bar(0xf004)));
        assert_eq!(locate(reg::WTBL_UPDATE), Some(Where::Bar(0x34230)));
        assert_eq!(locate(reg::DMA_DCR0), Some(Where::Bar(0x21e00)));
        assert_eq!(locate(reg::WTBLOFF_RSCR), Some(Where::Bar(0x23408)));
        assert_eq!(locate(reg::WFSYS_RST_7921), Some(Where::Window(0x1800, 0x0140)));
        assert_eq!(locate(reg::HW_CHIPID), Some(Where::Window(0x7001, 0x0200)));
        assert_eq!(locate(0x9000_0000), None);
        // The MT7925's map.
        assert_eq!(locate_7925(0x155024), Some(Where::Bar(0x155024)));
        assert_eq!(locate_7925(reg::CONN_ON_LPCTL), Some(Where::Bar(0xe0010)));
        assert_eq!(locate_7925(reg::SWDEF_MODE), Some(Where::Bar(0x9f23c)));
        assert_eq!(locate_7925(reg::MDP_DCR1_7925), Some(Where::Bar(0xe804)));
        assert_eq!(locate_7925(reg::WTBL_UPDATE_7925), Some(Where::Bar(0x34380)));
        assert_eq!(locate_7925(reg::WTBL_ITCR), Some(Where::Bar(0x343b0)));
        assert_eq!(locate_7925(reg::DMA_DCR0), Some(Where::Bar(0x21e00)));
        assert_eq!(locate_7925(reg::DMA_DCR0 + 0x10000), Some(Where::Bar(0xa1e00)));
        assert_eq!(locate_7925(reg::WTBLOFF_RSCR + 0x10000), Some(Where::Bar(0xa3408)));
        assert_eq!(locate_7925(reg::UWFDMA0_GLO_CFG_EXT1), Some(Where::Bar(0xd42b4)));
        assert_eq!(locate_7925(reg::WFDMA_DUMMY_CR), Some(Where::Bar(0x2120)));
        assert_eq!(locate_7925(reg::HW_CHIPID), Some(Where::Window(0x7001, 0x0200)));
        assert_eq!(locate_7925(reg::HW_EMI_CTL), Some(Where::Window(0x1801, 0x1100)));
        assert_eq!(locate_for(true, reg::WFSYS_RST_7922), Some(Where::Bar(0xf0140)));
    }

    #[test]
    fn connac3_messages() {
        let m = mcu_message(c3::CHIP_CONFIG, 6, &c3::nic_capab(), true);
        assert_eq!(m.len(), 48 + 8);
        assert_eq!(le32(&m, 4), 1 << 14);
        assert_eq!((le16(&m, 34), m[37], m[39], m[43]), (0x0e, 0xa0, 6, 7));
        assert_eq!(&m[48..], &[0, 0, 0, 0, 3, 0, 4, 0]);
        assert_eq!(c3::eeprom(), [0, 0, 0, 0, 2, 0, 8, 0, 0, 1, 0, 0]);
        let d = c3::chan_domain(&[1, 6, 36]);
        assert_eq!(d.len(), 16 + 3 * 8);
        assert_eq!((le16(&d, 8), le16(&d, 10), d[12], d[13]), (2, 32, 2, 1));
        assert_eq!(c3::rts_thresh().len(), 16);
        let f = c3::rx_filter();
        assert_eq!(f.len(), 72);
        assert_eq!((le16(&f, 4), le16(&f, 6), le32(&f, 12)), (0x0c, 68, (1 << 31) | (1 << 6)));
        let mac = [2, 0, 0, 0, 0, 1];
        let d = c3::dev_info(&mac, true);
        assert_eq!(d.len(), 16);
        assert_eq!((d[1], le16(&d, 6), d[8], &d[10..16]), (0xff, 12, 1, &mac[..]));
        let b = c3::bss_add_dev(true);
        assert_eq!(b.len(), 4 + 32);
        assert_eq!((le16(&b, 6), b[8], b[16], le16(&b, 30)), (32, 1, 1, 19));
        let ap = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
        let b = c3::bss_info(&mac, &ap, 6, false);
        assert_eq!(b.len(), 4 + 32 + 8 + 16 + 8 + 20 + 20);
        let b = c3::bss_info(&mac, &ap, 36, true);
        assert_eq!(b.len(), 4 + 32 + 8 + 16 + 8 + 20 + 20 + 16);
        // basic: not "disconnected", the access point, peer station, OFDM.
        assert_eq!((b[16], &b[18..24], le16(&b, 30), b[29], le16(&b, 32)), (0, &ap[..], 1, 0x11, 3));
        let rlm = 4 + 32 + 8 + 16 + 8 + 20 + 20;
        assert_eq!((le16(&b, rlm), b[rlm + 4], b[rlm + 12]), (2, 36, 1));
        let s = c3::sta_rec(Some(&ap), 6, 1, true, STA_NONE);
        assert_eq!(s.len(), 8 + 20 + 12 + 16 + 16 + 28 + 8);
        assert_eq!((s[1], le16(&s, 2), s[5]), (1, 6, 0));
        assert_eq!(le16(&s, 8 + 18), 3);
        let s = c3::sta_rec(None, 6, 0, true, STA_NONE);
        assert_eq!((s.len(), s[1], le16(&s, 2), s[5], le16(&s, 8)), (16, 19, 1, 0xe, 0x2b));
        let s = c3::sta_rec(Some(&ap), 6, 1, false, STA_NONE);
        assert_eq!((s.len(), le16(&s, 2), s[8 + 8]), (28, 1, 0));
        let r = c3::roc_acquire(6, 3, c3::ROC_LISTEN, 4000);
        assert_eq!(r.len(), 28);
        assert_eq!((le16(&r, 6), r[9], r[10], r[12], r[17], r[19], le32(&r, 20), r[24]), (24, 3, 6, 1, 6, 1, 4000, 0xff));
        assert_eq!(c3::roc_abort(3), [0, 0, 0, 0, 1, 0, 12, 0, 0, 3, 0xff, 0, 0, 0, 0, 0]);
        let mut e = vec![0u8; 48 + 8];
        e[36] = c3::EVENT_ROC;
        e[48..56].copy_from_slice(&[0, 0, 8, 0, 0, 3, 0, 6]);
        assert_eq!(c3::roc_grant(&e), Some((3, 0, 6)));
        let r = c3::fixed_rates();
        assert_eq!((r[0], r[4], r[11]), ((11, 0), (15, 64 | 11), (22, 64 | 12)));
    }

    #[test]
    fn connac3_events() {
        let mut e = vec![0u8; 52];
        e[0..4].copy_from_slice(&(7u32 << 27).to_le_bytes());
        e[36] = 0x01;
        e[37] = 9;
        e[38] = 1 << 2;
        e[44] = 3;
        let h = event(&e, true).unwrap();
        assert_eq!((h.eid, h.seq, h.option), (1, 9, 4));
        assert_eq!(response_status(cmd::STA_REC_UPDATE, &e, true), Some(Ok(())));
        assert_eq!(response_status(cmd::DEV_INFO_UPDATE, &e, true), None);
        assert_eq!(response_status(c3::BAND_CONFIG, &e, true), Some(Ok(())));
        e[48] = 2;
        assert_eq!(response_status(cmd::STA_REC_UPDATE, &e, true), Some(Err(2)));
        e[40] = SEM_TAKEN;
        assert_eq!(sem_status(&e, true), SEM_TAKEN);
        assert_eq!(response_status(cmd::PATCH_FINISH_REQ, &e, true), Some(Err(SEM_TAKEN as u32)));
        // NIC capability: two TLVs, the MAC address in the second.
        let mut n = vec![0u8; 44];
        n.extend([2, 0, 0, 0]);
        n.extend([1, 0, 8, 0, 9, 9, 9, 9]);
        n.extend([7, 0, 12, 0, 2, 4, 6, 8, 10, 12, 0, 0]);
        assert_eq!(c3::nic_mac(&n), Some([2, 4, 6, 8, 10, 12]));
        n[44] = 1;
        assert_eq!(c3::nic_mac(&n), None);
    }

    #[test]
    fn connac3_transmit() {
        let mut out = [0u8; TXWI_LEN];
        let mut auth = vec![0xb0u8, 0];
        auth.extend([0; 2]);
        auth.extend([0x10, 0x20, 0x30, 0x40, 0x50, 0x60]);
        auth.extend([0; 24]);
        c3::txwi(&mut out, &auth, 0x1234_0000, WCID_PEER, Some(11), 5);
        let w = |i: usize| le32(&out, i * 4);
        assert_eq!(w(0), (auth.len() as u32 + 32) | (0x10 << 25));
        assert_eq!(w(1), 1 | (2 << 14) | (12 << 16) | (1 << 31));
        assert_eq!(w(2), 0xb);
        assert_eq!(w(3), (15 << 11) | (1 << 28));
        assert_eq!(w(6), (1 << 2) | (1 << 3) | (1 << 4) | (11 << 16));
        assert_eq!((le16(&out, 32), le32(&out, 40), le16(&out, 44)), (5 | 0x8000, 0x1234_0000, auth.len() as u16 | 0x8000));
        // QoS data, TID 5, unicast: no fixed rate.
        let mut data = vec![0x88u8, 1];
        data.extend([0; 2]);
        data.extend([0x10, 0x20, 0x30, 0x40, 0x50, 0x60]);
        data.extend([0; 12]);
        data.extend([0; 2]);
        data.extend([5, 0]);
        data.extend([0xaa; 20]);
        c3::txwi(&mut out, &data, 0, WCID_PEER, None, 6);
        let w = |i: usize| le32(&out, i * 4);
        assert_eq!(w(0) >> 25, 1);
        assert_eq!(w(1), 1 | (2 << 14) | (13 << 16) | (5 << 21));
        assert_eq!(w(6), (1 << 2) | (1 << 3) | (1 << 4));
    }

    #[test]
    fn connac3_tx_free() {
        let mut d = Vec::new();
        d.extend(((6u32 << 27) | (3 << 16)).to_le_bytes());
        d.extend((4u32 << 16).to_le_bytes());
        d.extend(((1u32 << 31) | 1).to_le_bytes());
        d.extend((7u32 | (8 << 15)).to_le_bytes());
        d.extend((1u32 << 30).to_le_bytes());
        d.extend((9u32 | (0x7fff << 15)).to_le_bytes());
        d.extend((10u32 | (11 << 15)).to_le_bytes());
        assert_eq!(c3::tx_free(&d), [7, 8, 9]);
        d[6] = 3;
        assert!(c3::tx_free(&d).is_empty());
    }

    #[test]
    fn connac3_received_frames() {
        let body = [0x80u8, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1, 2, 3, 4, 5, 6];
        let mut d = vec![0u8; 32 + 16 + 16 + 4];
        let len = d.len() + body.len();
        d[0..4].copy_from_slice(&((len as u32) | (2 << 27)).to_le_bytes());
        // Groups 4 and 3; padding 2 words... of 2 bytes.
        d[4..8].copy_from_slice(&((1u32 << 19) | (1 << 18)).to_le_bytes());
        d[8..12].copy_from_slice(&(2u32 << 13).to_le_bytes());
        d[12..16].copy_from_slice(&(11u32 << 8).to_le_bytes());
        d[32 + 16 + 12] = 160;
        d.extend(body);
        let f = c3::rx_frame(&d).unwrap();
        assert_eq!((f.channel, f.rssi, f.data), (11, -30, &body[..]));
        let mut bad = d.clone();
        bad[15] |= 1;
        assert!(c3::rx_frame(&bad).is_none());
        let mut tr = d.clone();
        tr[8] |= 1 << 7;
        assert!(c3::rx_frame(&tr).is_none());
    }

    #[test]
    fn mt7925_firmware() {
        let (patch, ram) = Chip::Mt7925.firmware();
        let p = parse_patch(&file(patch)).unwrap();
        assert!(!p.sections.is_empty(), "{}", p.build);
        let r = parse_ram(&file(ram)).unwrap();
        assert!(!r.regions.is_empty(), "{} {}", r.version, r.build);
    }

    #[test]
    fn chips() {
        assert_eq!(Chip::from_id(0x7961, 0), Some(Chip::Mt7921));
        assert_eq!(Chip::from_id(0x7961, 0x80), Some(Chip::Mt7920));
        assert_eq!(Chip::from_id(0x7922, 0), Some(Chip::Mt7922));
        assert_eq!(Chip::from_id(0x7915, 0), None);
        assert_eq!(Chip::from_id(0x7925, 0), Some(Chip::Mt7925));
        assert!(Chip::Mt7925.c3() && !Chip::Mt7922.c3());
        assert!(Chip::connac3_device(0x7925) && Chip::connac3_device(0x0717) && !Chip::connac3_device(0x7922));
        assert_eq!(Chip::Mt7925.wfsys_reset(), 0x7c000140);
    }

    #[test]
    fn patches() {
        let p = parse_patch(&file(Chip::Mt7921.firmware().0)).unwrap();
        assert_eq!(p.sections, [Piece { addr: 0x900000, offset: 0xa0, len: 0x16780, mode: DL_NEED_RSP }]);
        let p = parse_patch(&file(Chip::Mt7922.firmware().0)).unwrap();
        assert_eq!(p.sections.len(), 1);
        assert_eq!(p.sections[0].addr, 0x900000);
        assert_eq!(p.sections[0].mode, DL_NEED_RSP | DL_ENCRYPT | DL_RESET_IV);
        assert!(p.build.starts_with("20"));
        let p = parse_patch(&file(Chip::Mt7920.firmware().0)).unwrap();
        assert!(!p.sections.is_empty());
        assert_eq!(download_cmd(0x900000), cmd::PATCH_START_REQ);
        assert_eq!(download_cmd(0x2015c00), cmd::TARGET_ADDRESS_LEN_REQ);
    }

    #[test]
    fn ram_code() {
        let d = file(Chip::Mt7921.firmware().1);
        let r = parse_ram(&d).unwrap();
        assert_eq!(r.regions.len(), 4);
        assert_eq!(r.start, Some(0x915000));
        assert_eq!(r.regions[0], Piece { addr: 0x915000, offset: 0, len: 0x58c10, mode: DL_NEED_RSP });
        assert_eq!(r.regions[1].offset, 0x58c10);
        let last = r.regions.last().unwrap();
        assert_eq!(last.addr, 0xe0270000);
        assert!(last.offset + last.len <= d.len());
        let r = parse_ram(&file(Chip::Mt7922.firmware().1)).unwrap();
        assert_eq!(r.regions.len(), 5);
        assert_eq!(r.start, Some(0x91b000));
        assert_eq!(r.regions[0].mode, DL_NEED_RSP | DL_ENCRYPT | DL_RESET_IV);
        assert!(parse_ram(&file(Chip::Mt7920.firmware().1)).unwrap().start.is_some());
    }

    #[test]
    fn messages() {
        let m = mcu_message(cmd::PATCH_SEM_CONTROL, 3, &SEM_GET.to_le_bytes(), false);
        assert_eq!(m.len(), 68);
        assert_eq!(le32(&m, 0), 68 | (2 << 23) | (0x20 << 25));
        assert_eq!(le16(&m, 32), 36);
        assert_eq!((m[36], m[37], m[38], m[39], m[41], m[43]), (0x10, 0xa0, 3, 3, 0, 0));
        let m = mcu_message(cmd::CHANNEL_SWITCH, 5, &chan_info(36, false), false);
        assert_eq!(m.len(), 64 + 76);
        assert_eq!((m[36], m[38], m[41], m[43]), (0xed, 1, 0x08, 1));
        assert_eq!(m[64 + 10], 1);
        let m = mcu_message(cmd::STA_REC_UPDATE, 9, &[1, 2], false);
        assert_eq!(m.len(), 50);
        assert_eq!((le16(&m, 32), le16(&m, 34), m[37], m[39], m[43]), (18, 3, 0xa0, 9, 7));
        assert_eq!(mcu_message(cmd::FW_SCATTER, 1, &[7; 10], false), [7; 10]);
        assert_eq!(rx_filter().len(), 68);
        assert_eq!(chan_domain(&[1, 6, 36]).len(), 12 + 3 * 8);
    }

    #[test]
    fn responses() {
        let mut e = vec![0u8; 44];
        e[0..4].copy_from_slice(&(7u32 << 27).to_le_bytes());
        e[29] = 4;
        e[36] = 3;
        assert_eq!(packet_kind(&e), Packet::Event);
        assert_eq!(event(&e, false).unwrap().seq, 4);
        assert_eq!(response_status(cmd::STA_REC_UPDATE, &e, false), Some(Ok(())));
        assert_eq!(response_status(cmd::BSS_INFO_UPDATE, &e, false), None);
        e[40] = 1;
        assert_eq!(response_status(cmd::STA_REC_UPDATE, &e, false), Some(Err(1)));
        e[32] = SEM_TAKEN;
        assert_eq!(sem_status(&e, false), SEM_TAKEN);
        let mut f = e.clone();
        f[0..4].copy_from_slice(&((7u32 << 27) | (1 << 16)).to_le_bytes());
        assert_eq!(packet_kind(&f), Packet::Frame);
    }

    #[test]
    fn nic_capability() {
        let mut e = vec![0u8; EVENT_HDR];
        e.extend(Buf::default().u16(2).u16(0).u32(1).u32(4).u32(0).u32(7).u32(8).bytes(&[2, 0, 0, 0x11, 0x22, 0x33, 0, 0]).0);
        assert_eq!(nic_mac(&e), Some([2, 0, 0, 0x11, 0x22, 0x33]));
        assert_eq!(nic_mac(&e[..EVENT_HDR + 2]), None);
    }

    #[test]
    fn station_records() {
        let ap = [0, 1, 2, 3, 4, 5];
        let m = sta_rec(Some(&ap), &ap, 6, 0, true, STA_NONE, true);
        // header, basic, phy, ra, state, wtbl(+hdr) with 3 nested
        assert_eq!(m.len(), 8 + 20 + 12 + 16 + 12 + 12 + 20 + 12 + 8);
        assert_eq!(le16(&m, 2), 5);
        assert_eq!(m[1], WCID_PEER as u8);
        assert_eq!(le16(&m, 8 + 18), 3); // extra_info: version, new
        let w = 8 + 20 + 12 + 16 + 12;
        assert_eq!((le16(&m, w), le16(&m, w + 2)), (13, 12 + 40));
        assert_eq!(le16(&m, w + 6), 3);
        let v = sta_rec(None, &ap, 6, 1, true, STA_ASSOC, false);
        assert_eq!(v.len(), 8 + 12 + 40);
        assert_eq!((v[1], v[5]), (WCID_VIF as u8, 0xe));
        let off = sta_rec(Some(&ap), &ap, 6, 0, false, STA_NONE, false);
        assert_eq!(off.len(), 8 + 20 + 12);
        assert_eq!(off[8 + 8], 0);
        assert_eq!(bss_basic(&ap, 36, false).len(), 4 + 32 + 8);
        assert_eq!(bss_rlm(36).len(), 20);
        assert_eq!(dev_info(&ap, true).len(), 16);
    }

    #[test]
    fn transmit_words() {
        let mut f = vec![0u8; 30];
        f[0] = 0xb0; // authentication
        f[4] = 0x02;
        let mut t = [0u8; TXWI_LEN];
        txwi(&mut t, &f, 0x1234_0000, WCID_VIF, RATE_CCK_1M, 5);
        assert_eq!(le32(&t, 0), (30 + 32) | (0x10 << 25));
        assert_eq!(le32(&t, 4) & 0x3ff, 19);
        assert_eq!((le32(&t, 4) >> 11) & 0x1f, 12);
        assert_eq!(le32(&t, 8) & 0x3f, 0xb);
        assert_eq!(le16(&t, 32), 5 | 0x8000);
        assert_eq!(le32(&t, 40), 0x1234_0000);
        assert_eq!(le16(&t, 44), 30 | 0x8000);
        let mut d = vec![0u8; 40];
        d[0] = 0x88; // QoS data
        d[1] = 0x01;
        d[24] = 6;
        txwi(&mut t, &d, 0, WCID_PEER, RATE_OFDM_24M, 1);
        assert_eq!(le32(&t, 0) >> 25, 1);
        assert_eq!((le32(&t, 4) >> 11) & 0x1f, 13);
        assert_eq!((le32(&t, 4) >> 20) & 7, 6);
        assert_eq!(header_len(&d), 26);
    }

    #[test]
    fn tx_free_reports() {
        let r = Buf::default().u16(0).u16(3).u32(0).u32(1 << 31).u32(7 << 16).u32(9 << 16).0;
        assert_eq!(tx_free(&r), [7, 9]);
    }

    #[test]
    fn received_frames() {
        let mut d = vec![0u8; 24 + 8 + 40];
        let len = d.len() as u32;
        d[0..4].copy_from_slice(&(len | (2 << 27)).to_le_bytes());
        d[4..8].copy_from_slice(&(1u32 << 13).to_le_bytes());
        d[12..16].copy_from_slice(&(11u32 << 8).to_le_bytes());
        d[28] = 160; // RCPI 160: -30 dBm
        d[32] = 0x80; // beacon
        let f = rx_frame(&d).unwrap();
        assert_eq!((f.channel, f.rssi, f.data.len(), f.data[0]), (11, -30, 40, 0x80));
        d[4..8].copy_from_slice(&((1u32 << 13) | (1 << 27)).to_le_bytes());
        assert!(rx_frame(&d).is_none());
    }
}
