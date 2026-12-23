//! The card itself: its registers (through the map of `mt76_fw::locate`,
//! or `locate_7925`, or on a USB dongle vendor requests), the DMA rings
//! or the bulk endpoints, the messages to its MCU and the firmware
//! download.
//!
//! The sequences follow the Linux mt76 driver (mt7921/pci.c, pci_mcu.c,
//! mt7925/pci.c, pci_mac.c, mt792x_dma.c, mt792x_core.c, mt76_connac2
//! firmware loader, dma.c; mt792x_usb.c, mt7921/usb.c, mt7925/usb.c,
//! usb.c for the dongles),
//! Copyright (C) 2016-2024 MediaTek Inc. and others, ISC licence; written
//! again in Rust, no code copied.

use alloc::vec::Vec;
use justdrv::usb::{Setup, UsbInterface, DIR_IN, TYPE_VENDOR};
use justdrv::{Dma, Mmio, Status, E_GONE, E_TIMEOUT};
use mt76_fw::usb as u;
use mt76_fw::{self as fw, reg, Cmd, Packet, Where};

/// What went wrong, and a number that says more.
#[derive(Debug, Clone, Copy)]
pub struct Fail(pub &'static str, pub u32);

pub type Res<T> = Result<T, Fail>;

/// A USB dongle's interface and bulk endpoints.
pub struct UsbIo {
    iface: &'static UsbInterface,
    /// Bulk IN: data (and, once set so, events), then MCU responses.
    ep_in: [u8; 2],
    n_in: usize,
    /// Bulk OUT: commands, BE, BK, VI, VO, HCCA.
    ep_out: [u8; 6],
    n_out: usize,
}

impl UsbIo {
    pub fn new(iface: &'static UsbInterface, ins: &[u8], outs: &[u8]) -> UsbIo {
        let mut ep_in = [0u8; 2];
        let mut ep_out = [0u8; 6];
        for (d, s) in ep_in.iter_mut().zip(ins) {
            *d = *s;
        }
        for (d, s) in ep_out.iter_mut().zip(outs) {
            *d = *s;
        }
        UsbIo { iface, ep_in, n_in: ins.len().min(2), ep_out, n_out: outs.len().min(6) }
    }

    /// A vendor request, tried three times as Linux does ten.
    fn vendor(&self, req: u8, rt: u8, value: u16, index: u16, data: &mut [u8]) -> Status {
        let mut r = 0;
        for _ in 0..3 {
            let s = Setup::new(rt, req, value, index, data.len() as u16);
            // SAFETY: the host controller keeps the interface while the
            // device exists (afterwards the call fails); `data` holds
            // `length` bytes.
            r = unsafe { (self.iface.control)(self.iface.ctx, &s, data.as_mut_ptr(), 300) };
            if r >= 0 || r == E_GONE {
                return r;
            }
            justdrv::sleep_ms(5);
        }
        r
    }

    fn read(&self, req: u8, kind: u8, addr: u32) -> u32 {
        let mut b = [0u8; 4];
        if self.vendor(req, DIR_IN | TYPE_VENDOR | kind, (addr >> 16) as u16, addr as u16, &mut b) == 4 {
            u32::from_le_bytes(b)
        } else {
            u32::MAX
        }
    }

    fn write(&self, req: u8, kind: u8, addr: u32, v: u32) {
        let mut b = v.to_le_bytes();
        self.vendor(req, TYPE_VENDOR | kind, (addr >> 16) as u16, addr as u16, &mut b);
    }

    /// Asks the dongle to power the Wi-Fi part on.
    pub fn power_on(&self) -> bool {
        self.vendor(u::VEND_POWER_ON, TYPE_VENDOR | u::TYPE_CHIP, 0, 1, &mut []) >= 0
    }

    /// One bulk OUT transfer on endpoint `index` (see `fw::usb::EP_OUT_*`).
    pub fn send(&self, index: usize, buf: &mut [u8]) -> Result<(), &'static str> {
        let ep = self.ep_out[index.min(self.n_out.max(1) - 1)];
        // SAFETY: as in `vendor`; `buf` holds `len` bytes.
        let r = unsafe { (self.iface.transfer)(self.iface.ctx, ep, buf.as_mut_ptr(), buf.len() as u32, 1000) };
        if r < 0 || r as usize != buf.len() {
            return Err("USB transfer failed");
        }
        Ok(())
    }

    /// One bulk IN transfer on endpoint `index`: the bytes, or an error
    /// (E_TIMEOUT when nothing came).
    fn receive(&self, index: usize, buf: &mut [u8], timeout_ms: u32) -> Status {
        // SAFETY: as above.
        unsafe { (self.iface.transfer)(self.iface.ctx, self.ep_in[index], buf.as_mut_ptr(), buf.len() as u32, timeout_ms) }
    }

    fn clear(&self, index: usize) {
        // SAFETY: as above.
        unsafe { (self.iface.clear_halt)(self.iface.ctx, self.ep_in[index]) };
    }
}

/// How the registers are reached.
pub enum Io {
    Mmio(Mmio),
    Usb(UsbIo),
}

/// BAR 0 and the L1 window, or the USB vendor requests.
pub struct Regs {
    pub io: Io,
    /// How much of the BAR is mapped.
    size: usize,
    /// The MT7925's map and window.
    pub c3: bool,
    window: u16,
}

impl Regs {
    pub fn new(bar: Mmio, size: usize, c3: bool) -> Regs {
        Regs { io: Io::Mmio(bar), size, c3, window: 0xffff }
    }

    pub fn usb(usb: UsbIo, c3: bool) -> Regs {
        Regs { io: Io::Usb(usb), size: 0, c3, window: 0xffff }
    }

    /// The BAR, on a PCIe card.
    pub fn mmio(&self) -> Option<Mmio> {
        match self.io {
            Io::Mmio(b) => Some(b),
            Io::Usb(_) => None,
        }
    }

    pub fn is_usb(&self) -> bool {
        matches!(self.io, Io::Usb(_))
    }

    /// The USB block's own registers (a dongle only).
    pub fn uhw_rr(&self, addr: u32) -> u32 {
        match &self.io {
            Io::Usb(x) => x.read(u::VEND_DEV_MODE, u::TYPE_UHW, addr),
            Io::Mmio(_) => u32::MAX,
        }
    }

    pub fn uhw_wr(&self, addr: u32, v: u32) {
        if let Io::Usb(x) = &self.io {
            x.write(u::VEND_WRITE, u::TYPE_UHW, addr, v);
        }
    }

    /// Where `addr` is in the mapped BAR, or `None`.
    pub fn offset(&self, addr: u32) -> Option<usize> {
        if self.is_usb() {
            return None;
        }
        match fw::locate_for(self.c3, addr)? {
            Where::Bar(o) if (o as usize) + 4 <= self.size => Some(o as usize),
            _ => None,
        }
    }

    fn at(&mut self, addr: u32) -> Option<usize> {
        let Io::Mmio(bar) = self.io else { return None };
        let o = match fw::locate_for(self.c3, addr)? {
            Where::Bar(o) => o as usize,
            Where::Window(base, off) => {
                let (remap, win) = if self.c3 { (fw::L1_REMAP_7925, fw::L1_WINDOW_7925) } else { (fw::L1_REMAP, fw::L1_WINDOW) };
                if self.window != base {
                    let v = bar.read32(remap as usize);
                    // The MT7921 takes the base in bits 15:0, the MT7925 in
                    // bits 31:16.
                    let nv = if self.c3 { (v & 0xffff) | (base as u32) << 16 } else { (v & !0xffff) | base as u32 };
                    bar.write32(remap as usize, nv);
                    // Read back so that the write lands before the access.
                    let _ = bar.read32(remap as usize);
                    self.window = base;
                }
                (win + off as u32) as usize
            }
        };
        (o + 4 <= self.size).then_some(o)
    }

    pub fn rr(&mut self, addr: u32) -> u32 {
        if let Io::Usb(x) = &self.io {
            return x.read(u::VEND_READ_EXT, u::TYPE_CHIP, addr);
        }
        match (self.at(addr), self.mmio()) {
            (Some(o), Some(bar)) => bar.read32(o),
            _ => u32::MAX,
        }
    }

    pub fn wr(&mut self, addr: u32, v: u32) {
        if let Io::Usb(x) = &self.io {
            return x.write(u::VEND_WRITE_EXT, u::TYPE_CHIP, addr, v);
        }
        if let (Some(o), Some(bar)) = (self.at(addr), self.mmio()) {
            bar.write32(o, v);
        }
    }

    pub fn rmw(&mut self, addr: u32, mask: u32, v: u32) {
        let old = self.rr(addr);
        self.wr(addr, (old & !mask) | v);
    }

    pub fn set(&mut self, addr: u32, bits: u32) {
        self.rmw(addr, 0, bits);
    }

    pub fn clear(&mut self, addr: u32, bits: u32) {
        self.rmw(addr, bits, 0);
    }

    /// Waits up to `ms` for `(reg & mask) == val`.
    pub fn poll(&mut self, addr: u32, mask: u32, val: u32, ms: u64) -> bool {
        let end = justdrv::time_ms() + ms;
        loop {
            if self.rr(addr) & mask == val {
                return true;
            }
            if justdrv::time_ms() > end {
                return false;
            }
            justdrv::sleep_ms(1);
        }
    }
}

// Ring registers: base, count, CPU index, DMA index.
const R_BASE: u32 = 0;
const R_CNT: u32 = 4;
const R_CPU: u32 = 8;
const R_DMA: u32 = 12;

/// A ring of descriptors, each with its own buffer of `slot` bytes.
pub struct Ring {
    regs: u32,
    desc: Dma,
    pub bufs: Dma,
    pub n: usize,
    pub slot: usize,
    pub head: usize,
    tail: usize,
}

impl Ring {
    fn new(regs: u32, n: usize, slot: usize) -> Res<Ring> {
        let desc = Dma::new(n * 16).ok_or(Fail("DMA memory for a ring", n as u32))?;
        let bufs = Dma::new(n * slot).ok_or(Fail("DMA memory for ring buffers", (n * slot) as u32))?;
        Ok(Ring { regs, desc, bufs, n, slot, head: 0, tail: 0 })
    }

    fn put_desc(&self, i: usize, buf0: u32, ctrl: u32) {
        self.desc.write::<u32>(i * 16, buf0);
        self.desc.write::<u32>(i * 16 + 8, 0);
        self.desc.write::<u32>(i * 16 + 12, 0);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.desc.write::<u32>(i * 16 + 4, ctrl);
    }

    fn ctrl(&self, i: usize) -> u32 {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.desc.read::<u32>(i * 16 + 4)
    }

    pub fn buf_phys(&self, i: usize) -> u32 {
        (self.bufs.phys() + (i * self.slot) as u64) as u32
    }

    pub fn buf(&self, i: usize) -> &mut [u8] {
        &mut self.bufs.as_mut_slice()[i * self.slot..(i + 1) * self.slot]
    }

    /// Every descriptor done, the indexes back to 0, the ring told to the
    /// card.
    fn reset(&mut self, r: &mut Regs) {
        for i in 0..self.n {
            self.put_desc(i, 0, fw::DESC_DONE);
        }
        r.wr(self.regs + R_CPU, 0);
        r.wr(self.regs + R_DMA, 0);
        r.wr(self.regs + R_BASE, self.desc.phys() as u32);
        r.wr(self.regs + R_CNT, self.n as u32);
        self.head = r.rr(self.regs + R_DMA) as usize % self.n;
        self.tail = self.head;
    }

    /// Receive ring: buffers on all slots but one.
    fn fill(&mut self, r: &mut Regs) {
        for _ in 0..self.n - 1 {
            self.arm(self.head);
            self.head = (self.head + 1) % self.n;
        }
        r.wr(self.regs + R_CPU, self.head as u32);
    }

    fn arm(&self, i: usize) {
        self.put_desc(i, self.buf_phys(i), ((self.slot as u32) & fw::DESC_LEN0_MASK) << fw::DESC_LEN0_SHIFT);
    }

    /// Receive ring: the next filled buffer, copied out and given back.
    fn take(&mut self, r: &mut Regs) -> Option<Vec<u8>> {
        let t = self.tail;
        let c = self.ctrl(t);
        if c & fw::DESC_DONE == 0 {
            return None;
        }
        let len = (((c >> fw::DESC_LEN0_SHIFT) & fw::DESC_LEN0_MASK) as usize).min(self.slot);
        let whole = c & fw::DESC_LAST_SEC0 != 0;
        let data = if whole { self.buf(t)[..len].to_vec() } else { Vec::new() };
        self.tail = (t + 1) % self.n;
        // The slot that was left empty gets its buffer back; this one is
        // the empty slot now.
        self.arm(self.head);
        self.head = (self.head + 1) % self.n;
        r.wr(self.regs + R_CPU, self.head as u32);
        Some(data)
    }

    /// Transmit ring: slots the card has not taken yet.
    fn pending(&self, r: &mut Regs) -> usize {
        let dma = r.rr(self.regs + R_DMA) as usize % self.n;
        (self.head + self.n - dma) % self.n
    }

    /// Transmit ring: hands slot `head` (already filled with `len` bytes)
    /// to the card.
    fn kick(&mut self, r: &mut Regs, len: usize) {
        let i = self.head;
        self.put_desc(i, self.buf_phys(i), ((len as u32 & fw::DESC_LEN0_MASK) << fw::DESC_LEN0_SHIFT) | fw::DESC_LAST_SEC0);
        self.head = (i + 1) % self.n;
        r.wr(self.regs + R_CPU, self.head as u32);
    }
}

/// Data transmit slots: the transmit descriptor, then the frame.
pub const DATA_SLOT: usize = 2560;
const DATA_RING: usize = 128;

/// The PCIe card's DMA rings.
struct Rings {
    tx_data: Ring,
    tx_wm: Ring,
    tx_fwdl: Ring,
    rx_event: Ring,
    /// The MT7921's ring for the second MCU's events (the MT7925 has none).
    rx_wa: Option<Ring>,
    rx_data: Ring,
}

impl Rings {
    fn all(&mut self) -> impl Iterator<Item = &mut Ring> {
        [Some(&mut self.tx_data), Some(&mut self.tx_wm), Some(&mut self.tx_fwdl), Some(&mut self.rx_event), self.rx_wa.as_mut(), Some(&mut self.rx_data)]
            .into_iter()
            .flatten()
    }

    fn rx(&mut self) -> impl Iterator<Item = &mut Ring> {
        [Some(&mut self.rx_event), self.rx_wa.as_mut(), Some(&mut self.rx_data)].into_iter().flatten()
    }
}

/// What one bulk IN transfer can hold (one packet: no aggregation).
const USB_RX_BUF: usize = 8192;

pub struct Dev {
    pub r: Regs,
    pub chip: fw::Chip,
    pub rev: u32,
    /// PCIe only.
    rings: Option<Rings>,
    /// USB only: the receive buffer.
    rxbuf: Vec<u8>,
    seq: u8,
    /// Frames (and reports) that came while waiting for a response.
    pub pending: Vec<Vec<u8>>,
    /// Channel grants (MT7925) that came on their own.
    pub grants: Vec<Vec<u8>>,
    /// When each data slot was sent and whether the card still holds it.
    busy: [u64; DATA_RING],
    pub unsolicited: u32,
}

impl Dev {
    /// Up to the rings running: ownership of the card, its id, a reset of
    /// the Wi-Fi subsystem, the rings, DMA on. `size` is how much of the
    /// BAR is mapped, `c3` whether the PCI id is an MT7925's.
    pub fn new(bar: Mmio, size: usize, c3: bool) -> Res<Dev> {
        let mut r = Regs::new(bar, size, c3);
        // Hand the card to the firmware, then take it back (that wakes it).
        lpctl_own(&mut r)?;
        let id = r.rr(reg::HW_CHIPID);
        let bound = r.rr(reg::HW_BOUND);
        let chip = fw::Chip::from_id(id, bound).ok_or(Fail("unknown chip id", id))?;
        if chip.c3() != c3 {
            return Err(Fail("the chip id does not go with the PCI id", id));
        }
        let rev = ((id & 0xffff) << 16) | (r.rr(reg::HW_REV) & 0xff);
        if c3 {
            r.set(reg::HW_EMI_CTL, 1 << 1);
        }

        // Reset of the Wi-Fi subsystem.
        let rst = chip.wfsys_reset();
        r.clear(rst, 1);
        justdrv::sleep_ms(50);
        r.set(rst, 1);
        if !r.poll(rst, 1 << 4, 1 << 4, 500) {
            return Err(Fail("Wi-Fi subsystem reset", r.rr(rst)));
        }
        r.wr(int_ena(c3), 0);
        r.wr(reg::PCIE_MAC_INT_ENABLE, 0xff);

        // The command ring is 17 on the MT7921, 15 on the MT7925.
        let wm = if c3 { 15 } else { 17 };
        let mut p = Rings {
            tx_data: Ring::new(reg::TX_RING_BASE, DATA_RING, DATA_SLOT)?,
            tx_wm: Ring::new(reg::TX_RING_BASE + wm * 16, 32, 2048)?,
            tx_fwdl: Ring::new(reg::TX_RING_BASE + 16 * 16, 16, 4096)?,
            rx_event: Ring::new(reg::RX_EVENT_RING, 8, 2048)?,
            rx_wa: if c3 { None } else { Some(Ring::new(reg::RX_WA_RING, 128, 2048)?) },
            rx_data: Ring::new(reg::RX_DATA_RING, 256, 2048)?,
        };
        dma_disable(&mut r)?;
        for ring in p.all() {
            ring.reset(&mut r);
        }
        for ring in p.rx() {
            ring.fill(&mut r);
        }
        dma_enable(&mut r);
        Ok(Dev::with(r, chip, rev, Some(p)))
    }

    fn with(r: Regs, chip: fw::Chip, rev: u32, rings: Option<Rings>) -> Dev {
        let rxbuf = if rings.is_none() { alloc::vec![0u8; USB_RX_BUF] } else { Vec::new() };
        Dev { r, chip, rev, rings, rxbuf, seq: 0, pending: Vec::new(), grants: Vec::new(), busy: [0; DATA_RING], unsolicited: 0 }
    }

    /// A USB dongle up to its DMA engine running (Linux mt7921u_probe,
    /// mt7925u_probe): the chip id, a reset of the Wi-Fi subsystem if
    /// its firmware runs already, power on, the WFDMA and the USB DMA set
    /// up, events on the data endpoint.
    pub fn new_usb(usb: UsbIo, c3: bool) -> Res<Dev> {
        let mut r = Regs::usb(usb, c3);
        let id = r.rr(reg::HW_CHIPID);
        if id == u32::MAX {
            return Err(Fail("no register reads over USB", id));
        }
        let bound = r.rr(reg::HW_BOUND);
        let chip = fw::Chip::from_id(id, bound).ok_or(Fail("unknown chip id", id))?;
        if chip.c3() != c3 {
            return Err(Fail("the chip id does not go with the USB id", id));
        }
        let rev = ((id & 0xffff) << 16) | (r.rr(reg::HW_REV) & 0xff);
        if r.rr(reg::CONN_ON_MISC) & 3 != 0 {
            usb_wfsys_reset(&mut r)?;
        }
        let powered = match &r.io {
            Io::Usb(x) => x.power_on(),
            Io::Mmio(_) => false,
        };
        if !powered || !r.poll(reg::CONN_ON_MISC, 1, 1, 500) {
            return Err(Fail("power on", r.rr(reg::CONN_ON_MISC)));
        }
        usb_dma_init(&mut r)?;
        Ok(Dev::with(r, chip, rev, None))
    }

    pub fn c3(&self) -> bool {
        self.r.c3
    }

    pub fn is_usb(&self) -> bool {
        self.r.is_usb()
    }
}

/// Stops the PCIe DMA and resets its logic.
fn dma_disable(r: &mut Regs) -> Res<()> {
    r.clear(
        reg::GLO_CFG,
        reg::TX_DMA_EN
            | reg::RX_DMA_EN
            | reg::CSR_DISP_BASE_PTR_CHAIN_EN
            | reg::OMIT_TX_INFO
            | reg::OMIT_RX_INFO
            | reg::OMIT_RX_INFO_PFET2,
    );
    if !r.poll(reg::GLO_CFG, reg::TX_DMA_BUSY | reg::RX_DMA_BUSY, 0, 100) {
        return Err(Fail("DMA does not stop", r.rr(reg::GLO_CFG)));
    }
    r.clear(reg::GLO_CFG_EXT0, 1 << 6);
    r.set(reg::DMASHDL_SW_CONTROL, 1 << 28);
    // Logic and scheduler reset.
    r.clear(reg::RST, (1 << 4) | (1 << 5));
    r.set(reg::RST, (1 << 4) | (1 << 5));
    Ok(())
}

/// Starts the PCIe DMA.
fn dma_enable(r: &mut Regs) {
    let c3 = r.c3;
    // Where each ring's descriptors are prefetched to (base << 16 | depth).
    if c3 {
        for (i, b) in [0x000u32, 0x040, 0x080, 0x0c0].iter().enumerate() {
            r.wr(reg::RX_PREFETCH + 4 * i as u32, (b << 16) | 4);
        }
        for (i, b) in [0x100u32, 0x200, 0x300, 0x400].iter().enumerate() {
            r.wr(reg::TX_PREFETCH + 4 * i as u32, (b << 16) | 0x10);
        }
        r.wr(reg::TX_PREFETCH + 0x3c, (0x500 << 16) | 4);
        r.wr(reg::TX_PREFETCH + 0x40, (0x540 << 16) | 4);
    } else {
        let rx = [0x000u32, 0x040, 0x080, 0x0c0, 0x100];
        for (i, b) in rx.iter().enumerate() {
            r.wr(reg::RX_PREFETCH + 4 * i as u32, (b << 16) | 4);
        }
        let tx = [0x140u32, 0x180, 0x1c0, 0x200, 0x240, 0x280, 0x2c0];
        for (i, b) in tx.iter().enumerate() {
            r.wr(reg::TX_PREFETCH + 4 * i as u32, (b << 16) | 4);
        }
        r.wr(reg::TX_PREFETCH + 0x40, (0x340 << 16) | 4);
        r.wr(reg::TX_PREFETCH + 0x44, (0x380 << 16) | 4);
    }
    r.wr(reg::RST_DTX_PTR, !0);
    if c3 {
        r.wr(reg::RST_DRX_PTR, !0);
    }
    r.wr(reg::PRI_DLY_INT_CFG0, 0);
    r.set(
        reg::GLO_CFG,
        reg::TX_WB_DDONE
            | reg::FIFO_LITTLE_ENDIAN
            | reg::CLK_GAT_DIS
            | reg::OMIT_TX_INFO
            | reg::DMA_SIZE_3
            | reg::FIFO_DIS_CHECK
            | reg::RX_WB_DDONE
            | reg::CSR_DISP_BASE_PTR_CHAIN_EN
            | reg::OMIT_RX_INFO_PFET2,
    );
    r.set(reg::GLO_CFG, reg::TX_DMA_EN | reg::RX_DMA_EN);
    if c3 {
        r.rmw(reg::UWFDMA0_GLO_CFG_EXT1, 1 << 28, 1 << 28);
        r.set(reg::INT_RX_PRI, 0x0f00);
        r.set(reg::INT_TX_PRI, 0x7f00);
    }
    r.set(reg::WFDMA_DUMMY_CR, 1 << 1);
    r.set(reg::MCU2HOST_SW_INT_ENA, 1);
}

/// Linux mt792xu_wfsys_reset: the USB DMA idle, the endpoint reset
/// options off, the Wi-Fi subsystem reset pulsed, then its "done".
fn usb_wfsys_reset(r: &mut Regs) -> Res<()> {
    r.set(u::UDMA_WLCFG_0, u::WL_RX_FLUSH);
    if !r.poll(u::UDMA_WLCFG_0, u::WL_RX_BUSY | u::WL_TX_BUSY, 0, 1000) {
        justdrv::warn!("USB DMA busy before the reset: {:#010x}", r.rr(u::UDMA_WLCFG_0));
    }
    usb_epctl_reset_opt(r, false);
    let c3 = r.c3;
    let rst = if c3 { u::CBTOP_RGU_WF_SUBSYS_RST_7925 } else { u::CBTOP_RGU_WF_SUBSYS_RST };
    let v = r.uhw_rr(rst);
    r.uhw_wr(rst, v | 1);
    justdrv::sleep_ms(if c3 { 20 } else { 1 });
    let v = r.uhw_rr(rst);
    r.uhw_wr(rst, v & !1);
    if !c3 {
        r.uhw_wr(u::UDMA_CONN_INFRA_STATUS_SEL, 0);
    }
    for _ in 0..5 {
        let done = if c3 {
            r.uhw_rr(u::WFSYS_INIT_DONE_7925) == u::WFSYS_INIT_DONE_VALUE_7925
        } else {
            r.uhw_rr(u::UDMA_CONN_INFRA_STATUS) & u::CONN_WFSYS_INIT_DONE != 0
        };
        if done {
            return Ok(());
        }
        justdrv::sleep_ms(100);
    }
    Err(Fail("Wi-Fi subsystem reset (USB)", r.uhw_rr(rst)))
}

/// The endpoints' reset options (bulk OUT 4-9, bulk IN 4-5, interrupt 6).
fn usb_epctl_reset_opt(r: &mut Regs, reset: bool) {
    let v = r.uhw_rr(u::EPCTL_RST_OPT);
    let v = if reset { v | u::EPCTL_RST_BITS } else { v & !u::EPCTL_RST_BITS };
    r.uhw_wr(u::EPCTL_RST_OPT, v);
}

/// Linux mt792xu_dma_init: descriptor prefetch, the WFDMA on, the DMA
/// scheduler's quotas and queue map, the USB DMA (no receive
/// aggregation), then events sent on the data endpoint.
fn usb_dma_init(r: &mut Regs) -> Res<()> {
    for (ring, base) in [(0u32, 0x080u32), (1, 0x0c0), (2, 0x100), (3, 0x140), (4, 0x180), (16, 0x280), (17, 0x2c0)] {
        r.rmw(u::uwfdma0_tx_ring_ext_ctrl(ring), 0xff | (0xffff << 16), 4 | (base << 16));
    }
    r.clear(u::UWFDMA0_GLO_CFG, reg::OMIT_RX_INFO);
    r.set(u::UWFDMA0_GLO_CFG, reg::OMIT_TX_INFO | reg::OMIT_RX_INFO_PFET2 | u::FW_DWLD_BYPASS_DMASHDL | reg::TX_DMA_EN | reg::RX_DMA_EN);
    r.rmw(u::DMASHDL_REFILL, 0xffff << 16, 0xffe00000);
    r.clear(u::DMASHDL_PAGE, 1 << 16);
    r.rmw(u::DMASHDL_PKT_MAX_SIZE, 0xfff | (0xfff << 16), 1);
    for i in 0..16 {
        r.wr(u::dmashdl_group_quota(i), if i < 5 { 3 | (0xfff << 16) } else { 0 });
    }
    for (i, v) in [0x32013201u32, 0x32013201, 0x55555444, 0x55555444].into_iter().enumerate() {
        r.wr(u::dmashdl_q_map(i as u32), v);
    }
    r.wr(u::dmashdl_sched_set(0), 0x76540132);
    r.wr(u::dmashdl_sched_set(1), 0xfedcba98);
    r.set(reg::WFDMA_DUMMY_CR, 1 << 1);

    r.clear(u::UDMA_WLCFG_0, u::WL_RX_FLUSH);
    r.set(u::UDMA_WLCFG_0, u::WL_RX_EN | u::WL_TX_EN | u::WL_RX_MPSZ_PAD0 | u::TICK_1US_EN);
    r.rmw(u::UDMA_WLCFG_1, u::WL_TX_TMOUT_LMT, u::TX_TIMEOUT_LIMIT << 8);
    r.set(u::UDMA_WLCFG_0, u::WL_TX_TMOUT_FUNC_EN);
    r.clear(u::UDMA_WLCFG_0, u::WL_RX_AGG_TO | u::WL_RX_AGG_LMT);
    r.clear(u::UDMA_WLCFG_1, u::WL_RX_AGG_PKT_LMT);

    if !r.poll(u::UWFDMA0_GLO_CFG, reg::RX_DMA_BUSY, 0, 1000) {
        return Err(Fail("receive DMA busy", r.rr(u::UWFDMA0_GLO_CFG)));
    }
    r.clear(u::UWFDMA0_GLO_CFG, reg::RX_DMA_EN);
    r.set(u::WFDMA_HOST_CONFIG, u::USB_RXEVT_EP4_EN);
    r.set(u::UWFDMA0_GLO_CFG, reg::RX_DMA_EN);
    usb_epctl_reset_opt(r, false);
    Ok(())
}

impl Dev {
    pub fn irq_enable(&mut self) {
        if self.is_usb() {
            return;
        }
        let all = if self.r.c3 { reg::INT_ALL_7925 } else { reg::INT_ALL };
        self.r.wr(int_ena(self.r.c3), all);
    }

    /// Reads and clears the interrupt causes.
    pub fn irq_ack(&mut self) -> u32 {
        if self.is_usb() {
            return 0;
        }
        let s = self.r.rr(reg::HOST_INT_STA);
        if s != 0 && s != u32::MAX {
            self.r.wr(reg::HOST_INT_STA, s);
            if s & reg::INT_MCU_CMD != 0 {
                let c = self.r.rr(reg::MCU_CMD);
                self.r.wr(reg::MCU_CMD, c);
            }
        }
        s
    }

    fn next_seq(&mut self) -> u8 {
        self.seq = (self.seq + 1) & 0xf;
        if self.seq == 0 {
            self.seq = 1;
        }
        self.seq
    }

    /// An event nobody waits for: a channel grant is kept, the rest
    /// counted.
    pub fn stray_event(&mut self, e: Vec<u8>) {
        let c3 = self.r.c3;
        match fw::event(&e, c3) {
            Some(h) if c3 && h.eid == fw::c3::EVENT_ROC => {
                if self.grants.len() >= 8 {
                    self.grants.remove(0);
                }
                self.grants.push(e);
            }
            _ => self.unsolicited += 1,
        }
    }

    /// Everything the receive rings hold, events apart from the rest.
    pub fn poll_rx(&mut self) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let mut events = Vec::new();
        let mut other = Vec::new();
        let mut sort = |p: Vec<u8>| {
            if !p.is_empty() {
                if fw::packet_kind(&p) == Packet::Event {
                    events.push(p);
                } else {
                    other.push(p);
                }
            }
        };
        if let Some(rings) = self.rings.as_mut() {
            for ring in rings.rx() {
                let mut n = 0;
                while let Some(p) = ring.take(&mut self.r) {
                    sort(p);
                    n += 1;
                    if n >= ring.n {
                        break;
                    }
                }
            }
        } else if let Io::Usb(x) = &self.r.io {
            // A short wait on each bulk IN endpoint, then what came.
            for i in 0..x.n_in {
                for _ in 0..32 {
                    let n = x.receive(i, &mut self.rxbuf, 2);
                    if n <= 0 {
                        if n < 0 && n != E_TIMEOUT && n != E_GONE {
                            x.clear(i);
                        }
                        break;
                    }
                    let got = &self.rxbuf[..(n as usize).min(USB_RX_BUF)];
                    sort(got[..u::rx_len(got)].to_vec());
                }
            }
        }
        (events, other)
    }

    /// Sends a message on the command ring (or the download ring), and,
    /// if `wait`, returns the event that answers it.
    pub fn mcu(&mut self, c: Cmd, payload: &[u8], wait: bool) -> Res<Vec<u8>> {
        let seq = self.next_seq();
        let c3 = self.r.c3;
        let msg = fw::mcu_message(c, seq, payload, c3);
        if let Io::Usb(x) = &self.r.io {
            // Commands on their endpoint, the firmware on BE's.
            let ep = if c == fw::cmd::FW_SCATTER { u::EP_OUT_BE } else { u::EP_OUT_CMD };
            let mut f = u::frame(&msg);
            x.send(ep, &mut f).map_err(|e| Fail(e, msg.len() as u32))?;
        } else {
            let p = self.rings.as_mut().ok_or(Fail("no DMA rings", 0))?;
            let ring = if c == fw::cmd::FW_SCATTER { &mut p.tx_fwdl } else { &mut p.tx_wm };
            if msg.len() > ring.slot {
                return Err(Fail("command too long", msg.len() as u32));
            }
            let r = &mut self.r;
            let room = justdrv::wait_until(1000, || ring.pending(r) < ring.n - 1);
            if !room {
                return Err(Fail("command ring full", ring.pending(r) as u32));
            }
            let h = ring.head;
            ring.buf(h)[..msg.len()].copy_from_slice(&msg);
            ring.kick(r, msg.len());
        }
        if !wait {
            return Ok(Vec::new());
        }
        let end = justdrv::time_ms() + 3000;
        loop {
            let (events, other) = self.poll_rx();
            self.pending.extend(other);
            let mut answer = None;
            for e in events {
                let Some(h) = fw::event(&e, c3) else { continue };
                // On the MT7925 an event the firmware sends on its own says
                // so; its sequence number means nothing.
                let own = c3 && h.option & (1 << 2) != 0;
                if answer.is_none() && h.seq == seq && !own {
                    match fw::response_status(c, &e, c3) {
                        None => self.stray_event(e),
                        Some(Ok(())) => answer = Some(Ok(e)),
                        Some(Err(s)) => answer = Some(Err(Fail("the firmware refused a command", s))),
                    }
                } else {
                    self.stray_event(e);
                }
            }
            if let Some(a) = answer {
                return a;
            }
            if justdrv::time_ms() > end {
                let id = match c {
                    Cmd::Plain(i) | Cmd::Ce(i, _) => i as u32,
                    Cmd::Ext(i) => 0xed00 | i as u32,
                    Cmd::Uni(i) => 0x10000 | i as u32,
                };
                return Err(Fail("no answer to a command", id));
            }
            justdrv::sleep_ms(1);
        }
    }

    fn download(&mut self, data: &[u8], p: &fw::Piece) -> Res<()> {
        let req = fw::u32s(&[p.addr, p.len as u32, p.mode]);
        self.mcu(fw::download_cmd(p.addr), &req, true)?;
        let size = if self.is_usb() { u::FW_CHUNK } else { 4096 };
        for chunk in data[p.offset..p.offset + p.len].chunks(size) {
            self.mcu(fw::cmd::FW_SCATTER, chunk, false)?;
        }
        Ok(())
    }

    /// The ROM patch, then the RAM code; waits for the firmware to run.
    /// Returns the RAM code's version.
    pub fn load_firmware(&mut self, patch: &[u8], ram: &[u8]) -> Res<alloc::string::String> {
        let p = fw::parse_patch(patch).map_err(|e| Fail(e, 0))?;
        let sem = self.mcu(fw::cmd::PATCH_SEM_CONTROL, &fw::SEM_GET.to_le_bytes(), true)?;
        let c3 = self.r.c3;
        match fw::sem_status(&sem, c3) {
            fw::SEM_ALREADY => justdrv::info!("stage 4: the ROM patch is already in"),
            fw::SEM_TAKEN => {
                for s in &p.sections {
                    self.download(patch, s)?;
                }
                self.mcu(fw::cmd::PATCH_FINISH_REQ, &[0, 0, 0, 0], true)?;
                justdrv::info!("stage 4: ROM patch {} loaded", p.build);
            }
            s => return Err(Fail("patch semaphore", s as u32)),
        }
        let rel = self.mcu(fw::cmd::PATCH_SEM_CONTROL, &fw::SEM_RELEASE.to_le_bytes(), true)?;
        if fw::sem_status(&rel, c3) != fw::SEM_RELEASED {
            return Err(Fail("patch semaphore release", fw::sem_status(&rel, c3) as u32));
        }

        let f = fw::parse_ram(ram).map_err(|e| Fail(e, 0))?;
        for region in &f.regions {
            self.download(ram, region)?;
        }
        let (option, addr) = match f.start {
            Some(a) => (1u32, a),
            None => (0, 0),
        };
        self.mcu(fw::cmd::FW_START_REQ, &fw::u32s(&[option, addr]), true)?;
        if !self.r.poll(reg::CONN_ON_MISC, 3, 3, 1500) {
            return Err(Fail("the firmware does not say it runs", self.r.rr(reg::CONN_ON_MISC)));
        }
        Ok(alloc::format!("{} ({})", f.version, f.build))
    }

    /// The MAC's settings after the firmware runs (Linux mt7921_mac_init
    /// and mt792x_mac_init_band), without receive header translation:
    /// frames come up as 802.11.
    pub fn mac_init(&mut self) {
        if self.r.c3 {
            return self.mac_init_7925();
        }
        let r = &mut self.r;
        r.rmw(reg::MDP_DCR1, 0x1fff << 3, 1536 << 3);
        r.set(reg::MDP_DCR0, 1 << 15);
        r.clear(reg::MDP_DCR0, 1 << 19);
        for i in 0..20u32 {
            r.rmw(reg::WTBL_UPDATE, 0x3ff | (1 << 12), i | (1 << 12));
            r.poll(reg::WTBL_UPDATE, 1 << 31, 0, 50);
        }
        for band in [0u32, 0x10000] {
            r.rmw(reg::DMA_DCR0 + band, 0x1fff << 3, 1536 << 3);
            r.clear(reg::DMA_DCR0 + band, 1 << 23);
            r.rmw(reg::WTBLOFF_RSCR + band, (3 << 30) | (3 << 24), 3 << 24);
        }
    }

    /// The MT7925's (Linux mt7925_mac_init and mt792x_mac_init_band): the
    /// receive length, the station table counters cleared, the two bands,
    /// the fixed rate table the transmit descriptors point into.
    fn mac_init_7925(&mut self) {
        let r = &mut self.r;
        r.rmw(reg::MDP_DCR1_7925, 0x1fff << 3, 1536 << 3);
        r.set(reg::MDP_DCR0_7925, 1 << 15);
        for i in 0..20u32 {
            r.rmw(reg::WTBL_UPDATE_7925, 0xfff | (1 << 14), i | (1 << 14));
            r.poll(reg::WTBL_UPDATE_7925, 1 << 31, 0, 50);
        }
        for band in [0u32, 0x10000] {
            r.rmw(reg::DMA_DCR0 + band, 0x1fff << 3, 1536 << 3);
            r.clear(reg::DMA_DCR0 + band, 1 << 23);
            r.rmw(reg::WTBLOFF_RSCR + band, (3 << 30) | (3 << 24), 3 << 24);
        }
        for (idx, rate) in fw::c3::fixed_rates() {
            r.wr(reg::WTBL_ITDR0, rate as u32);
            r.wr(reg::WTBL_ITDR1, 1 << 6);
            r.wr(reg::WTBL_ITCR, (1 << 31) | (1 << 16) | idx as u32);
        }
    }

    /// Driver ownership through the host power register, and no L0s. The
    /// MT7925 takes it through CONN_ON_LPCTL again.
    pub fn driver_own(&mut self) -> Res<()> {
        if self.r.c3 {
            lpctl_own(&mut self.r)?;
            self.r.set(reg::PCIE_MAC_PM, 1 << 8);
            return Ok(());
        }
        self.r.wr(reg::TOP_LPCR_HOST_BAND0, 1 << 1);
        if !self.r.poll(reg::TOP_LPCR_HOST_BAND0, 1, 0, 500) {
            return Err(Fail("driver own (LPCR)", self.r.rr(reg::TOP_LPCR_HOST_BAND0)));
        }
        self.r.set(reg::PCIE_MAC_PM, 1 << 8);
        Ok(())
    }

    /// Takes back data slots the card reported done.
    pub fn tx_done(&mut self, tokens: &[u16]) -> usize {
        let mut n = 0;
        for &t in tokens {
            if let Some(b) = self.busy.get_mut(t as usize) {
                if *b != 0 {
                    *b = 0;
                    n += 1;
                }
            }
        }
        n
    }

    /// Queues a frame for sending. `rate`: the MT7921's fixed rate, or the
    /// MT7925's fixed rate table index (`None`: the firmware's choice).
    pub fn tx(&mut self, frame: &[u8], wcid: u16, rate: Option<u16>) -> Result<(), &'static str> {
        if frame.len() + fw::TXWI_LEN > DATA_SLOT {
            return Err("frame too long");
        }
        if let Io::Usb(x) = &self.r.io {
            // The descriptor in front of the frame, as one transfer on BE's
            // endpoint; the dongle frees it itself.
            let mut t = [0u8; fw::TXWI_LEN];
            if self.r.c3 {
                fw::c3::txwi(&mut t, frame, 0, wcid, rate.map(|r| r as u8), 0);
            } else {
                fw::txwi(&mut t, frame, 0, wcid, rate.unwrap_or(fw::RATE_OFDM_24M), 0);
            }
            let mut pkt = Vec::with_capacity(u::TXD + frame.len());
            pkt.extend_from_slice(&u::txd_from_pcie(&t, frame.len()));
            pkt.extend_from_slice(frame);
            return x.send(u::EP_OUT_BE, &mut u::frame(&pkt));
        }
        let Some(p) = self.rings.as_mut() else { return Err("no DMA rings") };
        let ring = &mut p.tx_data;
        let i = ring.head;
        let now = justdrv::time_ms();
        // The slot's frame must stay until the card says it is sent (or a
        // second has gone by and the report is lost).
        if self.busy[i] != 0 && now - self.busy[i] < 1000 {
            return Err("queue full");
        }
        if ring.pending(&mut self.r) >= ring.n - 1 {
            return Err("queue full");
        }
        let phys = ring.buf_phys(i);
        let b = ring.buf(i);
        b[fw::TXWI_LEN..fw::TXWI_LEN + frame.len()].copy_from_slice(frame);
        let fphys = phys + fw::TXWI_LEN as u32;
        if self.r.c3 {
            fw::c3::txwi(&mut b[..fw::TXWI_LEN], frame, fphys, wcid, rate.map(|r| r as u8), i as u16);
        } else {
            fw::txwi(&mut b[..fw::TXWI_LEN], frame, fphys, wcid, rate.unwrap_or(fw::RATE_OFDM_24M), i as u16);
        }
        self.busy[i] = now.max(1);
        ring.kick(&mut self.r, fw::TXWI_LEN);
        Ok(())
    }
}

/// The interrupt enable register.
pub fn int_ena(c3: bool) -> u32 {
    if c3 { reg::HOST_INT_ENA_7925 } else { reg::HOST_INT_ENA }
}

/// Hands the card to its firmware, then takes it back (that wakes it).
fn lpctl_own(r: &mut Regs) -> Res<()> {
    for _ in 0..10 {
        r.wr(reg::CONN_ON_LPCTL, 1);
        if r.poll(reg::CONN_ON_LPCTL, 4, 4, 50) {
            break;
        }
    }
    for _ in 0..10 {
        r.wr(reg::CONN_ON_LPCTL, 2);
        if r.poll(reg::CONN_ON_LPCTL, 4, 0, 50) {
            return Ok(());
        }
    }
    Err(Fail("driver own (CONN_ON_LPCTL)", r.rr(reg::CONN_ON_LPCTL)))
}
