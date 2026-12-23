//! Realtek RTL8852BE, RTL8852CE and RTL8852AE (802.11ax, Wi-Fi 6) PCIe
//! driver, not yet tried on the cards.
//!
//! What it does, each stage logged so that a run on the real card tells
//! how far it got:
//!
//!   1. maps the card's registers (BAR 2);
//!   2. reads the chip's cut (SYS_CFG1, and the analog cut over the crystal
//!      serial interface);
//!   3. powers the chip on (the 8852B sequence; off and on again if it was
//!      left on);
//!   4. reads the efuse: the card's MAC address, RFE type and country;
//!   5. picks the firmware image for the cut out of the embedded file and
//!      checks its sections;
//!   6. powers the chip off and on again with what the efuse said (RFE
//!      type, power calibration), and turns the host DMA on;
//!   7. sets the DMAC up for the download (DLE buffers, command channel
//!      flow control);
//!   8. gives the card its DMA rings (PCIe set-up before the download);
//!   9. starts the card's CPU in download mode;
//!  10. sends the firmware's header on the command channel (CH12);
//!  11. sends the firmware's sections;
//!  12. waits for the firmware to say it runs (stages 9-12 tried up to five
//!      times, as rtw89 does);
//!  13. the MAC (`mac`);
//!  14. the baseband, radio and NCTL tables from the firmware file (`phy`);
//!  15. port 0, MAC id 0 and the station role in the firmware, whose C2H
//!      answers show the command path works;
//!  16. channel 1;
//!  17. the receive filter opened, a short count of frames on 1, 6, 11;
//!  18. the receive worker; 19. transmit; 20. the radio registered with the
//!      kernel (`wifi_register`), whose station does the rest (`radio`).
//!
//! Left out: the radio calibrations, transmit power tables, the firmware's
//! rate adaptation, Bluetooth coexistence, power saving, DFS channels.
//!
//! The registers, bits and sequences come from the Linux rtw89 driver
//! (rtw8852b.c, rtw8852b_common.c, rtw8852b_rfk.c, mac.c, efuse.c, fw.c,
//! phy.c, cam.c, pci.c, reg.h, core.c), Copyright(c) 2019-2022
//! Realtek Corporation, licensed "GPL-2.0 OR BSD-3-Clause" and used here
//! under BSD-3-Clause; the code is written anew. See README.md.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use justdrv::{DeviceInfo, Mmio, Pci, Status, E_IO, E_NODEV, E_NOMEM, RES_MEMORY};
use rtw8852b_fw as fw;

mod fwdl;
mod mac;
mod pci;
mod phy;
mod radio;

justdrv::driver! {
    name: "rtw8852be",
    version: "0.1.0",
    probe: probe,
}

/// linux-firmware's rtw89/rtw8852b_fw-2.bin, unchanged (licence:
/// firmware/LICENCE.rtlwifi_firmware.txt).
static FIRMWARE: &[u8] = include_bytes!("../firmware/rtw8852b_fw-2.bin");
/// linux-firmware's rtw89/rtw8852c_fw-1.bin, unchanged (same licence).
static FIRMWARE_C: &[u8] = include_bytes!("../firmware/rtw8852c_fw-1.bin");
/// linux-firmware's rtw89/rtw8852a_fw.bin, unchanged (same licence). It
/// carries no tables: those come from rtw89's rtw8852a_table.c, turned into
/// a blob (see the README).
static FIRMWARE_A: &[u8] = include_bytes!("../firmware/rtw8852a_fw.bin");
static TABLES_A: &[u8] = include_bytes!("../firmware/rtw8852a_tables.bin");

/// One step of the 8852A's power tables (rtw89_pwr_cfg, the PCIe rows):
/// the cuts it applies to (a mask of 1 << cv), then a byte register and
/// the bits of `msk` to write as in `val`, or to wait for.
#[derive(Clone, Copy)]
enum Pwr {
    W(u8, usize, u8, u8),
    Poll(u8, usize, u8, u8),
}

const CV_ALL: u8 = 0xFF;
const CV_A: u8 = 1 << 0;
const CV_B: u8 = 1 << 1;

/// rtw8852a_pwron (PCIe and common rows).
const PWR_ON_A: [Pwr; 21] = [
    Pwr::W(CV_B, 0x00C6, 1 << 6, 1 << 6),
    Pwr::W(CV_ALL, 0x0005, 1 << 4 | 1 << 3, 0),
    Pwr::W(CV_ALL, 0x0005, 1 << 7, 0),
    Pwr::W(CV_ALL, 0x0005, 1 << 2, 0),
    Pwr::Poll(CV_ALL, 0x0006, 1 << 1, 1 << 1),
    Pwr::W(CV_ALL, 0x0006, 1 << 0, 1 << 0),
    Pwr::W(CV_ALL, 0x0005, 1 << 0, 1 << 0),
    Pwr::Poll(CV_ALL, 0x0005, 1 << 0, 0),
    Pwr::W(CV_ALL, 0x0088, 1 << 0, 1 << 0),
    Pwr::W(CV_ALL, 0x0088, 1 << 0, 0),
    Pwr::W(CV_ALL, 0x0088, 1 << 0, 1 << 0),
    Pwr::W(CV_ALL, 0x0088, 1 << 0, 0),
    Pwr::W(CV_ALL, 0x0088, 1 << 0, 1 << 0),
    Pwr::W(CV_ALL, 0x0083, 1 << 6, 0),
    Pwr::W(CV_ALL, 0x0080, 1 << 5, 1 << 5),
    Pwr::W(CV_ALL, 0x0024, 0x1F, 0),
    Pwr::W(CV_ALL, 0x02A0, 1 << 1, 1 << 1),
    Pwr::W(CV_ALL, 0x02A2, 1 << 7 | 1 << 6 | 1 << 5, 0),
    Pwr::W(CV_ALL, 0x0071, 1 << 4, 0),
    Pwr::W(CV_A, 0x0010, 1 << 2, 1 << 2),
    Pwr::W(CV_A, 0x02A0, 1 << 7 | 1 << 6, 0),
];

/// rtw8852a_pwroff (PCIe and common rows).
const PWR_OFF_A: [Pwr; 10] = [
    Pwr::W(CV_ALL, 0x02F0, 0xFF, 0),
    Pwr::W(CV_ALL, 0x02F1, 0xFF, 0),
    Pwr::W(CV_ALL, 0x0006, 1 << 0, 1 << 0),
    Pwr::W(CV_ALL, 0x0002, 1 << 1 | 1 << 0, 0),
    Pwr::W(CV_ALL, 0x0082, 1 << 1 | 1 << 0, 0),
    Pwr::W(CV_ALL, 0x0005, 1 << 1, 1 << 1),
    Pwr::Poll(CV_ALL, 0x0005, 1 << 1, 0),
    Pwr::W(CV_ALL, 0x0091, 1 << 0, 0),
    Pwr::W(CV_ALL, 0x0092, 1 << 4, 1 << 4),
    Pwr::W(CV_ALL, 0x0005, 1 << 2, 1 << 2),
];

// Registers (reg.h).
const SYS_ISO_CTRL: usize = 0x0000;
const SYS_FUNC_EN: usize = 0x0002;
const SYS_PW_CTRL: usize = 0x0004;
const SYS_WL_EFUSE_CTRL: usize = 0x000A;
const SYS_SWR_CTRL1: usize = 0x0010;
const SYS_ADIE_PAD_PWR_CTRL: usize = 0x0018;
const AFE_LDO_CTRL: usize = 0x0020;
const EFUSE_CTRL: usize = 0x0030;
const SYS_SDIO_CTRL: usize = 0x0070;
const PLATFORM_ENABLE: usize = 0x0088;
const WLLPS_CTRL: usize = 0x0090;
const PMC_DBG_CTRL2: usize = 0x00CC;
const SYS_CFG1: usize = 0x00F0;
const SPS_DIG_ON_CTRL0: usize = 0x0200;
const SPS_ANA_ON_CTRL2: usize = 0x0228;
const HCI_LDO_CTRL: usize = 0x007A;
const WLAN_XTAL_SI_CTRL: usize = 0x0270;
const EECS_EESK_FUNC_SEL: usize = 0x02D8;
const WLRF_CTRL: usize = 0x02F0;
const IC_PWR_STATE: usize = 0x03F0;
const SPS_DIG_OFF_CTRL0: usize = 0x0400;
const DMAC_FUNC_EN: usize = 0x8400;
const CMAC_FUNC_EN: usize = 0xC000;

const fn bit(n: u32) -> u32 {
    1 << n
}

// SYS_PW_CTRL
const APFN_ONMAC: u32 = bit(8);
const APFM_OFFMAC: u32 = bit(9);
const APFM_SWLPS: u32 = bit(10);
const AFSM_WLSUS_EN: u32 = bit(11);
const AFSM_PCIE_SUS_EN: u32 = bit(12);
const APDM_HPDN: u32 = bit(15);
const EN_WLON: u32 = bit(16);
const RDY_SYSPWR: u32 = bit(17);
const DIS_WLBT_PDNSUSEN_SOPC: u32 = bit(18);
// SYS_ISO_CTRL
const ISO_EB2CORE: u32 = bit(8);
const PWC_EV2EF_B14: u32 = bit(14);
const PWC_EV2EF_B15: u32 = bit(15);
// Others
const DIS_WLBT_LPSEN_LOPC: u32 = bit(1);
const AON_OFF_PC_EN: u32 = bit(23);
const PLATFORM_EN: u8 = 1;
const PCIE_CALIB_EN_V1: u32 = bit(12);
const SYM_PADPDN_WL_RFC_1P3: u32 = bit(5);
const SYM_PADPDN_WL_PTA_1P3: u32 = bit(6);
const SYSON_DIS_PMCR_AX_WRMSK: u32 = bit(2);
const AFC_AFEDIG: u32 = bit(17);
const FEN_BBRSTB: u8 = 1;
const FEN_BB_GLB_RSTN: u8 = 2;
const SYM_CTRL_SPS_PWMFREQ: u32 = bit(10);
const AUTOLOAD_SUS: u16 = 1 << 5;
const EF_RDY: u32 = bit(29);
const SW_LPS_OPTION: u32 = 0x0001_A0B2;
const DEFAULT_SPS_ANA: u16 = 0x4F42;
/// SPS_ANA_ON_CTRL2 on RFE type 5 boards (RTL8852B_RFE_05_SPS_ANA).
const RFE_05_SPS_ANA: u16 = 0x4A82;
const MAC_ON: u32 = 1;

const DMAC_ALL: u32 = bit(30)
    | bit(29)
    | bit(28)
    | bit(27)
    | bit(26)
    | bit(25)
    | bit(24)
    | bit(23)
    | bit(22)
    | bit(21)
    | bit(20)
    | bit(19)
    | bit(18)
    | bit(17)
    | bit(16)
    | bit(15);
const CMAC_ALL: u32 = bit(30) | bit(29) | bit(28) | bit(15) | bit(5) | bit(4) | bit(3) | bit(2) | bit(1) | bit(0);

// The crystal's serial interface: offsets and bits (mac.h).
const XTAL_SI_CV: u8 = 0x41;
const XTAL_SI_XTAL_XMD_2: u8 = 0x24;
const XTAL_SI_XTAL_XMD_4: u8 = 0x26;
const XTAL_SI_WL_RFC_S0: u8 = 0x80;
const XTAL_SI_WL_RFC_S1: u8 = 0x81;
const XTAL_SI_ANAPAR_WL: u8 = 0x90;
const XTAL_SI_SRAM_CTRL: u8 = 0xA1;
const SI_PON_WEI: u8 = 1 << 0;
const SI_PON_EI: u8 = 1 << 1;
const SI_OFF_WEI: u8 = 1 << 2;
const SI_OFF_EI: u8 = 1 << 3;
const SI_RFC2RF: u8 = 1 << 4;
const SI_SHDN_WL: u8 = 1 << 5;
const SI_GND_SHDN_WL: u8 = 1 << 6;
const SI_SRAM2RFC: u8 = 1 << 7;
const SI_SRAM_DIS: u8 = 1 << 1;
const SI_LDO_LPS: u8 = 0x70;
const SI_LPS_CAP: u8 = 0x0F;
const SI_RF00: u8 = 1;

// The efuse (rtw8852b.c, rtw8852b_common.h).
const PHYSICAL_EFUSE: usize = 1216;
const LOGICAL_EFUSE: usize = 2048;
const SEC_CTRL_EFUSE: usize = 4;
const EFUSE_RFE_TYPE: usize = 0x2CA;
const EFUSE_COUNTRY: usize = 0x2CB;
const EFUSE_PCIE_MAC: usize = 0x400;
/// The physical calibration area (phycap_addr, phycap_size), and the byte
/// that says the power calibration was done at the factory.
const PHYCAP_ADDR: usize = 0x580;
const PHYCAP_SIZE: usize = 128;
const PWR_K_CHK_OFFSET: usize = 0x5E9;
const PWR_K_CHK_VALUE: u8 = 0xAA;

/// What the power-on needs from the efuse (rtw8852b_pwr_sps_ana and the
/// trims at the end of rtw8852b_pwr_on_func); none before it is read.
struct Trim {
    rfe: u8,
    power_k: bool,
    cut_b: bool,
}

/// Why a stage stopped: what it waited for, and the register's value then.
struct Fail(&'static str, u32);

struct Chip {
    r: Mmio,
    /// An RTL8852CE (10ec:c852) rather than an RTL8852BE.
    c: bool,
    /// An RTL8852AE (10ec:8852, 10ec:a85a).
    a: bool,
    /// The chip's cut (0 for A, 1 for B...).
    cv: u8,
}

impl Chip {
    /// The firmware file for this chip.
    fn firmware(&self) -> &'static [u8] {
        if self.a {
            FIRMWARE_A
        } else if self.c {
            FIRMWARE_C
        } else {
            FIRMWARE
        }
    }

    /// rtw89_mac_sub_pwr_seq over one of the 8852A's tables: byte writes
    /// and polls (1 ms steps, 2 s at most) for this cut.
    fn power_seq(&self, seq: &[Pwr]) -> Result<(), Fail> {
        let cv = 1u8 << self.cv.min(7);
        for &step in seq {
            match step {
                Pwr::W(m, a, msk, val) if m & cv != 0 => {
                    let v = self.r.read8(a) & !msk | val & msk;
                    self.r.write8(a, v);
                }
                Pwr::Poll(m, a, msk, val) if m & cv != 0 => {
                    let start = justdrv::time_ms();
                    loop {
                        let v = self.r.read8(a);
                        if (v ^ val) & msk == 0 {
                            break;
                        }
                        if justdrv::time_ms() - start > 2000 {
                            return Err(Fail("a power table poll", (a as u32) << 16 | v as u32));
                        }
                        justdrv::sleep_ms(1);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn r32(&self, a: usize) -> u32 {
        self.r.read32(a)
    }
    fn w32(&self, a: usize, v: u32) {
        self.r.write32(a, v)
    }
    fn set32(&self, a: usize, b: u32) {
        self.w32(a, self.r32(a) | b)
    }
    fn clr32(&self, a: usize, b: u32) {
        self.w32(a, self.r32(a) & !b)
    }
    fn mask32(&self, a: usize, mask: u32, v: u32) {
        let shift = mask.trailing_zeros();
        self.w32(a, (self.r32(a) & !mask) | ((v << shift) & mask))
    }
    fn set8(&self, a: usize, b: u8) {
        self.r.write8(a, self.r.read8(a) | b)
    }
    fn clr8(&self, a: usize, b: u8) {
        self.r.write8(a, self.r.read8(a) & !b)
    }
    fn set16(&self, a: usize, b: u16) {
        self.r.write16(a, self.r.read16(a) | b)
    }
    fn clr16(&self, a: usize, b: u16) {
        self.r.write16(a, self.r.read16(a) & !b)
    }

    /// Waits up to `ms` for `cond` on register `a`.
    fn poll(&self, what: &'static str, a: usize, ms: u64, cond: impl Fn(u32) -> bool) -> Result<u32, Fail> {
        let start = justdrv::time_ms();
        loop {
            let v = self.r32(a);
            if cond(v) {
                return Ok(v);
            }
            if justdrv::time_ms() - start > ms {
                return Err(Fail(what, v));
            }
            core::hint::spin_loop();
        }
    }

    /// A write over the crystal's serial interface (the bits of `mask`).
    fn xtal_write(&self, off: u8, val: u8, mask: u8) -> Result<(), Fail> {
        self.w32(WLAN_XTAL_SI_CTRL, off as u32 | (val as u32) << 8 | (mask as u32) << 16 | bit(31));
        self.poll("crystal serial interface (write)", WLAN_XTAL_SI_CTRL, 50, |v| v & bit(31) == 0)?;
        Ok(())
    }

    fn xtal_read(&self, off: u8) -> Result<u8, Fail> {
        self.w32(WLAN_XTAL_SI_CTRL, off as u32 | 1 << 24 | bit(31));
        let v = self.poll("crystal serial interface (read)", WLAN_XTAL_SI_CTRL, 50, |v| v & bit(31) == 0)?;
        Ok((v >> 8) as u8)
    }

    /// The 8852B power-on sequence (rtw8852b_pwr_on_func); `trim` is none
    /// at probe, before the efuse is read.
    fn power_on(&self, trim: Option<&Trim>) -> Result<(), Fail> {
        if self.a {
            return self.power_seq(&PWR_ON_A);
        }
        if self.c {
            return self.power_on_c();
        }
        match trim {
            Some(t) if t.rfe == 5 => self.r.write16(SPS_ANA_ON_CTRL2, RFE_05_SPS_ANA),
            Some(_) => {}
            None => self.r.write16(SPS_ANA_ON_CTRL2, DEFAULT_SPS_ANA),
        }
        self.clr32(SYS_PW_CTRL, AFSM_WLSUS_EN | AFSM_PCIE_SUS_EN);
        self.set32(SYS_PW_CTRL, DIS_WLBT_PDNSUSEN_SOPC);
        self.set32(WLLPS_CTRL, DIS_WLBT_LPSEN_LOPC);
        self.clr32(SYS_PW_CTRL, APDM_HPDN);
        self.clr32(SYS_PW_CTRL, APFM_SWLPS);
        self.poll("system power ready", SYS_PW_CTRL, 20, |v| v & RDY_SYSPWR != 0)?;
        self.set32(AFE_LDO_CTRL, AON_OFF_PC_EN);
        self.poll("always-on power", AFE_LDO_CTRL, 20, |v| v & AON_OFF_PC_EN != 0)?;
        // Digital switching regulator, RFE type not known yet.
        self.mask32(SPS_DIG_OFF_CTRL0, 0x03, 0x1);
        self.mask32(SPS_DIG_OFF_CTRL0, 0x30, 0x3);
        self.set32(SYS_PW_CTRL, EN_WLON);
        self.set32(SYS_PW_CTRL, APFN_ONMAC);
        self.poll("MAC power on", SYS_PW_CTRL, 20, |v| v & APFN_ONMAC == 0)?;
        for _ in 0..2 {
            self.set8(PLATFORM_ENABLE, PLATFORM_EN);
            self.clr8(PLATFORM_ENABLE, PLATFORM_EN);
        }
        self.set8(PLATFORM_ENABLE, PLATFORM_EN);
        self.clr32(SYS_SDIO_CTRL, PCIE_CALIB_EN_V1);
        self.set32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_PTA_1P3);
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_GND_SHDN_WL, SI_GND_SHDN_WL)?;
        self.set32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_RFC_1P3);
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_SHDN_WL, SI_SHDN_WL)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_OFF_WEI, SI_OFF_WEI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_OFF_EI, SI_OFF_EI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_RFC2RF)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_PON_WEI, SI_PON_WEI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_PON_EI, SI_PON_EI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_SRAM2RFC)?;
        self.xtal_write(XTAL_SI_SRAM_CTRL, 0, SI_SRAM_DIS)?;
        self.xtal_write(XTAL_SI_XTAL_XMD_2, 0, SI_LDO_LPS)?;
        self.xtal_write(XTAL_SI_XTAL_XMD_4, 0, SI_LPS_CAP)?;
        self.set32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK);
        self.set32(SYS_ISO_CTRL, ISO_EB2CORE);
        self.clr32(SYS_ISO_CTRL, PWC_EV2EF_B15);
        justdrv::sleep_ms(1);
        self.clr32(SYS_ISO_CTRL, PWC_EV2EF_B14);
        self.clr32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK);
        // The regulator trims, when the efuse is valid and the factory did
        // not calibrate the power.
        if let Some(t) = trim.filter(|t| !t.power_k) {
            self.mask32(SPS_DIG_ON_CTRL0, 0xF, 0x9);
            self.mask32(SPS_DIG_ON_CTRL0, 0xF << 22, 0xA);
            if t.cut_b {
                self.set32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK);
                let v = self.r.read16(HCI_LDO_CTRL) & !0xF | 0xA;
                self.r.write16(HCI_LDO_CTRL, v);
                self.clr32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK);
            }
        }
        self.set32(DMAC_FUNC_EN, DMAC_ALL);
        self.set32(CMAC_FUNC_EN, CMAC_ALL);
        // EESK pin: Bluetooth log.
        self.mask32(EECS_EESK_FUNC_SEL, 0xF0, 0x1);
        Ok(())
    }

    /// The 8852C power-on sequence (rtw8852c_pwr_on_func): no regulator
    /// trims, no always-on power step.
    fn power_on_c(&self) -> Result<(), Fail> {
        if (self.r32(0x00F4) >> 3) & 0x7 == 3 {
            self.set32(0x0218, bit(16));
        }
        self.clr32(SYS_PW_CTRL, AFSM_WLSUS_EN | AFSM_PCIE_SUS_EN);
        self.set32(SYS_PW_CTRL, DIS_WLBT_PDNSUSEN_SOPC);
        self.set32(WLLPS_CTRL, DIS_WLBT_LPSEN_LOPC);
        self.clr32(SYS_PW_CTRL, APDM_HPDN);
        self.clr32(SYS_PW_CTRL, APFM_SWLPS);
        self.mask32(SPS_DIG_ON_CTRL0, 0x7 << 13, 0x7);
        self.poll("system power ready", SYS_PW_CTRL, 20, |v| v & RDY_SYSPWR != 0)?;
        self.set32(SYS_PW_CTRL, EN_WLON);
        self.set32(SYS_PW_CTRL, APFN_ONMAC);
        self.poll("MAC power on", SYS_PW_CTRL, 20, |v| v & APFN_ONMAC == 0)?;
        for _ in 0..2 {
            self.set8(PLATFORM_ENABLE, PLATFORM_EN);
            self.clr8(PLATFORM_ENABLE, PLATFORM_EN);
        }
        self.set8(PLATFORM_ENABLE, PLATFORM_EN);
        self.clr32(SYS_SDIO_CTRL, PCIE_CALIB_EN_V1);
        self.clr32(0x0080, bit(30));
        self.set32(0x0080, bit(5));
        self.clr32(0x0024, 0x1F);
        self.set32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_PTA_1P3);
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_GND_SHDN_WL, SI_GND_SHDN_WL)?;
        self.set32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_RFC_1P3);
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_SHDN_WL, SI_SHDN_WL)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_OFF_WEI, SI_OFF_WEI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_OFF_EI, SI_OFF_EI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_RFC2RF)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_PON_WEI, SI_PON_WEI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_PON_EI, SI_PON_EI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_SRAM2RFC)?;
        self.xtal_write(XTAL_SI_XTAL_XMD_2, 0x10, SI_LDO_LPS)?;
        self.xtal_write(XTAL_SI_XTAL_XMD_4, 0, SI_LPS_CAP)?;
        self.set32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK);
        self.set32(SYS_ISO_CTRL, ISO_EB2CORE);
        self.clr32(SYS_ISO_CTRL, PWC_EV2EF_B15);
        justdrv::sleep_ms(1);
        self.clr32(SYS_ISO_CTRL, PWC_EV2EF_B14);
        self.clr32(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK);
        self.set32(0x02E4, 0x7 << 16);
        self.set32(DMAC_FUNC_EN, DMAC_ALL | bit(14));
        self.set32(CMAC_FUNC_EN, CMAC_ALL);
        self.mask32(0x02DC, 0xF << 24, 0x1);
        Ok(())
    }

    /// The 8852B power-off sequence (rtw8852b_pwr_off_func), with the
    /// 8852C's differences (rtw8852c_pwr_off_func).
    fn power_off(&self) -> Result<(), Fail> {
        if self.a {
            return self.power_seq(&PWR_OFF_A);
        }
        if !self.c {
            self.r.write16(SPS_ANA_ON_CTRL2, DEFAULT_SPS_ANA);
        }
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_RFC2RF, SI_RFC2RF)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_OFF_EI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_OFF_WEI)?;
        self.xtal_write(XTAL_SI_WL_RFC_S0, 0, SI_RF00)?;
        self.xtal_write(XTAL_SI_WL_RFC_S1, 0, SI_RF00)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, SI_SRAM2RFC, SI_SRAM2RFC)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_PON_EI)?;
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_PON_WEI)?;
        self.set32(SYS_PW_CTRL, EN_WLON);
        self.clr32(WLRF_CTRL, AFC_AFEDIG);
        self.clr8(SYS_FUNC_EN, FEN_BB_GLB_RSTN | FEN_BBRSTB);
        if self.c {
            self.clr32(0x0080, bit(17) | bit(16));
        }
        self.clr32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_RFC_1P3);
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_SHDN_WL)?;
        self.clr32(SYS_ADIE_PAD_PWR_CTRL, SYM_PADPDN_WL_PTA_1P3);
        self.xtal_write(XTAL_SI_ANAPAR_WL, 0, SI_GND_SHDN_WL)?;
        self.set32(SYS_PW_CTRL, APFM_OFFMAC);
        self.poll("MAC power off", SYS_PW_CTRL, 20, |v| v & APFM_OFFMAC == 0)?;
        self.w32(WLLPS_CTRL, SW_LPS_OPTION);
        if self.c {
            self.set32(SYS_PW_CTRL, bit(22));
        }
        self.set32(SYS_SWR_CTRL1, SYM_CTRL_SPS_PWMFREQ);
        self.mask32(SPS_DIG_ON_CTRL0, 0x3 << 17, 0x3);
        self.set32(SYS_PW_CTRL, APFM_SWLPS);
        Ok(())
    }

    fn mac_on(&self) -> bool {
        (self.r32(IC_PWR_STATE) >> 8) & 3 == MAC_ON
    }

    /// `len` bytes of the efuse's physical contents from `start`
    /// (rtw89_dump_physical_efuse_map_ddv).
    fn efuse_physical(&self, cut_a: bool, start: usize, len: usize) -> Result<Vec<u8>, Fail> {
        if self.a {
            // The Wi-Fi bank (rtw89_switch_efuse_bank); no power cut.
            self.mask32(0x0038, 0x3 << 8, 0);
            return self.efuse_read(start, len);
        }
        self.set8(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK as u8);
        self.set16(SYS_ISO_CTRL, PWC_EV2EF_B14 as u16);
        justdrv::sleep_ms(1);
        self.set16(SYS_ISO_CTRL, PWC_EV2EF_B15 as u16);
        self.clr16(SYS_ISO_CTRL, ISO_EB2CORE as u16);
        if cut_a {
            // OTP burst mode (EFUSE_CTRL_1_V1 0x0038, bit 31)... only on cut A.
            self.set32(0x0038, bit(31));
        }
        let res = self.efuse_read(start, len);
        if cut_a {
            self.clr32(0x0038, bit(31));
        }
        self.set16(SYS_ISO_CTRL, ISO_EB2CORE as u16);
        self.clr16(SYS_ISO_CTRL, PWC_EV2EF_B15 as u16);
        justdrv::sleep_ms(1);
        self.clr16(SYS_ISO_CTRL, PWC_EV2EF_B14 as u16);
        self.clr8(PMC_DBG_CTRL2, SYSON_DIS_PMCR_AX_WRMSK as u8);
        res
    }

    fn efuse_read(&self, start: usize, len: usize) -> Result<Vec<u8>, Fail> {
        let mut map = vec![0u8; len];
        for (addr, b) in (start..).zip(map.iter_mut()) {
            self.w32(EFUSE_CTRL, ((addr as u32) << 16) & 0x07FF_0000);
            *b = self.poll("efuse read", EFUSE_CTRL, 1000, |v| v & EF_RDY != 0)? as u8;
        }
        Ok(map)
    }
}

/// The logical efuse map from the physical one (rtw89_dump_logical_efuse_map):
/// blocks of up to four words, each with a two-byte header.
fn efuse_logical(phy: &[u8]) -> Option<Vec<u8>> {
    let mut log = vec![0xFFu8; LOGICAL_EFUSE];
    let end = phy.len() - SEC_CTRL_EFUSE;
    let mut i = SEC_CTRL_EFUSE;
    while i + 1 < end {
        let (h1, h2) = (phy[i], phy[i + 1]);
        if h1 == 0xFF || h2 == 0xFF {
            break;
        }
        let block = ((h2 as usize & 0xF0) >> 4) | ((h1 as usize & 0x0F) << 4);
        let words = h2 & 0x0F;
        i += 2;
        for w in 0..4 {
            if words & (1 << w) != 0 {
                continue;
            }
            let at = (block << 3) + (w << 1);
            if i + 1 > end - 1 || at + 1 >= LOGICAL_EFUSE {
                return None;
            }
            log[at] = phy[i];
            log[at + 1] = phy[i + 1];
            i += 2;
        }
    }
    Some(log)
}

fn mac_text(m: &[u8]) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    for (i, b) in m.iter().enumerate() {
        if i > 0 {
            s.push(':');
        }
        s.push_str(&alloc::format!("{b:02x}"));
    }
    s
}

fn cut_name(cv: u8) -> char {
    (b'A' + cv.min(25)) as char
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.vendor != 0x10EC || !matches!(dev.device, 0xB852 | 0xB85B | 0xC852 | 0x8852 | 0xA85A) {
        return E_NODEV;
    }
    let c = dev.device == 0xC852;
    let a = matches!(dev.device, 0x8852 | 0xA85A);
    justdrv::info!(
        "stage 1: card {:04x}:{:04x}, subsystem {:04x}:{:04x}, revision {:#x}",
        dev.vendor,
        dev.device,
        dev.subsystem_vendor,
        dev.subsystem,
        dev.revision
    );
    // rtw89 uses BAR 2; take the first memory BAR big enough otherwise.
    let bar = [2usize, 0, 1, 3, 4, 5].into_iter().map(|i| (i, dev.resources[i])).find(|(_, r)| r.kind == RES_MEMORY && r.size >= 0x10000);
    let Some((n, bar)) = bar else {
        for (i, r) in dev.resources.iter().enumerate() {
            justdrv::warn!("  BAR {i}: kind {} base {:#x} size {:#x}", r.kind, r.base, r.size);
        }
        justdrv::warn!("stage 1 failed: no memory BAR of at least 64 KiB");
        return E_IO;
    };
    Pci(dev.id).enable(false, true, true);
    // The window reaches the MAC (0-0xFFFF), the baseband and radio
    // (0x10000-0x1FFFF) and the indirect table access at 0x40000.
    let map = (bar.size as usize).min(0x80000);
    let Some(r) = Mmio::map(bar.base, map) else { return E_NOMEM };
    let cfg1 = r.read32(SYS_CFG1);
    let chip = Chip { r, c, a, cv: ((cfg1 >> 12) & 0xF) as u8 };
    justdrv::info!("stage 1: BAR {n} at {:#x} ({} KiB), SYS_CFG1 {:#010x}", bar.base, bar.size >> 10, cfg1);
    if cfg1 == u32::MAX {
        justdrv::warn!("stage 1 failed: the card does not answer (registers read all ones)");
        return E_IO;
    }

    // 2. The cut.
    let cv = chip.cv;
    if a {
        justdrv::info!("stage 2: RTL8852AE, chip cut {} (cv {cv})", cut_name(cv));
    } else {
        match chip.xtal_read(XTAL_SI_CV) {
        Ok(a) => justdrv::info!("stage 2: chip cut {} (cv {cv}), analog cut {}", cut_name(cv), a & 0xF),
            Err(Fail(w, v)) => justdrv::warn!("stage 2: chip cut {} (cv {cv}); {w} timed out ({v:#010x})", cut_name(cv)),
        }
    }

    // 3. Power.
    let state = chip.r32(IC_PWR_STATE);
    if chip.mac_on() {
        justdrv::info!("stage 3: the MAC was left on (IC_PWR_STATE {state:#010x}): off first");
        if let Err(Fail(w, v)) = chip.power_off() {
            justdrv::warn!("stage 3: power off: {w} timed out ({v:#010x})");
        }
    }
    if let Err(Fail(w, v)) = chip.power_on(None) {
        justdrv::warn!("stage 3 failed: power on: {w} timed out (register {v:#010x})");
        return E_IO;
    }
    justdrv::info!("stage 3: powered on (SYS_PW_CTRL {:#010x}, IC_PWR_STATE {:#010x})", chip.r32(SYS_PW_CTRL), chip.r32(IC_PWR_STATE));

    // 4. The efuse.
    let autoload = chip.r.read16(SYS_WL_EFUSE_CTRL) & AUTOLOAD_SUS != 0;
    let mut trim = None;
    let mut mac_addr = [0u8; 6];
    match chip.efuse_physical(cv == 0 && !a, 0, PHYSICAL_EFUSE) {
        Err(Fail(w, v)) => justdrv::warn!("stage 4: {w} timed out ({v:#010x})"),
        Ok(phy) => match efuse_logical(&phy) {
            None => justdrv::warn!("stage 4: the efuse map does not decode (first bytes {:02x?})", &phy[..16]),
            Some(log) => {
                let mac = &log[EFUSE_PCIE_MAC..EFUSE_PCIE_MAC + 6];
                let cc = &log[EFUSE_COUNTRY..EFUSE_COUNTRY + 2];
                // The 8852C's calibration area is at 0x590 (0x60 bytes) and
                // has no power-calibration mark.
                let (cap_at, cap_len) = if c { (0x590, 0x60) } else { (PHYCAP_ADDR, PHYCAP_SIZE) };
                let power_k = match chip.efuse_physical(cv == 0 && !a, cap_at, cap_len) {
                    Ok(cap) => !c && !a && cap[PWR_K_CHK_OFFSET - PHYCAP_ADDR] == PWR_K_CHK_VALUE,
                    Err(Fail(w, v)) => {
                        justdrv::warn!("stage 4: calibration area: {w} timed out ({v:#010x})");
                        false
                    }
                };
                justdrv::info!(
                    "stage 4: efuse {}, MAC {}, RFE type {}, country {}{}, power calibration {}",
                    if autoload { "autoloaded" } else { "not autoloaded" },
                    mac_text(mac),
                    log[EFUSE_RFE_TYPE],
                    if cc[0].is_ascii_alphabetic() { cc[0] as char } else { '?' },
                    if cc[1].is_ascii_alphabetic() { cc[1] as char } else { '?' },
                    if power_k { "done" } else { "not done" },
                );
                trim = Some(Trim { rfe: log[EFUSE_RFE_TYPE], power_k, cut_b: cv == 1 });
                mac_addr.copy_from_slice(mac);
            }
        },
    }

    // 5. The firmware.
    // The 8852A's rtw89 entry does not try the "CE" image.
    let img = match fw::select_kind(chip.firmware(), cv, !a).and_then(|(e, data)| Ok((e, fw::parse(data)?))) {
        Err(e) => {
            justdrv::warn!("stage 5 failed: firmware: {e}");
            stop(&chip, None);
            return E_IO;
        }
        Ok((e, img)) => {
            let v = img.version;
            let (y, mo, d, ..) = img.built;
            justdrv::info!(
                "stage 5: firmware {}.{}.{}.{} for cut {} ({y}-{mo:02}-{d:02}), {} sections, {} elements",
                v[0],
                v[1],
                v[2],
                v[3],
                cut_name(e.cv),
                img.sections.len(),
                fw::elements(chip.firmware()).len()
            );
            img
        }
    };

    // 6. Power again, with the efuse's values (rtw89_mac_pwr_on after
    // the efuse is read), then the host DMA (rtw89_mac_partial_init).
    if let Err(Fail(w, v)) = chip.power_off() {
        justdrv::warn!("stage 6: power off: {w} timed out ({v:#010x})");
    }
    if let Err(Fail(w, v)) = chip.power_on(trim.as_ref()) {
        justdrv::warn!("stage 6 failed: power on: {w} timed out (register {v:#010x})");
        stop(&chip, None);
        return E_IO;
    }
    chip.hci_dma_on();
    justdrv::info!(
        "stage 6: powered on with the efuse trims (SYS_PW_CTRL {:#010x}, IC_PWR_STATE {:#010x}), host DMA on",
        chip.r32(SYS_PW_CTRL),
        chip.r32(IC_PWR_STATE)
    );

    // 7. The DMAC for the download.
    if let Err(Fail(w, v)) = chip.dmac_pre_init() {
        justdrv::warn!("stage 7 failed: DMAC set-up: {w} (register {v:#010x})");
        stop(&chip, None);
        return E_IO;
    }
    justdrv::info!(
        "stage 7: DLE and HFC in download mode (WDE {:#010x}, PLE {:#010x})",
        chip.r32(fwdl::WDE_INI_STATUS),
        chip.r32(fwdl::PLE_INI_STATUS)
    );

    // 8. The rings, and the PCIe set-up before the download.
    let Some(mut rings) = pci::Rings::new(c, a) else {
        justdrv::warn!("stage 8 failed: no memory for the DMA rings");
        stop(&chip, None);
        return E_NOMEM;
    };
    if let Err(Fail(w, v)) = chip.pci_pre_init(&Pci(dev.id), &mut rings) {
        justdrv::warn!("stage 8 failed: PCIe set-up: {w} (register {v:#010x})");
        stop(&chip, Some(&rings));
        return E_IO;
    }
    justdrv::info!("stage 8: DMA rings given to the card, command channel (CH12) open");

    // 9-12. The download, five tries (rtw89_fw_download).
    let mut done = None;
    for attempt in 1..=5 {
        match fwdl::download(&chip, &mut rings, &img) {
            Ok(sent) => {
                done = Some(sent);
                break;
            }
            Err((stage, Fail(w, v))) => {
                let s = chip.fw_status();
                justdrv::warn!(
                    "stage {stage} failed (try {attempt} of 5): {w} (register {v:#010x}); download status {s}: {}",
                    fwdl::status_name(s)
                );
                chip.fw_fail_dump();
            }
        }
    }
    let Some((packets, bytes)) = done else {
        justdrv::warn!("stage 12 not reached: the firmware download failed five times");
        stop(&chip, Some(&rings));
        return E_IO;
    };
    justdrv::info!("stage 12: firmware running (download status {}, {packets} packets, {bytes} bytes)", chip.fw_status());

    let rfe = trim.as_ref().map_or(1, |t| t.rfe);
    let r = radio::Radio {
        chip,
        state: justdrv::Mutex::new(radio::State {
            rings,
            seq: fw::desc::H2cSeq::default(),
            rssi: -100,
            rx_frames: 0,
            rx_c2h: 0,
            tx_frames: 0,
            tx_failed: 0,
        }),
        wake: justdrv::Event::new(),
        mac: mac_addr,
        radio: AtomicU32::new(u32::MAX),
        channel: AtomicU8::new(0),
    };
    let fail = |r: &radio::Radio| {
        let st = r.state.lock();
        stop(&r.chip, Some(&st.rings));
        E_IO
    };

    // 13. The MAC.
    match r.chip.mac_init() {
        Err(Fail(w, v)) => {
            justdrv::warn!("stage 13 failed: MAC set-up: {w} (register {v:#010x})");
            return fail(&r);
        }
        Ok((ach0, pub1)) => {
            justdrv::info!("stage 13: MAC on (DMAC, CMAC, SCC buffers, flow control: ACH0 pages {ach0:#010x}, public {pub1:#010x})")
        }
    }

    // 14. The baseband and radio tables.
    let tables = if a { phytbl_a() } else { phy::file_tables(r.chip.firmware()) };
    match phy::init(&r.chip, &tables, rfe, cv) {
        Err(e) => {
            justdrv::warn!("stage 14 failed: PHY tables (RFE {rfe}, cut {}): {e}", cut_name(cv));
            return fail(&r);
        }
        Ok(p) => {
            let mut st = r.state.lock();
            let mut sent = 0;
            for (path, regs) in p.rf_h2c.iter().enumerate() {
                for c in fw::h2c::rf_reg_pages(path as u32, regs) {
                    sent += st.h2c(&r.chip, &c) as usize;
                }
            }
            justdrv::info!(
                "stage 14: tables for RFE {rfe} cut {}: BB {} writes, RF A {} / B {} ({} SWSI timeouts), NCTL {}, {sent} RF pages to the firmware; gain table, calibrations and TX power skipped",
                cut_name(cv),
                p.bb,
                p.rf[0],
                p.rf[1],
                p.rf_stuck,
                p.nctl
            );
            justdrv::info!(
                "stage 14: RF 0x00 path A {:#07x}, path B {:#07x}",
                r.chip.rf_r(0, 0, phy::RFREG_MASK),
                r.chip.rf_r(1, 0, phy::RFREG_MASK)
            );
        }
    }

    // 15. The station's port, MAC id tables and firmware role; the
    // firmware's acknowledgements prove the H2C and C2H paths.
    r.chip.port0(false);
    if map >= 0x40020 {
        r.chip.tbl_init(radio::MAC_ID as u32);
    } else {
        justdrv::warn!("stage 15: BAR of {} KiB too small for the indirect tables, MAC id tables left", bar.size >> 10);
    }
    let sent = {
        let mut st = r.state.lock();
        let cmds = [
            fw::h2c::role_maintain(radio::MAC_ID, radio::PORT),
            fw::h2c::join_info(radio::MAC_ID, radio::PORT, false),
            fw::h2c::addr_cam(&mac_addr, &[0; 6], false, radio::MAC_ID, radio::PORT),
            fw::h2c::default_cmac_tbl(radio::MAC_ID),
        ];
        let n = cmds.iter().filter(|c| st.h2c(&r.chip, c)).count();
        let flushed = st.rings.h2c_flush(&r.chip, 200);
        (n, flushed)
    };
    let start = justdrv::time_ms();
    while justdrv::time_ms() - start < 300 {
        r.service();
        justdrv::sleep_ms(5);
    }
    let c2h = r.state.lock().rx_c2h;
    if c2h == 0 {
        justdrv::warn!(
            "stage 15: {} of 4 commands sent (taken: {}), but no C2H came back in 300 ms: receive path or firmware silent",
            sent.0,
            sent.1
        );
    } else {
        justdrv::info!("stage 15: station role created, {} of 4 commands sent, {c2h} C2H messages back", sent.0);
    }

    // 16. A channel.
    let (rf18, locked) = r.chip.set_channel(1);
    r.channel.store(1, Ordering::Relaxed);
    justdrv::info!("stage 16: tuned to channel 1 (RF 0x18 {rf18:#07x}, synthesizer {})", if locked { "locked" } else { "NOT locked" });

    // 17. Listening: every frame to the host, a short count on 1/6/11.
    r.chip.rx_promisc();
    let mut heard = [0u32; 3];
    for (i, ch) in [1u8, 6, 11].into_iter().enumerate() {
        r.tune(ch);
        let before = r.state.lock().rx_frames;
        let start = justdrv::time_ms();
        while justdrv::time_ms() - start < 200 {
            r.service();
            justdrv::sleep_ms(5);
        }
        heard[i] = r.state.lock().rx_frames - before;
    }
    let rssi = r.state.lock().rssi;
    if heard.iter().sum::<u32>() == 0 {
        justdrv::warn!("stage 17: no frame heard in 600 ms on channels 1, 6 and 11 (RX filter open): going on anyway");
    } else {
        justdrv::info!(
            "stage 17: heard {} frames on channel 1, {} on 6, {} on 11 in 200 ms each, last signal {rssi} dBm",
            heard[0],
            heard[1],
            heard[2]
        );
    }

    // 18-20. The worker, transmit, the radio for the kernel.
    let n = radio::start(dev, r);
    if n < 0 {
        return n;
    }
    justdrv::OK
}

/// The 8852A's tables, from the embedded blob.
fn phytbl_a() -> Vec<(u32, fw::phytbl::Table)> {
    fw::phytbl::blob_tables(TABLES_A)
}

/// Puts the card back to sleep: once the rings were given, the CPU and
/// the DMA stopped; the scoreboard told, the power off.
fn stop(chip: &Chip, rings: Option<&pci::Rings>) {
    if rings.is_some() {
        chip.disable_cpu();
        chip.ctrl_dma_all(false);
    }
    chip.notify_power_off();
    if let Err(Fail(w, v)) = chip.power_off() {
        justdrv::warn!("power off: {w} timed out ({v:#010x})");
    }
}
