//! Atheros AR813x/AR815x ("L1C" to "L2CB") and AR816x/AR817x, also sold as
//! Killer E2200, E2400 and E2500.
//!
//! Written from OpenBSD's and FreeBSD's alc(4), by Pyun YongHyeon. One
//! transmit ring, one ring of receive buffers and one of receive results.
//! The block where the chip can write its transmit position in memory is
//! left off: it is known not to work, the register is read instead.

#![no_std]
#![no_main]

mod regs;

use core::sync::atomic::{fence, AtomicBool, Ordering};
use justdrv::{DeviceInfo, Dma, Mutex, Pci, Regs, Status, E_BUSY, E_NODEV, E_NOMEM, E_TIMEOUT, OK};
use justnic::mii::{self, Mdio};
use justnic::{Buffers, Chip, Link};
use regs::*;

justdrv::driver! {
    name: "alc",
    version: "1.0.0",
    probe: probe,
}

const L2C: u16 = 0x1062;
const L1C: u16 = 0x1063;
const L1D: u16 = 0x1073;
const L1D_1: u16 = 0x1083;
const L2C_1: u16 = 0x2060;
const L2C_2: u16 = 0x2062;
const AR8162: u16 = 0x1090;
const AR8161: u16 = 0x1091;
const AR8172: u16 = 0x10A0;
const AR8171: u16 = 0x10A1;
const E2200: u16 = 0xE091;
const E2400: u16 = 0xE0A1;
const E2500: u16 = 0xE0B1;

/// Entries of each ring. The three rings share a buffer.
const COUNT: usize = 256;
const TX_RING: usize = 0;
const RX_RING: usize = 0x1000;
const RESULTS: usize = 0x2000;
const RINGS: usize = 0x3000;

const INTRS: u32 = INTR_DMA_RD_TO_RST
    | INTR_DMA_WR_TO_RST
    | INTR_TXQ_TO_RST
    | INTR_RX_PKT
    | INTR_TX_PKT
    | INTR_RX_FIFO_OFLOW
    | INTR_RD_UNDERRUN
    | INTR_TX_FIFO_UNDERRUN;

struct Alc {
    regs: Regs,
    pci: Pci,
    /// PCI Express capability in configuration space, 0 for none.
    pcie: u16,
    product: u16,
    revision: u8,
    /// AR816x, AR817x and Killer: other registers here and there.
    new: bool,
    gigabit: bool,
    ring: Dma,
    rx: Buffers,
    tx: Buffers,
    /// Whether a link is up: it slows the PHY's bus clock.
    linked: AtomicBool,
    aspm: Mutex<Aspm>,
}

/// PCI Express power states the firmware enabled (AR813x, AR815x).
#[derive(Clone, Copy, Default)]
struct Aspm {
    l0s: bool,
    l1: bool,
}

#[derive(Default)]
struct Rings {
    tx_prod: usize,
    tx_cons: usize,
    /// Next result to look at.
    results: usize,
    /// The receive buffer index last given to the chip.
    rx_prod: usize,
}

fn delay_us(us: u32) {
    for _ in 0..us {
        justdrv::port::io_wait();
    }
}

impl Alc {
    fn rd(&self, reg: u32) -> u32 {
        self.regs.read32(reg as u16)
    }

    fn wr(&self, reg: u32, v: u32) {
        self.regs.write32(reg as u16, v);
    }

    /// Clears `clear`, then sets `set`.
    fn change(&self, reg: u32, clear: u32, set: u32) {
        self.wr(reg, self.rd(reg) & !clear | set);
    }

    /// Waits for the bits of `mask` to clear.
    fn until_clear(&self, reg: u32, mask: u32, ms: u64) -> bool {
        justdrv::wait_until(ms, || self.rd(reg) & mask == 0)
    }

    /// AR816x: 0 and 1 are revision A, 2 B, 3 C.
    fn step(&self) -> u8 {
        self.revision >> 3
    }

    fn odd_a(&self) -> bool {
        self.step() <= 1 && self.revision & 1 != 0
    }

    /// The AR8151 and AR8152.
    fn aps(&self) -> bool {
        matches!(self.product, L1D | L1D_1 | L2C_1 | L2C_2)
    }

    /// The first AR8161 and Killer E2x00 need care with the link.
    fn link_workaround(&self) -> bool {
        matches!(self.product, AR8161 | E2200 | E2400 | E2500) && self.step() == 0
    }

    // ---- PHY ----

    fn mdio(&self, op: u32) -> u16 {
        let clock = if self.new && self.linked.load(Ordering::Relaxed) { MDIO_CLK_25_128 } else { MDIO_CLK_25_4 };
        self.wr(MDIO, MDIO_OP_EXECUTE | MDIO_SUP_PREAMBLE | clock | op);
        let busy = if self.new { MDIO_OP_BUSY } else { MDIO_OP_BUSY | MDIO_OP_EXECUTE };
        delay_us(5);
        if !self.until_clear(MDIO, busy, 20) {
            justdrv::warn!("alc: the PHY does not answer");
            return 0;
        }
        ((self.rd(MDIO) & MDIO_DATA_MASK) >> MDIO_DATA_SHIFT) as u16
    }

    /// The PHY's debug registers, behind two of the standard ones.
    fn dbg_read(&self, reg: u32) -> u32 {
        self.write(MII_DBG_ADDR as u8, reg as u16);
        self.read(MII_DBG_DATA as u8) as u32
    }

    fn dbg_write(&self, reg: u32, v: u32) {
        self.write(MII_DBG_ADDR as u8, reg as u16);
        self.write(MII_DBG_DATA as u8, v as u16);
    }

    /// The extended registers of the AR816x.
    fn ext_read(&self, dev: u32, reg: u32) -> u32 {
        self.wr(EXT_MDIO, dev << EXT_MDIO_DEVADDR_SHIFT | reg);
        self.mdio(MDIO_OP_READ | MDIO_MODE_EXT) as u32
    }

    fn ext_write(&self, dev: u32, reg: u32, v: u32) {
        self.wr(EXT_MDIO, dev << EXT_MDIO_DEVADDR_SHIFT | reg);
        self.mdio(MDIO_OP_WRITE | MDIO_MODE_EXT | v << MDIO_DATA_SHIFT);
    }

    fn phy_reset(&self) {
        if self.new {
            self.phy_reset_816x();
        } else {
            self.phy_reset_813x();
        }
    }

    /// The values come from the vendor, by way of alc(4).
    fn phy_reset_813x(&self) {
        let cfg = |v: u32| {
            self.regs.write16(GPHY_CFG as u16, v as u16);
            self.regs.read16(GPHY_CFG as u16);
            justdrv::sleep_ms(10);
        };
        cfg(GPHY_CFG_SEL_ANA_RESET);
        cfg(GPHY_CFG_EXT_RESET | GPHY_CFG_SEL_ANA_RESET);

        if self.product == L2C_1 {
            self.dbg_write(0x0A, self.dbg_read(0x0A) & 0xDFFF);
        }
        if self.aps() {
            self.dbg_write(0x3B, self.dbg_read(0x3B) & 0xFFF7);
            justdrv::sleep_ms(20);
        }
        match self.product {
            L1D => self.dbg_write(0x29, 0x929D),
            L1C | L2C | L1D_1 | L2C_2 => self.dbg_write(0x29, 0xB6DD),
            _ => {}
        }
        self.dbg_write(MII_ANA_CFG18, ANA_LOOP_SEL_10BT | ANA_EN_MASK_TB | ANA_EN_10BT_IDLE | 1 << ANA_INTERVAL_SEL_TIMER_SHIFT);
        self.dbg_write(
            MII_ANA_CFG5,
            2 << ANA_SERDES_CDR_BW_SHIFT | ANA_SERDES_EN_DEEM | ANA_SERDES_SEL_HSP | ANA_SERDES_EN_PLL | ANA_SERDES_EN_LCKDT,
        );
        self.dbg_write(
            MII_ANA_CFG54,
            44 << ANA_LONG_CABLE_TH_100_SHIFT | 33 << ANA_SHORT_CABLE_TH_100_SHIFT | ANA_BP_BAD_LINK_ACCUM | ANA_BP_SMALL_BW,
        );
        self.dbg_write(
            MII_ANA_CFG4,
            11 << ANA_IECHO_ADJ_3_SHIFT | 11 << ANA_IECHO_ADJ_2_SHIFT | 8 << ANA_IECHO_ADJ_1_SHIFT | 8 << ANA_IECHO_ADJ_0_SHIFT,
        );
        self.dbg_write(
            MII_ANA_CFG0,
            7 << ANA_MANUL_SWICH_ON_SHIFT & ANA_MANUL_SWICH_ON_MASK
                | ANA_RESTART_CAL
                | ANA_MAN_ENABLE
                | ANA_SEL_HSP
                | ANA_EN_HB
                | ANA_OEN_125M,
        );
        justdrv::sleep_ms(1);
        // No hibernation.
        self.dbg_write(0x29, self.dbg_read(0x29) & !0x8000);
        self.dbg_write(0x0B, self.dbg_read(0x0B) & !0x8000);
    }

    fn phy_reset_816x(&self) {
        // Out of reset, and never hibernating.
        let v = self.rd(GPHY_CFG)
            & !(GPHY_CFG_EXT_RESET
                | GPHY_CFG_LED_MODE
                | GPHY_CFG_GATE_25M_ENB
                | GPHY_CFG_PHY_IDDQ
                | GPHY_CFG_PHY_PLL_ON
                | GPHY_CFG_PWDOWN_HW
                | GPHY_CFG_100AB_ENB
                | GPHY_CFG_HIB_PULSE
                | GPHY_CFG_HIB_EN)
            | GPHY_CFG_SEL_ANA_RESET;
        self.wr(GPHY_CFG, v);
        delay_us(10);
        self.wr(GPHY_CFG, v | GPHY_CFG_EXT_RESET);
        justdrv::sleep_ms(1);
        self.dbg_write(MII_DBG_LEGCYPS, DBG_LEGCYPS_DEFAULT & !DBG_LEGCYPS_ENB);
        self.dbg_write(MII_DBG_HIBNEG, DBG_HIBNEG_DEFAULT & !(DBG_HIBNEG_PSHIB_EN | DBG_HIBNEG_HIB_PULSE));
        self.dbg_write(MII_DBG_GREENCFG, DBG_GREENCFG_DEFAULT);
        // No Energy Efficient Ethernet.
        self.change(LPI_CTL, LPI_CTL_ENB, 0);
        self.ext_write(MII_EXT_ANEG, MII_EXT_ANEG_LOCAL_EEEADV, 0);
        self.dbg_write(MII_DBG_TST10BTCFG, DBG_TST10BTCFG_DEFAULT);
        self.dbg_write(MII_DBG_SRDSYSMOD, DBG_SRDSYSMOD_DEFAULT);
        self.dbg_write(MII_DBG_TST100BTCFG, DBG_TST100BTCFG_DEFAULT);
        self.dbg_write(MII_DBG_ANACTL, DBG_ANACTL_DEFAULT);
        self.dbg_write(MII_DBG_GREENCFG2, self.dbg_read(MII_DBG_GREENCFG2) & !DBG_GREENCFG2_GATE_DFSE_EN);
        // Cables of 120 m.
        self.ext_write(MII_EXT_ANEG, MII_EXT_ANEG_NLP78, ANEG_NLP78_120M_DEFAULT);
        self.ext_write(MII_EXT_ANEG, MII_EXT_ANEG_S3DIG10, ANEG_S3DIG10_DEFAULT);
        if self.link_workaround() {
            // No half amplitude, green mode or half bias.
            self.ext_write(MII_EXT_PCS, MII_EXT_CLDCTL3, self.ext_read(MII_EXT_PCS, MII_EXT_CLDCTL3) | EXT_CLDCTL3_BP_CABLE1TH_DET_GT);
            self.dbg_write(MII_DBG_GREENCFG2, self.dbg_read(MII_DBG_GREENCFG2) | DBG_GREENCFG2_BP_GREEN);
            self.ext_write(MII_EXT_PCS, MII_EXT_CLDCTL5, self.ext_read(MII_EXT_PCS, MII_EXT_CLDCTL5) | EXT_CLDCTL5_BP_VD_HLFBIAS);
        }
    }

    /// AR816x up to revision B: the PHY's thresholds follow the cable's
    /// length. (alc(4) skips the AR816x here and runs this on the AR813x,
    /// which has no extended registers; Linux's alx, from the vendor, does
    /// as below.)
    fn dsp_fixup(&self, mbps: Option<u16>) {
        if !self.new || self.step() >= 3 {
            return;
        }
        let far = |on: bool| {
            let v = self.ext_read(MII_EXT_ANEG, MII_EXT_ANEG_AFE);
            self.ext_write(MII_EXT_ANEG, MII_EXT_ANEG_AFE, if on { v | ANEG_AFEE_10BT_100M_TH } else { v & !ANEG_AFEE_10BT_100M_TH });
        };
        let step_b = self.step() == 2;
        let noise = |th: u32| {
            let v = self.dbg_read(MII_DBG_MSE20DB) & !DBG_MSE20DB_TH_MASK;
            self.dbg_write(MII_DBG_MSE20DB, v | th << DBG_MSE20DB_TH_SHIFT);
        };
        let Some(mbps) = mbps else {
            far(false);
            if step_b {
                self.dbg_write(MII_DBG_MSE16DB, DBG_MSE16DB_DOWN);
                noise(DBG_MSE20DB_TH_DEFAULT);
            }
            return;
        };
        let len = self.ext_read(MII_EXT_PCS, MII_EXT_CLDCTL6) >> EXT_CLDCTL6_CAB_LEN_SHIFT & EXT_CLDCTL6_CAB_LEN_MASK;
        let gain = (self.dbg_read(MII_DBG_AGC) & DBG_AGC_2_VGA_MASK) >> DBG_AGC_2_VGA_SHIFT;
        let long = match mbps {
            1000 => len > EXT_CLDCTL6_CAB_LEN_SHORT1G && gain > DBG_AGC_LONG1G_LIMT,
            100 => len > EXT_CLDCTL6_CAB_LEN_SHORT100M && gain > DBG_AGC_LONG100M_LIMT,
            _ => false,
        };
        self.dbg_write(MII_DBG_AZ_ANADECT, if long { DBG_AZ_ANADECT_LONG } else { DBG_AZ_ANADECT_DEFAULT });
        far(long);
        if step_b {
            match mbps {
                1000 => noise(DBG_MSE20DB_TH_HI),
                100 => self.dbg_write(MII_DBG_MSE16DB, DBG_MSE16DB_UP),
                _ => {}
            }
        }
    }

    // ---- PCI Express ----

    fn init_pcie(&self) {
        self.change(PEX_UNC_ERR_SEV, PEX_UNC_ERR_SEV_DLP | PEX_UNC_ERR_SEV_FCP, 0);
        if self.new {
            self.change(PDLL_TRNS1, PDLL_TRNS1_D3PLLOFF_ENB, 0);
            if self.odd_a() {
                self.change(MASTER_CFG, 0, MASTER_WAKEN_25M | MASTER_CLK_SEL_DIS);
            } else {
                self.change(MASTER_CFG, MASTER_CLK_SEL_DIS, MASTER_WAKEN_25M);
            }
            // The message interrupt's own delay, in steps of 2 us.
            let message = |cap: u8, enable: u16| self.pci.find_capability(cap, 0).is_some_and(|c| self.pci.read16(c + 2) & enable != 0);
            let on = message(0x05, 1) || message(0x11, 0x8000);
            self.wr(MSI_RETRANS_TIMER, if on { IM_RX_TIMER_DEFAULT / 2 | MSI_RETRANS_MASK_SEL_LINE } else { 0 });
            return;
        }
        self.change(LTSSM_ID_CFG, LTSSM_ID_WRO_ENB, 0);
        self.change(PCIE_PHYMISC, 0, PCIE_PHYMISC_FORCE_RCV_DET);
        if self.product == L2C_1 && self.revision == 0xC0 {
            self.change(
                PCIE_PHYMISC2,
                PCIE_PHYMISC2_SERDES_CDR_MASK | PCIE_PHYMISC2_SERDES_TH_MASK,
                3 << PCIE_PHYMISC2_SERDES_CDR_SHIFT | 3 << PCIE_PHYMISC2_SERDES_TH_SHIFT,
            );
        }
        if self.pcie != 0 && self.pci.read32(self.pcie + 0x0C) & 0xC00 != 0 {
            let control = self.pci.read16(self.pcie + 0x10);
            *self.aspm.lock() = Aspm { l0s: control & 1 != 0, l1: control & 2 != 0 };
            self.change(
                PM_CFG,
                PM_CFG_L1_ENTRY_TIMER_MASK
                    | PM_CFG_CLK_SWH_L1
                    | PM_CFG_ASPM_L0S_ENB
                    | PM_CFG_ASPM_L1_ENB
                    | PM_CFG_MAC_ASPM_CHK
                    | PM_CFG_SERDES_PD_EX_L1,
                PM_CFG_SERDES_BUDS_RX_L1_ENB | PM_CFG_SERDES_PLL_L1_ENB | PM_CFG_SERDES_L1_ENB,
            );
        }
    }

    /// When the PCI Express link may sleep, with and without a cable.
    fn power(&self, link: Option<Link>) {
        if self.new {
            self.power_816x(link.is_some());
        } else {
            self.power_813x(link);
        }
    }

    fn power_816x(&self, up: bool) {
        let mut v = self.rd(PM_CFG);
        v &= !(PM_CFG_L1_ENTRY_TIMER_816X_MASK
            | PM_CFG_PM_REQ_TIMER_MASK
            | PM_CFG_LCKDET_TIMER_MASK
            | PM_CFG_RX_L1_AFTER_L0S
            | PM_CFG_TX_L1_AFTER_L0S
            | PM_CFG_ASPM_L1_ENB
            | PM_CFG_ASPM_L0S_ENB
            | PM_CFG_SERDES_L1_ENB
            | PM_CFG_SERDES_PLL_L1_ENB
            | PM_CFG_SERDES_BUDS_RX_L1_ENB
            | PM_CFG_SA_DLY_ENB
            | PM_CFG_MAC_ASPM_CHK
            | PM_CFG_HOTRST);
        v |= PM_CFG_L1_ENTRY_TIMER_816X_DEFAULT << PM_CFG_L1_ENTRY_TIMER_SHIFT
            | PM_CFG_PM_REQ_TIMER_816X_DEFAULT << PM_CFG_PM_REQ_TIMER_SHIFT
            | PM_CFG_LCKDET_TIMER_DEFAULT << PM_CFG_LCKDET_TIMER_SHIFT
            | PM_CFG_SERDES_PD_EX_L1
            | PM_CFG_CLK_SWH_L1
            | PM_CFG_PCIE_RECV
            | PM_CFG_ASPM_L1_ENB
            | PM_CFG_MAC_ASPM_CHK;
        if self.odd_a() {
            v |= PM_CFG_SERDES_L1_ENB | PM_CFG_SERDES_PLL_L1_ENB;
        }
        if up {
            v |= PM_CFG_ASPM_L0S_ENB;
        }
        self.wr(PM_CFG, v);
    }

    fn power_813x(&self, link: Option<Link>) {
        let aspm = *self.aspm.lock();
        let mut v = self.rd(PM_CFG);
        v &= !(PM_CFG_SERDES_PD_EX_L1
            | PM_CFG_L1_ENTRY_TIMER_MASK
            | PM_CFG_LCKDET_TIMER_MASK
            | PM_CFG_ASPM_L1_ENB
            | PM_CFG_ASPM_L0S_ENB);
        v |= PM_CFG_MAC_ASPM_CHK | PM_CFG_LCKDET_TIMER_DEFAULT << PM_CFG_LCKDET_TIMER_SHIFT;
        if self.aps() {
            if self.pcie != 0 {
                // Extended synchronisation off, except on the first AR8152.
                let at = self.pcie + 0x10;
                let on = if self.product == L2C_1 && self.revision == 0xC0 { 0x80 } else { 0 };
                self.regs.write16(at, self.regs.read16(at) & !0x80 | on);
            }
            v &= !(PM_CFG_EN_BUFS_RX_L0S | PM_CFG_SA_DLY_ENB | PM_CFG_HOTRST | PM_CFG_PM_REQ_TIMER_MASK);
            v |= PM_CFG_L1_ENTRY_TIMER_DEFAULT << PM_CFG_L1_ENTRY_TIMER_SHIFT
                | PM_CFG_PM_REQ_TIMER_DEFAULT << PM_CFG_PM_REQ_TIMER_SHIFT
                | PM_CFG_SERDES_PD_EX_L1
                | PM_CFG_PCIE_RECV;
        }
        let serdes = PM_CFG_SERDES_L1_ENB | PM_CFG_SERDES_PLL_L1_ENB | PM_CFG_SERDES_BUDS_RX_L1_ENB;
        match link {
            Some(l) if self.aps() => {
                if aspm.l0s && self.product != L2C_1 {
                    v |= PM_CFG_ASPM_L0S_ENB;
                }
                if aspm.l1 {
                    v |= PM_CFG_ASPM_L1_ENB;
                }
                v = v & !serdes | PM_CFG_CLK_SWH_L1;
                if l.mbps >= 100 {
                    let entry = match self.product {
                        L2C_1 => 7,
                        L1D_1 | L2C_2 => 4,
                        _ => 15,
                    };
                    v = v & !PM_CFG_L1_ENTRY_TIMER_MASK | entry << PM_CFG_L1_ENTRY_TIMER_SHIFT;
                }
            }
            // The first chips stay awake with a cable.
            Some(_) => v = v & !PM_CFG_CLK_SWH_L1 | serdes,
            None => {
                v = v & !serdes | PM_CFG_CLK_SWH_L1;
                if aspm.l1 {
                    v |= PM_CFG_ASPM_L1_ENB;
                }
            }
        }
        self.wr(PM_CFG, v);
    }

    // ---- MAC ----

    fn reset(&self) -> bool {
        let mut slept = 0;
        if self.new {
            // The chip clears this when the reset is over.
            self.wr(MBOX_RD0_PROD_IDX, 1);
            if self.odd_a() {
                slept = self.rd(PM_CFG);
                self.wr(PM_CFG, slept & !(PM_CFG_ASPM_L0S_ENB | PM_CFG_ASPM_L1_ENB));
            }
        }
        self.change(MASTER_CFG, 0, MASTER_OOB_DIS_OFF | MASTER_RESET);
        let mut ok = !self.new || self.until_clear(MBOX_RD0_PROD_IDX, u32::MAX, 20);
        ok &= self.until_clear(MASTER_CFG, MASTER_RESET, 20);
        ok &= self.until_clear(IDLE_STATUS, IDLE_STATUS_RXMAC | IDLE_STATUS_TXMAC | IDLE_STATUS_RXQ | IDLE_STATUS_TXQ, 20);
        if self.new {
            if self.odd_a() {
                self.change(MASTER_CFG, 0, MASTER_CLK_SEL_DIS);
                self.wr(PM_CFG, slept);
            }
            self.oscillator_reset();
        }
        if self.new || matches!(self.product, L2C_1 | L2C_2) {
            self.change(SERDES_LOCK, 0, SERDES_MAC_CLK_SLOWDOWN | SERDES_PHY_CLK_SLOWDOWN);
        }
        ok
    }

    fn oscillator_reset(&self) {
        let isolate = if self.step() <= 1 { MISC_ISO_ENB } else { 0 };
        self.change(MISC3, MISC3_25M_BY_SW, MISC3_25M_NOTO_INTNL);
        if self.step() >= 2 {
            // The reset may lose the over-current protection's default.
            self.change(MISC, MISC_PSW_OCP_MASK | MISC_INTNLOSC_OPEN, MISC_PSW_OCP_DEFAULT << MISC_PSW_OCP_SHIFT);
            self.change(MISC, 0, MISC_INTNLOSC_OPEN);
            self.change(MISC2, MISC2_CALB_START, 0);
            self.change(MISC2, 0, MISC2_CALB_START);
        } else {
            self.change(MISC, isolate, MISC_INTNLOSC_OPEN);
        }
        delay_us(20);
        self.change(MISC, MISC_INTNLOSC_OPEN | isolate, 0);
        delay_us(20);
    }

    fn stop_mac(&self) {
        self.change(RXQ_CFG, if self.new { RXQ_CFG_QUEUE0_ENB } else { RXQ_CFG_ENB }, 0);
        self.change(TXQ_CFG, TXQ_CFG_ENB, 0);
        delay_us(40);
        let queues = self.until_clear(IDLE_STATUS, IDLE_STATUS_RXQ | IDLE_STATUS_TXQ, 10);
        self.change(MAC_CFG, MAC_CFG_TX_ENB | MAC_CFG_RX_ENB, 0);
        if !(queues & self.until_clear(IDLE_STATUS, IDLE_STATUS_RXMAC | IDLE_STATUS_TXMAC, 10)) {
            justdrv::warn!("alc: still busy after a stop ({:#x})", self.rd(IDLE_STATUS));
        }
    }

    /// Chips that choose the clock from the speed we write.
    fn speed_by_software(&self) -> u32 {
        if self.new || matches!(self.product, L1D | L1D_1 | L2C_2) {
            MAC_CFG_HASH_ALG_CRC32 | MAC_CFG_SPEED_MODE_SW
        } else {
            0
        }
    }

    /// The address the firmware or the chip's own memory holds.
    fn mac(&self) -> [u8; 6] {
        if self.new {
            let reload = |reg: u32, busy: u32, start: u32| {
                self.until_clear(reg, busy, 100) && {
                    self.change(reg, 0, start);
                    self.until_clear(reg, start, 100)
                }
            };
            if !reload(SLD, SLD_PROGRESS | SLD_START, SLD_START)
                && self.rd(EEPROM_LD) & (EEPROM_LD_EEPROM_EXIST | EEPROM_LD_FLASH_EXIST) != 0
            {
                reload(EEPROM_LD, EEPROM_LD_PROGRESS | EEPROM_LD_START, EEPROM_LD_START);
            }
        } else if self.rd(MASTER_CFG) & MASTER_OTP_SEL != 0 && self.rd(TWSI_DEBUG) & TWSI_DEBUG_DEV_EXIST != 0 {
            let clock = matches!(self.product, L1C | L2C) && self.rd(OPT_CFG) & OPT_CFG_CLK_ENB == 0;
            // Noise on the AR815x's memory bus, from its own PHY.
            let quiet = |on: bool| {
                if self.aps() {
                    let (zero, power) = (self.dbg_read(0), self.dbg_read(0x3B));
                    self.dbg_write(0, if on { zero & 0xFF7F } else { zero | 0x80 });
                    self.dbg_write(0x3B, if on { power | 8 } else { power & 0xFFF7 });
                    delay_us(20);
                }
            };
            if clock {
                self.change(OPT_CFG, 0, OPT_CFG_CLK_ENB);
                justdrv::sleep_ms(1);
            }
            quiet(true);
            self.change(LTSSM_ID_CFG, LTSSM_ID_WRO_ENB, 0);
            self.wr(WOL_CFG, 0);
            self.change(TWSI_CFG, 0, TWSI_CFG_SW_LD_START);
            if !self.until_clear(TWSI_CFG, TWSI_CFG_SW_LD_START, 100) {
                justdrv::warn!("alc: the chip's memory does not answer");
            }
            if clock {
                self.change(OPT_CFG, OPT_CFG_CLK_ENB, 0);
                justdrv::sleep_ms(1);
            }
            quiet(false);
        }
        let (lo, hi) = (self.rd(PAR0).to_be_bytes(), self.rd(PAR1).to_be_bytes());
        [hi[2], hi[3], lo[0], lo[1], lo[2], lo[3]]
    }

    /// Everything a reset loses. The order is alc(4)'s.
    fn configure(&self, mac: &[u8; 6]) {
        if self.new {
            self.wr(
                CLK_GATING_CFG,
                CLK_GATING_DMAW_ENB
                    | CLK_GATING_DMAR_ENB
                    | CLK_GATING_TXQ_ENB
                    | CLK_GATING_RXQ_ENB
                    | CLK_GATING_TXMAC_ENB
                    | CLK_GATING_RXMAC_ENB,
            );
            if self.step() >= 2 {
                self.wr(IDLE_DECISN_TIMER, IDLE_DECISN_TIMER_DEFAULT_1MS);
            }
        } else {
            self.wr(CLK_GATING_CFG, 0);
        }
        self.wr(PAR0, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]));
        self.wr(PAR1, u32::from_be_bytes([0, 0, mac[0], mac[1]]));
        // Wake on LAN would take frames away.
        self.rd(WOL_CFG);
        self.wr(WOL_CFG, 0);

        let (hi, lo) = ((self.ring.phys() >> 32) as u32, self.ring.phys() as u32);
        self.wr(TX_BASE_ADDR_HI, hi);
        self.wr(TDL_HEAD_ADDR_LO, lo + TX_RING as u32);
        self.wr(TDH_HEAD_ADDR_LO, 0);
        self.wr(TD_RING_CNT, COUNT as u32);
        self.wr(RX_BASE_ADDR_HI, hi);
        self.wr(RD0_HEAD_ADDR_LO, lo + RX_RING as u32);
        self.wr(RD_RING_CNT, COUNT as u32);
        self.wr(RX_BUF_SIZE, RX_BUF_SIZE_MAX);
        self.wr(RRD0_HEAD_ADDR_LO, lo + RESULTS as u32);
        self.wr(RRD_RING_CNT, COUNT as u32);
        if !self.new {
            for reg in
                [RD1_HEAD_ADDR_LO, RD2_HEAD_ADDR_LO, RD3_HEAD_ADDR_LO, RRD1_HEAD_ADDR_LO, RRD2_HEAD_ADDR_LO, RRD3_HEAD_ADDR_LO]
            {
                self.wr(reg, 0);
            }
        }
        for reg in [CMB_BASE_ADDR_LO, SMB_BASE_ADDR_HI, SMB_BASE_ADDR_LO] {
            self.wr(reg, 0);
        }
        if self.product == L2C_1 {
            // How the vendor splits this chip's memory.
            self.wr(SRAM_RX_FIFO_LEN, 0x2A0);
            self.wr(SRAM_TX_FIFO_LEN, 0x100);
            self.wr(SRAM_RX_FIFO_ADDR, 0x029F_0000);
            self.wr(SRAM_RD0_ADDR, 0x02BF_02A0);
            self.wr(SRAM_TX_FIFO_ADDR, 0x03BF_02C0);
            self.wr(SRAM_TD_ADDR, 0x03DF_03C0);
            self.wr(TXF_WATER_MARK, 0);
            self.wr(RD_DMA_CFG, 0);
        }
        self.wr(DMA_BLOCK, DMA_BLOCK_LOAD);

        // Interrupts wait up to 100 us for more frames, 1 ms after a sent
        // one.
        let (rx_delay, tx_delay) = (IM_RX_TIMER_DEFAULT / 2, IM_TX_TIMER_DEFAULT / 2);
        self.wr(IM_TIMER, rx_delay << IM_TIMER_RX_SHIFT | if self.new { 0 } else { tx_delay << IM_TIMER_TX_SHIFT });
        self.change(
            MASTER_CFG,
            MASTER_IM_RX_TIMER_ENB | MASTER_IM_TX_TIMER_ENB,
            MASTER_SA_TIMER_ENB | MASTER_IM_RX_TIMER_ENB | if self.new { 0 } else { MASTER_IM_TX_TIMER_ENB },
        );
        self.wr(INTR_RETRIG_TIMER, 0);
        if self.new {
            self.wr(CMB_TD_THRESH, COUNT as u32 / 3);
            self.wr(CMB_TX_TIMER, tx_delay);
        } else {
            self.wr(CMB_TX_TIMER, 0);
        }
        self.wr(SMB_STAT_TIMER, 0);

        let max_frame = if self.aps() { 6 * 1024 } else { 9 * 1024 };
        self.wr(FRAME_SIZE, max_frame);
        if !self.new {
            self.wr(HDS_CFG, 0);
            self.wr(
                IPG_IFG_CFG,
                IPG_IFG_IPGT_DEFAULT << IPG_IFG_IPGT_SHIFT
                    | IPG_IFG_MIFG_DEFAULT << IPG_IFG_MIFG_SHIFT
                    | IPG_IFG_IPG1_DEFAULT << IPG_IFG_IPG1_SHIFT
                    | IPG_IFG_IPG2_DEFAULT << IPG_IFG_IPG2_SHIFT,
            );
            self.wr(
                HDPX_CFG,
                HDPX_CFG_LCOL_DEFAULT << HDPX_CFG_LCOL_SHIFT
                    | HDPX_CFG_RETRY_DEFAULT << HDPX_CFG_RETRY_SHIFT
                    | HDPX_CFG_EXC_DEF_EN
                    | HDPX_CFG_ABEBT_DEFAULT << HDPX_CFG_ABEBT_SHIFT
                    | HDPX_CFG_JAMIPG_DEFAULT << HDPX_CFG_JAMIPG_SHIFT,
            );
        }
        self.wr(
            TSO_OFFLOAD_THRESH,
            max_frame >> TSO_OFFLOAD_THRESH_UNIT_SHIFT & TSO_OFFLOAD_THRESH_MASK
                | if self.new { TSO_OFFLOAD_ERRLGPKT_DROP_ENB } else { 0 },
        );

        let device_control = if self.pcie != 0 { self.pci.read16(self.pcie + 8) as u32 } else { 0 };
        let read_burst = (device_control >> 12 & 7).min(3);
        let write_burst = if self.new { 0 } else { (device_control >> 5 & 7).min(3) };
        let mut burst = 128 << read_burst;
        if matches!(self.product, L2C_1 | L2C_2) {
            burst /= 2;
        }
        self.wr(
            TXQ_CFG,
            burst << TXQ_CFG_TX_FIFO_BURST_SHIFT
                | TXQ_CFG_TD_BURST_DEFAULT << TXQ_CFG_TD_BURST_SHIFT
                | TXQ_CFG_IP_OPTION_ENB
                | TXQ_CFG_8023_ENB
                | TXQ_CFG_ENHANCED_MODE,
        );
        if self.new {
            self.wr(
                HQTD_CFG,
                TXQ_CFG_TD_BURST_DEFAULT << HQTD_CFG_Q1_BURST_SHIFT
                    | TXQ_CFG_TD_BURST_DEFAULT << HQTD_CFG_Q2_BURST_SHIFT
                    | TXQ_CFG_TD_BURST_DEFAULT << HQTD_CFG_Q3_BURST_SHIFT
                    | HQTD_CFG_BURST_ENB,
            );
            self.wr(
                WRR,
                WRR_PRI_RESTRICT_NONE
                    | WRR_PRI_DEFAULT << WRR_PRI0_SHIFT
                    | WRR_PRI_DEFAULT << WRR_PRI1_SHIFT
                    | WRR_PRI_DEFAULT << WRR_PRI2_SHIFT
                    | WRR_PRI_DEFAULT << WRR_PRI3_SHIFT,
            );
        } else {
            self.wr(
                RX_RD_FREE_THRESH,
                RX_RD_FREE_THRESH_HI_DEFAULT << RX_RD_FREE_THRESH_HI_SHIFT
                    | RX_RD_FREE_THRESH_LO_DEFAULT << RX_RD_FREE_THRESH_LO_SHIFT,
            );
        }

        // When to ask the partner for a pause: in units of 8 bytes.
        if self.new {
            let fifo = (self.rd(SRAM_RX_FIFO_LEN) & SRAM_RX_FIFO_LEN_MASK) * 8;
            let keep = if fifo > 8 * 1024 { RX_FIFO_PAUSE_816X_RSVD } else { RX_BUF_SIZE_MAX };
            self.wr(
                RX_FIFO_PAUSE_THRESH,
                fifo.saturating_sub(keep) / 8 << RX_FIFO_PAUSE_THRESH_LO_SHIFT & RX_FIFO_PAUSE_THRESH_LO_MASK
                    | RX_FIFO_PAUSE_816X_RSVD / 8 << RX_FIFO_PAUSE_THRESH_HI_SHIFT & RX_FIFO_PAUSE_THRESH_HI_MASK,
            );
        } else {
            if matches!(self.product, L1C | L2C) {
                let fifo = self.rd(SRAM_RX_FIFO_LEN);
                self.wr(
                    RX_FIFO_PAUSE_THRESH,
                    fifo * 3 / 10 << RX_FIFO_PAUSE_THRESH_LO_SHIFT & RX_FIFO_PAUSE_THRESH_LO_MASK
                        | fifo * 8 / 10 << RX_FIFO_PAUSE_THRESH_HI_SHIFT & RX_FIFO_PAUSE_THRESH_HI_MASK,
                );
            }
            self.wr(RSS_IDT_TABLE0, 0);
            self.wr(RSS_CPU, 0);
        }
        self.wr(
            RXQ_CFG,
            RXQ_CFG_RD_BURST_DEFAULT << RXQ_CFG_RD_BURST_SHIFT
                | RXQ_CFG_RSS_MODE_DIS
                | if self.new { RXQ_CFG_816X_IDT_TBL_SIZE_DEFAULT << RXQ_CFG_816X_IDT_TBL_SIZE_SHIFT } else { 0 }
                | if self.gigabit && self.product != L1D_1 { RXQ_CFG_ASPM_THROUGHPUT_LIMIT_100M } else { 0 },
        );
        // The bridge's read completion boundary.
        let wide = !self.new && self.pcie != 0 && self.pci.read16(self.pcie + 0x10) & 8 != 0;
        self.wr(
            DMA_CFG,
            DMA_CFG_OUT_ORDER
                | DMA_CFG_RD_REQ_PRI
                | DMA_CFG_SMB_DIS
                | if wide { DMA_CFG_RCB_128 } else { DMA_CFG_RCB_64 }
                | read_burst << DMA_CFG_RD_BURST_SHIFT
                | write_burst << DMA_CFG_WR_BURST_SHIFT
                | DMA_CFG_RD_DELAY_CNT_DEFAULT << DMA_CFG_RD_DELAY_CNT_SHIFT
                | DMA_CFG_WR_DELAY_CNT_DEFAULT << DMA_CFG_WR_DELAY_CNT_SHIFT
                | match self.step() {
                    _ if !self.new => 0,
                    0 | 1 => DMA_CFG_RD_CHNL_SEL_2,
                    _ => DMA_CFG_RD_CHNL_SEL_4,
                },
        );
        self.wr(
            MAC_CFG,
            MAC_CFG_TX_CRC_ENB
                | MAC_CFG_TX_AUTO_PAD
                | MAC_CFG_FULL_DUPLEX
                | MAC_CFG_PREAMBLE_DEFAULT << MAC_CFG_PREAMBLE_SHIFT
                | self.speed_by_software()
                | if self.gigabit { MAC_CFG_SPEED_1000 } else { MAC_CFG_SPEED_10_100 }
                | MAC_CFG_BCAST
                | MAC_CFG_ALLMULTI,
        );
        self.wr(MAR0, u32::MAX);
        self.wr(MAR1, u32::MAX);
    }

    fn give_rx(&self, index: usize) {
        if self.new {
            self.regs.write16(MBOX_RD0_PROD_IDX as u16, index as u16);
        } else {
            self.wr(MBOX_RD0_PROD_IDX, index as u32);
        }
    }

    /// Takes back the sent buffers.
    fn reclaim(&self, r: &mut Rings) {
        let at = if self.new {
            self.regs.read16(MBOX_TD_PRI0_CONS_IDX as u16) as usize
        } else {
            ((self.rd(MBOX_TD_CONS_IDX) & MBOX_TD_CONS_LO_IDX_MASK) >> MBOX_TD_CONS_LO_IDX_SHIFT) as usize
        };
        if at < COUNT {
            r.tx_cons = at;
        }
    }
}

impl Mdio for Alc {
    fn read(&self, reg: u8) -> u16 {
        self.mdio(MDIO_OP_READ | (reg as u32) << MDIO_REG_ADDR_SHIFT)
    }

    fn write(&self, reg: u8, v: u16) {
        self.mdio(MDIO_OP_WRITE | (reg as u32) << MDIO_REG_ADDR_SHIFT | (v as u32) << MDIO_DATA_SHIFT);
    }
}

impl Chip for Alc {
    type Rings = Rings;

    fn name(&self) -> &str {
        match self.product {
            L1C => "Atheros AR8131",
            L2C => "Atheros AR8132",
            L1D | L1D_1 => "Atheros AR8151",
            L2C_1 | L2C_2 => "Atheros AR8152",
            AR8161 => "Atheros AR8161",
            AR8162 => "Atheros AR8162",
            AR8171 => "Atheros AR8171",
            AR8172 => "Atheros AR8172",
            E2200 => "Killer E2200",
            E2400 => "Killer E2400",
            _ => "Killer E2500",
        }
    }

    fn start(&self, r: &mut Rings, mac: &[u8; 6]) -> Status {
        self.linked.store(false, Ordering::Relaxed);
        self.init_pcie();
        self.phy_reset();
        self.stop(r);
        if !self.reset() {
            return E_TIMEOUT;
        }
        self.ring.as_mut_slice().fill(0);
        for i in 0..COUNT {
            self.ring.write::<u64>(RX_RING + i * 8, self.rx.phys(i));
        }
        *r = Rings { rx_prod: COUNT - 1, ..Rings::default() };
        self.give_rx(r.rx_prod);
        self.configure(mac);
        mii::negotiate(self, self.gigabit, true);
        OK
    }

    fn stop(&self, _: &mut Rings) {
        self.wr(INTR_MASK, 0);
        self.wr(INTR_STATUS, u32::MAX);
        self.change(DMA_CFG, DMA_CFG_CMB_ENB | DMA_CFG_SMB_ENB, DMA_CFG_SMB_DIS);
        justdrv::sleep_ms(1);
        self.stop_mac();
        self.wr(INTR_STATUS, u32::MAX);
        self.change(PM_CFG, PM_CFG_ASPM_L0S_ENB | PM_CFG_ASPM_L1_ENB, 0);
    }

    fn unmask(&self) {
        self.wr(INTR_MASK, INTRS);
        self.wr(INTR_STATUS, 0xFFFF_FFFF);
        self.wr(INTR_STATUS, 0);
    }

    fn send(&self, r: &mut Rings, frame: &[u8]) -> Status {
        let next = (r.tx_prod + 1) % COUNT;
        if next == r.tx_cons {
            self.reclaim(r);
            if next == r.tx_cons {
                return E_BUSY;
            }
        }
        let i = r.tx_prod;
        let len = self.tx.put(i, frame);
        let at = TX_RING + i * 16;
        self.ring.write::<u64>(at + 8, self.tx.phys(i));
        self.ring.write::<u32>(at, len as u32);
        self.ring.write::<u32>(at + 4, TD_EOP);
        fence(Ordering::SeqCst);
        r.tx_prod = next;
        if self.new {
            self.regs.write16(MBOX_TD_PRI0_PROD_IDX as u16, next as u16);
        } else {
            self.wr(MBOX_TD_PROD_IDX, (next as u32) << MBOX_TD_PROD_LO_IDX_SHIFT);
        }
        OK
    }

    fn service(&self, r: &mut Rings, rx: &mut dyn FnMut(&[u8])) -> bool {
        let cause = self.rd(INTR_STATUS);
        if cause == u32::MAX {
            return true; // the card is gone
        }
        let ours = cause & INTRS != 0;
        if ours {
            // Acknowledged, and held until the end.
            self.wr(INTR_STATUS, cause | INTR_DIS_INT);
        }
        let mut ok = cause & (INTR_DMA_RD_TO_RST | INTR_DMA_WR_TO_RST | INTR_TXQ_TO_RST) == 0;
        let mut given = 0;
        for _ in 0..COUNT {
            let at = RESULTS + r.results * 16;
            let status = self.ring.read::<u32>(at + 12);
            if status & RRD_VALID == 0 {
                break;
            }
            fence(Ordering::SeqCst);
            let info = self.ring.read::<u32>(at);
            let count = ((info & RRD_RD_CNT_MASK) >> RRD_RD_CNT_SHIFT) as usize;
            let index = ((info & RRD_RD_IDX_MASK) >> RRD_RD_IDX_SHIFT) as usize;
            if count == 0 || index >= COUNT {
                ok = false;
                break;
            }
            // Every frame we want fits one buffer. The length includes the
            // CRC, which these chips always store.
            let len = ((status & RRD_LEN_MASK) >> RRD_LEN_SHIFT) as usize;
            let bad = status & (RRD_ERR_CRC | RRD_ERR_ALIGN | RRD_ERR_TRUNC | RRD_ERR_RUNT) != 0;
            if count == 1 && !bad && (18..=RX_BUF_SIZE_MAX as usize).contains(&len) {
                rx(self.rx.get(index, len - 4));
            }
            self.ring.write::<u32>(at + 12, 0);
            r.results = (r.results + 1) % COUNT;
            given += count;
        }
        if given > 0 {
            fence(Ordering::SeqCst);
            r.rx_prod = (r.rx_prod + given) % COUNT;
            self.give_rx(r.rx_prod);
        }
        self.reclaim(r);
        if ours {
            self.wr(INTR_STATUS, 0);
        }
        ok
    }

    fn oldest(&self, r: &Rings) -> Option<usize> {
        (r.tx_cons != r.tx_prod).then_some(r.tx_cons)
    }

    fn link(&self) -> Option<Link> {
        mii::link(self, self.gigabit)
    }

    fn set_link(&self, link: Option<Link>) {
        self.linked.store(link.is_some(), Ordering::Relaxed);
        self.stop_mac();
        if let Some(l) = link {
            if self.new {
                self.change(RXQ_CFG, 0, RXQ_CFG_QUEUE0_ENB);
            } else {
                self.change(RXQ_CFG, RXQ_CFG_ENB, RXQ_CFG_QUEUE0_ENB);
            }
            self.change(TXQ_CFG, 0, TXQ_CFG_ENB);
            let mut v = self.speed_by_software() | if l.mbps == 1000 { MAC_CFG_SPEED_1000 } else { MAC_CFG_SPEED_10_100 };
            for (on, bit) in [(l.full_duplex, MAC_CFG_FULL_DUPLEX), (l.tx_pause, MAC_CFG_TX_FC), (l.rx_pause, MAC_CFG_RX_FC)] {
                if on {
                    v |= bit;
                }
            }
            self.change(MAC_CFG, MAC_CFG_FULL_DUPLEX | MAC_CFG_TX_FC | MAC_CFG_RX_FC | MAC_CFG_SPEED_MASK, v);
            self.change(MAC_CFG, 0, MAC_CFG_TX_ENB | MAC_CFG_RX_ENB);
        }
        self.power(link);
        self.dsp_fixup(link.map(|l| l.mbps));
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    let Some(regs) = Regs::find(dev, true, 0x2000) else { return E_NODEV };
    let (Some(ring), Some(rx), Some(tx)) = (Dma::new(RINGS), Buffers::new(COUNT), Buffers::new(COUNT)) else {
        return E_NOMEM;
    };
    let pci = Pci(dev.id);
    let chip = Alc {
        regs,
        pcie: pci.find_capability(0x10, 0).unwrap_or(0),
        pci,
        product: dev.device,
        revision: dev.revision,
        new: matches!(dev.device, AR8161 | AR8162 | AR8171 | AR8172 | E2200 | E2400 | E2500),
        gigabit: !matches!(dev.device, AR8162 | AR8172 | L2C | L2C_1 | L2C_2),
        ring,
        rx,
        tx,
        linked: AtomicBool::new(false),
        aspm: Mutex::new(Aspm::default()),
    };
    // The PHY must run for the chip to read its own memory.
    chip.init_pcie();
    chip.phy_reset();
    if !chip.reset() {
        justdrv::warn!("{}: does not come out of reset", chip.name());
        return E_TIMEOUT;
    }
    let mac = chip.mac();
    justnic::register(dev, chip, Rings::default(), mac)
}
