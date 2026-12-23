//! Marvell Yukon 2: 88E8021 to 88E8075, "Yukon XL" to "Yukon Optima 2".
//!
//! Written from OpenBSD's msk(4), by Mark Kettenis; the quirks of the later
//! chips are those Linux's sky2 documents. A list of buffers to fill, a
//! list of frames to send, and one ring where the chip says what it did.
//! List entries hold 32 address bits: a separate entry sets the upper half,
//! once, since our memory is all below 4 GiB.
//!
//! Only the first port of the cards with two, and only copper.

#![no_std]
#![no_main]

mod regs;

use core::sync::atomic::{fence, Ordering};
use justdrv::{DeviceInfo, Dma, Pci, Regs, Status, E_BUSY, E_NODEV, E_NOMEM, E_TIMEOUT, OK};
use justnic::mii::{self, Mdio};
use justnic::{Buffers, Chip, Link};
use regs::*;

justdrv::driver! {
    name: "msk",
    version: "1.0.0",
    probe: probe,
}

// CHIP_ID.
const XL: u8 = 0xB3;
const EC_U: u8 = 0xB4;
const EX: u8 = 0xB5;
const EC: u8 = 0xB6;
const FE: u8 = 0xB7;
const FE_P: u8 = 0xB8;
const SUPR: u8 = 0xB9;
const UL_2: u8 = 0xBA;
const OPT: u8 = 0xBC;
const PRM: u8 = 0xBD;
const OP_2: u8 = 0xBE;

/// Entries of a list, and buffers behind them: entry `i` has buffer
/// `i % BUFFERS`, and fewer than `BUFFERS` entries are in use at a time.
const LIST: usize = 512;
const BUFFERS: usize = 256;
/// Room for the two lists full and then some.
const STATUSES: usize = 1024;
const STATUS_RING: usize = 0;
const RX_LIST: usize = 0x2000;
const TX_LIST: usize = 0x3000;
const RINGS: usize = 0x4000;

/// What the chip may write in a receive buffer; longer frames are cut, as
/// the receiver hangs on them otherwise.
const RX_SIZE: usize = 1536;

const CAUSES: u32 = IRQ_STATUS | IRQ_MAC | IRQ_BAD_RX | IRQ_BAD_TX;

struct Msk {
    regs: Regs,
    /// PCI Express capability in configuration space, 0 for none.
    pcie: u16,
    product: u16,
    chip: u8,
    revision: u8,
    /// In KiB; the later chips have none.
    ram: u32,
    memory: Dma,
    /// Where the rings start in `memory`: aligned to the largest one.
    base: usize,
    rx: Buffers,
    tx: Buffers,
}

#[derive(Default)]
struct Rings {
    /// The next status entry.
    status: usize,
    /// The next entry to hand to the chip, and the oldest it has.
    rx_prod: usize,
    rx_next: usize,
    tx_prod: usize,
    tx_cons: usize,
}

impl Mdio for Msk {
    fn read(&self, reg: u8) -> u16 {
        self.regs.write16(GM_MDIO, (reg as u16) << 6 | GM_MDIO_READ);
        for _ in 0..1000 {
            justdrv::port::io_wait();
            if self.regs.read16(GM_MDIO) & GM_MDIO_VALID != 0 {
                return self.regs.read16(GM_MDIO_DATA);
            }
        }
        0xFFFF
    }

    fn write(&self, reg: u8, v: u16) {
        self.regs.write16(GM_MDIO_DATA, v);
        self.regs.write16(GM_MDIO, (reg as u16) << 6);
        for _ in 0..1000 {
            justdrv::port::io_wait();
            if self.regs.read16(GM_MDIO) & GM_MDIO_BUSY == 0 {
                return;
            }
        }
    }
}

impl Msk {
    /// The chips from the EC Ultra on, but for the FE: a newer PHY and
    /// more power states.
    fn newer(&self) -> bool {
        !matches!(self.chip, XL | EC | FE)
    }

    fn gigabit(&self) -> bool {
        !matches!(self.chip, FE | FE_P)
    }

    fn first_fe_p(&self) -> bool {
        self.chip == FE_P && self.revision == 0
    }

    /// Timer ticks in a microsecond.
    fn ticks(&self, us: u32) -> u32 {
        us * match self.chip {
            XL => 156,
            FE => 100,
            FE_P => 50,
            _ => 125,
        }
    }

    fn phys(&self, at: usize) -> u32 {
        (self.memory.phys() as usize + self.base + at) as u32
    }

    fn list(&self, at: usize, i: usize, value: u32, len: usize, control: u8, op: u8) {
        let at = self.base + at + i * 8;
        self.memory.write::<u32>(at, value);
        // The owner bit is in the upper half: last.
        fence(Ordering::SeqCst);
        self.memory.write::<u32>(at + 4, len as u32 | (control as u32) << 16 | (op as u32) << 24);
    }

    fn reset(&self) {
        let r = &self.regs;
        // The management processor would keep the MAC for itself.
        if matches!(self.chip, EX | SUPR) {
            r.write32(ASF_WATCHDOG, 0);
            r.write16(ASF, r.read16(ASF) & !ASF_CPU_BITS);
            r.write32(ASF_WATCHDOG, 0);
        } else {
            r.write8(ASF, ASF_RESET);
        }
        r.write16(CTST, CTST_ASF_OFF);
        r.write8(CTST, CTST_RESET);
        r.write8(CTST, CTST_RUN);

        r.write8(TEST, TEST_CONFIG_ON);
        r.write16(CONFIG_STATUS, r.read16(CONFIG_STATUS) | 0xF900);
        r.write8(CTST, CTST_MASTER_RUN);
        if self.pcie != 0 {
            r.write32(CONFIG_UNCORRECTABLE, u32::MAX);
        }
        self.power_up();
        r.write8(TEST, TEST_CONFIG_OFF);

        r.write8(LINK_CONTROL, 1);
        r.write8(LINK_CONTROL, 2);
        if matches!(self.chip, EX | SUPR) {
            r.write16(MAC_CONTROL, MAC_BYPASS);
        }
        if self.chip == SUPR && self.revision > 1 {
            r.write8(TEST, TEST_CONFIG_ON);
            r.write32(CONFIG_REG3, REG3_NO_MACSEC_CLOCK);
            r.write8(TEST, TEST_CONFIG_OFF);
        }
        if matches!(self.chip, OPT | PRM | OP_2) {
            self.optima();
        }

        r.write32(I2C_IRQ, 1);
        r.write8(TIMER, TIMER_STOP);
        r.write8(TIMER, TIMER_CLEAR);
        r.write32(POLLING, 1); // stopped
        r.write8(TIMESTAMP, TIMER_STOP);
        r.write8(TIMESTAMP, TIMER_CLEAR);
        r.write8(ARBITER, ARBITER_ON);
        r.write8(RAM_CONTROL, 2); // out of reset
        for i in 0..12 {
            r.write8(RAM_TIMEOUTS + i, 36);
        }
        // Errors of the bus are left to the system.
        r.write32(HWERR_MASK, 0);
        r.write32(IRQ_MASK, 0);
        r.read32(IRQ_MASK);
    }

    /// Needs the configuration space writable.
    fn power_up(&self) {
        let r = &self.regs;
        r.write8(POWER, POWER_VCC);
        r.write32(CLOCK_CONTROL, CLOCK_NO_DIVISION);
        // From the second XL on the bits mean the opposite.
        let late_xl = self.chip == XL && self.revision > 1;
        r.write8(CLOCK_GATE, if late_xl { 0x77 } else { 0 });
        if self.newer() {
            r.write32(CONFIG_REG3, 0);
            r.write32(CONFIG_REG4, r.read32(CONFIG_REG4) & 0xC000);
            r.write32(CONFIG_REG5, r.read32(CONFIG_REG5) & 0x1800_0000);
            r.write32(CONFIG_CFG1, 0);
            r.write16(CTST, CTST_WOL_ON);
            r.write32(GPIO, r.read32(GPIO) | GPIO_NO_STATUS_RACE);
            r.read32(GPIO);
        }
        r.write16(CTST, CTST_LED_ON);
        let mut reg1 = r.read32(CONFIG_REG1) & !(REG1_PHY_OFF | REG1_COMA);
        if late_xl {
            reg1 |= REG1_COMA;
        }
        r.write32(CONFIG_REG1, reg1);
        r.read32(CONFIG_REG1);
    }

    /// How long the Optimas wait for a link before their PHY sleeps, and
    /// what their first revisions got wrong.
    fn optima(&self) {
        let r = &self.regs;
        let first = self.chip == OPT && self.revision == 0;
        if first {
            // PHY register 0x80, bit 7: the PCI Express side stays awake.
            r.write32(PEX_PHY, 0x80 << 16 | 0x80);
            r.write32(PEX_PHY, PEX_PHY_ACCESS | 0x08 << 16);
        }
        r.write8(TEST, TEST_CONFIG_ON);
        // In tenths of a second, less one; bit 0 restarts the detector.
        r.write16(CONFIG_PSM4, if first { 10 } else { 3 } << 4 | 1);
        let before = r.read16(CONFIG_PSM3);
        if before & 3 != 0 && self.pcie != 0 {
            r.write16(CONFIG + self.pcie + 0x10, before);
        }
        if self.chip == PRM && self.revision == 2 {
            r.write16(PHY_CONTROL, r.read16(PHY_CONTROL) | PHY_IRQ_LOW);
            r.write16(CONFIG_LDO, r.read16(CONFIG_LDO) | 0x80);
        }
        r.write8(TEST, TEST_CONFIG_OFF);
        r.write32(PEX_PHY, PEX_PHY_ACCESS | 0x08 << 16);
    }

    fn start_status(&self) {
        let r = &self.regs;
        r.write32(ST_CONTROL, ST_RESET);
        r.write32(ST_CONTROL, ST_UNRESET);
        r.write32(ST_ADDR_LO, self.phys(STATUS_RING));
        r.write32(ST_ADDR_HI, 0);
        r.write16(ST_LAST, STATUSES as u16 - 1);
        r.write16(ST_TX_THRESHOLD, 10);
        r.write8(ST_FIFO_WATERMARK, 16);
        r.write8(ST_FIFO_IRQ_WATERMARK, if self.chip == XL && self.revision == 0 { 4 } else { 16 });
        r.write32(ST_TX_TIMER, self.ticks(1000));
        r.write32(ST_IRQ_TIMER, self.ticks(20));
        r.write32(ST_LEVEL_TIMER, self.ticks(100));
        r.write32(ST_CONTROL, ST_ON);
        for timer in [ST_TX_TIMER, ST_LEVEL_TIMER, ST_IRQ_TIMER] {
            r.write8(timer + 8, TIMER_START);
        }
    }

    fn start_phy(&self) -> bool {
        let r = &self.regs;
        r.write8(PHY_CONTROL, PHY_RESET);
        r.write8(PHY_CONTROL, PHY_UNRESET);
        r.write8(MAC_CONTROL, MAC_UNRESET);
        justdrv::sleep_ms(1);
        if !justdrv::wait_until(100, || !matches!(self.read(2), 0 | 0xFFFF)) {
            return false;
        }
        if !self.newer() && self.chip != XL {
            // Fewer pairs, slower: tried after three failures at gigabit.
            let v = self.read(PHY_EXTENDED) & !0x0F70;
            self.write(PHY_EXTENDED, v | 0x0070 | if self.chip == EC { 0x0500 } else { 0x0100 });
        }
        let mut v = self.read(PHY_SPECIFIC);
        if self.gigabit() {
            // No energy detection, crossed cables found out.
            v = v & !0x0300 | 0x0060;
            if self.chip != EC {
                v = v & !0x7000 | 0x2800;
            }
        } else {
            v |= 0x0030;
            if self.chip == FE_P {
                v = v & !0x4200 | 0x1000;
            }
            if self.first_fe_p() {
                self.write(PHY_FE_SPECIFIC2, self.read(PHY_FE_SPECIFIC2) | 1);
            }
        }
        self.write(PHY_SPECIFIC, v);
        // Analog corrections: page 255, value then register.
        let analog: &[(u16, u16)] = match self.chip {
            EC_U => &[(0xAA99, 0x2011), (0xA204, 0x2002)],
            UL_2 => &[(0xAA99, 0x2011)],
            OPT if self.revision == 0 => &[(0x2800, 0x2001)],
            _ => &[],
        };
        if !analog.is_empty() {
            self.write(PHY_PAGE, 255);
            for &(value, reg) in analog {
                self.write(24, value);
                self.write(23, reg);
            }
            self.write(PHY_PAGE, 0);
        }
        if self.first_fe_p() {
            self.write(29, 17);
            self.write(30, 0x3F60);
        }
        self.write(PHY_IRQ_MASK, 0);
        // The settings above are taken over by a reset, which keeps them.
        self.write(mii::BMCR, mii::BMCR_RESET | mii::BMCR_ANEG);
        justdrv::wait_until(500, || self.read(mii::BMCR) & mii::BMCR_RESET == 0)
    }

    fn start_mac(&self, mac: &[u8; 6]) {
        let r = &self.regs;
        r.read8(MAC_IRQ);
        r.write8(MAC_IRQ_MASK, MAC_IRQ_RX_OVERRUN | MAC_IRQ_TX_UNDERRUN);
        r.write16(GM_CONTROL, GM_NO_AUTO_SPEED | GM_NO_AUTO_DUPLEX | GM_NO_AUTO_PAUSE);
        r.write16(GM_TX_CONTROL, 4 << 10);
        r.write16(GM_TX_PAUSE_TIME, 0xFFFF);
        r.write16(GM_TX_PARAM, 3 << 14 | 0x0B << 9 | 0x1C << 4 | 4);
        r.write16(GM_SERIAL, self.serial(true));
        for i in 0..3 {
            let v = u16::from_le_bytes([mac[i * 2], mac[i * 2 + 1]]);
            r.write16(GM_ADDR1 + i as u16 * 4, v);
            r.write16(GM_ADDR2 + i as u16 * 4, v);
        }
        for i in 0..4 {
            r.write16(GM_HASH + i * 4, 0xFFFF); // every multicast
        }
        r.write16(GM_RX_CONTROL, GM_RX_FILTER_NO_CRC);
        for mask in [GM_TX_OVERFLOW_MASK, GM_RX_OVERFLOW_MASK, GM_BOTH_OVERFLOW_MASK] {
            r.write16(mask, 0);
        }

        r.write8(RX_FIFO, FIFO_RESET);
        r.write8(RX_FIFO, FIFO_UNRESET);
        r.write32(RX_FIFO, FIFO_ON | RX_FIFO_FLUSH | if matches!(self.chip, EX | FE_P) { RX_FIFO_OVERRUN_ON } else { 0 });
        // The XL flushes good frames too.
        r.write16(RX_FLUSH_MASK, if self.chip == XL { 0 } else { RX_BAD as u16 });
        // 64 bytes and one unit more, or pause frames get stuck.
        r.write16(RX_FLUSH_THRESHOLD, if self.first_fe_p() { 0x178 } else { 0x0B });
        r.write8(TX_FIFO, FIFO_RESET);
        r.write8(TX_FIFO, FIFO_UNRESET);
        r.write16(TX_FIFO, FIFO_ON as u16);
        if self.ram == 0 {
            // In units of 8 bytes.
            r.write16(RX_PAUSE_ON, if self.first_fe_p() { 1568 } else { 1024 } / 8);
            r.write16(RX_PAUSE_OFF, 768 / 8);
            r.write32(TX_FIFO, TX_FIFO_STORE_FORWARD);
        }
        if self.first_fe_p() {
            r.write16(TX_FIFO_DYNAMIC, r.read16(TX_FIFO_DYNAMIC) & !3);
        }
        r.write32(RX_FIFO, RX_FIFO_KEEP_VLAN);
        r.write32(TX_FIFO, TX_FIFO_NO_VLAN);
    }

    /// Between frames, and how long after a collision the line is ignored.
    fn serial(&self, gigabit: bool) -> u16 {
        let new_pause = if self.chip == EC_U && self.revision == 5 { GM_SERIAL_NEW_PAUSE } else { 0 };
        4 << 11 | 0x0200 | new_pause | if gigabit { 0x1E } else { 0x18 }
    }

    /// Shares the RAM buffer out: more than half to receiving.
    fn share_ram(&self) {
        if self.ram == 0 {
            return;
        }
        let r = &self.regs;
        let rx = if self.ram < 16 { self.ram / 2 } else { 8 + 2 * (self.ram - 16) / 3 };
        for (ram, start, size) in [(RX_RAM, 0, rx), (TX_RAM, rx, self.ram - rx)] {
            // In units of 8 bytes.
            let (start, size) = (start * 128, size * 128);
            r.write8(ram + RAM_CTRL, RAM_UNRESET);
            r.write32(ram + RAM_START, start);
            r.write32(ram + RAM_END, start + size - 1);
            r.write32(ram + RAM_WRITE, start);
            r.write32(ram + RAM_READ, start);
            if ram == RX_RAM {
                r.write32(ram + RAM_URGENT, size - size / 4);
                r.write32(ram + RAM_RELAXED, size / 2);
                r.write32(ram + RAM_PAUSE_ON, size.saturating_sub(1024));
                r.write32(ram + RAM_PAUSE_OFF, size / 4);
            } else {
                r.write8(ram + RAM_CTRL, RAM_STORE_FORWARD);
            }
            r.write8(ram + RAM_CTRL, RAM_ON);
            r.read8(ram + RAM_CTRL);
        }
        r.write8(TX_SYNC_RAM + RAM_CTRL, RAM_RESET);
    }

    fn start_queue(&self, queue: u16, list: usize) {
        let r = &self.regs;
        r.write32(queue + Q_CONTROL, Q_UNRESET);
        r.write32(queue + Q_CONTROL, Q_START);
        r.write32(queue + Q_CONTROL, Q_FIFO_ON);
        // Shorter bursts are faster on PCI Express.
        let watermark = if queue == RX_QUEUE && self.pcie != 0 { 0x80 } else { 0x600 };
        r.write16(queue + Q_WATERMARK, watermark);
        if queue == RX_QUEUE {
            r.write32(queue + Q_CONTROL, Q_NO_CHECKSUM_NO_HASH);
            if self.chip == EC_U && self.revision > 1 {
                r.write32(queue + Q_TEST, 1 << 24); // no RAM to read
            }
        } else {
            if self.chip == EC_U && self.revision == 1 {
                r.write16(queue + Q_ALMOST_EMPTY, 0x01A0);
            }
            if self.chip == EX && self.revision == 2 {
                r.write32(queue + Q_TEST, 1 << 31); // no checksums of its own
            }
        }
        r.write32(queue + P_CONTROL, P_RESET);
        r.write32(queue + P_CONTROL, P_UNRESET);
        r.write32(queue + P_ADDR_LO, self.phys(list));
        r.write32(queue + P_ADDR_HI, 0);
        r.write16(queue + P_LAST, LIST as u16 - 1);
        r.write32(queue + P_CONTROL, P_ON);
        r.read32(queue + P_CONTROL);
    }

    fn give_rx(&self, r: &mut Rings) {
        self.list(RX_LIST, r.rx_prod, self.rx.phys(r.rx_prod % BUFFERS) as u32, RX_SIZE, 0, OP_PACKET);
        r.rx_prod = (r.rx_prod + 1) % LIST;
    }

    fn post_rx(&self, r: &Rings) {
        fence(Ordering::SeqCst);
        self.regs.write16(RX_QUEUE + P_PUT, r.rx_prod as u16);
    }

    fn mac(&self) -> [u8; 6] {
        core::array::from_fn(|i| self.regs.read8(MAC_ADDR + i as u16))
    }
}

impl Chip for Msk {
    type Rings = Rings;

    fn name(&self) -> &str {
        match self.chip {
            XL => "Marvell Yukon 2 XL",
            EC_U => "Marvell Yukon 2 EC Ultra",
            EX => "Marvell Yukon 2 Extreme",
            EC => "Marvell Yukon 2 EC",
            FE => "Marvell Yukon 2 FE",
            FE_P => "Marvell Yukon 2 FE+",
            SUPR => "Marvell Yukon 2 Supreme",
            UL_2 => "Marvell Yukon 2 Ultra 2",
            OPT => "Marvell Yukon 2 Optima",
            PRM => "Marvell Yukon 2 Optima Prime",
            _ => "Marvell Yukon 2 Optima 2",
        }
    }

    /// The 88E8036 and 88E8053 lose message interrupts.
    fn msi(&self) -> bool {
        !matches!(self.product, 0x4351 | 0x4362)
    }

    fn start(&self, r: &mut Rings, mac: &[u8; 6]) -> Status {
        self.reset();
        self.memory.as_mut_slice()[self.base..][..RINGS].fill(0);
        *r = Rings::default();
        self.start_status();
        if !self.start_phy() {
            return E_TIMEOUT;
        }
        self.start_mac(mac);
        self.share_ram();
        self.start_queue(TX_QUEUE, TX_LIST);
        self.start_queue(RX_QUEUE, RX_LIST);

        // The upper half of every address to come.
        self.list(TX_LIST, 0, 0, 0, 0, OP_ADDR64);
        (r.tx_prod, r.tx_cons) = (1, 1);
        self.list(RX_LIST, 0, 0, 0, 0, OP_ADDR64);
        (r.rx_prod, r.rx_next) = (1, 1);
        for _ in 0..BUFFERS - 1 {
            self.give_rx(r);
        }
        self.regs.write16(RX_TRUNCATE_AT, ((RX_SIZE - 8) / 4) as u16);
        self.regs.write32(RX_FIFO, RX_FIFO_TRUNCATE);
        self.post_rx(r);
        if matches!(self.chip, EX | SUPR) {
            self.regs.write32(RX_FIFO, RX_FIFO_KEEP_NON_ASF);
        }
        mii::negotiate(self, self.gigabit(), true);
        OK
    }

    fn stop(&self, _: &mut Rings) {
        let r = &self.regs;
        r.write32(IRQ_MASK, 0);
        r.read32(IRQ_MASK);
        r.write8(MAC_CONTROL, MAC_PAUSE_OFF);
        r.write32(TX_QUEUE + Q_CONTROL, Q_STOP);
        r.read32(TX_QUEUE + Q_CONTROL);
        r.write8(TX_RAM + RAM_CTRL, RAM_RESET | RAM_OFF);
        r.write16(GM_CONTROL, r.read16(GM_CONTROL) & !(GM_RX_ON | GM_TX_ON));
        r.write8(PHY_CONTROL, PHY_RESET);
        r.write8(MAC_CONTROL, MAC_RESET);
        r.write8(RX_FIFO, FIFO_RESET);
        // The receive queue has no way to stop but running dry.
        r.write8(RX_RAM + RAM_CTRL, RAM_OFF);
        justdrv::wait_until(20, || r.read8(RX_QUEUE + Q_READ_SHADOW) == r.read8(RX_QUEUE + Q_READ_LEVEL));
        r.write32(RX_QUEUE + Q_CONTROL, Q_RESET);
        r.write32(RX_QUEUE + P_CONTROL, P_RESET);
        r.write8(ARBITER, ARBITER_OFF);
        r.write32(ARBITER_INTERVAL, 0);
        r.write32(ARBITER_LIMIT, 0);
        r.write32(TX_QUEUE + Q_CONTROL, Q_RESET);
        r.write32(TX_QUEUE + P_CONTROL, P_RESET);
        r.write8(TX_FIFO, FIFO_RESET);
        r.write32(ST_CONTROL, ST_RESET);
        r.write8(LINK_LED, LINK_LED_OFF);
        r.read32(CTST);
    }

    fn unmask(&self) {
        self.regs.write32(IRQ_MASK, CAUSES);
        self.regs.write32(IRQ_CONTROL, IRQ_LEAVE);
    }

    fn send(&self, r: &mut Rings, frame: &[u8]) -> Status {
        if (r.tx_prod + LIST - r.tx_cons) % LIST >= BUFFERS - 1 {
            return E_BUSY;
        }
        let i = r.tx_prod;
        let len = self.tx.put(i % BUFFERS, frame);
        self.list(TX_LIST, i, self.tx.phys(i % BUFFERS) as u32, len, END_OF_PACKET, OP_PACKET);
        r.tx_prod = (i + 1) % LIST;
        fence(Ordering::SeqCst);
        self.regs.write16(TX_QUEUE + P_PUT, r.tx_prod as u16);
        OK
    }

    fn service(&self, r: &mut Rings, rx: &mut dyn FnMut(&[u8])) -> bool {
        let regs = &self.regs;
        let cause = regs.read32(IRQ_ENTER);
        if cause == u32::MAX {
            return true; // the card is gone
        }
        if cause & IRQ_MAC != 0 {
            let mac = regs.read8(MAC_IRQ);
            if mac & MAC_IRQ_RX_OVERRUN != 0 {
                regs.write8(RX_FIFO, RX_FIFO_CLEAR_OVERRUN);
            }
            if mac & MAC_IRQ_TX_UNDERRUN != 0 {
                regs.write8(TX_FIFO, TX_FIFO_CLEAR_UNDERRUN);
            }
        }
        if cause & IRQ_STATUS != 0 {
            // First: what comes later raises it again.
            regs.write32(ST_CONTROL, ST_CLEAR_IRQ);
        }
        let mut received = false;
        for _ in 0..STATUSES {
            let at = self.base + STATUS_RING + r.status * 8;
            let what = self.memory.read::<u32>(at + 4);
            if what >> 31 == 0 {
                break;
            }
            fence(Ordering::SeqCst);
            let value = self.memory.read::<u32>(at);
            self.memory.write::<u32>(at + 4, 0);
            r.status = (r.status + 1) % STATUSES;
            match (what >> 24) as u8 & 0x7F {
                // The first port's.
                ST_RX if what >> 16 & 1 == 0 => {
                    let len = (what & 0xFFFF) as usize;
                    // The first FE+ makes up what it says of a frame when
                    // the lengths differ.
                    let made_up = self.first_fe_p() && len != (value >> 16 & 0x7FFF) as usize;
                    let good = value & (RX_OK | RX_BAD | RX_PAUSE) == RX_OK && len == (value >> 16 & 0x7FFF) as usize;
                    if (good || made_up) && len <= RX_SIZE {
                        rx(self.rx.get(r.rx_next % BUFFERS, len));
                    }
                    r.rx_next = (r.rx_next + 1) % LIST;
                    self.give_rx(r);
                    received = true;
                }
                ST_TX_INDEX => {
                    // Anything else would be an index from before a reset.
                    let done = (value & 0x0FFF) as usize;
                    if (done + LIST - r.tx_cons) % LIST <= (r.tx_prod + LIST - r.tx_cons) % LIST {
                        r.tx_cons = done % LIST;
                    }
                }
                _ => {}
            }
        }
        if received {
            self.post_rx(r);
        }
        regs.write32(IRQ_CONTROL, IRQ_LEAVE);
        cause & (IRQ_BAD_RX | IRQ_BAD_TX) == 0
    }

    fn oldest(&self, r: &Rings) -> Option<usize> {
        (r.tx_cons != r.tx_prod).then_some(r.tx_cons)
    }

    fn link(&self) -> Option<Link> {
        mii::link(self, self.gigabit())
    }

    fn set_link(&self, link: Option<Link>) {
        let r = &self.regs;
        let mut v = GM_NO_AUTO_SPEED | GM_NO_AUTO_DUPLEX | GM_NO_AUTO_PAUSE;
        let Some(l) = link else {
            r.write16(GM_CONTROL, v);
            r.write8(LINK_LED, LINK_LED_OFF);
            return;
        };
        v |= match l.mbps {
            1000 => GM_1000,
            100 => GM_100,
            _ => 0,
        };
        for (on, bit) in [(l.full_duplex, GM_FULL_DUPLEX), (!l.tx_pause, GM_NO_TX_PAUSE), (!l.rx_pause, GM_NO_RX_PAUSE)] {
            if on {
                v |= bit;
            }
        }
        r.write16(GM_CONTROL, v);
        r.write8(MAC_CONTROL, if l.tx_pause { MAC_PAUSE_ON } else { MAC_PAUSE_OFF });
        r.write16(GM_SERIAL, self.serial(l.mbps == 1000));
        r.write16(GM_CONTROL, v | GM_RX_ON | GM_TX_ON);
        // Read back, or the first frames may be lost.
        r.read16(GM_CONTROL);
        r.write8(LINK_LED, LINK_LED_ON);
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    let Some(regs) = Regs::find(dev, true, 0x4000) else { return E_NODEV };
    // A chip still in reset says nothing of itself.
    regs.write8(CTST, CTST_RUN);
    let chip = regs.read8(CHIP_ID);
    let revision = regs.read8(REVISION) >> 4;
    if !(XL..=OP_2).contains(&chip) || chip == 0xBB || (chip == EC && revision == 0) {
        justdrv::warn!("Marvell chip {chip:#x} revision {revision}: not one this driver knows");
        return E_NODEV;
    }
    if matches!(regs.read8(MEDIUM), b'L' | b'S' | b'P') {
        justdrv::warn!("Marvell Yukon 2 with an optical port: only copper is supported");
        return E_NODEV;
    }
    // The second half may be there but switched off.
    if regs.read8(RESOURCES) & 3 == 3 && regs.read8(CLOCK_GATE) & 0x80 == 0 {
        justdrv::warn!("Marvell Yukon 2 with two ports: only the first is used");
    }
    // Over by a page: the memory is aligned to one, the status ring wants two.
    let Some(memory) = Dma::new(RINGS + 0x1000) else { return E_NOMEM };
    let (Some(rx), Some(tx)) = (Buffers::new(BUFFERS), Buffers::new(BUFFERS)) else { return E_NOMEM };
    let chip = Msk {
        pcie: Pci(dev.id).find_capability(0x10, 0).unwrap_or(0),
        product: dev.device,
        chip,
        revision,
        ram: regs.read8(RAM_SIZE) as u32 * 4,
        base: (memory.phys() & 0x1000) as usize,
        memory,
        regs,
        rx,
        tx,
    };
    let mac = chip.mac();
    justnic::register(dev, chip, Rings::default(), mac)
}
