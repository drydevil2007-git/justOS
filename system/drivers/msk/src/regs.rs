//! Registers of the Yukon 2, those the driver uses. The names are ours, the
//! facts from OpenBSD's if_skreg.h and Linux's sky2.h.

#![allow(clippy::identity_op)]

// The whole chip.
pub const POWER: u16 = 0x0007;
/// Vaux and VCC enabled, running from VCC.
pub const POWER_VCC: u8 = 0xA6;
pub const CTST: u16 = 0x0004;
pub const CTST_RESET: u8 = 0x01;
pub const CTST_RUN: u8 = 0x02;
pub const CTST_MASTER_RUN: u8 = 0x08;
pub const CTST_LED_ON: u16 = 0x0200;
pub const CTST_ASF_OFF: u16 = 0x1000;
pub const CTST_WOL_ON: u16 = 0x8000;
pub const IRQ_MASK: u16 = 0x000C;
pub const HWERR_MASK: u16 = 0x0014;
/// Reading the causes here holds the interrupt until `IRQ_CONTROL` is
/// written.
pub const IRQ_ENTER: u16 = 0x001C;
pub const IRQ_CONTROL: u16 = 0x002C;
pub const IRQ_LEAVE: u32 = 2;
pub const IRQ_STATUS: u32 = 1 << 30;
pub const IRQ_MAC: u32 = 1 << 3;
/// The chip found a bad descriptor.
pub const IRQ_BAD_RX: u32 = 1 << 2;
pub const IRQ_BAD_TX: u32 = 1 << 0;
pub const MAC_ADDR: u16 = 0x0100;
pub const MEDIUM: u16 = 0x0119;
pub const REVISION: u16 = 0x011A;
pub const CHIP_ID: u16 = 0x011B;
/// The RAM buffer, in units of 4 KiB.
pub const RAM_SIZE: u16 = 0x011C;
pub const CLOCK_GATE: u16 = 0x011D;
pub const RESOURCES: u16 = 0x011E;
pub const CLOCK_CONTROL: u16 = 0x0120;
pub const CLOCK_NO_DIVISION: u32 = 1;
pub const TIMER: u16 = 0x0138;
pub const TEST: u16 = 0x0158;
pub const TEST_CONFIG_ON: u8 = 2;
pub const TEST_CONFIG_OFF: u8 = 1;
pub const GPIO: u16 = 0x015C;
pub const GPIO_NO_STATUS_RACE: u32 = 0x2000;
pub const I2C_IRQ: u16 = 0x0168;
pub const PEX_PHY: u16 = 0x0170;
pub const PEX_PHY_ACCESS: u32 = 1 << 30;
/// Twelve timeouts, a byte each, then the control.
pub const RAM_TIMEOUTS: u16 = 0x0190;
pub const RAM_CONTROL: u16 = 0x01A0;
pub const POLLING: u16 = 0x0E08;
pub const TIMESTAMP: u16 = 0x0E18;
pub const ASF_WATCHDOG: u16 = 0x0E48;
pub const ASF: u16 = 0x0E68;
pub const ASF_RESET: u8 = 8;
/// On the Extreme and the Supreme that is the ASF processor: its reset,
/// state and clock divider.
pub const ASF_CPU_BITS: u16 = 0x031B;

// Timers.
pub const TIMER_START: u8 = 4;
pub const TIMER_STOP: u8 = 2;
pub const TIMER_CLEAR: u8 = 1;

// PCI configuration, seen from the memory window.
pub const CONFIG: u16 = 0x1C00;
pub const CONFIG_STATUS: u16 = CONFIG + 0x06;
pub const CONFIG_REG1: u16 = CONFIG + 0x40;
pub const REG1_PHY_OFF: u32 = 0x0400_0000;
pub const REG1_COMA: u32 = 0x1000_0000;
pub const CONFIG_REG3: u16 = CONFIG + 0x80;
pub const REG3_NO_MACSEC_CLOCK: u32 = 1 << 17;
pub const CONFIG_REG4: u16 = CONFIG + 0x84;
pub const CONFIG_REG5: u16 = CONFIG + 0x88;
pub const CONFIG_CFG1: u16 = CONFIG + 0x94;
pub const CONFIG_LDO: u16 = CONFIG + 0xBC;
pub const CONFIG_UNCORRECTABLE: u16 = CONFIG + 0x104;
pub const CONFIG_PSM3: u16 = CONFIG + 0x164;
pub const CONFIG_PSM4: u16 = CONFIG + 0x168;

// The transmit arbiter.
pub const ARBITER_INTERVAL: u16 = 0x0200;
pub const ARBITER_LIMIT: u16 = 0x0208;
pub const ARBITER: u16 = 0x0210;
pub const ARBITER_ON: u8 = 0x02;
/// No forced sync, no allocation, no rate control.
pub const ARBITER_OFF: u8 = 0x54;

// The queues, each with a prefetch unit reading its list.
pub const RX_QUEUE: u16 = 0x0400;
pub const TX_QUEUE: u16 = 0x0680;
pub const Q_CONTROL: u16 = 0x34;
pub const Q_TEST: u16 = 0x38;
pub const Q_WATERMARK: u16 = 0x40;
pub const Q_ALMOST_EMPTY: u16 = 0x42;
pub const Q_READ_SHADOW: u16 = 0x46;
pub const Q_READ_LEVEL: u16 = 0x4A;
pub const Q_UNRESET: u32 = 0x0016;
pub const Q_RESET: u32 = 0x0011;
pub const Q_START: u32 = 0x0D28;
pub const Q_FIFO_ON: u32 = 0x0080;
pub const Q_STOP: u32 = 0x0200;
pub const Q_NO_CHECKSUM_NO_HASH: u32 = 0x5000;
pub const P_CONTROL: u16 = 0x50;
pub const P_LAST: u16 = 0x54;
pub const P_ADDR_LO: u16 = 0x58;
pub const P_ADDR_HI: u16 = 0x5C;
pub const P_PUT: u16 = 0x64;
pub const P_RESET: u32 = 1;
pub const P_UNRESET: u32 = 2;
pub const P_ON: u32 = 8;

// The RAM buffer, a piece for each queue.
pub const RX_RAM: u16 = 0x0800;
pub const TX_SYNC_RAM: u16 = 0x0A00;
pub const TX_RAM: u16 = 0x0A80;
pub const RAM_START: u16 = 0x00;
pub const RAM_END: u16 = 0x04;
pub const RAM_WRITE: u16 = 0x08;
pub const RAM_READ: u16 = 0x0C;
pub const RAM_PAUSE_ON: u16 = 0x10;
pub const RAM_PAUSE_OFF: u16 = 0x14;
pub const RAM_URGENT: u16 = 0x18;
pub const RAM_RELAXED: u16 = 0x1C;
pub const RAM_CTRL: u16 = 0x28;
pub const RAM_RESET: u8 = 0x01;
pub const RAM_UNRESET: u8 = 0x02;
pub const RAM_OFF: u8 = 0x04;
pub const RAM_ON: u8 = 0x08;
pub const RAM_STORE_FORWARD: u8 = 0x20;

// The MAC's FIFOs.
pub const RX_FIFO: u16 = 0x0C48;
pub const RX_FLUSH_MASK: u16 = 0x0C4C;
pub const RX_FLUSH_THRESHOLD: u16 = 0x0C50;
pub const RX_TRUNCATE_AT: u16 = 0x0C54;
pub const RX_PAUSE_ON: u16 = 0x0C58;
pub const RX_PAUSE_OFF: u16 = 0x0C5A;
pub const TX_FIFO_DYNAMIC: u16 = 0x0D40;
pub const TX_FIFO: u16 = 0x0D48;
pub const FIFO_RESET: u8 = 0x01;
pub const FIFO_UNRESET: u8 = 0x02;
pub const FIFO_ON: u32 = 0x08;
pub const RX_FIFO_CLEAR_OVERRUN: u8 = 0x20;
pub const RX_FIFO_FLUSH: u32 = 0x80;
pub const RX_FIFO_OVERRUN_ON: u32 = 1 << 19;
pub const RX_FIFO_KEEP_NON_ASF: u32 = 1 << 22;
pub const RX_FIFO_KEEP_VLAN: u32 = 1 << 24;
pub const RX_FIFO_TRUNCATE: u32 = 1 << 27;
pub const TX_FIFO_CLEAR_UNDERRUN: u8 = 0x40;
pub const TX_FIFO_NO_VLAN: u32 = 1 << 24;
pub const TX_FIFO_STORE_FORWARD: u32 = 1 << 30;

// The status ring.
pub const ST_CONTROL: u16 = 0x0E80;
pub const ST_RESET: u32 = 0x01;
pub const ST_UNRESET: u32 = 0x02;
pub const ST_ON: u32 = 0x08;
pub const ST_CLEAR_IRQ: u32 = 0x10;
pub const ST_LAST: u16 = 0x0E84;
pub const ST_ADDR_LO: u16 = 0x0E88;
pub const ST_ADDR_HI: u16 = 0x0E8C;
pub const ST_TX_THRESHOLD: u16 = 0x0E98;
pub const ST_FIFO_WATERMARK: u16 = 0x0EAC;
pub const ST_FIFO_IRQ_WATERMARK: u16 = 0x0EAD;
/// Three timers: the first value, and the control 8 bytes on.
pub const ST_LEVEL_TIMER: u16 = 0x0EB0;
pub const ST_TX_TIMER: u16 = 0x0EC0;
pub const ST_IRQ_TIMER: u16 = 0x0ED0;

// The MAC's and the PHY's surroundings.
pub const MAC_CONTROL: u16 = 0x0F00;
pub const MAC_RESET: u8 = 0x01;
pub const MAC_UNRESET: u8 = 0x02;
pub const MAC_PAUSE_OFF: u8 = 0x04;
pub const MAC_PAUSE_ON: u8 = 0x08;
/// The MACsec blocks and the retransmit FIFO are passed by.
pub const MAC_BYPASS: u16 = 0x2A00;
pub const PHY_CONTROL: u16 = 0x0F04;
pub const PHY_RESET: u8 = 0x01;
pub const PHY_UNRESET: u8 = 0x02;
pub const PHY_IRQ_LOW: u16 = 1 << 13;
pub const MAC_IRQ: u16 = 0x0F08;
pub const MAC_IRQ_MASK: u16 = 0x0F0C;
pub const MAC_IRQ_RX_OVERRUN: u8 = 0x02;
pub const MAC_IRQ_TX_UNDERRUN: u8 = 0x08;
pub const LINK_CONTROL: u16 = 0x0F10;
pub const LINK_LED: u16 = 0x0C3C;
/// Lit, not blinking, not following the sync.
pub const LINK_LED_ON: u8 = 0x16;
pub const LINK_LED_OFF: u8 = 0x01;

// The MAC itself: 16 bits each.
pub const GM_CONTROL: u16 = 0x2804;
pub const GM_NO_AUTO_SPEED: u16 = 0x0001;
pub const GM_NO_AUTO_PAUSE: u16 = 0x0002;
pub const GM_NO_AUTO_DUPLEX: u16 = 0x0004;
pub const GM_100: u16 = 0x0008;
pub const GM_NO_RX_PAUSE: u16 = 0x0010;
pub const GM_FULL_DUPLEX: u16 = 0x0020;
pub const GM_1000: u16 = 0x0080;
pub const GM_RX_ON: u16 = 0x0800;
pub const GM_TX_ON: u16 = 0x1000;
pub const GM_NO_TX_PAUSE: u16 = 0x2000;
pub const GM_TX_CONTROL: u16 = 0x2808;
pub const GM_RX_CONTROL: u16 = 0x280C;
/// Our address, the hashed multicasts, no CRC in memory.
pub const GM_RX_FILTER_NO_CRC: u16 = 0xE000;
pub const GM_TX_PAUSE_TIME: u16 = 0x2810;
pub const GM_TX_PARAM: u16 = 0x2814;
pub const GM_SERIAL: u16 = 0x2818;
pub const GM_SERIAL_NEW_PAUSE: u16 = 0x0040;
pub const GM_ADDR1: u16 = 0x281C;
pub const GM_ADDR2: u16 = 0x2828;
pub const GM_HASH: u16 = 0x2834;
pub const GM_TX_OVERFLOW_MASK: u16 = 0x2850;
pub const GM_RX_OVERFLOW_MASK: u16 = 0x2854;
pub const GM_BOTH_OVERFLOW_MASK: u16 = 0x2858;
pub const GM_MDIO: u16 = 0x2880;
pub const GM_MDIO_BUSY: u16 = 0x08;
pub const GM_MDIO_VALID: u16 = 0x10;
pub const GM_MDIO_READ: u16 = 0x20;
pub const GM_MDIO_DATA: u16 = 0x2884;

// Marvell's own registers in the PHY.
pub const PHY_SPECIFIC: u8 = 16;
pub const PHY_IRQ_MASK: u8 = 18;
pub const PHY_EXTENDED: u8 = 20;
pub const PHY_PAGE: u8 = 22;
pub const PHY_FE_SPECIFIC2: u8 = 28;

// List entries: address or length, then what it is.
pub const OP_ADDR64: u8 = 0xA1;
pub const OP_PACKET: u8 = 0xC1;
pub const END_OF_PACKET: u8 = 0x80;
/// In the status ring, without the owner bit.
pub const ST_RX: u8 = 0x60;
pub const ST_TX_INDEX: u8 = 0x68;

// How a frame arrived.
pub const RX_OK: u32 = 0x0100;
/// Overrun, CRC, fragment, too long, MII, bad pause, too short, jabber.
pub const RX_BAD: u32 = 0x187B;
/// A pause frame, for the MAC only.
pub const RX_PAUSE: u32 = 0x0080;
