//! Realtek PCIe card readers (RTS5209, RTS5227/522A, RTS5229, RTS5249,
//! RTS524A, RTS525A, RTS5260, RTS5261, RTS5228, RTS5264, RTL8411, RTL8411B,
//! RTL8402): SD, SDHC/SDXC and
//! MMC cards.
//!
//! These readers do not follow the SD Host Controller standard. The driver
//! talks to their internal registers through a command buffer: a list of
//! register reads, writes and checks that the chip runs on its own, writing
//! what it read back into the same buffer. The card's commands, the bus
//! clock (a spread-spectrum PLL) and the card power all go through those
//! registers; data moves by DMA through a 64 KiB bounce buffer. Nothing
//! interrupts: the driver polls the chip's status register, as `sdhci`
//! does. A thread per reader watches for cards; a card is identified,
//! switched to a 4-bit bus at 25 MHz and given to the kernel as a disk of
//! its own device (bus `BUS_SD`).
//!
//! Written from the register descriptions in Linux's rtsx_pci driver;
//! not yet tried on a real reader.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use justdrv::{
    BlockDesc, DeviceInfo, Mmio, Mutex, Pci, Status, BLOCK_READONLY, BLOCK_REMOVABLE, BUS_SD, DEVICE_OWNED, E_GONE, E_IO, E_NODEV,
    E_TIMEOUT, OK, RES_MEMORY,
};

justdrv::driver! {
    name: "rtsx",
    version: "1.1.0",
    probe: probe,
}

// Registers in the PCI BAR.
const HCBAR: usize = 0x00; // command buffer address
const HCBCTLR: usize = 0x04; // command buffer control
const HDBAR: usize = 0x08; // scatter-gather table address
const HDBCTLR: usize = 0x0C; // DMA control
const HAIMR: usize = 0x10; // single internal register access
const BIPR: usize = 0x14; // status
const BIER: usize = 0x18; // status enable

const TRANS_OK: u32 = 1 << 29;
const TRANS_FAIL: u32 = 1 << 28;
const DATA_DONE: u32 = 1 << 30;
const SD_WRITE_PROTECT: u32 = 1 << 19;
const SD_EXIST: u32 = 1 << 16;

const READ_REG: u8 = 0;
const WRITE_REG: u8 = 1;
const CHECK_REG: u8 = 2;

// Internal registers.
const FPDCTL: u16 = 0xFC00;
const CLK_CTL: u16 = 0xFC02;
const CLK_DIV: u16 = 0xFC03;
const SSC_DIV_N_0: u16 = 0xFC0F;
const SSC_CTL1: u16 = 0xFC11;
const SSC_CTL2: u16 = 0xFC12;
const RCCTL: u16 = 0xFC14;
const OLT_LED_CTL: u16 = 0xFC1E;
const LDO_CTL: u16 = 0xFC1E; // the same register on the RTL8411 family
const GPIO_CTL: u16 = 0xFC1F;
const CARD_CLK_SOURCE: u16 = 0xFC2E;
const CARD_PWR_CTL: u16 = 0xFD50;
const CARD_SHARE_MODE: u16 = 0xFD52;
const CARD_DRIVE_SEL: u16 = 0xFD53;
const RTL8411B_PACKAGE_MODE: u16 = 0xFD51;
const CARD_STOP: u16 = 0xFD54;
const CARD_OE: u16 = 0xFD55;
const CARD_GPIO: u16 = 0xFD58;
const CARD_DATA_SOURCE: u16 = 0xFD5B;
const CARD_SELECT: u16 = 0xFD5C;
const SD30_DRIVE_SEL: u16 = 0xFD5E;
const CARD_PULL_CTL1: u16 = 0xFD60;
const CARD_CLK_EN: u16 = 0xFD69;
const REG_PRE_RW_MODE: u16 = 0xFD70;
const REG_CRC_DUMMY_0: u16 = 0xFD71;
const CD_PAD_CTL: u16 = 0xFD73;
const SD_CFG1: u16 = 0xFDA0;
const SD_CFG2: u16 = 0xFDA1;
const SD_CFG3: u16 = 0xFDA2;
const SD_STAT1: u16 = 0xFDA3;
const SD_BUS_STAT: u16 = 0xFDA5;
const SD_PAD_CTL: u16 = 0xFDA6;
const SD_SAMPLE_POINT_CTL: u16 = 0xFDA7;
const SD_PUSH_POINT_CTL: u16 = 0xFDA8;
const SD_CMD0: u16 = 0xFDA9;
const SD_BYTE_CNT_L: u16 = 0xFDAF;
const SD_BLOCK_CNT_L: u16 = 0xFDB1;
const SD_TRANSFER: u16 = 0xFDB3;
const REG_SD_STOP_SDCLK_CFG: u16 = 0xFDB8;
const PPBUF_BASE2: u16 = 0xFA00;
const IRQSTAT0: u16 = 0xFE21;
const DMATC0: u16 = 0xFE28;
const DMACTL: u16 = 0xFE2C;
const RBCTL: u16 = 0xFE34;
const ASPM_FORCE_CTL: u16 = 0xFE57;
const PM_CLK_FORCE_CTL: u16 = 0xFE58;
const FUNC_FORCE_CTL: u16 = 0xFE59;
const CHANGE_LINK_STATE: u16 = 0xFE5B;
const PERST_GLITCH_WIDTH: u16 = 0xFE5C;
const HOST_SLEEP_STATE: u16 = 0xFE60;
const NFTS_TX_CTRL: u16 = 0xFE72;
const PWR_GATE_CTRL: u16 = 0xFE75;
const LDO_PWR_SEL: u16 = 0xFE78;
const DUMMY_REG_RESET_0: u16 = 0xFE90;
const PETXCFG: u16 = 0xFF03;
const PM_CTRL3: u16 = 0xFF46;
const RTS5261_FW_CFG1: u16 = 0xFF55;
const RTS5261_REG_FPDCTL: u16 = 0xFF60;
const LDO_POW_CTL: u16 = 0xFF70; // LDO1233318_POW_CTL on 5228/5261/5264
const LDO_CONFIG2: u16 = 0xFF71;
const LDO_VCC_CFG0: u16 = 0xFF72;
const LDO_VCC_CFG1: u16 = 0xFF73; // LDO1_CFG1 on 5228/5261/5264
const RTS524A_PM_CTRL3: u16 = 0xFF7E;

const SD_TRANSFER_START: u8 = 0x80;
const SD_TRANSFER_END: u8 = 0x40;
const SD_STAT_IDLE: u8 = 0x20;
const SD_TRANSFER_ERR: u8 = 0x10;
const SD_TM_CMD_RSP: u8 = 0x08;
const SD_TM_AUTO_READ_2: u8 = 0x0E;
const SD_TM_AUTO_WRITE_3: u8 = 0x01;
const DMA_DONE_INT: u8 = 0x80;

const SECTOR: usize = 512;
/// Sectors per DMA transfer: the bounce buffer.
const DMA_SECTORS: u32 = 128;
const DMA_SIZE: usize = DMA_SECTORS as usize * SECTOR;
/// The command buffer (1 KiB, 256 commands) and after it the
/// scatter-gather table, in one page.
const CMD_MAX: usize = 256;
const SG_OFFSET: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chip {
    R5209,
    R5229,
    R5227,
    R522A,
    R5249,
    R524A,
    R525A,
    R5260,
    R5261,
    R5228,
    R5264,
    /// RTL8411 (and RTL8411B, RTL8402): readers of SD and Memory Stick,
    /// powered by a stepped switch and an LDO.
    R8411,
    R8411B,
    R8402,
}

impl Chip {
    fn from_id(device: u16) -> Option<Chip> {
        Some(match device {
            0x5209 => Chip::R5209,
            0x5229 => Chip::R5229,
            0x5227 => Chip::R5227,
            0x522A => Chip::R522A,
            0x5249 => Chip::R5249,
            0x524A => Chip::R524A,
            0x525A => Chip::R525A,
            0x5260 => Chip::R5260,
            0x5261 => Chip::R5261,
            0x5228 => Chip::R5228,
            0x5264 => Chip::R5264,
            0x5289 => Chip::R8411,
            0x5287 => Chip::R8411B,
            0x5286 => Chip::R8402,
            _ => return None,
        })
    }

    /// The newer readers: another PLL formula and the card powered by LDOs.
    fn newer(self) -> bool {
        matches!(self, Chip::R5261 | Chip::R5228 | Chip::R5264)
    }

    fn family_8411(self) -> bool {
        matches!(self, Chip::R8411 | Chip::R8411B | Chip::R8402)
    }

    fn family_5249(self) -> bool {
        matches!(self, Chip::R5249 | Chip::R524A | Chip::R525A)
    }

    /// Their power-management registers moved (ASPM set by register).
    fn moved_pm(self) -> bool {
        matches!(self, Chip::R522A | Chip::R524A | Chip::R525A)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Resp {
    None,
    R1,
    R1b,
    R2,
    R3,
}

impl Resp {
    /// SD_CFG2: response length and the checks.
    fn cfg2(self) -> u8 {
        match self {
            Resp::None => 0x04,
            Resp::R1 => 0x01,
            Resp::R1b => 0x09,
            Resp::R2 => 0x02,
            Resp::R3 => 0x05,
        }
    }
}

/// What a command needs while the chip is busy; under the host's lock.
struct Io {
    /// The command buffer and the scatter-gather table.
    cmd: justdrv::Dma,
    /// The bounce buffer.
    data: justdrv::Dma,
    list: Vec<u32>,
    /// The PLL frequency set (MHz), 0 for none.
    clock: u32,
    /// The card's address, for CMD13.
    rca: u32,
}

struct Host {
    regs: Mmio,
    chip: Chip,
    /// RTS5229 revision C has other pull-up tables.
    rev_c: AtomicBool,
    /// The RTL8411B in its 48-pin package has fewer pull registers.
    qfn48: AtomicBool,
    io: Mutex<Io>,
    /// "00:1c.0"
    name: String,
    parent: u32,
    paused: AtomicBool,
    card: AtomicPtr<Card>,
}

struct Card {
    host: &'static Host,
    block_addressing: bool,
    cid: u128,
    gone: AtomicBool,
}

impl Io {
    fn add(&mut self, kind: u8, reg: u16, mask: u8, data: u8) {
        if self.list.len() < CMD_MAX {
            self.list.push((kind as u32 & 3) << 30 | (reg as u32 & 0x3FFF) << 16 | (mask as u32) << 8 | data as u32);
        }
    }

    fn write(&mut self, reg: u16, mask: u8, data: u8) {
        self.add(WRITE_REG, reg, mask, data);
    }

    fn write_be32(&mut self, reg: u16, v: u32) {
        for (i, b) in v.to_be_bytes().into_iter().enumerate() {
            self.write(reg + i as u16, 0xFF, b);
        }
    }

    /// The bytes read back by READ_REG and CHECK_REG, in order.
    fn results(&self) -> &[u8] {
        &self.cmd.as_slice()[..CMD_MAX]
    }
}

impl Host {
    fn write_reg(&self, reg: u16, mask: u8, data: u8) -> Result<(), Status> {
        let v = 1 << 31 | 1 << 30 | (reg as u32 & 0x3FFF) << 16 | (mask as u32) << 8 | data as u32;
        self.regs.write32(HAIMR, v);
        for _ in 0..100_000 {
            if self.regs.read32(HAIMR) & (1 << 31) == 0 {
                return Ok(());
            }
        }
        Err(E_TIMEOUT)
    }

    fn read_reg(&self, reg: u16) -> Result<u8, Status> {
        self.regs.write32(HAIMR, 1 << 31 | (reg as u32 & 0x3FFF) << 16);
        for _ in 0..100_000 {
            let v = self.regs.read32(HAIMR);
            if v & (1 << 31) == 0 {
                return Ok(v as u8);
            }
        }
        Err(E_TIMEOUT)
    }

    /// Several register writes, ignoring failures (as Linux does for its
    /// initialisation).
    fn writes(&self, list: &[(u16, u8, u8)]) {
        for &(reg, mask, data) in list {
            let _ = self.write_reg(reg, mask, data);
        }
    }

    fn stop(&self) {
        self.regs.write32(HCBCTLR, 1 << 28);
        self.regs.write32(HDBCTLR, 1 << 28);
        let _ = self.write_reg(DMACTL, 0x80, 0x80);
        let _ = self.write_reg(RBCTL, 0x80, 0x80);
    }

    fn clear_status(&self) {
        let v = self.regs.read32(BIPR);
        self.regs.write32(BIPR, v);
    }

    /// Starts the command buffer filled since the last send.
    fn kick(&self, io: &mut Io) {
        let n = io.list.len();
        let buf = io.cmd.as_mut_slice();
        for (i, c) in io.list.iter().enumerate() {
            buf[i * 4..i * 4 + 4].copy_from_slice(&c.to_le_bytes());
        }
        io.list.clear();
        self.regs.write32(HCBAR, io.cmd.phys() as u32);
        // Start, with hardware auto response.
        self.regs.write32(HCBCTLR, 1 << 31 | 1 << 30 | (n * 4) as u32 & 0x00FF_FFFF);
    }

    /// Waits for the chip to say it finished (or failed).
    fn wait_done(&self, timeout_ms: u64) -> Result<(), Status> {
        let start = justdrv::time_ms();
        loop {
            let v = self.regs.read32(BIPR);
            if v == 0xFFFF_FFFF {
                return Err(E_GONE);
            }
            if v & TRANS_FAIL != 0 {
                self.regs.write32(BIPR, v);
                self.stop();
                return Err(E_IO);
            }
            if v & TRANS_OK != 0 {
                self.regs.write32(BIPR, v);
                return Ok(());
            }
            let spent = justdrv::time_ms() - start;
            if spent > timeout_ms {
                self.stop();
                return Err(E_TIMEOUT);
            }
            if spent > 2 {
                justdrv::sleep_ms(1);
            }
        }
    }

    fn send(&self, io: &mut Io, timeout_ms: u64) -> Result<(), Status> {
        self.clear_status();
        self.kick(io);
        self.wait_done(timeout_ms)
    }

    // ---- clock ----

    /// Sets the card clock: the PLL runs at twice the card clock (the
    /// "double clock" of the SD 2.0 timings); below 1 MHz the card clock is
    /// the PLL divided by 128 (256 on the RTS5261).
    fn set_clock(&self, io: &mut Io, khz: u32) -> Result<(), Status> {
        let initial = khz <= 1000;
        let (divider, clk) = match (initial, self.chip) {
            (true, Chip::R5261) => (0xC0, 60),
            (true, _) => (0x80, 30),
            (false, _) => (0x00, khz / 1000 * 2),
        };
        self.write_reg(SD_CFG1, 0xC0, divider)?;
        if clk == io.clock {
            return Ok(());
        }
        let mcu_cnt = (125 / clk + 3).min(15) as u8;
        let mut div = 1u8; // CLK_DIV_1
        let n = if self.chip.newer() {
            let mut n = clk as i32 - 4;
            if clk <= 4 || n > 396 {
                return Err(E_IO);
            }
            while n < 80 - 4 && div < 4 {
                n = (n + 4) * 2 - 4;
                div += 1;
            }
            (n / 2 - 1) as u8
        } else {
            let mut n = clk as i32 - 2;
            if clk <= 2 || n > 208 {
                return Err(E_IO);
            }
            while n < 80 && div < 4 {
                n = (n + 2) * 2 - 2;
                div += 1;
            }
            n as u8
        };
        // Spread spectrum 500 kHz deep (512K on the newer chips), one step
        // less for the double clock, less again for each divider step.
        let mut depth: u8 = if self.chip.newer() { 0x05 } else { 0x04 };
        if initial {
            // No double clock in the initial mode.
        } else if depth > 1 {
            depth -= 1;
        }
        if div > 1 {
            let sub = div - 1;
            depth = if depth > sub { depth - sub } else { 1 };
        }
        io.write(CLK_CTL, 0x01, 0x01);
        io.write(CLK_DIV, 0xFF, div << 4 | mcu_cnt);
        io.write(SSC_CTL1, 0x80, 0);
        io.write(SSC_CTL2, 0x07, depth);
        io.write(SSC_DIV_N_0, 0xFF, n);
        io.write(SSC_CTL1, 0x80, 0x80);
        self.send(io, 2000)?;
        justdrv::sleep_ms(1);
        self.write_reg(CLK_CTL, 0x01, 0)?;
        io.clock = clk;
        Ok(())
    }

    // ---- start-up ----

    /// The chip's set-up, after power-on and after sleep.
    fn init_hw(&self, io: &mut Io) -> Result<(), Status> {
        let chip = self.chip;
        if chip == Chip::R5228 {
            let _ = self.write_reg(LDO_VCC_CFG1, 0xC0, 0x80);
        }
        self.regs.write32(HCBAR, io.cmd.phys() as u32);
        // Status bits latched for the driver; the interrupt itself is off
        // in the PCI command register.
        self.regs.write32(BIER, TRANS_OK | TRANS_FAIL | DATA_DONE);
        // Power on the PLL.
        if matches!(chip, Chip::R5261 | Chip::R5264) {
            self.write_reg(RTS5261_FW_CFG1, 0x02, 0)?;
            self.write_reg(RTS5261_REG_FPDCTL, 0x01, 0)?;
        } else {
            self.write_reg(FPDCTL, 0x01, 0)?;
        }
        justdrv::sleep_ms(1);
        // Out of D3 delink mode.
        match chip {
            Chip::R5227 | Chip::R5249 => {
                let _ = self.write_reg(PM_CTRL3, 0x10, 0);
            }
            Chip::R524A | Chip::R525A => {
                let _ = self.write_reg(RTS524A_PM_CTRL3, 0x10, 0);
            }
            _ => {}
        }

        let drive = match chip {
            Chip::R5209 => 0x55,
            c if c.family_8411() => 0x54,
            _ => 0x41,
        };
        let ssc2 = if chip.newer() { 0x03 } else { 0x12 };
        io.write(CLK_DIV, 0x07, 0x07);
        io.write(HOST_SLEEP_STATE, 0x03, 0);
        io.write(CARD_CLK_EN, 0x1E, 0);
        io.write(CHANGE_LINK_STATE, 0x0A, 0);
        io.write(CARD_DRIVE_SEL, 0xFF, drive);
        io.write(SSC_CTL1, 0xFF, 0x40 | 0x10);
        io.write(SSC_CTL2, 0xFF, ssc2);
        io.write(CHANGE_LINK_STATE, 0x16, 0x10);
        io.write(IRQSTAT0, 0x20, 0x20);
        io.write(PERST_GLITCH_WIDTH, 0xFF, 0x80);
        io.write(RCCTL, 0x01, 0);
        io.write(NFTS_TX_CTRL, 0x02, 0);
        self.send(io, 100)?;
        io.clock = 0;

        if matches!(chip, Chip::R524A | Chip::R525A | Chip::R5260 | Chip::R5261 | Chip::R5228 | Chip::R5264) {
            let _ = self.write_reg(PM_CLK_FORCE_CTL, 1, 1);
        }
        // What each family sets up on top: GPIO, LDO source for the card's
        // 3.3 V, LED; CLKREQ# driven low so the reference clock stays on.
        match chip {
            Chip::R5209 => {
                self.writes(&[(CARD_GPIO, 0xFF, 0x03), (ASPM_FORCE_CTL, 0x3F, 0), (PETXCFG, 0x08, 0x08), (SD30_DRIVE_SEL, 0xFF, 0x01)])
            }
            Chip::R5229 => self.writes(&[
                (GPIO_CTL, 0x02, 0x02),
                (ASPM_FORCE_CTL, 0x3F, 0),
                (PETXCFG, 0x08, 0x08),
                (LDO_PWR_SEL, 0x03, 0),
                (LDO_PWR_SEL, 0x03, 1),
                (OLT_LED_CTL, 0x0F, 0x02),
                (SD30_DRIVE_SEL, 0xFF, 0x01),
            ]),
            c if c == Chip::R5227 || c == Chip::R522A || c.family_5249() => self.writes(&[
                (GPIO_CTL, 0x02, 0x02),
                (ASPM_FORCE_CTL, 0x3F, 0),
                (LDO_PWR_SEL, 0x03, 0),
                (LDO_PWR_SEL, 0x03, 1),
                (OLT_LED_CTL, 0x0F, 0x02),
                (PETXCFG, 0x80, 0x80),
            ]),
            c if c.family_8411() => {
                if self.qfn48.load(Ordering::Relaxed) {
                    let _ = self.write_reg(CARD_PULL_CTL1 + 2, 0xFF, 0xF5);
                }
                // Driver type D at 3.3 V, card detection on.
                self.writes(&[(SD30_DRIVE_SEL, 0xFF, 0x01), (CD_PAD_CTL, 0x47, 0x00), (PETXCFG, 0x80, 0x80)]);
                if c == Chip::R8411B {
                    let _ = self.write_reg(FUNC_FORCE_CTL, 0x06, 0);
                }
            }
            _ => self.writes(&[(PETXCFG, 0x80, 0x80)]),
        }
        if chip.moved_pm() || matches!(chip, Chip::R5260 | Chip::R5261 | Chip::R5228 | Chip::R5264) {
            // ASPM off: the link stays awake while the driver polls.
            let _ = self.write_reg(ASPM_FORCE_CTL, 0x30, 0x30);
        }
        Ok(())
    }

    fn pull(&self, io: &mut Io, on: bool) -> Result<(), Status> {
        let table: &[(u16, u8, u8)] = match (self.chip, on) {
            (Chip::R5209, true) => &[(0, 0xAA, 0), (1, 0xAA, 0), (2, 0xE9, 0)],
            (Chip::R5209, false) => &[(0, 0x55, 0), (1, 0x55, 0), (2, 0xD5, 0)],
            (Chip::R5229, true) => &[(1, 0xAA, 0), (2, if self.rev_c.load(Ordering::Relaxed) { 0xD9 } else { 0xE9 }, 0)],
            (Chip::R5229, false) => &[(1, 0x55, 0), (2, if self.rev_c.load(Ordering::Relaxed) { 0xE5 } else { 0xD5 }, 0)],
            (Chip::R8411B, true) if self.qfn48.load(Ordering::Relaxed) => &[(1, 0xAA, 0), (2, 0xF9, 0), (5, 0x19, 0)],
            (Chip::R8411B, false) if self.qfn48.load(Ordering::Relaxed) => &[(1, 0x55, 0), (2, 0xF5, 0), (5, 0x15, 0)],
            (Chip::R8411B, true) => &[(0, 0xAA, 0), (1, 0xAA, 0), (2, 0xD9, 0), (3, 0x59, 0), (4, 0x55, 0), (5, 0x15, 0)],
            (Chip::R8411B, false) => &[(0, 0x65, 0), (1, 0x55, 0), (2, 0xD5, 0), (3, 0x59, 0), (4, 0x55, 0), (5, 0x15, 0)],
            (c, true) if c.family_8411() => &[(0, 0xAA, 0), (1, 0xAA, 0), (2, 0xA9, 0), (3, 0x09, 0), (4, 0x09, 0), (5, 0x04, 0)],
            (c, false) if c.family_8411() => &[(0, 0x65, 0), (1, 0x55, 0), (2, 0x95, 0), (3, 0x09, 0), (4, 0x05, 0), (5, 0x04, 0)],
            (c, true) if c.family_5249() || c == Chip::R5260 => &[(0, 0x66, 0), (1, 0xAA, 0), (2, 0xE9, 0), (3, 0xAA, 0)],
            (c, false) if c.family_5249() || c == Chip::R5260 => &[(0, 0x66, 0), (1, 0x55, 0), (2, 0xD5, 0), (3, 0x55, 0)],
            (_, true) => &[(1, 0xAA, 0), (2, 0xE9, 0)],
            (_, false) => &[(1, 0x55, 0), (2, 0xD5, 0)],
        };
        for &(i, v, _) in table {
            io.write(CARD_PULL_CTL1 + i, 0xFF, v);
        }
        self.send(io, 100)
    }

    /// The card's supply, the way each chip does it.
    fn card_power_on(&self, io: &mut Io) -> Result<(), Status> {
        let sd_reset = [
            (SD_CFG1, 0xFF, 0x80),
            (SD_SAMPLE_POINT_CTL, 0xFF, 0),
            (SD_PUSH_POINT_CTL, 0xFF, 0),
            (CARD_STOP, 0x44, 0x44),
            (SD_CFG3, 0x10, 0),
            (REG_SD_STOP_SDCLK_CFG, 0x07, 0),
        ];
        match self.chip {
            Chip::R5261 | Chip::R5264 | Chip::R5228 => {
                self.write_reg(REG_CRC_DUMMY_0, 1, 1)?;
                self.write_reg(LDO_VCC_CFG1, 0x0E, 0x0E)?; // LDO1 at 3.3 V
                if self.chip == Chip::R5228 {
                    self.write_reg(LDO_POW_CTL, 0x03, 0x01)?; // soft start
                    justdrv::sleep_ms(2);
                    self.write_reg(LDO_POW_CTL, 0x03, 0x03)?;
                } else {
                    self.write_reg(LDO_POW_CTL, 0x01, 0x01)?;
                }
                self.write_reg(LDO_POW_CTL, 0x08, 0x08)?;
                justdrv::sleep_ms(20);
                self.write_reg(CARD_OE, 0x04, 0x04)?;
                self.writes(&sd_reset);
            }
            c if c.family_8411() => {
                // The switch opens in steps (5, 10, 15 %, all) against the
                // in-rush current, then the LDO comes out of suspend.
                io.write(CARD_PWR_CTL, 0x0F, 0x0E);
                io.write(LDO_CTL, 0x03, 0x02);
                self.send(io, 100)?;
                for step in [0x0C, 0x08, 0x00] {
                    justdrv::sleep_ms(1);
                    self.write_reg(CARD_PWR_CTL, 0x0F, step)?;
                }
                self.write_reg(LDO_CTL, 0x03, 0x00)?;
            }
            Chip::R5260 => {
                self.write_reg(LDO_CONFIG2, 0x04, 0x04)?;
                self.write_reg(LDO_VCC_CFG0, 0x70, 0x70)?;
                self.write_reg(LDO_VCC_CFG1, 0x08, 0x08)?;
                self.write_reg(LDO_CONFIG2, 0x08, 0x08)?;
                justdrv::sleep_ms(20);
                self.writes(&sd_reset);
                let _ = self.write_reg(REG_PRE_RW_MODE, 0x01, 0);
            }
            chip => {
                if chip == Chip::R525A {
                    self.write_reg(LDO_VCC_CFG1, 0x07, 0x07)?;
                }
                let (partial, gate1, gate2, wait) = match chip {
                    Chip::R5209 => (0x01, 0x04, 0x00, 1),
                    c if c.family_5249() => (0x02, 0x02, 0x06, 5),
                    _ => (0x01, 0x02, 0x06, 20),
                };
                io.write(CARD_PWR_CTL, 0x03, partial);
                io.write(PWR_GATE_CTRL, 0x06, gate1);
                self.send(io, 100)?;
                justdrv::sleep_ms(wait); // against the in-rush current
                io.write(CARD_PWR_CTL, 0x03, 0x00);
                io.write(PWR_GATE_CTRL, 0x06, gate2);
                self.send(io, 100)?;
            }
        }
        // Signalling at 3.3 V.
        match self.chip {
            Chip::R525A => self.writes(&[(LDO_CONFIG2, 0x07, 0x07), (SD_PAD_CTL, 0x80, 0)]),
            Chip::R5260 => self.writes(&[(LDO_CONFIG2, 0x70, 0x70), (SD_PAD_CTL, 0x80, 0)]),
            c if c.family_8411() => {
                // LDO tuned to 3.3 V and the pads at 3.3 V; the tuning
                // field sits one bit higher on the RTL8402.
                let shift = if c == Chip::R8402 { 5 } else { 4 };
                self.writes(&[(SD30_DRIVE_SEL, 0x07, 0x01), (LDO_CTL, 0x07 << shift | 0x04, 0x07 << shift | 0x04)]);
            }
            _ => {}
        }
        Ok(())
    }

    fn card_power_off(&self, io: &mut Io) {
        io.write(CARD_CLK_EN, 0x04, 0);
        io.write(CARD_OE, 0x04, 0);
        let _ = self.send(io, 100);
        match self.chip {
            Chip::R5261 | Chip::R5264 | Chip::R5228 => self.writes(&[(LDO_POW_CTL, 0x0F, 0), (REG_CRC_DUMMY_0, 1, 0)]),
            Chip::R5260 => self.writes(&[(LDO_VCC_CFG1, 0x08, 0), (LDO_CONFIG2, 0x08, 0)]),
            c if c.family_8411() => self.writes(&[(CARD_PWR_CTL, 0x0F, 0x0F), (LDO_CTL, 0x03, 0x02)]),
            Chip::R5209 => self.writes(&[(CARD_PWR_CTL, 0x13, 0x03), (PWR_GATE_CTRL, 0x06, 0x06)]),
            c if c.family_5249() => self.writes(&[(CARD_PWR_CTL, 0x03, 0x03), (PWR_GATE_CTRL, 0x06, 0)]),
            _ => self.writes(&[(CARD_PWR_CTL, 0x13, 0x03), (PWR_GATE_CTRL, 0x06, 0)]),
        }
        let _ = self.pull(io, false);
        io.clock = 0;
    }

    fn power_off(&self) {
        let mut io = self.io.lock();
        self.card_power_off(&mut io);
    }

    /// Powers the slot, 1-bit bus, SD 2.0 timing, 400 kHz, and the 74
    /// clocks a card wants before its first command.
    fn power_on(&self, io: &mut Io) -> Result<(), Status> {
        justdrv::sleep_ms(20);
        io.write(CARD_SELECT, 0x07, 2); // SD
        io.write(CARD_SHARE_MODE, 0x0F, 0x04);
        io.write(CARD_CLK_EN, 0x04, 0x04);
        self.send(io, 100)?;
        self.pull(io, true)?;
        self.card_power_on(io)?;
        justdrv::sleep_ms(1);
        self.write_reg(CARD_OE, 0x04, 0x04)?;
        self.set_width(false)?;
        // SD 2.0 timing: fixed CRC clock, variable SD and sample clocks,
        // sampling on the rising edge.
        io.write(SD_CFG1, 0x0C, 0);
        io.write(CLK_CTL, 0x01, 0x01);
        io.write(CARD_CLK_SOURCE, 0xFF, 0x24);
        io.write(CLK_CTL, 0x01, 0);
        io.write(SD_PUSH_POINT_CTL, 0xFF, 0);
        io.write(SD_SAMPLE_POINT_CTL, 0x08, 0);
        self.send(io, 100)?;
        io.clock = 0;
        self.set_clock(io, 400)?;
        self.write_reg(SD_BUS_STAT, 0x80, 0x80)?;
        justdrv::sleep_ms(5);
        self.write_reg(SD_BUS_STAT, 0x80, 0)?;
        Ok(())
    }

    fn set_width(&self, wide: bool) -> Result<(), Status> {
        self.write_reg(SD_CFG1, 0x03, if wide { 1 } else { 0 })
    }

    fn card_present(&self) -> bool {
        let v = self.regs.read32(BIPR);
        v != 0xFFFF_FFFF && v & SD_EXIST != 0
    }

    // ---- SD commands ----

    /// Sends a command without data. A 136-bit answer comes back whole
    /// (bits 127..8, the CRC byte zero); a 48-bit one as its 32-bit status.
    fn command(&self, io: &mut Io, index: u8, arg: u32, resp: Resp) -> Result<u128, Status> {
        io.write(SD_CMD0, 0xFF, 0x40 | index);
        io.write_be32(SD_CMD0 + 1, arg);
        io.write(SD_CFG2, 0xFF, resp.cfg2());
        io.write(CARD_DATA_SOURCE, 0x01, 0x01); // ping-pong buffer
        io.write(SD_TRANSFER, 0xFF, SD_TM_CMD_RSP | SD_TRANSFER_START);
        io.add(CHECK_REG, SD_TRANSFER, SD_TRANSFER_END | SD_STAT_IDLE, SD_TRANSFER_END | SD_STAT_IDLE);
        match resp {
            Resp::R2 => (0..16).for_each(|i| io.add(READ_REG, PPBUF_BASE2 + i, 0, 0)),
            Resp::None => {}
            _ => (0..5).for_each(|i| io.add(READ_REG, SD_CMD0 + i, 0, 0)),
        }
        io.add(READ_REG, SD_STAT1, 0, 0);
        let timeout = if resp == Resp::R1b { 3000 } else { 100 };
        if let Err(e) = self.send(io, timeout) {
            let _ = self.write_reg(CARD_STOP, 0x44, 0x44);
            return Err(e);
        }
        if resp == Resp::None {
            return Ok(0);
        }
        // The first byte is the check's.
        let r = &io.results()[1..];
        if r[0] & 0xC0 != 0 {
            return Err(E_IO);
        }
        let stat = if resp == Resp::R2 { 16 } else { 5 };
        if resp.cfg2() & 0x04 == 0 && r[stat] & 0x80 != 0 {
            return Err(E_IO); // CRC7
        }
        if resp == Resp::R2 {
            let mut b = [0u8; 16];
            b[..15].copy_from_slice(&r[1..16]);
            Ok(u128::from_be_bytes(b))
        } else {
            Ok(u32::from_be_bytes([r[1], r[2], r[3], r[4]]) as u128)
        }
    }

    fn app_command(&self, io: &mut Io, rca: u32, index: u8, arg: u32, resp: Resp) -> Result<u128, Status> {
        self.command(io, 55, rca << 16, Resp::R1)?;
        self.command(io, index, arg, resp)
    }

    /// Moves `blocks` sectors between the card and the bounce buffer with
    /// the command `index` (17, 18, 24, 25 or MMC's 8).
    fn data_command(&self, io: &mut Io, index: u8, arg: u32, blocks: u16, read: bool) -> Result<(), Status> {
        let len = blocks as u32 * SECTOR as u32;
        if !read {
            self.command(io, index, arg, Resp::R1)?;
        } else {
            io.write(SD_CMD0, 0xFF, 0x40 | index);
            io.write_be32(SD_CMD0 + 1, arg);
        }
        io.write(SD_BLOCK_CNT_L, 0xFF, blocks as u8);
        io.write(SD_BLOCK_CNT_L + 1, 0xFF, (blocks >> 8) as u8);
        io.write(SD_BYTE_CNT_L, 0xFF, SECTOR as u8);
        io.write(SD_BYTE_CNT_L + 1, 0xFF, (SECTOR >> 8) as u8);
        io.write(IRQSTAT0, DMA_DONE_INT, DMA_DONE_INT);
        for (i, b) in len.to_le_bytes().into_iter().enumerate() {
            io.write(DMATC0 + i as u16, 0xFF, b);
        }
        // DMA on, 512-byte packets, the direction.
        io.write(DMACTL, 0x33, if read { 0x02 } else { 0x00 } | 0x01 | 0x20);
        io.write(CARD_DATA_SOURCE, 0x01, 0x00); // ring buffer
        if read {
            io.write(SD_CFG2, 0xFF, 0x20 | Resp::R1.cfg2());
            io.write(SD_TRANSFER, 0xFF, SD_TRANSFER_START | SD_TM_AUTO_READ_2);
        } else {
            io.write(SD_CFG2, 0xFF, 0x80 | 0x04 | 0x20);
            io.write(SD_TRANSFER, 0xFF, SD_TRANSFER_START | SD_TM_AUTO_WRITE_3);
        }
        io.add(CHECK_REG, SD_TRANSFER, SD_TRANSFER_END, SD_TRANSFER_END);
        self.clear_status();
        self.kick(io);

        // One scatter-gather entry: the whole bounce buffer.
        let addr = io.data.phys();
        let opt: u64 = 0x01 | 0x02 | 0x20; // valid, end, transfer data
        let len = len as u64;
        let entry = if matches!(self.chip, Chip::R5261 | Chip::R5228) {
            addr << 32 | (len & 0xFFFF) << 16 | (len >> 16) << 6 | opt
        } else {
            addr << 32 | len << 12 | opt
        };
        io.cmd.as_mut_slice()[SG_OFFSET..SG_OFFSET + 8].copy_from_slice(&entry.to_le_bytes());
        self.regs.write32(HDBAR, (io.cmd.phys() + SG_OFFSET as u64) as u32);
        self.regs.write32(HDBCTLR, (read as u32) << 29 | 1 << 31 | 2 << 26);

        let result = self.wait_done(10_000).and_then(|_| {
            // Both the command list and the DMA engine report; wait for
            // the engine and the card's side to be over.
            let start = justdrv::time_ms();
            loop {
                let t = self.read_reg(SD_TRANSFER)?;
                if t & SD_TRANSFER_ERR != 0 {
                    return Err(E_IO);
                }
                if t & SD_TRANSFER_END != 0 && self.read_reg(IRQSTAT0)? & DMA_DONE_INT != 0 {
                    return Ok(());
                }
                if justdrv::time_ms() - start > 5000 {
                    return Err(E_TIMEOUT);
                }
                justdrv::sleep_ms(1);
            }
        });
        if result.is_err() {
            self.stop();
            let _ = self.write_reg(CARD_STOP, 0x44, 0x44);
        }
        result
    }

    /// Waits until the card can take data again (after a write).
    fn wait_ready(&self, io: &mut Io, rca: u32) -> Result<(), Status> {
        let start = justdrv::time_ms();
        loop {
            let s = self.command(io, 13, rca << 16, Resp::R1)? as u32;
            if s & (1 << 8) != 0 {
                return Ok(());
            }
            if justdrv::time_ms() - start > 2000 {
                return Err(E_TIMEOUT);
            }
            justdrv::sleep_ms(1);
        }
    }
}

// ---- cards ----

struct Identity {
    block_addressing: bool,
    sectors: u64,
    description: String,
    cid: u128,
    rca: u32,
}

fn bits(v: u128, hi: u32, lo: u32) -> u64 {
    ((v >> lo) & ((1u128 << (hi - lo + 1)) - 1)) as u64
}

fn csd_sectors(csd: u128) -> u64 {
    if bits(csd, 127, 126) == 1 {
        (bits(csd, 69, 48) + 1) * 1024
    } else {
        let c_size = bits(csd, 73, 62);
        let mult = bits(csd, 49, 47);
        let block_len = bits(csd, 83, 80);
        ((c_size + 1) << (mult + 2 + block_len)) / SECTOR as u64
    }
}

fn product_name(cid: u128, mmc: bool) -> String {
    let chars = if mmc { 6 } else { 5 };
    let mut s = String::new();
    for i in 0..chars {
        let c = bits(cid, 103 - i * 8, 103 - i * 8 - 7) as u8;
        if c.is_ascii_graphic() || c == b' ' {
            s.push(c as char);
        }
    }
    String::from(s.trim())
}

fn size_text(sectors: u64) -> String {
    let mb = sectors / 2048;
    if mb >= 1024 {
        format!("{}.{} GB", mb / 1024, mb % 1024 * 10 / 1024)
    } else {
        format!("{mb} MB")
    }
}

fn identify(h: &Host, io: &mut Io) -> Result<Identity, Status> {
    h.power_on(io)?;
    h.command(io, 0, 0, Resp::None)?;
    let v2 = matches!(h.command(io, 8, 0x1AA, Resp::R1), Ok(r) if r & 0xFFF == 0x1AA);

    let mut mmc = false;
    let mut ocr;
    let start = justdrv::time_ms();
    loop {
        match h.app_command(io, 0, 41, if v2 { 1 << 30 } else { 0 } | 0x00FF_8000, Resp::R3) {
            Ok(r) => {
                ocr = r as u32;
                if ocr & (1 << 31) != 0 {
                    break;
                }
            }
            Err(_) => {
                mmc = true;
                ocr = 0;
                break;
            }
        }
        if justdrv::time_ms() - start > 1500 {
            return Err(E_TIMEOUT);
        }
        justdrv::sleep_ms(10);
    }
    if mmc {
        let _ = h.write_reg(CARD_STOP, 0x44, 0x44);
        h.command(io, 0, 0, Resp::None)?;
        let start = justdrv::time_ms();
        loop {
            ocr = h.command(io, 1, 0x40FF_8000, Resp::R3)? as u32;
            if ocr & (1 << 31) != 0 {
                break;
            }
            if justdrv::time_ms() - start > 1500 {
                return Err(E_TIMEOUT);
            }
            justdrv::sleep_ms(10);
        }
    }
    let block_addressing = ocr & (1 << 30) != 0;

    let cid = h.command(io, 2, 0, Resp::R2)?;
    let rca = if mmc {
        h.command(io, 3, 1 << 16, Resp::R1)?;
        1
    } else {
        (h.command(io, 3, 0, Resp::R1)? as u32) >> 16
    };
    let csd = h.command(io, 9, rca << 16, Resp::R2)?;
    h.command(io, 7, rca << 16, Resp::R1b)?;

    // Data transfers at the full clock.
    h.set_clock(io, if mmc { 20_000 } else { 25_000 })?;

    let mut sectors = csd_sectors(csd);
    if mmc && block_addressing {
        // Over 2 GB the size is in the extended CSD (bytes 212-215).
        h.data_command(io, 8, 0, 1, true)?;
        let ext = io.data.as_slice();
        sectors = u32::from_le_bytes(ext[212..216].try_into().unwrap()) as u64;
    }
    let wide = if mmc {
        h.command(io, 6, 3 << 24 | 183 << 16 | 1 << 8, Resp::R1b).is_ok()
    } else {
        h.app_command(io, rca, 6, 2, Resp::R1).is_ok()
    };
    if wide {
        h.set_width(true)?;
    }
    if !block_addressing {
        h.command(io, 16, SECTOR as u32, Resp::R1)?;
    }

    let kind = match (mmc, block_addressing, sectors > 64 * 1024 * 1024 * 2) {
        (true, _, _) => "MMC card",
        (false, false, _) => "SD card",
        (false, true, false) => "SDHC card",
        (false, true, true) => "SDXC card",
    };
    let name = product_name(cid, mmc);
    let description =
        if name.is_empty() { format!("{kind}, {}", size_text(sectors)) } else { format!("{kind} {name}, {}", size_text(sectors)) };
    Ok(Identity { block_addressing, sectors, description, cid, rca })
}

fn transfer(card: &Card, lba: u64, count: u32, buf: *mut u8, write: bool) -> Status {
    let h = card.host;
    let mut io = h.io.lock();
    let rca = io.rca;
    let mut done = 0u32;
    while done < count {
        if card.gone.load(Ordering::Acquire) || !h.card_present() {
            return E_GONE;
        }
        let n = (count - done).min(DMA_SECTORS);
        let at = lba + done as u64;
        let arg = if card.block_addressing { at as u32 } else { (at * SECTOR as u64) as u32 };
        let len = n as usize * SECTOR;
        // SAFETY: the kernel passes a buffer of count sectors.
        let chunk = unsafe { core::slice::from_raw_parts_mut(buf.add(done as usize * SECTOR), len) };
        let index = match (write, n > 1) {
            (false, false) => 17,
            (false, true) => 18,
            (true, false) => 24,
            (true, true) => 25,
        };
        if write {
            io.data.as_mut_slice()[..len].copy_from_slice(chunk);
        }
        let mut result = h.data_command(&mut io, index, arg, n as u16, !write);
        if n > 1 {
            let stop = h.command(&mut io, 12, 0, Resp::R1b);
            result = result.and(stop.map(|_| ()));
        }
        if result.is_ok() && write {
            result = h.wait_ready(&mut io, rca);
        }
        match result {
            Ok(()) if !write => chunk.copy_from_slice(&io.data.as_slice()[..len]),
            Ok(()) => {}
            Err(e) => {
                justdrv::warn!("{}: {} of sector {at} failed: {}", h.name, if write { "write" } else { "read" }, justdrv::status_name(e));
                return e;
            }
        }
        done += n;
    }
    OK
}

unsafe extern "C" fn read(ctx: *mut c_void, lba: u64, count: u32, buf: *mut u8) -> Status {
    // SAFETY: ctx is the card leaked when it was found.
    transfer(unsafe { &*(ctx as *const Card) }, lba, count, buf, false)
}

unsafe extern "C" fn write(ctx: *mut c_void, lba: u64, count: u32, buf: *mut u8) -> Status {
    // SAFETY: as in read.
    transfer(unsafe { &*(ctx as *const Card) }, lba, count, buf, true)
}

fn insert(h: &'static Host) -> Option<(&'static Card, u32)> {
    let id = {
        let mut io = h.io.lock();
        match identify(h, &mut io) {
            Ok(id) => {
                io.rca = id.rca;
                id
            }
            Err(e) => {
                justdrv::warn!("{}: the card does not answer ({})", h.name, justdrv::status_name(e));
                h.card_power_off(&mut io);
                return None;
            }
        }
    };
    let readonly = h.regs.read32(BIPR) & SD_WRITE_PROTECT != 0;
    let mut info = DeviceInfo::empty();
    info.bus = BUS_SD;
    info.set_name(&h.name);
    let device = justdrv::device_add(h.parent, &info, &id.description, DEVICE_OWNED);
    if device < 0 {
        return None;
    }
    let card: &'static Card =
        Box::leak(Box::new(Card { host: h, block_addressing: id.block_addressing, cid: id.cid, gone: AtomicBool::new(false) }));
    let desc: &'static BlockDesc = Box::leak(Box::new(BlockDesc {
        ctx: card as *const Card as *mut c_void,
        sector_size: SECTOR as u32,
        flags: BLOCK_REMOVABLE | if readonly { BLOCK_READONLY } else { 0 },
        sector_count: id.sectors,
        read,
        write,
        flush: None,
        model: justdrv::model_name(&id.description),
    }));
    justdrv::info!("{}: {}{}", h.name, id.description, if readonly { ", write-protected" } else { "" });
    justdrv::block_register(device as u32, desc);
    h.card.store(card as *const Card as *mut Card, Ordering::Release);
    Some((card, device as u32))
}

unsafe extern "C" fn watch(ctx: *mut c_void) {
    // SAFETY: the host leaked in probe.
    let h: &'static Host = unsafe { &*(ctx as *const Host) };
    let mut card: Option<(&'static Card, u32)> = None;
    let mut failed = false;
    loop {
        if h.paused.load(Ordering::Acquire) {
            justdrv::sleep_ms(300);
            continue;
        }
        let present = h.card_present();
        match card {
            None if present && !failed => {
                justdrv::sleep_ms(100);
                card = insert(h);
                failed = card.is_none();
            }
            Some((c, device)) if !present || c.gone.load(Ordering::Acquire) => {
                c.gone.store(true, Ordering::Release);
                h.card.store(core::ptr::null_mut(), Ordering::Release);
                drop(h.io.lock());
                justdrv::device_remove(device);
                h.power_off();
                justdrv::info!("{}: card removed", h.name);
                card = None;
                failed = present;
            }
            None if !present => failed = false,
            _ => {}
        }
        justdrv::sleep_ms(300);
    }
}

unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Host.
    let h = unsafe { &*(ctx as *const Host) };
    h.paused.store(true, Ordering::Release);
    h.power_off();
    OK
}

unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Host.
    let h = unsafe { &*(ctx as *const Host) };
    let mut io = h.io.lock();
    if let Err(e) = h.init_hw(&mut io) {
        justdrv::warn!("{}: the reader does not start again ({})", h.name, justdrv::status_name(e));
    }
    let card = h.card.load(Ordering::Acquire);
    if !card.is_null() {
        // SAFETY: cards are leaked when found.
        let card = unsafe { &*card };
        let same = h.card_present()
            && match identify(h, &mut io) {
                Ok(id) if id.cid == card.cid && id.block_addressing == card.block_addressing => {
                    io.rca = id.rca;
                    true
                }
                _ => false,
            };
        if !same {
            justdrv::warn!("{}: the card is not the one there before sleep", h.name);
            card.gone.store(true, Ordering::Release);
            h.card_power_off(&mut io);
        }
    }
    drop(io);
    h.paused.store(false, Ordering::Release);
    OK
}

fn probe(dev: &DeviceInfo) -> Status {
    let Some(chip) = Chip::from_id(dev.device) else { return E_NODEV };
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    // No interrupts: the driver polls.
    pci.write16(0x04, pci.read16(0x04) | 1 << 10);
    let bar_index = if matches!(chip, Chip::R525A | Chip::R5264) { 1 } else { 0 };
    let Some(bar) = dev.resources.get(bar_index).filter(|r| r.kind == RES_MEMORY && r.base != 0) else {
        justdrv::warn!("no register window");
        return E_NODEV;
    };
    let Some(regs) = Mmio::map(bar.base, 0x100) else { return E_NODEV };
    let (Some(cmd), Some(data)) = (justdrv::Dma::new(4096), justdrv::Dma::new(DMA_SIZE)) else { return E_NODEV };
    let loc = dev.location;
    let host: &'static Host = Box::leak(Box::new(Host {
        regs,
        chip,
        rev_c: AtomicBool::new(false),
        qfn48: AtomicBool::new(false),
        io: Mutex::new(Io { cmd, data, list: Vec::with_capacity(CMD_MAX), clock: 0, rca: 0 }),
        name: format!("{:02x}:{:02x}.{}", loc >> 8, (loc >> 3) & 0x1F, loc & 7),
        parent: dev.id,
        paused: AtomicBool::new(false),
        card: AtomicPtr::new(core::ptr::null_mut()),
    }));
    let rev_c = chip == Chip::R5229 && matches!(host.read_reg(DUMMY_REG_RESET_0), Ok(v) if v & 0x0F == 2);
    host.rev_c.store(rev_c, Ordering::Relaxed);
    let qfn48 = chip == Chip::R8411B && matches!(host.read_reg(RTL8411B_PACKAGE_MODE), Ok(v) if v & 0x02 != 0);
    host.qfn48.store(qfn48, Ordering::Relaxed);
    {
        let mut io = host.io.lock();
        if let Err(e) = host.init_hw(&mut io) {
            justdrv::warn!("RTS{:04X}: the reader does not start ({})", dev.device, justdrv::status_name(e));
            return e;
        }
        host.card_power_off(&mut io);
    }
    justdrv::spawn("rtsx", watch, host as *const Host as *mut c_void);
    justdrv::power_hooks(dev.id, host as *const Host as *mut c_void, Some(suspend), resume);
    justdrv::info!("Realtek RTS{:04X} card reader", dev.device);
    OK
}
