//! A DisplayPort hub that exists only for the tests: it takes the messages
//! of `mst` to the letter and complains about the rest.

use crate::mst::Dpcd;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::cell::{Cell, RefCell};

#[derive(Clone)]
pub enum Thing {
    Hub,
    Monitor(Vec<u8>),
    /// With or without a monitor on it.
    Adapter(Option<Vec<u8>>),
}

struct Node {
    way: Vec<u8>,
    thing: Thing,
    awake: bool,
    /// The stream and its room.
    room: Option<(u8, u32)>,
}

#[derive(Default)]
struct State {
    nodes: Vec<Node>,
    mem: Vec<u8>,
    /// Pieces of answers, and of news, still to be read.
    down: Vec<Vec<u8>>,
    up: Vec<Vec<u8>>,
    unanswered: usize,
    /// Stream, first slot, how many.
    table: Vec<(u8, u32, u32)>,
    faults: Vec<String>,
}

#[derive(Default)]
pub struct Hub {
    s: RefCell<State>,
    gone: Cell<bool>,
    busy: Cell<u32>,
    stale: Cell<bool>,
    garbled: Cell<bool>,
    mute: Cell<bool>,
    slept: Cell<u64>,
    /// Room on the way to every monitor, 0 for plenty.
    narrow: Cell<u16>,
    /// The link changed over and nobody looked yet.
    unseen: Cell<bool>,
}

/// Plain long division, not the way `mst` does it.
fn crc(data: &[u8], bits: usize, width: usize, poly: u32) -> u8 {
    let bit = |i: usize| if i < bits { (data[i / 8] >> (7 - i % 8) & 1) as u32 } else { 0 };
    (0..bits + width).fold(0, |r, i| {
        let r = r << 1 | bit(i);
        if r >> width & 1 != 0 { r ^ poly } else { r }
    }) as u8
}

impl Hub {
    pub fn new() -> Hub {
        let h = Hub::default();
        let mut s = h.s.borrow_mut();
        s.mem = vec![0; 0x3000];
        // DisplayPort 1.2, 5.4 Gbit/s, four lanes, enhanced framing,
        // pattern 3; a hub, with several streams.
        s.mem[..6].copy_from_slice(&[0x12, 0x14, 0xC4, 0, 0, 1]);
        s.mem[0x21] = 1;
        drop(s);
        h
    }

    /// 1080p with a mark at byte 17, and at 17 of the second block one more.
    pub fn monitor(mark: u8) -> Thing {
        let mut e = vec![0; 256];
        (e[17], e[128 + 17]) = (mark, mark + 1);
        Thing::Monitor(e)
    }
    pub fn hub() -> Thing {
        Thing::Hub
    }
    pub fn adapter(mark: Option<u8>) -> Thing {
        Thing::Adapter(mark.map(|m| match Hub::monitor(m) {
            Thing::Monitor(e) => e,
            _ => unreachable!(),
        }))
    }

    /// `way`: the port at each hub.
    pub fn plug(&self, way: &[u8], thing: Thing) {
        let mut s = self.s.borrow_mut();
        s.nodes.push(Node { way: way.to_vec(), thing, awake: false, room: None });
        s.nodes.sort_by_key(|n| (n.way.len(), n.way.clone()));
        Self::tell(&mut s, way, true);
    }
    pub fn unplug(&self, way: &[u8]) {
        let mut s = self.s.borrow_mut();
        s.nodes.retain(|n| !n.way.starts_with(way));
        Self::tell(&mut s, way, false);
    }
    fn tell(s: &mut State, way: &[u8], there: bool) {
        s.mem[0x200] = s.nodes.iter().filter(|n| matches!(n.thing, Thing::Monitor(_) | Thing::Adapter(Some(_)))).count() as u8;
        if s.mem[0x111] & 2 != 0 {
            let mut m = vec![2, way[way.len() - 1] << 4];
            m.extend([7; 16]);
            m.push((there as u8) << 5 | 3);
            s.up.push(m);
            s.unanswered += 1;
        }
    }
    pub fn gone(&self, gone: bool) {
        self.gone.set(gone);
    }
    pub fn busy(&self, times: u32) {
        self.busy.set(times);
    }
    pub fn stale(&self) {
        self.stale.set(true);
    }
    pub fn garbled(&self) {
        self.garbled.set(true);
    }
    pub fn mute(&self) {
        self.mute.set(true);
    }
    pub fn narrow(&self, pbn: u16) {
        self.narrow.set(pbn);
    }
    pub fn awake(&self, way: &[u8]) -> bool {
        self.s.borrow().nodes.iter().any(|n| n.way == way && n.awake)
    }
    pub fn slept(&self) -> u64 {
        self.slept.get()
    }
    /// One picture: the first monitor's description.
    pub fn first(&self) -> Vec<u8> {
        let s = self.s.borrow();
        s.nodes.iter().find_map(|n| if let Thing::Monitor(e) = &n.thing { Some(e.clone()) } else { None }).unwrap_or_default()
    }
    pub fn streams(&self) -> bool {
        self.s.borrow().mem[0x111] & 1 != 0
    }
    pub fn room(&self, way: &[u8]) -> Option<(u8, u32)> {
        self.s.borrow().nodes.iter().find(|n| n.way == way)?.room
    }

    /// The link changes over; it has streams of these many slots.
    pub fn change_over(&self, slots: &[u32]) {
        let mut s = self.s.borrow_mut();
        let mine: Vec<u32> = s.table.iter().map(|t| t.2).collect();
        if mine != slots {
            s.faults.push(format!("the link has streams of {slots:?} slots, the hub's table {mine:?}"));
        }
        s.mem[0x2C0] |= 2;
        self.unseen.set(true);
    }

    /// The EDIDs of the monitors that get a picture, stream by stream: their
    /// room must be enough for these pixel clocks.
    pub fn shown(&self, clocks: &[u32]) -> Vec<Option<Vec<u8>>> {
        let mut s = self.s.borrow_mut();
        let table = s.table.clone();
        let mut out = Vec::new();
        for (i, t) in table.iter().enumerate() {
            let need = clocks.get(i).map_or(0, |k| (*k as u64 * 24).div_ceil(54 * 125)) as u32;
            let n = s.nodes.iter().find(|n| n.room.is_some_and(|r| r.0 == t.0 && r.1 >= need) && n.awake);
            out.push(n.and_then(|n| match &n.thing {
                Thing::Monitor(e) | Thing::Adapter(Some(e)) => Some(e.clone()),
                _ => None,
            }));
            if out[i].is_none() {
                s.faults.push(format!("stream {} has no monitor awake with room for it", t.0));
            }
        }
        out
    }

    pub fn faults(&self) -> Vec<String> {
        let s = self.s.borrow();
        let mut f = s.faults.clone();
        if s.unanswered != 0 && s.up.is_empty() {
            f.push(String::from("news without an answer"));
        }
        f
    }
    pub fn clean(&self) {
        assert!(self.faults().is_empty(), "{:#?}", self.faults());
    }

    fn port_kind(n: &Node) -> [u8; 2] {
        // Kind and port; speaks messages, there, plugged.
        let (k, st) = match &n.thing {
            Thing::Hub => (2, 0xC0),
            Thing::Monitor(_) => (3, 0x40),
            Thing::Adapter(m) => (4, 0x40 | (m.is_some() as u8) << 5),
        };
        [k << 4 | n.way[n.way.len() - 1], st]
    }

    fn message(&self, s: &mut State, m: &[u8]) {
        let links = (m[0] >> 4) as usize;
        let n = 3 + links / 2;
        let bad = |s: &mut State, t: &str| s.faults.push(format!("{t}: {m:02x?}"));
        let (flags, body) = (m[n - 2], (m[n - 2] & 0x3F) as usize);
        if m[n - 1] & 0xF0 != 0xC0 || m[n - 1] & 15 != crc(m, n * 8 - 4, 4, 0x13) {
            return bad(s, "a bad header");
        }
        let (b, sum) = (&m[n..n + body - 1], m[n + body - 1]);
        if sum != crc(b, b.len() * 8, 8, 0x1D5) {
            return bad(s, "a bad sum");
        }
        let all = flags & 0x80 != 0;
        let way: Vec<u8> = (0..links - 1).map(|i| m[1 + i / 2] >> (4 - i % 2 * 4) & 15).collect();
        if all != (b[0] == 0x14) || m[0] & 15 != if all { 6 } else { links as u8 - 1 } {
            return bad(s, "a bad way");
        }
        if !way.is_empty() && !s.nodes.iter().any(|n| n.way == way && matches!(n.thing, Thing::Hub)) {
            return;
        }
        if (flags & 0x40 != 0) != matches!(b[0], 0x10 | 0x11 | 0x14 | 0x24 | 0x25) {
            return bad(s, "for the way or not");
        }
        if s.mem[0x111] != 7 {
            return bad(s, "without several streams");
        }
        let mut r = vec![b[0]];
        let port = |b: &[u8]| {
            let mut w = way.clone();
            w.push(b[1] >> 4);
            w
        };
        if self.busy.get() > 0 {
            self.busy.set(self.busy.get() - 1);
            r[0] |= 0x80;
            r.extend([7; 16]);
            r.extend([5, 0]);
        } else {
            match b[0] {
                1 if b.len() == 1 => {
                    r.extend([7; 16]);
                    let ports: Vec<_> = s.nodes.iter().filter(|n| n.way.len() == links && n.way.starts_with(&way)).map(Self::port_kind).collect();
                    // One goes in, one is empty.
                    r.push(ports.len() as u8 + 2);
                    r.extend([0x90, 0xC0]);
                    for p in ports.into_iter().chain([[6, 0]]) {
                        r.extend(p);
                        r.push(0x12);
                        r.extend([8; 16]);
                        r.push(0x11);
                    }
                }
                0x10 if b.len() == 2 => {
                    let p = if self.narrow.get() == 0 { 2560 } else { self.narrow.get() }.to_be_bytes();
                    r.extend([b[1], p[0], p[1], p[0], p[1]]);
                }
                0x11 if b.len() == 6 && b[1] & 15 == 1 && b[5] == 0 => {
                    let (w, pbn) = (port(b), (b[3] as u32) << 8 | b[4] as u32);
                    if pbn != 0 && self.unseen.get() {
                        return bad(s, "room asked for before the link's change was seen");
                    }
                    let known = s.table.iter().any(|t| t.0 == b[2]);
                    let node = s.nodes.iter_mut().find(|n| n.way == w);
                    match node {
                        Some(n) if known && (pbn == 0) == n.room.is_some() => n.room = (pbn != 0).then_some((b[2], pbn)),
                        // Given back for a monitor that left, or was
                        // swapped.
                        _ if known && pbn == 0 => {}
                        _ => return bad(s, "no such stream or monitor"),
                    }
                    r.extend([b[1] & 0xF0, b[2], b[3], b[4]]);
                }
                0x14 if b.len() == 1 => s.nodes.iter_mut().for_each(|n| n.room = None),
                0x22 if b.len() == 8 && [b[1] & 15, b[2], b[3], b[5], b[6], b[7]] == [1, 0x50, 1, 16, 0x50, 128] => {
                    let w = port(b);
                    let e = s.nodes.iter().find(|n| n.way == w).and_then(|n| match &n.thing {
                        Thing::Monitor(e) | Thing::Adapter(Some(e)) => e.get(b[4] as usize..b[4] as usize + 128),
                        _ => None,
                    });
                    match e {
                        Some(e) => {
                            r.extend([b[1] >> 4, 128]);
                            r.extend_from_slice(e);
                        }
                        None => {
                            r[0] |= 0x80;
                            r.extend([7; 16]);
                            r.extend([9, 0]);
                        }
                    }
                }
                0x24 | 0x25 if b.len() == 2 => {
                    let w = port(b);
                    if let Some(n) = s.nodes.iter_mut().find(|n| n.way == w) {
                        n.awake = b[0] == 0x24;
                    }
                    r.push(b[1]);
                }
                _ => return bad(s, "what is this"),
            }
        }
        if self.mute.take() {
            return;
        }
        if self.stale.take() {
            s.down.extend(Self::pieces(&[0x24, 0x10]));
        }
        s.down.extend(Self::pieces(&r));
        if self.garbled.take() {
            let n = s.down.len() - 1;
            s.down[n][9] ^= 4;
        }
    }

    fn pieces(r: &[u8]) -> Vec<Vec<u8>> {
        let n = r.chunks(44).count();
        r.chunks(44)
            .enumerate()
            .map(|(i, c)| {
                let mut m = vec![1 << 4, c.len() as u8 + 1, ((i == 0) as u8) << 7 | ((i + 1 == n) as u8) << 6];
                m[2] |= crc(&m, 20, 4, 0x13);
                m.extend_from_slice(c);
                m.push(crc(c, c.len() * 8, 8, 0x1D5));
                m
            })
            .collect()
    }

    /// The AUX channel's side.
    pub fn rd(&self, addr: u32, out: &mut [u8]) -> bool {
        if self.gone.get() {
            return false;
        }
        assert!(out.len() <= 16);
        let mut s = self.s.borrow_mut();
        if addr == 0x2C0 && s.mem[0x2C0] & 2 != 0 {
            self.unseen.set(false);
        }
        s.mem[0x2003] = (!s.down.is_empty() as u8) << 4 | (!s.up.is_empty() as u8) << 5;
        for i in 0..3 {
            s.mem[0x200C + i] = s.mem[0x202 + i];
        }
        if let Some(d) = s.down.first().cloned() {
            s.mem[0x1400..0x1400 + d.len()].copy_from_slice(&d);
        }
        if let Some(u) = s.up.first() {
            let u = Self::pieces(u).remove(0);
            s.mem[0x1600..0x1600 + u.len()].copy_from_slice(&u);
        }
        let a = addr as usize;
        out.copy_from_slice(&s.mem[a..a + out.len()]);
        true
    }

    pub fn wr(&self, addr: u32, data: &[u8]) -> bool {
        if self.gone.get() {
            return false;
        }
        assert!(data.len() <= 16);
        let mut s = self.s.borrow_mut();
        let a = addr as usize;
        match a {
            0x2003 => {
                if data[0] & 16 != 0 && !s.down.is_empty() {
                    s.down.remove(0);
                }
                if data[0] & 32 != 0 && !s.up.is_empty() {
                    s.up.remove(0);
                }
                return true;
            }
            // Written ones clear it.
            0x2C0 => {
                if data[0] & 1 != 0 {
                    s.mem[0x2C0] = 0;
                }
                return true;
            }
            _ => s.mem[a..a + data.len()].copy_from_slice(data),
        }
        match a {
            0x111 if data[0] & 1 == 0 => {
                s.table.clear();
                s.down.clear();
                s.up.clear();
                s.unanswered = 0;
            }
            0x1C0 => {
                let (id, start, count) = (data[0], data[1] as u32, data[2] as u32);
                match (id, start, count) {
                    (0, 0, 63) => s.table.clear(),
                    (_, _, 0) => {
                        let Some(i) = s.table.iter().position(|t| t.0 == id && t.1 == start) else {
                            s.faults.push(format!("stream {id} at {start} is not there"));
                            return true;
                        };
                        s.table.remove(i);
                        let mut at = 1;
                        for t in &mut s.table {
                            t.1 = at;
                            at += t.2;
                        }
                    }
                    _ => {
                        let next = 1 + s.table.iter().map(|t| t.2).sum::<u32>();
                        if id == 0 || s.table.iter().any(|t| t.0 == id) || start != next || start + count > 64 {
                            s.faults.push(format!("stream {id} cannot be at {start}, {count} slots"));
                        }
                        s.table.push((id, start, count));
                    }
                }
                s.mem[0x2C0] |= 1;
            }
            // The last byte of a message is written last.
            0x1000..0x1030 => {
                let n = 3 + (s.mem[0x1000] >> 4) as usize / 2;
                let n = n + (s.mem[0x1000 + n - 2] & 0x3F) as usize;
                if a + data.len() == 0x1000 + n {
                    let m = s.mem[0x1000..0x1000 + n].to_vec();
                    self.message(&mut s, &m);
                }
            }
            0x1200 => {
                let good = [0x16, 0x82, 0xC0 | crc(&[0x16, 0x82, 0xC0], 20, 4, 0x13), 2, crc(&[2], 8, 8, 0x1D5)];
                if data != good || s.unanswered == 0 {
                    s.faults.push(format!("not the answer to news: {data:02x?}"));
                }
                s.unanswered = s.unanswered.saturating_sub(1);
            }
            _ => {}
        }
        true
    }
}

impl Dpcd for Rc<Hub> {
    fn read(&self, addr: u32, out: &mut [u8]) -> bool {
        self.rd(addr, out)
    }
    fn write(&self, addr: u32, data: &[u8]) -> bool {
        self.wr(addr, data)
    }
    fn us(&self, n: u32) {
        self.slept.set(self.slept.get() + n as u64);
    }
}
