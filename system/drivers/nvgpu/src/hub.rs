//! Several monitors on one DisplayPort plug: a head each on one output
//! resource, their pictures side by side in the link's time slots. Every
//! monitor behind a hub is a connector of its own, with no hardware, that
//! hangs from the real one.
//!
//! The messages to the hub are in `mst`. The engine's part follows nouveau's
//! `dispnv50/disp.c` and `nvkm/engine/disp/dp.c` (MIT licensed). It has never
//! run on a real card.

use crate::bus::Aux;
use crate::card::{Card, Display, Found};
use crate::dp::{Link, Sink};
use crate::monitor::{self, Monitor};
use crate::mst::{self, Dpcd, Place};
use crate::regs::Regs;
use crate::sor;
use crate::vbios::OutKind;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::format;

/// Where a connector that hangs from another one is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Behind {
    pub root: usize,
    pub place: Place,
    /// The most time slots its picture can take, to leave the others theirs.
    share: u32,
}

/// The link to a hub, on the real connector.
pub(crate) struct Trunk {
    output: u8,
    sink: Sink,
    /// None: dark.
    pub link: Option<Link>,
    streams: Vec<Stream>,
}

/// In the order of their slots.
struct Stream {
    port: usize,
    head: u8,
    id: u8,
    pbn: u32,
    start: u32,
    count: u32,
}

impl<R: Regs> Dpcd for Aux<'_, R> {
    fn read(&self, addr: u32, out: &mut [u8]) -> bool {
        Aux::read(self, addr, out)
    }
    fn write(&self, addr: u32, data: &[u8]) -> bool {
        Aux::write(self, addr, data)
    }
    fn us(&self, n: u32) {
        self.r.delay_us(n);
    }
}

fn count<R: Regs>(aux: &Aux<'_, R>) -> Option<u8> {
    aux.byte(0x200).map(|b| b & 0x3f | b >> 1 & 0x40)
}

fn slot(l: &Link) -> u32 {
    l.bw as u32 * 27_000 / 54_000 * l.lanes as u32
}

/// The channel to a hub.
fn wire<'a, R: Regs>(c: &'a Card<R>, t: &Trunk) -> Option<Aux<'a, R>> {
    c.aux(t.output)
}

impl<R: Regs> Display<R> {
    /// The connectors that hang from `root`.
    fn behind(&self, root: usize) -> Vec<usize> {
        (0..self.ports.len()).filter(|&i| self.ports[i].behind.is_some_and(|b| b.root == root)).collect()
    }

    /// The hub `p` is behind, and the way to `p` from there.
    fn trunk(&self, p: usize) -> Option<(&Trunk, Behind)> {
        let b = self.ports[p].behind?;
        Some((self.ports[b.root].trunk.as_ref()?, b))
    }

    /// What the device on `p` has behind it, if it takes several streams.
    /// True: the connector is settled, there is nothing else to ask. With
    /// one monitor or none it goes on as with any other device.
    pub(crate) fn hub_start(&mut self, p: usize) -> bool {
        (self.ports[p].sinks, self.ports[p].seen) = (None, None);
        // Volta's registers for the slots are in no public source.
        let able = !self.c.chip.volta() || self.c.chip.turing();
        if !able || self.ports[p].panel || !self.c.bios.dp_streams() || !self.plugged(p) {
            return false;
        }
        let shown = self.firmware.as_ref().is_some_and(|f| f.contains(&p));
        let mut found = None;
        for &output in &self.ports[p].outputs {
            let o = &self.c.outs[output as usize];
            let Some(aux) = self.c.aux(output).filter(|_| o.kind == OutKind::Dp) else { continue };
            let Some(sink) = Sink::read(&aux, o.dp_bw, o.dp_lanes, false) else { continue };
            if !mst::capable(&aux, sink.version()) {
                return false;
            }
            if shown {
                // The firmware's picture would go. The next look takes more
                // monitors than one for news, once the driver is up.
                self.ports[p].sinks = count(&aux).map(|n| n.min(1));
                return false;
            }
            let places = if mst::start(&aux) { mst::survey(&aux) } else { None };
            if places.as_ref().is_none_or(|p| p.len() < 2) {
                mst::stop(&aux);
                self.c.r.delay_us(20_000);
            }
            found = Some((output, sink, places));
            break;
        }
        let Some((output, sink, places)) = found else { return false };
        let name = self.ports[p].name();
        match places {
            Some(places) if places.len() > 1 => {
                self.c.note(format!("{name}: a hub with {} monitors", places.len()));
                self.ports[p].trunk = Some(Trunk { output, sink, link: None, streams: Vec::new() });
                self.settle(p, &places);
                return true;
            }
            None => self.c.note(format!("{name}: the hub does not say what is behind it")),
            _ => {}
        }
        false
    }

    /// Forgets the hub on `p`; its pictures go dark.
    pub(crate) fn hub_stop(&mut self, p: usize) {
        if self.ports[p].trunk.is_none() {
            return;
        }
        for v in self.behind(p) {
            self.dark(v);
            self.ports[v].found = None;
        }
        if let Some(aux) = self.ports[p].trunk.take().and_then(|t| wire(&self.c, &t)) {
            mst::stop(&aux);
        }
    }

    /// Gives every monitor behind `root` a connector. True if anything
    /// changed.
    fn settle(&mut self, root: usize, places: &[Place]) -> bool {
        let Some((output, sink)) = self.ports[root].trunk.as_ref().map(|t| (t.output, t.sink.clone())) else { return false };
        let mut changed = false;
        for v in self.behind(root) {
            let here = self.ports[v].behind.is_some_and(|b| places.iter().any(|p| p.same(&b.place)));
            if !here && self.ports[v].found.is_some() {
                self.dark(v);
                self.ports[v].found = None;
                changed = true;
            }
        }
        for place in places {
            let block = |at: u8, into: &mut [u8]| {
                let e = self.c.aux(output).and_then(|a| mst::edid(&a, place, at as usize / 128));
                e.map(|e| into.copy_from_slice(&e)).is_some()
            };
            let monitor = crate::card::edid(block).and_then(|e| monitor::parse_edid(&e)).unwrap_or_else(Monitor::unknown);
            let at = |d: &Self, i: usize, p: &Place| d.ports[i].behind.is_some_and(|b| b.place.same(p));
            let all = self.behind(root);
            let mine = all.iter().copied().find(|&i| at(self, i, place));
            // Or one whose monitor is gone.
            let v = mine.or_else(|| all.iter().copied().find(|&i| !places.iter().any(|p| at(self, i, p))));
            let v = v.unwrap_or_else(|| {
                let port = self.ports[root].hanging();
                self.ports.push(port);
                self.ports.len() - 1
            });
            if mine.is_none() || self.ports[v].found.as_ref().map(|f| &f.monitor) != Some(&monitor) {
                self.dark(v);
                changed = true;
            }
            self.ports[v].found = Some(Found { output, monitor, sink: Some(sink.clone()), six_bits: false });
            self.ports[v].behind = Some(Behind { root, place: *place, share: mst::SLOTS });
        }
        self.share_out(root);
        changed
    }

    /// Splits the link's slots so that every monitor can be lit at once:
    /// who needs less than an even share leaves the rest to the others.
    fn share_out(&mut self, root: usize) {
        let Some((rate, lanes)) = self.ports[root].trunk.as_ref().map(|t| t.sink.fastest()) else { return };
        let mut all: Vec<(u32, usize)> = Vec::new();
        for v in self.behind(root) {
            if self.ports[v].found.is_some() {
                all.push((self.timings(v, 0, 0).first().map_or(0, |t| mst::slots(mst::pbn(t.clock_khz), rate, lanes)), v));
            }
        }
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

    /// A picture has room on the way to `p`, which may be behind a hub.
    pub(crate) fn hub_can(&self, p: usize, clock_khz: u32) -> bool {
        let Some((t, b)) = self.trunk(p) else { return true };
        let (pbn, (rate, lanes)) = (mst::pbn(clock_khz), t.sink.fastest());
        mst::slots(pbn, rate, lanes) <= b.share && (b.place.pbn == 0 || pbn <= b.place.pbn)
    }

    /// The link that runs already to the hub `p` is behind.
    pub(crate) fn hub_runs(&self, p: usize) -> Option<Link> {
        self.trunk(p)?.0.link
    }

    /// A monitor that plays sound is on the same plug as `p`.
    pub(crate) fn hub_plays(&self, p: usize) -> bool {
        let root = self.ports[p].behind.map(|b| b.root);
        root.is_some_and(|r| self.behind(r).iter().any(|&v| self.ports[v].found.as_ref().is_some_and(|f| !f.monitor.eld.is_empty())))
    }

    /// The link is up, or was: the picture of `p`, about to come from `head`,
    /// gets its slots.
    pub(crate) fn hub_join(&mut self, p: usize, head: u8, clock_khz: u32, link: Link) -> Result<(), String> {
        let Some(b) = self.ports[p].behind else { return Ok(()) };
        let Some(t) = &mut self.ports[b.root].trunk else { return Err(String::from("the hub is gone")) };
        t.link = Some(link);
        let pbn = mst::pbn(clock_khz);
        let count = mst::slots(pbn, link.bw as u32 * 27_000, link.lanes as u32);
        let start = 1 + t.streams.iter().map(|s| s.count).sum::<u32>();
        if start + count > mst::SLOTS + 1 {
            return Err(String::from("the link has no room for it beside the others"));
        }
        let id = (1..).find(|i| t.streams.iter().all(|s| s.id != *i)).unwrap_or(1);
        t.streams.push(Stream { port: p, head, id, pbn, start, count });
        let Some(aux) = wire(&self.c, t) else { return Err(String::from("no AUX channel")) };
        mst::power(&aux, &b.place, true);
        if !mst::payload(&aux, id, start, count) {
            return Err(String::from("the hub does not give it time slots"));
        }
        sor::dp_slots(&self.c.r, self.c.chip, head, start, count, pbn, count * slot(&link));
        Ok(())
    }

    /// The picture of `p` is on its way.
    pub(crate) fn hub_joined(&self, p: usize) -> Result<(), String> {
        let Some((t, b)) = self.trunk(p) else { return Ok(()) };
        let (Some(aux), Some(s)) = (wire(&self.c, t), t.streams.iter().find(|s| s.port == p)) else { return Ok(()) };
        if !mst::changed_over(&aux) {
            return Err(String::from("the hub does not see the link change over"));
        }
        if !mst::allocate(&aux, &b.place, s.id, s.pbn) {
            return Err(String::from("the hub has no room for it"));
        }
        Ok(())
    }

    /// The picture of `p` is about to stop: its slots go back and those of
    /// the others close up.
    pub(crate) fn hub_leave(&mut self, p: usize) {
        let Some(b) = self.ports[p].behind else { return };
        let Some(t) = &mut self.ports[b.root].trunk else { return };
        let Some(i) = t.streams.iter().position(|s| s.port == p) else { return };
        let gone = t.streams.remove(i);
        // The hub may be gone already.
        if let Some(aux) = wire(&self.c, t) {
            mst::allocate(&aux, &b.place, gone.id, 0);
            mst::payload(&aux, gone.id, gone.start, 0);
        }
        let (r, chip) = (&self.c.r, self.c.chip);
        sor::dp_slots(r, chip, gone.head, 0, 0, 0, 0);
        let (mut at, each) = (1, t.link.map_or(0, |l| slot(&l)));
        for s in &mut t.streams {
            if s.start != at {
                s.start = at;
                sor::dp_slots(r, chip, s.head, at, s.count, s.pbn, s.count * each);
            }
            at += s.count;
        }
    }

    /// The picture of `p` stopped.
    pub(crate) fn hub_left(&mut self, p: usize) {
        let Some(b) = self.ports[p].behind else { return };
        let Some(t) = &mut self.ports[b.root].trunk else { return };
        if t.streams.is_empty() {
            t.link = None;
        }
        let Some(aux) = wire(&self.c, t) else { return };
        if !t.streams.is_empty() {
            mst::changed_over(&aux);
        }
        mst::power(&aux, &b.place, false);
    }

    /// Monitors came or went behind what is on `p`, or its link was lost.
    pub(crate) fn hub_news(&mut self, p: usize) -> bool {
        if let Some(t) = &self.ports[p].trunk {
            let Some(aux) = wire(&self.c, t) else { return false };
            let places = if mst::events(&aux) { mst::survey(&aux) } else { None };
            let mut changed = places.is_some_and(|l| self.settle(p, &l));
            if let Some(l) = self.ports[p].trunk.as_ref().and_then(|t| t.link).filter(|l| self.lanes_lost(p, l)) {
                self.c.note(format!("{}: the link to the hub was lost ({} lanes)", self.ports[p].name(), l.lanes));
                for v in self.behind(p) {
                    self.dark(v);
                }
                changed = true;
            }
            return changed;
        }
        let Some(f) = self.ports[p].found.as_ref().filter(|f| f.sink.as_ref().is_some_and(|s| s.branch())) else { return false };
        let Some(n) = self.c.aux(f.output).and_then(|a| count(&a)) else { return false };
        // Two readings in a row.
        if self.ports[p].seen.replace(n) != Some(n) {
            return false;
        }
        match self.ports[p].sinks {
            None => self.ports[p].sinks = Some(n),
            Some(was) if was != n => {
                if self.firmware.is_some() {
                    if let Err(e) = self.take_over() {
                        self.c.note(e);
                    }
                }
                self.dark(p);
                self.look(p);
                return true;
            }
            _ => {}
        }
        false
    }

    /// The lanes of the link to the hub on `p` do not hold.
    fn lanes_lost(&self, p: usize, link: &Link) -> bool {
        let aux = self.ports[p].trunk.as_ref().and_then(|t| wire(&self.c, t));
        aux.and_then(|a| mst::lanes(&a)).is_some_and(|st| !link.holds(&st))
    }
}
