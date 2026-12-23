//! Realtek RTL8152 (100 Mbit/s), RTL8153, RTL8153B, RTL8153D (1 Gbit/s),
//! RTL8156 and RTL8156B (2.5 Gbit/s) in their vendor configuration. The
//! registers and the start-up sequences are those of OpenBSD's ure driver
//! (BSD licence).
//!
//! The chip has two banks of registers, MAC (`PLA`) and USB, read and
//! written four bytes at a time with a mask of the bytes to change. The
//! PHY's are reached through a window of the MAC's.
//!
//! A received transfer is a row of packets, each after a 24-byte header and
//! aligned to 8, with the CRC at the end.

use crate::*;
use alloc::vec::Vec;
use core::ops::Range;

const REQUEST: u8 = 5;

/// The bank of a register.
const PLA: u16 = 0x0100;
const USB: u16 = 0x0000;

const PLA_IDR: u16 = 0xC000;
const PLA_RCR: u16 = 0xC010;
const PLA_RCR1: u16 = 0xC012;
const PLA_RMS: u16 = 0xC016;
const PLA_RXFIFO_CTRL0: u16 = 0xC0A0;
const PLA_RXFIFO_FULL: u16 = 0xC0A2;
const PLA_RXFIFO_CTRL1: u16 = 0xC0A4;
const PLA_RX_FIFO_FULL: u16 = 0xC0A6;
const PLA_RXFIFO_CTRL2: u16 = 0xC0A8;
const PLA_RX_FIFO_EMPTY: u16 = 0xC0AA;
const PLA_DMY_REG0: u16 = 0xC0B0;
const PLA_FMC: u16 = 0xC0B4;
const PLA_TEREDO_CFG: u16 = 0xC0BC;
const PLA_MAR: u16 = 0xCD00;
const PLA_BACKUP: u16 = 0xD000;
const PLA_TEREDO_TIMER: u16 = 0xD2CC;
const PLA_REALWOW_TIMER: u16 = 0xD2E8;
const PLA_SUSPEND_FLAG: u16 = 0xD38A;
const PLA_INDICATE_FLAG: u16 = 0xD38C;
const PLA_EXTRA_STATUS: u16 = 0xD398;
const PLA_GPHY_CTRL: u16 = 0xD3AE;
const PLA_POL_GPIO_CTRL: u16 = 0xDC6A;
const PLA_LED_FEATURE: u16 = 0xDD92;
const PLA_ALDPS_STATE: u16 = 0xE000;
const PLA_BOOT_CTRL: u16 = 0xE004;
const PLA_LWAKE_CTRL: u16 = 0xE007;
const PLA_GPHY_INTR_IMR: u16 = 0xE022;
const PLA_MAC_PWR_CTRL: u16 = 0xE0C0;
const PLA_MAC_PWR_CTRL2: u16 = 0xE0CA;
const PLA_MAC_PWR_CTRL3: u16 = 0xE0CC;
const PLA_MAC_PWR_CTRL4: u16 = 0xE0CE;
const PLA_WDT6_CTRL: u16 = 0xE428;
const PLA_TCR0: u16 = 0xE610;
const PLA_TCR1: u16 = 0xE612;
const PLA_MTPS: u16 = 0xE615;
const PLA_TXFIFO_CTRL: u16 = 0xE618;
const PLA_TXFIFO_FULL: u16 = 0xE61A;
const PLA_RSTTALLY: u16 = 0xE800;
const PLA_CR: u16 = 0xE813;
const PLA_CRWECR: u16 = 0xE81C;
const PLA_CONFIG34: u16 = 0xE820;
const PLA_PHY_PWR: u16 = 0xE84C;
const PLA_OOB_CTRL: u16 = 0xE84F;
const PLA_CPCR: u16 = 0xE854;
const PLA_MISC_1: u16 = 0xE85A;
const PLA_OCP_GPHY_BASE: u16 = 0xE86C;
const PLA_SFF_STS_7: u16 = 0xE8DE;
const PLA_PHYSTATUS: u16 = 0xE908;
const PLA_CONFIG6: u16 = 0xE90A;

const USB_USB2PHY: u16 = 0xB41E;
const USB_SSPHYLINK1: u16 = 0xB426;
const USB_SSPHYLINK2: u16 = 0xB428;
const USB_L1_CTRL: u16 = 0xB45E;
const USB_U2P3_CTRL: u16 = 0xB460;
const USB_CSR_DUMMY1: u16 = 0xB464;
const USB_CSR_DUMMY2: u16 = 0xB466;
const USB_CONNECT_TIMER: u16 = 0xCBF8;
const USB_MSC_TIMER: u16 = 0xCBFC;
const USB_BURST_SIZE: u16 = 0xCFC0;
const USB_LPM_CONFIG: u16 = 0xCFD8;
const USB_ECM_OPTION: u16 = 0xCFEE;
const USB_MISC_2: u16 = 0xCFFF;
const USB_ECM_OP: u16 = 0xD26B;
const USB_GPHY_CTRL: u16 = 0xD284;
const USB_SPEED_OPTION: u16 = 0xD32A;
const USB_FW_CTRL: u16 = 0xD334;
const USB_FC_TIMER: u16 = 0xD340;
const USB_USB_CTRL: u16 = 0xD406;
const USB_TX_AGG: u16 = 0xD40A;
const USB_RX_BUF_TH: u16 = 0xD40C;
const USB_LPM_CTRL: u16 = 0xD41A;
const USB_RX_EARLY_AGG: u16 = 0xD42C;
const USB_RX_EARLY_SIZE: u16 = 0xD42E;
const USB_PM_CTRL_STATUS: u16 = 0xD432;
const USB_TX_DMA: u16 = 0xD434;
const USB_UPT_RXDMA_OWN: u16 = 0xD437;
const USB_TOLERANCE: u16 = 0xD490;
const USB_BMU_RESET: u16 = 0xD4B0;
const USB_BMU_CONFIG: u16 = 0xD4B4;
const USB_U1U2_TIMER: u16 = 0xD4DA;
const USB_FW_TASK: u16 = 0xD4E8;
const USB_RX_AGGR_NUM: u16 = 0xD4EE;
const USB_UPS_CTRL: u16 = 0xD800;
const USB_POWER_CUT: u16 = 0xD80A;
const USB_MISC_0: u16 = 0xD81A;
const USB_AFE_CTRL2: u16 = 0xD824;
const USB_WDT11_CTRL: u16 = 0xE43C;

const OCP_ALDPS_CONFIG: u16 = 0x2010;
const OCP_BASE_MII: u16 = 0xA400;
const OCP_PHY_STATUS: u16 = 0xA420;
const OCP_POWER_CFG: u16 = 0xA430;
const OCP_10GBT_CTRL: u16 = 0xA5D4;
const OCP_FORCE_MODE: u16 = 0xA5B4;
const OCP_ADC_CFG: u16 = 0xBC06;

// PLA_CR
const CR_TX: u32 = 0x04;
const CR_RX: u32 = 0x08;
const CR_RESET: u32 = 0x10;
// PLA_OOB_CTRL
const NOW_IS_OOB: u32 = 0x80;
const LINK_LIST_READY: u32 = 0x02;
// PLA_RCR: promiscuous, own address, multicast, broadcast
const RCR_ACCEPT: u32 = 0x0F;
const RCR_NORMAL: u32 = 0x0E;
// OCP_POWER_CFG
const EN_ALDPS: u16 = 0x0004;
// OCP_PHY_STATUS
const PHY_LAN_ON: u16 = 3;
// PLA_PHYSTATUS
const PHYSTATUS_LINK: u32 = 0x0002;
// USB_LPM_CONFIG
const LPM_U1U2: u32 = 0x0001;

const CONFIG_LOCK: u32 = 0x00;
const CONFIG_UNLOCK: u32 = 0xC0;

/// An MTU of 1500 with Ethernet header, VLAN tag and CRC.
const FRAME: u32 = 1500 + 14 + 4 + 4;
const RX_HEADER: usize = 24;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Rtl8152,
    Rtl8153,
    Rtl8153B,
    Rtl8156,
    /// The RTL8153D too, which has no 2.5 Gbit/s.
    Rtl8156B,
}
use Kind::*;

pub struct Realtek<B: Bus> {
    pub bus: B,
    pub speed: Speed,
    pub kind: Kind,
    pub version: u16,
}

impl<B: Bus> Realtek<B> {
    /// Reads which chip it is.
    pub fn new(bus: B, speed: Speed) -> Result<Self, Error> {
        let mut c = Realtek { bus, speed, kind: Rtl8152, version: 0 };
        c.version = c.get(2, PLA, PLA_TCR1)? as u16 & 0x7CF0;
        c.kind = match c.version {
            0x4C00 | 0x4C10 => Rtl8152,
            0x5C00 | 0x5C10 | 0x5C20 | 0x5C30 => Rtl8153,
            0x6000 | 0x6010 => Rtl8153B,
            0x7020 | 0x7030 => Rtl8156,
            0x7410 | 0x7420 => Rtl8156B,
            // They want a firmware for the PHY.
            0x1030 | 0x2020 => return Err(Error::Unsupported("RTL8157/RTL8159")),
            _ => return Err(Error::Unsupported("unknown Realtek chip")),
        };
        Ok(c)
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            Rtl8152 => "RTL8152",
            Rtl8153 => "RTL8153",
            Rtl8153B => "RTL8153B",
            Rtl8156 => "RTL8156",
            Rtl8156B if self.version == 0x7420 => "RTL8153D",
            Rtl8156B => "RTL8156B",
        }
    }

    /// The most a received transfer holds.
    pub fn rx_size(&self) -> usize {
        if self.kind == Rtl8152 {
            16384
        } else {
            32768
        }
    }

    fn is_8156(&self) -> bool {
        matches!(self.kind, Rtl8156 | Rtl8156B)
    }

    /// RTL8153B and later.
    fn is_new(&self) -> bool {
        self.kind == Rtl8153B || self.is_8156()
    }

    // Registers of 1, 2 or 4 bytes ------------------------------------------

    fn get(&self, size: u32, bank: u16, reg: u16) -> Result<u32, Error> {
        let mut b = [0; 4];
        self.bus.read(REQUEST, reg & !3, bank, &mut b)?;
        let v = u32::from_le_bytes(b) >> ((reg & 3) * 8);
        Ok(match size {
            1 => v & 0xFF,
            2 => v & 0xFFFF,
            _ => v,
        })
    }

    fn put(&self, size: u32, bank: u16, reg: u16, v: u32) -> Result<(), Error> {
        let at = reg & 3;
        // Both nibbles of the mask name the same four bytes.
        let (mask, v) = match size {
            1 => (0x11 << at, v & 0xFF),
            2 => (0x33 << at, v & 0xFFFF),
            _ => (0xFF, v),
        };
        self.bus.write(REQUEST, reg & !3, bank | mask, &(v << (at * 8)).to_le_bytes())
    }

    fn change(&self, size: u32, bank: u16, reg: u16, clear: u32, set: u32) -> Result<(), Error> {
        let v = self.get(size, bank, reg)?;
        self.put(size, bank, reg, v & !clear | set)
    }

    fn clear(&self, size: u32, bank: u16, reg: u16, bits: u32) -> Result<(), Error> {
        self.change(size, bank, reg, bits, 0)
    }

    fn set(&self, size: u32, bank: u16, reg: u16, bits: u32) -> Result<(), Error> {
        self.change(size, bank, reg, 0, bits)
    }

    fn phy_window(&self, addr: u16) -> Result<u16, Error> {
        self.put(2, PLA, PLA_OCP_GPHY_BASE, addr as u32 & 0xF000)?;
        Ok(addr & 0x0FFF | 0xB000)
    }

    fn phy_read(&self, addr: u16) -> Result<u16, Error> {
        let reg = self.phy_window(addr)?;
        Ok(self.get(2, PLA, reg)? as u16)
    }

    fn phy_write(&self, addr: u16, v: u16) -> Result<(), Error> {
        let reg = self.phy_window(addr)?;
        self.put(2, PLA, reg, v as u32)
    }

    /// Reads a register until one of `bits` is set.
    fn wait(&self, size: u32, bank: u16, reg: u16, bits: u32, tries: u32, ms: u32, what: &'static str) -> Result<(), Error> {
        for _ in 0..tries {
            if self.get(size, bank, reg)? & bits != 0 {
                return Ok(());
            }
            self.bus.sleep_ms(ms);
        }
        Err(Error::Timeout(what))
    }

    /// Whether the USB link may sleep, the older chips' way.
    fn tolerance(&self, v: u8) -> Result<(), Error> {
        self.bus.write(REQUEST, USB_TOLERANCE, USB | 0x3F, &[v; 8])
    }

    // Start -------------------------------------------------------------------

    pub fn mac(&self) -> Result<[u8; 6], Error> {
        let mut b = [0; 8];
        let from = if self.version == 0x4C00 { PLA_IDR } else { PLA_BACKUP };
        self.bus.read(REQUEST, from, PLA, &mut b)?;
        Ok([b[0], b[1], b[2], b[3], b[4], b[5]])
    }

    pub fn start(&self, mac: &[u8; 6]) -> Result<(), Error> {
        match self.kind {
            Rtl8152 => self.init_8152()?,
            Rtl8153 => self.init_8153()?,
            _ => self.init_8153b()?,
        }
        self.reset()?;
        if self.kind == Rtl8152 {
            self.nic_8152()?;
        } else {
            self.nic_8153()?;
        }
        self.enable(mac)?;
        self.put(4, PLA, PLA_MAR, u32::MAX)?;
        self.put(4, PLA, PLA_MAR + 4, u32::MAX)?;
        self.change(4, PLA, PLA_RCR, RCR_ACCEPT, RCR_NORMAL)?;
        self.negotiate()
    }

    pub fn stop(&self) -> Result<(), Error> {
        self.reset()
    }

    fn init_8152(&self) -> Result<(), Error> {
        self.phy_write(OCP_ALDPS_CONFIG, 0x0200 | 0x0100 | 0x0010)?;
        self.bus.sleep_ms(20);
        if self.version == 0x4C00 {
            self.clear(2, PLA, PLA_LED_FEATURE, 0x0700)?;
        }
        self.clear(2, USB, USB_UPS_CTRL, 0x0100)?;
        self.clear(2, USB, USB_PM_CTRL_STATUS, 0x0001)?;
        self.set(2, PLA, PLA_PHY_PWR, 0x0080 | 0x0040)?;
        self.change(4, PLA, PLA_MAC_PWR_CTRL, 0x0F0F_0F0F, 0x0701_0F07 | 0x4000)?;
        self.put(2, PLA, PLA_GPHY_INTR_IMR, 0x000F)?;
        self.finish_init()
    }

    /// Clears the counters and lets the chip gather received packets.
    fn finish_init(&self) -> Result<(), Error> {
        self.clear(2, USB, USB_USB_CTRL, 0x0010 | 0x0080)?;
        self.set(2, PLA, PLA_RSTTALLY, 0x0001)
    }

    fn wait_loaded(&self) -> Result<(), Error> {
        self.wait(2, PLA, PLA_BOOT_CTRL, 0x0002, 500, 20, "the chip's EEPROM")
    }

    /// Waits for the PHY to reach a state (0: any steady one).
    fn phy_state(&self, want: u16) -> Result<(), Error> {
        for _ in 0..500 {
            let s = self.phy_read(OCP_PHY_STATUS)? & 7;
            // External initialisation, on, powered down.
            if s == want || want == 0 && matches!(s, 2 | 3 | 5) {
                return Ok(());
            }
            self.bus.sleep_ms(20);
        }
        Err(Error::Timeout("the PHY"))
    }

    fn init_8153(&self) -> Result<(), Error> {
        self.tolerance(0)?;
        self.wait_loaded()?;
        self.phy_state(0)?;
        if self.version != 0x5C30 {
            self.phy_write(OCP_ADC_CFG, 0x0100 | 0x0080 | 0x0040)?;
        }
        self.phy_state(PHY_LAN_ON)?;
        self.clear(2, USB, USB_U2P3_CTRL, 0x0001)?;
        if self.version == 0x5C10 {
            self.change(2, USB, USB_SSPHYLINK2, 0x3FFE, 96 << 1)?;
            self.set(1, USB, USB_USB2PHY, 0x0002 | 0x0001)?;
        } else if self.version == 0x5C20 {
            self.clear(1, PLA, PLA_DMY_REG0, 0x0002)?;
        }
        if matches!(self.version, 0x5C20 | 0x5C30) {
            let burst = (self.get(2, USB, USB_BURST_SIZE)? != 0) as u32;
            self.change(1, USB, USB_CSR_DUMMY1, 0x0001, burst)?;
        }
        self.set(1, USB, USB_CSR_DUMMY2, 0x0001)?;
        self.clear(2, USB, USB_WDT11_CTRL, 0x0001)?;
        self.clear(2, PLA, PLA_LED_FEATURE, 0x0700)?;
        let timer = if self.version == 0x5C10 && self.speed != Speed::Super { 0x04 } else { 0x0C };
        self.put(1, USB, USB_LPM_CTRL, 0x30 | 0x02 | timer)?;
        self.change(2, USB, USB_AFE_CTRL2, 0xF800, 0xA000 | 0x0100)?;
        self.put(2, USB, USB_CONNECT_TIMER, 0x0001)?;
        self.clear(2, USB, USB_POWER_CUT, 0x0001 | 0x0008)?;
        self.clear(2, USB, USB_MISC_0, 0x0001)?;
        self.tolerance(0xFF)?;
        for reg in [PLA_MAC_PWR_CTRL, PLA_MAC_PWR_CTRL2, PLA_MAC_PWR_CTRL3, PLA_MAC_PWR_CTRL4] {
            self.put(2, PLA, reg, 0)?;
        }
        self.finish_init()
    }

    fn init_8153b(&self) -> Result<(), Error> {
        let b = self.kind == Rtl8156B;
        if self.is_8156() {
            self.clear(1, USB, USB_ECM_OP, 0x0001)?;
            self.put(2, USB, USB_SPEED_OPTION, 0)?;
            self.set(2, USB, USB_ECM_OPTION, 0x0020)?;
            if b {
                self.set(2, USB, USB_U2P3_CTRL, 0x0008)?;
            }
        }
        self.clear(2, USB, USB_LPM_CONFIG, LPM_U1U2)?;
        // The PHY's patch comes from the flash, unless it is skipped.
        if b && self.get(2, PLA, PLA_GPHY_CTRL)? & 0x0002 != 0 && self.get(2, USB, USB_GPHY_CTRL)? & 0x0020 == 0 {
            self.wait(2, USB, USB_GPHY_CTRL, 0x0004, 100, 1, "the chip's flash")?;
        }
        self.wait_loaded()?;
        self.phy_state(0)?;
        self.phy_state(PHY_LAN_ON)?;
        self.clear(2, USB, USB_U2P3_CTRL, 0x0001)?;
        self.put(2, USB, USB_MSC_TIMER, 4095)?;
        if self.is_8156() {
            self.put(2, USB, USB_U1U2_TIMER, 500)?;
        }
        self.clear(2, USB, USB_POWER_CUT, 0x0001)?;
        self.clear(2, USB, USB_MISC_0, 0x0001)?;
        self.clear(1, USB, USB_POWER_CUT, 0x0010 | 0x0020)?;
        self.clear(1, USB, USB_MISC_2, 0x01 | 0x80)?;
        self.clear(1, PLA, PLA_INDICATE_FLAG, 0x01)?;
        self.clear(1, PLA, PLA_SUSPEND_FLAG, 0x01)?;
        self.clear(2, PLA, PLA_EXTRA_STATUS, 0x0100)?;
        self.put(1, PLA, PLA_CRWECR, CONFIG_UNLOCK)?;
        self.clear(2, PLA, PLA_CONFIG34, 0x0008)?;
        self.put(1, PLA, PLA_CRWECR, CONFIG_LOCK)?;
        if self.kind == Rtl8153B {
            self.note_link()?;
        }
        if self.speed == Speed::Super {
            self.set(2, USB, USB_LPM_CONFIG, LPM_U1U2)?;
        }
        if b {
            self.clear(2, PLA, PLA_RCR, 0x0800)?;
            self.set(2, PLA, PLA_CPCR, 0x0001)?;
            self.put(2, USB, USB_FC_TIMER, 0x8000 | 75)?;
            let patch = if self.get(2, PLA, PLA_POL_GPIO_CTRL)? & 0x8000 == 0 { 0x0100 } else { 0 };
            self.change(2, USB, USB_FW_CTRL, 0x0008, patch)?;
            self.set(2, USB, USB_FW_TASK, 0x0002)?;
        }
        if self.is_8156() {
            self.clear(2, PLA, PLA_MAC_PWR_CTRL3, 0x4000)?;
            self.note_link()?;
        } else {
            self.set(2, PLA, PLA_MAC_PWR_CTRL2, 0x8000)?;
        }
        if self.kind == Rtl8156 {
            self.set(1, USB, USB_BMU_CONFIG, 0x02)?;
        }
        if self.is_8156() {
            let v = self.phy_read(OCP_FORCE_MODE)?;
            self.phy_write(OCP_FORCE_MODE, v & !0x8000)?;
        }
        self.finish_init()
    }

    /// Tells the chip's own processor whether the link is up.
    fn note_link(&self) -> Result<(), Error> {
        let up = if self.get(2, PLA, PLA_PHYSTATUS)? & PHYSTATUS_LINK != 0 { 0x8000 } else { 0 };
        self.change(2, PLA, PLA_EXTRA_STATUS, 0x8000, up | 0x0001)
    }

    fn reset(&self) -> Result<(), Error> {
        if self.kind == Rtl8156 {
            self.clear(1, PLA, PLA_CR, CR_TX)?;
            self.clear(2, USB, USB_BMU_RESET, 0x01)?;
            self.set(2, USB, USB_USB_CTRL, 0x0008)?;
            self.clear(1, PLA, PLA_CR, CR_RX)?;
            self.set(2, USB, USB_BMU_RESET, 0x01)?;
            return self.clear(2, USB, USB_USB_CTRL, 0x0008);
        }
        self.put(1, PLA, PLA_CR, CR_RESET)?;
        for _ in 0..100 {
            if self.get(1, PLA, PLA_CR)? & CR_RESET == 0 {
                return Ok(());
            }
            self.bus.sleep_ms(1);
        }
        Err(Error::Timeout("the reset"))
    }

    fn disable_teredo(&self) -> Result<(), Error> {
        if self.is_new() {
            self.put(1, PLA, PLA_TEREDO_CFG, 0xFF)?;
        } else {
            self.clear(2, PLA, PLA_TEREDO_CFG, 0x8000 | 0x00FE | 0x0001)?;
        }
        self.put(2, PLA, PLA_WDT6_CTRL, 0x0010)?;
        self.put(2, PLA, PLA_REALWOW_TIMER, 0)?;
        self.put(4, PLA, PLA_TEREDO_TIMER, 0)
    }

    /// Takes the packet memory back from the chip's own processor.
    fn leave_oob(&self) -> Result<(), Error> {
        self.clear(1, PLA, PLA_OOB_CTRL, NOW_IS_OOB)?;
        self.clear(2, PLA, PLA_SFF_STS_7, 0x4000)?;
        if self.is_8156() {
            return Ok(());
        }
        self.wait(1, PLA, PLA_OOB_CTRL, LINK_LIST_READY, 1000, 1, "the packet memory")?;
        self.set(2, PLA, PLA_SFF_STS_7, 0x8000)?;
        self.wait(1, PLA, PLA_OOB_CTRL, LINK_LIST_READY, 1000, 1, "the packet memory")
    }

    /// Leaves VLAN tags in the frames.
    fn keep_vlan(&self) -> Result<(), Error> {
        if self.is_8156() {
            self.clear(2, PLA, PLA_RCR1, 0x0040 | 0x0080)
        } else {
            self.clear(2, PLA, PLA_CPCR, 0x0040)
        }
    }

    fn nic_8152(&self) -> Result<(), Error> {
        self.phy_write(OCP_ALDPS_CONFIG, 0x0200 | 0x0100 | 0x0010)?;
        self.bus.sleep_ms(20);
        self.clear(4, PLA, PLA_RCR, RCR_ACCEPT)?;
        self.set(2, PLA, PLA_MISC_1, 0x0008)?;
        self.disable_teredo()?;
        self.put(1, PLA, PLA_CRWECR, CONFIG_LOCK)?;
        self.put(1, PLA, PLA_CR, 0)?;
        self.leave_oob()?;
        self.reset()?;
        let (fifo1, fifo2) = if self.speed == Speed::Full { (0x60, 0x78) } else { (0x38, 0x48) };
        self.put(4, PLA, PLA_RXFIFO_CTRL0, 0x0008_0002)?;
        self.put(4, PLA, PLA_RXFIFO_CTRL1, fifo1)?;
        self.put(4, PLA, PLA_RXFIFO_CTRL2, fifo2)?;
        self.put(4, PLA, PLA_TXFIFO_CTRL, 0x0040_0008)?;
        self.put(1, USB, USB_TX_AGG, 0x03)?;
        self.put(4, USB, USB_RX_BUF_TH, 0x7A12_0180)?;
        self.put(4, USB, USB_TX_DMA, 0x0001 | 0x0100)?;
        self.keep_vlan()?;
        self.put(2, PLA, PLA_RMS, FRAME)?;
        self.set(2, PLA, PLA_TCR0, 0x0080)?;
        self.phy_write(OCP_ALDPS_CONFIG, 0x8000 | 0x0200 | 0x0100 | 0x0010)
    }

    fn nic_8153(&self) -> Result<(), Error> {
        if self.is_new() {
            self.clear(2, USB, USB_LPM_CONFIG, LPM_U1U2)?;
        } else {
            self.tolerance(0)?;
        }
        self.clear(2, USB, USB_U2P3_CTRL, 0x0001)?;
        // The PHY must be awake.
        let v = self.phy_read(OCP_POWER_CFG)?;
        self.phy_write(OCP_POWER_CFG, v & !EN_ALDPS)?;
        for _ in 0..20 {
            self.bus.sleep_ms(1);
            if self.get(2, PLA, PLA_ALDPS_STATE)? & 0x0100 != 0 {
                break;
            }
        }
        self.set(2, PLA, PLA_MISC_1, 0x0008)?;
        self.disable_teredo()?;
        self.clear(4, PLA, PLA_RCR, RCR_ACCEPT)?;
        self.reset()?;
        self.clear(1, USB, USB_BMU_RESET, 0x03)?;
        self.set(1, USB, USB_BMU_RESET, 0x03)?;
        self.leave_oob()?;
        self.keep_vlan()?;
        self.put(2, PLA, PLA_RMS, FRAME)?;
        self.put(1, PLA, PLA_MTPS, 192)?;
        if self.is_8156() {
            let a = self.kind == Rtl8156;
            self.put(2, PLA, PLA_RX_FIFO_FULL, if a { 1024 } else { 512 })?;
            self.put(2, PLA, PLA_RX_FIFO_EMPTY, if a { 2048 } else { 1024 })?;
            self.put(2, PLA, PLA_TXFIFO_CTRL, 8)?;
            self.put(2, PLA, PLA_TXFIFO_FULL, 128)?;
            if a {
                self.set(2, USB, USB_BMU_CONFIG, 0x02)?;
            }
            self.change(2, PLA, PLA_RXFIFO_FULL, 0x0FFF, 0x0008)?;
            self.clear(2, PLA, PLA_MAC_PWR_CTRL3, 0x4000)?;
            self.clear(2, USB, USB_SPEED_OPTION, 0x0100 | 0x0200)?;
            self.put(4, USB, USB_RX_BUF_TH, 0x0060_0400)?;
        } else {
            self.set(2, PLA, PLA_TCR0, 0x0080)?;
            self.reset()?;
            self.put(4, PLA, PLA_RXFIFO_CTRL0, 0x0008_0002)?;
            self.put(2, PLA, PLA_RXFIFO_CTRL1, 0x00A0)?;
            self.put(2, PLA, PLA_RXFIFO_CTRL2, 0x0110)?;
            self.put(4, PLA, PLA_TXFIFO_CTRL, 0x0100_0008)?;
            if self.kind == Rtl8153B {
                self.put(4, USB, USB_RX_BUF_TH, 0x0001_0001)?;
                self.clear(2, PLA, PLA_MAC_PWR_CTRL3, 0x4000)?;
            } else {
                self.set(1, PLA, PLA_CONFIG6, 0x01)?;
                self.clear(1, PLA, PLA_LWAKE_CTRL, 0x80)?;
                self.clear(2, USB, USB_SSPHYLINK1, 0x0002)?;
            }
        }
        let v = self.phy_read(OCP_POWER_CFG)?;
        self.phy_write(OCP_POWER_CFG, v | EN_ALDPS)?;
        if matches!(self.version, 0x5C20 | 0x5C30) || self.is_8156() {
            self.set(2, USB, USB_U2P3_CTRL, 0x0001)?;
        }
        if !self.is_new() {
            self.tolerance(0xFF)
        } else if self.speed == Speed::Super {
            self.set(2, USB, USB_LPM_CONFIG, LPM_U1U2)
        } else {
            Ok(())
        }
    }

    /// The MAC address, how to gather packets, then the engines.
    fn enable(&self, mac: &[u8; 6]) -> Result<(), Error> {
        self.put(1, PLA, PLA_CRWECR, CONFIG_UNLOCK)?;
        let mut m = [0; 8];
        m[..6].copy_from_slice(mac);
        self.bus.write(REQUEST, PLA_IDR, PLA | 0x3F, &m)?;
        self.put(1, PLA, PLA_CRWECR, CONFIG_LOCK)?;
        if self.kind != Rtl8152 {
            if self.kind == Rtl8156B {
                self.clear(2, USB, USB_RX_AGGR_NUM, 0x01FF)?;
            }
            // A transfer is sent when another packet might not fit.
            let early = self.rx_size() as u32 - FRAME - RX_HEADER as u32 - 8;
            if self.is_new() {
                self.put(2, USB, USB_RX_EARLY_SIZE, early / 8)?;
                self.put(2, USB, USB_RX_EARLY_AGG, if self.kind == Rtl8153B { 158 } else { 80 })?;
                self.put(2, USB, USB_PM_CTRL_STATUS, 1875)?;
                if self.speed == Speed::High {
                    self.change(2, USB, USB_L1_CTRL, 0x000F, 0x0001)?;
                }
            } else {
                self.put(2, USB, USB_RX_EARLY_SIZE, early / 4)?;
                let ns = match self.speed {
                    Speed::Super => 85_000,
                    Speed::High => 250_000,
                    Speed::Full => 524_280,
                };
                self.put(2, USB, USB_RX_EARLY_AGG, ns / 8)?;
            }
            if self.version == 0x7420 {
                self.set(2, PLA, PLA_MAC_PWR_CTRL4, 0x0040)?;
            }
            if self.version == 0x6010 || self.kind == Rtl8156B {
                self.clear(2, USB, USB_FW_TASK, 0x0002)?;
                self.bus.sleep_ms(1);
                self.set(2, USB, USB_FW_TASK, 0x0002)?;
            }
        }
        self.clear(2, PLA, PLA_FMC, 0x0001)?;
        self.set(2, PLA, PLA_FMC, 0x0001)?;
        self.set(1, PLA, PLA_CR, CR_RX | CR_TX)?;
        if self.is_new() {
            self.put(1, USB, USB_UPT_RXDMA_OWN, 0x01 | 0x02)?;
        }
        self.clear(2, PLA, PLA_MISC_1, 0x0008)
    }

    fn negotiate(&self) -> Result<(), Error> {
        let mii = |r: u8| OCP_BASE_MII + r as u16 * 2;
        self.phy_write(mii(MII_ADVERTISE), ADVERTISE_ALL)?;
        if self.kind != Rtl8152 {
            self.phy_write(mii(MII_GIGA_CONTROL), GIGA_FULL | GIGA_HALF)?;
        }
        if self.is_8156() && self.version != 0x7420 {
            let v = self.phy_read(OCP_10GBT_CTRL)?;
            if v != 0xFFFF {
                self.phy_write(OCP_10GBT_CTRL, v | 0x0080)?;
            }
        }
        self.phy_write(mii(MII_BMCR), BMCR_NEGOTIATE)
    }

    pub fn link(&self) -> Result<Option<Link>, Error> {
        let s = self.get(2, PLA, PLA_PHYSTATUS)?;
        if s & PHYSTATUS_LINK == 0 {
            return Ok(None);
        }
        let mbps = match s {
            s if s & 0x0400 != 0 => 2500,
            s if s & 0x0010 != 0 => 1000,
            s if s & 0x0008 != 0 => 100,
            _ => 10,
        };
        Ok(Some(Link { mbps, full_duplex: s & 0x0001 != 0 || mbps == 2500 }))
    }

    /// The link came up: the engines may have stopped with the last one.
    pub fn link_up(&self) -> Result<(), Error> {
        self.set(1, PLA, PLA_CR, CR_RX | CR_TX)
    }
}

/// The header of a frame to send: it is the first and last piece of it.
pub fn wrap_frame(frame: &[u8], max_packet: u16) -> Vec<u8> {
    wrap(frame, max_packet, |len| ((len | 1 << 31 | 1 << 30) as u64).to_le_bytes())
}

/// Where the frames of a received transfer are, without their CRC.
pub fn frames(b: &[u8]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(h) = le32(b, at) {
        let len = (h & 0x7FFF) as usize;
        let start = at + RX_HEADER;
        if len < 14 + 4 || start + len > b.len() {
            break;
        }
        out.push(start..start + len - 4);
        at = (start + len + 7) & !7;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use core::cell::RefCell;

    /// A chip that is only its registers, always ready.
    struct Fake {
        regs: RefCell<BTreeMap<(u16, u16), u8>>,
        phy: RefCell<BTreeMap<u16, u16>>,
    }

    impl Fake {
        fn new(version: u16) -> Fake {
            let f = Fake { regs: Default::default(), phy: Default::default() };
            f.poke(PLA, PLA_TCR1, &version.to_le_bytes());
            f.poke(PLA, PLA_BOOT_CTRL, &[2]);
            f.poke(PLA, PLA_OOB_CTRL, &[0x82]);
            f.poke(PLA, PLA_BACKUP, &[2, 3, 4, 5, 6, 7]);
            f.phy.borrow_mut().insert(OCP_PHY_STATUS, 3);
            f
        }
        fn poke(&self, bank: u16, reg: u16, v: &[u8]) {
            for (i, b) in v.iter().enumerate() {
                self.regs.borrow_mut().insert((bank, reg + i as u16), *b);
            }
        }
        fn peek(&self, bank: u16, reg: u16) -> u8 {
            *self.regs.borrow().get(&(bank, reg)).unwrap_or(&0)
        }
        /// The PHY register behind a MAC address.
        fn window(&self, bank: u16, reg: u16) -> Option<u16> {
            (bank == PLA && reg & 0xF000 == 0xB000)
                .then(|| u16::from_le_bytes([self.peek(PLA, PLA_OCP_GPHY_BASE), self.peek(PLA, PLA_OCP_GPHY_BASE + 1)]) | reg & 0xFFF)
        }
    }

    impl Bus for Fake {
        fn read(&self, r: u8, reg: u16, bank: u16, d: &mut [u8]) -> Result<(), Error> {
            assert!(r == REQUEST && reg % 4 == 0 && d.len() % 4 == 0 && bank & !PLA == 0);
            for (i, b) in d.iter_mut().enumerate() {
                let reg = reg + i as u16;
                *b = match self.window(bank, reg) {
                    Some(p) => self.phy.borrow().get(&(p & !1)).unwrap_or(&0).to_le_bytes()[p as usize & 1],
                    None => self.peek(bank, reg),
                };
            }
            Ok(())
        }
        fn write(&self, r: u8, reg: u16, index: u16, d: &[u8]) -> Result<(), Error> {
            assert!(r == REQUEST && reg % 4 == 0 && d.len() % 4 == 0);
            let (bank, mask) = (index & PLA, index & 0xFF);
            for (i, b) in d.iter().enumerate() {
                let on = if d.len() == 8 { mask >> i & 1 } else { mask >> i & mask >> (i + 4) & 1 };
                let reg = reg + i as u16;
                if on == 0 {
                    continue;
                }
                if let Some(p) = self.window(bank, reg) {
                    let mut phy = self.phy.borrow_mut();
                    let v = phy.entry(p & !1).or_insert(0);
                    let mut x = v.to_le_bytes();
                    x[p as usize & 1] = *b;
                    *v = u16::from_le_bytes(x);
                } else {
                    // The reset bit falls at once.
                    let b = if (bank, reg) == (PLA, PLA_CR) { *b & !(CR_RESET as u8) } else { *b };
                    self.poke(bank, reg, &[b]);
                }
            }
            Ok(())
        }
        fn sleep_ms(&self, _: u32) {}
    }

    #[test]
    fn bytes_in_a_word() {
        let c = Realtek::new(Fake::new(0x5C30), Speed::High).unwrap();
        c.put(4, USB, 0xD400, 0x4433_2211).unwrap();
        c.put(1, USB, 0xD403, 0xAA).unwrap();
        c.put(2, USB, 0xD400, 0xBBCC).unwrap();
        assert_eq!(c.get(4, USB, 0xD400).unwrap(), 0xAA33_BBCC);
        assert_eq!(c.get(2, USB, 0xD402).unwrap(), 0xAA33);
        assert_eq!(c.get(1, USB, 0xD401).unwrap(), 0xBB);
        assert_eq!(c.get(4, PLA, 0xD400).unwrap(), 0);
        c.phy_write(0xA412, 0x1234).unwrap();
        c.phy_write(0x2412, 0x5678).unwrap();
        assert_eq!(c.phy_read(0xA412).unwrap(), 0x1234);
    }

    #[test]
    fn starts_every_chip() {
        for v in [0x4C00, 0x4C10, 0x5C00, 0x5C10, 0x5C20, 0x5C30, 0x6000, 0x6010, 0x7020, 0x7030, 0x7410, 0x7420] {
            for speed in [Speed::Full, Speed::High, Speed::Super] {
                let c = Realtek::new(Fake::new(v), speed).unwrap();
                c.start(&[2, 9, 8, 7, 6, 5]).unwrap();
                let f = &c.bus;
                assert_eq!(f.peek(PLA, PLA_CR), 0x0C, "{v:x}");
                assert_eq!(f.peek(PLA, PLA_RCR) & 0x0F, 0x0E);
                assert_eq!(f.peek(PLA, PLA_MISC_1) & 8, 0);
                assert_eq!(f.peek(PLA, PLA_OOB_CTRL), 0x02);
                assert_eq!((0..6).map(|i| f.peek(PLA, PLA_IDR + i)).collect::<Vec<_>>(), [2, 9, 8, 7, 6, 5]);
                let phy = f.phy.borrow();
                assert_eq!(phy[&0xA400], 0x1200);
                assert_eq!(phy.contains_key(&0xA412), c.kind != Rtl8152);
                assert_eq!(phy.contains_key(&OCP_10GBT_CTRL), matches!(v, 0x7020..=0x7410));
            }
        }
        assert!(Realtek::new(Fake::new(0x1030), Speed::Super).is_err());
        assert!(Realtek::new(Fake::new(0), Speed::Super).is_err());
    }

    #[test]
    fn the_link() {
        let c = Realtek::new(Fake::new(0x7410), Speed::Super).unwrap();
        assert_eq!(c.link().unwrap(), None);
        for (s, mbps, full_duplex) in [(0x0402u16, 2500, true), (0x0013, 1000, true), (0x000A, 100, false), (0x0007, 10, true)] {
            c.bus.poke(PLA, PLA_PHYSTATUS, &s.to_le_bytes());
            assert_eq!(c.link().unwrap(), Some(Link { mbps, full_duplex }));
        }
    }

    #[test]
    fn splits_transfers() {
        let mut t = Vec::new();
        for n in [60usize, 1514, 61] {
            t.resize(t.len().next_multiple_of(8), 0);
            t.extend_from_slice(&(n as u32 + 4).to_le_bytes());
            t.resize(t.len() + 20, 0);
            t.resize(t.len() + n, n as u8);
            t.extend_from_slice(&[0xCC; 4]);
        }
        let f = frames(&t);
        assert_eq!(f.iter().map(|r| r.len()).collect::<Vec<_>>(), [60, 1514, 61]);
        assert!(f.iter().all(|r| t[r.clone()].iter().all(|b| *b == r.len() as u8)));
        for n in 0..t.len() {
            assert!(frames(&t[..n]).len() < 3);
        }
        assert!(frames(&[0; 64]).is_empty());
    }
}
