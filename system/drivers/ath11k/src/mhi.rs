//! MHI, the way a Qualcomm chip on PCI Express is started and talked to:
//! contexts and rings in memory, doorbells, and the loaders of the boot
//! ROM (BHI) and of the first image (BHIE).
//!
//! The boot ROM takes the first 512 KiB of the firmware; that code takes
//! the whole of it, in pieces, and ends in "mission mode". Then a pair of
//! channels (20 out, 21 in) carries QRTR packets.
//!
//! The registers and the order of the steps were learnt from the Linux MHI
//! host code; nothing of it was copied.

use crate::dev::{dma, Dev, Fail, Pool};
use alloc::vec::Vec;
use ath11k_fw::{self as fw, mhi as ev};
use core::sync::atomic::{fence, Ordering};
use justdrv::{sleep_ms, time_ms, wait_until, Dma};

mod reg {
    pub const CFG: usize = 0x10;
    pub const CHDB_OFF: usize = 0x18;
    pub const ERDB_OFF: usize = 0x20;
    pub const BHI_OFF: usize = 0x28;
    pub const BHIE_OFF: usize = 0x2c;
    pub const CTRL: usize = 0x38;
    pub const STATUS: usize = 0x48;
    /// Channel, event and command contexts.
    pub const CCABAP: usize = 0x58;
    pub const ECABAP: usize = 0x60;
    pub const CRCBAP: usize = 0x68;
    pub const CRDB: usize = 0x70;
    /// Where the card may reach: control and data, base and limit.
    pub const CTRL_BASE: usize = 0x80;
    pub const CTRL_LIMIT: usize = 0x88;
    pub const DATA_BASE: usize = 0x98;
    pub const DATA_LIMIT: usize = 0xa0;
}
mod bhi {
    pub const IMG_LO: usize = 0x08;
    pub const IMG_HI: usize = 0x0c;
    pub const IMG_SIZE: usize = 0x10;
    pub const IMG_DB: usize = 0x18;
    pub const INTVEC: usize = 0x20;
    pub const EXEC_ENV: usize = 0x28;
    pub const STATUS: usize = 0x2c;
    pub const ERR_CODE: usize = 0x30;
}
mod bhie {
    pub const TX_LO: usize = 0x2c;
    pub const TX_HI: usize = 0x30;
    pub const TX_SIZE: usize = 0x34;
    pub const TX_DB: usize = 0x3c;
    pub const TX_STATUS: usize = 0x44;
    pub const RX_VEC: usize = 0x60;
}
const STATE_M0: u32 = 2;
const STATE_SYS_ERR: u32 = 0xff;
/// Execution environments: who is running on the card.
const EE_PBL: u32 = 0;
const EE_SBL: u32 = 1;
const EE_AMSS: u32 = 2;
const EE_RDDM: u32 = 3;
const EE_WFW: u32 = 4;
const EE_PTHRU: u32 = 5;
const EE_EDL: u32 = 6;

const SEGMENT: usize = 512 * 1024;
const CHANNELS: usize = 128;
const CTX: usize = 44;
const CMDS: usize = 128;
const EVENTS: [usize; 2] = [32, 256];
const UL: usize = 20;
const DL: usize = 21;
const WAKE: usize = 127;
const TRES: usize = 64;
const UL_BUF: usize = 8192;
const UL_BUFS: usize = 4;
const DL_BUF: usize = 2048;

pub(crate) struct Mhi {
    pub(crate) d: Dev,
    chdb: usize,
    erdb: usize,
    bhi: usize,
    bhie: usize,
    chan_ctx: Dma,
    ev_ctx: Dma,
    cmd_ctx: Dma,
    cmds: Dma,
    cmd_wp: usize,
    events: [Dma; 2],
    ev_rp: [usize; 2],
    ul: Dma,
    ul_wp: usize,
    ul_done: usize,
    ul_bufs: Pool,
    dl: Dma,
    dl_wp: usize,
    dl_bufs: Pool,
    /// What the card said last.
    state: u32,
    ee: u32,
    cmd_code: Option<u32>,
    /// Packets come in.
    pub(crate) packets: Vec<Vec<u8>>,
    /// The firmware image, which the card may read again, and its table.
    image: Vec<Dma>,
}

/// Fills the ring half of a context: base, length, read and write pointers.
fn ring_ctx(c: &Dma, at: usize, base: u64, len: usize, wp: u64) {
    for (o, v) in [(12, base), (20, len as u64), (28, base), (36, wp)] {
        c.write::<u32>(at + o, v as u32);
        c.write::<u32>(at + o + 4, (v >> 32) as u32);
    }
}

impl Mhi {
    pub(crate) fn new(d: Dev) -> Result<Mhi, Fail> {
        Ok(Mhi {
            d,
            chdb: 0,
            erdb: 0,
            bhi: 0,
            bhie: 0,
            chan_ctx: dma(CHANNELS * CTX)?,
            ev_ctx: dma(EVENTS.len() * CTX)?,
            cmd_ctx: dma(CTX)?,
            cmds: dma(CMDS * 16)?,
            cmd_wp: 0,
            events: [dma(EVENTS[0] * 16)?, dma(EVENTS[1] * 16)?],
            ev_rp: [0; 2],
            ul: dma(TRES * 16)?,
            ul_wp: 0,
            ul_done: 0,
            ul_bufs: Pool::new(UL_BUFS, UL_BUF)?,
            dl: dma(TRES * 16)?,
            dl_wp: 0,
            dl_bufs: Pool::new(TRES, DL_BUF)?,
            state: 0,
            ee: 0,
            cmd_code: None,
            packets: Vec::new(),
            image: Vec::new(),
        })
    }

    fn w64(&self, off: usize, v: u64) {
        self.d.w(off + 4, (v >> 32) as u32);
        self.d.w(off, v as u32);
    }

    /// Moves a ring's write pointer: in its context, then the doorbell.
    fn ring(&self, ctx: &Dma, at: usize, wp: u64, db: usize) {
        ctx.write::<u32>(at + 36, wp as u32);
        ctx.write::<u32>(at + 40, (wp >> 32) as u32);
        fence(Ordering::SeqCst);
        self.w64(db, wp);
    }

    fn exec_env(&self) -> u32 {
        self.d.r(self.bhi + bhi::EXEC_ENV)
    }
    fn runs(&mut self, who: &[u32]) -> bool {
        self.ee = self.exec_env();
        who.contains(&self.ee)
    }
    fn hw_state(&self) -> u32 {
        self.d.r(reg::STATUS) >> 8 & 0xff
    }

    /// The firmware stopped (or the card is gone).
    pub(crate) fn crashed(&self) -> bool {
        self.state == STATE_SYS_ERR || self.ee == EE_RDDM || self.d.r(reg::STATUS) == u32::MAX
    }

    /// Takes in the events of both rings.
    pub(crate) fn poll(&mut self) {
        for n in 0..2 {
            let base = self.events[n].phys();
            loop {
                fence(Ordering::Acquire);
                let rp = self.ev_ctx.read::<u32>(n * CTX + 28).wrapping_sub(base as u32) as usize / 16;
                if rp == self.ev_rp[n] || rp >= EVENTS[n] {
                    break;
                }
                let mut e = [0u8; 16];
                e.copy_from_slice(&self.events[n].as_slice()[self.ev_rp[n] * 16..][..16]);
                self.ev_rp[n] = (self.ev_rp[n] + 1) % EVENTS[n];
                // The entry goes back: the write pointer stays one behind.
                let wp = (self.ev_rp[n] + EVENTS[n] - 1) % EVENTS[n];
                self.ring(&self.ev_ctx, n * CTX, base + wp as u64 * 16, self.erdb + n * 8);
                self.event(&e);
            }
        }
    }

    fn event(&mut self, e: &[u8; 16]) {
        let (kind, chan, code, len) = fw::event(e);
        let ptr = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
        match kind {
            ev::STATE_CHANGE => self.state = code,
            ev::EE_EVENT => self.ee = code,
            ev::CMD_COMPLETION => self.cmd_code = Some(code),
            ev::TX_EVENT => match (chan as usize, code) {
                // The doorbell came too late or in the wrong mode: again.
                (UL, 5 | 6) => self.ring(&self.chan_ctx, UL * CTX, self.ul.phys() + self.ul_wp as u64 * 16, self.chdb + UL * 8),
                (DL, 5 | 6) => self.ring(&self.chan_ctx, DL * CTX, self.dl.phys() + self.dl_wp as u64 * 16, self.chdb + DL * 8),
                (UL, _) => self.ul_done += 1,
                (DL, _) => {
                    let i = ptr.wrapping_sub(self.dl.phys() as u32) as usize / 16;
                    if i < TRES {
                        if code < 5 && code != 3 {
                            let n = (len as usize).min(DL_BUF);
                            self.packets.push(self.dl_bufs.buf(i)[..n].to_vec());
                        }
                        self.post(1);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Gives `n` more buffers to the inbound channel (entry i always has
    /// buffer i).
    fn post(&mut self, n: usize) {
        for _ in 0..n {
            let i = self.dl_wp;
            self.dl.as_mut_slice()[i * 16..][..16].copy_from_slice(&fw::xfer_el(self.dl_bufs.phys(i), DL_BUF as u32));
            self.dl_wp = (i + 1) % TRES;
        }
        self.ring(&self.chan_ctx, DL * CTX, self.dl.phys() + self.dl_wp as u64 * 16, self.chdb + DL * 8);
    }

    /// Sends a packet and waits until the card has taken it.
    pub(crate) fn send(&mut self, p: &[u8]) -> Result<(), Fail> {
        if p.len() > UL_BUF {
            return Err(Fail("QRTR packet too long", p.len() as u32));
        }
        let b = self.ul_wp % UL_BUFS;
        self.ul_bufs.buf(b)[..p.len()].copy_from_slice(p);
        let i = self.ul_wp;
        self.ul.as_mut_slice()[i * 16..][..16].copy_from_slice(&fw::xfer_el(self.ul_bufs.phys(b), p.len() as u32));
        self.ul_wp = (i + 1) % TRES;
        let want = self.ul_done + 1;
        self.ring(&self.chan_ctx, UL * CTX, self.ul.phys() + self.ul_wp as u64 * 16, self.chdb + UL * 8);
        self.until(2000, |m| m.ul_done >= want).then_some(()).ok_or(Fail("the card did not take a packet", self.ee))
    }

    fn until(&mut self, ms: u64, mut done: impl FnMut(&mut Mhi) -> bool) -> bool {
        let start = time_ms();
        loop {
            self.poll();
            if done(self) {
                return true;
            }
            if time_ms() - start > ms {
                return false;
            }
            sleep_ms(1);
        }
    }

    fn start_channel(&mut self, ch: usize) -> Result<(), Fail> {
        // Enabled, no burst mode.
        self.chan_ctx.write::<u32>(ch * CTX, 1 | 2 << 8);
        self.cmd_code = None;
        self.cmds.as_mut_slice()[self.cmd_wp * 16..][..16].copy_from_slice(&fw::cmd_el(ev::START_CHAN, ch as u32));
        self.cmd_wp = (self.cmd_wp + 1) % CMDS;
        self.ring(&self.cmd_ctx, 0, self.cmds.phys() + self.cmd_wp as u64 * 16, reg::CRDB);
        if !self.until(2000, |m| m.cmd_code.is_some()) {
            return Err(Fail("no answer to a channel start", ch as u32));
        }
        match self.cmd_code {
            Some(1) => Ok(()),
            c => Err(Fail("the card refused a channel", c.unwrap_or(0))),
        }
    }

    /// The boot ROM's loader: one contiguous piece.
    fn bhi_load(&self, at: u64, len: usize) -> Result<(), Fail> {
        let r = |o: usize| self.bhi + o;
        self.d.w(r(bhi::STATUS), 0);
        self.d.w(r(bhi::IMG_HI), (at >> 32) as u32);
        self.d.w(r(bhi::IMG_LO), at as u32);
        self.d.w(r(bhi::IMG_SIZE), len as u32);
        fence(Ordering::SeqCst);
        self.d.w(r(bhi::IMG_DB), time_ms() as u32 & 0x3fff_ffff | 1);
        let mut st = 0;
        wait_until(5000, || {
            st = self.d.r(r(bhi::STATUS)) >> 30;
            st >= 2
        });
        if st == 2 {
            Ok(())
        } else {
            Err(Fail("the boot ROM did not take the firmware", self.d.r(r(bhi::ERR_CODE))))
        }
    }

    /// The first image's loader: a table of pieces.
    fn bhie_load(&self, table: &Dma, pieces: usize) -> Result<(), Fail> {
        let r = |o: usize| self.bhie + o;
        self.d.w(r(bhie::TX_HI), (table.phys() >> 32) as u32);
        self.d.w(r(bhie::TX_LO), table.phys() as u32);
        self.d.w(r(bhie::TX_SIZE), pieces as u32 * 16);
        fence(Ordering::SeqCst);
        self.d.w(r(bhie::TX_DB), time_ms() as u32 & 0x3fff_ffff | 1);
        let mut st = 0;
        wait_until(5000, || {
            st = self.d.r(r(bhie::TX_STATUS)) >> 30;
            st >= 2
        });
        if st == 2 {
            Ok(())
        } else {
            Err(Fail("the card did not take the whole firmware", st))
        }
    }

    /// From the boot ROM to a running firmware and an open QRTR channel.
    pub(crate) fn boot(&mut self, fw: &[u8]) -> Result<(), Fail> {
        let d = self.d;
        self.bhi = d.r(reg::BHI_OFF) as usize;
        self.bhie = d.r(reg::BHIE_OFF) as usize;
        if self.bhi == 0 || self.bhie == 0 || self.bhi.max(self.bhie) >= 0x200_0000 {
            return Err(Fail("no MHI loader registers", self.bhi as u32));
        }
        for o in (0..=0x18).step_by(4) {
            d.w(self.bhie + bhie::RX_VEC + o, 0);
        }
        d.w(self.bhi + bhi::INTVEC, 0);
        if self.hw_state() == STATE_SYS_ERR {
            d.mhi_reset();
            d.w(self.bhi + bhi::INTVEC, 0);
        }
        let ee = self.exec_env();
        if !matches!(ee, EE_PBL | EE_PTHRU | EE_EDL) {
            return Err(Fail("the card is not in its boot ROM", ee));
        }

        // The image in pieces; the last page is their table.
        let table = dma(fw.len().div_ceil(SEGMENT) * 16)?;
        for (i, c) in fw.chunks(SEGMENT).enumerate() {
            let m = dma(c.len())?;
            m.as_mut_slice()[..c.len()].copy_from_slice(c);
            table.write::<u64>(i * 16, m.phys());
            table.write::<u64>(i * 16 + 8, c.len() as u64);
            self.image.push(m);
        }
        let pieces = self.image.len();
        self.bhi_load(self.image[0].phys(), fw.len().min(SEGMENT))?;
        justdrv::info!("stage 2: the boot ROM took the first image");

        if !wait_until(10_000, || d.r(reg::CTRL) & 2 == 0 && d.r(reg::STATUS) & 1 != 0 && self.hw_state() != STATE_SYS_ERR) {
            return Err(Fail("MHI did not get ready", d.r(reg::STATUS)));
        }
        self.contexts();
        d.w(reg::CTRL, STATE_M0 << 8);
        if !self.until(10_000, |m| m.state == STATE_M0) {
            return Err(Fail("MHI did not start", self.hw_state()));
        }
        // The loader's image runs: the rest of the firmware.
        // (The register too: its event may have come before the rings.)
        if !self.until(10_000, |m| m.runs(&[EE_SBL, EE_AMSS, EE_WFW])) {
            return Err(Fail("the first image did not start", self.exec_env()));
        }
        if self.ee == EE_SBL {
            self.bhie_load(&table, pieces)?;
            justdrv::info!("stage 2: the whole firmware is loaded ({} KiB)", fw.len() >> 10);
        }
        self.image.push(table);
        if !self.until(10_000, |m| m.runs(&[EE_AMSS, EE_WFW])) {
            return Err(Fail("the firmware did not start", self.exec_env()));
        }
        // The card stays awake from here on.
        self.w64(self.chdb + WAKE * 8, 1);
        self.start_channel(UL)?;
        self.start_channel(DL)?;
        self.post(TRES - 1);
        Ok(())
    }

    fn contexts(&mut self) {
        let d = self.d;
        self.chdb = d.r(reg::CHDB_OFF) as usize;
        self.erdb = d.r(reg::ERDB_OFF) as usize;
        for (n, &len) in EVENTS.iter().enumerate() {
            let base = self.events[n].phys();
            // One millisecond of moderation, vector 0.
            self.ev_ctx.write::<u32>(n * CTX, 1 << 16);
            self.ev_ctx.write::<u32>(n * CTX + 4, 1);
            self.ev_ctx.write::<u32>(n * CTX + 8, 0);
            ring_ctx(&self.ev_ctx, n * CTX, base, len * 16, base + (len as u64 - 1) * 16);
        }
        for (ch, dir, base) in [(UL, 1, self.ul.phys()), (DL, 2, self.dl.phys())] {
            self.chan_ctx.write::<u32>(ch * CTX, 2 << 8);
            self.chan_ctx.write::<u32>(ch * CTX + 4, dir);
            self.chan_ctx.write::<u32>(ch * CTX + 8, 1);
            ring_ctx(&self.chan_ctx, ch * CTX, base, TRES * 16, base);
        }
        ring_ctx(&self.cmd_ctx, 0, self.cmds.phys(), CMDS * 16, self.cmds.phys());
        fence(Ordering::SeqCst);
        self.w64(reg::CCABAP, self.chan_ctx.phys());
        self.w64(reg::ECABAP, self.ev_ctx.phys());
        self.w64(reg::CRCBAP, self.cmd_ctx.phys());
        self.w64(reg::CTRL_BASE, 0);
        self.w64(reg::DATA_BASE, 0);
        self.w64(reg::CTRL_LIMIT, 0xffff_ffff);
        self.w64(reg::DATA_LIMIT, 0xffff_ffff);
        // Two event rings, none for the hardware channels.
        let v = d.r(reg::CFG);
        d.w(reg::CFG, v & 0x0000_ffff | 2 << 16);
        for (n, &len) in EVENTS.iter().enumerate() {
            self.w64(self.erdb + n * 8, self.events[n].phys() + (len as u64 - 1) * 16);
        }
    }
}
