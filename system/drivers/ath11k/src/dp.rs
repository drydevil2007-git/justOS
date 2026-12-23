//! The data path: frames in and out through rings.
//!
//! Out: an entry in the "transmit classifier" ring for each frame, and a
//! completion back. In: the radio takes buffers from a ring we fill; the
//! reorder engine hands the filled ones back in four rings, by a hash of
//! the frame. Frames with errors come back as lists ("link descriptors")
//! in rings of their own: their buffers are used again and the lists
//! returned.
//!
//! Everything is raw 802.11: the kernel encrypts, decrypts, reorders. So
//! each TID's queue in the reorder engine has the smallest window.
//!
//! The sequences follow the Linux ath11k driver (dp.c, dp_rx.c, hal_rx.c,
//! hal_tx.c), Copyright (c) 2018-2019 The Linux Foundation, (c) 2021-2023
//! Qualcomm Innovation Center, Inc., BSD-3-Clause-Clear licence; written
//! again in Rust, no code copied.

use crate::dev::{dma, Fail, Pool};
use crate::hif::{Hal, Srng, Way, When};
use alloc::vec::Vec;
use ath11k_fw::hal::{self, htt, ring, Chip, RxInfo};
use core::sync::atomic::{fence, Ordering};
use justdrv::Dma;

const OTHER: When = When { batch: 1, timer_us: 256, low: 0 };
const RX: When = When { batch: 128, timer_us: 500, low: 0 };
const TX: When = When { batch: 256, timer_us: 1000, low: 0 };

const LINKS: usize = 16384;
/// Buffers waiting for frames. Number 0 is never used, so that an empty
/// entry is not taken for one.
const RX_BUFS: usize = 1024;
const STATUS_BUFS: usize = 128;
/// Queue sets, used in turn: a new peer never gets the memory the reorder
/// engine may still hold of the last one.
const QUEUE_SETS: usize = 16;
pub(crate) const TIDS: u32 = 17;
const QUEUE_SET: usize = TIDS as usize * hal::REO_QUEUE;

pub(crate) struct Dp {
    links: Dma,
    release: Srng,
    tcl: Srng,
    tcl_status: Srng,
    tx_done: Srng,
    reo: [Srng; 4],
    reo_err: Srng,
    reo_status: Srng,
    wbm_err: Srng,
    rx_fill: Srng,
    mac_fill: [Srng; 2],
    radio_err: [Srng; 2],
    status_fill: [Srng; 2],
    /// Rings the card has to have and we never use.
    _idle: [Srng; 4],
    bufs: Pool,
    _status_bufs: Pool,
    queues: Dma,
    queue_set: usize,
    /// The buffers of a frame that goes on in the next entry.
    part: [Vec<Vec<u8>>; 4],
    pub(crate) dropped: u32,
}

impl Dp {
    /// The rings, before the firmware's Wi-Fi is told anything.
    pub(crate) fn new(h: &Hal) -> Result<Dp, Fail> {
        let links = dma(LINKS * hal::LINK_DESC)?;
        let mut idle = h.ring(ring::WBM_IDLE_LINK, Way::Src, LINKS as u32, 2, OTHER)?;
        for i in 0..LINKS - 1 {
            h.push(&mut idle, &hal::buf_addr(links.phys() + (i * hal::LINK_DESC) as u64, hal::RBM_IDLE_DESC, 0));
        }
        h.commit(&idle);
        let src = |id, n, e| h.ring(id, Way::Src, n, e, OTHER);
        let dst = |id, n, e, w| h.ring(id, Way::Dst, n, e, w);
        // The radio's rings: the ones of its second MAC are 15 further on.
        let mac = |id: usize, m: usize| id + m * ring::LMAC_RINGS;
        let fill = |id, n: u32| h.ring(id, Way::Src, n, 2, When { batch: 0, timer_us: 500, low: n >> 3 });

        let mut cmd = src(ring::REO_CMD, 256, 10)?;
        // Each command has its number from the start.
        for i in 0..255u32 {
            h.push(&mut cmd, &[0, i + 1]);
        }
        cmd.rewind();

        let dp = Dp {
            release: src(ring::SW2WBM_RELEASE, 1024, 8)?,
            tcl: src(ring::SW2TCL1, 512, 8)?,
            tcl_status: dst(ring::TCL_STATUS, 32, 9, OTHER)?,
            tx_done: dst(ring::WBM2SW0, 1024, 8, TX)?,
            reo: [dst(0, 2048, 16, RX)?, dst(1, 2048, 16, RX)?, dst(2, 2048, 16, RX)?, dst(3, 2048, 16, RX)?],
            reo_err: dst(ring::REO2TCL, 128, 16, OTHER)?,
            reo_status: dst(ring::REO_STATUS, 256, 26, OTHER)?,
            wbm_err: dst(ring::WBM2SW3, 1024, 8, OTHER)?,
            rx_fill: fill(ring::SW2RXDMA0_BUF, 2 * RX_BUFS as u32)?,
            mac_fill: [fill(mac(ring::SW2RXDMA1_BUF, 0), 1024)?, fill(mac(ring::SW2RXDMA1_BUF, 1), 1024)?],
            radio_err: [dst(mac(ring::RXDMA2SW0, 0), 1024, 8, OTHER)?, dst(mac(ring::RXDMA2SW0, 1), 1024, 8, OTHER)?],
            status_fill: [fill(mac(ring::SW2RXDMA1_STATBUF, 0), 1024)?, fill(mac(ring::SW2RXDMA1_STATBUF, 1), 1024)?],
            _idle: [idle, cmd, src(ring::TCL_CMD, 32, 8)?, src(ring::SW2REO, 32, 8)?],
            bufs: Pool::new(RX_BUFS, hal::RX_BUF)?,
            _status_bufs: Pool::new(STATUS_BUFS * 2, hal::RX_BUF)?,
            queues: dma(QUEUE_SETS * QUEUE_SET)?,
            queue_set: 0,
            part: Default::default(),
            dropped: 0,
            links,
        };
        Ok(dp)
    }

    /// The reorder engine: errors, ageing, the spread over the four rings.
    /// After the firmware said it is there.
    pub(crate) fn reo_setup(&self, h: &Hal) {
        let d = &h.d;
        let new = d.chip == Chip::Wcn6855;
        let mut v = d.r(hal::REO) | 1 << 2 | 1 << 3;
        if new {
            let m = d.r(hal::REO + 0x630);
            d.w(hal::REO + 0x630, m & !(0xf << 17));
        } else {
            v &= !(7 << 23);
        }
        d.w(hal::REO, v);
        for i in 0..4 {
            d.w(hal::reo_aging(d.chip) + i * 4, 40_000);
        }
        let map = hal::reo_hash_map(d.chip);
        for i in if new { 2..4 } else { 0..4 } {
            let at = hal::REO + 4 + i * 4;
            let keep = if new { 0 } else { d.r(at) & 0xff };
            d.w(at, map | keep);
        }
    }

    /// The buffers posted, and the messages that tell the firmware about
    /// the radio's rings.
    pub(crate) fn radio_rings(&mut self, h: &Hal) -> Vec<[u32; 13]> {
        for id in 1..RX_BUFS as u32 {
            self.give(h, id);
        }
        h.commit(&self.rx_fill);
        for (m, s) in self.status_fill.iter_mut().enumerate() {
            for i in 0..STATUS_BUFS {
                let pa = self._status_bufs.phys(m * STATUS_BUFS + i);
                h.push(s, &hal::buf_addr(pa, hal::RBM_SW1, 0));
            }
            h.commit(s);
        }
        let mut out = Vec::from([h.describe(&self.rx_fill, 0, htt::HOST_TO_FW_RXBUF, htt::SW_TO_SW)]);
        for m in 0..2 {
            out.push(h.describe(&self.mac_fill[m], m as u32, htt::RX_HOST_BUF, htt::SW_TO_HW));
        }
        for m in 0..2 {
            out.push(h.describe(&self.radio_err[m], m as u32, htt::RX_NON_MON_DEST, htt::HW_TO_SW));
        }
        for m in 0..2 {
            out.push(h.describe(&self.status_fill[m], m as u32, htt::RX_MON_STATUS, htt::SW_TO_HW));
        }
        out.iter().map(htt::srng_setup).collect()
    }

    /// Gives a buffer (back) to the radio.
    fn give(&mut self, h: &Hal, id: u32) {
        let done = hal::rx_done_at(h.d.chip);
        self.bufs.buf(id as usize)[done..done + 4].fill(0);
        h.push(&mut self.rx_fill, &hal::buf_addr(self.bufs.phys(id as usize), hal::RBM_SW1, id));
    }

    /// The number of the buffer a cookie names, if it is one.
    fn buffer(cookie: u32) -> Option<u32> {
        let id = cookie & 0x3_ffff;
        (1..RX_BUFS as u32).contains(&id).then_some(id)
    }

    /// The frames that came in.
    pub(crate) fn receive(&mut self, h: &Hal) -> Vec<(Vec<u8>, RxInfo)> {
        let mut out = Vec::new();
        let mut filled = false;
        for n in 0..4 {
            let mut any = false;
            while let Some(e) = h.pop(&mut self.reo[n]) {
                any = true;
                let (cookie, more, good) = hal::reo_entry(&e);
                let Some(id) = Self::buffer(cookie) else { continue };
                fence(Ordering::Acquire);
                let b = self.bufs.buf(id as usize).to_vec();
                self.give(h, id);
                self.part[n].push(b);
                if !good || self.part[n].len() > 8 {
                    self.part[n].clear();
                    self.dropped += 1;
                } else if !more {
                    let f = hal::rx_frame(h.d.chip, &core::mem::take(&mut self.part[n]));
                    self.dropped += u32::from(f.is_none());
                    out.extend(f);
                }
            }
            if any {
                h.commit(&self.reo[n]);
                filled = true;
            }
        }
        filled |= self.errors(h);
        if filled {
            h.commit(&self.rx_fill);
        }
        out
    }

    /// Frames the card gave up on: their memory back to where it was.
    fn errors(&mut self, h: &Hal) -> bool {
        let mut any = false;
        while let Some(e) = h.pop(&mut self.reo_err) {
            any = true;
            // Word 7: the entry is a list of buffers, or a buffer.
            if e[7] >> 8 & 1 != 0 {
                self.unlink(h, [e[0], e[1]]);
            } else if let Some(id) = Self::buffer(hal::buf_addr_get([e[0], e[1]]).2) {
                self.give(h, id);
            }
            self.dropped += 1;
        }
        h.commit(&self.reo_err);
        for m in 0..2 {
            while let Some(e) = h.pop(&mut self.radio_err[m]) {
                any = true;
                self.unlink(h, [e[0], e[1]]);
                self.dropped += 1;
            }
            h.commit(&self.radio_err[m]);
        }
        while let Some(e) = h.pop(&mut self.wbm_err) {
            any = true;
            if let Some(id) = Self::buffer(hal::buf_addr_get([e[0], e[1]]).2) {
                self.give(h, id);
            }
            self.dropped += 1;
        }
        h.commit(&self.wbm_err);
        any
    }

    /// The buffers of a list, and the list itself, given back.
    fn unlink(&mut self, h: &Hal, addr: [u32; 2]) {
        let (pa, _, _) = hal::buf_addr_get(addr);
        let at = pa.wrapping_sub(self.links.phys()) as usize;
        if at >= LINKS * hal::LINK_DESC || !at.is_multiple_of(hal::LINK_DESC) {
            return;
        }
        fence(Ordering::Acquire);
        for cookie in hal::link_buffers(&self.links.as_slice()[at..at + hal::LINK_DESC]) {
            if let Some(id) = Self::buffer(cookie) {
                self.give(h, id);
            }
        }
        h.push(&mut self.release, &hal::link_release(addr));
        h.commit(&self.release);
    }

    pub(crate) fn send(&mut self, h: &Hal, paddr: u64, id: u32, len: usize, tid: u8, vdev: u32) -> bool {
        let ok = h.push(&mut self.tcl, &hal::tcl_data(paddr, id, len, tid, vdev));
        if ok {
            h.commit(&self.tcl);
        }
        ok
    }

    /// The frames the card is done sending.
    pub(crate) fn sent(&mut self, h: &Hal) -> Vec<u32> {
        let mut out = Vec::new();
        while let Some(e) = h.pop(&mut self.tx_done) {
            out.push(hal::tx_done_id(&e));
        }
        if !out.is_empty() {
            h.commit(&self.tx_done);
        }
        for s in [&mut self.tcl_status, &mut self.reo_status] {
            while h.pop(s).is_some() {}
            h.commit(s);
        }
        out
    }

    /// Fresh queues for a peer: the address of TID 0's; the next one is
    /// [`hal::REO_QUEUE`] bytes further on.
    pub(crate) fn peer_queues(&mut self) -> u32 {
        self.queue_set = (self.queue_set + 1) % QUEUE_SETS;
        let base = self.queue_set * QUEUE_SET;
        for tid in 0..TIDS {
            for (i, w) in hal::reo_queue(tid).into_iter().enumerate() {
                self.queues.write::<u32>(base + tid as usize * hal::REO_QUEUE + i * 4, w);
            }
        }
        fence(Ordering::SeqCst);
        self.queues.phys() as u32 + base as u32
    }

    /// The DSCP to TID table 0 (the frames carry their TID, but the card
    /// reads it anyway): the precedence is the TID.
    pub(crate) fn tid_map(&self, h: &Hal) {
        let d = &h.d;
        let v = d.r(hal::TCL + 0x14);
        d.w(hal::TCL + 0x14, v | 1 << 17);
        let mut bits = [0u8; 24];
        for i in 0..64usize {
            for b in 0..3 {
                if i >> 3 & 1 << b != 0 {
                    bits[(i * 3 + b) / 8] |= 1 << ((i * 3 + b) % 8);
                }
            }
        }
        for (i, w) in bits.as_chunks::<4>().0.iter().enumerate() {
            d.w(hal::TCL + 0x2c + i * 4, u32::from_le_bytes(*w));
        }
        d.w(hal::TCL + 0x14, v & !(1 << 17));
    }
}
