//! The board's video BIOS: which connectors it has, how their pins are
//! wired, and the tables that say which init scripts to run around a mode
//! change. Layouts as nouveau (`nvkm/subdev/bios`, MIT licensed) reads them.
//!
//! Every read outside the image gives zero, so a damaged table is an empty
//! table and never a crash.

use alloc::vec::Vec;

const IMAGE_LIMIT: usize = 1 << 20;

/// The image and where its main table (the "BIT") is.
pub struct Bios {
    data: Vec<u8>,
    /// Pointers past the first image count from the 0xe0 image instead.
    image0: usize,
    moved: usize,
    bit: usize,
}

/// One image of the ROM: size, type, whether it is the last.
fn image_at(d: &[u8], base: usize) -> Option<(usize, u8, bool)> {
    let w = |a: usize| d.get(a..a + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    if !matches!(w(base)?, 0xaa55 | 0xbb77 | 0x4e56) {
        return None;
    }
    let pcir = base + w(base + 0x18)?;
    if !matches!(d.get(pcir..pcir + 4)?, b"PCIR" | b"RGIS" | b"NPDS") {
        return None;
    }
    let mut size = w(pcir + 0x10)? * 512;
    let kind = *d.get(pcir + 0x14)?;
    let mut last = d.get(pcir + 0x15)? & 0x80 != 0;
    let npde = (pcir + w(pcir + 0xa)? + 15) & !15;
    if kind != 0x70 && d.get(npde..npde + 4) == Some(b"NPDE") {
        size = w(npde + 8)? * 512;
        last = d.get(npde + 0xa)? & 0x80 != 0;
    }
    (size != 0).then_some((size, kind, last))
}

/// Reads images one after the other until the last, asking only for the
/// words needed (the ROM chip is slow).
pub fn read_images(mut word: impl FnMut(u32) -> u32) -> Vec<u8> {
    let mut d: Vec<u8> = Vec::new();
    let mut base = 0;
    let mut upto = |d: &mut Vec<u8>, end: usize| {
        while d.len() < end.min(IMAGE_LIMIT) {
            let at = d.len() as u32;
            d.extend_from_slice(&word(at).to_le_bytes());
        }
    };
    loop {
        upto(&mut d, base + 0x1000);
        let Some((size, _, last)) = image_at(&d, base) else { break };
        base += size;
        upto(&mut d, base);
        if last || base >= IMAGE_LIMIT {
            break;
        }
    }
    d.truncate(base);
    d
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutKind {
    Analog,
    Tmds,
    Lvds,
    Dp,
}

/// An output of the board (a DCB entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub kind: OutKind,
    /// Which output resources (SOR pads) it can use: a bit mask.
    pub or: u8,
    /// Which halves of the pad: bit 0 A, bit 1 B.
    pub link: u8,
    pub heads: u8,
    pub location: u8,
    pub extdev: u8,
    /// Index in the I2C/AUX table.
    pub i2c: u8,
    /// Index in the connector table.
    pub connector: u8,
    /// For DisplayPort: 0x06, 0x0a, 0x14, 0x1e and how many lanes.
    pub dp_bw: u8,
    pub dp_lanes: u8,
}

impl Output {
    /// How the script tables name this output.
    pub fn hash(&self) -> (u16, u16) {
        let t = match self.kind {
            OutKind::Analog => 0,
            OutKind::Tmds => 2,
            OutKind::Lvds => 3,
            OutKind::Dp => 6,
        };
        let m = (self.heads as u16) << 8 | (self.link as u16) << 6 | self.or as u16;
        ((self.extdev as u16) << 8 | (self.location as u16) << 4 | t, m)
    }
}

/// A connector: its type, and which hotplug line (a mask of HPD0..).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Connector {
    pub kind: u8,
    pub hpd: u8,
}

impl Connector {
    pub fn panel(&self) -> bool {
        matches!(self.kind, 0x40 | 0x41 | 0x47)
    }
}

/// The wires of an I2C table entry, by pad number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wires {
    pub i2c: Option<u8>,
    pub aux: Option<u8>,
    /// The pad the two share, which carries one or the other.
    pub pad: Option<u8>,
}

/// A GPIO table entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gpio {
    pub func: u8,
    pub line: u8,
    /// What direction (bit 1, inverted) and level (bit 0) mean "off", "on".
    pub log: [u8; 2],
    /// The level bit of the power-up state.
    pub defs: bool,
    pub unk0: u8,
    pub unk1: u8,
}

/// A pixel clock generator's limits, in kHz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PllLimits {
    /// Where its registers are; 0 when the table does not say.
    pub reg: u32,
    pub reference: u32,
    pub vco: (u32, u32),
    pub input: (u32, u32),
    pub m: (u32, u32),
    pub n: (u32, u32),
    pub p: (u32, u32),
}

/// The scripts DisplayPort training runs, and the drive levels.
#[derive(Clone, Copy, Debug, Default)]
pub struct DpTable {
    pub version: u8,
    header: usize,
    outp: usize,
    outp_len: usize,
    /// 0 before training, 1 after, 2 with spread spectrum, 3 without, 4 off.
    pub script: [u16; 5],
    lnkcmp: u16,
    pub flags: u8,
}

/// Lane drive settings: post cursor, drive current, pre-emphasis, tx pull-up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drive {
    pub pc: u8,
    pub dc: u8,
    pub pe: u8,
    pub tx: u8,
}

/// Where the init scripts' own tables are.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScriptTables {
    pub scripts: usize,
    pub macros: usize,
    pub conditions: usize,
    pub io_conditions: usize,
    pub io_flags: usize,
    pub xlat: usize,
}

impl Bios {
    pub fn new(data: Vec<u8>) -> Option<Bios> {
        let (image0, _, mut last) = image_at(&data, 0)?;
        let (mut base, mut moved) = (image0, 0);
        while !last {
            let Some((size, kind, end)) = image_at(&data, base) else { break };
            if kind == 0xe0 {
                moved = base;
            }
            base += size;
            last = end;
        }
        let bit = data.windows(6).position(|w| w == b"\xff\xb8BIT\0")?;
        Some(Bios { data, image0, moved, bit })
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn place(&self, a: usize) -> usize {
        if a >= self.image0 && self.moved != 0 {
            a - self.image0 + self.moved
        } else {
            a
        }
    }
    pub fn u8(&self, a: usize) -> u8 {
        self.data.get(self.place(a)).copied().unwrap_or(0)
    }
    pub fn u16(&self, a: usize) -> u16 {
        u16::from_le_bytes([self.u8(a), self.u8(a + 1)])
    }
    pub fn u32(&self, a: usize) -> u32 {
        (self.u16(a + 2) as u32) << 16 | self.u16(a) as u32
    }
    /// A 16-bit pointer; none when it is zero.
    fn ptr(&self, a: usize) -> Option<usize> {
        let p = self.u16(a) as usize;
        (p != 0).then_some(p)
    }

    /// A BIT entry: version, length, offset.
    fn entry(&self, id: u8) -> Option<(u8, usize, usize)> {
        let (size, count) = (self.u8(self.bit + 9) as usize, self.u8(self.bit + 10) as usize);
        (0..count).map(|i| self.bit + 12 + i * size).find(|&e| self.u8(e) == id).map(|e| {
            (self.u8(e + 1), self.u16(e + 2) as usize, self.u16(e + 4) as usize)
        })
    }

    pub fn script_tables(&self) -> Option<ScriptTables> {
        let (_, _, at) = self.entry(b'I')?;
        let p = |o: usize| self.u16(at + o) as usize;
        Some(ScriptTables {
            scripts: p(0),
            macros: p(4),
            conditions: p(6),
            io_conditions: p(8),
            io_flags: p(0xa),
            xlat: p(0x10),
        })
    }

    fn dcb(&self) -> Option<(usize, u8, usize, usize, usize)> {
        let at = self.ptr(0x36)?;
        let version = self.u8(at);
        if !(0x30..0x42).contains(&version) || self.u32(at + 6) != 0x4edc_bdcb {
            return None;
        }
        Some((at, version, self.u8(at + 1) as usize, self.u8(at + 2) as usize, self.u8(at + 3) as usize))
    }

    pub fn dcb_version(&self) -> Option<u8> {
        self.dcb().map(|d| d.1)
    }

    pub fn outputs(&self) -> Vec<Output> {
        let mut out = Vec::new();
        let Some((at, _, header, count, len)) = self.dcb() else { return out };
        for e in (0..count).map(|i| at + header + i * len) {
            let (a, b) = (self.u32(e), self.u32(e + 4));
            if a == 0 || a == u32::MAX || a & 0xf == 0xe {
                break;
            }
            let kind = match a & 0xf {
                0 => OutKind::Analog,
                2 => OutKind::Tmds,
                3 => OutKind::Lvds,
                6 => OutKind::Dp,
                _ => continue,
            };
            let location = (a >> 20 & 3) as u8;
            let dp = kind == OutKind::Dp;
            out.push(Output {
                kind,
                or: (a >> 24 & 0xf) as u8,
                link: if kind == OutKind::Analog { 0 } else { (b >> 4 & 3) as u8 },
                heads: (a >> 8 & 0xf) as u8,
                location,
                extdev: if location != 0 { (b >> 8) as u8 } else { 0 },
                i2c: (a >> 4 & 0xf) as u8,
                connector: (a >> 12 & 0xf) as u8,
                dp_bw: match b >> 21 & 7 {
                    _ if !dp => 0,
                    0 => 0x06,
                    1 => 0x0a,
                    2 => 0x14,
                    _ => 0x1e,
                },
                dp_lanes: match b >> 24 & 0xf {
                    _ if !dp => 0,
                    0xf | 4 => 4,
                    3 | 2 => 2,
                    _ => 1,
                },
            });
        }
        out
    }

    pub fn connector(&self, index: u8) -> Option<Connector> {
        let (at, _, header, _, _) = self.dcb()?;
        if header < 0x16 {
            return None;
        }
        let t = self.ptr(at + 0x14)?;
        let (hdr, count, len) = (self.u8(t + 1) as usize, self.u8(t + 2), self.u8(t + 3) as usize);
        if index >= count || !matches!(self.u8(t), 0x30 | 0x40) {
            return None;
        }
        let e = t + hdr + index as usize * len;
        let b = |i: usize| if i < len { self.u8(e + i) } else { 0 };
        (b(0) != 0xff).then(|| Connector {
            kind: b(0),
            hpd: b(1) >> 4 & 3 | (b(2) & 3) << 2 | (b(3) & 7) << 4,
        })
    }

    fn wires_table(&self) -> Option<(u8, usize, u8, usize)> {
        let (at, ..) = self.dcb()?;
        let t = self.ptr(at + 4)?;
        Some((self.u8(t), t + self.u8(t + 1) as usize, self.u8(t + 2), self.u8(t + 3) as usize))
    }

    pub fn wires(&self, index: u8) -> Wires {
        let Some((version, first, count, len)) = self.wires_table() else { return Wires::default() };
        if index >= count {
            return Wires::default();
        }
        let e = first + index as usize * len;
        if version >= 0x41 {
            let v = self.u32(e);
            let some = |x: u32| (x != 0x1f).then_some(x as u8);
            let aux = some(v >> 5 & 0x1f);
            return Wires { i2c: some(v & 0x1f), aux, pad: aux };
        }
        let line = Some(self.u8(e) & 0xf);
        let shared = self.u8(e + 1) & 1 != 0;
        match self.u8(e + 3) {
            5 => Wires { i2c: line, aux: None, pad: shared.then(|| self.u8(e + 1) >> 1) },
            6 => Wires { i2c: None, aux: line, pad: line.filter(|_| shared) },
            _ => Wires::default(),
        }
    }

    /// The board's primary and secondary I2C bus.
    pub fn default_wires(&self) -> [u8; 2] {
        let from_table = || {
            let (at, ..) = self.dcb()?;
            let t = self.ptr(at + 4)?;
            (self.u8(t) >= 0x30 && self.u8(t + 1) > 4).then(|| self.u8(t + 4))
        };
        let v = from_table().unwrap_or(0x20);
        [v & 0xf, v >> 4]
    }

    pub fn gpios(&self) -> Vec<Gpio> {
        let mut out = Vec::new();
        let Some((at, _, header, _, _)) = self.dcb() else { return out };
        let Some(t) = (header >= 0xc).then(|| self.ptr(at + 0xa)).flatten() else { return out };
        let (version, hdr, count, len) =
            (self.u8(t), self.u8(t + 1) as usize, self.u8(t + 2) as usize, self.u8(t + 3) as usize);
        if !(0x40..=0x41).contains(&version) {
            return out;
        }
        for e in (0..count).map(|i| t + hdr + i * len) {
            let v = self.u32(e);
            let two = |s: u32| (v >> s & 3) as u8;
            let g = if version >= 0x41 {
                let b4 = self.u8(e + 4);
                Gpio {
                    func: (v >> 8) as u8,
                    line: (v & 0x3f) as u8,
                    log: [b4 >> 4 & 3, b4 >> 6 & 3],
                    defs: v & 0x80 != 0,
                    unk0: (v >> 16) as u8,
                    unk1: (v >> 24 & 0x1f) as u8,
                }
            } else {
                Gpio {
                    func: (v >> 8) as u8,
                    line: (v & 0x1f) as u8,
                    log: [two(27), two(29)],
                    defs: v & 0x0100_0000 != 0,
                    unk0: 0,
                    unk1: 0,
                }
            };
            if g.func != 0xff {
                out.push(g);
            }
        }
        out
    }

    /// The init/unit table: the scripts of an output on a head. The three
    /// scripts are "disconnect" ones; `clock_script` gives the others.
    fn ied(&self, kind: u16, mask: u16) -> Option<(usize, usize, usize)> {
        let (version, _, at) = self.entry(b'U')?;
        if version != 1 {
            return None;
        }
        let t = self.ptr(at)?;
        let v = self.u8(t);
        if !(0x20..=0x22).contains(&v) {
            return None;
        }
        let (hdr, len, count, sub) =
            (self.u8(t + 1) as usize, self.u8(t + 2) as usize, self.u8(t + 3) as usize, self.u8(t + 4) as usize);
        for i in 0..count {
            let Some(o) = self.ptr(t + hdr + i * len) else { continue };
            let mut m = self.u16(o + 2);
            if v <= 0x20 {
                m |= 0x00c0;
            }
            if self.u16(o) == kind && m & mask == mask {
                return Some((o, sub, self.u8(o + 5) as usize));
            }
        }
        None
    }

    /// Script `n` (1 detach, 2 before the clock changes) of `out` on `head`.
    pub fn ied_off(&self, out: &Output, head: u8, n: usize) -> Option<usize> {
        let (kind, mask) = ied_name(out, head);
        let (o, hdr, _) = self.ied(kind, mask)?;
        (hdr >= if n == 2 { 0xc } else { 0xa }).then(|| self.ptr(o + 6 + n * 2)).flatten()
    }

    /// The script for a pixel clock: `n` 0 while the clock starts, 1 at the
    /// end. `proto` and `flags` are those of the configuration.
    pub fn ied_on(&self, out: &Output, head: u8, proto: u8, flags: u8, khz: u32, n: usize) -> Option<usize> {
        let (kind, mask) = ied_name(out, head);
        let (o, hdr, count) = self.ied(kind, mask)?;
        let config = (0..count).map(|i| o + hdr + i * 6).find(|&c| {
            (self.u8(c) == 0xff || self.u8(c) == proto) && self.u8(c + 1) == flags
        })?;
        let mut cmp = self.ptr(config + 2 + n * 2)?;
        for _ in 0..64 {
            let limit = self.u16(cmp) as u32;
            if khz / 10 >= limit {
                return self.ptr(cmp + 2);
            }
            cmp += 4;
        }
        None
    }

    /// The card may send several streams on one DisplayPort link.
    pub fn dp_streams(&self) -> bool {
        let Some((1, _, at)) = self.entry(b'd') else { return false };
        self.ptr(at).is_some_and(|t| self.u8(t) >= 0x40 && self.u8(t + 8) & 4 != 0)
    }

    pub fn dp(&self, out: &Output) -> Option<DpTable> {
        let (version, _, at) = self.entry(b'd')?;
        if version != 1 {
            return None;
        }
        let t = self.ptr(at)?;
        let v = self.u8(t);
        if !matches!(v, 0x21 | 0x30 | 0x40..=0x42) {
            return None;
        }
        let (hdr, len, count) = (self.u8(t + 1) as usize, self.u8(t + 2) as usize, self.u8(t + 3) as usize);
        let (kind, mask) = out.hash();
        for i in 0..count {
            let Some(o) = self.ptr(t + hdr + i * len) else { continue };
            if self.u16(o) != kind || self.u16(o + 2) & mask != mask {
                continue;
            }
            let s = |a: usize| self.u16(o + a);
            let (script, lnkcmp) = if v >= 0x40 {
                ([s(5), s(7), s(0xb), s(0xd), s(0xf)], s(9))
            } else {
                ([s(6), s(8), s(0xc), s(0xe), s(0x10)], s(0xa))
            };
            return Some(DpTable { version: v, header: t, outp: o, outp_len: self.u8(t + 4) as usize, script, lnkcmp, flags: self.u8(o + if v >= 0x40 { 4 } else { 5 }) });
        }
        None
    }

    /// The script for a link rate (`bw` in units of 270 MB/s).
    pub fn dp_rate_script(&self, dp: &DpTable, bw: u8) -> Option<usize> {
        let mut p = dp.lnkcmp as usize;
        if p == 0 {
            return None;
        }
        for _ in 0..32 {
            if dp.version < 0x30 {
                if bw as u32 * 2700 >= self.u16(p) as u32 {
                    return self.ptr(p + 2);
                }
                p += 4;
            } else {
                if bw >= self.u8(p) {
                    return self.ptr(p + 1);
                }
                p += 3;
            }
        }
        None
    }

    /// Ampere keeps a rate table in place of the first script.
    pub fn dp_rate_before(&self, dp: &DpTable, bw: u8) -> Option<usize> {
        let mut p = dp.script[0] as usize;
        if p == 0 {
            return None;
        }
        for _ in 0..32 {
            if bw >= self.u8(p) {
                return self.ptr(p + 1);
            }
            p += 3;
        }
        None
    }

    /// The drive levels for a post cursor, voltage swing and pre-emphasis.
    pub fn dp_drive(&self, dp: &DpTable, pc: u8, vs: u8, pe: u8) -> Option<Drive> {
        let vs_row = *[0usize, 4, 7, 9].get(vs as usize)?;
        let mut index = pc as usize * 10 + vs_row + pe as usize;
        let (first, len) = if dp.version >= 0x40 {
            let t = dp.header;
            if dp.outp_len >= 0x12 {
                index += self.u8(dp.outp + 0x11) as usize * if dp.version >= 0x42 { 10 } else { 40 };
            }
            let len = self.u8(t + 6) as usize;
            let count = self.u8(t + 7) as usize * self.u8(t + 5) as usize;
            if index >= count {
                return None;
            }
            (t + self.u8(t + 1) as usize + self.u8(t + 2) as usize * self.u8(t + 3) as usize, len)
        } else {
            let count = self.u8(dp.outp + 4) as usize;
            let len = self.u8(dp.header + 5) as usize;
            if dp.version == 0x21 {
                // Keyed by the levels rather than by position.
                index = (0..count).find(|&i| {
                    let e = dp.outp + dp.outp_len + i * len;
                    self.u8(e) == vs && self.u8(e + 1) == pe
                })?;
            }
            if index >= count {
                return None;
            }
            (dp.outp + dp.outp_len, len)
        };
        let e = first + index * len;
        let b = |i: usize| self.u8(e + i);
        Some(match dp.version {
            0x21 => Drive { pc: 0, dc: b(2), pe: b(3), tx: b(4) },
            0x42 => Drive { pc: 0, dc: b(0), pe: b(1), tx: b(2) },
            _ => Drive { pc: b(0), dc: b(1), pe: b(2), tx: b(3) },
        })
    }

    /// The limits of head `head`'s pixel clock generator.
    pub fn pll(&self, head: u8) -> Option<PllLimits> {
        let (version, len, at) = self.entry(b'C')?;
        if version != 2 || len < 4 {
            return None;
        }
        let t = self.u32(at) as usize;
        let (v, hdr, size, count) =
            (self.u8(t), self.u8(t + 1) as usize, self.u8(t + 2) as usize, self.u8(t + 3) as usize);
        let want = 0x80 + head;
        let e = (0..count).map(|i| t + hdr + i * size).find(|&e| self.u8(e) == want)?;
        let mhz = |a: usize| self.u16(a) as u32 * 1000;
        let b = |a: usize| self.u8(a) as u32;
        let l = match v {
            0x40 => {
                let d = self.ptr(e + 1)?;
                PllLimits {
                    reg: self.u32(e + 3),
                    reference: mhz(e + 9),
                    vco: (mhz(d), mhz(d + 2)),
                    input: (mhz(d + 4), mhz(d + 6)),
                    m: (b(d + 8), b(d + 9)),
                    n: (b(d + 10), b(d + 11)),
                    p: (b(d + 12), b(d + 13)),
                }
            }
            0x50 => PllLimits {
                reg: 0,
                reference: mhz(e + 1),
                vco: (mhz(e + 5), mhz(e + 7)),
                input: (mhz(e + 9), mhz(e + 11)),
                m: (b(e + 13), b(e + 14)),
                n: (b(e + 15), b(e + 16)),
                p: (b(e + 17), b(e + 18)),
            },
            _ => return None,
        };
        // Without one of its own the generator runs from the crystal.
        let l = PllLimits { reference: if l.reference == 0 { 27_000 } else { l.reference }, ..l };
        let sane = |r: (u32, u32)| r.0 <= r.1 && r.1 > 0;
        (sane(l.vco) && sane(l.input) && l.input.0 > 0 && sane(l.m) && sane(l.n) && l.p.0 > 0 && sane(l.p))
            .then_some(l)
    }
}

/// The first link bit an output uses, as 1 or 2.
fn first_link(out: &Output) -> u16 {
    (out.link & out.link.wrapping_neg()) as u16
}

fn ied_name(out: &Output, head: u8) -> (u16, u16) {
    (out.hash().0, 0x100 << head | first_link(out) << 6 | out.or as u16)
}
