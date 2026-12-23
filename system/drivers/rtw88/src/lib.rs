//! Realtek 802.11n/ac PCIe and USB (rtw88) chip data and encoders, kept apart from
//! the driver so that they are tested on the build machine: the register
//! map, the condition-tile walker of the register tables and the RTL8723D,
//! RTL8821C, RTL8822B and RTL8822C tables, the eFuse map, the firmware
//! headers, the power sequences, the
//! FIFO layout, the transmit and receive descriptors and the firmware
//! (H2C) messages.
//!
//! The values come from the Linux rtw88 driver (main.h, reg.h, phy.c,
//! efuse.c, fw.c, mac.c, pci.c, usb.c, tx.h, rx.h, rtw8723x.c/h, rtw8723d*.c/h,
//! rtw8821c*.c/h, rtw8822b*.c/h, rtw8822c*.c/h),
//! Copyright(c)
//! 2018-2019 Realtek Corporation, dual licensed GPL-2.0 OR BSD-3-Clause;
//! used under the BSD-3-Clause terms, the code written anew.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

pub mod table8723d;
pub mod table8821c;
pub mod table8822b;
pub mod table8822c;

/// Register addresses (reg.h, rtw8821c.h, pci.h).
pub mod reg {
    pub const SYS_FUNC_EN: u16 = 0x0002;
    pub const SYS_PW_CTRL: u16 = 0x0004;
    pub const SYS_CLK_CTRL: u16 = 0x0008;
    pub const RSV_CTRL: u16 = 0x001C;
    pub const RF_CTRL: u16 = 0x001F;
    pub const AFE_CTRL1: u16 = 0x0024;
    pub const AFE_CTRL2: u16 = 0x0028;
    pub const EFUSE_CTRL: u16 = 0x0030;
    pub const LDO_EFUSE_CTRL: u16 = 0x0034;
    pub const GPIO_MUXCFG: u16 = 0x0040;
    pub const LED_CFG: u16 = 0x004C;
    pub const PAD_CTRL1: u16 = 0x0064;
    pub const HCI_OPT_CTRL: u16 = 0x0074;
    pub const MCUFW_CTRL: u16 = 0x0080;
    pub const HIMR0: u16 = 0x00B0;
    pub const HISR0: u16 = 0x00B4;
    pub const HIMR1: u16 = 0x00B8;
    pub const HISR1: u16 = 0x00BC;
    pub const WLRF1: u16 = 0x00EC;
    pub const SYS_CFG1: u16 = 0x00F0;
    pub const CR: u16 = 0x0100;
    pub const TXDMA_PQ_MAP: u16 = 0x010C;
    pub const RXFF_BNDY: u16 = 0x011C;
    pub const FE1IMR: u16 = 0x0120;
    pub const H2CQ_CSR: u16 = 0x1330;
    pub const FIFOPAGE_CTRL_2: u16 = 0x0204;
    pub const AUTO_LLT_V1: u16 = 0x0208;
    pub const TXDMA_STATUS: u16 = 0x0210;
    pub const RQPN_CTRL_2: u16 = 0x022C;
    pub const FIFOPAGE_INFO_1: u16 = 0x0230;
    pub const FIFOPAGE_INFO_2: u16 = 0x0234;
    pub const FIFOPAGE_INFO_3: u16 = 0x0238;
    pub const FIFOPAGE_INFO_4: u16 = 0x023C;
    pub const FIFOPAGE_INFO_5: u16 = 0x0240;
    pub const H2C_HEAD: u16 = 0x0244;
    pub const H2C_TAIL: u16 = 0x0248;
    pub const H2C_READ_ADDR: u16 = 0x024C;
    pub const H2C_INFO: u16 = 0x0254;
    pub const FWHW_TXQ_CTRL: u16 = 0x0420;
    pub const BCNQ_BDNY_V1: u16 = 0x0424;
    pub const BCNQ1_BDNY_V1: u16 = 0x0456;
    pub const DATA_SC: u16 = 0x0483;
    pub const TXPAUSE: u16 = 0x0522;
    pub const BCN_CTRL: u16 = 0x0550;
    pub const USTIME_TSF: u16 = 0x055C;
    pub const TCR: u16 = 0x0604;
    pub const RCR: u16 = 0x0608;
    pub const MACID: u16 = 0x0610;
    pub const BSSID: u16 = 0x0618;
    pub const USTIME_EDCA: u16 = 0x0638;
    pub const RXFLTMAP0: u16 = 0x06A0;
    pub const RXFLTMAP2: u16 = 0x06A4;
    pub const CCK_CHECK: u16 = 0x0454;
    pub const HMETFR: u16 = 0x01CC;
    pub const HMEBOX0: u16 = 0x01D0;
    pub const HMEBOX0_EX: u16 = 0x01F0;
    pub const CPU_DMEM_CON: u16 = 0x1080;
    pub const CR_EXT: u16 = 0x1100;
    pub const DDMA_CH0SA: u16 = 0x1200;
    pub const DDMA_CH0DA: u16 = 0x1204;
    pub const DDMA_CH0CTRL: u16 = 0x1208;
    pub const LTECOEX_CTRL: u16 = 0x1700;
    pub const LTECOEX_WDATA: u16 = 0x1704;
    pub const LTECOEX_RDATA: u16 = 0x1708;
    pub const FW_DBG7: u16 = 0x10FC;
    pub const H2C_PKT_READADDR: u16 = 0x10D0;
    pub const H2C_PKT_WRITEADDR: u16 = 0x10D4;
    pub const HIMR3: u16 = 0x10B8;
    pub const HISR3: u16 = 0x10BC;
    pub const RFECTL: u16 = 0x0CB8;
    pub const RF_WRITE: u16 = 0x0C90;
    pub const RF_READ_BASE: u16 = 0x2800;
    pub const TXPWR_BASE: u16 = 0x1D00;

    // PCI DMA (pci.h).
    pub const PCI_CTRL: u16 = 0x0300;
    pub const PCI_CTRL3: u16 = 0x0303;
    pub const BCN_WORK: u16 = 0x0383;
    pub const RWPTR_CLR: u16 = 0x039C;
    pub const BCNQ_DESA: u16 = 0x0308;
    pub const RXQ_DESA: u16 = 0x0338;
    pub const RXQ_NUM: u16 = 0x0382;
    pub const RXQ_IDX: u16 = 0x03B4;
    pub const H2CQ_DESA: u16 = 0x1320;
    pub const H2CQ_NUM: u16 = 0x1328;
    pub const H2CQ_IDX: u16 = 0x132C;
    pub const MGMTQ_DESA: u16 = 0x0310;
    pub const MGMTQ_NUM: u16 = 0x0380;
    pub const MGMTQ_IDX: u16 = 0x03B0;
    pub const BEQ_DESA: u16 = 0x0328;
    pub const BEQ_NUM: u16 = 0x0388;
    pub const BEQ_IDX: u16 = 0x03A8;
}

/// Bits of the interrupt registers used.
pub mod irq {
    pub const ROK: u32 = 1 << 0;
    pub const BEDOK: u32 = 1 << 4;
    pub const MGNTDOK: u32 = 1 << 6;
    pub const C2HCMD: u32 = 1 << 10;
    /// HIMR0 as the driver programs it.
    pub const HIMR0: u32 = ROK | (1 << 2) | (1 << 3) | BEDOK | (1 << 5) | MGNTDOK | (1 << 7) | C2HCMD | (1 << 14);
    pub const HIMR1: u32 = 1 << 9;
    pub const HIMR3: u32 = 1 << 16;
}

/// The chips this driver knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    /// 802.11n, one path, 2.4 GHz only, an 8051-style WLAN CPU.
    Rtl8723d,
    Rtl8821c,
    Rtl8822b,
    Rtl8822c,
}

impl Chip {
    pub fn from_pci(vendor: u16, device: u16) -> Option<Chip> {
        match (vendor, device) {
            (0x10ec, 0xd723) => Some(Chip::Rtl8723d),
            (0x10ec, 0xb821) | (0x10ec, 0xc821) => Some(Chip::Rtl8821c),
            (0x10ec, 0xb822) => Some(Chip::Rtl8822b),
            (0x10ec, 0xc822) | (0x10ec, 0xc82f) => Some(Chip::Rtl8822c),
            _ => None,
        }
    }
    /// The USB dongles (rtw8723du.c, rtw8821cu.c, rtw8822bu.c,
    /// rtw8822cu.c device tables).
    pub fn from_usb(vendor: u16, product: u16) -> Option<Chip> {
        let c = match (vendor, product) {
            (0x0bda, 0xd723) | (0x7392, 0xd611) => Chip::Rtl8723d,
            (0x0bda, 0x2006 | 0x8731 | 0x8811 | 0xb820 | 0xb82b | 0xc80c | 0xc811 | 0xc820 | 0xc821 | 0xc82a | 0xc82b)
            | (0x2001, 0x331d)
            | (0x7392, 0xc811 | 0xd811) => Chip::Rtl8821c,
            (0x0bda, 0xb812 | 0xb82c | 0x2102 | 0xb81a)
            | (0x7392, 0xb822 | 0xc822 | 0xd822 | 0xe822 | 0xf822)
            | (0x0b05, 0x1841 | 0x184c | 0x19aa | 0x1870 | 0x1874)
            | (0x2001, 0x331e | 0x331c | 0x331f)
            | (0x13b1, 0x0043 | 0x0045)
            | (0x2357, 0x012d | 0x0138 | 0x0115 | 0x012e | 0x0116 | 0x0117)
            | (0x0846, 0x9055)
            | (0x0e66, 0x0025)
            | (0x04ca, 0x8602)
            | (0x20f4, 0x808a) => Chip::Rtl8822b,
            (0x0bda, 0xc82c | 0xc812 | 0xc82e | 0xd820 | 0xd82b) => Chip::Rtl8822c,
            _ => return None,
        };
        Some(c)
    }
    /// The name of the USB version.
    pub fn usb_name(self) -> &'static str {
        match self {
            Chip::Rtl8723d => "RTL8723DU",
            Chip::Rtl8821c => "RTL8821CU",
            Chip::Rtl8822b => "RTL8822BU",
            Chip::Rtl8822c => "RTL8822CU",
        }
    }
    /// Where a USB dongle keeps its MAC address in the logical eFuse.
    pub fn usb_mac_offset(self) -> usize {
        if self == Chip::Rtl8822c {
            0x157
        } else {
            0x107
        }
    }
    /// The power sequences of a USB dongle.
    pub fn power_usb(self, on: bool) -> &'static [Pwr] {
        match (self, on) {
            (Chip::Rtl8723d, true) => &POWER_ON_8723D_USB,
            (Chip::Rtl8723d, false) => &POWER_OFF_8723D_USB,
            (Chip::Rtl8821c, true) => &POWER_ON_8821C_USB,
            (Chip::Rtl8821c, false) => &POWER_OFF_8821C_USB,
            (Chip::Rtl8822b, true) => &POWER_ON_8822B_USB,
            (Chip::Rtl8822b, false) => &POWER_OFF_8822B_USB,
            (Chip::Rtl8822c, true) => &POWER_ON_8822C_USB,
            (Chip::Rtl8822c, false) => &POWER_OFF_8822C_USB,
        }
    }
    /// The FIFO of a USB dongle with `bulk_out` bulk OUT endpoints: the
    /// page table follows the endpoints (page_table[2..4]).
    pub fn fifo_usb(self, bulk_out: usize) -> Fifo {
        let n = match self {
            Chip::Rtl8723d => return FIFO_8723D,
            Chip::Rtl8821c => 16,
            Chip::Rtl8822b | Chip::Rtl8822c => 64,
        };
        let x = if self == Chip::Rtl8821c { 14 } else { 64 };
        // High, low, normal, extra.
        let q = match bulk_out {
            2 => [n, 0, n, 0],
            3 => [n, n, n, 0],
            _ => [n, n, n, x],
        };
        match self {
            Chip::Rtl8821c => fifo(65536, 16384, 8, 0, q),
            Chip::Rtl8822b => fifo(262144, 24576, 8, 0, q),
            _ => fifo(262144, 24576, 16, 50, q),
        }
    }
    /// Transmit descriptors a USB transfer may carry (usb_tx_agg_desc_num).
    pub fn usb_agg_desc(self) -> u8 {
        if self.wcpu_11n() {
            1
        } else {
            3
        }
    }
    /// How many 16-bit words of the transmit descriptor the USB checksum
    /// covers (the first 32 bytes; the whole 48 on the RTL8822C).
    pub fn checksum_words(self) -> usize {
        if self == Chip::Rtl8822c {
            24
        } else {
            16
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Chip::Rtl8723d => "RTL8723DE",
            Chip::Rtl8821c => "RTL8821CE",
            Chip::Rtl8822b => "RTL8822BE",
            Chip::Rtl8822c => "RTL8822CE",
        }
    }
    pub fn firmware(self) -> &'static str {
        match self {
            Chip::Rtl8723d => "rtw88/rtw8723d_fw.bin",
            Chip::Rtl8821c => "rtw88/rtw8821c_fw.bin",
            Chip::Rtl8822b => "rtw88/rtw8822b_fw.bin",
            Chip::Rtl8822c => "rtw88/rtw8822c_fw.bin",
        }
    }
    /// Physical, logical and protected eFuse sizes.
    pub fn efuse_sizes(self) -> (usize, usize, usize) {
        match self {
            Chip::Rtl8723d => (512, 512, 97),
            Chip::Rtl8821c => (512, 512, 96),
            Chip::Rtl8822b => (1024, 768, 96),
            Chip::Rtl8822c => (512, 768, 124),
        }
    }
    pub fn fifo(self) -> Fifo {
        match self {
            Chip::Rtl8723d => FIFO_8723D,
            Chip::Rtl8821c => FIFO_8821C,
            Chip::Rtl8822b => FIFO_8822B,
            Chip::Rtl8822c => FIFO_8822C,
        }
    }
    pub fn power_on(self) -> &'static [Pwr] {
        match self {
            Chip::Rtl8723d => &POWER_ON_8723D,
            Chip::Rtl8821c => &POWER_ON,
            Chip::Rtl8822b => &POWER_ON_8822B,
            Chip::Rtl8822c => &POWER_ON_8822C,
        }
    }
    pub fn power_off(self) -> &'static [Pwr] {
        match self {
            Chip::Rtl8723d => &POWER_OFF_8723D,
            Chip::Rtl8821c => &POWER_OFF,
            Chip::Rtl8822b => &POWER_OFF_8822B,
            Chip::Rtl8822c => &POWER_OFF_8822C,
        }
    }
    /// Steps of the eFuse power index per unit of the diffs, and the
    /// highest index.
    pub fn power_scale(self) -> (i32, i32) {
        match self {
            Chip::Rtl8723d | Chip::Rtl8821c | Chip::Rtl8822b => (1, 0x3f),
            Chip::Rtl8822c => (2, 0x7f),
        }
    }
    /// What init_system_cfg sets in the high byte of SYS_FUNC_EN.
    pub fn sys_func_en(self) -> u8 {
        match self {
            Chip::Rtl8822b => 0xDC,
            Chip::Rtl8723d => 0xFD,
            _ => 0xD8,
        }
    }
    /// The radio's serial write and direct read registers of a path
    /// (RTL8723D: no direct read, the radio is read through the serial
    /// interface, see [`RF_SIPI_READ_8723D`]).
    pub fn rf_regs(self, path: u8) -> (u16, u16) {
        let b = path as usize & 1;
        match self {
            Chip::Rtl8723d => ([0x0840, 0x0844][b], 0),
            Chip::Rtl8821c => (0x0C90, 0x2800),
            Chip::Rtl8822b => ([0x0C90, 0x0E90][b], [0x2800, 0x2C00][b]),
            Chip::Rtl8822c => ([0x1808, 0x4108][b], [0x3C00, 0x4C00][b]),
        }
    }
    /// The 802.11n chips: a WLAN CPU without the H2C queue, HIMR3, the
    /// section firmware download or the reserved firmware pages.
    pub fn wcpu_11n(self) -> bool {
        self == Chip::Rtl8723d
    }
    /// The transmit packet descriptor in bytes.
    pub fn tx_desc_size(self) -> usize {
        if self.wcpu_11n() {
            TX_DESC_11N
        } else {
            TX_DESC
        }
    }
}

/// RTL8723D radio reads through the serial interface, per path: HSSI
/// parameter 1 and 2, the LSSI read-back and the PI read-back registers
/// (rtw8723x_common.rf_sipi_addr).
pub const RF_SIPI_READ_8723D: [(u16, u16, u16, u16); 2] = [(0x0820, 0x0824, 0x08a0, 0x08b8), (0x0828, 0x082c, 0x08a4, 0x08bc)];

// ---------------------------------------------------------------------------
// Register tables.

/// What the chip is, as the table conditions see it.
#[derive(Clone, Copy, Debug)]
pub struct Cond {
    pub cut: u8,
    pub pkg: u8,
    pub intf: u8,
    pub rfe: u8,
}

impl Cond {
    /// `cut` from REG_SYS_CFG1, `pkg` from the eFuse, PCIe.
    pub fn new(cut: u8, pkg: u8, rfe: u8) -> Cond {
        Cond { cut: if cut == 0 { 15 } else { cut }, pkg: if pkg == 0 { 15 } else { pkg }, intf: 1, rfe }
    }
    /// The same on USB (INTF_USB) when `usb`.
    pub fn bus(mut self, usb: bool) -> Cond {
        if usb {
            self.intf = 2;
        }
        self
    }
    fn matches(&self, tile: u32) -> bool {
        let cut = ((tile >> 24) & 0xf) as u8;
        let pkg = ((tile >> 12) & 0xf) as u8;
        let intf = ((tile >> 8) & 0xf) as u8;
        let rfe = (tile & 0xff) as u8;
        (cut == 0 || cut == self.cut) && (pkg == 0 || pkg == self.pkg) && (intf == 0 || intf == self.intf) && rfe == self.rfe
    }
}

/// Walks a table of (address, value) pairs, giving each pair whose
/// condition holds to `f`.
pub fn walk(table: &[u32], c: Cond, mut f: impl FnMut(u32, u32)) {
    let mut pos = 0u32;
    let mut matched = true;
    let mut skipped = false;
    for &[a, d] in table.as_chunks::<2>().0 {
        if a & (1 << 31) != 0 {
            match (a >> 28) & 3 {
                3 => {
                    matched = true;
                    skipped = false;
                }
                2 => matched = !skipped,
                _ => pos = a,
            }
        } else if a & (1 << 30) != 0 {
            if !skipped {
                matched = c.matches(pos);
                skipped = matched;
            } else {
                matched = false;
            }
        } else if matched {
            f(a, d);
        }
    }
}

/// One step of a register table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Wait this many microseconds.
    Delay(u32),
    W8(u16, u8),
    W32(u16, u32),
    /// The bits of the mask set to the value (already shifted).
    Mask(u16, u32, u32),
    /// Radio register: path (0 A, 1 B), address, 20 bits.
    Rf(u8, u8, u32),
}

pub fn mac_op(a: u32, d: u32) -> Op {
    Op::W8(a as u16, d as u8)
}

pub fn bb_op(a: u32, d: u32) -> Op {
    match a {
        0xfe => Op::Delay(50_000),
        0xfd => Op::Delay(5_000),
        0xfc => Op::Delay(1_000),
        0xfb => Op::Delay(50),
        0xfa => Op::Delay(5),
        0xf9 => Op::Delay(1),
        _ => Op::W32(a as u16, d),
    }
}

pub fn rf_op(path: u8, a: u32, d: u32) -> Op {
    match a {
        0xffe => Op::Delay(50_000),
        0xfe => Op::Delay(100),
        _ => Op::Rf(path, a as u8, d & 0xfffff),
    }
}

/// Every step of the chip's tables, in the order Linux loads them.
pub fn tables(chip: Chip, c: Cond) -> Vec<Op> {
    match chip {
        Chip::Rtl8723d => tables_8723d(c),
        Chip::Rtl8821c => tables_8821c(c),
        Chip::Rtl8822b => tables_8822b(c),
        Chip::Rtl8822c => tables_8822c(c),
    }
}

/// RTL8822B: MAC, baseband, AGC, radio A; radio B comes from
/// [`rf_b_8822b`] on two-path cards (Linux loads rf_path_num paths).
fn tables_8822b(c: Cond) -> Vec<Op> {
    let mut v = Vec::new();
    walk(&table8822b::MAC, c, |a, d| v.push(mac_op(a, d)));
    walk(&table8822b::BB, c, |a, d| v.push(bb_op(a, d)));
    walk(&table8822b::AGC, c, |a, d| v.push(bb_op(a, d)));
    walk(&table8822b::RF_A, c, |a, d| {
        v.push(rf_op(0, a, d));
        v.push(Op::Delay(1));
    });
    v
}

pub fn rf_b_8822b(c: Cond) -> Vec<Op> {
    let mut v = Vec::new();
    walk(&table8822b::RF_B, c, |a, d| {
        v.push(rf_op(1, a, d));
        v.push(Op::Delay(1));
    });
    v
}

/// RTL8723D: MAC, baseband, AGC, radio A.
fn tables_8723d(c: Cond) -> Vec<Op> {
    let mut v = Vec::new();
    walk(&table8723d::MAC, c, |a, d| v.push(mac_op(a, d)));
    walk(&table8723d::BB, c, |a, d| v.push(bb_op(a, d)));
    walk(&table8723d::AGC, c, |a, d| v.push(bb_op(a, d)));
    walk(&table8723d::RF_A, c, |a, d| {
        v.push(rf_op(0, a, d));
        v.push(Op::Delay(1));
    });
    v
}

fn tables_8821c(c: Cond) -> Vec<Op> {
    let mut v = Vec::new();
    walk(&table8821c::MAC, c, |a, d| v.push(mac_op(a, d)));
    walk(&table8821c::BB, c, |a, d| v.push(bb_op(a, d)));
    walk(&table8821c::AGC, c, |a, d| v.push(bb_op(a, d)));
    if c.rfe == 2 || c.rfe == 4 {
        walk(&table8821c::AGC_BTG_TYPE2, c, |a, d| v.push(bb_op(a, d)));
    }
    walk(&table8821c::RF_A, c, |a, d| {
        v.push(rf_op(0, a, d));
        v.push(Op::Delay(1));
    });
    v
}

/// RTL8822C: baseband, AGC, the calibration init (behind its enable bits),
/// then radio B and radio A (Linux loads rf_tbl[] in that order).
fn tables_8822c(c: Cond) -> Vec<Op> {
    let mut v = Vec::new();
    walk(&table8822c::BB, c, |a, d| v.push(bb_op(a, d)));
    walk(&table8822c::AGC, c, |a, d| v.push(bb_op(a, d)));
    v.push(Op::Mask(0x1e24, 1 << 17, 1 << 17));
    v.push(Op::Mask(0x1cd0, 0xf000_0000, 0x7000_0000));
    walk(&table8822c::CAL_INIT, c, |a, d| v.push(bb_op(a, d)));
    for (path, t) in [(1u8, &table8822c::RF_B[..]), (0, &table8822c::RF_A[..])] {
        walk(t, c, |a, d| {
            v.push(rf_op(path, a, d));
            v.push(Op::Delay(1));
        });
    }
    v
}

// ---------------------------------------------------------------------------
// eFuse.

/// The logical map out of the physical eFuse bytes.
pub fn efuse_logical(phy: &[u8], chip: Chip) -> Option<Vec<u8>> {
    let (phys, log_size, protect) = chip.efuse_sizes();
    let mut log = alloc::vec![0xffu8; log_size];
    let end = phy.len().min(phys - protect);
    let mut i = 0;
    while i + 1 < end {
        let (h1, h2) = (phy[i], phy[i + 1]);
        if h1 == 0xff || ((h1 & 0x1f) == 0xf && h2 == 0xff) {
            break;
        }
        let (blk, word_en) = if h1 & 0x1f == 0xf {
            i += 2;
            ((((h2 & 0xf0) >> 1) | ((h1 >> 5) & 7)) as usize, h2 & 0xf)
        } else {
            i += 1;
            (((h1 & 0xf0) >> 4) as usize, h1 & 0xf)
        };
        for w in 0..4 {
            if word_en & (1 << w) != 0 {
                continue;
            }
            let l = (blk << 3) + (w << 1);
            if i + 1 >= end || l + 1 >= log_size {
                return None;
            }
            log[l] = phy[i];
            log[l + 1] = phy[i + 1];
            i += 2;
        }
    }
    Some(log)
}

/// The power indexes of one path, 2.4 and 5 GHz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TxPower {
    pub cck: [u8; 6],
    pub bw40_2g: [u8; 5],
    pub ofdm_diff_2g: i8,
    pub bw20_diff_2g: i8,
    pub bw40_5g: [u8; 14],
    pub ofdm_diff_5g: i8,
    pub bw20_diff_5g: i8,
}

fn nibble(v: u8) -> i8 {
    ((v << 4) as i8) >> 4
}

/// What the driver uses of the eFuse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Efuse {
    pub mac: [u8; 6],
    pub rfe: u8,
    pub pkg: u8,
    pub rfe_btg: bool,
    pub xtal: u8,
    pub thermal: u8,
    pub swing_2g: u8,
    pub swing_5g: u8,
    pub channel_plan: u8,
    /// Path A (RTL8821C: the 2.4 GHz part from path B on rfe 2 and 4).
    pub power: TxPower,
    /// Path B (RTL8822C).
    pub power_b: TxPower,
    /// RTL8723D: the AFE option (0x04) and the Bluetooth setting (0xc3,
    /// bit 0 the antenna shared, bit 6 the auxiliary antenna).
    pub afe: u8,
    pub bt_setting: u8,
}

/// One path's power block (struct rtw_txpwr_idx, 42 bytes).
fn txpwr(log: &[u8], two: usize, five: usize) -> TxPower {
    let mut p = TxPower::default();
    p.cck.copy_from_slice(&log[two..two + 6]);
    p.bw40_2g.copy_from_slice(&log[two + 6..two + 11]);
    p.ofdm_diff_2g = nibble(log[two + 11]);
    p.bw20_diff_2g = nibble(log[two + 11] >> 4);
    p.bw40_5g.copy_from_slice(&log[five..five + 14]);
    p.ofdm_diff_5g = nibble(log[five + 14]);
    p.bw20_diff_5g = nibble(log[five + 14] >> 4);
    p
}

pub fn efuse_parse(log: &[u8], chip: Chip) -> Option<Efuse> {
    let path = |p: usize| 0x10 + p * 42;
    match chip {
        Chip::Rtl8723d => {
            if log.len() < 0xd6 {
                return None;
            }
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&log[0xd0..0xd6]);
            Some(Efuse {
                mac,
                rfe: 0,
                pkg: 0,
                rfe_btg: log[0xc3] & 1 != 0,
                xtal: log[0xb9],
                thermal: log[0xba],
                swing_2g: log[0xc6],
                swing_5g: 0,
                channel_plan: log[0xb8],
                power: txpwr(log, path(0), path(0) + 15),
                power_b: TxPower::default(),
                afe: log[0x04],
                bt_setting: log[0xc3],
            })
        }
        Chip::Rtl8821c => {
            if log.len() < 0xd6 {
                return None;
            }
            let rfe = log[0xca] & 0x1f;
            let two = if rfe == 2 || rfe == 4 { path(1) } else { path(0) };
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&log[0xd0..0xd6]);
            Some(Efuse {
                mac,
                rfe,
                pkg: (log[0xca] >> 5) & 1,
                rfe_btg: matches!(rfe, 2 | 4 | 7 | 0xa | 0xc | 0xf),
                xtal: log[0xb9],
                thermal: log[0xba],
                swing_2g: log[0xc6],
                swing_5g: log[0xc7],
                channel_plan: log[0xb8],
                power: txpwr(log, two, path(0) + 15),
                power_b: TxPower::default(),
                afe: 0,
                bt_setting: 0,
            })
        }
        Chip::Rtl8822b => {
            if log.len() < 0xd6 {
                return None;
            }
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&log[0xd0..0xd6]);
            Some(Efuse {
                mac,
                rfe: log[0xca],
                pkg: 0,
                rfe_btg: false,
                xtal: log[0xb9],
                thermal: log[0xba],
                swing_2g: log[0xc6],
                swing_5g: log[0xc7],
                channel_plan: log[0xb8],
                power: txpwr(log, path(0), path(0) + 15),
                power_b: txpwr(log, path(1), path(1) + 15),
                afe: 0,
                bt_setting: 0,
            })
        }
        Chip::Rtl8822c => {
            if log.len() < 0x126 {
                return None;
            }
            let mut mac = [0u8; 6];
            mac.copy_from_slice(&log[0x120..0x126]);
            Some(Efuse {
                mac,
                rfe: log[0xca],
                pkg: 0,
                rfe_btg: false,
                xtal: log[0xb9] & 0x7f,
                thermal: log[0xd0],
                swing_2g: log[0xc6],
                swing_5g: log[0xc7],
                channel_plan: log[0xb8],
                power: txpwr(log, path(0), path(0) + 15),
                power_b: txpwr(log, path(1), path(1) + 15),
                afe: 0,
                bt_setting: 0,
            })
        }
    }
}

/// True if the address can be a card's own (not group, not all ones or zeros).
pub fn mac_valid(m: &[u8; 6]) -> bool {
    m[0] & 1 == 0 && *m != [0; 6] && *m != [0xff; 6]
}

// ---------------------------------------------------------------------------
// Transmit power.

/// The rate group of a channel (phy.c, rtw_get_channel_group).
pub fn channel_group(ch: u8, cck: bool) -> usize {
    match ch {
        1 | 2 | 36..=42 => 0,
        3..=5 | 44..=50 => 1,
        6..=8 | 52..=58 => 2,
        9..=11 | 60..=64 => 3,
        12 | 13 | 100..=106 => 4,
        14 => {
            if cck {
                5
            } else {
                4
            }
        }
        108..=114 => 5,
        116..=122 => 6,
        124..=130 => 7,
        132..=138 => 8,
        140..=144 => 9,
        149..=155 => 10,
        157..=163 => 11,
        165..=171 => 12,
        173..=177 => 13,
        _ => 0,
    }
}

/// The power index of every rate 0..20 (CCK 1-11M, OFDM 6-54M, MCS0-7) at
/// 20 MHz on a channel.
pub fn power_indexes(p: &TxPower, ch: u8, chip: Chip) -> [u8; 20] {
    let (f, max) = chip.power_scale();
    let clamp = |v: i32| v.clamp(0, max) as u8;
    let mut out = [0u8; 20];
    if ch <= 14 {
        let cck = p.cck[channel_group(ch, true)] as i32;
        let bw40 = p.bw40_2g[channel_group(ch, false).min(4)] as i32;
        for r in out.iter_mut().take(4) {
            *r = clamp(cck);
        }
        for r in out.iter_mut().take(12).skip(4) {
            *r = clamp(bw40 + f * p.ofdm_diff_2g as i32);
        }
        for r in out.iter_mut().skip(12) {
            *r = clamp(bw40 + f * p.bw20_diff_2g as i32);
        }
    } else {
        let bw40 = p.bw40_5g[channel_group(ch, false)] as i32;
        for r in out.iter_mut().take(12).skip(4) {
            *r = clamp(bw40 + f * p.ofdm_diff_5g as i32);
        }
        for r in out.iter_mut().skip(12) {
            *r = clamp(bw40 + f * p.bw20_diff_5g as i32);
        }
    }
    out
}

/// RTL8822C transmit power: per path a CCK reference (the 11M index) and
/// an OFDM one (MCS7), and per rate the smaller of the paths' differences,
/// four rates to a word at 0x3a00 (rtw8822c_set_tx_power_index).
pub struct Power8822c {
    pub cck_ref: [u8; 2],
    pub ofdm_ref: [u8; 2],
    pub diffs: [u32; 5],
}

pub fn power_8822c(paths: &[[u8; 20]]) -> Power8822c {
    let mut r = Power8822c { cck_ref: [0; 2], ofdm_ref: [0; 2], diffs: [0; 5] };
    for (i, p) in paths.iter().enumerate().take(2) {
        r.cck_ref[i] = p[3];
        r.ofdm_ref[i] = p[19];
    }
    for rate in 0..20 {
        let mut d = i32::MAX;
        for (i, p) in paths.iter().enumerate().take(2) {
            let rf = if rate < 4 { r.cck_ref[i] } else { r.ofdm_ref[i] };
            d = d.min(p[rate] as i32 - rf as i32);
        }
        if d == i32::MAX {
            d = 0;
        }
        r.diffs[rate / 4] |= ((d as u32) & 0x7f) << ((rate % 4) * 8);
    }
    r
}

/// The baseband swing (0xc1c bits 31:21) from the eFuse setting.
pub fn swing(setting: u8) -> u32 {
    const T: [u32; 4] = [0x200, 0x16a, 0x101, 0xb6];
    let s = if setting > 9 { 0 } else { setting };
    T[(s / 3) as usize]
}

// ---------------------------------------------------------------------------
// Firmware.

/// The firmware's sections, after the 64-byte header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FwInfo {
    pub version: u16,
    pub sub: u8,
    pub h2c_fmt: u16,
    /// (file offset, length with the 8-byte checksum, destination).
    pub sections: [(usize, usize, u32); 3],
    pub count: usize,
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub fn fw_parse(b: &[u8]) -> Result<FwInfo, &'static str> {
    if b.len() < 64 {
        return Err("too short");
    }
    let dmem = (le32(b, 0x24) as usize, le32(b, 0x20));
    let imem = (le32(b, 0x30) as usize, le32(b, 0x3c));
    let emem = (le32(b, 0x34) as usize, le32(b, 0x38));
    let has_emem = b[0x18] & (1 << 4) != 0;
    let mut total = 64 + dmem.0 + 8 + imem.0 + 8;
    if has_emem {
        total += emem.0 + 8;
    }
    if dmem.0 == 0 || imem.0 == 0 || total != b.len() {
        return Err("sizes do not add up");
    }
    let mut sections = [(0, 0, 0); 3];
    let mut off = 64;
    let mut count = 0;
    for (len, addr) in [dmem, imem, emem].into_iter().take(if has_emem { 3 } else { 2 }) {
        sections[count] = (off, len + 8, addr & 0x7fff_ffff);
        off += len + 8;
        count += 1;
    }
    Ok(FwInfo {
        version: u16::from_le_bytes([b[4], b[5]]),
        sub: b[6],
        h2c_fmt: u16::from_le_bytes([b[0x1c], b[0x1d]]),
        sections,
        count,
    })
}

/// The 32-byte header of the 802.11n firmware (one image, written to the
/// card in 4 KiB pages): version, sub-version and where the code starts.
pub const FW_HDR_11N: usize = 32;

pub fn fw_parse_11n(b: &[u8]) -> Result<FwInfo, &'static str> {
    if b.len() <= FW_HDR_11N {
        return Err("too short");
    }
    // Linux checks nothing more; the signature (0x23D1 for the RTL8723D)
    // tells a wrong file apart.
    if b[1] != 0x23 {
        return Err("not an 802.11n image");
    }
    let len = b.len() - FW_HDR_11N;
    Ok(FwInfo {
        version: u16::from_le_bytes([b[4], b[5]]),
        sub: b[6],
        h2c_fmt: 0,
        sections: [(FW_HDR_11N, len, 0), (0, 0, 0), (0, 0, 0)],
        count: 1,
    })
}

// ---------------------------------------------------------------------------
// The FIFO (mac.c, rtw_set_trx_fifo_info, and the chips' page tables).

pub const PAGE: u32 = 128;

/// Where the reserved pages are and how the queues share the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fifo {
    pub txff_pages: u32,
    pub rxff_size: u32,
    /// The first reserved page (the driver's).
    pub boundary: u32,
    pub h2cq: u32,
    pub fw_txbuf: u32,
    /// High, low, normal, extra queue pages; the rest is public.
    pub queues: [u32; 4],
    pub pub_pages: u32,
}

/// Reserved pages from the top: CSI buffer, firmware TX buffer 4, CPU
/// instructions 0, H2C queue 8, H2C static info 8, extra info 24, driver.
const fn fifo(txff_size: u32, rxff_size: u32, drv: u32, csi: u32, queues: [u32; 4]) -> Fifo {
    let txff_pages = txff_size / PAGE;
    let boundary = txff_pages - (drv + 24 + 8 + 8 + 4 + csi);
    let fw_txbuf = txff_pages - csi - 4;
    let h2cq = fw_txbuf - 8;
    let pub_pages = boundary - queues[0] - queues[1] - queues[2] - queues[3] - 1;
    Fifo { txff_pages, rxff_size, boundary, h2cq, fw_txbuf, queues, pub_pages }
}

pub const FIFO_8821C: Fifo = fifo(65536, 16384, 8, 0, [16, 16, 16, 14]);
pub const FIFO_8822B: Fifo = fifo(262144, 24576, 8, 0, [64, 64, 64, 64]);
pub const FIFO_8822C: Fifo = fifo(262144, 24576, 16, 50, [64, 64, 64, 64]);

/// RTL8723D (802.11n): only the driver's 8 reserved pages at the top of
/// the 256, then high 12, normal 2, low 2, extra 0 and one gap page; no H2C
/// queue nor firmware buffer in the FIFO (rtw_set_trx_fifo_info).
pub const FIFO_8723D: Fifo = Fifo {
    txff_pages: 256,
    rxff_size: 16384,
    boundary: 248,
    h2cq: 0,
    fw_txbuf: 0,
    queues: [12, 2, 2, 0],
    pub_pages: 248 - 12 - 2 - 2 - 1,
};

/// The receive buffer the firmware keeps for its reports, at the top of
/// the RX FIFO (REPORT_BUF).
pub const REPORT_BUF: u32 = 128;

/// TXDMA_PQ_MAP: HI high (3), MG extra (0), BK low (1), BE low (1),
/// VI normal (2), VO normal (2).
pub const PQ_MAP: u16 = (3 << 14) | (1 << 10) | (1 << 8) | (2 << 6) | (2 << 4);

/// The DMA queue of each traffic queue (rqpn_table): VO, VI, BE, BK, MG,
/// HI; 0 extra, 1 low, 2 normal, 3 high. PCIe takes the one of four
/// endpoints; a USB dongle the one of its bulk OUT endpoints.
pub fn rqpn(bulk_out: usize) -> [u8; 6] {
    match bulk_out {
        2 => [2, 2, 2, 3, 3, 3],
        3 => [2, 2, 1, 1, 3, 3],
        _ => [2, 2, 1, 1, 0, 3],
    }
}

/// TXDMA_PQ_MAP for `bulk_out` endpoints.
pub fn pq_map(bulk_out: usize) -> u16 {
    let m = rqpn(bulk_out);
    (m[5] as u16) << 14 | (m[4] as u16) << 12 | (m[3] as u16) << 10 | (m[2] as u16) << 8 | (m[1] as u16) << 6 | (m[0] as u16) << 4
}

/// The bulk OUT endpoint (index among the interface's bulk OUT endpoints)
/// a frame of `qsel` goes to (usb.c, rtw_usb_parse): high queue the first,
/// normal the second, low the third, extra the fourth.
pub fn usb_out_index(bulk_out: usize, q: u8) -> usize {
    let m = rqpn(bulk_out);
    let dma = match q {
        0 | 3 => m[2],
        1 | 2 => m[3],
        4 | 5 => m[1],
        6 | 7 => m[0],
        qsel::MGMT => m[4],
        _ => m[5],
    };
    let i = match dma {
        3 => 0,
        2 => 1,
        1 => 2,
        _ => 3,
    };
    i.min(bulk_out.max(1) - 1)
}

/// The USB transmit descriptor checksum (tx.h, fill_txdesc_checksum_common):
/// the XOR of the first `words` 16-bit words, with the checksum field of
/// word 7 zero, into word 7 bits 0-15; `agg` packets in the transfer go in
/// bits 24-31.
pub fn usb_checksum(desc: &mut [u8], words: usize, agg: u8) {
    desc[28] = 0;
    desc[29] = 0;
    desc[31] = agg;
    let mut x = 0u16;
    for c in desc[..words * 2].as_chunks::<2>().0 {
        x ^= u16::from_le_bytes(*c);
    }
    desc[28..30].copy_from_slice(&x.to_le_bytes());
}

/// Where the next packet of a USB receive transfer starts, after one whose
/// descriptor gave `rx` (rx packets are aligned to 8 bytes).
pub fn usb_rx_next(rx: &Rx) -> usize {
    (rx.start + rx.len + 7) & !7
}

// ---------------------------------------------------------------------------
// Power sequences (rtw8821c.c, PCIe or every interface).

/// One step: offset, mask, value; or a poll (offset, mask, value), or a
/// delay of microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pwr {
    W(u16, u8, u8),
    Poll(u16, u8, u8),
    /// Microseconds.
    Delay(u16),
}

use Pwr::{Delay, Poll, W};

const B0: u8 = 1;
const B1: u8 = 2;
const B2: u8 = 4;
const B3: u8 = 8;
const B4: u8 = 16;
const B5: u8 = 32;
const B6: u8 = 64;
const B7: u8 = 128;

pub static POWER_ON: [Pwr; 18] = [
    W(0x05, B3 | B4 | B7, 0),
    W(0x300, 0xff, 0),
    W(0x301, 0xff, 0),
    W(0x05, B4 | B3 | B2, 0),
    W(0x75, B0, B0),
    Poll(0x06, B1, B1),
    W(0x75, B0, 0),
    W(0x06, B0, B0),
    W(0x05, B7, 0),
    W(0x05, B4 | B3, 0),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x20, B3, B3),
    W(0x74, B5, B5),
    W(0x22, B1, 0),
    W(0x62, B7 | B6 | B5, B7 | B6 | B5),
    W(0x61, B7 | B6 | B5, 0),
    W(0x7C, B1, 0),
];

pub static POWER_OFF: [Pwr; 12] = [
    W(0x93, B3, 0),
    W(0x1F, 0xff, 0),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x02, B1, 0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x20, B3, 0),
    W(0x67, B5, 0),
    W(0x05, B2, B2),
    W(0x81, B7 | B6, 0),
    W(0x90, B1, 0),
];

/// RTL8822B, PCIe: card disabled to card emulation to active. The writes
/// to 0x10A8-0x10AA after 0x20 are for cut C only: [`CUT_C_8822B`],
/// written once the sequence is done.
pub static POWER_ON_8822B: [Pwr; 19] = [
    W(0x05, B3 | B4 | B7, 0),
    W(0x300, 0xff, 0),
    W(0x301, 0xff, 0),
    W(0x12, B1, 0),
    W(0x12, B0, B0),
    W(0x05, B4 | B3 | B2, 0),
    W(0x75, B0, B0),
    Poll(0x06, B1, B1),
    W(0x75, B0, 0),
    W(0x06, B0, B0),
    W(0x05, B7, 0),
    W(0x05, B4 | B3, 0),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x20, B3, B3),
    W(0x29, 0xff, 0xF9),
    W(0x24, B2, 0),
    W(0x74, B5, B5),
    W(0xAF, B5, B5),
];

/// Written after POWER_ON_8822B on cut C.
pub static CUT_C_8822B: [Pwr; 3] = [W(0x10A8, 0xff, 0), W(0x10A9, 0xff, 0xef), W(0x10AA, 0xff, 0x0c)];

/// RTL8822B, PCIe: active to card emulation to card disabled.
pub static POWER_OFF_8822B: [Pwr; 13] = [
    W(0x93, B3, 0),
    W(0x1F, 0xff, 0),
    W(0xEF, 0xff, 0),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x02, B1, 0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x20, B3, 0),
    W(0x67, B5, 0),
    W(0x05, B2, B2),
    W(0x81, B7 | B6, 0),
    W(0x90, B1, 0),
];

/// RTL8822C, PCIe: card disabled to card emulation to active.
pub static POWER_ON_8822C: [Pwr; 23] = [
    W(0x2E, B2, B2),
    W(0x2D, B0, 0),
    W(0x7F, B7, 0),
    W(0x05, B3 | B4 | B7, 0),
    W(0x05, B4 | B3 | B2, 0),
    W(0x75, B0, B0),
    Poll(0x06, B1, B1),
    W(0x75, B0, 0),
    W(0x2E, B3, 0),
    W(0x06, B0, B0),
    W(0x05, B4 | B3, 0),
    W(0x1018, B2, B2),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x74, B5, B5),
    W(0x71, B4, 0),
    W(0x62, B7 | B6 | B5, B7 | B6 | B5),
    W(0x61, B7 | B6 | B5, 0),
    W(0x1F, B7 | B6, B7),
    W(0xEF, B7 | B6, B7),
    W(0x1045, B4, B4),
    W(0x10, B2, B2),
    W(0x1064, B1, B1),
];

/// RTL8822C, PCIe: active to card emulation to card disabled.
pub static POWER_OFF_8822C: [Pwr; 15] = [
    W(0x93, B3, 0),
    W(0x1F, 0xff, 0),
    W(0xEF, 0xff, 0),
    W(0x1045, B4, 0),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x02, B1, 0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x67, B5, 0),
    W(0x81, B7 | B6, 0),
    W(0x90, B1, 0),
    W(0x92, 0xff, 0x20),
    W(0x93, 0xff, 0x04),
    W(0x05, B2, B2),
];

/// RTL8723D, PCIe: card disabled to card emulation to active
/// (trans_carddis_to_cardemu_8723d, trans_cardemu_to_act_8723d; the test
/// cut's write to 0x68 left out).
pub static POWER_ON_8723D: [Pwr; 24] = [
    W(0x05, B3 | B7, 0),
    W(0x05, B3 | B4, 0),
    W(0x301, 0xff, 0),
    W(0x05, B4 | B3 | B2, 0),
    W(0x75, B0, B0),
    Poll(0x06, B1, B1),
    W(0x75, B0, 0),
    W(0x06, B0, B0),
    Poll(0x05, B1 | B0, 0),
    W(0x05, B7, 0),
    W(0x05, B4 | B3, 0),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x10, B6, B6),
    W(0x49, B1, B1),
    W(0x63, B1, B1),
    W(0x62, B1, 0),
    W(0x58, B0, B0),
    W(0x5A, B1, B1),
    W(0x69, B6, B6),
    W(0x1f, 0xff, 0),
    W(0x77, 0xff, 0),
    W(0x1f, 0xff, 7),
    W(0x77, 0xff, 7),
];

/// RTL8723D, PCIe: active to low power, pre card-disable, card emulation,
/// card disabled, post card-disable.
pub static POWER_OFF_8723D: [Pwr; 24] = [
    W(0x301, 0xff, 0xff),
    W(0x522, 0xff, 0xff),
    Poll(0x5F8, 0xff, 0),
    Poll(0x5F9, 0xff, 0),
    Poll(0x5FA, 0xff, 0),
    Poll(0x5FB, 0xff, 0),
    W(0x02, B0, 0),
    W(0x02, B1, 0),
    W(0x100, 0xff, 0x03),
    W(0x101, B1, 0),
    W(0x553, B5, B5),
    W(0x03, B2, 0),
    W(0x80, 0xff, 0),
    W(0x02, B0, 0),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x10, B6, 0),
    W(0x05, B2, B2),
    W(0x05, B3 | B4, B3 | B4),
    W(0x1D, B0, 0),
    W(0x1D, B0, B0),
    W(0x1C, 0xff, 0x0E),
];

// The USB power sequences (the RTW_PWR_INTF_USB_MSK rows of the same
// tables). The RTL8822B cut C rows are [`CUT_C_8822B`], as on PCIe.

pub static POWER_ON_8821C_USB: [Pwr; 15] = [
    W(0x4A, B0, 0),
    W(0x05, B3 | B4 | B7, 0),
    W(0x20, B0, B0),
    Delay(1000),
    W(0x00, B5, 0),
    W(0x05, B4 | B3 | B2, 0),
    Poll(0x06, B1, B1),
    W(0x06, B0, B0),
    W(0x05, B7, 0),
    W(0x05, B4 | B3, 0),
    W(0x10C3, B0, B0),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x20, B3, B3),
    W(0x7C, B1, 0),
];

pub static POWER_OFF_8821C_USB: [Pwr; 16] = [
    W(0x93, B3, 0),
    W(0x1F, 0xff, 0),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x02, B1, 0),
    W(0x10C3, B0, 0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x20, B3, 0),
    W(0x00, B5, B5),
    W(0x07, 0xff, 0x20),
    W(0x67, B5, 0),
    W(0x4A, B0, 0),
    W(0x81, B7 | B6, 0),
    W(0x05, B3 | B4, B3),
    W(0x90, B1, 0),
];

pub static POWER_ON_8822B_USB: [Pwr; 20] = [
    W(0x4A, B0, 0),
    W(0x05, B3 | B4 | B7, 0),
    W(0x12, B1, 0),
    W(0x12, B0, B0),
    W(0x20, B0, B0),
    Delay(1000),
    W(0x00, B5, 0),
    W(0x05, B4 | B3 | B2, 0),
    Poll(0x06, B1, B1),
    W(0xFF1A, 0xff, 0),
    W(0x06, B0, B0),
    W(0x05, B7, 0),
    W(0x05, B4 | B3, 0),
    W(0x10C3, B0, B0),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x20, B3, B3),
    W(0x29, 0xff, 0xF9),
    W(0x24, B2, 0),
    W(0xAF, B5, B5),
];

pub static POWER_OFF_8822B_USB: [Pwr; 18] = [
    W(0x93, B3, 0),
    W(0x1F, 0xff, 0),
    W(0xEF, 0xff, 0),
    W(0xFF1A, 0xff, 0x30),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x02, B1, 0),
    W(0x10C3, B0, 0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x20, B3, 0),
    W(0x00, B5, B5),
    W(0x07, 0xff, 0x20),
    W(0x67, B5, 0),
    W(0x4A, B0, 0),
    W(0x81, B7 | B6, 0),
    W(0x05, B3 | B4, B3),
    W(0x90, B1, 0),
];

pub static POWER_ON_8822C_USB: [Pwr; 20] = [
    W(0x2E, B2, B2),
    W(0x2D, B0, 0),
    W(0x7F, B7, 0),
    W(0x4A, B0, 0),
    W(0x05, B3 | B4 | B7, 0),
    W(0x00, B5, 0),
    W(0x05, B4 | B3 | B2, 0),
    Poll(0x06, B1, B1),
    W(0xFF1A, 0xff, 0),
    W(0x2E, B3, 0),
    W(0x06, B0, B0),
    W(0x05, B4 | B3, 0),
    W(0x1018, B2, B2),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x1F, B7 | B6, B7),
    W(0xEF, B7 | B6, B7),
    W(0x1045, B4, B4),
    W(0x10, B2, B2),
    W(0x1064, B1, B1),
];

pub static POWER_OFF_8822C_USB: [Pwr; 17] = [
    W(0x93, B3, 0),
    W(0x1F, 0xff, 0),
    W(0xEF, 0xff, 0),
    W(0x1045, B4, 0),
    W(0xFF1A, 0xff, 0x30),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x02, B1, 0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x00, B5, B5),
    W(0x07, 0xff, 0x00),
    W(0x67, B5, 0),
    W(0x4A, B0, 0),
    W(0x81, B7 | B6, 0),
    W(0x90, B1, 0),
    W(0x05, B3 | B4, B3),
];

pub static POWER_ON_8723D_USB: [Pwr; 25] = [
    W(0x05, B3 | B7, 0),
    W(0x4A, B0, 0),
    W(0x05, B3 | B4, 0),
    W(0x20, B0, B0),
    Delay(1000),
    W(0x00, B5, 0),
    W(0x05, B4 | B3 | B2, 0),
    Poll(0x06, B1, B1),
    W(0x06, B0, B0),
    Poll(0x05, B1 | B0, 0),
    W(0x05, B7, 0),
    W(0x05, B4 | B3, 0),
    W(0x05, B0, B0),
    Poll(0x05, B0, 0),
    W(0x10, B6, B6),
    W(0x49, B1, B1),
    W(0x63, B1, B1),
    W(0x62, B1, 0),
    W(0x58, B0, B0),
    W(0x5A, B1, B1),
    W(0x69, B6, B6),
    W(0x1F, 0xff, 0x00),
    W(0x77, 0xff, 0x00),
    W(0x1F, 0xff, 0x07),
    W(0x77, 0xff, 0x07),
];

pub static POWER_OFF_8723D_USB: [Pwr; 26] = [
    W(0x522, 0xff, 0xff),
    Poll(0x5F8, 0xff, 0),
    Poll(0x5F9, 0xff, 0),
    Poll(0x5FA, 0xff, 0),
    Poll(0x5FB, 0xff, 0),
    W(0x02, B0, 0),
    Delay(2),
    W(0x02, B1, 0),
    W(0x100, 0xff, 0x03),
    W(0x101, B1, 0),
    W(0x553, B5, B5),
    W(0x03, B2, 0),
    W(0x80, 0xff, 0),
    W(0x02, B0, 0),
    W(0x49, B1, 0),
    W(0x06, B0, B0),
    W(0x05, B1, B1),
    Poll(0x05, B1, 0),
    W(0x10, B6, 0),
    W(0x00, B5, B5),
    W(0x20, B0, 0),
    W(0x05, B3 | B4, B3),
    W(0x4A, B0, 1),
    W(0x1D, B0, 0),
    W(0x1D, B0, B0),
    W(0x1C, 0xff, 0x0E),
];

// ---------------------------------------------------------------------------
// Descriptors.

pub const TX_DESC: usize = 48;
/// The 802.11n chips' transmit descriptor: the same words, two fewer.
pub const TX_DESC_11N: usize = 40;
pub const RX_DESC: usize = 24;

pub mod qsel {
    pub const BE: u8 = 0x00;
    pub const BEACON: u8 = 0x10;
    pub const HIGH: u8 = 0x11;
    pub const MGMT: u8 = 0x12;
    pub const H2C: u8 = 0x13;
}

pub mod rate {
    pub const CCK1M: u8 = 0x00;
    pub const OFDM6M: u8 = 0x04;
    pub const OFDM24M: u8 = 0x08;
    pub const RATEID_G: u8 = 7;
    pub const RATEID_B_20M: u8 = 8;
    pub const RATEID_BG: u8 = 6;
}

/// What goes into a transmit descriptor.
#[derive(Clone, Copy, Debug, Default)]
pub struct TxInfo {
    pub size: u16,
    pub offset: u8,
    pub qsel: u8,
    pub macid: u8,
    pub rate_id: u8,
    pub rate: u8,
    pub bmc: bool,
    pub fixed_rate: bool,
    pub hw_seq: bool,
}

impl TxInfo {
    /// A frame of `size` bytes sent at one fixed legacy rate on `ch`, with
    /// a 48-byte descriptor ([`TxInfo::offset`] is the descriptor size).
    pub fn frame(size: u16, qsel: u8, ch: u8, group: bool, data: bool) -> TxInfo {
        let (rate, rate_id) = if ch > 14 {
            (if data { rate::OFDM24M } else { rate::OFDM6M }, rate::RATEID_G)
        } else if data {
            (rate::OFDM24M, rate::RATEID_BG)
        } else {
            (rate::CCK1M, rate::RATEID_B_20M)
        };
        TxInfo { size, offset: TX_DESC as u8, qsel, macid: 0, rate_id, rate, bmc: group, fixed_rate: true, hw_seq: true }
    }
}

/// The transmit descriptor (tx.c, rtw_tx_fill_tx_desc), 48 bytes; the
/// 802.11n chips take the first [`TX_DESC_11N`] (no checksum on PCIe).
pub fn tx_desc(t: &TxInfo) -> [u8; TX_DESC] {
    let mut w = [0u32; 12];
    w[0] = t.size as u32 | (t.offset as u32) << 16 | (t.bmc as u32) << 24 | 1 << 26 | (t.hw_seq as u32) << 31;
    w[1] = (t.macid as u32 & 0x7f) | (t.qsel as u32 & 0x1f) << 8 | (t.rate_id as u32 & 0x1f) << 16;
    if t.qsel == qsel::HIGH {
        w[1] |= 1 << 29;
    }
    if t.fixed_rate {
        w[3] = 1 << 8 | 1 << 10;
    }
    w[4] = t.rate as u32 & 0x7f;
    if t.hw_seq {
        w[8] = 1 << 15;
    }
    let mut b = [0u8; TX_DESC];
    for (i, v) in w.iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    b
}

/// The 16-byte PCIe transmit buffer descriptor of a packet of `len` bytes
/// (a `desc`-byte descriptor included) at `dma`.
pub fn tx_buf_desc(len: usize, desc: usize, dma: u32, beacon: bool) -> [u8; 16] {
    let mut b = [0u8; 16];
    let mut psb = ((len - 1) / 128 + 1) as u16;
    if beacon {
        psb |= 1 << 15;
    }
    b[0..2].copy_from_slice(&(desc as u16).to_le_bytes());
    b[2..4].copy_from_slice(&psb.to_le_bytes());
    b[4..8].copy_from_slice(&dma.to_le_bytes());
    b[8..10].copy_from_slice(&((len - desc) as u16).to_le_bytes());
    b[12..16].copy_from_slice(&(dma + desc as u32).to_le_bytes());
    b
}

/// A received packet as the receive descriptor tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rx {
    pub len: usize,
    /// Where the 802.11 frame starts, from the descriptor.
    pub start: usize,
    pub crc_err: bool,
    pub icv_err: bool,
    pub c2h: bool,
    /// Where the PHY status is, if any.
    pub phy: Option<usize>,
    pub rate: u8,
}

pub fn rx_desc(b: &[u8]) -> Option<Rx> {
    if b.len() < RX_DESC {
        return None;
    }
    let w0 = le32(b, 0);
    let w2 = le32(b, 8);
    let w3 = le32(b, 12);
    let drv = ((w0 >> 16) & 0xf) as usize * 8;
    let shift = ((w0 >> 24) & 3) as usize;
    Some(Rx {
        len: (w0 & 0x3fff) as usize,
        start: RX_DESC + shift + drv,
        crc_err: w0 & (1 << 14) != 0,
        icv_err: w0 & (1 << 15) != 0,
        c2h: w2 & (1 << 28) != 0,
        phy: if w0 & (1 << 26) != 0 && drv > 0 { Some(RX_DESC + shift) } else { None },
        rate: (w3 & 0x7f) as u8,
    })
}

const LNA0: [i8; 8] = [22, 8, -6, -22, -31, -40, -46, -52];
const LNA1: [i8; 16] = [10, 6, 2, -2, -6, -10, -14, -17, -20, -24, -28, -31, -34, -37, -40, -44];

/// The received signal in dBm from the PHY status (rtw8821c.c, query_phy_status).
pub fn rx_rssi(phy: &[u8], rfe: u8) -> i8 {
    if phy.len() < 16 {
        return -100;
    }
    match phy[0] & 0xf {
        0 => {
            let w3 = le32(phy, 12);
            let vga = ((w3 >> 8) & 0x1f) as i32;
            let lna = ((((w3 >> 23) & 1) << 3) | ((w3 >> 13) & 7)) as usize;
            let gain = if rfe == 0 { LNA0.get(lna).copied().unwrap_or(-52) } else { LNA1[lna & 15] } as i32;
            (gain - 2 * vga).clamp(-100, 0) as i8
        }
        1 => (phy[1] as i32 - 110).clamp(-100, 0) as i8,
        _ => -100,
    }
}

/// The RTL8822C received signal in dBm (query_phy_status_page0/1): the
/// stronger path. `bnd` is the CCK gain range (low, high) read at set-up.
pub fn rx_rssi_8822c(phy: &[u8], paths: u8, bnd: (u8, u8)) -> i8 {
    if phy.len() < 20 {
        return -100;
    }
    let mut best = -100i32;
    match phy[0] & 0xf {
        0 => {
            let pw = [(phy[1], phy[2] & 0x3f), (phy[16], phy[19] & 0x3f)];
            for &(pwdb, gain) in pw.iter().take(paths.clamp(1, 2) as usize) {
                let mut p = pwdb as i32;
                if gain < bnd.0 {
                    p += 2 * (bnd.0 - gain) as i32;
                } else if gain > bnd.1 {
                    p -= 2 * (gain - bnd.1) as i32;
                }
                best = best.max(p - 110);
            }
        }
        1 => {
            for &pwdb in [phy[1], phy[2]].iter().take(paths.clamp(1, 2) as usize) {
                best = best.max(pwdb as i32 - 110);
            }
        }
        _ => {}
    }
    best.clamp(-100, 0) as i8
}

/// The RTL8723D received signal in dBm (query_phy_status_page0/1): the
/// power byte of the first word, 97 below on CCK, 110 below on OFDM.
pub fn rx_rssi_8723d(phy: &[u8]) -> i8 {
    if phy.len() < 4 {
        return -100;
    }
    let p = match phy[0] & 0xf {
        0 => phy[1] as i32 - 97,
        1 => phy[1] as i32 - 110,
        _ => -100,
    };
    p.clamp(-100, 0) as i8
}

// ---------------------------------------------------------------------------
// The RTL8723D I/Q calibration's arithmetic (rtw8723x.h, rtw8723x.c).

/// A 10-bit two's complement result (Q10.8) as a signed number.
pub fn iqkxy_to_s32(v: i32) -> i32 {
    (v << 22) >> 22
}

/// The product of two Q10.8 numbers: the Q.8 value and the extra bit of
/// Q.9.
pub fn iqk_mult(x: i32, y: i32) -> (i32, i32) {
    let t = x.wrapping_mul(y);
    (t >> 8, (t >> 7) & 1)
}

/// Compares two calibration rounds `c1` and `c2` of `res` (each: S1 TX X,
/// Y, RX X, Y, then S0). True when they agree within 5 everywhere; else
/// the agreeing pairs, or a side's results when the other round failed
/// there, go into round 3, the hybrid (__rtw8723x_iqk_similarity_cmp).
pub fn iqk_similar(res: &mut [[i32; 8]; 4], c1: usize, c2: usize) -> bool {
    let mut bitmap = 0u32;
    let mut cand = [None::<usize>; 2];
    for i in 0..8 {
        let d = (iqkxy_to_s32(res[c1][i]) - iqkxy_to_s32(res[c2][i])).abs();
        if d <= 5 {
            continue;
        }
        if (i == 2 || i == 6) && bitmap == 0 {
            if res[c1][i] + res[c1][i + 1] == 0 {
                cand[i / 4] = Some(c2);
            } else if res[c2][i] + res[c2][i + 1] == 0 {
                cand[i / 4] = Some(c1);
            } else {
                bitmap |= 1 << i;
            }
        } else {
            bitmap |= 1 << i;
        }
    }
    if bitmap == 0 {
        let mut same = true;
        for (side, c) in cand.iter().enumerate() {
            if let Some(c) = *c {
                let r = side * 4..side * 4 + 2;
                let src = res[c];
                res[3][r.clone()].copy_from_slice(&src[r]);
                same = false;
            }
        }
        return same;
    }
    let src = res[c1];
    for (i, (d, s)) in res[3].iter_mut().zip(src).enumerate() {
        if bitmap & (3 << (i & !1)) == 0 {
            *d = s;
        }
    }
    false
}

/// The RTL8822B received signal in dBm (query_phy_status_page0/1): CCK
/// on path A only, OFDM the stronger path.
pub fn rx_rssi_8822b(phy: &[u8], paths: u8) -> i8 {
    if phy.len() < 4 {
        return -100;
    }
    let best = match phy[0] & 0xf {
        0 => phy[1] as i32 - 110,
        1 => [phy[1], phy[2]].iter().take(paths.clamp(1, 2) as usize).map(|&p| p as i32 - 110).max().unwrap_or(-100),
        _ => -100,
    };
    best.clamp(-100, 0) as i8
}

// ---------------------------------------------------------------------------
// H2C.

pub const H2C_PKT: usize = 32;

/// A firmware offload packet (fw.h): category 1, command 0xff, `sub`,
/// `len` bytes of payload after the 8-byte header.
pub fn h2c_packet(sub: u8, payload: &[u8], seq: u16) -> [u8; H2C_PKT] {
    let mut p = [0u8; H2C_PKT];
    p[0] = 1;
    p[1] = 0xff;
    p[2] = sub;
    let total = (8 + payload.len()) as u16;
    p[4..6].copy_from_slice(&total.to_le_bytes());
    p[6..8].copy_from_slice(&seq.to_le_bytes());
    p[8..8 + payload.len()].copy_from_slice(payload);
    p
}

pub const H2C_GENERAL_INFO: u8 = 0x0D;
pub const H2C_IQK: u8 = 0x0E;
pub const H2C_PHYDM_INFO: u8 = 0x11;

/// General info: the firmware's TX buffer, in pages from the boundary.
pub fn general_info(f: &Fifo) -> [u8; 4] {
    [0, 0, (f.fw_txbuf - f.boundary) as u8, 0]
}

/// PHY info: RFE type, RF type (2 is 2T2R, 4 1T1R), cut, the paths in
/// and out (bit 0 A, bit 1 B).
pub fn phydm_info(rfe: u8, cut: u8, paths: u8) -> [u8; 8] {
    let (rf_type, ant) = if paths >= 2 { (2, 3) } else { (4, 1) };
    [rfe, rf_type, cut, ant | ant << 4, 0, 0, 0, 0]
}

/// The arithmetic of the RTL8822C DAC calibration on 10-bit two's
/// complement samples (rtw8822c.c, dac_iq_sort, dac_iq_offset, ...).
pub mod dack {
    /// Samples per measurement (DACK_SN_8822C).
    pub const SN: usize = 100;
    /// The size of a 10-bit two's complement value.
    pub fn mag(v: u32) -> u32 {
        if v >= 0x200 {
            0x400 - v
        } else {
            v
        }
    }

    /// rtw8822c_rf_minmax_cmp over a vector.
    pub fn minmax(v: &[u32; SN]) -> (u32, u32) {
        let (mut min, mut max) = (v[0], v[0]);
        for &x in v.iter() {
            if x >= 0x200 {
                if min >= 0x200 {
                    min = min.min(x);
                } else {
                    min = x;
                }
                if max >= 0x200 {
                    max = max.max(x);
                }
            } else {
                if min < 0x200 {
                    min = min.min(x);
                }
                if max >= 0x200 {
                    max = x;
                } else {
                    max = max.max(x);
                }
            }
        }
        (min, max)
    }

    pub fn delta(min: u32, max: u32) -> u32 {
        if (max < 0x200) == (min < 0x200) {
            max.wrapping_sub(min)
        } else {
            max + (0x400 - min)
        }
    }

    /// Negative values first, each half ascending (dac_iq_sort).
    pub fn sort(v: &mut [u32; SN]) {
        let key = |x: u32| if x >= 0x200 { x - 0x200 } else { x + 0x200 };
        v.sort_unstable_by_key(|&x| key(x));
    }

    /// The mean of the middle samples (dac_iq_offset).
    pub fn offset(v: &[u32; SN]) -> u32 {
        let (mut p, mut m) = (0u32, 0u32);
        for &x in &v[10..SN - 10] {
            if x > 0x200 {
                m += 0x400 - x;
            } else {
                p += x;
            }
        }
        let n = (SN - 20) as u32;
        if p > m {
            (p - m) / n
        } else {
            let t = (m - p) / n;
            if t != 0 {
                0x400 - t
            } else {
                0
            }
        }
    }

    #[cfg(test)]
    mod tests {
        extern crate std;
        use super::*;

        #[test]
        fn dack_math() {
            assert_eq!(mag(0x3ff), 1);
            assert_eq!(mag(3), 3);
            let mut v = [0u32; SN];
            for (i, x) in v.iter_mut().enumerate() {
                *x = if i % 2 == 0 { 0x3fe } else { 4 };
            }
            sort(&mut v);
            assert_eq!(v[0], 0x3fe);
            assert_eq!(v[SN - 1], 4);
            // Middle 80: 40 of -2, 40 of 4: mean +1.
            assert_eq!(offset(&v), 1);
            let (min, max) = minmax(&v);
            assert_eq!((min, max), (0x3fe, 4));
            assert_eq!(delta(min, max), 6);
            let w = [0x3fcu32; SN];
            assert_eq!(offset(&w), 0x3fc);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn fifo_layout() {
        let f = Chip::Rtl8821c.fifo();
        assert_eq!(f.txff_pages, 512);
        assert_eq!(f.boundary, 460);
        assert_eq!(f.h2cq, 500);
        assert_eq!(f.fw_txbuf, 508);
        assert_eq!(f.pub_pages, 397);
        assert_eq!(general_info(&f)[2], 48);
        assert_eq!(PQ_MAP, 0xc5a0);
        let f = Chip::Rtl8822c.fifo();
        assert_eq!(f.txff_pages, 2048);
        assert_eq!(f.boundary, 1938);
        assert_eq!(f.fw_txbuf, 1994);
        assert_eq!(f.h2cq, 1986);
        assert_eq!(f.pub_pages, 1938 - 256 - 1);
        assert_eq!(general_info(&f)[2], 56);
    }

    #[test]
    fn tables_walk() {
        // rfe 0: no AGC type 2, radio writes all below 0x100.
        let ops = tables(Chip::Rtl8821c, Cond::new(0, 0, 0));
        assert!(ops.len() > 3000, "{}", ops.len());
        assert!(ops.iter().all(|o| !matches!(o, Op::W32(a, _) if *a < 0x800)));
        let rf = ops.iter().filter(|o| matches!(o, Op::Rf(..))).count();
        assert!(rf > 500, "{rf}");
        // Every RF address in the table fits a byte, or is the long delay.
        for &[a, _] in table8821c::RF_A.as_chunks::<2>().0 {
            if a & 0xc000_0000 == 0 {
                assert!(a < 0x100 || a == 0xffe, "{a:#x}");
            }
        }
        // rfe 2 brings the BTG AGC table.
        let ops2 = tables(Chip::Rtl8821c, Cond::new(0, 0, 2));
        assert!(ops2.len() > ops.len());
        // RTL8822C: both radios, B first, then A.
        let ops = tables(Chip::Rtl8822c, Cond::new(3, 0, 0));
        let first_a = ops.iter().position(|o| matches!(o, Op::Rf(0, ..))).unwrap();
        let last_b = ops.iter().rposition(|o| matches!(o, Op::Rf(1, ..))).unwrap();
        assert!(last_b < first_a);
        let n = ops.iter().filter(|o| matches!(o, Op::Rf(0, ..))).count();
        assert!(n > 500, "{n}");
        assert!(ops.contains(&Op::Mask(0x1e24, 1 << 17, 1 << 17)));
        for &[a, _] in table8822c::RF_A.as_chunks::<2>().0.iter().chain(table8822c::RF_B.as_chunks::<2>().0) {
            if a & 0xc000_0000 == 0 {
                assert!(a < 0x100 || a == 0xffe, "{a:#x}");
            }
        }
    }

    #[test]
    fn walk_branches() {
        let t = [
            0x8000_0001,
            0, // IF rfe 1
            0x4000_0000,
            0,
            0x100,
            1,
            0x9000_0002,
            0, // ELIF rfe 2
            0x4000_0000,
            0,
            0x100,
            2,
            0xa000_0000,
            0, // ELSE
            0x100,
            3,
            0xb000_0000,
            0, // ENDIF
            0x200,
            9,
        ];
        for (rfe, want) in [(1, 1), (2, 2), (5, 3)] {
            let mut got = std::vec::Vec::new();
            walk(&t, Cond::new(0, 0, rfe), |a, d| got.push((a, d)));
            assert_eq!(got, [(0x100, want), (0x200, 9)], "rfe {rfe}");
        }
    }

    #[test]
    fn efuse_map() {
        // One 1-byte header: block 0x1a (0xd0 / 8), words 0..2 written.
        let mut phy = std::vec![0xffu8; 512];
        // Block 0xd0/8 = 26 needs the 2-byte header.
        phy[0] = ((26 & 7) << 5) as u8 | 0x0f;
        phy[1] = (((26 >> 3) << 4) as u8) | 0b1000;
        phy[2..8].copy_from_slice(&[0x00, 0xe0, 0x4c, 0x88, 0x21, 0xc0]);
        // Block 0x19 (0xc8): rfe at 0xca = word 1.
        phy[8] = ((25 & 7) << 5) as u8 | 0x0f;
        phy[9] = (((25 >> 3) << 4) as u8) | 0b1101;
        phy[10] = 0x22; // 0xca: rfe 2, package bit 5 set
        phy[11] = 0;
        // Block 1 (0x08..0x0f) and 2 (0x10): 1-byte header.
        phy[12] = (2 << 4) | 0b1110;
        phy[13] = 0x2d;
        phy[14] = 0x2e;
        let log = efuse_logical(&phy, Chip::Rtl8821c).unwrap();
        let e = efuse_parse(&log, Chip::Rtl8821c).unwrap();
        assert_eq!(e.mac, [0x00, 0xe0, 0x4c, 0x88, 0x21, 0xc0]);
        assert_eq!(e.rfe, 2);
        assert_eq!(e.pkg, 1);
        assert!(e.rfe_btg);
        assert!(mac_valid(&e.mac));
        assert_eq!(log[0x10], 0x2d);
        // rfe 2 takes 2.4 GHz from path B, still unwritten.
        assert_eq!(e.power.cck[0], 0xff);

        // RTL8822C: a 768-byte map, the address at 0x120 (block 0x24).
        let mut phy = std::vec![0xffu8; 512];
        phy[0] = ((0x24 & 7) << 5) as u8 | 0x0f;
        phy[1] = (((0x24 >> 3) << 4) as u8) | 0b1000;
        phy[2..8].copy_from_slice(&[0x00, 0xe0, 0x4c, 0x88, 0x22, 0xc0]);
        let log = efuse_logical(&phy, Chip::Rtl8822c).unwrap();
        assert_eq!(log.len(), 768);
        let e = efuse_parse(&log, Chip::Rtl8822c).unwrap();
        assert_eq!(e.mac, [0x00, 0xe0, 0x4c, 0x88, 0x22, 0xc0]);
        assert_eq!(e.xtal, 0x7f);
    }

    #[test]
    fn power() {
        let mut bw40_5g = [0; 14];
        bw40_5g[0] = 50;
        let p = TxPower {
            cck: [30, 31, 32, 33, 34, 35],
            bw40_2g: [40, 41, 42, 43, 44],
            ofdm_diff_2g: 2,
            bw20_diff_2g: -1,
            bw40_5g,
            ofdm_diff_5g: -2,
            ..Default::default()
        };
        let i = power_indexes(&p, 1, Chip::Rtl8821c);
        assert_eq!(&i[..4], &[30; 4]);
        assert_eq!(i[4], 42);
        assert_eq!(i[12], 39);
        let i = power_indexes(&p, 14, Chip::Rtl8821c);
        assert_eq!(i[0], 35);
        assert_eq!(i[4], 46);
        let i = power_indexes(&p, 36, Chip::Rtl8821c);
        assert_eq!(i[0], 0);
        assert_eq!(i[4], 48);
        assert_eq!(nibble(0xf), -1);
        assert_eq!(nibble(0x7), 7);
        assert_eq!(swing(0), 0x200);
        assert_eq!(swing(4), 0x16a);
        assert_eq!(swing(12), 0x200);
        // RTL8822C: diffs count twice, indexes up to 0x7f.
        let i = power_indexes(&p, 1, Chip::Rtl8822c);
        assert_eq!(i[4], 44);
        assert_eq!(i[12], 38);
        let mut a = [0u8; 20];
        let mut b = [0u8; 20];
        for r in 0..20 {
            a[r] = 40 + r as u8;
            b[r] = 42 + r as u8;
        }
        let pw = power_8822c(&[a, b]);
        assert_eq!(pw.cck_ref, [43, 45]);
        assert_eq!(pw.ofdm_ref, [59, 61]);
        // Rate 0: 40 - 43 = -3 on both paths.
        assert_eq!(pw.diffs[0] & 0xff, 0x7d);
        assert_eq!((pw.diffs[0] >> 24) & 0xff, 0);
        assert_eq!((pw.diffs[4] >> 24) & 0xff, 0);
        assert_eq!(power_8822c(&[a]).cck_ref, [43, 0]);
    }

    #[test]
    fn firmware_file() {
        let Ok(b) = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../rootfs/system/firmware/rtw88/rtw8821c_fw.bin")) else {
            return;
        };
        let f = fw_parse(&b).unwrap();
        assert_eq!(f.count, 3);
        assert_eq!(f.sections[0], (64, 0x7ce8 + 8, 0x0020_0000));
        assert_eq!(f.sections[1].2, 0x0003_0000);
        assert_eq!(f.sections[2].2, 0x0010_0000);
        assert_eq!(f.version, 24);
        assert!(fw_parse(&b[..b.len() - 1]).is_err());
    }

    #[test]
    fn firmware_file_8822c() {
        let Ok(b) = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../rootfs/system/firmware/rtw88/rtw8822c_fw.bin")) else {
            return;
        };
        let f = fw_parse(&b).unwrap();
        assert_eq!(f.count, 3);
        assert_eq!(f.version, 9);
        assert_eq!(f.sections[0].2, 0x0020_0000);
    }

    #[test]
    fn descriptors() {
        let t = TxInfo::frame(100, qsel::MGMT, 6, true, false);
        let d = tx_desc(&t);
        assert_eq!(le32(&d, 0), 100 | 48 << 16 | 1 << 24 | 1 << 26 | 1 << 31);
        assert_eq!(le32(&d, 4), 0x12 << 8 | 8 << 16);
        assert_eq!(le32(&d, 12), 0x500);
        assert_eq!(le32(&d, 32), 1 << 15);
        let b = tx_buf_desc(148, TX_DESC, 0x1000, false);
        assert_eq!(&b[..8], &[48, 0, 2, 0, 0, 0x10, 0, 0]);
        assert_eq!(&b[8..16], &[100, 0, 0, 0, 0x30, 0x10, 0, 0]);
        assert_eq!(tx_buf_desc(129, TX_DESC, 0, true)[3], 0x80);
        let b = tx_buf_desc(140, TX_DESC_11N, 0x1000, false);
        assert_eq!(&b[..2], &[40, 0]);
        assert_eq!(&b[8..10], &[100, 0]);
        assert_eq!(&b[12..14], &[0x28, 0x10]);

        let mut r = [0u8; 64];
        let w0: u32 = 30 | 1 << 26 | 4 << 16 | 1 << 24;
        r[..4].copy_from_slice(&w0.to_le_bytes());
        let x = rx_desc(&r).unwrap();
        assert_eq!(x.len, 30);
        assert_eq!(x.start, 24 + 1 + 32);
        assert_eq!(x.phy, Some(25));
        let mut phy = [0u8; 16];
        phy[0] = 1;
        phy[1] = 60;
        assert_eq!(rx_rssi(&phy, 0), -50);
        phy[0] = 0;
        let w3: u32 = 10 << 8 | 1 << 13; // vga 10, lna 1
        phy[12..16].copy_from_slice(&w3.to_le_bytes());
        assert_eq!(rx_rssi(&phy, 0), 8 - 20);
        assert_eq!(rx_rssi(&phy, 1), 6 - 20);
        let mut p = [0u8; 32];
        p[0] = 1;
        p[1] = 50;
        p[2] = 70;
        assert_eq!(rx_rssi_8822c(&p, 1, (0, 0)), -60);
        assert_eq!(rx_rssi_8822c(&p, 2, (0, 0)), -40);
        p[0] = 0;
        p[1] = 60;
        p[2] = 10; // gain below the low bound 14: 8 dB more
        assert_eq!(rx_rssi_8822c(&p, 1, (14, 40)), 60 + 8 - 110);
    }

    #[test]
    fn h2c() {
        let p = h2c_packet(H2C_PHYDM_INFO, &phydm_info(2, 3, 1), 7);
        assert_eq!(&p[..8], &[1, 0xff, 0x11, 0, 16, 0, 7, 0]);
        assert_eq!(&p[8..12], &[2, 4, 3, 0x11]);
        assert_eq!(&phydm_info(5, 3, 2)[..4], &[5, 2, 3, 0x33]);
        let g = h2c_packet(H2C_GENERAL_INFO, &general_info(&FIFO_8821C), 0);
        assert_eq!(&g[4..6], &[12, 0]);
        assert_eq!(g[10], 48);
        assert_eq!(Chip::from_pci(0x10ec, 0xc821), Some(Chip::Rtl8821c));
        assert_eq!(Chip::from_pci(0x10ec, 0xc822), Some(Chip::Rtl8822c));
        assert_eq!(Chip::from_pci(0x10ec, 0xc82f), Some(Chip::Rtl8822c));
        assert_eq!(Chip::from_pci(0x10ec, 0x8852), None);
    }

    #[test]
    fn chip_8822b() {
        let c = Chip::Rtl8822b;
        assert_eq!(Chip::from_pci(0x10ec, 0xb822), Some(c));
        let f = c.fifo();
        assert_eq!(f.txff_pages, 2048);
        assert_eq!(f.boundary, 1996);
        assert_eq!(f.fw_txbuf, 2044);
        assert_eq!(f.h2cq, 2036);
        assert_eq!(f.pub_pages, 1996 - 256 - 1);
        assert_eq!(c.rf_regs(1), (0x0E90, 0x2C00));
        assert_eq!(c.sys_func_en(), 0xDC);
        // rfe 2 tables: radio A only here, B apart.
        let ops = tables(c, Cond::new(2, 0, 2));
        assert!(ops.iter().any(|o| matches!(o, Op::W8(..))));
        assert!(!ops.iter().any(|o| matches!(o, Op::Rf(1, ..))));
        let n = ops.iter().filter(|o| matches!(o, Op::Rf(0, ..))).count();
        assert!(n > 300, "{n}");
        assert!(rf_b_8822b(Cond::new(2, 0, 2)).len() > 300);
        for &[a, _] in table8822b::RF_A.as_chunks::<2>().0.iter().chain(table8822b::RF_B.as_chunks::<2>().0) {
            if a & 0xc000_0000 == 0 {
                assert!(a < 0x100 || a == 0xffe, "{a:#x}");
            }
        }
        // eFuse: one block of the MAC address at 0xd0.
        let mut log = alloc::vec![0xffu8; 768];
        log[0xca] = 5;
        log[0xd0..0xd6].copy_from_slice(&[0, 0xe0, 0x4c, 1, 2, 3]);
        log[0x10 + 42] = 40;
        let e = efuse_parse(&log, c).unwrap();
        assert_eq!((e.rfe, e.mac[1], e.power_b.cck[0]), (5, 0xe0, 40));
        let mut p = [0u8; 8];
        p[0] = 1;
        p[1] = 40;
        p[2] = 60;
        assert_eq!(rx_rssi_8822b(&p, 2), -50);
        assert_eq!(rx_rssi_8822b(&p, 1), -70);
        p[0] = 0;
        assert_eq!(rx_rssi_8822b(&p, 2), -70);
        assert_eq!(POWER_ON_8822B.len() + CUT_C_8822B.len(), 22);
        let Ok(b) = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../rootfs/system/firmware/rtw88/rtw8822b_fw.bin")) else {
            return;
        };
        let f = fw_parse(&b).unwrap();
        assert_eq!((f.count, f.version), (2, 30));
    }

    #[test]
    fn rtl8723d() {
        let c = Chip::Rtl8723d;
        assert_eq!(Chip::from_pci(0x10ec, 0xd723), Some(c));
        assert!(c.wcpu_11n() && !Chip::Rtl8822c.wcpu_11n());
        assert_eq!((c.tx_desc_size(), Chip::Rtl8822b.tx_desc_size()), (TX_DESC_11N, TX_DESC));
        assert_eq!(c.fifo().pub_pages, 231);
        assert_eq!(c.power_on().len(), 24);
        assert!(c.power_off().iter().any(|p| matches!(p, Pwr::Poll(0x05, 2, 0))));
        let ops = tables(c, Cond::new(0, 0, 0));
        assert!(ops.len() > 1000, "{}", ops.len());
        assert!(!ops.iter().any(|o| matches!(o, Op::Rf(1, ..))));
        // eFuse: AFE at 0x04, crystal 0xb9, BT setting 0xc3, MAC 0xd0.
        let mut log = alloc::vec![0xffu8; 512];
        log[0x04] = 0xe0;
        log[0x10] = 33;
        log[0xb9] = 0x20;
        log[0xc3] = 0x41;
        log[0xd0..0xd6].copy_from_slice(&[0, 0xe0, 0x4c, 7, 8, 9]);
        let e = efuse_parse(&log, c).unwrap();
        assert_eq!((e.afe >> 4, e.xtal, e.bt_setting, e.mac[3], e.power.cck[0]), (14, 0x20, 0x41, 7, 33));
        assert!(e.rfe_btg);
        // Received power: CCK 97 below, OFDM 110 below.
        assert_eq!(rx_rssi_8723d(&[0, 50, 0, 0]), -47);
        assert_eq!(rx_rssi_8723d(&[1, 50, 0, 0]), -60);
        assert_eq!(rx_rssi_8723d(&[1]), -100);
        // Power indexes: 20 rates, CCK from the CCK group.
        let mut p = TxPower::default();
        p.cck = [30; 6];
        p.bw40_2g = [32; 5];
        let idx = power_indexes(&p, 1, c);
        assert_eq!(idx[0], 30);
        assert!(idx[4..].iter().all(|&v| v > 0));
        let Ok(b) = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../rootfs/system/firmware/rtw88/rtw8723d_fw.bin")) else {
            return;
        };
        let f = fw_parse_11n(&b).unwrap();
        assert_eq!((f.count, f.version, f.sections[0]), (1, 48, (32, b.len() - 32, 0)));
        assert!(fw_parse(&b).is_err() || b[1] == 0x23);
    }

    #[test]
    fn iqk_math() {
        assert_eq!(iqkxy_to_s32(0x3ff), -1);
        assert_eq!(iqkxy_to_s32(0x200), -512);
        assert_eq!(iqkxy_to_s32(0x100), 256);
        assert_eq!(iqk_mult(256, 256), (256, 0));
        assert_eq!(iqk_mult(3, 64), (0, 1));
        assert_eq!(iqk_mult(-256, 128).0, -128);
        // Two rounds that agree.
        let mut r = [[0x100, 0, 0x100, 0, 0x101, 1, 0xff, 2], [0x102, 3, 0xfe, 1, 0x100, 0, 0x100, 0], [0; 8], [0; 8]];
        assert!(iqk_similar(&mut r, 0, 1));
        // S1 receive failed in round 0: round 1's S1 transmit goes to the hybrid.
        let mut r = [[0x100, 0, 0, 0, 0x100, 0, 0x100, 0], [0x101, 2, 0x100, 4, 0x100, 0, 0x100, 0], [0; 8], [0; 8]];
        assert!(!iqk_similar(&mut r, 0, 1));
        assert_eq!(r[3], [0x101, 2, 0, 0, 0, 0, 0, 0]);
        // S0 transmit X apart: only the other pairs are kept.
        let mut r = [[0x100, 0, 0x100, 0, 0x100, 0, 0x100, 0], [0x100, 0, 0x100, 0, 0x140, 0, 0x100, 0], [0; 8], [0; 8]];
        assert!(!iqk_similar(&mut r, 0, 1));
        assert_eq!(r[3], [0x100, 0, 0x100, 0, 0, 0, 0x100, 0]);
    }

    #[test]
    fn power_sequences() {
        assert!(POWER_ON.iter().any(|p| matches!(p, Pwr::Poll(0x05, 1, 0))));
        assert_eq!(POWER_OFF.len(), 12);
        assert!(Chip::Rtl8822c.power_on().iter().any(|p| matches!(p, Pwr::W(0x1064, 2, 2))));
        assert!(Chip::Rtl8822c.power_off().iter().any(|p| matches!(p, Pwr::Poll(0x05, 2, 0))));
    }

    #[test]
    fn usb_dongles() {
        assert_eq!(Chip::from_usb(0x0bda, 0xc811), Some(Chip::Rtl8821c));
        assert_eq!(Chip::from_usb(0x0bda, 0xb812), Some(Chip::Rtl8822b));
        assert_eq!(Chip::from_usb(0x13b1, 0x0043), Some(Chip::Rtl8822b));
        assert_eq!(Chip::from_usb(0x0bda, 0xc82c), Some(Chip::Rtl8822c));
        assert_eq!(Chip::from_usb(0x7392, 0xd611), Some(Chip::Rtl8723d));
        assert_eq!(Chip::from_usb(0x10ec, 0xc822), None);
        // Four endpoints: the PCIe mapping; the queue of each qsel.
        assert_eq!(pq_map(4), PQ_MAP);
        assert_eq!(pq_map(2), (3 << 14) | (3 << 12) | (3 << 10) | (2 << 8) | (2 << 6) | (2 << 4));
        assert_eq!((usb_out_index(2, qsel::BE), usb_out_index(2, qsel::MGMT), usb_out_index(2, qsel::H2C)), (1, 0, 0));
        assert_eq!((usb_out_index(3, qsel::BE), usb_out_index(3, 6), usb_out_index(3, qsel::BEACON)), (2, 1, 0));
        assert_eq!((usb_out_index(4, qsel::MGMT), usb_out_index(1, qsel::MGMT)), (3, 0));
        // Page tables.
        let f = Chip::Rtl8821c.fifo_usb(4);
        assert_eq!((f.queues, f.pub_pages, f.boundary), (FIFO_8821C.queues, FIFO_8821C.pub_pages, FIFO_8821C.boundary));
        assert_eq!(Chip::Rtl8822b.fifo_usb(2).queues, [64, 0, 64, 0]);
        assert_eq!(Chip::Rtl8822c.fifo_usb(3).pub_pages, FIFO_8822C.pub_pages + 64);
        assert_eq!(Chip::Rtl8723d.fifo_usb(2).pub_pages, FIFO_8723D.pub_pages);
        // Power sequences: each ends powered (0x05 bit 0 polled low).
        for c in [Chip::Rtl8723d, Chip::Rtl8821c, Chip::Rtl8822b, Chip::Rtl8822c] {
            assert!(c.power_usb(true).iter().any(|p| matches!(p, Pwr::Poll(0x05, 1, 0))));
            assert!(c.power_usb(false).iter().any(|p| matches!(p, Pwr::Poll(0x05, 2, 0))));
        }
        assert!(Chip::Rtl8821c.power_usb(true).contains(&Pwr::Delay(1000)));
        assert!(!Chip::Rtl8822c.power_usb(true).iter().any(|p| matches!(p, Pwr::Delay(_))));
        assert_eq!(Cond::new(2, 0, 0).bus(true).intf, 2);
        assert_eq!(Cond::new(2, 0, 0).bus(false).intf, 1);
    }

    #[test]
    fn usb_checksum_and_rx() {
        let t = TxInfo { size: 100, offset: 48, qsel: qsel::BEACON, ..Default::default() };
        let mut d = tx_desc(&t);
        usb_checksum(&mut d, 16, 1);
        let mut x = 0u16;
        for (i, c) in d[..32].chunks(2).enumerate() {
            let w = u16::from_le_bytes([c[0], c[1]]);
            x ^= if i == 14 { 0 } else { w };
        }
        assert_eq!(u16::from_le_bytes([d[28], d[29]]), x);
        assert_eq!(d[31], 1);
        let rx = Rx { len: 61, start: 24 + 32, crc_err: false, icv_err: false, c2h: false, phy: None, rate: 0 };
        assert_eq!(usb_rx_next(&rx), 120);
        assert_eq!(Chip::Rtl8822c.usb_mac_offset(), 0x157);
        assert_eq!((Chip::Rtl8822c.checksum_words(), Chip::Rtl8723d.checksum_words()), (24, 16));
    }
}
