//! The card itself: registers, resets, the copy engines (rings of
//! descriptors the card copies through, one way each), BMI (the boot
//! loader's protocol, on copy engines 0 and 1), the diagnostic window
//! (copy engine 7) and HTC (endpoints, with credits for WMI).
//!
//! The sequences follow the Linux ath10k driver (pci.c, ce.c, bmi.c,
//! htc.c), Copyright (c) 2005-2011 Atheros Communications Inc., (c)
//! 2011-2017 Qualcomm Atheros, Inc., ISC licence; written again in Rust,
//! no code copied.

use alloc::vec::Vec;
use ath10k_fw::{self as fw, bmi, htc, reg};
use justdrv::{Dma, Mmio};

/// What failed, and a value that helps tell why.
pub(crate) struct Fail(pub &'static str, pub u32);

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
            blocks.push(Dma::new(block).ok_or(Fail("out of DMA memory", (count * size) as u32))?);
        }
        Ok(Pool { blocks, per, size })
    }

    pub(crate) fn phys(&self, i: usize) -> u32 {
        (self.blocks[i / self.per].phys() + ((i % self.per) * self.size) as u64) as u32
    }

    #[allow(clippy::mut_from_ref)]
    pub(crate) fn buf(&self, i: usize) -> &mut [u8] {
        let o = (i % self.per) * self.size;
        &mut self.blocks[i / self.per].as_mut_slice()[o..o + self.size]
    }
}

/// One direction of a copy engine: the descriptors, the index the host
/// has written up to and the one it has taken back up to, and a buffer
/// per entry.
struct Ring {
    desc: Dma,
    n: u32,
    sw: u32,
    wr: u32,
    bufs: Pool,
}

impl Ring {
    fn new(n: u32, size: u32) -> Result<Ring, Fail> {
        Ok(Ring {
            desc: Dma::new((n as usize * 8).max(64)).ok_or(Fail("out of DMA memory", n))?,
            n,
            sw: 0,
            wr: 0,
            bufs: Pool::new(n as usize, size as usize)?,
        })
    }

    fn set(&self, i: u32, addr: u32, len: u16, flags: u16) {
        self.desc.write::<u64>(i as usize * 8, fw::ce_desc(addr, len, flags));
    }

    fn len_at(&self, i: u32) -> u16 {
        self.desc.read::<u16>(i as usize * 8 + 4)
    }
}

struct Ce {
    base: usize,
    sz: u32,
    src: Option<Ring>,
    dst: Option<Ring>,
}

/// The state of the HTC endpoints.
#[derive(Default)]
pub(crate) struct Htc {
    pub credits: u32,
    pub credit_size: u16,
    pub wmi_eid: u8,
    pub htt_eid: u8,
    seq: [u8; 8],
}

pub(crate) struct Dev {
    pub bar: Mmio,
    ce: Vec<Ce>,
    pub htc: Htc,
    /// Copy engine 1 gets its receive buffers only once BMI is over.
    rx_running: bool,
}

const TARGET_WAIT_MS: u64 = 3000;
const BMI_WAIT_MS: u64 = 3000;

impl Dev {
    pub(crate) fn new(bar: Mmio) -> Result<Dev, Fail> {
        let mut ce = Vec::new();
        for (i, &(s, d, sz)) in fw::CE_HOST.iter().enumerate() {
            ce.push(Ce {
                base: reg::ce(i),
                sz,
                src: if s > 0 { Some(Ring::new(s, sz)?) } else { None },
                dst: if d > 0 { Some(Ring::new(d, sz)?) } else { None },
            });
        }
        Ok(Dev { bar, ce, htc: Htc::default(), rx_running: false })
    }

    pub(crate) fn r(&self, off: usize) -> u32 {
        self.bar.read32(off)
    }

    pub(crate) fn w(&self, off: usize, v: u32) {
        self.bar.write32(off, v)
    }

    /// Keeps the SoC awake (for good: no power saving).
    pub(crate) fn wake(&self) -> Result<(), Fail> {
        self.w(reg::SOC_WAKE, 1);
        if justdrv::wait_until(30, || self.r(reg::RTC_STATE) & reg::RTC_STATE_MASK == reg::RTC_STATE_ON) {
            Ok(())
        } else {
            Err(Fail("the chip does not wake up", self.r(reg::RTC_STATE)))
        }
    }

    pub(crate) fn chip_id(&self) -> u32 {
        self.r(reg::CHIP_ID)
    }

    // -----------------------------------------------------------------
    // Interrupts

    pub(crate) fn irq_enable(&self) {
        for (i, c) in self.ce.iter().enumerate() {
            if i == 4 || i == fw::CE_DIAG || (c.src.is_none() && c.dst.is_none()) {
                continue;
            }
            let ie = self.r(c.base + reg::CE_HOST_IE);
            self.w(c.base + reg::CE_HOST_IE, ie | reg::CE_HOST_IE_COPY_COMPLETE);
        }
        self.w(reg::PCIE_INTR_ENABLE, reg::PCIE_INTR_FIRMWARE | reg::PCIE_INTR_CE_ALL);
        let cc = self.r(reg::CORE_CTRL);
        self.w(reg::CORE_CTRL, cc | reg::CORE_CTRL_PCIE_REG_31);
    }

    /// The legacy interrupt off and cleared (the order matters).
    pub(crate) fn irq_disable(&self) {
        self.w(reg::PCIE_INTR_ENABLE, 0);
        self.w(reg::PCIE_INTR_CLR, reg::PCIE_INTR_FIRMWARE | reg::PCIE_INTR_CE_ALL);
        let _ = self.r(reg::PCIE_INTR_ENABLE);
    }

    pub(crate) fn irq_ack(&self) {
        for c in &self.ce {
            if c.src.is_some() || c.dst.is_some() {
                self.w(c.base + reg::CE_HOST_IS, reg::CE_HOST_IS_ALL);
            }
        }
    }

    pub(crate) fn fw_crashed(&self) -> bool {
        self.r(reg::FW_INDICATOR) & reg::FW_IND_EVENT_PENDING != 0
    }

    // -----------------------------------------------------------------
    // Resets

    fn wait_target(&self) -> Result<(), Fail> {
        let start = justdrv::time_ms();
        let mut v;
        loop {
            v = self.r(reg::FW_INDICATOR);
            if v != 0xffff_ffff && v & (reg::FW_IND_EVENT_PENDING | reg::FW_IND_INITIALIZED) != 0 {
                break;
            }
            // The legacy interrupt has to be on for the target to say it
            // is up.
            self.w(reg::PCIE_INTR_ENABLE, reg::PCIE_INTR_FIRMWARE | reg::PCIE_INTR_CE_ALL);
            if justdrv::time_ms() - start > TARGET_WAIT_MS {
                break;
            }
            justdrv::sleep_ms(10);
        }
        self.irq_disable();
        if v == 0xffff_ffff {
            Err(Fail("the card does not answer", v))
        } else if v & reg::FW_IND_EVENT_PENDING != 0 {
            Err(Fail("the target crashed while starting", v))
        } else if v & reg::FW_IND_INITIALIZED == 0 {
            Err(Fail("the target does not come up", v))
        } else {
            Ok(())
        }
    }

    fn soc_set(&self, off: usize, bits: u32, on: bool) {
        let v = self.r(off);
        self.w(off, if on { v | bits } else { v & !bits });
    }

    fn reset_cpu(&self) {
        self.w(reg::FW_INDICATOR, 0);
        self.soc_set(reg::SOC_RESET_CONTROL, reg::RESET_CPU_WARM, true);
    }

    fn warm_reset(&mut self) -> Result<(), Fail> {
        self.irq_disable();
        self.soc_set(reg::SOC_RESET_CONTROL, reg::RESET_SI0, true);
        justdrv::sleep_ms(10);
        self.soc_set(reg::SOC_RESET_CONTROL, reg::RESET_SI0, false);
        justdrv::sleep_ms(10);
        self.reset_cpu();
        self.init_pipes();
        let _ = self.wait_target();
        self.soc_set(reg::SOC_LF_TIMER_CONTROL0, reg::LF_TIMER_ENABLE, false);
        let v = self.r(reg::SOC_RESET_CONTROL);
        self.w(reg::SOC_RESET_CONTROL, v | reg::RESET_CE);
        justdrv::sleep_ms(10);
        self.w(reg::SOC_RESET_CONTROL, v & !reg::RESET_CE);
        self.reset_cpu();
        self.init_pipes();
        self.wait_target()
    }

    /// The whole chip reset: cold, then warm. The target is then in its
    /// boot loader, waiting for BMI.
    pub(crate) fn reset(&mut self) -> Result<(), Fail> {
        let v = self.r(reg::SOC_GLOBAL_RESET);
        self.w(reg::SOC_GLOBAL_RESET, v | 1);
        justdrv::sleep_ms(20);
        self.w(reg::SOC_GLOBAL_RESET, v & !1);
        justdrv::sleep_ms(20);
        self.wake()?;
        self.wait_target()?;
        self.warm_reset()?;
        self.rx_running = false;
        Ok(())
    }

    /// The copy engines' rings given to the card, empty.
    fn init_pipes(&mut self) {
        for c in &mut self.ce {
            let b = c.base;
            if let Some(s) = &mut c.src {
                for i in 0..s.n {
                    s.set(i, 0, 0, 0);
                }
                s.sw = self.bar.read32(b + reg::CE_CURRENT_SRRI) & (s.n - 1);
                s.wr = self.bar.read32(b + reg::CE_SR_WR_IDX) & (s.n - 1);
                self.bar.write32(b + reg::CE_SR_BA, s.desc.phys() as u32);
                self.bar.write32(b + reg::CE_SR_SIZE, s.n);
                let c1 = self.bar.read32(b + reg::CE_CTRL1);
                self.bar.write32(b + reg::CE_CTRL1, (c1 & !(reg::CE_CTRL1_DMAX | reg::CE_CTRL1_SRC_SWAP)) | c.sz);
                self.bar.write32(b + reg::CE_SRC_WATERMARK, s.n & 0xffff);
            }
            if let Some(d) = &mut c.dst {
                for i in 0..d.n {
                    d.set(i, 0, 0, 0);
                }
                d.sw = self.bar.read32(b + reg::CE_CURRENT_DRRI) & (d.n - 1);
                d.wr = self.bar.read32(b + reg::CE_DST_WR_IDX) & (d.n - 1);
                self.bar.write32(b + reg::CE_DR_BA, d.desc.phys() as u32);
                self.bar.write32(b + reg::CE_DR_SIZE, d.n);
                let c1 = self.bar.read32(b + reg::CE_CTRL1);
                self.bar.write32(b + reg::CE_CTRL1, c1 & !reg::CE_CTRL1_DST_SWAP);
                self.bar.write32(b + reg::CE_DST_WATERMARK, d.n & 0xffff);
            }
        }
    }

    // -----------------------------------------------------------------
    // Copy engines

    /// Entries the host may still fill in a source ring.
    fn src_free(&mut self, ce: usize) -> u32 {
        let b = self.ce[ce].base;
        let hw = self.bar.read32(b + reg::CE_CURRENT_SRRI);
        let Some(s) = &mut self.ce[ce].src else { return 0 };
        s.sw = hw & (s.n - 1);
        (s.sw + s.n - s.wr - 1) & (s.n - 1)
    }

    /// Whether everything given to a source ring has been copied.
    pub(crate) fn src_idle(&mut self, ce: usize) -> bool {
        let n = self.ce[ce].src.as_ref().map_or(0, |s| s.n);
        n == 0 || self.src_free(ce) == n - 1
    }

    /// Sends a list of (address, length) pieces as one transfer.
    pub(crate) fn send_sg(&mut self, ce: usize, items: &[(u32, u16)]) -> Result<(), Fail> {
        if self.src_free(ce) < items.len() as u32 {
            return Err(Fail("copy engine full", ce as u32));
        }
        let b = self.ce[ce].base;
        let s = self.ce[ce].src.as_mut().ok_or(Fail("no source ring", ce as u32))?;
        for (k, &(addr, len)) in items.iter().enumerate() {
            let flags = if k + 1 < items.len() { fw::CE_DESC_GATHER } else { 0 };
            s.set(s.wr, addr, len, flags);
            s.wr = (s.wr + 1) & (s.n - 1);
        }
        let wr = s.wr;
        self.bar.write32(b + reg::CE_SR_WR_IDX, wr);
        Ok(())
    }

    /// Sends bytes through the ring's own buffer.
    pub(crate) fn send(&mut self, ce: usize, data: &[u8]) -> Result<(), Fail> {
        if data.len() > self.ce[ce].sz as usize {
            return Err(Fail("message too long for the copy engine", data.len() as u32));
        }
        if self.src_free(ce) == 0 {
            return Err(Fail("copy engine full", ce as u32));
        }
        let s = self.ce[ce].src.as_ref().ok_or(Fail("no source ring", ce as u32))?;
        let i = s.wr as usize;
        s.bufs.buf(i)[..data.len()].copy_from_slice(data);
        let p = s.bufs.phys(i);
        self.send_sg(ce, &[(p, data.len() as u16)])
    }

    /// Gives a destination ring one more buffer (its own, or a target
    /// address on the diagnostic ring).
    fn post(&mut self, ce: usize, addr: Option<u32>) -> bool {
        let b = self.ce[ce].base;
        let Some(d) = &mut self.ce[ce].dst else { return false };
        if (d.wr + 1) & (d.n - 1) == d.sw {
            return false;
        }
        let a = addr.unwrap_or_else(|| d.bufs.phys(d.wr as usize));
        d.set(d.wr, a, 0, 0);
        d.wr = (d.wr + 1) & (d.n - 1);
        let wr = d.wr;
        self.bar.write32(b + reg::CE_DST_WR_IDX, wr);
        true
    }

    /// The next filled buffer of a destination ring (copied out), its
    /// place given back to the card once the receive path runs.
    pub(crate) fn recv(&mut self, ce: usize) -> Option<Vec<u8>> {
        let d = self.ce[ce].dst.as_mut()?;
        if d.sw == d.wr {
            return None;
        }
        let n = d.len_at(d.sw) as usize;
        if n == 0 {
            return None;
        }
        let i = d.sw as usize;
        let data = d.bufs.buf(i)[..n.min(d.bufs.size)].to_vec();
        d.set(d.sw, 0, 0, 0);
        d.sw = (d.sw + 1) & (d.n - 1);
        if self.rx_running {
            self.post(ce, None);
        }
        Some(data)
    }

    /// Every receive ring filled (after BMI).
    pub(crate) fn rx_start(&mut self) {
        self.rx_running = true;
        for &ce in &fw::CE_RX {
            while self.post(ce, None) {}
        }
    }

    // -----------------------------------------------------------------
    // BMI

    /// One BMI exchange: the command on copy engine 0, the reply (if one
    /// is wanted) on copy engine 1.
    pub(crate) fn bmi(&mut self, req: &[u8], want_reply: bool) -> Result<Vec<u8>, Fail> {
        if want_reply && !self.post(fw::CE_BMI_RX, None) {
            return Err(Fail("BMI: no room for the reply", 0));
        }
        self.send(fw::CE_BMI_TX, req)?;
        if !justdrv::wait_until(BMI_WAIT_MS, || self.src_idle(fw::CE_BMI_TX)) {
            return Err(Fail("BMI: the command is not taken", fw::le32(req, 0)));
        }
        if !want_reply {
            return Ok(Vec::new());
        }
        let start = justdrv::time_ms();
        loop {
            if let Some(r) = self.recv(fw::CE_BMI_RX) {
                return Ok(r);
            }
            if justdrv::time_ms() - start > BMI_WAIT_MS {
                return Err(Fail("BMI: no reply", fw::le32(req, 0)));
            }
            core::hint::spin_loop();
        }
    }

    pub(crate) fn bmi_read32(&mut self, addr: u32) -> Result<u32, Fail> {
        let r = self.bmi(&bmi::read_memory(addr, 4), true)?;
        if r.len() < 4 {
            return Err(Fail("BMI: short read", addr));
        }
        Ok(fw::le32(&r, 0))
    }

    pub(crate) fn bmi_write(&mut self, addr: u32, data: &[u8]) -> Result<(), Fail> {
        for (k, c) in data.chunks(bmi::WRITE_CHUNK).enumerate() {
            self.bmi(&bmi::write_memory(addr + (k * bmi::WRITE_CHUNK) as u32, c), false)?;
        }
        Ok(())
    }

    pub(crate) fn bmi_write32(&mut self, addr: u32, v: u32) -> Result<(), Fail> {
        self.bmi_write(addr, &v.to_le_bytes())
    }

    pub(crate) fn bmi_execute(&mut self, addr: u32, param: u32) -> Result<u32, Fail> {
        let r = self.bmi(&bmi::execute(addr, param), true)?;
        Ok(fw::le32(&r, 0))
    }

    /// Loads an image with the boot loader's stream (the fast download).
    pub(crate) fn bmi_download(&mut self, addr: u32, data: &[u8]) -> Result<(), Fail> {
        self.bmi(&bmi::lz_stream_start(addr), false)?;
        for c in bmi::lz_chunks(data) {
            self.bmi(&bmi::lz_data(&c), false)?;
        }
        // Back to address 0: the last bytes are flushed.
        self.bmi(&bmi::lz_stream_start(0), false)?;
        Ok(())
    }

    // -----------------------------------------------------------------
    // The diagnostic window

    fn diag(&mut self, addr: u32, write: Option<u32>) -> Result<u32, Fail> {
        let ce = fw::CE_DIAG;
        let ta = fw::diag_addr(self.r(reg::CORE_CTRL), addr);
        match write {
            None => {
                // From the target's address into our buffer.
                if !self.post(ce, None) {
                    return Err(Fail("diagnostic ring full", addr));
                }
                self.send_sg(ce, &[(ta, 4)])?;
            }
            Some(v) => {
                let p = {
                    let s = self.ce[ce].src.as_ref().ok_or(Fail("no diagnostic ring", 0))?;
                    let i = s.wr as usize;
                    s.bufs.buf(i)[..4].copy_from_slice(&v.to_le_bytes());
                    s.bufs.phys(i)
                };
                if !self.post(ce, Some(ta)) {
                    return Err(Fail("diagnostic ring full", addr));
                }
                self.send_sg(ce, &[(p, 4)])?;
            }
        }
        if !justdrv::wait_until(50, || self.src_idle(ce)) {
            return Err(Fail("diagnostic copy not done", addr));
        }
        let start = justdrv::time_ms();
        loop {
            let d = self.ce[ce].dst.as_mut().ok_or(Fail("no diagnostic ring", 0))?;
            if d.sw != d.wr && d.len_at(d.sw) != 0 {
                let i = d.sw as usize;
                let v = fw::le32(d.bufs.buf(i), 0);
                d.set(d.sw, 0, 0, 0);
                d.sw = (d.sw + 1) & (d.n - 1);
                return Ok(v);
            }
            if justdrv::time_ms() - start > 50 {
                return Err(Fail("diagnostic copy not received", addr));
            }
            core::hint::spin_loop();
        }
    }

    pub(crate) fn diag_read32(&mut self, addr: u32) -> Result<u32, Fail> {
        self.diag(addr, None)
    }

    pub(crate) fn diag_write32(&mut self, addr: u32, v: u32) -> Result<(), Fail> {
        self.diag(addr, Some(v)).map(|_| ())
    }

    /// Writes a block through the diagnostic window, a word at a time.
    pub(crate) fn diag_write(&mut self, addr: u32, data: &[u8]) -> Result<(), Fail> {
        for (k, c) in data.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            self.diag_write32(addr + 4 * k as u32, u32::from_le_bytes(w))?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // HTC

    /// Sends a message to an endpoint, on the pipe of its service.
    pub(crate) fn htc_send(&mut self, eid: u8, pipe: usize, payload: &[u8]) -> Result<(), Fail> {
        let total = htc::HDR_LEN + payload.len();
        let mut flags = 0;
        if eid == self.htc.wmi_eid && eid != 0 {
            let need = htc::credits_for(total, self.htc.credit_size);
            if self.htc.credits < need {
                return Err(Fail("no HTC credits", self.htc.credits));
            }
            self.htc.credits -= need;
            flags = htc::FLAG_NEED_CREDIT_UPDATE;
        }
        let seq = self.htc.seq[eid as usize & 7];
        self.htc.seq[eid as usize & 7] = seq.wrapping_add(1);
        let mut m = Vec::with_capacity(total);
        m.extend_from_slice(&htc::hdr(eid, flags, payload.len(), seq));
        m.extend_from_slice(payload);
        self.send(pipe, &m)
    }

    /// Everything received on the receive pipes, as (endpoint, payload);
    /// the credits are taken in on the way.
    pub(crate) fn htc_poll(&mut self) -> Vec<(u8, Vec<u8>)> {
        let mut out = Vec::new();
        for &ce in &fw::CE_RX {
            while let Some(b) = self.recv(ce) {
                let Some(rx) = htc::parse(&b) else { continue };
                for (e, c) in &rx.credits {
                    if *e == self.htc.wmi_eid {
                        self.htc.credits += *c as u32;
                    }
                }
                out.push((rx.eid, rx.payload.to_vec()));
            }
        }
        out
    }

    /// Waits for a control message (endpoint 0).
    pub(crate) fn htc_wait_ctrl(&mut self, ms: u64) -> Result<Vec<u8>, Fail> {
        let start = justdrv::time_ms();
        loop {
            for (eid, p) in self.htc_poll() {
                if eid == htc::EP_CONTROL && !p.is_empty() {
                    return Ok(p);
                }
            }
            if justdrv::time_ms() - start > ms {
                return Err(Fail("no HTC control message", 0));
            }
            justdrv::sleep_ms(1);
        }
    }

    /// HTC up: READY from the target, the HTT and WMI services connected,
    /// setup complete.
    pub(crate) fn htc_start(&mut self) -> Result<(), Fail> {
        let ready = self.htc_wait_ctrl(1000)?;
        let (credits, size) = htc::parse_ready(&ready).ok_or(Fail("HTC: not a READY message", fw::le16(&ready, 0) as u32))?;
        if credits == 0 || size == 0 {
            return Err(Fail("HTC: no credits", credits as u32));
        }
        self.htc.credit_size = size;
        for service in [fw::svc::HTT_DATA, fw::svc::WMI_CONTROL] {
            let alloc = if service == fw::svc::WMI_CONTROL { credits.min(255) as u8 } else { 0 };
            self.htc_send(htc::EP_CONTROL, 0, &htc::connect(service, alloc))?;
            let r = self.htc_wait_ctrl(1000)?;
            let (s, status, eid, _max) = htc::parse_connect_resp(&r).ok_or(Fail("HTC: not a connect reply", fw::le16(&r, 0) as u32))?;
            if s != service || status != 0 {
                return Err(Fail("HTC: service refused", (service as u32) << 16 | status as u32));
            }
            if service == fw::svc::WMI_CONTROL {
                self.htc.wmi_eid = eid;
                self.htc.credits = credits as u32;
            } else {
                self.htc.htt_eid = eid;
            }
        }
        self.htc_send(htc::EP_CONTROL, 0, &htc::setup_complete_ex())?;
        Ok(())
    }
}
