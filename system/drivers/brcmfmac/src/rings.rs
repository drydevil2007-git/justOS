//! The rings shared with the firmware, and commands, events and frames
//! over them.

use crate::pcie::{Card, Fail};
use alloc::vec::Vec;
use brcm_fw::cmd;
use brcm_fw::le32;
use brcm_fw::msg::{self, Completion};
use justdrv::{sleep_ms, time_ms, Dma};

/// Buffers for received frames, command replies, events and frames to send.
const RX_BUFS: usize = 256;
const RX_SIZE: usize = 2048;
const CTRL_BUFS: usize = 8;
const CTRL_SIZE: usize = 8192;
const TX_BUFS: usize = 256;
const TX_SIZE: usize = 2048;
/// Messages of a ring of frames to send.
const FLOW_ITEMS: u16 = 512;
/// The numbers of the buffers we give: their kind, then which one.
const ID_REPLY: u32 = 0x1000;
const ID_EVENT: u32 = 0x2000;

/// What the firmware may ask through the mailbox.
const MB_SLEEP: u32 = 2;
const MB_HALT: u32 = 0x1000_0000;

/// Buffers of the same size out of small contiguous blocks.
struct Pool {
    blocks: Vec<Dma>,
    size: usize,
    each: usize,
}

impl Pool {
    fn new(count: usize, size: usize) -> Result<Pool, Fail> {
        const BLOCK: usize = 16384;
        let each = BLOCK / size;
        let mut blocks = Vec::new();
        for _ in 0..count.div_ceil(each) {
            blocks.push(Dma::new(BLOCK).ok_or(Fail("no memory for buffers", size as u32))?);
        }
        Ok(Pool { blocks, size, each })
    }

    fn phys(&self, i: usize) -> u64 {
        self.blocks[i / self.each].phys() + (i % self.each * self.size) as u64
    }

    #[allow(clippy::mut_from_ref)]
    fn buf(&self, i: usize) -> &mut [u8] {
        let o = i % self.each * self.size;
        &mut self.blocks[i / self.each].as_mut_slice()[o..o + self.size]
    }
}

/// Where a ring's two pointers live: the chip's memory, or ours.
#[derive(Clone, Copy)]
enum Index {
    Card(u32),
    Host(usize),
}

struct Ring {
    mem: Dma,
    depth: u16,
    item: usize,
    w: u16,
    r: u16,
    w_at: Index,
    r_at: Index,
}

impl Ring {
    fn new(depth: u16, item: usize, w_at: Index, r_at: Index) -> Result<Ring, Fail> {
        let mem = Dma::new(usize::from(depth) * item).ok_or(Fail("no memory for a ring", depth.into()))?;
        Ok(Ring { mem, depth, item, w: 0, r: 0, w_at, r_at })
    }
}

/// A ring of frames for one access category.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FlowState {
    Closed,
    Opening,
    Open,
    Closing,
}

struct Flow {
    ring: Ring,
    state: FlowState,
    /// Buffers waiting for the ring to open.
    waiting: Vec<(usize, [u8; 14], u8, usize)>,
}

pub(crate) struct Rings {
    pub(crate) card: Card,
    shared: u32,
    pub(crate) version: u32,
    pub(crate) host_index: bool,
    data_offset: usize,
    index: Option<Dma>,
    _scratch: [Dma; 2],
    ctrl: Ring,
    rx_post: Ring,
    /// Command replies, sent frames, received frames.
    done: [Ring; 3],
    flows: Vec<Flow>,
    rx: Pool,
    rx_free: Vec<u16>,
    replies: Pool,
    events_mem: Pool,
    ctrl_free: Vec<u32>,
    command: Dma,
    trans: u16,
    reply: Option<(u16, i16, Vec<u8>)>,
    tx: Pool,
    tx_free: Vec<u16>,
    /// Which buffers hold a frame of the key exchange.
    eapol: [bool; TX_BUFS],
    pub(crate) events: Vec<Vec<u8>>,
    pub(crate) frames: Vec<Vec<u8>>,
    pub(crate) halted: bool,
    pub(crate) sent: u64,
    pub(crate) lost: u64,
}

impl Rings {
    /// Reads what the running firmware shares and gives it our rings.
    pub(crate) fn new(card: Card, shared: u32) -> Result<Rings, Fail> {
        let flags = card.tcm32(shared);
        let version = flags & 0xFF;
        if !(5..=7).contains(&version) {
            return Err(Fail("the firmware speaks another version", flags));
        }
        let host_index = flags & 0x1_0000 != 0;
        let small = flags & 0x10_0000 != 0;
        let max_rx = match card.tcm16(shared + 34) {
            0 => 255,
            n => usize::from(n),
        };
        let data_offset = card.tcm32(shared + 36) as usize;
        if data_offset > 256 {
            return Err(Fail("an offset makes no sense", data_offset as u32));
        }
        let info = card.tcm32(shared + 48);
        let ring_mem = card.tcm32(info);
        let (submit, flows, complete) = if version >= 6 {
            let f = card.tcm16(info + 52);
            (u32::from(card.tcm16(info + 54)), f, u32::from(card.tcm16(info + 56)))
        } else {
            let s = card.tcm16(info + 52);
            (u32::from(s), s.saturating_sub(2), 3)
        };
        if !(3..=1024).contains(&submit) || !(3..=1024).contains(&complete) || flows == 0 || flows > 512 {
            return Err(Fail("the numbers of rings make no sense", submit << 16 | complete));
        }

        // Where each ring's pointers are.
        let mut index = None;
        let place: [(Index, u32); 4] = if host_index {
            let size: u32 = if small { 2 } else { 4 };
            let mem = Dma::new(((submit + complete) * size * 2) as usize).ok_or(Fail("no memory for the pointers", 0))?;
            let starts = [0, submit * size, 2 * submit * size, (2 * submit + complete) * size];
            for (i, s) in starts.iter().enumerate() {
                card.tcm_write64(info + 20 + 8 * i as u32, mem.phys() + u64::from(*s));
            }
            index = Some(mem);
            starts.map(|s| (Index::Host(s as usize), size))
        } else {
            [4, 8, 12, 16].map(|o| (Index::Card(card.tcm32(info + o)), 4))
        };
        let slot = |which: usize, n: u32| match place[which] {
            (Index::Card(a), s) => Index::Card(a.wrapping_add(n * s)),
            (Index::Host(a), s) => Index::Host(a + (n * s) as usize),
        };
        let give = |n: u32, r: &Ring| {
            let at = ring_mem + 16 * n;
            card.tcm_write16(at + 4, r.depth);
            card.tcm_write16(at + 6, r.item as u16);
            card.tcm_write64(at + 8, r.mem.phys());
        };
        let ctrl = Ring::new(64, msg::CTRL_ITEM, slot(0, 0), slot(1, 0))?;
        let rx_post = Ring::new(1024, msg::RX_ITEM, slot(0, 1), slot(1, 1))?;
        let (tx_done, rx_done) = if version >= 7 { (24, 40) } else { (16, 32) };
        let done = [
            Ring::new(64, 24, slot(2, 0), slot(3, 0))?,
            Ring::new(1024, tx_done, slot(2, 1), slot(3, 1))?,
            Ring::new(1024, rx_done, slot(2, 2), slot(3, 2))?,
        ];
        give(0, &ctrl);
        give(1, &rx_post);
        for (i, r) in done.iter().enumerate() {
            give(2 + i as u32, r);
        }
        let mut list = Vec::new();
        for i in 0..u32::from(flows.min(4)) {
            let ring = Ring::new(FLOW_ITEMS, msg::TX_ITEM, slot(0, 2 + i), slot(1, 2 + i))?;
            list.push(Flow { ring, state: FlowState::Closed, waiting: Vec::new() });
        }

        // Two areas the firmware writes for itself.
        let none = Fail("no memory for the firmware's areas", 0);
        let (Some(a), Some(b)) = (Dma::new(4096), Dma::new(4096)) else { return Err(none) };
        for (d, len, at) in [(&a, 8, 52), (&b, 1024, 64)] {
            card.tcm_write64(shared + at + 4, d.phys());
            card.tcm_write32(shared + at, len);
        }

        let mut s = Rings {
            card,
            shared,
            version,
            host_index,
            data_offset,
            index,
            _scratch: [a, b],
            ctrl,
            rx_post,
            done,
            flows: list,
            rx: Pool::new(RX_BUFS, RX_SIZE)?,
            rx_free: (0..max_rx.min(RX_BUFS) as u16).collect(),
            replies: Pool::new(CTRL_BUFS, CTRL_SIZE)?,
            events_mem: Pool::new(CTRL_BUFS, CTRL_SIZE)?,
            ctrl_free: (0..CTRL_BUFS as u32).flat_map(|i| [ID_REPLY + i, ID_EVENT + i]).collect(),
            command: Dma::new(4096).ok_or(Fail("no memory for commands", 0))?,
            trans: 0,
            reply: None,
            tx: Pool::new(TX_BUFS, TX_SIZE)?,
            tx_free: (0..TX_BUFS as u16).collect(),
            eapol: [false; TX_BUFS],
            events: Vec::new(),
            frames: Vec::new(),
            halted: false,
            sent: 0,
            lost: 0,
        };
        s.card.irq_enable();
        if flags & 0x1000_0000 != 0 {
            s.card.host_ready();
        }
        s.refill();
        Ok(s)
    }

    fn load(&self, i: Index) -> u16 {
        match (i, &self.index) {
            (Index::Card(a), _) => self.card.tcm16(a),
            (Index::Host(o), Some(m)) => m.read(o),
            _ => 0,
        }
    }

    fn store(&self, i: Index, v: u16) {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        match (i, &self.index) {
            (Index::Card(a), _) => self.card.tcm_write16(a, v),
            (Index::Host(o), Some(m)) => m.write(o, v),
            _ => {}
        }
    }

    /// Writes a message on a ring; false when it is full. The firmware sees
    /// it after `publish`.
    fn push(ring: &mut Ring, r: u16, m: &[u8]) -> bool {
        if r < ring.depth {
            ring.r = r;
        }
        let used = (ring.w + ring.depth - ring.r) % ring.depth;
        if used + 1 >= ring.depth {
            return false;
        }
        let o = usize::from(ring.w) * ring.item;
        ring.mem.as_mut_slice()[o..o + m.len()].copy_from_slice(m);
        ring.w = (ring.w + 1) % ring.depth;
        true
    }

    fn push_ctrl(&mut self, m: &[u8]) -> bool {
        let r = self.load(self.ctrl.r_at);
        let ok = Self::push(&mut self.ctrl, r, m);
        self.store(self.ctrl.w_at, self.ctrl.w);
        ok
    }

    /// Gives back to the firmware the buffers read.
    fn refill(&mut self) {
        let mut rung = false;
        while let Some(id) = self.ctrl_free.pop() {
            let (kind, at) = if id >= ID_EVENT {
                (msg::POST_EVENT, self.events_mem.phys((id - ID_EVENT) as usize))
            } else {
                (msg::POST_IOCTL_RESP, self.replies.phys((id - ID_REPLY) as usize))
            };
            if !self.push_ctrl(&msg::post_control(kind, id, CTRL_SIZE, at)) {
                self.ctrl_free.push(id);
                break;
            }
            rung = true;
        }
        if !self.rx_free.is_empty() {
            let r = self.load(self.rx_post.r_at);
            while let Some(i) = self.rx_free.pop() {
                let m = msg::post_rx(i.into(), RX_SIZE, self.rx.phys(i.into()));
                if !Self::push(&mut self.rx_post, r, &m) {
                    self.rx_free.push(i);
                    break;
                }
                rung = true;
            }
            self.store(self.rx_post.w_at, self.rx_post.w);
        }
        if rung {
            self.card.doorbell();
        }
    }

    // ------------------------------------------------------------------------
    // What the firmware says

    /// Reads all that is new: events and frames go to their lists.
    pub(crate) fn poll(&mut self) {
        match self.card.irq_take() {
            None => self.halted = true,
            Some(v) if v & 0x300 != 0 => self.mailbox(),
            _ => {}
        }
        if self.halted {
            return;
        }
        for k in 0..3 {
            // Bounded: a card gone mad must not keep us here.
            for _ in 0..4 {
                let w = self.load(self.done[k].w_at);
                if w >= self.done[k].depth || w == self.done[k].r {
                    break;
                }
                core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
                while self.done[k].r != w {
                    let ring = &self.done[k];
                    let o = usize::from(ring.r) * ring.item;
                    let mut m = [0; 40];
                    m[..ring.item].copy_from_slice(&ring.mem.as_slice()[o..o + ring.item]);
                    let c = msg::completion(m.get(self.data_offset..).unwrap_or(&[]));
                    self.done[k].r = (self.done[k].r + 1) % self.done[k].depth;
                    self.complete(c);
                }
                self.store(self.done[k].r_at, self.done[k].r);
            }
        }
        self.refill();
    }

    fn mailbox(&mut self) {
        let at = self.card.tcm32(self.shared + 44);
        let v = self.card.tcm32(at);
        if v == 0 || v == u32::MAX {
            return;
        }
        self.card.tcm_write32(at, 0);
        if v & MB_SLEEP != 0 {
            // It wants to sleep: yes.
            let to = self.card.tcm32(self.shared + 40);
            for _ in 0..100 {
                if self.card.tcm32(to) == 0 {
                    break;
                }
                sleep_ms(1);
            }
            self.card.tcm_write32(to, 2);
            self.card.mailbox();
        }
        if v & MB_HALT != 0 {
            self.halted = true;
        }
    }

    fn complete(&mut self, c: Completion) {
        match c {
            Completion::Ioctl { buf, status, trans, len } => {
                let i = buf.wrapping_sub(ID_REPLY) as usize;
                if i >= CTRL_BUFS {
                    return;
                }
                let data = self.replies.buf(i)[..len.min(CTRL_SIZE)].to_vec();
                self.reply = Some((trans, status, data));
                self.ctrl_free.push(buf);
            }
            Completion::Event { buf, len } => {
                let i = buf.wrapping_sub(ID_EVENT) as usize;
                if i >= CTRL_BUFS {
                    return;
                }
                let b = self.events_mem.buf(i);
                if let Some(d) = b.get(self.data_offset..self.data_offset + len) {
                    self.events.push(d.to_vec());
                }
                self.ctrl_free.push(buf);
            }
            Completion::FlowOpen { ring, status } => {
                let Some(f) = self.flows.get_mut(usize::from(ring).wrapping_sub(2)) else { return };
                if f.state != FlowState::Opening {
                    return;
                }
                f.state = if status == 0 { FlowState::Open } else { FlowState::Closed };
                let waiting = core::mem::take(&mut f.waiting);
                if status != 0 {
                    justdrv::warn!("radio: the firmware refused a ring for frames ({status})");
                }
                for (i, eth, prio, len) in waiting {
                    if status != 0 || !self.post(usize::from(ring) - 2, i, &eth, prio, len) {
                        self.release(i, false);
                    }
                }
                self.card.doorbell();
            }
            Completion::FlowClosed { ring } => {
                if let Some(f) = self.flows.get_mut(usize::from(ring).wrapping_sub(2)) {
                    f.state = FlowState::Closed;
                }
            }
            Completion::Sent { id, status, .. } => {
                let i = id.wrapping_sub(1) as usize;
                if i < TX_BUFS && !self.tx_free.contains(&(i as u16)) {
                    self.release(i, status == 0);
                }
            }
            Completion::Received { buf, offset, len } => {
                if buf as usize >= RX_BUFS {
                    return;
                }
                let o = if offset == 0 { self.data_offset } else { offset };
                if let Some(d) = self.rx.buf(buf as usize).get(o..o + len) {
                    self.frames.push(d.to_vec());
                }
                self.rx_free.push(buf as u16);
            }
            Completion::Other(_) => {}
        }
    }

    fn release(&mut self, i: usize, sent: bool) {
        self.eapol[i] = false;
        self.tx_free.push(i as u16);
        if sent {
            self.sent += 1;
        } else {
            self.lost += 1;
        }
    }

    // ------------------------------------------------------------------------
    // Commands

    /// Runs a command; the reply has at most `out` bytes.
    pub(crate) fn ioctl(&mut self, cmd: u32, data: &[u8], out: usize) -> Result<Vec<u8>, Fail> {
        let len = data.len().max(out);
        if data.len() > msg::MAX_IOCTL || len > 4096 {
            return Err(Fail("a command too long", cmd));
        }
        if self.halted {
            return Err(Fail("the firmware has stopped", cmd));
        }
        let b = self.command.as_mut_slice();
        b.fill(0);
        b[..data.len()].copy_from_slice(data);
        self.trans = self.trans.wrapping_add(1);
        self.reply = None;
        let m = msg::ioctl(cmd, self.trans, len, self.command.phys());
        if !self.push_ctrl(&m) {
            return Err(Fail("no room for a command", cmd));
        }
        self.card.doorbell();
        let end = time_ms() + 2000;
        loop {
            self.poll();
            match self.reply.take() {
                Some((t, s, _)) if t == self.trans && s != 0 => return Err(Fail("the firmware refused a command", s as i32 as u32)),
                Some((t, _, d)) if t == self.trans => return Ok(d),
                _ => {}
            }
            if self.halted || time_ms() > end {
                return Err(Fail("no reply to a command", cmd));
            }
            sleep_ms(1);
        }
    }

    pub(crate) fn set(&mut self, cmd: u32, v: u32) -> Result<(), Fail> {
        self.ioctl(cmd, &v.to_le_bytes(), 0).map(|_| ())
    }

    pub(crate) fn set_var(&mut self, name: &str, data: &[u8]) -> Result<(), Fail> {
        self.ioctl(cmd::SET_VAR, &cmd::var(name, data), 0).map(|_| ())
    }

    pub(crate) fn set_var32(&mut self, name: &str, v: u32) -> Result<(), Fail> {
        self.set_var(name, &v.to_le_bytes())
    }

    pub(crate) fn get_var(&mut self, name: &str, out: usize) -> Result<Vec<u8>, Fail> {
        self.ioctl(cmd::GET_VAR, &cmd::var(name, &[]), out.max(name.len() + 1))
    }

    pub(crate) fn get_var32(&mut self, name: &str) -> Result<u32, Fail> {
        self.get_var(name, 4).map(|d| le32(&d, 0))
    }

    // ------------------------------------------------------------------------
    // Frames to send

    fn post(&mut self, f: usize, i: usize, eth: &[u8; 14], prio: u8, len: usize) -> bool {
        let r = self.load(self.flows[f].ring.r_at);
        let m = msg::post_tx(i as u32 + 1, eth, prio, len, self.tx.phys(i));
        let ring = &mut self.flows[f].ring;
        let ok = Self::push(ring, r, &m);
        let (at, w) = (ring.w_at, ring.w);
        self.store(at, w);
        ok
    }

    pub(crate) fn send(&mut self, eth: &[u8; 14], payload: &[u8], prio: u8) -> Result<(), &'static str> {
        if self.halted {
            return Err("the firmware has stopped");
        }
        if payload.len() > TX_SIZE {
            return Err("a frame too long");
        }
        let f = usize::from(msg::fifo(prio)).min(self.flows.len() - 1);
        if self.flows[f].state == FlowState::Closing {
            return Err("its ring is closing");
        }
        if self.tx_free.is_empty() {
            self.poll();
        }
        let i = usize::from(self.tx_free.pop().ok_or("no free buffer")?);
        self.tx.buf(i)[..payload.len()].copy_from_slice(payload);
        self.eapol[i] = eth[12..] == [0x88, 0x8E];
        match self.flows[f].state {
            FlowState::Open => {
                if !self.post(f, i, eth, prio, payload.len()) {
                    self.release(i, false);
                    return Err("its ring is full");
                }
                self.card.doorbell();
            }
            FlowState::Closed => {
                let fl = &mut self.flows[f];
                (fl.ring.w, fl.ring.r) = (0, 0);
                let (w_at, r_at, phys) = (fl.ring.w_at, fl.ring.r_at, fl.ring.mem.phys());
                self.store(w_at, 0);
                self.store(r_at, 0);
                let [d0, d1, d2, d3, d4, d5, s0, s1, s2, s3, s4, s5, ..] = *eth;
                let m = msg::create_flow(f as u16 + 2, &[d0, d1, d2, d3, d4, d5], &[s0, s1, s2, s3, s4, s5], f as u8, FLOW_ITEMS, phys);
                if !self.push_ctrl(&m) {
                    self.release(i, false);
                    return Err("no room for a request");
                }
                self.flows[f].state = FlowState::Opening;
                self.flows[f].waiting.push((i, *eth, prio, payload.len()));
                self.card.doorbell();
            }
            _ => self.flows[f].waiting.push((i, *eth, prio, payload.len())),
        }
        Ok(())
    }

    /// Waits for the frames of the key exchange to leave: the key that
    /// comes next must not encrypt them.
    pub(crate) fn drain_eapol(&mut self) {
        let end = time_ms() + 950;
        while self.eapol.contains(&true) && !self.halted && time_ms() < end {
            self.poll();
            sleep_ms(1);
        }
    }

    /// Closes the rings of frames: their access point is gone.
    pub(crate) fn close_flows(&mut self) {
        for f in 0..self.flows.len() {
            for (i, ..) in core::mem::take(&mut self.flows[f].waiting) {
                self.release(i, false);
            }
            if !matches!(self.flows[f].state, FlowState::Open | FlowState::Opening) || self.halted {
                continue;
            }
            if self.push_ctrl(&msg::delete_flow(f as u16 + 2)) {
                self.flows[f].state = FlowState::Closing;
                self.card.doorbell();
            }
        }
        let end = time_ms() + 500;
        while self.flows.iter().any(|f| f.state == FlowState::Closing) && !self.halted && time_ms() < end {
            self.poll();
            sleep_ms(1);
        }
    }
}
