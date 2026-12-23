//! The display engine of Kepler, Maxwell and Pascal ("EVO"): one core
//! channel that sets heads, outputs and the picture each head shows. The
//! channels that swap pictures every frame are not used: a head without
//! them shows the core's picture. The rest works as in `nvd`: commands in a
//! ring in video memory, three stops on every change of mode, polled. From
//! nouveau's `nvkm/engine/disp/{gf119,gk104,gm107,gm200,gp102}.c` and
//! `dispnv50/{core,head}{907d,917d}.c` (MIT licensed).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::card::{Card, Setup, Surface};
use crate::dp::Link;
use crate::nvd::{axis, kick, off_script, on_script, scaled, Packing, H_SYNC, H_VRAM, WAIT_MS};
use crate::pll;
use crate::regs::{Regs, Vram};
use crate::sor::{link_of, Sor, DP_A};

/// Places in the engine's memory (`nvd::ROOM` bytes); it begins with the
/// table of handles.
const OBJECTS: u64 = 0x2000;
const RING: u64 = 0x1_0000;
const NOTIFIER: u64 = 0x2_1000;
const LUT: u64 = 0x2_2000;

/// The core channel's state: what is on screen, and what was asked for.
const ARMED: u32 = 0x64_0000;
const ASKED: u32 = 0x66_0000;
const CONTROL: u32 = 0x61_0490;
const PUT: u32 = 0x64_0000;

pub struct Evo {
    mem: u64,
    vram: u64,
    pub heads: u8,
    pub sors: u8,
    dacs: u8,
    /// Where the ring's next command goes, in words.
    at: u32,
    queue: Vec<u32>,
    /// The DisplayPort link behind each head.
    links: [Option<Link>; 4],
}

fn bits(mask: u8) -> impl Iterator<Item = u8> {
    (0..8u8).filter(move |i| mask & 1 << i != 0)
}

/// Where the engine finds a handle of the core channel.
fn ramht_slot(mut handle: u32) -> u32 {
    let mut h = 0;
    while handle != 0 {
        h ^= handle & 0x1ff;
        handle >>= 9;
    }
    h
}

impl Evo {
    pub fn new<R: Regs>(c: &Card<R>, mem: u64, vram: u64) -> Result<Evo, String> {
        let there = c.r.rd(0x61_2004);
        let (heads, dacs, sors) = ((there & 0xf) as u8, (there >> 4 & 0xf) as u8, (there >> 8) as u8);
        if there == u32::MAX || there & 0xffff_0000 == 0xbadf_0000 || heads == 0 || sors == 0 {
            return Err(format!("the display engine is off or absent ({there:#x})"));
        }
        Ok(Evo { mem, vram, heads, sors, dacs, at: 0, queue: Vec::new(), links: [None; 4] })
    }

    /// The SOR that drives a head, with its protocol.
    fn sor_of<R: Regs>(&self, r: &R, head: u8, state: u32) -> Option<(u8, u8)> {
        bits(self.sors).find_map(|s| {
            let v = r.rd(state + 0x200 + s as u32 * 0x20);
            (v & 1 << head != 0).then_some((s, (v >> 8 & 0xf) as u8))
        })
    }

    /// What is on: head, SOR and protocol.
    pub fn lit<R: Regs>(&self, r: &R) -> Vec<(u8, u8, u8)> {
        bits(self.heads).filter_map(|h| self.sor_of(r, h, ARMED).map(|(s, p)| (h, s, p))).collect()
    }

    // ------------------------------------------------------------------------
    // Taking the engine over

    /// Stops a channel: 0 the core, 1 + head the one that swaps pictures.
    fn stop_channel<R: Regs>(r: &R, id: u32) -> bool {
        let control = CONTROL + id * 0x10;
        if id == 0 {
            r.mask(control, 0x10, 0);
        } else {
            r.mask(control, 0x1010, 0x1000);
        }
        r.mask(control, 3, 0);
        r.wait(control, 0x1e_0000, 0, WAIT_MS)
    }

    /// Writes the memory descriptions and the table that names them.
    fn memory<R: Regs>(&self, r: &R) {
        let vram = Vram(r);
        vram.fill(self.mem, crate::nvd::ROOM as u32, 0);
        for (n, handle, start, size) in [(0u64, H_SYNC, self.mem + NOTIFIER, 0x1000), (1, H_VRAM, 0, self.vram)] {
            let object = OBJECTS + n * 0x20;
            // Video memory, line by line, in small pages.
            vram.write(self.mem + object, 0x49);
            vram.write(self.mem + object + 4, (start >> 8) as u32);
            vram.write(self.mem + object + 8, ((start + size - 1) >> 8) as u32);
            // The two handles never meet in one slot.
            let slot = self.mem + ramht_slot(handle) as u64 * 8;
            vram.write(slot, handle);
            vram.write(slot + 4, 1 | (object as u32) << 9);
        }
        // A table that changes nothing: 1024 steps and the last one again.
        for i in 0..=1024u32 {
            let v = i.min(1023) * 0x3fff / 1023 + 0x6000;
            let at = self.mem + LUT + i as u64 * 8;
            vram.write(at, v << 16 | v);
            vram.write(at + 4, v);
        }
        vram.flush();
    }

    /// Takes the engine from the firmware and turns every output off.
    pub fn take_over<R: Regs>(&mut self, c: &Card<R>) -> Result<(), String> {
        let r = &c.r;
        for h in bits(self.heads).map(|h| h as u32) {
            for i in [0, 4, 8] {
                r.wr(0x61_01b4 + i + h * 0x800, r.rd(0x61_6104 + i + h * 0x800));
            }
        }
        for d in bits(self.dacs).map(|d| d as u32 * 0x800) {
            r.wr(0x61_01c0 + d, r.rd(0x61_a000 + d));
        }
        for s in bits(self.sors).map(|s| s as u32 * 0x800) {
            r.wr(0x63_01c4 + s, r.rd(0x61_c000 + s));
        }
        if r.rd(0x61_00ac) & 0x100 != 0 {
            r.wr(0x61_00ac, 0x100);
            r.mask(0x61_94e8, 1, 0);
            if !r.wait(0x61_94e8, 2, 0, WAIT_MS) {
                return Err(String::from("the firmware does not let go of the display engine"));
            }
        }
        for h in bits(self.heads) {
            let id = 1 + h as u32;
            if r.rd(CONTROL + id * 0x10) & 3 != 0 && !Self::stop_channel(r, id) {
                c.note(format!("the firmware's channel {id} does not stop"));
            }
        }
        self.memory(r);
        r.wr(0x61_0010, (self.mem >> 8) as u32 | 9);
        r.wr(0x61_0090, 0);
        r.wr(0x61_00a0, 0);
        r.wr(0x61_00b0, 0x307);
        for h in bits(self.heads) {
            r.mask(0x61_6308 + h as u32 * 0x800, 0x111, 0x10);
        }

        let push = if c.chip.0 >= 0x132 { 0x61_1494 } else { 0x61_0494 };
        r.wr(push, ((self.mem + RING) >> 8) as u32 | 1);
        r.wr(push + 4, 0x1_0000);
        r.wr(push + 8, 1);
        r.mask(CONTROL, 0x10, 0x10);
        r.wr(PUT, 0);
        self.at = 0;
        r.wr(CONTROL, 0x0100_0013);
        if !r.wait(CONTROL, 0x8000_0000, 0, WAIT_MS) {
            return Err(format!("the core channel does not start ({:#x})", r.rd(CONTROL)));
        }

        self.put(0x88, &[H_SYNC]);
        for d in bits(self.dacs) {
            self.put(0x180 + d as u32 * 0x20, &[0]);
        }
        for s in bits(self.sors) {
            self.put(0x200 + s as u32 * 0x20, &[0]);
        }
        for h in bits(self.heads) {
            self.blank(h);
        }
        self.update(c)
    }

    pub fn stop<R: Regs>(&self, r: &R) {
        Self::stop_channel(r, 0);
        r.wr(0x61_00b0, 0);
    }

    // ------------------------------------------------------------------------
    // Changes

    /// Queues a method and its data, the following methods taking the rest.
    fn put(&mut self, method: u32, data: &[u32]) {
        self.queue.push((data.len() as u32) << 18 | method);
        self.queue.extend_from_slice(data);
    }

    /// A head without picture, pointer and colour table.
    fn blank(&mut self, head: u8) {
        let at = head as u32 * 0x300;
        self.put(0x474 + at, &[0]);
        self.put(0x480 + at, &[1 << 24 | 1 << 26]);
        self.put(0x48c + at, &[0]);
        self.put(0x448 + at, &[0]);
        self.put(0x45c + at, &[0]);
    }

    /// Applies the queue and waits.
    fn update<R: Regs>(&mut self, c: &Card<R>) -> Result<(), String> {
        let r = &c.r;
        let vram = Vram(r);
        vram.write(self.mem + NOTIFIER, 0);
        vram.flush();
        self.put(0x84, &[1 << 31]);
        self.put(0x80, &[0, 0]);
        let queue = core::mem::take(&mut self.queue);
        kick(r, self.mem + RING, PUT, &mut self.at, &queue).map_err(|e| format!("the core channel {e}"))?;
        let start = r.now_ms();
        loop {
            self.service(c);
            if vram.read(self.mem + NOTIFIER) & 1 != 0 {
                self.service(c);
                return Ok(());
            }
            if r.now_ms().saturating_sub(start) > WAIT_MS {
                return Err(format!("the display engine does not finish (core {:#x}, {:#x})", r.rd(CONTROL), r.rd(0x61_00ac)));
            }
            r.delay_us(200);
        }
    }

    /// Turns a head and its output off, but for the heads in `rest`.
    pub fn off<R: Regs>(&mut self, c: &Card<R>, s: &Setup, rest: u8) -> Result<(), String> {
        let head = s.head;
        self.put(0x200 + s.sor as u32 * 0x20, &[s.control(rest)]);
        self.blank(head);
        self.update(c)?;
        self.links[head as usize & 3] = None;
        Ok(())
    }

    /// Turns a head on for an output that is ready for it.
    pub fn on<R: Regs>(&mut self, c: &Card<R>, s: &Setup, plane: (u32, u32, u32, u32), fb: &Surface) -> Result<(), String> {
        let t = &s.timing;
        self.links[s.head as usize & 3] = s.dp;
        let at = |method: u32| method + s.head as u32 * 0x300;
        let (h, v) = (axis(&t.h), axis(&t.v));
        let both = |i: usize| v[i] << 16 | h[i];
        let hz = t.clock_khz * 1000;
        self.put(0x200 + s.sor as u32 * 0x20, &[s.control(s.beside | 1 << s.head)]);
        let polarity = (!t.hsync_positive as u32) << 3 | (!t.vsync_positive as u32) << 4;
        let depth = if s.six_bits { 2 } else { 5 };
        self.put(at(0x404), &[1 | polarity | depth << 6, 0x31ec_6000 | (s.head as u32) << 25]);
        self.put(at(0x410), &[0, both(0), both(1), both(2), both(3), 0]);
        self.put(at(0x42c), &[0]);
        self.put(at(0x450), &[hz, 2 << 20, hz]);
        self.put(at(0x494), &[0]);
        self.put(at(0x498), &[1024 << 8]);
        // A six-bit panel gets the missing shades by dithering (2x2, moving).
        self.put(at(0x4a0), &[if s.six_bits { 1 | 2 << 3 } else { 0 }]);
        self.put(at(0x4d0), &[1 | 3 << 8, 1 << 8]);
        self.put(at(0x448), &[1 << 31 | 4 << 24, ((self.mem + LUT) >> 8) as u32]);
        self.put(at(0x45c), &[H_VRAM]);
        self.plane(c, s, plane, fb)
    }

    /// Shows a part of the picture on a head that is on, or about to be.
    pub fn plane<R: Regs>(&mut self, c: &Card<R>, s: &Setup, (x, y, w, h): (u32, u32, u32, u32), fb: &Surface) -> Result<(), String> {
        let pitch = fb.pitch * 4;
        if pitch & 0xff != 0 {
            return Err(format!("lines of {pitch} bytes are not a multiple of 256"));
        }
        let size = |w: u32, h: u32| h << 16 | w;
        let (ow, oh) = scaled(&s.timing, w, h);
        let out = size(ow, oh);
        let at = |method: u32| method + s.head as u32 * 0x300;
        self.put(at(0x460), &[(fb.address >> 8) as u32]);
        self.put(at(0x468), &[size(fb.pitch, fb.height), 1 << 24 | pitch, 0xcf << 8, H_VRAM]);
        self.put(at(0x4b0), &[size(x, y)]);
        self.put(at(0x4b8), &[size(w, h)]);
        self.put(at(0x4c0), &[out, out, out]);
        self.update(c)
    }

    // ------------------------------------------------------------------------
    // What the engine asks for on the way

    /// Looks at the pending events.
    pub fn service<R: Regs>(&mut self, c: &Card<R>) {
        let r = &c.r;
        let stat = r.rd(0x61_0088);
        if stat & 1 != 0 {
            r.wr(0x61_008c, r.rd(0x61_008c));
        }
        if stat & 2 != 0 {
            let errors = r.rd(0x61_009c);
            let details = if c.chip.0 >= 0x132 { 0x61_11f0 } else { 0x61_01f0 };
            for id in (0..21u32).filter(|i| errors & 1 << i != 0) {
                let at = details + id * 12;
                let v = r.rd(at);
                c.note(format!(
                    "channel {id}: method {:#x} refused (reason {}, data {:#x}, code {:#x})",
                    v & 0xffc,
                    v >> 12 & 7,
                    r.rd(at + 4),
                    r.rd(at + 8)
                ));
                r.wr(0x61_009c, 1 << id);
                r.wr(at, 0x9000_0000);
            }
        }
        if stat & 0x10_0000 != 0 {
            let pending = r.rd(0x61_00ac);
            r.wr(0x61_00ac, pending);
            if pending & 7 != 0 {
                self.supervisor(c, pending & 7);
            }
        }
    }

    fn supervisor<R: Regs>(&self, c: &Card<R>, pending: u32) {
        let r = &c.r;
        let changed: Vec<(u8, u32)> = bits(self.heads).map(|h| (h, r.rd(0x61_01d4 + h as u32 * 0x800))).collect();
        let with = |bit: u32| changed.iter().filter(move |m| m.1 & bit != 0).map(|m| m.0);
        let khz = |h: u8| r.rd(ASKED + 0x450 + h as u32 * 0x300) / 1000;
        if pending & 1 != 0 {
            for h in with(0x1000) {
                off_script(c, self.sor_of(r, h, ARMED), h, 1);
            }
        } else if pending & 2 != 0 {
            for h in with(0x1000) {
                off_script(c, self.sor_of(r, h, ARMED), h, 2);
            }
            for h in with(0x1_0000).filter(|&h| khz(h) != 0) {
                if !c.bios.pll(h).is_some_and(|l| pll::set(r, c.chip, &l, h, khz(h))) {
                    c.note(format!("head {h}: no clock setting for {} kHz", khz(h)));
                }
            }
            for h in with(0x1000) {
                let Some((id, proto)) = self.sor_of(r, h, ASKED) else { continue };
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
                if let Some((id, proto)) = self.sor_of(r, h, ASKED) {
                    on_script(c, h, id, proto, 1, khz(h));
                }
            }
        }
        for h in bits(self.heads) {
            r.wr(0x61_01d4 + h as u32 * 0x800, 0);
        }
        r.wr(0x61_01d0, 0x8000_0000);
    }

    /// How a head's pixels are packed on its DisplayPort link.
    fn dp_head<R: Regs>(&self, r: &R, head: u8) {
        let Some(link) = self.links[head as usize & 3] else { return };
        let get = |method: u32| r.rd(ASKED + method + head as u32 * 0x300);
        let depth = if get(0x404) >> 6 & 0xf == 2 { 18 } else { 24 };
        let Some(p) = Packing::new(&link, get(0x450) / 1000, depth, [get(0x414), get(0x41c), get(0x420)]) else { return };
        let to = head as u32 * 0x800;
        r.mask(0x61_6620 + to, 0xffff, p.h);
        r.mask(0x61_6624 + to, 0xff_ffff, p.v);
        r.mask(0x61_6610 + to, 0x0800_003f, 0x0800_0000 | p.mark);
    }
}
