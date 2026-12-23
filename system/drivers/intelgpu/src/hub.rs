//! Several monitors on one DisplayPort plug: a transcoder each, their
//! pictures side by side in the link's time slots. Every monitor behind a
//! hub is a port of its own, with no hardware, that hangs from the real one.
//!
//! From Linux's intel_dp_mst.c and intel_ddi.c (MIT).

use super::*;
use crate::mst::{self, Dpcd, Place};

/// TRANS_DDI_FUNC_CTL: the stream has its slots; which transcoder drives
/// the link (from display 12).
const HAS_SLOTS: u32 = 1 << 8;
const MASTER: u32 = 3 << 10;
/// DP_TP_STATUS: the link changed over.
const CHANGED: u32 = 1 << 24;

/// Where a port that hangs from another one is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Behind {
    pub root: usize,
    pub place: Place,
    /// The most time slots its picture can take, to leave the others theirs.
    pub share: u32,
}

/// The link to a hub, on the real port.
#[derive(Clone, Debug)]
pub(super) struct Trunk {
    sink: Sink,
    /// 0: dark.
    pub rate: u32,
    pub lanes: u32,
    /// The transcoder that drives the link.
    pub master: u8,
    streams: Vec<Stream>,
}

#[derive(Clone, Debug)]
struct Stream {
    port: usize,
    id: u8,
    start: u32,
    count: u32,
    pbn: u32,
}

struct Wire<'a, I: Io>(&'a Display<I>, u8);

impl<I: Io> Dpcd for Wire<'_, I> {
    fn read(&self, addr: u32, out: &mut [u8]) -> bool {
        self.0.dpcd_read(self.1, addr, out)
    }
    fn write(&self, addr: u32, data: &[u8]) -> bool {
        self.0.dpcd_write(self.1, addr, data)
    }
    fn us(&self, n: u32) {
        self.0.io.us(n);
    }
}

impl<I: Io> Display<I> {
    /// The port with the hardware.
    pub(super) fn root(&self, port: usize) -> usize {
        self.ports[port].behind.map_or(port, |b| b.root)
    }

    fn wire(&self, port: usize) -> Wire<'_, I> {
        Wire(self, self.ports[self.root(port)].aux)
    }

    /// The ports that hang from `root`.
    fn behind(&self, root: usize) -> Vec<usize> {
        (0..self.ports.len()).filter(|&i| self.ports[i].behind.is_some_and(|b| b.root == root)).collect()
    }

    /// What the device on `port` has behind it, if it takes several streams.
    /// True: the port is settled, there is nothing else to ask. With one
    /// monitor or none it goes on as with any other device.
    pub(super) fn hub_start(&mut self, gen: Gen, port: usize, rev: u8, sink: Sink) -> bool {
        self.ports[port].sinks = None;
        let ddi = self.ports[port].ddi;
        // Before display 12, ports A and E do not do it.
        if gen.ver() < 12 && matches!(ddi, 0 | 4) || !mst::capable(&self.wire(port), rev) {
            return false;
        }
        let name = self.ports[port].name(gen);
        let theirs = |t: u8| {
            let f = self.io.rd(tr(t, TRANS_FUNC));
            let on = if gen.ver() >= 12 { (f >> 27 & 15) == ddi as u32 + 1 } else { (f >> 28 & 7) == ddi as u32 };
            f & ON != 0 && f >> 24 & 7 == 3 && on
        };
        if (0..4).any(theirs) {
            self.note(format!("{name}: the firmware shows several pictures there, left as they are"));
            return true;
        }
        if self.lit.iter().any(|l| l.port == Some(port)) {
            // The firmware's picture would go. The next look takes more
            // monitors than one for news, once the driver is up.
            let n = self.sinks(port);
            self.ports[port].sinks = n.map(|n| n.min(1));
            return false;
        }
        let places = if mst::start(&self.wire(port)) { mst::survey(&self.wire(port)) } else { None };
        match places {
            Some(p) if p.len() > 1 => {
                self.note(format!("{name}: a hub with {} monitors", p.len()));
                self.ports[port].plugged = None;
                self.ports[port].trunk = Some(Trunk { sink, rate: 0, lanes: 0, master: 0, streams: Vec::new() });
                self.settle(gen, port, &p);
                true
            }
            p => {
                mst::stop(&self.wire(port));
                self.io.us(20_000);
                if p.is_none() {
                    self.note(format!("{name}: the hub does not say what is behind it"));
                }
                false
            }
        }
    }

    /// Forgets the hub on `port`; its pictures go dark.
    pub(super) fn hub_stop(&mut self, port: usize) {
        if self.ports[port].trunk.is_none() {
            return;
        }
        self.dark(port);
        for v in self.behind(port) {
            self.ports[v].plugged = None;
        }
        self.ports[port].trunk = None;
        mst::stop(&self.wire(port));
    }

    /// Gives every monitor behind `root` a port. True if anything changed.
    fn settle(&mut self, gen: Gen, root: usize, places: &[Place]) -> bool {
        let Some(sink) = self.ports[root].trunk.as_ref().map(|t| t.sink) else { return false };
        let mut changed = false;
        for v in self.behind(root) {
            let here = self.ports[v].behind.is_some_and(|b| places.iter().any(|p| p.same(&b.place)));
            if !here && self.ports[v].plugged.is_some() {
                self.dark(v);
                self.ports[v].plugged = None;
                changed = true;
            }
        }
        for place in places {
            let m = {
                let wire = self.wire(root);
                self.edid(|_, b| mst::edid(&wire, place, b)).unwrap_or_else(Monitor::unknown)
            };
            let all = self.behind(root);
            let at = |i: usize| self.ports[i].behind.is_some_and(|b| b.place.same(place));
            let free = |i: usize| self.ports[i].plugged.is_none();
            let v = all.iter().copied().find(|&i| at(i)).or_else(|| all.iter().copied().find(|&i| free(i) && !places.iter().any(|p| self.ports[i].behind.is_some_and(|b| b.place.same(p)))));
            let v = v.unwrap_or_else(|| {
                let mut p = self.ports[root].clone();
                (p.trunk, p.hpd, p.live, p.branch) = (None, 0, true, false);
                self.ports.push(p);
                self.outs.push(Out::Port(self.ports.len() - 1));
                self.ports.len() - 1
            });
            if self.ports[v].plugged.as_ref().is_none_or(|p| p.1 != m) || !self.ports[v].behind.is_some_and(|b| b.place.same(place)) {
                self.dark(v);
                changed = true;
                let t = m.preferred();
                let text = format!("{}.{}: monitor, {}x{} at {} Hz ({} timings)", self.ports[root].name(gen), place.name(), t.width(), t.height(), t.refresh(), m.timings.len());
                self.note(text);
            }
            let p = &mut self.ports[v];
            p.plugged = Some((sink, m));
            p.behind = Some(Behind { root, place: *place, share: mst::SLOTS });
        }
        self.share_out(root);
        changed
    }

    /// Splits the link's slots so that every monitor can be lit at once:
    /// who needs less than an even share leaves the rest to the others.
    fn share_out(&mut self, root: usize) {
        let Some(Trunk { sink: Sink::Dp { rate, lanes, .. }, .. }) = self.ports[root].trunk else { return };
        let need = |d: &Self, v: usize| d.candidates(v, 0, 0).first().map_or(0, |t| mst::slots(mst::pbn(t.clock_khz), rate, lanes));
        let mut all: Vec<(u32, usize)> = self.behind(root).into_iter().filter(|&v| self.ports[v].plugged.is_some()).map(|v| (need(self, v), v)).collect();
        all.sort_unstable();
        let mut left = mst::SLOTS;
        for (i, &(need, v)) in all.iter().enumerate() {
            let share = left / (all.len() - i) as u32;
            left -= share.min(need);
            if let Some(b) = &mut self.ports[v].behind {
                b.share = share;
            }
        }
    }

    /// The picture has room on the way to a monitor behind a hub.
    pub(super) fn hub_can(&self, p: &Port, rate: u32, lanes: u32, clock_khz: u32) -> bool {
        p.behind.is_none_or(|b| {
            let pbn = mst::pbn(clock_khz);
            mst::slots(pbn, rate, lanes) <= b.share && (b.place.pbn == 0 || pbn <= b.place.pbn)
        })
    }

    /// The links to try for `port` if it is behind a hub: the one that runs,
    /// or from the fastest down.
    pub(super) fn hub_links(&self, port: usize, rate: u32, lanes: u32) -> Option<Vec<(u32, u32)>> {
        let root = self.ports[port].behind?.root;
        Some(match &self.ports[root].trunk {
            Some(t) if t.rate != 0 => vec![(t.rate, t.lanes)],
            _ => [540_000, 270_000, 162_000].into_iter().filter(|r| *r <= rate).map(|r| (r, lanes)).collect(),
        })
    }

    fn trunk(&self, port: usize) -> Option<&Trunk> {
        self.ports[self.root(port)].trunk.as_ref()
    }

    /// The transcoder that drives the link, once one does.
    pub(super) fn hub_master(&self, port: usize) -> Option<u8> {
        self.trunk(port).filter(|t| t.rate != 0).map(|t| t.master)
    }

    pub(super) fn hub_wake(&self, port: usize) {
        if let Some(b) = self.ports[port].behind {
            mst::power(&self.wire(port), &b.place, true);
        }
    }

    /// The link is up, or was: the hub gives the picture its slots.
    pub(super) fn hub_join(&mut self, port: usize, pipe: u8, rate: u32, lanes: u32, clock_khz: u32) -> Result<u32, &'static str> {
        let root = self.root(port);
        let pbn = mst::pbn(clock_khz);
        let count = mst::slots(pbn, rate, lanes);
        let Some(t) = &mut self.ports[root].trunk else { return Err("the hub is gone") };
        if t.rate == 0 {
            (t.rate, t.lanes, t.master) = (rate, lanes, pipe);
        }
        let start = 1 + t.streams.iter().map(|s| s.count).sum::<u32>();
        if start + count > mst::SLOTS + 1 {
            return Err("the link has no room for it beside the others");
        }
        let id = (1..).find(|i| t.streams.iter().all(|s| s.id != *i)).unwrap_or(1);
        t.streams.push(Stream { port, id, start, count, pbn });
        if !mst::payload(&self.wire(port), id, start, count) {
            return Err("the hub does not give it time slots");
        }
        Ok(count)
    }

    /// The transcoder is on: its picture takes its slots.
    pub(super) fn hub_show(&self, gen: Gen, port: usize, trans: u8) -> Result<(), &'static str> {
        let (Some(b), Some(t)) = (self.ports[port].behind, self.trunk(port)) else { return Ok(()) };
        let Some(s) = t.streams.iter().find(|s| s.port == port) else { return Ok(()) };
        if !self.change_over(gen, port, trans, true) {
            return Err("the link does not change over");
        }
        if !mst::changed_over(&self.wire(port)) {
            return Err("the hub does not see the link change over");
        }
        if !mst::allocate(&self.wire(port), &b.place, s.id, s.pbn) {
            return Err("the hub has no room for it");
        }
        Ok(())
    }

    fn change_over(&self, gen: Gen, port: usize, trans: u8, on: bool) -> bool {
        let master = self.trunk(port).map_or(trans, |t| t.master);
        let status = Self::tp_ctl(gen, self.ports[port].ddi, master) + 4;
        self.io.wr(status, CHANGED);
        self.io.rmw(tr(trans, TRANS_FUNC), HAS_SLOTS, if on { HAS_SLOTS } else { 0 });
        self.io.wait(status, CHANGED, CHANGED, 1000)
    }

    /// The transcoder's own bits for a picture among others.
    pub(super) fn hub_func(gen: Gen, master: u8) -> u32 {
        if gen.ver() >= 12 { (master as u32) << 10 & MASTER } else { 0 }
    }

    /// Before the picture on `port`, or those behind it, goes dark: the ones
    /// that cannot stay without it go first.
    pub(super) fn hub_order(&mut self, gen: Gen, port: usize) {
        let root = self.root(port);
        let Some(t) = &self.ports[root].trunk else { return };
        let master = t.master;
        let me = self.lit.iter().find(|l| l.port == Some(port)).map(|l| l.trans);
        if port != root && (gen.ver() < 12 || me != Some(master)) {
            return;
        }
        let mut others: Vec<(bool, usize)> = self
            .lit
            .iter()
            .filter_map(|l| Some((l.trans == master, l.port?)))
            .filter(|&(_, p)| p != port && self.ports[p].behind.is_some_and(|b| b.root == root))
            .collect();
        others.sort_unstable();
        for (_, p) in others {
            self.dark(p);
        }
    }

    /// The transcoder stopped: its slots go back. True if the link has no
    /// other picture and can stop too.
    pub(super) fn hub_leave(&mut self, gen: Gen, port: usize, trans: u8) -> bool {
        let Some(b) = self.ports[port].behind else { return true };
        let Some(t) = &self.ports[b.root].trunk else { return true };
        if let Some(s) = t.streams.iter().find(|s| s.port == port).cloned() {
            // It may be gone already.
            let wire = self.wire(port);
            mst::allocate(&wire, &b.place, s.id, 0);
            mst::payload(&wire, s.id, s.start, 0);
            if self.io.rd(tr(trans, TRANS_FUNC)) & HAS_SLOTS != 0 {
                self.change_over(gen, port, trans, false);
            }
        }
        let Some(t) = &mut self.ports[b.root].trunk else { return true };
        t.streams.retain(|s| s.port != port);
        let mut at = 1;
        for s in &mut t.streams {
            s.start = at;
            at += s.count;
        }
        let last = t.streams.is_empty();
        if last {
            t.rate = 0;
        }
        mst::power(&self.wire(port), &b.place, false);
        last
    }

    /// The lanes' state as the hub on `root` tells it.
    pub(super) fn hub_lanes(&self, root: usize) -> Option<[u8; 6]> {
        mst::lanes(&self.wire(root))
    }

    fn sinks(&self, port: usize) -> Option<u8> {
        let mut b = [0];
        self.dpcd_read(self.ports[port].aux, 0x200, &mut b).then_some(b[0] & 0x3F | b[0] >> 1 & 0x40)
    }

    /// Monitors came or went behind what is on `port`.
    pub(super) fn hub_news(&mut self, gen: Gen, port: usize) -> bool {
        if self.ports[port].trunk.is_some() {
            if !mst::events(&self.wire(port)) {
                return false;
            }
            let Some(places) = mst::survey(&self.wire(port)) else { return false };
            return self.settle(gen, port, &places);
        }
        if !self.ports[port].branch {
            return false;
        }
        let Some(n) = self.sinks(port) else { return false };
        // Two readings in a row.
        if self.ports[port].sinks_seen.replace(n) != Some(n) {
            return false;
        }
        match self.ports[port].sinks {
            None => self.ports[port].sinks = Some(n),
            Some(was) if was != n => {
                self.dark(port);
                self.probe(port);
                return true;
            }
            _ => {}
        }
        false
    }
}
