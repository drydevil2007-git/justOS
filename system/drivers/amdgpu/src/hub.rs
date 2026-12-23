//! Several monitors on one DisplayPort plug: a front end each, their pictures
//! side by side in the link's time slots. Every monitor behind a hub is an
//! output of its own, with no hardware, that hangs from the real one.
//!
//! The messages to the hub are in `mst`. The engine's part follows Linux's
//! link_dpms.c, dcn10_link_encoder.c and dcn10_stream_encoder.c (MIT
//! licensed). It has never run on a real card.

use crate::atom::Card;
use crate::dcn::{get, has, put, set, wait, Dcn};
use crate::dcn_out::{link_ok, DpSink, Kind, Sink};
use crate::monitor::Monitor;
use crate::mst::{self, Dpcd, Place};
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::cell::RefCell;

/// The transmitter's and the link encoder's mode for several streams.
pub(crate) const MODE_MST: u32 = 5;
/// What the engine's table of slots has room for.
const STREAMS: usize = 4;

/// Where an output that hangs from another one is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Behind {
    pub root: usize,
    pub place: Place,
    /// The most time slots its picture can take, to leave the others theirs.
    share: u32,
}

/// The link to a hub, on the real output.
#[derive(Clone, Debug)]
pub(crate) struct Trunk {
    sink: DpSink,
    /// 0: dark.
    rate: u32,
    lanes: u32,
    streams: Vec<Stream>,
}

/// In the order of their slots.
#[derive(Clone, Debug)]
struct Stream {
    output: usize,
    front: usize,
    id: u8,
    start: u32,
    count: u32,
}

struct Wire<'a, C: Card>(RefCell<&'a mut Dcn<C>>, usize);

impl<C: Card> Dpcd for Wire<'_, C> {
    fn read(&self, addr: u32, out: &mut [u8]) -> bool {
        self.0.borrow_mut().dpcd_read(self.1, addr, out)
    }
    fn write(&self, addr: u32, data: &[u8]) -> bool {
        self.0.borrow_mut().dpcd_write(self.1, addr, data)
    }
    fn us(&self, n: u32) {
        self.0.borrow_mut().us(n);
    }
}

impl<C: Card> Dcn<C> {
    /// The AUX channel of output `o`, which has one.
    fn wire(&mut self, o: usize) -> Wire<'_, C> {
        let line = self.outs[o].line.unwrap_or(0);
        Wire(RefCell::new(self), line)
    }

    /// The outputs that hang from `root`.
    fn behind(&self, root: usize) -> Vec<usize> {
        (0..self.outs.len()).filter(|&i| self.outs[i].behind.is_some_and(|b| b.root == root)).collect()
    }

    /// What the device on `o` has behind it, if it takes several streams.
    /// True: the output is settled, there is nothing else to ask. With one
    /// monitor or none it goes on as with any other device.
    pub(crate) fn hub_start(&mut self, o: usize, rev: u8, sink: &DpSink) -> bool {
        self.outs[o].sinks = None;
        if self.outs[o].kind != Kind::Dp || !mst::capable(&self.wire(o), rev) {
            return false;
        }
        let phy = self.outs[o].phy;
        if self.link_state(phy).0 {
            // The firmware's picture would go. The next look takes more
            // monitors than one for news, once the driver is up.
            let n = self.sinks(o);
            self.outs[o].sinks = n.map(|n| n.min(1));
            return false;
        }
        let name = self.outs[o].name();
        let places = if mst::start(&self.wire(o)) { mst::survey(&self.wire(o)) } else { None };
        match places {
            Some(p) if p.len() > 1 => {
                self.note(format!("{name}: a hub with {} monitors", p.len()));
                let mut sink = sink.clone();
                sink.lanes = self.cable_lanes(o, sink.lanes);
                self.outs[o].trunk = Some(Trunk { sink, rate: 0, lanes: 0, streams: Vec::new() });
                self.settle(o, &p);
                true
            }
            p => {
                mst::stop(&self.wire(o));
                self.us(20_000);
                if p.is_none() {
                    self.note(format!("{name}: the hub does not say what is behind it"));
                }
                false
            }
        }
    }

    /// Forgets the hub on `o`; its pictures go dark.
    pub(crate) fn hub_stop(&mut self, o: usize) {
        if self.outs[o].trunk.is_none() {
            return;
        }
        for v in self.behind(o) {
            self.dark(v);
            self.outs[v].sink = None;
        }
        self.outs[o].trunk = None;
        mst::stop(&self.wire(o));
    }

    /// Gives every monitor behind `root` an output. True if anything changed.
    fn settle(&mut self, root: usize, places: &[Place]) -> bool {
        let Some(sink) = self.outs[root].trunk.as_ref().map(|t| t.sink.clone()) else { return false };
        let mut changed = false;
        for v in self.behind(root) {
            let here = self.outs[v].behind.is_some_and(|b| places.iter().any(|p| p.same(&b.place)));
            if !here && self.outs[v].sink.is_some() {
                self.dark(v);
                self.outs[v].sink = None;
                changed = true;
            }
        }
        for place in places {
            let block = |d: &mut Self, n: usize, out: &mut [u8]| mst::edid(&d.wire(root), place, n).map(|e| out.copy_from_slice(&e)).is_some();
            let monitor = self.edid(block).unwrap_or_else(Monitor::unknown);
            let at = |d: &Self, i: usize, p: &Place| d.outs[i].behind.is_some_and(|b| b.place.same(p));
            let all = self.behind(root);
            let mine = all.iter().copied().find(|&i| at(self, i, place));
            // Or one whose monitor is gone.
            let v = mine.or_else(|| all.iter().copied().find(|&i| !places.iter().any(|p| at(self, i, p))));
            let v = v.unwrap_or_else(|| {
                let mut out = self.outs[root].clone();
                (out.trunk, out.sink) = (None, None);
                self.outs.push(out);
                self.outs.len() - 1
            });
            if mine.is_none() || self.outs[v].monitor() != Some(&monitor) {
                self.dark(v);
                changed = true;
            }
            self.outs[v].sink = Some(Sink::Dp(DpSink { monitor, ..sink.clone() }));
            self.outs[v].behind = Some(Behind { root, place: *place, share: mst::SLOTS });
        }
        self.share_out(root);
        changed
    }

    /// Splits the link's slots so that every monitor can be lit at once:
    /// who needs less than an even share leaves the rest to the others.
    fn share_out(&mut self, root: usize) {
        let mut all: Vec<(u32, usize)> = Vec::new();
        for v in self.behind(root) {
            if let (Some((rate, lanes)), true) = (self.fastest(root), self.outs[v].sink.is_some()) {
                all.push((self.timings(v, 0, 0).first().map_or(0, |t| mst::slots(mst::pbn(t.clock_khz), rate, lanes)), v));
            }
        }
        all.sort_unstable();
        let mut left = mst::SLOTS;
        for (i, &(need, v)) in all.iter().enumerate() {
            let share = left / (all.len() - i) as u32;
            left -= share.min(need);
            if let Some(b) = &mut self.outs[v].behind {
                b.share = share;
            }
        }
    }

    fn fastest(&self, root: usize) -> Option<(u32, u32)> {
        let s = &self.outs[root].trunk.as_ref()?.sink;
        Some((s.rates.last()?.0, s.lanes))
    }

    /// A picture has room on the way to a monitor behind a hub.
    pub(crate) fn hub_can(&self, b: &Behind, clock_khz: u32) -> bool {
        let pbn = mst::pbn(clock_khz);
        self.fastest(b.root).is_some_and(|(rate, lanes)| mst::slots(pbn, rate, lanes) <= b.share) && (b.place.pbn == 0 || pbn <= b.place.pbn)
    }

    /// The link that runs already to the hub `o` is behind: rate and lanes.
    pub(crate) fn hub_runs(&self, o: usize) -> Option<(u32, u32)> {
        let t = self.outs[self.outs[o].behind?.root].trunk.as_ref()?;
        (t.rate != 0).then_some((t.rate, t.lanes))
    }

    /// The links to try for `o` if it is behind a hub: the one that runs, or
    /// from the fastest down.
    pub(crate) fn hub_links(&self, o: usize) -> Option<Vec<(u32, Option<u8>, u32)>> {
        let t = self.outs[self.outs[o].behind?.root].trunk.as_ref()?;
        Some(match self.hub_runs(o) {
            Some((rate, lanes)) => vec![(rate, None, lanes)],
            None => t.sink.rates.iter().rev().map(|r| (r.0, r.1, t.sink.lanes)).collect(),
        })
    }

    pub(crate) fn hub_wake(&mut self, o: usize) {
        if let Some(b) = self.outs[o].behind {
            mst::power(&self.wire(o), &b.place, true);
        }
    }

    /// The link is up, or was: the picture of `o` gets its slots.
    pub(crate) fn hub_join(&mut self, o: usize, clock_khz: u32, rate: u32, lanes: u32) -> Result<(), String> {
        let Some(b) = self.outs[o].behind else { return Ok(()) };
        let (front, phy) = (self.outs[o].front, self.outs[o].phy);
        let pbn = mst::pbn(clock_khz);
        let count = mst::slots(pbn, rate, lanes);
        let Some(t) = &mut self.outs[b.root].trunk else { return Err(String::from("the hub is gone")) };
        (t.rate, t.lanes) = (rate, lanes);
        let start = 1 + t.streams.iter().map(|s| s.count).sum::<u32>();
        if start + count > mst::SLOTS + 1 || t.streams.len() == STREAMS {
            return Err(String::from("the link has no room for it beside the others"));
        }
        let id = (1..).find(|i| t.streams.iter().all(|s| s.id != *i)).unwrap_or(1);
        t.streams.push(Stream { output: o, front, id, start, count });
        let fronts = get!(self, DIG0_DIG_BE_CNTL[phy], DIG_FE_SOURCE_SELECT);
        set!(self, DIG0_DIG_BE_CNTL[phy], DIG_FE_SOURCE_SELECT: fronts | 1 << front);
        if !mst::payload(&self.wire(o), id, start, count) {
            return Err(String::from("the hub does not give it time slots"));
        }
        if !self.change_over(b.root) {
            return Err(String::from("the link does not change over"));
        }
        if !mst::changed_over(&self.wire(o)) {
            return Err(String::from("the hub does not see the link change over"));
        }
        if !mst::allocate(&self.wire(o), &b.place, id, pbn) {
            return Err(String::from("the hub has no room for it"));
        }
        // The slots it fills on average.
        let slot = rate / 54_000 * lanes;
        self.fill(front, pbn / slot, (((pbn % slot) as u64) << 26).div_ceil(slot as u64) as u32);
        Ok(())
    }

    /// How many slots of each packet a front end fills: whole ones and
    /// 1/2^26 of one.
    fn fill(&mut self, front: usize, whole: u32, part: u32) {
        put!(self, DP0_DP_MSE_RATE_CNTL[front], DP_MSE_RATE_X: whole, DP_MSE_RATE_Y: part);
        wait!(self, DP0_DP_MSE_RATE_UPDATE[front], DP_MSE_RATE_UPDATE_PENDING == 0, 1000);
    }

    /// The link of `root` takes the slots as they are now.
    fn change_over(&mut self, root: usize) -> bool {
        let phy = self.outs[root].phy;
        let mut rows = [(0, 0); STREAMS];
        if let Some(t) = &self.outs[root].trunk {
            for (row, s) in rows.iter_mut().zip(&t.streams) {
                *row = (s.front, s.count);
            }
        }
        let [a, b, c, d] = rows;
        set!(self, DP0_DP_MSE_SAT0[phy], DP_MSE_SAT_SRC0: a.0, DP_MSE_SAT_SLOT_COUNT0: a.1, DP_MSE_SAT_SRC1: b.0, DP_MSE_SAT_SLOT_COUNT1: b.1);
        set!(self, DP0_DP_MSE_SAT1[phy], DP_MSE_SAT_SRC2: c.0, DP_MSE_SAT_SLOT_COUNT2: c.1, DP_MSE_SAT_SRC3: d.0, DP_MSE_SAT_SLOT_COUNT3: d.1);
        set!(self, DP0_DP_MSE_SAT_UPDATE[phy], DP_MSE_SAT_UPDATE: 1);
        self.us(10);
        // Then 16 packets with nothing new.
        wait!(self, DP0_DP_MSE_SAT_UPDATE[phy], DP_MSE_SAT_UPDATE == 0, 1000) && wait!(self, DP0_DP_MSE_SAT_UPDATE[phy], DP_MSE_16_MTP_KEEPOUT == 0, 1000)
    }

    /// The picture of `o` stopped: its slots go back. True if the link has no
    /// other picture and can stop too.
    pub(crate) fn hub_leave(&mut self, o: usize) -> bool {
        let Some(b) = self.outs[o].behind else { return true };
        let (front, phy) = (self.outs[o].front, self.outs[o].phy);
        let Some(t) = &mut self.outs[b.root].trunk else { return true };
        if let Some(i) = t.streams.iter().position(|s| s.output == o) {
            let s = t.streams.remove(i);
            let mut at = 1;
            for s in &mut t.streams {
                s.start = at;
                at += s.count;
            }
            self.fill(front, 0, 0);
            // The hub may be gone already.
            mst::allocate(&self.wire(o), &b.place, s.id, 0);
            let told = mst::payload(&self.wire(o), s.id, s.start, 0);
            if self.change_over(b.root) && told {
                mst::changed_over(&self.wire(o));
            }
        }
        mst::power(&self.wire(o), &b.place, false);
        let Some(t) = &mut self.outs[b.root].trunk else { return true };
        if t.streams.is_empty() {
            t.rate = 0;
            return true;
        }
        let fronts = get!(self, DIG0_DIG_BE_CNTL[phy], DIG_FE_SOURCE_SELECT);
        set!(self, DIG0_DIG_BE_CNTL[phy], DIG_FE_SOURCE_SELECT: fronts & !(1 << front));
        false
    }

    fn sinks(&mut self, o: usize) -> Option<u8> {
        let mut b = [0];
        self.wire(o).read(0x200, &mut b).then_some(b[0] & 0x3F | b[0] >> 1 & 0x40)
    }

    /// Monitors came or went behind what is on `o`, or its link was lost.
    pub(crate) fn hub_news(&mut self, o: usize) -> bool {
        if let Some(lanes) = self.outs[o].trunk.as_ref().map(|t| t.lanes) {
            let mut changed = false;
            if mst::events(&self.wire(o)) {
                if let Some(places) = mst::survey(&self.wire(o)) {
                    changed = self.settle(o, &places);
                }
            }
            let lit: Vec<usize> = self.behind(o).into_iter().filter(|&v| self.lit.iter().any(|l| l.output == v)).collect();
            if !lit.is_empty() && mst::lanes(&self.wire(o)).is_some_and(|st| !link_ok(&st, lanes, true)) {
                self.note(String::from("DisplayPort: the link to the hub was lost"));
                for v in lit {
                    self.dark(v);
                }
                changed = true;
            }
            return changed;
        }
        if !self.outs[o].branch {
            return false;
        }
        let Some(n) = self.sinks(o) else { return false };
        // Two readings in a row.
        if self.outs[o].sinks_seen.replace(n) != Some(n) {
            return false;
        }
        match self.outs[o].sinks {
            None => self.outs[o].sinks = Some(n),
            Some(was) if was != n => {
                if self.firmware_heads().is_some() {
                    self.take_over();
                }
                self.dark(o);
                self.outs[o].sink = self.detect(o);
                return true;
            }
            _ => {}
        }
        false
    }

    /// A front end for output `o`: its transmitter's, or one that nobody uses
    /// and, if possible, nobody is likely to.
    pub(crate) fn free_front(&mut self, o: usize) -> Option<usize> {
        let phy = self.outs[o].phy;
        let all = self.v.regs[crate::dcn_regs::DIG0_DIG_FE_CNTL::REG].len();
        let free: Vec<usize> = (0..all).filter(|&f| has!(self, DIG0_DIG_FE_CNTL[f]) && !self.lit.iter().any(|l| self.outs[l.output].front == f)).collect();
        let wanted = |f: usize| self.outs.iter().any(|o| o.phy == f && (o.sink.is_some() || o.trunk.is_some()));
        free.into_iter().min_by_key(|&f| (f != phy, wanted(f), f))
    }
}
