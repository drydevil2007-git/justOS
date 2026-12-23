//! The rings (SRNG) all the data goes through, the copy engines (rings
//! that carry messages) and HTC (endpoints, with credits for WMI).
//!
//! A ring lives in memory. Its owner's pointer is a register or, for the
//! rings of the radio's own processor, a word in memory; the other side's
//! pointer always comes back as a word in memory, one per ring.
//!
//! The sequences follow the Linux ath11k driver (hal.c, ce.c, htc.c),
//! Copyright (c) 2018-2019 The Linux Foundation, (c) 2021-2023 Qualcomm
//! Innovation Center, Inc., BSD-3-Clause-Clear licence; written again in
//! Rust, no code copied.

use crate::dev::{dma, Dev, Fail, Pool};
use alloc::vec::Vec;
use ath11k_fw::hal::{self, htc, htt, ring, svc};
use core::sync::atomic::{fence, Ordering};
use justdrv::{sleep_ms, time_ms, Dma};

/// Rings, and the words where both sides leave their pointers.
pub(crate) struct Hal {
    pub(crate) d: Dev,
    /// The card's pointers, by ring id.
    rdp: Dma,
    /// Ours, for the radio's rings (id - 128).
    wrp: Dma,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// We fill it.
    Src,
    /// The card fills it.
    Dst,
}

/// When the card interrupts for a ring.
#[derive(Clone, Copy)]
pub(crate) struct When {
    pub(crate) batch: u32,
    pub(crate) timer_us: u32,
    pub(crate) low: u32,
}

pub(crate) struct Srng {
    id: usize,
    way: Way,
    mem: Dma,
    /// Words in an entry and in the ring.
    entry: u32,
    size: u32,
    /// Our pointer, in words, and its register.
    at: u32,
    reg: usize,
    when: When,
}

impl Hal {
    pub(crate) fn new(d: Dev) -> Result<Hal, Fail> {
        Ok(Hal { d, rdp: dma(256 * 4)?, wrp: dma(256 * 4)? })
    }

    /// A ring in memory; one of the radio's is announced to the firmware
    /// later ([`Hal::describe`]), the others are set up here.
    pub(crate) fn ring(&self, id: usize, way: Way, entries: u32, entry: u32, when: When) -> Result<Srng, Fail> {
        let size = entries * entry;
        let mem = dma(size as usize * 4)?;
        let mut s = Srng { id, way, mem, entry, size, at: 0, reg: 0, when };
        if id < ring::LMAC {
            let (base, ptr) = hal::ring_regs(self.d.chip, id).ok_or(Fail("no such ring", id as u32))?;
            s.reg = ptr + if way == Way::Src { 0 } else { 4 };
            self.setup(&s, base, ptr);
        }
        Ok(s)
    }

    fn setup(&self, s: &Srng, base: usize, ptr: usize) {
        let d = &self.d;
        let (pa, back) = (s.mem.phys(), self.rdp.phys() + s.id as u64 * 4);
        let (msi_at, int_at, back_at) = if s.way == Way::Src { (0x48, 0x30, 0x1c) } else { (0x48, 0x24, 0x14) };
        if let Some((a, data)) = d.msi {
            d.w(base + msi_at, a as u32);
            d.w(base + msi_at + 4, (a >> 32) as u32 & 0xff | 1 << 8);
            d.w(base + msi_at + 8, data);
        }
        d.w(base, pa as u32);
        d.w(base + 4, (pa >> 32) as u32 & 0xff | s.size << 8);
        let batch = s.when.batch * s.entry;
        if s.way == Way::Src {
            d.w(base + 8, s.entry);
            d.w(base + int_at, s.when.timer_us << 16 | batch);
            d.w(base + int_at + 4, s.when.low);
        } else {
            d.w(base + 8, (s.id as u32) << 8 | s.entry);
            d.w(base + int_at, (s.when.timer_us >> 3) << 16 | batch);
        }
        if s.id != ring::WBM_IDLE_LINK {
            d.w(base + back_at, back as u32);
            d.w(base + back_at + 4, (back >> 32) as u32);
        }
        d.w(ptr, 0);
        d.w(ptr + 4, 0);
        // On; a source ring without its loop counter.
        d.w(base + 0x10, if s.way == Way::Src { 1 << 6 | 1 << 1 } else { 1 << 6 });
    }

    /// One of the radio's rings as the firmware is told about it.
    pub(crate) fn describe(&self, s: &Srng, mac: u32, what: u32, kind: u32) -> htt::Srng {
        let ours = self.wrp.phys() + (s.id - ring::LMAC) as u64 * 4;
        let theirs = self.rdp.phys() + s.id as u64 * 4;
        let (head, tail) = if s.way == Way::Src { (ours, theirs) } else { (theirs, ours) };
        htt::Srng {
            mac,
            ring: what,
            kind,
            base: s.mem.phys(),
            entries: s.size / s.entry,
            entry: s.entry,
            head,
            tail,
            msi: self.d.msi,
            batch: s.when.batch,
            timer_us: s.when.timer_us,
            low: s.when.low,
        }
    }

    fn theirs(&self, id: usize) -> u32 {
        self.rdp.read::<u32>(id * 4)
    }

    /// Tells the card how far we are.
    pub(crate) fn commit(&self, s: &Srng) {
        fence(Ordering::SeqCst);
        if s.id >= ring::LMAC {
            self.wrp.write::<u32>((s.id - ring::LMAC) * 4, s.at);
        } else {
            self.d.w(s.reg, s.at);
        }
    }

    /// Adds an entry (seen by the card at the next commit); false: full.
    pub(crate) fn push(&self, s: &mut Srng, e: &[u32]) -> bool {
        let next = (s.at + s.entry) % s.size;
        if next == self.theirs(s.id) {
            return false;
        }
        for i in 0..s.entry as usize {
            s.mem.write::<u32>((s.at as usize + i) * 4, e.get(i).copied().unwrap_or(0));
        }
        s.at = next;
        true
    }

    /// The next entry the card has written.
    pub(crate) fn pop(&self, s: &mut Srng) -> Option<[u32; 16]> {
        if self.theirs(s.id) == s.at {
            return None;
        }
        fence(Ordering::Acquire);
        let mut e = [0u32; 16];
        for (i, w) in e.iter_mut().enumerate().take(s.entry as usize) {
            *w = s.mem.read::<u32>((s.at as usize + i) * 4);
        }
        s.at = (s.at + s.entry) % s.size;
        Some(e)
    }
}

impl Srng {
    /// Back to the start: what was pushed is preset, not given.
    pub(crate) fn rewind(&mut self) {
        self.at = 0;
    }

    /// The entry the next push writes.
    fn slot(&self) -> usize {
        (self.at / self.entry) as usize
    }
}

const TX_BUF: usize = 2048;

/// Messages out: buffer i belongs to entry i.
struct PipeOut {
    ring: Srng,
    bufs: Pool,
}
/// Messages in: the buffers given, and what was put in them.
struct PipeIn {
    ring: Srng,
    done: Srng,
    bufs: Pool,
    rd: usize,
}

pub(crate) struct Hif {
    pub(crate) h: Hal,
    out: [Option<PipeOut>; 9],
    inp: Vec<PipeIn>,
    /// WMI's credits: how many, and the bytes of one.
    credits: u32,
    credit_size: u32,
    /// The sequence number of each endpoint.
    seq: [u8; 16],
    pub(crate) wmi_eid: u8,
    pub(crate) htt_eid: u8,
}

impl Hif {
    pub(crate) fn new(h: Hal) -> Result<Hif, Fail> {
        let mut out: [Option<PipeOut>; 9] = Default::default();
        let mut inp = Vec::new();
        for (n, &(src, max, dst)) in hal::HOST_CE.iter().enumerate() {
            if src != 0 {
                let ring = h.ring(ring::CE_SRC + n, Way::Src, src as u32, 4, When { batch: 1, timer_us: 0, low: 0 })?;
                out[n] = Some(PipeOut { ring, bufs: Pool::new(src, TX_BUF)? });
            }
            if dst != 0 {
                let mut ring = h.ring(ring::CE_DST + n, Way::Src, dst as u32, 2, When { batch: 0, timer_us: 1024, low: dst as u32 - 3 })?;
                let (base, _) = hal::ring_regs(h.d.chip, ring::CE_DST + n).unwrap_or((0, 0));
                let v = h.d.r(base + 0xb0);
                h.d.w(base + 0xb0, v & !0xffff | max as u32);
                let done = h.ring(ring::CE_STATUS + n, Way::Dst, dst as u32, 4, When { batch: 1, timer_us: 0x1000, low: 0 })?;
                let bufs = Pool::new(dst, max)?;
                for i in 0..dst - 1 {
                    h.push(&mut ring, &in_desc(bufs.phys(i)));
                }
                h.commit(&ring);
                inp.push(PipeIn { ring, done, bufs, rd: 0 });
            }
        }
        Ok(Hif { h, out, inp, credits: 1, credit_size: 0, seq: [0; 16], wmi_eid: 0xff, htt_eid: 0xff })
    }

    pub(crate) fn send(&mut self, eid: u8, pipe: usize, msg: &[u8]) -> Result<(), Fail> {
        let len = msg.len() + htc::HDR;
        let Some(p) = self.out.get_mut(pipe).and_then(|p| p.as_mut()).filter(|_| len <= TX_BUF) else {
            return Err(Fail("message too long", len as u32));
        };
        let wmi = eid == self.wmi_eid;
        let need = if wmi && self.credit_size != 0 { (len as u32).div_ceil(self.credit_size) } else { 0 };
        if need > self.credits {
            return Err(Fail("no HTC credits", self.credits));
        }
        let i = p.ring.slot();
        let seq = &mut self.seq[usize::from(eid & 15)];
        // The ring is asked first: a buffer still on its way is not touched.
        let pa = p.bufs.phys(i);
        let desc = [pa as u32, (pa >> 32) as u32 & 0xff | (len as u32) << 16, 0, 0];
        if !self.h.push(&mut p.ring, &desc) {
            return Err(Fail("copy engine full", pipe as u32));
        }
        let b = p.bufs.buf(i);
        b[..htc::HDR].copy_from_slice(&htc::header(eid, msg.len(), *seq, wmi));
        b[htc::HDR..len].copy_from_slice(msg);
        *seq = seq.wrapping_add(1);
        self.credits -= need;
        self.h.commit(&p.ring);
        Ok(())
    }

    /// The messages that came in: endpoint and payload.
    pub(crate) fn poll(&mut self) -> Vec<(u8, Vec<u8>)> {
        let mut msgs = Vec::new();
        for p in &mut self.inp {
            let mut any = false;
            while let Some(e) = self.h.pop(&mut p.done) {
                let len = (e[0] >> 16) as usize;
                let b = p.bufs.buf(p.rd);
                msgs.push(b[..len.min(b.len())].to_vec());
                p.rd = (p.rd + 1) % (p.ring.size / p.ring.entry) as usize;
                let i = p.ring.slot();
                self.h.push(&mut p.ring, &in_desc(p.bufs.phys(i)));
                any = true;
            }
            if any {
                self.h.commit(&p.done);
                self.h.commit(&p.ring);
            }
        }
        let mut out = Vec::new();
        for m in msgs {
            let Some((eid, body, credits)) = htc::parse(&m) else { continue };
            for (e, n) in credits {
                if e == self.wmi_eid {
                    self.credits += u32::from(n);
                }
            }
            if !body.is_empty() {
                out.push((eid, body.to_vec()));
            }
        }
        out
    }

    fn control(&mut self, id: u32, ms: u64) -> Result<Vec<u8>, Fail> {
        let start = time_ms();
        loop {
            for (eid, m) in self.poll() {
                if eid == 0 && m.len() >= 8 && u32::from(m[0]) | u32::from(m[1]) << 8 == id {
                    return Ok(m);
                }
            }
            if time_ms() - start > ms {
                return Err(Fail("no HTC message", id));
            }
            sleep_ms(1);
        }
    }

    fn connect(&mut self, service: u32) -> Result<u8, Fail> {
        self.send(0, hal::ul_pipe(svc::RSVD_CTRL), &htc::connect(service, self.credits))?;
        let m = self.control(htc::CONNECT_RESP, 1000)?;
        match htc::parse_connect(&m) {
            (s, 0, eid, _) if s == service => Ok(eid),
            (_, st, _, _) => Err(Fail("HTC service refused", u32::from(st))),
        }
    }

    /// Stage 5: the firmware's greeting, and the two services.
    pub(crate) fn connect_all(&mut self) -> Result<(), Fail> {
        let m = self.control(htc::READY, 5000)?;
        self.credit_size = u32::from(m[4]) | u32::from(m[5]) << 8;
        self.htt_eid = self.connect(svc::HTT_DATA)?;
        self.wmi_eid = self.connect(svc::WMI_CONTROL)?;
        self.send(0, hal::ul_pipe(svc::RSVD_CTRL), &htc::start())
    }
}

fn in_desc(pa: u64) -> [u32; 2] {
    [pa as u32, (pa >> 32) as u32 & 0xff]
}
