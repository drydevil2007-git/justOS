//! Broadcom NetXtreme and NetLink: the PCI Express chips from the BCM5750
//! to the BCM5762, on copper.
//!
//! Written from OpenBSD's bge(4), by Bill Paul and others. One ring of
//! buffers to fill, one where the chip returns them full, one of frames to
//! send, and a status block in memory with how far it got. Some chips have
//! a second processor, the APE, for remote management: its firmware wants
//! to know when a driver comes and goes, and shares the PHY through locks.
//!
//! The older chips on PCI and PCI-X are left out, and so is fibre.

#![no_std]
#![no_main]

mod regs;

use core::sync::atomic::{fence, Ordering};
use justdrv::{DeviceInfo, Dma, Mmio, Pci, Regs, Status, E_BUSY, E_NODEV, E_NOMEM, E_TIMEOUT, OK, RES_MEMORY};
use justnic::mii::{self, Mdio};
use justnic::{Buffers, Chip, Link};
use regs::*;

justdrv::driver! {
    name: "bge",
    version: "1.0.0",
    probe: probe,
}

/// Entries of the ring of buffers and of the send ring; at most `BUFFERS` of
/// each are in use at a time.
const RING: usize = 512;
const BUFFERS: usize = 256;
const RX_RING: usize = 0;
const RX_ENTRY: usize = 32;
const RETURN_RING: usize = 0x4000;
const TX_RING: usize = 0xC000;
const TX_ENTRY: usize = 16;
const STATUS: usize = 0xE000;
const MEMORY: usize = 0xF000;
/// Where the status block says how far the chip got.
const STATUS_RX_PROD: usize = STATUS + 16;
const STATUS_TX_CONS: usize = STATUS + 18;

const RX_SIZE: usize = 1536;
/// A frame with its checksum, without and with a VLAN tag.
const MAX_FRAME: u32 = 1518;
const MAX_TAGGED: u32 = 1522;

/// The mailboxes of the 5906 are elsewhere.
const LOW_PRIORITY: u16 = 0x5600;
/// Keeps the PCI Express link up in a reset.
const NO_LINK_TRAINING: u32 = 1 << 29;

struct Bge {
    regs: Regs,
    pci: Pci,
    /// PCI Express capability in configuration space.
    pcie: u16,
    product: u16,
    function: u32,
    id: u32,
    /// The registers and memory shared with the management firmware, when
    /// there is one and it runs.
    ape: Option<Mmio>,
    phy: u32,
    memory: Dma,
    rx: Buffers,
    tx: Buffers,
}

#[derive(Default)]
struct Rings {
    /// The next entry of the ring of buffers to hand over.
    rx_prod: usize,
    /// The next returned buffer.
    rx_next: usize,
    tx_prod: usize,
    tx_cons: usize,
    /// Until the 5719 and 5720 have sent a few frames: see `start_dma`.
    wrong_lengths: bool,
    sent: usize,
}

impl Mdio for Bge {
    fn read(&self, reg: u8) -> u16 {
        if !self.ape_lock(self.phy_lock()) {
            return 0xFFFF;
        }
        let v = self.mdio(MICMD_READ | (reg as u32) << 16);
        self.ape_unlock(self.phy_lock());
        match v {
            Some(v) if v & MICOMM_READFAIL == 0 => v as u16,
            _ => 0xFFFF,
        }
    }

    fn write(&self, reg: u8, v: u16) {
        if self.asic() == ASICREV_BCM5906 && matches!(reg, 9 | AUX) {
            return;
        }
        if self.ape_lock(self.phy_lock()) {
            self.mdio(MICMD_WRITE | (reg as u32) << 16 | v as u32);
            self.ape_unlock(self.phy_lock());
        }
    }
}

// The PHY's own registers.
const DSP_DATA: u8 = 0x15;
const DSP_ADDR: u8 = 0x17;
const AUX: u8 = 0x18;
const TEST1: u8 = 0x1E;

impl Bge {
    fn asic(&self) -> u32 {
        self.id >> 12
    }

    /// 5719, 5720 and the like.
    fn since_5717(&self) -> bool {
        self.since_57765() || matches!(self.asic(), ASICREV_BCM5717 | ASICREV_BCM5719 | ASICREV_BCM5720)
    }

    fn since_57765(&self) -> bool {
        matches!(self.asic(), ASICREV_BCM5762 | ASICREV_BCM57765 | ASICREV_BCM57766)
    }

    /// All but the first PCI Express ones and the 5906.
    fn since_5755(&self) -> bool {
        !matches!(self.asic(), ASICREV_BCM5750 | ASICREV_BCM5752 | ASICREV_BCM5906)
    }

    /// Has a unit that manages power and clocks.
    fn cpmu(&self) -> bool {
        self.since_5717()
            || matches!(self.asic(), ASICREV_BCM5784 | ASICREV_BCM5761 | ASICREV_BCM5785 | ASICREV_BCM57780)
    }

    fn gigabit(&self) -> bool {
        self.asic() != ASICREV_BCM5906 && !matches!(self.product, 0x167E | 0x167F | 0x16FE | 0x1694 | 0x16B2 | 0x16B6)
    }

    fn set(&self, reg: u32, bits: u32) {
        self.write(reg, self.read(reg) | bits);
    }

    fn read(&self, reg: u32) -> u32 {
        self.regs.read32(reg as u16)
    }

    fn write(&self, reg: u32, v: u32) {
        self.regs.write32(reg as u16, v);
    }

    fn mailbox(&self, reg: u32, v: u32) {
        let base = if self.asic() == ASICREV_BCM5906 { LOW_PRIORITY } else { 0 };
        self.regs.write32(base + reg as u16, v);
    }

    /// The chip's memory, through configuration space.
    fn sram(&self, at: u32) -> u32 {
        // Reading there hangs the 5906.
        if self.asic() == ASICREV_BCM5906 && (STATS_BLOCK..SEND_RING_1_TO_4).contains(&at) {
            return 0;
        }
        self.pci.write32(PCI_MEMWIN_BASEADDR as u16, at);
        let v = self.pci.read32(PCI_MEMWIN_DATA as u16);
        self.pci.write32(PCI_MEMWIN_BASEADDR as u16, 0);
        v
    }

    fn set_sram(&self, at: u32, v: u32) {
        if self.asic() == ASICREV_BCM5906 && (STATS_BLOCK..SEND_RING_1_TO_4).contains(&at) {
            return;
        }
        self.pci.write32(PCI_MEMWIN_BASEADDR as u16, at);
        self.pci.write32(PCI_MEMWIN_DATA as u16, v);
        self.pci.write32(PCI_MEMWIN_BASEADDR as u16, 0);
    }

    fn mdio(&self, command: u32) -> Option<u32> {
        self.write(MI_COMM, command | MICOMM_BUSY | self.phy << 21);
        for _ in 0..2000 {
            justdrv::port::io_wait();
            let v = self.read(MI_COMM);
            if v & MICOMM_BUSY == 0 {
                return Some(v);
            }
        }
        None
    }

    fn phy_lock(&self) -> u32 {
        [APE_LOCK_PHY0, APE_LOCK_PHY1, APE_LOCK_PHY2, APE_LOCK_PHY3][self.function as usize & 3]
    }

    fn ape_bit(&self, lock: u32) -> u32 {
        let phy = matches!(lock, APE_LOCK_PHY0 | APE_LOCK_PHY1 | APE_LOCK_PHY2 | APE_LOCK_PHY3);
        if phy || self.function == 0 {
            APE_LOCK_REQ_DRIVER0
        } else {
            1 << self.function
        }
    }

    /// Where locks are asked for, and where they are granted and released.
    fn ape_locks(&self) -> (u32, u32) {
        if self.asic() == ASICREV_BCM5761 {
            (APE_LOCK_REQ, APE_LOCK_GRANT)
        } else {
            (APE_PER_LOCK_REQ, APE_PER_LOCK_GRANT)
        }
    }

    fn ape_lock(&self, lock: u32) -> bool {
        let Some(ape) = &self.ape else { return true };
        let (request, grant) = self.ape_locks();
        let bit = self.ape_bit(lock);
        ape.write32((request + lock * 4) as usize, bit);
        let granted = || ape.read32((grant + lock * 4) as usize) == bit;
        // Usually at once: the timer behind wait_until is coarse.
        for _ in 0..100 {
            if granted() {
                return true;
            }
            justdrv::port::io_wait();
        }
        if justdrv::wait_until(1000, granted) {
            return true;
        }
        justdrv::warn!("the management firmware does not let go of lock {lock}");
        ape.write32((grant + lock * 4) as usize, bit);
        false
    }

    fn ape_unlock(&self, lock: u32) {
        if let Some(ape) = &self.ape {
            ape.write32((self.ape_locks().1 + lock * 4) as usize, self.ape_bit(lock));
        }
    }

    /// Tells the management firmware that a driver is there, or no longer.
    fn ape_tell(&self, here: bool) {
        let Some(ape) = &self.ape else { return };
        let get = |reg: u32| ape.read32(reg as usize);
        let set = |reg: u32, v| ape.write32(reg as usize, v);
        if here {
            let first = get(APE_HOST_SEG_SIG) != APE_HOST_SEG_SIG_MAGIC;
            set(APE_HOST_INIT_COUNT, if first { 0 } else { get(APE_HOST_INIT_COUNT).wrapping_add(1) });
            set(APE_HOST_SEG_SIG, APE_HOST_SEG_SIG_MAGIC);
            set(APE_HOST_SEG_LEN, APE_HOST_SEG_LEN_MAGIC);
            set(APE_HOST_DRIVER_ID, APE_HOST_DRIVER_ID_FBSD | 1 << 16);
            set(APE_HOST_BEHAVIOR, APE_HOST_BEHAV_NO_PHYLOCK);
            set(APE_HOST_HEARTBEAT_INT_MS, APE_HOST_HEARTBEAT_INT_DISABLE);
        }
        let (state, event) = if here {
            (APE_HOST_DRVR_STATE_START, APE_EVENT_STATUS_STATE_START)
        } else {
            (APE_HOST_DRVR_STATE_UNLOAD, APE_EVENT_STATUS_STATE_UNLOAD)
        };
        set(APE_HOST_DRVR_STATE, state);
        for _ in 0..10 {
            if !self.ape_lock(APE_LOCK_MEM) {
                return;
            }
            let free = get(APE_EVENT_STATUS) & APE_EVENT_STATUS_EVENT_PENDING == 0;
            if free {
                let what = APE_EVENT_STATUS_DRIVER_EVNT | APE_EVENT_STATUS_STATE_CHNGE | APE_EVENT_STATUS_EVENT_PENDING;
                set(APE_EVENT_STATUS, event | what);
            }
            self.ape_unlock(APE_LOCK_MEM);
            if free {
                set(APE_EVENT, APE_EVENT_1);
                return;
            }
            justdrv::sleep_ms(1);
        }
    }

    /// Lets this driver at the management processor: also after a sleep.
    fn open_ape(&self, ape: &Mmio) {
        self.pci.write32(PCI_PCISTATE as u16, self.pci.read32(PCI_PCISTATE as u16) | APE_ALLOWED);
        // Locks a driver before this one left behind.
        for lock in APE_LOCK_PHY0..=APE_LOCK_GPIO {
            ape.write32((self.ape_locks().1 + lock * 4) as usize, self.ape_bit(lock));
        }
    }

    /// Finds out whether anything runs on the management processor.
    fn find_ape(&mut self, dev: &DeviceInfo) {
        if !matches!(
            self.asic(),
            ASICREV_BCM5717 | ASICREV_BCM5719 | ASICREV_BCM5720 | ASICREV_BCM5761 | ASICREV_BCM5762
        ) {
            return;
        }
        let window = dev.resources.iter().filter(|r| r.kind == RES_MEMORY && r.base != 0).nth(1);
        let Some(ape) = window.and_then(|r| Mmio::map(r.base, 0x10000)) else { return };
        self.open_ape(&ape);
        if ape.read32(APE_SEG_SIG as usize) == APE_SEG_SIG_MAGIC
            && ape.read32(APE_FW_STATUS as usize) & APE_FW_STATUS_READY != 0
        {
            self.ape = Some(ape);
        }
    }

    /// How the chip swaps bytes, for a little endian host.
    fn swap(&self) -> u32 {
        let swap = MODECTL_WORDSWAP_NONFRAME | MODECTL_BYTESWAP_DATA | MODECTL_WORDSWAP_DATA;
        if self.asic() == ASICREV_BCM5720 {
            swap | TO_FIRMWARE
        } else {
            swap
        }
    }

    fn reset(&self) {
        let asic = self.asic();
        let kept = MACMODE_HALF_DUPLEX | MACMODE_PORTMODE | MACMODE_APE_RX_EN | MACMODE_APE_TX_EN;
        let access = PCIMISCCTL_INDIRECT_ACCESS
            | PCIMISCCTL_MASK_PCI_INTR
            | PCIMISCCTL_ENDIAN_WORDSWAP
            | PCIMISCCTL_PCISTATE_RW;
        self.pci.write32(PCI_MISC_CTL as u16, access);
        let mac_mode = self.read(MAC_MODE) & kept;

        // The firmware must not be reading its own code meanwhile. The
        // reset gives the lock back.
        if asic != ASICREV_BCM5906 {
            self.nvram_lock();
        }
        self.ape_lock(APE_LOCK_GRC);
        let command = self.pci.read16(0x04);
        let cache_line = self.pci.read32(0x0C);
        if asic == ASICREV_BCM5752 || self.since_5755() {
            self.write(FASTBOOT_PC, 0);
        }
        // The firmware answers with the opposite once it is up.
        self.set_sram(SOFTWARE_GENCOMM, MAGIC_NUMBER);
        let first = self.id == CHIPID_BCM5750_A0;
        let mut reset = MISCCFG_RESET_CORE_CLOCKS | TIMER_66MHZ;
        if asic != ASICREV_BCM5785 && !self.since_5717() && self.read(PCIE_TEST) == 0x60 {
            self.write(PCIE_TEST, 0x20); // PCI Express 1.0
        }
        if !first {
            self.write(MISC_CFG, NO_LINK_TRAINING);
            reset |= NO_LINK_TRAINING;
        }
        if asic == ASICREV_BCM5906 {
            self.set(VCPU_STATUS, VCPU_STATUS_DRV_RESET);
            self.write(VCPU_EXT_CTRL, self.read(VCPU_EXT_CTRL) & !VCPU_EXT_CTRL_HALT_CPU);
        }
        if !self.cpmu() {
            reset |= MISCCFG_KEEP_GPHY_POWER;
        }
        if asic == ASICREV_BCM5906 {
            self.pci.write32(PCI_REG_BASEADDR as u16, MISC_CFG);
            self.pci.write32(PCI_REG_DATA as u16, reset);
        } else {
            self.write(MISC_CFG, reset);
        }
        // Not even a read until it is over.
        justdrv::sleep_ms(100);

        if first {
            justdrv::sleep_ms(500);
            self.pci.write32(0xC4, self.pci.read32(0xC4) | 1 << 15);
        }
        self.start_pcie();
        self.pci.write32(PCI_MISC_CTL as u16, access);
        let ape = if self.ape.is_some() { APE_ALLOWED } else { 0 };
        self.pci.write32(PCI_PCISTATE as u16, PCISTATE_ROM_ENABLE | PCISTATE_ROM_RETRY_ENABLE | ape);
        self.pci.write32(0x0C, cache_line);
        self.pci.write16(0x04, command);

        self.write(MARB_MODE, MARBMODE_ENABLE);
        self.write(MODE_CTL, self.swap());
        self.write(MAC_MODE, self.read(MAC_MODE) & !kept | mac_mode);
        self.read(MAC_MODE);
        self.ape_unlock(APE_LOCK_GRC);

        let up = justdrv::wait_until(2000, || {
            if asic == ASICREV_BCM5906 {
                self.read(VCPU_STATUS) & VCPU_STATUS_INIT_DONE != 0
            } else {
                self.sram(SOFTWARE_GENCOMM) == !MAGIC_NUMBER
            }
        });
        if !up {
            // Boards without firmware of their own never answer.
            justdrv::warn!("no answer from the firmware of the network card: going on without");
        }
        if self.id == CHIPID_BCM57765_A0 {
            justdrv::sleep_ms(10);
        }
        if !self.since_5717() && !first && asic != ASICREV_BCM5785 {
            self.set(PCIE_FIFO, 1 << 25); // protects its data
        }
        if asic == ASICREV_BCM5720 {
            self.write(CPMU_CLCK_ORIDE, self.read(CPMU_CLCK_ORIDE) & !CPMU_CLCK_ORIDE_MAC_ORIDE_EN);
        }
    }

    /// No power saving on the link, and what a reset makes the chip forget.
    fn start_pcie(&self) {
        let link = self.pci.read16(self.pcie + 0x10);
        self.pci.write16(self.pcie + 0x10, link & !3);
        // Neither relaxed order nor snoops left out, payloads of 128 bytes,
        // long reads.
        let reads = if matches!(self.asic(), ASICREV_BCM5719 | ASICREV_BCM5720) { 4 } else { 5 };
        let control = self.pci.read16(self.pcie + 8) & !0x78F0;
        self.pci.write16(self.pcie + 8, control | reads << 12);
        self.pci.write16(self.pcie + 10, 0x000F); // past errors
    }

    fn nvram_lock(&self) -> bool {
        self.write(NVRAM_SWARB, NVRAMSWARB_SET1);
        justdrv::wait_until(160, || self.read(NVRAM_SWARB) & NVRAMSWARB_GNT1 != 0)
    }

    /// Two words, first byte on top.
    fn nvram(&self, at: u32) -> Option<[u32; 2]> {
        if !self.nvram_lock() {
            return None;
        }
        let access = self.read(NVRAM_ACCESS);
        self.write(NVRAM_ACCESS, access | NVRAMACC_ENABLE);
        let mut words = [0; 2];
        let mut ok = true;
        for (i, word) in words.iter_mut().enumerate() {
            self.write(NVRAM_ADDR, at + i as u32 * 4);
            self.write(NVRAM_CMD, NVRAM_READCMD);
            ok &= justdrv::wait_until(100, || self.read(NVRAM_CMD) & NVRAMCMD_DONE != 0);
            justdrv::port::io_wait();
            *word = self.read(NVRAM_RDDATA);
        }
        self.write(NVRAM_ACCESS, access);
        self.write(NVRAM_SWARB, NVRAMSWARB_CLR1);
        self.read(NVRAM_SWARB);
        ok.then_some(words)
    }

    /// From where the firmware leaves it, or from where it takes it.
    fn mac(&self) -> Option<[u8; 6]> {
        let bytes = |hi: u32, lo: u32| {
            let (h, l) = (hi.to_be_bytes(), lo.to_be_bytes());
            let mac = [h[2], h[3], l[0], l[1], l[2], l[3]];
            (mac[0] & 1 == 0 && mac != [0; 6]).then_some(mac)
        };
        let hi = self.sram(SRAM_MAC);
        if hi >> 16 == 0x484B {
            if let Some(mac) = bytes(hi, self.sram(SRAM_MAC + 4)) {
                return Some(mac);
            }
        }
        let at = if self.asic() == ASICREV_BCM5906 { EE_MAC_OFFSET_5906 } else { EE_MAC_OFFSET };
        self.nvram(at).and_then(|[hi, lo]| bytes(hi, lo))
    }

    fn start_chip(&self) {
        let asic = self.asic();
        let tagged = if self.since_5717() { PCIMISCCTL_TAGGED_STATUS } else { 0 };
        self.pci.write32(
            PCI_MISC_CTL as u16,
            PCIMISCCTL_ENDIAN_WORDSWAP
                | PCIMISCCTL_CLEAR_INTA
                | PCIMISCCTL_MASK_PCI_INTR
                | PCIMISCCTL_INDIRECT_ACCESS
                | tagged,
        );
        for at in (STATS_BLOCK..=STATUS_BLOCK_END).step_by(4) {
            // What the firmware leaves for us is after these.
            self.set_sram(at, 0);
        }
        if matches!(asic, ASICREV_BCM57765 | ASICREV_BCM57766) && self.id >> 8 != CHIPREV_57765_AX {
            self.set(CPMU_PADRNG_CTL, CPMU_PADRNG_CTL_RDIV2);
        }
        // PCI Express commands, and how much to gather before writing: by
        // what the chip can put in a packet.
        let long = self.pci.read16(self.pcie + 4) & 7 >= 1;
        let mut dma = 6 << 24 | 7 << 28 | if long { 7 } else { 3 } << 19;
        if matches!(asic, ASICREV_BCM5719 | ASICREV_BCM5720) {
            dma |= PCIDMARWCTL_TAGGED_STATUS_WA;
        }
        self.pci.write32(PCI_DMA_RW_CTL as u16, dma);

        let mut mode = self.swap();
        if matches!(asic, ASICREV_BCM5720 | ASICREV_BCM5762) {
            // Between the host and the management processor: the firmware's.
            mode |= self.read(MODE_CTL) & TO_FIRMWARE;
        }
        self.write(MODE_CTL, mode | MODECTL_MAC_ATTN_INTR | MODECTL_HOST_SEND_BDS | MODECTL_TX_NO_PHDR_CSUM);
        self.write(MISC_CFG, TIMER_66MHZ);
        if asic == ASICREV_BCM5906 {
            justdrv::sleep_ms(1);
            self.write(MISC_CFG, self.read(MISC_CFG) & !MISCCFG_EPHY_IDDQ);
            self.read(MISC_CFG);
            justdrv::sleep_ms(1);
        }
    }

    /// A ring's control block in the chip's memory.
    fn ring_control(&self, at: u32, host: Option<usize>, entries: u32, nic: u32) {
        let at = MEMWIN_START + at;
        self.write(at, 0);
        self.write(at + 4, host.map_or(0, |h| self.phys(h)));
        self.write(at + 8, entries << 16 | if host.is_none() { RCB_FLAG_RING_DISABLED } else { 0 });
        self.write(at + 12, nic);
    }

    fn phys(&self, at: usize) -> u32 {
        (self.memory.phys() as usize + at) as u32
    }

    fn returns(&self) -> usize {
        if self.since_5717() {
            1024
        } else {
            512
        }
    }

    fn start_rings(&self, mac: &[u8; 6]) -> bool {
        let asic = self.asic();
        self.pci.write32(PCI_MEMWIN_BASEADDR as u16, 0);
        let (low, high) = match asic {
            _ if self.since_5717() => (0x2A, 0xA0),
            ASICREV_BCM5906 => (0x04, 0x10),
            _ => (0x10, 0x60),
        };
        self.write(BMAN_MBUFPOOL_READDMA_LOWAT, 0);
        self.write(BMAN_MBUFPOOL_MACRX_LOWAT, low);
        self.write(BMAN_MBUFPOOL_HIWAT, high);
        self.write(BMAN_DMA_DESCPOOL_LOWAT, 5);
        self.write(BMAN_DMA_DESCPOOL_HIWAT, 10);
        let fair = if asic == ASICREV_BCM5719 { BMANMODE_NO_TX_UNDERRUN } else { 0 };
        self.write(BMAN_MODE, BMANMODE_ENABLE | BMANMODE_LOMBUF_ATTN | fair);
        if !justdrv::wait_until(20, || self.read(BMAN_MODE) & BMANMODE_ENABLE != 0) {
            return false;
        }
        self.write(FTQ_RESET, u32::MAX);
        self.write(FTQ_RESET, 0);
        if !justdrv::wait_until(20, || self.read(FTQ_RESET) == 0) {
            return false;
        }

        let large = matches!(asic, ASICREV_BCM5717 | ASICREV_BCM5719 | ASICREV_BCM5720);
        self.write(RX_STD_RCB_HADDR_HI, 0);
        self.write(RX_STD_RCB_HADDR_LO, self.phys(RX_RING));
        let longest = if self.since_5717() { MAX_FRAME << 2 } else { 0 };
        self.write(RX_STD_RCB_MAXLEN_FLAGS, (RING as u32) << 16 | longest);
        self.write(RX_STD_RCB_NICADDR, if large { STD_RX_RINGS_5717 } else { STD_RX_RINGS });
        self.mailbox(MBX_RX_STD_PROD_LO, 0);
        if self.since_5717() {
            // Jumbo frames, never used.
            self.write(RX_JUMBO_RCB_MAXLEN_FLAGS, RCB_FLAG_RING_DISABLED);
        }
        if matches!(self.id, CHIPID_BCM5906_A0 | CHIPID_BCM5906_A1 | CHIPID_BCM5906_A2) {
            self.write(ISO_PKT_TX, self.read(ISO_PKT_TX) & !3 | 2);
        }
        self.write(RBDI_STD_REPL_THRESH, 8);
        if self.since_5717() {
            self.write(STD_REPL_LWM, 4);
            self.write(JUMBO_REPL_LWM, 4);
        }

        let sends = if self.since_57765() {
            2
        } else if large {
            4
        } else {
            1
        };
        for i in 1..sends {
            self.ring_control(SEND_RING_RCB + i * 16, None, 0, 0);
        }
        self.ring_control(SEND_RING_RCB, Some(TX_RING), RING as u32, SEND_RING_1_TO_4);
        let returns = if large {
            16
        } else if self.since_57765() || asic == ASICREV_BCM5755 {
            4
        } else {
            1
        };
        for i in 0..returns {
            let host = (i == 0).then_some(RETURN_RING);
            self.ring_control(RX_RETURN_RING_RCB + i * 16, host, self.returns() as u32, 0);
            self.mailbox(MBX_RX_CONS0_LO + i * 8, 0);
        }
        self.mailbox(MBX_TX_HOST_PROD0_LO, 0);

        let seed = mac.iter().map(|&b| b as u32).sum::<u32>();
        self.write(TX_RANDOM_BACKOFF, seed & TX_BACKOFF_SEED_MASK);
        let mut gap = 0x2620;
        if matches!(asic, ASICREV_BCM5720 | ASICREV_BCM5762) {
            gap |= self.read(TX_LENGTHS) & (TXLEN_JMB_FRM_LEN_MSK | TXLEN_CNT_DN_VAL_MSK);
        }
        self.write(TX_LENGTHS, gap);
        self.write(RX_RULES_CFG, 8); // what no rule wants, to the first ring
        self.write(RXLP_CFG, 0x181);
        self.write(RXLP_STATS_ENABLE_MASK, 0x007B_FFFF);
        self.write(RXLP_STATS_CTL, 1);

        self.write(HCC_MODE, 0);
        if !justdrv::wait_until(20, || self.read(HCC_MODE) & HCCMODE_ENABLE == 0) {
            return false;
        }
        // Interrupts: after so many microseconds, or so many frames.
        self.write(HCC_RX_COAL_TICKS, 20);
        self.write(HCC_TX_COAL_TICKS, 100);
        self.write(HCC_RX_MAX_COAL_BDS, 8);
        self.write(HCC_TX_MAX_COAL_BDS, 32);
        self.write(HCC_RX_MAX_COAL_BDS_INT, 0);
        self.write(HCC_TX_MAX_COAL_BDS_INT, 0);
        self.write(HCC_STATUSBLK_ADDR_HI, 0);
        self.write(HCC_STATUSBLK_ADDR_LO, self.phys(STATUS));
        self.write(HCC_MODE, STATBLKSZ_32BYTE | HCCMODE_ENABLE);
        true
    }

    /// Switches on, in order, everything a frame goes through.
    fn start_dma(&self) -> bool {
        let asic = self.asic();
        self.write(RBDC_MODE, RBDCMODE_ENABLE | RBDCMODE_ATTN);
        self.write(RXLP_MODE, RXLPMODE_ENABLE);
        let ape = if self.ape.is_some() { MACMODE_APE_RX_EN | MACMODE_APE_TX_EN } else { 0 };
        self.write(
            MAC_MODE,
            MACMODE_TXDMA_ENB
                | MACMODE_RXDMA_ENB
                | MACMODE_RX_STATS_CLEAR
                | MACMODE_TX_STATS_CLEAR
                | MACMODE_RX_STATS_ENB
                | MACMODE_TX_STATS_ENB
                | MACMODE_FRMHDR_DMA_ENB
                | PORTMODE_MII
                | ape,
        );
        self.settle(MAC_MODE);
        self.set(MISC_LOCAL_CTL, MLC_INTR_ONATTN);

        let mut write = WDMAMODE_ENABLE | WDMAMODE_ALL_ATTNS;
        if self.since_5755() {
            write |= WDMAMODE_STATUS_TAG_FIX;
        }
        if asic == ASICREV_BCM5785 {
            write |= WDMAMODE_BURST_ALL_DATA;
        }
        self.write(WDMA_MODE, write);
        self.settle(WDMA_MODE);

        let mut read = RDMAMODE_ENABLE | RDMAMODE_ALL_ATTNS | RDMAMODE_FIFO_LONG_BURST;
        match asic {
            ASICREV_BCM5717 => read |= RDMAMODE_MULT_DMA_RD_DIS,
            ASICREV_BCM5784 | ASICREV_BCM5785 | ASICREV_BCM57780 => {
                read |= RDMAMODE_BD_SBD_CRPT_ATTN | RDMAMODE_MBUF_RBD_CRPT_ATTN | RDMAMODE_MBUF_SBD_CRPT_ATTN;
            }
            ASICREV_BCM5720 | ASICREV_BCM5762 => read |= self.read(RDMA_MODE) & RDMAMODE_H2BNC_VLAN_DET,
            _ => {}
        }
        if self.cpmu() {
            let reg = if asic == ASICREV_BCM5762 { RDMA_RSRVCTRL_REG2 } else { RDMA_RSRVCTRL };
            let mut v = self.read(reg);
            if self.id == CHIPID_BCM5719_A0 || asic == ASICREV_BCM5762 {
                // More margin, or what is sent may be corrupted.
                v &= !(RDMA_RSRVCTRL_FIFO_LWM_MASK | RDMA_RSRVCTRL_FIFO_HWM_MASK | RDMA_RSRVCTRL_TXMRGN_MASK);
                v |= RDMA_RSRVCTRL_FIFO_LWM_1_5K | RDMA_RSRVCTRL_FIFO_HWM_1_5K | RDMA_RSRVCTRL_TXMRGN_320B;
            }
            self.write(reg, v | RDMA_RSRVCTRL_FIFO_OFLW_FIX);
        }
        let bursts = match asic {
            ASICREV_BCM5719 => Some((RDMA_LSO_CRPTEN_CTRL, RDMA_LSO_CRPTEN_CTRL_BLEN_BD_4K)),
            ASICREV_BCM5720 => Some((RDMA_LSO_CRPTEN_CTRL, RDMA_LSO_CRPTEN_CTRL_BLEN_BD_512)),
            ASICREV_BCM5762 => Some((RDMA_LSO_CRPTEN_CTRL_REG2, RDMA_LSO_CRPTEN_CTRL_BLEN_BD_4K)),
            _ => None,
        };
        if let Some((reg, descriptors)) = bursts {
            self.set(reg, descriptors | RDMA_LSO_CRPTEN_CTRL_BLEN_LSO_4K);
        }
        self.write(RDMA_MODE, read);
        self.settle(RDMA_MODE);
        // The 5719 and 5720 may start with nonsense for the length of the
        // first frame of each of the four channels: not to be believed until
        // each has sent one.
        let wrong = self.length_fix() != 0
            && (0..NUM_RDMA_CHANNELS / 2).any(|i| {
                let v = self.read(RDMA_LENGTH + i * 4);
                v & 0xFFFF > MAX_FRAME || v >> 16 > MAX_FRAME
            });
        if wrong {
            self.set(RDMA_LSO_CRPTEN_CTRL, self.length_fix());
        }

        self.write(RDC_MODE, RDCMODE_ENABLE);
        self.write(RBDI_MODE, RBDIMODE_ENABLE);
        self.write(RDBDI_MODE, RDBDIMODE_ENABLE);
        self.write(SBDC_MODE, SBDCMODE_ENABLE);
        self.write(SDC_MODE, SDCMODE_ENABLE | if asic == ASICREV_BCM5761 { SDCMODE_CDELAY } else { 0 });
        self.write(SDI_MODE, SDIMODE_ENABLE);
        self.write(SBDI_MODE, SBDIMODE_ENABLE);
        self.write(SRS_MODE, SRSMODE_ENABLE);
        self.write(SDI_STATS_ENABLE_MASK, 0x007B_FFFF);
        self.write(SDI_STATS_CTL, SDISTATSCTL_ENABLE | SDISTATSCTL_FASTER);
        self.write(MI_MODE, if self.cpmu() { MIMODE_500KHZ_CONST } else { MIMODE_BASE } | self.phy << 5);
        self.settle(MI_MODE);
        wrong
    }

    fn length_fix(&self) -> u32 {
        match self.asic() {
            ASICREV_BCM5719 => RDMA_TX_LENGTH_WA_5719,
            ASICREV_BCM5720 => RDMA_TX_LENGTH_WA_5720,
            _ => 0,
        }
    }

    /// Some blocks want 40 us after a change of mode.
    fn settle(&self, reg: u32) {
        self.read(reg);
        for _ in 0..80 {
            justdrv::port::io_wait();
        }
    }

    fn start_mac(&self, mac: &[u8; 6]) {
        self.write(RX_MTU, MAX_TAGGED);
        self.write(MAC_ADDR1_LO, u16::from_be_bytes([mac[0], mac[1]]) as u32);
        self.write(MAC_ADDR1_HI, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]));
        for i in 0..4 {
            self.write(MAR0 + i * 4, u32::MAX); // every multicast
        }
        let mut send = self.read(TX_MODE);
        if self.since_5755() || self.asic() == ASICREV_BCM5906 {
            send |= TXMODE_MBUF_LOCKUP_FIX;
        }
        self.write(TX_MODE, send | TXMODE_ENABLE);
        self.settle(TX_MODE);
        let mut receive = self.read(RX_MODE) & !RXMODE_RX_PROMISC | RXMODE_RX_KEEP_VLAN_DIAG;
        if self.since_5755() {
            receive |= RXMODE_IPV6_ENABLE;
        }
        if self.asic() == ASICREV_BCM5762 {
            receive |= RXMODE_IPV4_FRAG_FIX;
        }
        self.write(RX_MODE, receive | RXMODE_ENABLE);
        self.settle(RX_MODE);
        self.write(MAX_RX_FRAME_LOWAT, if self.since_57765() { 1 } else { 2 });
        self.set(MODE_CTL, MODECTL_STACKUP);
    }

    fn start_phy(&self) -> bool {
        Mdio::write(self, mii::BMCR, mii::BMCR_RESET);
        if !justdrv::wait_until(500, || Mdio::read(self, mii::BMCR) & mii::BMCR_RESET == 0) {
            return false;
        }
        let dsp = |values: &[(u8, u16)]| {
            for &(reg, v) in values {
                Mdio::write(self, reg, v);
            }
        };
        match self.asic() {
            // Bit errors.
            ASICREV_BCM5750 | ASICREV_BCM5752 => dsp(&[
                (AUX, 0x0C00),
                (DSP_ADDR, 0x000A),
                (DSP_DATA, 0x310B),
                (DSP_ADDR, 0x201F),
                (DSP_DATA, 0x9506),
                (DSP_ADDR, 0x401F),
                (DSP_DATA, 0x14E2),
                (AUX, 0x0400),
            ]),
            // Jitter; not the 5722 and the 5756.
            ASICREV_BCM5755 | ASICREV_BCM5761 | ASICREV_BCM5784 | ASICREV_BCM5787
                if !matches!(self.product, 0x165A | 0x1674) =>
            {
                dsp(&[(AUX, 0x0C00), (DSP_ADDR, 0x000A)]);
                if self.product == 0x1673 {
                    dsp(&[(DSP_DATA, 0x110B), (TEST1, 0x0014)]);
                } else {
                    dsp(&[(DSP_DATA, 0x010B)]);
                }
                dsp(&[(AUX, 0x0400)]);
            }
            ASICREV_BCM5906 => dsp(&[(DSP_ADDR, 0x0012)]), // output voltage
            _ => {}
        }
        // Slower when the cable lacks pairs. The latest do it by themselves.
        let latest = matches!(self.asic(), ASICREV_BCM5717 | ASICREV_BCM5719 | ASICREV_BCM5720 | ASICREV_BCM57765);
        if !latest && self.asic() != ASICREV_BCM5906 {
            Mdio::write(self, AUX, 0x7007);
            let v = Mdio::read(self, AUX) & 0x7FF8;
            Mdio::write(self, AUX, v | 0x8017);
        }
        true
    }

    fn give_rx(&self, r: &mut Rings, buffer: usize) {
        let at = RX_RING + r.rx_prod * RX_ENTRY;
        let words = [
            0,
            self.rx.phys(buffer) as u32,
            (r.rx_prod as u32) << 16 | RX_SIZE as u32,
            RXBDFLAG_END,
            0,
            0,
            0,
            buffer as u32, // comes back as it is
        ];
        for (i, &w) in words.iter().enumerate() {
            self.memory.write::<u32>(at + i * 4, w);
        }
        r.rx_prod = (r.rx_prod + 1) % RING;
    }

    fn post_rx(&self, r: &Rings) {
        fence(Ordering::SeqCst);
        self.mailbox(MBX_RX_STD_PROD_LO, r.rx_prod as u32);
    }

    /// Hands over what came in and takes note of what went out.
    fn collect(&self, r: &mut Rings, rx: &mut dyn FnMut(&[u8])) {
        let returned = self.memory.read::<u16>(STATUS_RX_PROD) as usize % self.returns();
        let sent = self.memory.read::<u16>(STATUS_TX_CONS) as usize % RING;
        fence(Ordering::SeqCst);
        let received = r.rx_next != returned;
        while r.rx_next != returned {
            let at = RETURN_RING + r.rx_next * RX_ENTRY;
            let len = (self.memory.read::<u32>(at + 8) & 0xFFFF) as usize;
            let flags = self.memory.read::<u32>(at + 12);
            let buffer = self.memory.read::<u32>(at + 28) as usize % BUFFERS;
            // The checksum is still there.
            if flags & RXBDFLAG_ERROR == 0 && (18..=RX_SIZE).contains(&len) {
                rx(self.rx.get(buffer, len - 4));
            }
            self.give_rx(r, buffer);
            r.rx_next = (r.rx_next + 1) % self.returns();
        }
        if received {
            self.mailbox(MBX_RX_CONS0_LO, r.rx_next as u32);
            self.post_rx(r);
        }
        let done = (sent + RING - r.tx_cons) % RING;
        if done <= (r.tx_prod + RING - r.tx_cons) % RING {
            r.tx_cons = sent;
            r.sent += done;
        }
        if r.wrong_lengths && r.sent > NUM_RDMA_CHANNELS as usize {
            self.write(RDMA_LSO_CRPTEN_CTRL, self.read(RDMA_LSO_CRPTEN_CTRL) & !self.length_fix());
            r.wrong_lengths = false;
        }
    }

    fn work(&self, r: &Rings) -> bool {
        self.memory.read::<u16>(STATUS_RX_PROD) as usize % self.returns() != r.rx_next
            || self.memory.read::<u16>(STATUS_TX_CONS) as usize % RING != r.tx_cons
    }
}

impl Chip for Bge {
    type Rings = Rings;

    fn name(&self) -> &str {
        match self.asic() {
            ASICREV_BCM5750 => "Broadcom BCM5750",
            ASICREV_BCM5752 => "Broadcom BCM5752",
            ASICREV_BCM5755 => "Broadcom BCM5755",
            ASICREV_BCM5787 => "Broadcom BCM5787",
            ASICREV_BCM5906 => "Broadcom BCM5906",
            ASICREV_BCM5784 => "Broadcom BCM5784",
            ASICREV_BCM5761 => "Broadcom BCM5761",
            ASICREV_BCM5785 => "Broadcom BCM5785",
            ASICREV_BCM57780 => "Broadcom BCM57780",
            ASICREV_BCM5717 => "Broadcom BCM5717",
            ASICREV_BCM5719 => "Broadcom BCM5719",
            ASICREV_BCM5720 => "Broadcom BCM5720",
            ASICREV_BCM57765 => "Broadcom BCM57765",
            ASICREV_BCM57766 => "Broadcom BCM57766",
            _ => "Broadcom BCM5762",
        }
    }

    /// Not the first two revisions of the first chip.
    fn msi(&self) -> bool {
        !matches!(self.id >> 8, CHIPREV_5750_AX | CHIPREV_5750_BX)
    }

    fn start(&self, r: &mut Rings, mac: &[u8; 6]) -> Status {
        if let Some(ape) = &self.ape {
            self.open_ape(ape);
        }
        self.ape_tell(true);
        self.reset();
        self.memory.as_mut_slice().fill(0);
        *r = Rings::default();
        self.start_chip();
        if !self.start_rings(mac) {
            return E_TIMEOUT;
        }
        r.wrong_lengths = self.start_dma();
        self.start_mac(mac);
        for i in 0..BUFFERS {
            self.give_rx(r, i);
        }
        self.post_rx(r);
        if self.since_5755() {
            // A message masks those after it, until the mailbox is written.
            self.write(MSI_MODE, self.read(MSI_MODE) & !MSIMODE_ONE_SHOT_DISABLE);
        }
        if !self.start_phy() {
            return E_TIMEOUT;
        }
        mii::negotiate(self, self.gigabit(), true);
        OK
    }

    fn stop(&self, _: &mut Rings) {
        self.mailbox(MBX_IRQ0_LO, 1);
        let misc = self.pci.read32(PCI_MISC_CTL as u16);
        self.pci.write32(PCI_MISC_CTL as u16, misc | PCIMISCCTL_MASK_PCI_INTR);
        // From where frames come in to where they go to memory, then the
        // same for those going out. The enable bit is the same everywhere.
        let blocks = [
            RX_MODE, RBDI_MODE, RXLP_MODE, RDBDI_MODE, RDC_MODE, RBDC_MODE, SRS_MODE, SBDI_MODE, SDI_MODE, RDMA_MODE,
            SDC_MODE, SBDC_MODE, HCC_MODE, WDMA_MODE,
        ];
        for block in blocks {
            self.write(block, self.read(block) & !RXMODE_ENABLE);
            justdrv::wait_until(20, || self.read(block) & RXMODE_ENABLE == 0);
        }
        self.write(FTQ_RESET, u32::MAX);
        self.write(FTQ_RESET, 0);
        self.reset();
        self.ape_tell(false);
        self.write(MODE_CTL, self.read(MODE_CTL) & !MODECTL_STACKUP);
    }

    fn unmask(&self) {
        let misc = self.pci.read32(PCI_MISC_CTL as u16) | PCIMISCCTL_CLEAR_INTA;
        self.pci.write32(PCI_MISC_CTL as u16, misc & !PCIMISCCTL_MASK_PCI_INTR);
        self.mailbox(MBX_IRQ0_LO, 0);
    }

    fn send(&self, r: &mut Rings, frame: &[u8]) -> Status {
        if (r.tx_prod + RING - r.tx_cons) % RING >= BUFFERS {
            return E_BUSY;
        }
        let i = r.tx_prod;
        let len = self.tx.put(i % BUFFERS, frame);
        let words = [0, self.tx.phys(i % BUFFERS) as u32, (len as u32) << 16 | TXBDFLAG_END, 0];
        for (n, &w) in words.iter().enumerate() {
            self.memory.write::<u32>(TX_RING + i * TX_ENTRY + n * 4, w);
        }
        r.tx_prod = (i + 1) % RING;
        fence(Ordering::SeqCst);
        self.mailbox(MBX_TX_HOST_PROD0_LO, r.tx_prod as u32);
        OK
    }

    fn service(&self, r: &mut Rings, rx: &mut dyn FnMut(&[u8])) -> bool {
        let mut good = true;
        // What arrives between the last look and the unmasking raises no
        // interrupt: look again.
        for _ in 0..8 {
            // Lowers the interrupt and holds the next.
            self.mailbox(MBX_IRQ0_LO, 1);
            if self.read(PCI_PCISTATE) == u32::MAX {
                return true; // the card is gone
            }
            let status = self.memory.read::<u32>(STATUS);
            let tag = self.memory.read::<u32>(STATUS + 4);
            self.memory.write::<u32>(STATUS, 0);
            fence(Ordering::SeqCst);
            if status & STATFLAG_ERROR != 0 {
                good = (self.read(WDMA_STATUS) | self.read(RDMA_STATUS)) & WDMAMODE_ALL_ATTNS == 0;
            }
            self.collect(r, rx);
            // The chip compares the tag with its last one, and interrupts
            // again if there is more to say.
            self.mailbox(MBX_IRQ0_LO, if self.since_5717() { tag << 24 } else { 0 });
            if !good || !self.work(r) {
                break;
            }
        }
        good
    }

    fn oldest(&self, r: &Rings) -> Option<usize> {
        (r.tx_cons != r.tx_prod).then_some(r.tx_cons)
    }

    fn link(&self) -> Option<Link> {
        mii::link(self, self.gigabit())
    }

    fn set_link(&self, link: Option<Link>) {
        // Nothing to say without one: the MAC sees it by itself.
        let Some(l) = link else { return };
        let mut mode = self.read(MAC_MODE) & !(MACMODE_PORTMODE | MACMODE_HALF_DUPLEX);
        mode |= if l.mbps == 1000 { PORTMODE_GMII } else { PORTMODE_MII };
        if !l.full_duplex {
            mode |= MACMODE_HALF_DUPLEX;
        }
        self.write(MAC_MODE, mode);
        self.settle(MAC_MODE);
        for (reg, on, bit) in
            [(TX_MODE, l.tx_pause, TXMODE_FLOWCTL_ENABLE), (RX_MODE, l.rx_pause, RXMODE_FLOWCTL_ENABLE)]
        {
            self.write(reg, self.read(reg) & !bit | if on { bit } else { 0 });
        }
    }
}

const TIMER_66MHZ: u32 = 0x41 << 1;
/// Frames between the host and the management processor.
const TO_FIRMWARE: u32 =
    MODECTL_BYTESWAP_B2HRX_DATA | MODECTL_WORDSWAP_B2HRX_DATA | MODECTL_B2HRX_ENABLE | MODECTL_HTX2B_ENABLE;
const SRAM_MAC: u32 = 0x0C14;
const PCIE_TEST: u32 = 0x7E2C;
const PCIE_FIFO: u32 = 0x7C00;
const APE_ALLOWED: u32 =
    PCISTATE_ALLOW_APE_CTLSPC_WR | PCISTATE_ALLOW_APE_SHMEM_WR | PCISTATE_ALLOW_APE_PSPACE_WR;

/// Which chip it is: its family from bit 12 on, its revision below. The
/// later ones say so in a register of their own.
fn chip_id(pci: Pci, product: u16) -> u32 {
    let id = pci.read32(PCI_MISC_CTL as u16) >> 16;
    if id >> 12 != ASICREV_USE_PRODID_REG {
        return id;
    }
    let reg = match product {
        0x1641..=0x1643 | 0x1655..=0x1657 | 0x165F | 0x1665 | 0x1683 | 0x1687 | 0x16F3 => PCI_GEN2_PRODID_ASICREV,
        0x1682 | 0x1686 | 0x16B0..=0x16B7 => PCI_GEN15_PRODID_ASICREV,
        _ => PCI_PRODID_ASICREV,
    };
    pci.read32(reg as u16)
}

fn probe(dev: &DeviceInfo) -> Status {
    let pci = Pci(dev.id);
    let id = chip_id(pci, dev.device);
    let known = matches!(
        id >> 12,
        ASICREV_BCM5750
            | ASICREV_BCM5752
            | ASICREV_BCM5755
            | ASICREV_BCM5787
            | ASICREV_BCM5906
            | ASICREV_BCM5784
            | ASICREV_BCM5761
            | ASICREV_BCM5785
            | ASICREV_BCM57780
            | ASICREV_BCM5717
            | ASICREV_BCM5719
            | ASICREV_BCM5720
            | ASICREV_BCM5762
            | ASICREV_BCM57765
            | ASICREV_BCM57766
    );
    let Some(pcie) = pci.find_capability(0x10, 0).filter(|_| known) else {
        justdrv::warn!("Broadcom chip {id:#x}: not one this driver knows");
        return E_NODEV;
    };
    let Some(regs) = Regs::find(dev, true, 0x10000) else { return E_NODEV };
    let Some(memory) = Dma::new(MEMORY) else { return E_NOMEM };
    let (Some(rx), Some(tx)) = (Buffers::new(BUFFERS), Buffers::new(BUFFERS)) else { return E_NOMEM };
    let mut chip =
        Bge { regs, pci, pcie, product: dev.device, function: dev.location & 7, id, ape: None, phy: 1, memory, rx, tx };
    chip.find_ape(dev);
    chip.reset();

    let mut fibre =
        chip.sram(SOFTWARE_GENCOMM_SIG) == MAGIC_NUMBER && chip.sram(SOFTWARE_GENCOMM_NICCFG) & HWCFG_MEDIA == MEDIA_FIBER;
    if matches!(chip.asic(), ASICREV_BCM5717 | ASICREV_BCM5719 | ASICREV_BCM5720) {
        chip.phy = chip.function + 1;
        fibre |= if id == CHIPID_BCM5717_A0 {
            chip.read(CPMU_PHY_STRAP) & CPMU_PHY_STRAP_IS_SERDES != 0
        } else {
            chip.read(SGDIG_STS) & SGDIGSTS_IS_SERDES != 0
        };
    }
    if fibre {
        justdrv::warn!("Broadcom card with an optical port: only copper is supported");
        return E_NODEV;
    }
    let Some(mac) = chip.mac() else {
        justdrv::warn!("Broadcom card without an address");
        return E_NODEV;
    };
    justnic::register(dev, chip, Rings::default(), mac)
}
