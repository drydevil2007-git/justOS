//! The card's registers and its resets, and DMA buffers.
//!
//! The first 512 KiB of the BAR are the card's own first 512 KiB; the rest
//! is seen through a 512 KiB window. All accesses are made with the
//! radio's lock held (or before there is a radio), so the window has one
//! user at a time. The card is kept awake, so no register needs waking it.
//!
//! The reset sequence follows the Linux ath11k driver (pci.c, pci.h),
//! Copyright (c) 2019-2020 The Linux Foundation, (c) 2021-2023 Qualcomm
//! Innovation Center, Inc., BSD-3-Clause-Clear licence; written again in
//! Rust, no code copied.

use alloc::vec::Vec;
use ath11k_fw::hal::Chip;
use justdrv::{sleep_ms, Dma, Mmio, Pci};

/// What failed, and a value that helps tell why.
pub(crate) struct Fail(pub &'static str, pub u32);

const WINDOW: usize = 0x310c;
const WINDOW_START: usize = 0x8_0000;

const SOC_HW_VERSION: usize = 0x224;
const SOC_GLOBAL_RESET: usize = 0x3008;
const MHI_CTRL: usize = 0x38;
const MHI_CTRL_RESET: u32 = 2;
/// The interrupt vectors MHI and the copy engines left set.
const MHI_VECTORS: [usize; 4] = [0x360, 0x368, 0x394, 0x39c];
const PCIE_LTSSM: usize = 0x1e0_81b0;
const PCIE_INT_CLEAR: usize = 0x1e0_8228;
const PCIE_SYSCLK: usize = 0x1e0_c0ac;
const PCIE_OSC_DTCT: usize = 0x1e0_c628;
const PCIE_HOT_RST: usize = 0x1e4_02bc;
const WLAON_QFPROM_PWR: usize = 0x1f8_031c;
const WLAON_WARM_SW: usize = 0x1f8_0504;
const WLAON_RESET_CAUSE: usize = 0x1f8_060c;

#[derive(Clone, Copy)]
pub(crate) struct Dev {
    pub(crate) m: Mmio,
    pub(crate) pci: Pci,
    pub(crate) chip: Chip,
    /// Where the card writes its interrupt, for the rings (address, data).
    pub(crate) msi: Option<(u64, u32)>,
}

impl Dev {
    fn at(&self, off: usize) -> usize {
        if off < WINDOW_START {
            return off;
        }
        self.m.write32(WINDOW, 0x4000_0000 | (off >> 19 & 0x3f) as u32);
        WINDOW_START + (off & (WINDOW_START - 1))
    }
    pub(crate) fn r(&self, off: usize) -> u32 {
        self.m.read32(self.at(off))
    }
    pub(crate) fn w(&self, off: usize, v: u32) {
        self.m.write32(self.at(off), v)
    }

    pub(crate) fn hw_version(&self) -> (u32, u32) {
        let v = self.r(SOC_HW_VERSION);
        (v >> 8 & 0xf, v & 0xff)
    }

    fn global_reset(&self) {
        let v = self.r(SOC_GLOBAL_RESET);
        self.w(SOC_GLOBAL_RESET, v | 1);
        sleep_ms(10);
        self.w(SOC_GLOBAL_RESET, v & !1);
        sleep_ms(10);
    }

    /// Writes `v` until it reads back.
    fn stick(&self, off: usize, v: u32) {
        for _ in 0..5 {
            if self.r(off) == v {
                return;
            }
            self.w(off, v);
            sleep_ms(2);
        }
        justdrv::warn!("register {off:#x} keeps {:#x}, not {v:#x}", self.r(off));
    }

    /// The whole card back to its boot ROM.
    pub(crate) fn sw_reset(&self) {
        self.stick(PCIE_LTSSM, 0x111);
        let v = self.r(PCIE_HOT_RST);
        self.w(PCIE_HOT_RST, v | 0x10);
        sleep_ms(5);
        self.w(PCIE_INT_CLEAR, u32::MAX);
        let v = self.r(WLAON_QFPROM_PWR);
        self.w(WLAON_QFPROM_PWR, v & !4);
        if self.chip == Chip::Qca6390 {
            // The link's low power states need these on this chip.
            self.stick(PCIE_SYSCLK, 0x10);
            self.stick(PCIE_OSC_DTCT, 0x02);
            self.stick(PCIE_OSC_DTCT + 4, 0x52);
            self.stick(PCIE_OSC_DTCT + 0xc, 0xff);
        }
        for v in MHI_VECTORS {
            self.w(v, 0);
        }
        sleep_ms(10);
        self.w(WLAON_WARM_SW, 0);
        sleep_ms(10);
        // Reading the cause clears it.
        let _ = self.r(WLAON_RESET_CAUSE);
        self.global_reset();
        self.mhi_reset();
    }

    pub(crate) fn mhi_reset(&self) {
        self.w(MHI_CTRL, MHI_CTRL_RESET);
        sleep_ms(10);
    }

    /// The card no longer reads or writes our memory.
    pub(crate) fn stop(&self) {
        self.mhi_reset();
        let v = self.pci.read16(4);
        self.pci.write16(4, v & !(1 << 2));
        sleep_ms(1);
    }
}

/// DMA buffers of one size, carved out of 16 KiB blocks.
pub(crate) struct Pool {
    blocks: Vec<Dma>,
    per: usize,
    size: usize,
}

impl Pool {
    pub(crate) fn new(count: usize, size: usize) -> Result<Pool, Fail> {
        let block = size.max(16384);
        let per = block / size;
        let mut blocks = Vec::new();
        for _ in 0..count.div_ceil(per) {
            blocks.push(dma(block)?);
        }
        Ok(Pool { blocks, per, size })
    }

    pub(crate) fn phys(&self, i: usize) -> u64 {
        self.blocks[i / self.per].phys() + ((i % self.per) * self.size) as u64
    }

    #[allow(clippy::mut_from_ref)]
    pub(crate) fn buf(&self, i: usize) -> &mut [u8] {
        let o = (i % self.per) * self.size;
        &mut self.blocks[i / self.per].as_mut_slice()[o..o + self.size]
    }
}

pub(crate) fn dma(size: usize) -> Result<Dma, Fail> {
    Dma::new(size).ok_or(Fail("out of DMA memory", size as u32))
}
