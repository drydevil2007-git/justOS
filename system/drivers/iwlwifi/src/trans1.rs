//! The PCIe transport of the 9000 family (9260, 9560): the older one,
//! where the driver loads the firmware's sections itself through the
//! service DMA channel, sets the receive DMA up, and runs the scheduler
//! (its memory, the byte-count tables, the command queue) after ALIVE.
//!
//! Each run loads two images: INIT, which calibrates the radio and sends
//! the results, then RT, which gets them back; the card is stopped and
//! started again between them. The RT image also needs its paging memory.
//!
//! Registers and sequences come from the Linux iwlwifi driver (iwl-csr.h,
//! iwl-prph.h, iwl-fh.h, iwl-scd.h, pcie/trans.c, pcie/rx.c, pcie/tx.c,
//! fw/paging.c), Copyright(C) 2003-2024 Intel Corporation, licensed
//! "GPL-2.0 OR BSD-3-Clause" and used here under BSD-3-Clause; written
//! again in Rust, no code copied.

use crate::trans::*;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use iwl_fw::{legacy, rx, tx, Old, Section, TransCfg};
use justdrv::Dma;

// CSR and FH registers.
const HOST_INT_OPER_MODE: u32 = 1 << 31;
const RADIO_SI: u32 = 0x200;
// The single receive queue of the 7000 and 8000 families.
const FH_RSCSR_STTS_WPTR: usize = 0x1BC0;
const FH_RSCSR_RBDCB_BASE: usize = 0x1BC4;
const FH_RSCSR_WPTR: usize = 0x1BC8;
const FH_RSCSR_RDPTR: usize = 0x1BCC;
const FH_RCSR_CONFIG: usize = 0x1C00;
const FH_RCSR_RBDCB_WPTR: usize = 0x1C08;
const FH_RCSR_FLUSH: usize = 0x1C10;
const FH_RSSR_STATUS: usize = 0x1C44;
const FH_RSSR_IDLE: u32 = 0x0100_0000;
// The 7000 family's second CPU and the 8000 family's MAC address.
const LMPM_CPU2_HDR_ADDR: u32 = 0x1E7C;
const LMPM_CPU2_HDR_MEM: u32 = 0x0042_0400;
const WFMP_MAC_ADDR_0: u32 = 0xA03080;
const WFMP_MAC_ADDR_1: u32 = 0xA03084;
const MAC_SHADOW_REG_CTL2: usize = 0x0AC;
const RX_WAKE: u32 = 0xFFFF;
const HBUS_TARG_MEM_WADDR: usize = 0x410;
const HBUS_TARG_MEM_WDAT: usize = 0x418;
const FH_TFDIB_CTRL0: usize = 0x1948;
const FH_TFDIB_CTRL1: usize = 0x194C;
const FH_KW_MEM_ADDR: usize = 0x197C;
const FH_SRVC_SRAM_ADDR: usize = 0x19C8;
const FH_UCODE_LOAD_STATUS: usize = 0x1AF0;
const FH_TX_CONFIG: usize = 0x1D00;
const FH_SRVC_CONFIG: usize = 0x1E20;
const FH_SRVC_BUF_STS: usize = 0x1E28;
const FH_TX_CHICKEN: usize = 0x1E98;
const FH_TX_ENABLE: u32 = 0x8000_0000;
const FH_TX_CREDIT: u32 = 0x8;
const FH_TX_CIRQ_HOST_ENDTFD: u32 = 0x0010_0000;
/// The CSR_INT cause of a finished service DMA (FH_TX), and the MSI-X ones.
const INT_FH_TX: u32 = 1 << 27;
const MSIX_D2S: u32 = 1 << 16 | 1 << 17;

// Peripheral registers.
const WFPM_GP2: u32 = 0xA030B4;
const RELEASE_CPU_RESET: u32 = 0x300C;
const LMPM_CHICK: u32 = 0xA01FF8;
const DEVICE_SYSTEM_TIME: u32 = 0xA0206C;
const RFH_FRBDCB_BA: u32 = 0xA08000;
const RFH_FRBDCB_WIDX: u32 = 0xA08080;
const RFH_FRBDCB_RIDX: u32 = 0xA080C0;
const RFH_URBDCB_BA: u32 = 0xA08100;
const RFH_URBDCB_WIDX: u32 = 0xA08180;
const RFH_URBD_STTS: u32 = 0xA08200;
const RFH_GEN_CFG: u32 = 0xA09800;
const RFH_GEN_STATUS: u32 = 0xA09808;
const RFH_RXQ_ACTIVE: u32 = 0xA0980C;
const RFH_DMA_CFG: u32 = 0xA09820;
const SCD_SRAM_BASE: u32 = 0xA02C00;
const SCD_DRAM_BASE: u32 = 0xA02C08;
const SCD_TXFACT: u32 = 0xA02C10;
const SCD_GP_CTRL: u32 = 0xA02DA8;
const SCD_CHAINEXT_EN: u32 = 0xA02E44;
const SCD_AGGR_SEL: u32 = 0xA02E48;
const SCD_EN_CTRL: u32 = 0xA02E54;

/// The service channel moves at most this much at a time.
const CHUNK: usize = 0x20000;
/// The firmware's memory reached through LMPM_CHICK's extended space.
const EXTENDED: core::ops::RangeInclusive<u32> = 0x40000..=0x57FFF;

/// Queues and the scheduler's FIFOs (DQA).
pub const CMD_QUEUE: u16 = 0;
pub const AUX_QUEUE: u16 = 1;
pub const MGMT_QUEUE: u16 = 5;
pub const DATA_QUEUE: u16 = 10;

fn queue_rdptr(q: u16) -> u32 {
    if q < 20 { 0xA02C68 + 4 * q as u32 } else { 0xA02EB4 + 4 * q as u32 }
}
fn queue_status(q: u16) -> u32 {
    if q < 20 { 0xA02D0C + 4 * q as u32 } else { 0xA02F34 + 4 * q as u32 }
}
fn cbbc(q: u16) -> usize {
    match q {
        0..16 => 0x19D0 + 4 * q as usize,
        16..20 => 0x1BF0 + 4 * (q as usize - 16),
        _ => 0x1B20 + 4 * (q as usize - 20),
    }
}

/// A ring of 256 TFDs with fewer buffers (the window).
pub struct Queue1 {
    pub id: u16,
    tfds: Dma,
    bufs: Vec<Dma>,
    wp: u32,
    rd: u32,
}

impl Queue1 {
    fn new(id: u16, window: usize) -> Option<Queue1> {
        let tfds = Dma::new(legacy::RING as usize * legacy::TFD_LEN)?;
        let mut bufs = Vec::with_capacity(window);
        for _ in 0..window {
            bufs.push(Dma::new(4096)?);
        }
        Some(Queue1 { id, tfds, bufs, wp: 0, rd: 0 })
    }
    fn used(&self) -> u32 {
        self.wp.wrapping_sub(self.rd) & (legacy::RING - 1)
    }
    pub fn free(&self) -> u32 {
        (self.bufs.len() as u32 - 1).saturating_sub(self.used())
    }
    fn buf(&self, i: u32) -> &Dma {
        &self.bufs[i as usize & (self.bufs.len() - 1)]
    }
    fn reset(&mut self) {
        self.tfds.as_mut_slice().fill(0);
        self.wp = 0;
        self.rd = 0;
    }
}

pub struct Trans1 {
    pub csr: Csr,
    pub cfg: TransCfg,
    pub msix: bool,
    pub hw_rev: u32,
    rx_free: Dma,
    rx_used: Dma,
    rx_status: Dma,
    rx_bufs: Vec<Dma>,
    rx_read: usize,
    rx_write: usize,
    cmd: Queue1,
    /// The auxiliary, management and data queues.
    pub queues: Vec<Queue1>,
    kw: Dma,
    bc: Dma,
    scd_base: u32,
    /// The paging blocks, kept while the card runs.
    keep: Vec<Dma>,
    pub pending: VecDeque<Pkt>,
    pub fw_errors: u32,
    /// The firmware or the card failed: commands are not even tried.
    pub dead: bool,

}

impl Drop for Trans1 {
    /// Before its memory goes back: the card would go on writing there.
    fn drop(&mut self) {
        self.stop();
    }
}

impl Trans1 {
    pub fn new(csr: Csr, cfg: TransCfg, msix: bool, hw_rev: u32) -> Result<Trans1, Fail> {
        let mem = |what| Fail("DMA memory for the rings", what);
        let rx_free = Dma::new(RX_COUNT * 8).ok_or(mem(1))?;
        let rx_used = Dma::new(RX_COUNT * 4).ok_or(mem(2))?;
        let rx_status = Dma::new(4096).ok_or(mem(3))?;
        // One buffer per descriptor (the single queue of the older cards
        // uses all of them; the multi-queue one one less).
        let mut rx_bufs = Vec::with_capacity(RX_COUNT);
        for _ in 0..RX_COUNT {
            rx_bufs.push(Dma::new(rx::RB_SIZE).ok_or(Fail("DMA memory for the receive buffers", rx_bufs.len() as u32))?);
        }
        let cmd = Queue1::new(CMD_QUEUE, 32).ok_or(mem(4))?;
        let mut queues = Vec::new();
        for id in [AUX_QUEUE, MGMT_QUEUE, DATA_QUEUE] {
            queues.push(Queue1::new(id, 64).ok_or(mem(5))?);
        }
        let kw = Dma::new(4096).ok_or(mem(6))?;
        let bc = Dma::new(legacy::QUEUES * legacy::BC_QUEUE_LEN).ok_or(mem(7))?;
        Ok(Trans1 {
            csr,
            cfg,
            msix,
            hw_rev,
            rx_free,
            rx_used,
            rx_status,
            rx_bufs,
            rx_read: 0,
            rx_write: 0,
            cmd,
            queues,
            kw,
            bc,
            scd_base: 0,
            keep: Vec::new(),
            pending: VecDeque::new(),
            fw_errors: 0,
            dead: false,
        })
    }

    pub fn irq(&self) -> Irq {
        Irq::new(self.csr, self.msix)
    }

    fn grabbed<R>(&self, f: impl FnOnce(&Csr) -> R) -> Result<R, Fail> {
        let csr = &self.csr;
        if !csr.grab() {
            csr.release();
            return Err(Fail("MAC access (GP_CNTRL)", csr.r32(GP_CNTRL)));
        }
        let r = f(csr);
        csr.release();
        Ok(r)
    }

    fn disable_interrupts(&self) {
        if self.msix {
            self.csr.w32(MSIX_FH_MASK, !0);
            self.csr.w32(MSIX_HW_MASK, !0);
        } else {
            self.csr.w32(INT_MASK, 0);
            self.csr.w32(INT, !0);
            self.csr.w32(FH_INT_STATUS, !0);
        }
    }

    fn enable_fw_load_int(&self) {
        if self.msix {
            self.csr.w32(MSIX_HW_MASK, !HW_ALIVE);
            self.csr.w32(MSIX_FH_MASK, !(MSIX_D2S | 1));
        } else {
            self.csr.w32(INT_MASK, INT_ALIVE | INT_FH_RX | INT_FH_TX);
        }
    }

    // The receive ring (multi-queue receive DMA, queue 0 only).

    fn restock_one(&mut self, vid: usize) {
        let addr = self.rx_bufs[vid - 1].phys();
        self.rx_free.write::<u64>(self.rx_write * 8, addr | vid as u64);
        self.rx_write = (self.rx_write + 1) & (RX_COUNT - 1);
    }

    fn rx_kick(&self) {
        let at = if self.cfg.old != Old::No { FH_RSCSR_WPTR } else { RFH_Q0_FRBDCB_WIDX_TRG };
        self.csr.w32(at, (self.rx_write & !7) as u32);
    }

    /// The single receive queue (7000, 8000): descriptor i always holds
    /// buffer i; the card fills them up to the write pointer.
    fn rx_init_old(&mut self) -> Result<(), Fail> {
        self.rx_status.as_mut_slice().fill(0);
        for (i, b) in self.rx_bufs.iter().enumerate() {
            b.as_mut_slice()[..8].fill(0);
            self.rx_free.write::<u32>(i * 4, (b.phys() >> 8) as u32);
        }
        self.rx_read = 0;
        self.rx_write = RX_COUNT - 1;
        let (bd, status) = (self.rx_free.phys(), self.rx_status.phys());
        self.grabbed(|c| {
            c.w32(FH_RCSR_CONFIG, 0);
            c.w32(FH_RCSR_RBDCB_WPTR, 0);
            c.w32(FH_RCSR_FLUSH, 0);
            c.w32(FH_RSCSR_RDPTR, 0);
            c.w32(FH_RSCSR_WPTR, 0);
            c.w32(FH_RSCSR_RBDCB_BASE, (bd >> 8) as u32);
            c.w32(FH_RSCSR_STTS_WPTR, (status >> 4) as u32);
            // Enabled, an empty FIFO ignored, interrupts to the host, 4 KiB
            // buffers, the 0x11 timeout, 2^8 descriptors.
            c.w32(FH_RCSR_CONFIG, 0x8000_0000 | 4 | 0x1000 | 0x11 << 4 | 8 << 20);
        })?;
        self.csr.w8(INT_COALESCING, 0x40);
        if let Old::F7000 { hiom: true } = self.cfg.old {
            self.csr.set(INT_COALESCING, HOST_INT_OPER_MODE);
        }
        self.rx_kick();
        Ok(())
    }

    fn rx_poll_old(&mut self) -> usize {
        let closed = (self.rx_status.read::<u16>(0) as usize & 0xFFF) & (RX_COUNT - 1);
        if self.rx_read == closed {
            return 0;
        }
        let mut n = 0;
        while self.rx_read != closed {
            let i = self.rx_read;
            for p in rx::packets(self.rx_bufs[i].as_slice(), false) {
                self.pending.push_back(Pkt { group: p.group, cmd: p.cmd, seq: p.seq, data: p.data.to_vec() });
                n += 1;
            }
            self.rx_bufs[i].as_mut_slice()[..8].fill(0);
            self.rx_read = (i + 1) & (RX_COUNT - 1);
        }
        self.rx_write = (closed + RX_COUNT - 1) & (RX_COUNT - 1);
        self.rx_kick();
        n
    }

    fn rx_init(&mut self) -> Result<(), Fail> {
        if self.cfg.old != Old::No {
            return self.rx_init_old();
        }
        self.rx_free.as_mut_slice().fill(0);
        self.rx_used.as_mut_slice().fill(0);
        self.rx_status.as_mut_slice().fill(0);
        self.rx_read = 0;
        self.rx_write = 0;
        for vid in 1..RX_COUNT {
            self.restock_one(vid);
        }
        let (free, used, status) = (self.rx_free.phys(), self.rx_used.phys(), self.rx_status.phys());
        let chunk128 = !self.cfg.integrated as u32;
        self.grabbed(|c| {
            c.prph_write_nograb(RFH_DMA_CFG, 0);
            c.prph_write_nograb(RFH_RXQ_ACTIVE, 0);
            for (at, a) in [(RFH_FRBDCB_BA, free), (RFH_URBDCB_BA, used), (RFH_URBD_STTS, status)] {
                c.prph_write_nograb(at, a as u32);
                c.prph_write_nograb(at + 4, (a >> 32) as u32);
            }
            c.prph_write_nograb(RFH_FRBDCB_WIDX, 0);
            c.prph_write_nograb(RFH_FRBDCB_RIDX, 0);
            c.prph_write_nograb(RFH_URBDCB_WIDX, 0);
            // Enabled, 4 KiB buffers, at least 4 of 8 free, drop the too
            // large, 256 descriptors.
            c.prph_write_nograb(RFH_DMA_CFG, 1 << 31 | 4 << 16 | 3 << 24 | 1 << 26 | 8 << 20);
            c.prph_write_nograb(RFH_GEN_CFG, 3 | chunk128 << 4);
            c.prph_write_nograb(RFH_RXQ_ACTIVE, 1 | 1 << 16);
        })?;
        self.csr.w8(INT_COALESCING, 0x40);
        self.csr.set(MAC_SHADOW_REG_CTL2, RX_WAKE);
        self.rx_kick();
        Ok(())
    }

    pub fn rx_poll(&mut self) -> usize {
        if self.cfg.old != Old::No {
            return self.rx_poll_old();
        }
        let closed = (self.rx_status.read::<u16>(0) as usize & 0xFFF) & (RX_COUNT - 1);
        let mut n = 0;
        let mut restocked = false;
        while self.rx_read != closed {
            let i = self.rx_read;
            let vid = (self.rx_used.read::<u32>(i * 4) & 0xFFF) as usize;
            self.rx_read = (i + 1) & (RX_COUNT - 1);
            if vid == 0 || vid >= RX_COUNT {
                justdrv::warn!("receive: bad buffer id {vid} at {i}");
                continue;
            }
            for p in rx::packets(self.rx_bufs[vid - 1].as_slice(), false) {
                self.pending.push_back(Pkt { group: p.group, cmd: p.cmd, seq: p.seq, data: p.data.to_vec() });
                n += 1;
            }
            self.rx_bufs[vid - 1].as_mut_slice()[..8].fill(0);
            self.restock_one(vid);
            restocked = true;
        }
        if restocked {
            self.rx_kick();
        }
        n
    }

    pub fn next(&mut self) -> Option<Pkt> {
        if self.pending.is_empty() {
            self.rx_poll();
        }
        self.pending.pop_front()
    }

    pub fn wait_for(&mut self, id: (u8, u8), ms: u64) -> Option<Pkt> {
        let start = justdrv::time_ms();
        loop {
            if let Some(i) = self.pending.iter().position(|p| p.id() == id) {
                return self.pending.remove(i);
            }
            if justdrv::time_ms() - start >= ms {
                return None;
            }
            if self.rx_poll() == 0 {
                justdrv::yield_now();
            }
        }
    }

    // The transmit side before the firmware runs.

    fn tx_init(&mut self) -> Result<(), Fail> {
        self.cmd.reset();
        for q in &mut self.queues {
            q.reset();
        }
        self.bc.as_mut_slice().fill(0);
        let kw = self.kw.phys();
        let rings: Vec<(u16, u64)> = core::iter::once(&self.cmd).chain(self.queues.iter()).map(|q| (q.id, q.tfds.phys())).collect();
        self.grabbed(|c| {
            c.prph_write_nograb(SCD_TXFACT, 0);
            c.w32(FH_KW_MEM_ADDR, (kw >> 4) as u32);
            for &(id, phys) in &rings {
                c.w32(cbbc(id), (phys >> 8) as u32);
            }
            let v = c.prph_read_nograb(SCD_GP_CTRL);
            c.prph_write_nograb(SCD_GP_CTRL, v | 1 << 18 | 1);
        })
    }

    /// Copies one chunk into the card through the service channel and
    /// waits until it is there.
    fn load_chunk(&self, dst: u32, buf: &Dma, len: usize) -> Result<(), Fail> {
        let p = buf.phys();
        let (cause, bits) = if self.msix { (MSIX_FH_CAUSES, MSIX_D2S) } else { (INT, INT_FH_TX) };
        self.csr.w32(cause, bits);
        self.grabbed(|c| {
            c.w32(FH_SRVC_CONFIG, 0);
            c.w32(FH_SRVC_SRAM_ADDR, dst);
            c.w32(FH_TFDIB_CTRL0, p as u32);
            c.w32(FH_TFDIB_CTRL1, ((p >> 32) as u32) << 28 | len as u32);
            c.w32(FH_SRVC_BUF_STS, 1 << 20 | 1 << 12 | 3);
            c.w32(FH_SRVC_CONFIG, FH_TX_ENABLE | FH_TX_CIRQ_HOST_ENDTFD);
        })?;
        let done = justdrv::wait_until(5000, || {
            let v = self.csr.r32(cause);
            v != !0 && v & bits != 0
        });
        self.csr.w32(cause, bits);
        if !done {
            return Err(Fail("firmware chunk not taken (address)", dst));
        }
        Ok(())
    }

    fn load_section(&self, s: &Section<'_>, buf: &Dma) -> Result<(), Fail> {
        for (i, part) in s.data.chunks(CHUNK).enumerate() {
            let dst = s.offset + (i * CHUNK) as u32;
            buf.as_mut_slice()[..part.len()].copy_from_slice(part);
            let ext = EXTENDED.contains(&dst);
            if ext {
                self.csr.prph_set(LMPM_CHICK, 1)?;
            }
            let r = self.load_chunk(dst, buf, part.len());
            if ext {
                self.csr.prph_clear(LMPM_CHICK, 1)?;
            }
            r?;
        }
        Ok(())
    }

    fn load_image(&self, img: &legacy::Image<'_>) -> Result<(), Fail> {
        let csr = &self.csr;
        let buf = Dma::new(CHUNK).ok_or(Fail("DMA memory", CHUNK as u32))?;
        if let Old::F7000 { .. } = self.cfg.old {
            // No load status: the sections, the second CPU's header, then
            // the CPU released from reset.
            for s in img.cpu1.iter() {
                self.load_section(s, &buf)?;
            }
            if !img.cpu2.is_empty() {
                csr.prph_write(LMPM_CPU2_HDR_ADDR, LMPM_CPU2_HDR_MEM)?;
                for s in img.cpu2.iter() {
                    self.load_section(s, &buf)?;
                }
            }
            csr.w32(RESET, 0);
            return Ok(());
        }
        csr.prph_write(WFPM_GP2, 0x0101_0101)?;
        csr.prph_write(RELEASE_CPU_RESET, 1 << 24)?;
        for (shift, list, all) in [(0, &img.cpu1, 0xFFFFu32), (16, &img.cpu2, 0xFFFF_FFFF)] {
            let mut sec_num = 1u32;
            for s in list.iter() {
                self.load_section(s, &buf)?;
                self.grabbed(|c| c.w32(FH_UCODE_LOAD_STATUS, c.r32(FH_UCODE_LOAD_STATUS) | sec_num << shift))?;
                sec_num = sec_num << 1 | 1;
            }
            self.grabbed(|c| c.w32(FH_UCODE_LOAD_STATUS, all))?;
        }
        Ok(())
    }

    /// Loads an image (INIT or RT) and waits for ALIVE.
    pub fn start_fw(&mut self, sections: &[Section<'_>], phy_config: u32) -> Result<legacy::Alive, Fail> {
        let img = legacy::split(sections).map_err(|e| Fail(e, 0))?;
        let csr = self.csr;
        csr.prepare_card_hw()?;
        csr.w32(INT, !0);
        self.disable_interrupts();
        if csr.r32(GP_CNTRL) & HW_RF_KILL_SW == 0 {
            return Err(Fail("the radio is switched off (hardware RF kill)", csr.r32(GP_CNTRL)));
        }
        csr.w32(UCODE_DRV_GP1_CLR, SW_BIT_RFKILL);
        csr.w32(UCODE_DRV_GP1_CLR, CMD_BLOCKED);
        csr.w32(INT, !0);

        // nic_init: power, the radio's configuration, the rings.
        let seven = matches!(self.cfg.old, Old::F7000 { .. });
        if self.cfg.old == Old::No {
            csr.apm_init()?;
            csr.conf_interrupts(self.msix)?;
        } else {
            csr.apm_init_old(self.cfg.old)?;
        }
        if seven {
            // Powered from the main supply (set_pwr).
            csr.prph_clear(APMG_PS_CTRL, 0x0300_0000)?;
        }
        let p = phy_config;
        let mut v = (self.hw_rev & 0xF) | (p & 3) << 10 | ((p >> 2) & 3) << 14 | ((p >> 4) & 3) << 12;
        if seven {
            v |= RADIO_SI;
        }
        let mask = 0xF | 0xC00 | 0xC000 | 0x3000 | 0x100 | 0x200 | 0x80;
        csr.w32(HW_IF_CONFIG, (csr.r32(HW_IF_CONFIG) & !mask) | v);
        self.rx_init()?;
        self.tx_init()?;
        csr.set(MAC_SHADOW_REG_CTRL, 0x800F_FFFF);

        self.enable_fw_load_int();
        csr.w32(UCODE_DRV_GP1_CLR, SW_BIT_RFKILL);
        self.load_image(&img)?;
        let Some(pkt) = self.wait_for(rx::ALIVE, 1000) else {
            return Err(Fail("ALIVE notification", csr.r32(GP_CNTRL)));
        };
        let alive = legacy::alive(&pkt.data).ok_or(Fail("ALIVE notification too short", pkt.data.len() as u32))?;
        if !alive.ok {
            return Err(Fail("ALIVE says the firmware failed (status)", u16::from_le_bytes([pkt.data[0], pkt.data[1]]) as u32));
        }
        self.tx_start(alive.scd_base)?;
        Ok(alive)
    }

    fn write_mem(&self, addr: u32, words: &[u32]) -> Result<(), Fail> {
        self.grabbed(|c| {
            c.w32(HBUS_TARG_MEM_WADDR, addr);
            for &w in words {
                c.w32(HBUS_TARG_MEM_WDAT, w);
            }
        })
    }

    /// The scheduler after ALIVE: its memory cleared, the byte-count
    /// tables, the command queue on its FIFO, the FIFOs and DMA channels on.
    fn tx_start(&mut self, alive_base: u32) -> Result<(), Fail> {
        let csr = self.csr;
        let base = csr.prph_read(SCD_SRAM_BASE)?;
        if alive_base != 0 && alive_base != base {
            justdrv::warn!("scheduler base: ALIVE says {alive_base:#x}, the register {base:#x}");
        }
        self.scd_base = base;
        let clear = ((0x7E0 + legacy::QUEUES as u32 * 2) & 0xFFFC) - 0x600;
        self.write_mem(base + 0x600, &alloc::vec![0; clear as usize / 4])?;
        csr.prph_write(SCD_DRAM_BASE, (self.bc.phys() >> 10) as u32)?;
        csr.prph_write(SCD_CHAINEXT_EN, 0)?;

        // The command queue, FIFO 7.
        let q = CMD_QUEUE;
        csr.prph_write(SCD_EN_CTRL, 0)?;
        csr.prph_write(queue_status(q), 1 << 19)?;
        csr.prph_clear(SCD_AGGR_SEL, 1 << q)?;
        self.cmd.wp = 0;
        self.cmd.rd = 0;
        self.grabbed(|c| c.w32(TARG_WRPTR, (q as u32) << 8))?;
        csr.prph_write(queue_rdptr(q), 0)?;
        self.write_mem(base + 0x600 + 8 * q as u32, &[0, 64 | 64 << 16])?;
        csr.prph_write(queue_status(q), 1 << 3 | legacy::FIFO_CMD as u32 | 1 << 4 | 0x017F_0000)?;
        csr.prph_write(SCD_EN_CTRL, 1 << q)?;

        csr.prph_write(SCD_TXFACT, 0xFF)?;
        self.grabbed(|c| {
            for ch in 0..8 {
                c.w32(FH_TX_CONFIG + 0x20 * ch, FH_TX_ENABLE | FH_TX_CREDIT);
            }
            c.w32(FH_TX_CHICKEN, c.r32(FH_TX_CHICKEN) | 2);
        })?;
        if let Old::F7000 { .. } = self.cfg.old {
            // L1 allowed again now that the scheduler runs.
            csr.prph_clear(APMG_PCIDEV_STT, APMG_L1_ACT_DIS)?;
        }
        Ok(())
    }

    /// Stops the card between the INIT and the RT image: the DMA, the bus
    /// master, a reset. `start_hw` brings it up again.
    pub fn stop(&mut self) {
        self.disable_interrupts();
        let _ = self.grabbed(|c| {
            c.prph_write_nograb(SCD_TXFACT, 0);
            for ch in 0..8 {
                c.w32(FH_TX_CONFIG + 0x20 * ch, 0);
            }
        });
        let old = self.cfg.old != Old::No;
        let _ = self.grabbed(|c| {
            let start = justdrv::time_ms();
            if old {
                c.w32(FH_RCSR_CONFIG, 0);
                while justdrv::time_ms() - start < 2 && c.r32(FH_RSSR_STATUS) & FH_RSSR_IDLE == 0 {}
            } else {
                c.prph_write_nograb(RFH_DMA_CFG, 0);
                while justdrv::time_ms() - start < 2 && c.prph_read_nograb(RFH_GEN_STATUS) & (1 << 31) == 0 {}
            }
        });
        self.csr.stop_master();
        self.csr.sw_reset();
        self.pending.clear();
        self.keep.clear();
    }

    /// The RT image's paging memory: the CSS block, then the pages in 32
    /// KiB blocks; returns the FW_PAGING_BLOCK_CMD payload.
    pub fn paging(&mut self, img: &legacy::Image<'_>, paging_size: u32) -> Result<Vec<u8>, Fail> {
        let [css, data] = img.paging[..] else { return Err(Fail("no paging sections in the image", img.paging.len() as u32)) };
        if css.len() > legacy::PAGE {
            return Err(Fail("paging CSS section too long", css.len() as u32));
        }
        let (blocks, _) = legacy::paging_layout(paging_size);
        let mut addrs = Vec::new();
        let d = dma_from(css)?;
        addrs.push(d.phys());
        self.keep.push(d);
        for b in 0..blocks as usize {
            let from = (b * legacy::PAGING_BLOCK).min(data.len());
            let to = ((b + 1) * legacy::PAGING_BLOCK).min(data.len());
            let d = Dma::new(legacy::PAGING_BLOCK).ok_or(Fail("DMA memory for paging", b as u32))?;
            d.as_mut_slice()[..to - from].copy_from_slice(&data[from..to]);
            addrs.push(d.phys());
            self.keep.push(d);
        }
        Ok(legacy::paging_cmd(paging_size, &addrs))
    }

    /// The 8000 family's MAC address, in the WFMP registers.
    pub fn wfmp_mac(&self) -> Result<[u8; 6], Fail> {
        Ok(legacy::wfmp_mac(self.csr.prph_read(WFMP_MAC_ADDR_0)?, self.csr.prph_read(WFMP_MAC_ADDR_1)?))
    }

    /// The card's clock (µs), for time events.
    pub fn device_time(&self) -> u32 {
        self.csr.prph_read(DEVICE_SYSTEM_TIME).unwrap_or(0)
    }

    /// Sends a host command and returns its response's payload. Group 0
    /// takes the short header, the others the wide one.
    pub fn send_cmd(&mut self, group: u8, cmd: u8, version: u8, payload: &[u8]) -> Result<Vec<u8>, Fail> {
        if self.dead {
            return Err(Fail("the firmware stopped working (restart the computer)", 0));
        }
        // The 7000 family's APMG may sleep under a command: the MAC is
        // kept awake until its answer (apmg_wake_up_wa).
        let hold = matches!(self.cfg.old, Old::F7000 { .. });
        if hold && !self.csr.grab() {
            self.csr.release();
            return Err(Fail("MAC access for a command (GP_CNTRL)", self.csr.r32(GP_CNTRL)));
        }
        let r = self.send_cmd_awake(group, cmd, version, payload);
        if hold {
            self.csr.release();
        }
        r
    }

    fn send_cmd_awake(&mut self, group: u8, cmd: u8, version: u8, payload: &[u8]) -> Result<Vec<u8>, Fail> {
        let csr = self.csr;
        let q = &mut self.cmd;
        if q.free() == 0 {
            q.rd = q.wp;
        }
        let idx = q.wp;
        let hdr: Vec<u8> = if group == 0 { legacy::short_header(cmd, idx as u16).to_vec() } else { tx::cmd_header(group, cmd, idx as u16, payload.len(), version).to_vec() };
        let len = hdr.len() + payload.len();
        if len > 4096 {
            return Err(Fail("command too long", len as u32));
        }
        let buf = q.buf(idx);
        let b = buf.as_mut_slice();
        b[..hdr.len()].copy_from_slice(&hdr);
        b[hdr.len()..len].copy_from_slice(payload);
        let p = buf.phys();
        let first = len.min(legacy::FIRST_TB);
        let mut tbs = alloc::vec![(p, first as u16)];
        if len > first {
            tbs.push((p + first as u64, (len - first) as u16));
        }
        let slot = idx as usize;
        legacy::tfd(&mut q.tfds.as_mut_slice()[slot * legacy::TFD_LEN..], &tbs);
        q.wp = (idx + 1) & (legacy::RING - 1);
        csr.w32(TARG_WRPTR, q.wp | (CMD_QUEUE as u32) << 8);

        let start = justdrv::time_ms();
        let want = (idx & 0xFF) as u16;
        loop {
            let hit = self.pending.iter().position(|p| p.cmd == cmd && p.seq & 0x8000 == 0 && (p.seq >> 8) & 0x1F == 0 && p.seq & 0xFF == want);
            if let Some(i) = hit {
                self.cmd.rd = self.cmd.wp;
                return Ok(self.pending.remove(i).unwrap().data);
            }
            if let Some(i) = self.pending.iter().position(|p| p.id() == rx::FW_ERROR) {
                let p = self.pending.remove(i).unwrap();
                self.fw_errors += 1;
                let code = p.data.get(..4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).unwrap_or(0);
                self.cmd.rd = self.cmd.wp;
                return Err(Fail("the firmware reported an error", code));
            }
            if justdrv::time_ms() - start >= CMD_TIMEOUT_MS {
                self.cmd.rd = self.cmd.wp;
                self.dead = true;
                return Err(Fail("no response (GP_CNTRL)", csr.r32(GP_CNTRL)));
            }
            if self.rx_poll() == 0 {
                justdrv::yield_now();
            }
        }
    }

    /// A data queue starts at `ssn` (before SCD_QUEUE_CFG enables it).
    pub fn enable_queue(&mut self, id: u16, ssn: u16) -> Result<(), Fail> {
        let q = self.queues.iter_mut().find(|q| q.id == id).ok_or(Fail("no such queue", id as u32))?;
        q.tfds.as_mut_slice().fill(0);
        q.wp = ssn as u32 & (legacy::RING - 1);
        q.rd = q.wp;
        let v = q.wp | (id as u32) << 8;
        self.grabbed(|c| c.w32(TARG_WRPTR, v))
    }

    /// Sends an 802.11 frame on queue `id`.
    pub fn tx(&mut self, id: u16, frame: &[u8], mut p: legacy::TxParams) -> Result<(), &'static str> {
        let csr = self.csr;
        let bc_at = id as usize * legacy::BC_QUEUE_LEN;
        let bc = &self.bc;
        let q = self.queues.iter_mut().find(|q| q.id == id).ok_or("no such queue")?;
        if q.free() == 0 {
            return Err("queue full");
        }
        let hdr = tx::hdr_len(frame);
        if hdr == 0 || hdr > frame.len() {
            return Err("frame too short");
        }
        let idx = q.wp;
        let buf = q.buf(idx);
        let phys = buf.phys();
        p.scratch = phys + 4 + 8;
        let cmd = legacy::tx_cmd(frame.len(), &frame[..hdr], &p);
        let tb1 = legacy::tx_tb1_len(hdr);
        let head = legacy::FIRST_TB + tb1;
        let payload_at = head.next_multiple_of(64);
        let plen = frame.len() - hdr;
        if payload_at + plen > buf.len() {
            return Err("frame too long");
        }
        let b = buf.as_mut_slice();
        b[..head].fill(0);
        b[..4].copy_from_slice(&tx::tx_header(id, idx as u16));
        b[4..4 + cmd.len()].copy_from_slice(&cmd);
        b[payload_at..payload_at + plen].copy_from_slice(&frame[hdr..]);
        let mut tbs = alloc::vec![(phys, legacy::FIRST_TB as u16), (phys + legacy::FIRST_TB as u64, tb1 as u16)];
        if plen > 0 {
            tbs.push((phys + payload_at as u64, plen as u16));
        }
        let slot = idx as usize;
        legacy::tfd(&mut q.tfds.as_mut_slice()[slot * legacy::TFD_LEN..], &tbs);
        let e = legacy::byte_count(frame.len(), p.sta);
        bc.write::<u16>(bc_at + slot * 2, e);
        if slot < 64 {
            bc.write::<u16>(bc_at + (256 + slot) * 2, e);
        }
        q.wp = (idx + 1) & (legacy::RING - 1);
        csr.w32(TARG_WRPTR, q.wp | (id as u32) << 8);
        Ok(())
    }

    /// A TX response: the firmware is done with the queue's TFDs before
    /// `ssn`.
    pub fn reclaim(&mut self, id: u16, ssn: u16) {
        if ssn == u16::MAX {
            return;
        }
        if let Some(q) = self.queues.iter_mut().find(|q| q.id == id) {
            let to = ssn as u32 & (legacy::RING - 1);
            if to.wrapping_sub(q.rd) & (legacy::RING - 1) <= q.used() {
                q.rd = to;
            }
        }
    }
}
