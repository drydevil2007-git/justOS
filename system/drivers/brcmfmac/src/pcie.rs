//! The card on PCI Express: its cores through a movable window, its memory,
//! and the start of the firmware.

use alloc::vec::Vec;
use brcm_fw::chip::{self, Core};
use justdrv::{sleep_ms, wait_until, Mmio, Pci};

pub(crate) struct Fail(pub(crate) &'static str, pub(crate) u32);

/// Configuration registers of the card's own.
const WINDOW: u16 = 0x80;
const MAILBOX: u16 = 0x98;
const LINK: u16 = 0xBC;

/// Registers of the PCIe core.
const INT: u32 = 0x48;
const INT_MASK: u32 = 0x4C;
const CONFIG_ADDR: u32 = 0x120;
const CONFIG_DATA: u32 = 0x124;
const DOORBELL: u32 = 0x140;
const DOORBELL_1: u32 = 0x144;
const INT_BITS: u32 = 0x00FF_0300;

/// Registers of a core's wrapper.
const IOCTL: u32 = 0x408;
const RESET: u32 = 0x800;
const CLK: u32 = 1;
const FGC: u32 = 2;
/// The processor held still.
const CPU_HALT: u32 = 0x20;

pub(crate) struct Card {
    pub(crate) pci: Pci,
    regs: Mmio,
    tcm: Mmio,
    tcm_size: u32,
    pub(crate) chip: u32,
    pub(crate) rev: u32,
    cores: Vec<Core>,
    pcie: Core,
    ram: u32,
    ram_size: u32,
    /// The processor runs our firmware, which writes in our memory.
    running: bool,
}

/// Whoever gives up stops the card before its buffers are freed.
impl Drop for Card {
    fn drop(&mut self) {
        if self.running {
            self.stop();
        }
    }
}

impl Card {
    /// A register anywhere on the chip's bus.
    fn at(&self, addr: u32) -> usize {
        self.pci.write32(WINDOW, addr & !0xFFF);
        if self.pci.read32(WINDOW) != addr & !0xFFF {
            self.pci.write32(WINDOW, addr & !0xFFF);
        }
        (addr & 0xFFF) as usize
    }

    fn read(&self, addr: u32) -> u32 {
        let o = self.at(addr);
        self.regs.read32(o)
    }

    fn write(&self, addr: u32, v: u32) {
        let o = self.at(addr);
        self.regs.write32(o, v);
    }

    fn core(&self, id: u16) -> Option<Core> {
        self.cores.iter().find(|c| c.id == id).copied()
    }

    /// Finds out what chip this is and what it has.
    pub(crate) fn new(pci: Pci, regs: Mmio, tcm: Mmio, tcm_size: u64) -> Result<Card, Fail> {
        let none = Core { id: 0, rev: 0, base: 0, wrap: 0 };
        let mut c = Card {
            pci,
            regs,
            tcm,
            tcm_size: tcm_size.min(16 << 20) as u32,
            chip: 0,
            rev: 0,
            cores: Vec::new(),
            pcie: none,
            ram: 0,
            ram_size: 0,
            running: false,
        };
        let id = c.read(0x1800_0000);
        if id == u32::MAX || id >> 28 != 1 {
            return Err(Fail("the chip does not say what it is", id));
        }
        (c.chip, c.rev) = (id & 0xFFFF, id >> 16 & 0xF);
        let rom = c.read(0x1800_00FC);
        c.cores = chip::scan_cores(rom, |a| c.read(a));
        c.pcie = c.core(chip::PCIE2).ok_or(Fail("no PCIe core", rom))?;
        c.ram = chip::ram_base(c.chip, c.rev).ok_or(Fail("unknown chip", id))?;
        if c.core(chip::ARM_CR4).or(c.core(chip::ARM_CA7)).is_none() {
            return Err(Fail("no processor this driver knows", c.cores.len() as u32));
        }
        Ok(c)
    }

    pub(crate) fn core_count(&self) -> usize {
        self.cores.len()
    }

    pub(crate) fn ram_size(&self) -> u32 {
        self.ram_size
    }

    // ------------------------------------------------------------------------
    // Cores

    fn disable(&self, c: &Core, pre: u32, reset: u32) {
        let (io, rs) = (c.wrap + IOCTL, c.wrap + RESET);
        if self.read(rs) & 1 == 0 {
            self.write(io, pre | FGC | CLK);
            self.read(io);
            self.write(rs, 1);
            sleep_ms(1);
            wait_until(2, || self.read(rs) == 1);
        }
        self.write(io, reset | FGC | CLK);
        self.read(io);
    }

    fn reset(&self, c: &Core, pre: u32, reset: u32, post: u32) {
        self.disable(c, pre, reset);
        for _ in 0..50 {
            if self.read(c.wrap + RESET) & 1 == 0 {
                break;
            }
            self.write(c.wrap + RESET, 0);
            sleep_ms(1);
        }
        self.write(c.wrap + IOCTL, post | CLK);
        self.read(c.wrap + IOCTL);
    }

    /// Stops the processor and the radio cores, so that the memory is ours.
    fn passive(&self) {
        let radios = self.cores.iter().filter(|c| c.id == chip::D11);
        if let Some(arm) = self.core(chip::ARM_CR4) {
            let halt = self.read(arm.wrap + IOCTL) & CPU_HALT;
            self.reset(&arm, halt, CPU_HALT, CPU_HALT);
            radios.for_each(|r| self.disable(r, 0xC, 4));
        } else if let Some(arm) = self.core(chip::ARM_CA7) {
            let halt = self.read(arm.wrap + IOCTL) & CPU_HALT;
            self.reset(&arm, halt, CPU_HALT, CPU_HALT);
            radios.for_each(|r| self.reset(r, 0xC, 4, 4));
        }
    }

    fn measure_ram(&self) -> u32 {
        let mut size = 0;
        if let Some(arm) = self.core(chip::ARM_CR4) {
            let cap = self.read(arm.base + 4);
            for i in 0..(cap & 0xF) + (cap >> 4 & 0xF) {
                self.write(arm.base + 0x40, i);
                let info = self.read(arm.base + 0x44);
                size += ((info & 0x7F) + 1) * if info & 0x200 != 0 { 1024 } else { 8192 };
            }
        } else if let Some(mem) = self.core(chip::SYS_MEM) {
            if self.read(mem.wrap + RESET) & 1 != 0 || self.read(mem.wrap + IOCTL) & 3 != CLK {
                self.reset(&mem, 0, 0, 0);
            }
            for i in 0..self.read(mem.base) >> 4 & 0xF {
                self.write(mem.base + 0x10, i);
                size += ((self.read(mem.base + 0x40) & 0x7F) + 1) * 8192;
            }
        }
        size
    }

    // ------------------------------------------------------------------------
    // The PCIe core

    fn pcie_read(&self, r: u32) -> u32 {
        self.read(self.pcie.base + r)
    }

    fn pcie_write(&self, r: u32, v: u32) {
        self.write(self.pcie.base + r, v);
    }

    /// Resets the whole chip.
    fn reset_chip(&self) {
        let link = self.pci.read32(LINK);
        self.pci.write32(LINK, link & !3);
        self.write(0x1800_0080, 4); // the watchdog, about to expire
        sleep_ms(100);
        self.pci.write32(LINK, link);
        if self.pcie.rev <= 13 {
            for r in [0x4, 0x4C, 0x58, 0x5C, 0x60, 0x64, 0xDC, 0x228, 0x248, 0x4E0, 0x4F4] {
                self.config_again(r);
            }
        }
        let v = self.pcie_read(INT);
        if v != u32::MAX {
            self.pcie_write(INT, v);
        }
    }

    /// Writes a register of the core's configuration back to itself.
    fn config_again(&self, r: u32) {
        self.pcie_write(CONFIG_ADDR, r);
        let v = self.pcie_read(CONFIG_DATA);
        self.pcie_write(CONFIG_DATA, v);
    }

    pub(crate) fn irq_enable(&self) {
        self.pcie_write(INT_MASK, INT_BITS);
    }

    /// What the card wants, acknowledged; None when it is gone.
    pub(crate) fn irq_take(&self) -> Option<u32> {
        let v = self.pcie_read(INT);
        if v == u32::MAX {
            return None;
        }
        if v != 0 {
            self.pcie_write(INT, v);
        }
        Some(v)
    }

    /// Something new on the rings.
    pub(crate) fn doorbell(&self) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.pcie_write(DOORBELL, 1);
    }

    pub(crate) fn host_ready(&self) {
        self.pcie_write(DOORBELL_1, 1);
    }

    /// Something new in the mailbox: told twice to the older cores.
    pub(crate) fn mailbox(&self) {
        self.pci.write32(MAILBOX, 1);
        if self.pcie.rev <= 13 {
            self.pci.write32(MAILBOX, 1);
        }
    }

    /// No more interrupts nor transfers.
    fn stop(&self) {
        self.pcie_write(INT_MASK, 0);
        self.passive();
        self.reset_chip();
        self.passive();
    }

    // ------------------------------------------------------------------------
    // Its memory. A bad address from the firmware reads as all ones.

    fn inside(&self, a: u32, n: u32) -> Option<usize> {
        (a.checked_add(n)? <= self.tcm_size).then_some(a as usize)
    }

    pub(crate) fn tcm32(&self, a: u32) -> u32 {
        self.inside(a, 4).map_or(u32::MAX, |o| self.tcm.read32(o))
    }

    pub(crate) fn tcm16(&self, a: u32) -> u16 {
        self.inside(a, 2).map_or(u16::MAX, |o| self.tcm.read16(o))
    }

    pub(crate) fn tcm_write32(&self, a: u32, v: u32) {
        if let Some(o) = self.inside(a, 4) {
            self.tcm.write32(o, v);
        }
    }

    pub(crate) fn tcm_write16(&self, a: u32, v: u16) {
        if let Some(o) = self.inside(a, 2) {
            self.tcm.write16(o, v);
        }
    }

    pub(crate) fn tcm_write64(&self, a: u32, v: u64) {
        self.tcm_write32(a, v as u32);
        self.tcm_write32(a + 4, (v >> 32) as u32);
    }

    fn copy_to(&self, at: u32, data: &[u8]) {
        for (i, w) in data.chunks(4).enumerate() {
            let mut b = [0; 4];
            b[..w.len()].copy_from_slice(w);
            self.tcm_write32(at + 4 * i as u32, u32::from_le_bytes(b));
        }
    }

    // ------------------------------------------------------------------------
    // The firmware

    /// Resets the chip, loads the firmware and starts it. Returns the
    /// address of what it shares with us.
    pub(crate) fn boot(&mut self, fw: &[u8], nvram: &[u8]) -> Result<u32, Fail> {
        self.passive();
        self.reset_chip();
        self.passive();
        self.config_again(0x4E0);
        self.ram_size = self.measure_ram();
        if let Some(n) = chip::wanted_ram(fw) {
            self.ram_size = n;
        }
        let end = self.ram + self.ram_size;
        if self.ram_size == 0 || self.ram_size > 4 << 20 || end > self.tcm_size {
            return Err(Fail("the size of the chip's memory makes no sense", self.ram_size));
        }
        if fw.len() + nvram.len() + 4 > self.ram_size as usize {
            return Err(Fail("the firmware does not fit", fw.len() as u32));
        }
        if self.chip == 43602 {
            if let Some(arm) = self.core(chip::ARM_CR4) {
                for bank in [5, 7] {
                    self.write(arm.base + 0x40, bank);
                    self.write(arm.base + 0x4C, 0);
                }
            }
        }
        self.copy_to(self.ram, fw);
        let last = end - 4;
        self.tcm_write32(last, 0);
        self.copy_to(end - nvram.len() as u32, nvram);
        let (first, before) = (self.tcm32(self.ram), self.tcm32(last));
        if first != brcm_fw::le32(fw, 0) {
            return Err(Fail("the chip's memory does not keep what is written", first));
        }
        if self.chip == 43602 {
            if let Some(m) = self.core(chip::INTERNAL_MEM) {
                self.reset(&m, 0, 0, 0);
            }
        }
        // The processor starts from the firmware's first word.
        self.tcm_write32(0, first);
        let arm = self.core(chip::ARM_CR4).or(self.core(chip::ARM_CA7)).ok_or(Fail("no processor", 0))?;
        self.running = true;
        self.reset(&arm, CPU_HALT, 0, 0);
        let mut shared = before;
        for _ in 0..100 {
            sleep_ms(50);
            shared = self.tcm32(last);
            if shared != before {
                break;
            }
        }
        if shared == before {
            return Err(Fail("the firmware does not start", before));
        }
        if shared < self.ram || shared >= end {
            return Err(Fail("the firmware gave a bad address", shared));
        }
        Ok(shared)
    }
}
