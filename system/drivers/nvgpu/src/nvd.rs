//! The display engine of Volta, Turing and Ampere ("NVDisplay"): a core
//! channel that sets heads and outputs, and a window channel for each
//! picture. The driver writes commands into small rings in video memory; on
//! every change of mode the engine stops three times ("supervisor"
//! interrupts) for the driver to run the video BIOS's scripts and set the
//! clocks. From nouveau's `nvkm/engine/disp/{gv100,tu102,ga102,nv50}.c` and
//! `dispnv50` (MIT licensed). The interrupts are polled, never delivered.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::card::{Card, Setup, Surface};
use crate::dp::Link;
use crate::init::Target;
use crate::monitor::Timing;
use crate::pll;
use crate::regs::{Regs, Vram};
use crate::sor::{link_of, Sor, DP_A};

/// Video memory the engine needs, at a multiple of 64 KiB.
pub const ROOM: u64 = 0x3_0000;
const RINGS: u64 = 0x1_0000;
const NOTIFIER: u64 = 0x2_1000;
const OUTPUT_LUT: u64 = 0x2_2000;
const INPUT_LUT: u64 = 0x2_5000;

/// The handles of the memory descriptions.
pub(crate) const H_SYNC: u32 = 0xf000_0000;
pub(crate) const H_VRAM: u32 = 0xf000_0001;
const H_PICTURE: u32 = 0xf000_0002;

pub(crate) const WAIT_MS: u64 = 2000;
const RING_WORDS: u32 = 0x1000 / 4 - 1;

/// A ring of commands.
struct Channel {
    id: u32,
    ring: u64,
    at: u32,
    queue: Vec<u32>,
}

impl Channel {
    fn new(id: u32, ring: u64) -> Channel {
        Channel { id, ring, at: 0, queue: Vec::new() }
    }
    fn control(&self) -> u32 {
        0x61_04e0 + self.id * 4
    }
    fn put_reg(&self) -> u32 {
        if self.id == 0 { 0x68_0000 } else { 0x69_0000 + (self.id - 1) * 0x1000 }
    }
    fn idle<R: Regs>(&self, r: &R) -> bool {
        match self.id {
            0 => r.wait(0x61_0630, 0x1f_0000, 0xb_0000, WAIT_MS),
            id => r.wait(0x61_0664 + (id - 1) * 4, 0xf_0000, 0x4_0000, WAIT_MS),
        }
    }
    fn stop<R: Regs>(&self, r: &R) -> bool {
        r.mask(self.control(), 0x10, 0);
        let ok = self.idle(r);
        r.mask(self.control(), 2, 0);
        ok
    }
    fn start<R: Regs>(&mut self, r: &R) -> bool {
        let push = self.ring >> 8 | 1;
        let at = self.id * 0x10;
        r.wr(0x61_0b24 + at, push as u32);
        r.wr(0x61_0b20 + at, (push >> 32) as u32);
        r.wr(0x61_0b28 + at, 1);
        r.wr(0x61_0b2c + at, 0x40);
        r.mask(self.control(), 0x10, 0x10);
        r.wr(self.put_reg(), 0);
        self.at = 0;
        r.wr(self.control(), 0x13);
        self.idle(r)
    }
    /// Queues a method and its data, the following methods taking the rest.
    fn put(&mut self, method: u32, data: &[u32]) {
        self.queue.push((data.len() as u32) << 18 | method);
        self.queue.extend_from_slice(data);
    }
    /// Hands the queue to the engine.
    fn kick<R: Regs>(&mut self, r: &R) -> Result<(), String> {
        let queue = core::mem::take(&mut self.queue);
        kick(r, self.ring, self.put_reg(), &mut self.at, &queue).map_err(|e| format!("channel {} {e}", self.id))
    }
}

/// Writes commands to a ring and tells the engine. The ring is empty by
/// then, because every change is waited for. `put` is the register for the
/// ring's end, the next one says how far the engine came.
pub(crate) fn kick<R: Regs>(r: &R, ring: u64, put: u32, at: &mut u32, queue: &[u32]) -> Result<(), &'static str> {
    let vram = Vram(r);
    let caught_up = |at: u32| r.wait(put + 4, 0xffc, at * 4, WAIT_MS);
    if !caught_up(*at) {
        return Err("does not move");
    }
    if *at + queue.len() as u32 >= RING_WORDS {
        vram.write(ring + *at as u64 * 4, 0x2000_0000);
        vram.flush();
        *at = 0;
        r.wr(put, 0);
        if !caught_up(0) {
            return Err("does not start again");
        }
    }
    for w in queue {
        vram.write(ring + *at as u64 * 4, *w);
        *at += 1;
    }
    vram.flush();
    r.wr(put, *at * 4);
    Ok(())
}

/// One direction of a timing as the engine wants it: the total, the end of
/// sync, of blanking, and the start of blanking, from the start of sync.
pub(crate) fn axis(v: &[u32; 4]) -> [u32; 4] {
    let end = v[3] - v[1] - 1;
    [v[3], v[2] - v[1] - 1, end, end + v[0]]
}

/// The largest size on a monitor with the shape of a `w` by `h` picture.
pub(crate) fn scaled(t: &Timing, w: u32, h: u32) -> (u32, u32) {
    let (aw, ah) = (t.h[0], t.v[0]);
    if w * ah <= h * aw { ((w * ah / h) & !1, ah) } else { (aw, (h * aw / w) & !1) }
}

/// How pixels are packed on a DisplayPort link.
pub(crate) struct Packing {
    pub h: u32,
    pub v: u32,
    pub mark: u32,
}

impl Packing {
    /// `raster` is the total, the end and the start of blanking, each with
    /// the lines in the upper half.
    pub fn new(link: &Link, khz: u32, depth: i64, raster: [u32; 3]) -> Option<Packing> {
        let [(total, _), (blank_end, vblank_end), (blank_start, vblank_start)] = raster.map(|v| ((v & 0xffff) as i64, (v >> 16) as i64));
        let (khz, lanes, rate) = (khz as i64, link.lanes as i64, link.bw as i64 * 27_000);
        if khz == 0 || lanes == 0 || rate == 0 {
            return None;
        }
        let h = (blank_end + total - blank_start - 7) * rate / khz - 3 * link.enhanced as i64 - 12 / lanes;
        let v = (vblank_start - vblank_end - 25) * rate / khz - (36 / lanes + 3) - 1;
        let ratio = khz * depth / 8 / lanes * 100_000 / rate;
        let mark = (100_000 - ratio).max(0) * 64 * ratio / 100_000 / 100_000 + 6;
        Some(Packing { h: h.clamp(0, 0xffff) as u32, v: v.clamp(0, 0xff_ffff) as u32, mark: mark as u32 & 0x3f })
    }
}

/// The video BIOS's script for turning off what `sor` (resource and
/// protocol) drives.
pub(crate) fn off_script<R: Regs>(c: &Card<R>, sor: Option<(u8, u8)>, head: u8, n: usize) {
    let Some((or, proto)) = sor else { return };
    let Some(out) = c.driven(or) else { return };
    if let Some(s) = c.bios.ied_off(&out, head, n) {
        c.script(Target { out, or, link: link_of(proto), head }, s);
    }
}

pub(crate) fn on_script<R: Regs>(c: &Card<R>, head: u8, or: u8, proto: u8, n: usize, khz: u32) {
    let Some(out) = c.driven(or) else { return };
    let link = link_of(proto);
    if let Some(s) = c.bios.ied_on(&out, head, proto, (link == 3) as u8, khz, n) {
        c.script(Target { out, or, link, head }, s);
    }
}

pub struct Nvd {
    mem: u64,
    vram: u64,
    pub heads: u8,
    pub sors: u8,
    windows: u32,
    core: Channel,
    /// For each head its window, and the channel that places it.
    planes: Vec<(Channel, Channel)>,
    /// The DisplayPort link behind each head.
    links: [Option<Link>; 8],
}

/// Where the engine finds a handle: a hash table with linear probing.
fn ramht_slot(handle: u32, channel: u32) -> u32 {
    let (mut h, mut v) = (0, handle);
    while v != 0 {
        h ^= v & 0x3ff;
        v >>= 10;
    }
    h ^ channel << 6
}

/// A 16-bit fraction as a 16-bit float.
fn half_float(mut v: u16) -> u16 {
    if v == 0 {
        return 0;
    }
    let up = v.leading_zeros() as u16;
    v <<= up;
    (14 - up.min(14)) << 10 | ((v << 1) & 0xffc0) >> 6
}

impl Nvd {
    pub fn new<R: Regs>(c: &Card<R>, mem: u64, vram: u64) -> Result<Nvd, String> {
        let r = &c.r;
        let (caps, counts) = (r.rd(0x61_0060), r.rd(0x61_0074));
        let few = |n: u32| if n >= 8 { 0xff } else { (1u32 << n) - 1 };
        let heads = (caps & few(counts & 0xf)) as u8;
        let sors = (caps >> 8 & few(counts >> 8 & 0xf)) as u8;
        let windows = r.rd(0x61_0064);
        if caps == u32::MAX || caps & 0xffff_0000 == 0xbadf_0000 || heads == 0 || sors == 0 || windows & 1 == 0 {
            return Err(format!("the display engine is off or absent (heads {caps:#x}, windows {windows:#x})"));
        }
        // Each head uses the first of its two windows.
        let heads = (0..8).filter(|h| heads & 1 << h != 0 && *h < 4 && windows & 1 << (2 * h) != 0).fold(0, |m, h| m | 1 << h);
        let planes = (0..4)
            .map(|h| {
                let page = |n: u64| mem + RINGS + 0x1000 + n * 0x1000;
                (Channel::new(1 + 2 * h, page(h as u64)), Channel::new(33 + 2 * h, page(4 + h as u64)))
            })
            .collect();
        Ok(Nvd { mem, vram, heads, sors, windows, core: Channel::new(0, mem + RINGS), planes, links: [None; 8] })
    }

    fn each(&self) -> impl Iterator<Item = u8> + use<> {
        let heads = self.heads;
        (0..8u8).filter(move |h| heads & 1 << h != 0)
    }
    fn each_sor(&self) -> impl Iterator<Item = u8> + use<> {
        let sors = self.sors;
        (0..8u8).filter(move |s| sors & 1 << s != 0)
    }

    /// The SOR that drives a head, with its protocol: what is on screen
    /// (`armed`) or what the last commands ask for.
    fn sor_of<R: Regs>(&self, r: &R, head: u8, armed: bool) -> Option<(u8, u8)> {
        self.each_sor().find_map(|s| {
            let v = r.rd(0x68_0300 + if armed { 0x8000 } else { 0 } + s as u32 * 0x20);
            (v & 1 << head != 0).then_some((s, (v >> 8 & 0xf) as u8))
        })
    }

    /// What is on: head, SOR and protocol.
    pub fn lit<R: Regs>(&self, r: &R) -> Vec<(u8, u8, u8)> {
        self.each().filter_map(|h| self.sor_of(r, h, true).map(|(s, p)| (h, s, p))).collect()
    }

    // ------------------------------------------------------------------------
    // Taking the engine over

    fn capabilities<R: Regs>(&self, c: &Card<R>) {
        let r = &c.r;
        let turing = c.chip.turing();
        let copy = |from: u32, to: u32, n: u32| {
            for i in 0..n {
                r.wr(to + i * 4, r.rd(from + i * 4));
            }
        };
        r.wr(0x64_0008, if turing { 0x21 } else { r.rd(0x61_0068) });
        for s in self.each_sor().map(|s| s as u32) {
            r.mask(0x64_0000, 0x100 << s, 0x100 << s);
            copy(0x61_c000 + s * 0x800, 0x64_0144 + s * 8, 1);
        }
        for h in self.each().map(|h| h as u32) {
            copy(0x61_6300 + h * 0x800, 0x64_0048 + h * 0x20, 1);
            if turing {
                copy(0x61_6140 + h * 0x800, 0x64_0680 + h * 0x20, 5);
            } else {
                copy(0x61_6100 + h * 0x800, 0x64_0030 + h * 0x20, 6);
            }
        }
        for w in (0..32u32).filter(|w| self.windows & 1 << w != 0) {
            r.mask(0x64_0004, 1 << w, 1 << w);
            if turing {
                copy(0x63_0100 + w * 0x800, 0x64_0780 + w * 0x20, 6);
                r.mask(0x64_000c, 0x100, 0x100);
            } else {
                copy(0x63_0050 + w * 0x800, 0x64_01e4 + w * 0x20, 6);
            }
        }
        copy(0x62_e000, 0x64_0010, if turing { 3 } else { 4 });
        r.mask(0x61_0078, 1, 1);
    }

    /// Writes the memory descriptions and the table that names them.
    fn memory<R: Regs>(&self, r: &R) {
        let vram = Vram(r);
        vram.fill(self.mem, ROOM as u32, 0);
        let object = |n: u64, flags: u32, start: u64, size: u64| {
            let at = self.mem + 0x2000 + n * 0x20;
            let (first, last) = (start >> 8, (start + size - 1) >> 8);
            for (i, w) in [flags, first as u32, (first >> 32) as u32, last as u32, (last >> 32) as u32, 0].into_iter().enumerate() {
                vram.write(at + i as u64 * 4, w);
            }
        };
        object(0, 5, self.mem + NOTIFIER, 0x1000);
        object(1, 5, 0, self.vram);
        object(2, 0x45, 0, self.vram);
        let mut used: Vec<u32> = Vec::new();
        let mut name = |handle: u32, channel: u32, n: u32| {
            let mut slot = ramht_slot(handle, channel) & 0x3ff;
            while used.contains(&slot) {
                slot = (slot + 1) & 0x3ff;
            }
            used.push(slot);
            vram.write(self.mem + slot as u64 * 8, handle);
            vram.write(self.mem + slot as u64 * 8 + 4, channel << 25 | 0x40 | (0x2000 + n * 0x20) << 9);
        };
        name(H_SYNC, 0, 0);
        name(H_VRAM, 0, 1);
        for h in self.each() {
            name(H_VRAM, 1 + 2 * h as u32, 1);
            name(H_PICTURE, 1 + 2 * h as u32, 2);
        }
        // Tables that change nothing: 1024 steps and the last one again.
        for i in 0..=1024u32 {
            let v = i.min(1023) * 65535 / 1023;
            let f = half_float(v as u16) as u32;
            for (table, v) in [(OUTPUT_LUT, v), (INPUT_LUT, f)] {
                let at = self.mem + table + 0x20 + i as u64 * 8;
                vram.write(at, v << 16 | v);
                vram.write(at + 4, v);
            }
        }
        vram.flush();
    }

    /// Takes the engine from the firmware and turns every output off.
    pub fn take_over<R: Regs>(&mut self, c: &Card<R>) -> Result<(), String> {
        let r = &c.r;
        if r.rd(0x62_54e8) & 2 != 0 {
            r.mask(0x62_54e8, 1, 0);
            if !r.wait(0x62_54e8, 2, 0, WAIT_MS) {
                return Err(String::from("the firmware does not let go of the display engine"));
            }
        }
        self.capabilities(c);
        self.memory(r);
        r.wr(0x61_0010, 8 | 1);
        r.wr(0x61_0014, (self.mem >> 16) as u32);
        let heads = self.heads as u32;
        for (reg, v) in [
            (0x61_1cf0, 0x187),
            (0x61_1db0, 0x187),
            (0x61_1cec, heads << 16 | 1),
            (0x61_1dac, 0),
            (0x61_1ce8, self.windows),
            (0x61_1da8, 0),
            (0x61_1ce4, self.windows),
            (0x61_1da4, 0),
        ] {
            r.wr(reg, v);
        }
        for h in self.each().map(|h| h as u32) {
            r.wr(0x61_1cc0 + h * 4, 4);
            r.wr(0x61_1d80 + h * 4, 0);
        }
        r.wr(0x61_1cf4, 0);
        r.wr(0x61_1db4, 0);

        if !self.core.start(r) {
            return Err(format!("the core channel does not start ({:#x})", r.rd(0x61_0630)));
        }
        for h in self.each() {
            let (window, place) = &mut self.planes[h as usize];
            if !window.start(r) || !place.start(r) {
                return Err(format!("the channels of head {h} do not start"));
            }
        }
        let turing = c.chip.turing();
        let core = &mut self.core;
        core.put(0x208, &[H_SYNC]);
        for w in (0..8u32).filter(|w| self.windows & 1 << w != 0) {
            core.put(0x1004 + w * 0x80, &[if turing { 0xf } else { 0x1f }, 0]);
            core.put(0x1010 + w * 0x80, &[0x7fff | if turing { 1 << 16 } else { 2 << 16 } | 1 << 20]);
        }
        for s in self.each_sor() {
            self.core.put(0x300 + s as u32 * 0x20, &[0]);
        }
        self.update(c, 0)?;
        for w in (0..8u32).filter(|w| self.windows & 1 << w != 0) {
            self.core.put(0x1000 + w * 0x80, &[w >> 1]);
        }
        self.update(c, 0)
    }

    pub fn stop<R: Regs>(&self, r: &R) {
        for h in self.each() {
            self.planes[h as usize].1.stop(r);
            self.planes[h as usize].0.stop(r);
        }
        self.core.stop(r);
        r.wr(0x61_1db0, 0);
    }

    // ------------------------------------------------------------------------
    // Changes

    /// Applies the core's queue together with these windows', and waits.
    fn update<R: Regs>(&mut self, c: &Card<R>, windows: u32) -> Result<(), String> {
        let r = &c.r;
        let vram = Vram(r);
        vram.fill(self.mem + NOTIFIER, 0x10, 0);
        vram.flush();
        self.core.put(0x20c, &[1 << 12]);
        self.core.put(0x218, &[0, windows]);
        self.core.put(0x200, &[1]);
        self.core.put(0x20c, &[0]);
        self.core.kick(r)?;
        let start = r.now_ms();
        loop {
            self.service(c);
            if vram.read(self.mem + NOTIFIER) >> 30 == 2 {
                self.service(c);
                return Ok(());
            }
            if r.now_ms().saturating_sub(start) > WAIT_MS {
                return Err(format!("the display engine does not finish (core {:#x}, {:#x})", r.rd(0x61_0630), r.rd(0x61_1c30)));
            }
            r.delay_us(200);
        }
    }

    /// Turns a head and its output off.
    pub fn off<R: Regs>(&mut self, c: &Card<R>, s: &Setup, rest: u8) -> Result<(), String> {
        let head = s.head;
        let bit = 1u32 << (2 * head);
        let (window, _) = &mut self.planes[head as usize];
        window.put(0x240, &[0]);
        if c.chip.turing() {
            window.put(0x444, &[0]);
        }
        window.put(0x370, &[1, bit]);
        window.put(0x200, &[1]);
        window.kick(&c.r)?;
        if c.chip.turing() {
            self.core.put(0x2288 + head as u32 * 0x400, &[0]);
        }
        self.core.put(0x300 + s.sor as u32 * 0x20, &[s.control(rest)]);
        self.update(c, bit)?;
        self.links[head as usize] = None;
        Ok(())
    }

    /// Turns a head on for an output that is ready for it.
    pub fn on<R: Regs>(&mut self, c: &Card<R>, s: &Setup, plane: (u32, u32, u32, u32), fb: &Surface) -> Result<(), String> {
        let t = &s.timing;
        let turing = c.chip.turing();
        self.links[s.head as usize] = s.dp;
        let at = |method: u32| method + s.head as u32 * 0x400;
        let (h, v) = (axis(&t.h), axis(&t.v));
        let both = |i: usize| v[i] << 16 | h[i];
        let core = &mut self.core;
        core.put(0x300 + s.sor as u32 * 0x20, &[s.control(s.beside | 1 << s.head)]);
        core.put(at(0x2064), &[both(0), both(1), both(2), both(3), 1]);
        core.put(at(0x2008), &[0]);
        core.put(at(0x200c), &[t.clock_khz * 1000]);
        core.put(at(0x2028), &[t.clock_khz * 1000]);
        core.put(at(0x2030), &[if turing { 4 | 1 << 4 | 1 << 8 | 1 << 12 } else { 4 | 2 << 4 | 1 << 8 }]);
        core.put(at(0x2000), &[if turing { 0 } else { 2 << 30 | 1024 << 4 }]);
        let polarity = (!t.hsync_positive as u32) << 2 | (!t.vsync_positive as u32) << 3;
        let depth = if s.six_bits { 1 } else { 4 };
        core.put(at(0x2004), &[polarity | depth << 4 | if turing { 0x3f << 26 } else { 0 }]);
        // A six-bit panel gets the missing shades by dithering (2x2, moving).
        core.put(at(0x2018), &[if s.six_bits { 1 | 2 << 8 } else { 0 }]);
        core.put(at(0x2020), &[1 << s.output]);
        core.put(at(0x2088), &[0]);
        core.put(at(0x209c), &[0xcf]);
        if turing {
            let lut = (self.mem + OUTPUT_LUT) >> 8;
            core.put(at(0x2280), &[2 << 2 | 1029 << 8, u32::MAX, H_VRAM, lut as u32]);
        } else {
            core.put(at(0x20ac), &[0]);
        }
        self.plane(c, s, plane, fb)
    }

    /// Shows a part of the picture on a head that is on, or about to be.
    pub fn plane<R: Regs>(&mut self, c: &Card<R>, s: &Setup, (x, y, w, h): (u32, u32, u32, u32), fb: &Surface) -> Result<(), String> {
        let bit = 1u32 << (2 * s.head);
        let turing = c.chip.turing();
        let size = |w: u32, h: u32| h << 16 | w;
        let (ow, oh) = scaled(&s.timing, w, h);
        let at = |method: u32| method + s.head as u32 * 0x400;
        self.core.put(at(0x204c), &[size(w, h)]);
        self.core.put(at(0x2058), &[size(ow, oh)]);

        let (window, place) = &mut self.planes[s.head as usize];
        window.put(0x308, &[1]);
        window.put(0x224, &[size(fb.pitch, fb.height)]);
        // From Ampere on a line-by-line picture needs no flag.
        window.put(0x228, &[if c.chip.ampere() { 0 } else { 1 << 4 }, 0xe6, fb.pitch * 4 / 64]);
        window.put(0x240, &[H_PICTURE]);
        window.put(0x260, &[(fb.address >> 8) as u32]);
        window.put(0x290, &[size(x, y)]);
        window.put(0x298, &[size(w, h)]);
        window.put(0x2a4, &[size(w, h)]);
        if turing {
            let mut same = [0u32; 12];
            for i in [0, 5, 10] {
                same[i] = 0x1_0000;
            }
            window.put(0x400, &same);
            let lut = (self.mem + INPUT_LUT) >> 8;
            window.put(0x440, &[2 << 2 | 1029 << 8, H_VRAM, lut as u32]);
        } else {
            window.put(0x2b8, &[0]);
        }
        // Opaque, over everything else.
        let all = 0xffff << 16;
        window.put(0x2ec, &[255 << 4, 0xff, 0x4422, all, all, all, all]);
        window.put(0x370, &[1, bit]);
        window.put(0x200, &[1 | 1 << 12]);
        place.put(0x208, &[0]);
        place.put(0x200, &[1 | 1 << 1]);
        place.kick(&c.r)?;
        window.kick(&c.r)?;
        self.update(c, bit)
    }

    // ------------------------------------------------------------------------
    // What the engine asks for on the way

    /// Looks at the pending events.
    pub fn service<R: Regs>(&mut self, c: &Card<R>) {
        let r = &c.r;
        let stat = r.rd(0x61_1c30);
        if stat & 7 != 0 {
            r.wr(0x61_1860, stat & 7);
            self.supervisor(c, stat & 7);
        }
        if stat & 0x80 != 0 {
            let v = r.rd(0x61_1848);
            r.wr(0x61_1848, v);
            c.note(format!("display engine error {v:#x}"));
        }
        if stat & 0x100 != 0 {
            for reg in [0x61_1858, 0x61_185c] {
                r.wr(reg, r.rd(reg));
            }
        }
        // Commands it did not like: windows, their places, the core.
        for (reg, first) in [(0x61_184c, 1), (0x61_1850, 33)] {
            let v = r.rd(reg);
            for w in (0..32).filter(|w| v & 1 << w != 0) {
                r.wr(reg, 1 << w);
                self.refused(c, first + w);
            }
        }
        let v = r.rd(0x61_1854);
        if v != 0 {
            r.wr(0x61_1854, v);
            if v & 1 != 0 {
                self.refused(c, 0);
            }
        }
    }

    fn refused<R: Regs>(&self, c: &Card<R>, channel: u32) {
        let (r, at) = (&c.r, 0x61_1020 + channel * 12);
        let v = r.rd(at);
        c.note(format!(
            "channel {channel}: method {:#x} refused (reason {}, data {:#x}, code {:#x})",
            (v & 0xfff) << 2,
            v >> 12 & 7,
            r.rd(at + 4),
            r.rd(at + 8)
        ));
        r.wr(at, 0x9000_0000);
    }

    fn supervisor<R: Regs>(&self, c: &Card<R>, pending: u32) {
        let r = &c.r;
        let changed: Vec<(u8, u32)> = self.each().map(|h| (h, r.rd(0x61_07ac + h as u32 * 4))).collect();
        let with = |bit: u32| changed.iter().filter(move |m| m.1 & bit != 0).map(|m| m.0);
        let khz = |h: u8| r.rd(0x68_200c + h as u32 * 0x400) / 1000;
        if pending & 1 != 0 {
            for h in with(0x1000) {
                off_script(c, self.sor_of(r, h, true), h, 1);
            }
        } else if pending & 2 != 0 {
            for h in with(0x1000) {
                off_script(c, self.sor_of(r, h, true), h, 2);
            }
            for h in with(0x1_0000).filter(|&h| khz(h) != 0) {
                if !c.bios.pll(h).is_some_and(|l| pll::set(r, c.chip, &l, h, khz(h))) {
                    c.note(format!("head {h}: no clock setting for {} kHz", khz(h)));
                }
            }
            for h in with(0x1000) {
                let Some((id, proto)) = self.sor_of(r, h, false) else { continue };
                on_script(c, h, id, proto, 0, khz(h));
                r.mask(0x61_2200 + h as u32 * 0x800, 0xf, 1);
                let sor = Sor { r, chip: c.chip, id, link: link_of(proto) };
                if proto >= DP_A {
                    self.dp_head(r, h);
                    sor.clock(false, false);
                } else {
                    sor.clock(true, khz(h) > 340_000);
                }
            }
        } else {
            for h in with(0x1000) {
                if let Some((id, proto)) = self.sor_of(r, h, false) {
                    on_script(c, h, id, proto, 1, khz(h));
                }
            }
        }
        for h in self.each() {
            r.wr(0x61_07ac + h as u32 * 4, 0);
        }
        r.wr(0x61_07a8, 0x8000_0000);
    }

    /// How a head's pixels are packed on its DisplayPort link.
    fn dp_head<R: Regs>(&self, r: &R, head: u8) {
        let Some(link) = self.links[head as usize] else { return };
        let get = |reg: u32| r.rd(reg + head as u32 * 0x400);
        let depth = if get(0x68_2004) >> 4 & 0xf == 1 { 18 } else { 24 };
        let raster = [get(0x68_2064), get(0x68_206c), get(0x68_2070)];
        let Some(p) = Packing::new(&link, get(0x68_200c) / 1000, depth, raster) else { return };
        let to = head as u32 * 0x800;
        r.mask(0x61_6568 + to, 0xffff, p.h);
        r.mask(0x61_656c + to, 0xff_ffff, p.v);
        r.mask(0x61_6550 + to, 0x0c00_003f, 0x0800_0000 | p.mark);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_floats() {
        assert_eq!(half_float(0), 0);
        // One half, and just under one.
        assert_eq!(half_float(0x8000), 14 << 10);
        assert_eq!(half_float(0xffff), 14 << 10 | 0x3ff);
        assert_eq!(half_float(0x4000), 13 << 10);
    }
}
