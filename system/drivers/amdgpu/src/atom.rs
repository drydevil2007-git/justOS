//! The programs in the video BIOS. AMD's cards carry small programs ("command
//! tables") that set the clocks and switch the transmitters of the card they
//! are on, in a byte code (ATOM) the driver runs, and tables with what is on
//! the card. The interpreter follows Linux's `atom.c` (MIT).

use alloc::vec;
use alloc::vec::Vec;

/// What the programs reach outside themselves.
pub trait Card {
    /// A register, by its number (32-bit words from the start of the BAR).
    fn read(&mut self, reg: u32) -> u32;
    fn write(&mut self, reg: u32, v: u32);
    fn delay_us(&mut self, us: u32);
    /// Milliseconds since some moment.
    fn now_ms(&mut self) -> u64;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Not an ATOM video BIOS, or a cut one.
    BadBios,
    /// The BIOS has no such program.
    NoTable(u8),
    /// The program at this place does something this interpreter does not
    /// know (its opcode), or reads outside the BIOS.
    BadCode(usize, u8),
    /// A loop that never ends (it waits for hardware that does not answer).
    Stuck(usize),
}

/// How long a program may go around the same loop.
const LOOP_MS: u64 = 5000;
const DEPTH: u32 = 16;

const REG: u8 = 0;
const PS: u8 = 1;
const WS: u8 = 2;
const FB: u8 = 3;
const ID: u8 = 4;
const IMM: u8 = 5;

const MASK: [u32; 8] = [0xffff_ffff, 0xffff, 0xff_ff00, 0xffff_0000, 0xff, 0xff00, 0xff_0000, 0xff00_0000];
const SHIFT: [u32; 8] = [0, 0, 8, 16, 0, 8, 16, 24];
/// The part of the destination, from the source's part and the attribute's
/// two top bits.
const DST: [[u8; 4]; 8] =
    [[0, 0, 0, 0], [1, 2, 3, 0], [1, 2, 3, 0], [1, 2, 3, 0], [4, 5, 6, 7], [4, 5, 6, 7], [4, 5, 6, 7], [4, 5, 6, 7]];
const DEF_DST: [u8; 8] = [0, 0, 1, 2, 0, 1, 2, 3];

/// The BIOS and the state its programs share.
pub struct Atom {
    bios: Vec<u8>,
    commands: usize,
    data: usize,
    iio: Vec<u16>,
    scratch: Vec<u32>,
    data_block: u32,
    reg_block: u32,
    fb_base: u32,
    io_attr: u32,
    io_mode: u32,
    shift: u32,
    divmul: [u32; 2],
    equal: bool,
    above: bool,
}

/// One running program.
struct Run {
    start: usize,
    at: usize,
    ws: Vec<u32>,
    /// Where its parameters start in the caller's.
    ps: usize,
    ps_shift: usize,
    jump: (usize, u64),
}

impl Atom {
    pub(crate) fn bios(&self) -> &[u8] {
        &self.bios
    }

    pub fn new(bios: Vec<u8>) -> Result<Atom, Error> {
        let mut a = Atom {
            bios,
            commands: 0,
            data: 0,
            iio: vec![0; 256],
            scratch: vec![0; 5120],
            data_block: 0,
            reg_block: 0,
            fb_base: 0,
            io_attr: 0,
            io_mode: 0,
            shift: 0,
            divmul: [0; 2],
            equal: false,
            above: false,
        };
        let head = a.u16(0x48).ok_or(Error::BadBios)? as usize;
        if a.u16(0) != Some(0xaa55) || a.bios.get(head + 4..head + 8) != Some(&b"ATOM"[..]) {
            return Err(Error::BadBios);
        }
        a.commands = a.u16(head + 0x1e).ok_or(Error::BadBios)? as usize;
        a.data = a.u16(head + 0x20).ok_or(Error::BadBios)? as usize;
        a.index_iio();
        Ok(a)
    }

    pub fn u8(&self, at: usize) -> Option<u8> {
        self.bios.get(at).copied()
    }

    pub fn u16(&self, at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.bios.get(at..at + 2)?.try_into().ok()?))
    }

    pub fn u32(&self, at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.bios.get(at..at + 4)?.try_into().ok()?))
    }

    /// Data table `index`: where it is and its version.
    pub fn table(&self, index: usize) -> Option<(usize, u8, u8)> {
        let at = self.u16(self.data + 4 + 2 * index)? as usize;
        (at != 0).then_some(())?;
        Some((at, self.u8(at + 2)?, self.u8(at + 3)?))
    }

    /// The version (format, content) of program `index`.
    pub fn command(&self, index: u8) -> Option<(u8, u8)> {
        let at = self.u16(self.commands + 4 + 2 * index as usize)? as usize;
        (at != 0).then_some(())?;
        Some((self.u8(at + 2)?, self.u8(at + 3)?))
    }

    /// The ways of reaching registers indirectly, which the BIOS describes
    /// (data table 23).
    fn index_iio(&mut self) {
        const LEN: [usize; 10] = [1, 2, 3, 3, 3, 3, 4, 4, 4, 3];
        let Some((at, ..)) = self.table(23) else { return };
        let mut p = at + 4;
        while self.u8(p) == Some(1) {
            let Some(id) = self.u8(p + 1) else { return };
            self.iio[id as usize] = (p + 2) as u16;
            p += 2;
            while let Some(op) = self.u8(p).filter(|&o| o != 9) {
                let Some(n) = LEN.get(op as usize) else { return };
                p += n;
            }
            p += 3;
        }
    }

    fn iio_run(&self, c: &mut dyn Card, mode: u32, index: u32, data: u32) -> Option<u32> {
        let mut p = *self.iio.get(mode as usize).filter(|&&b| b != 0)? as usize;
        let mut t = 0xcdcd_cdcdu32;
        loop {
            let op = self.u8(p)?;
            let b = |n: usize| self.u8(p + n).map(u32::from);
            let bits = |n: u32| 0xffff_ffffu32.checked_shr(32 - n.min(32)).unwrap_or(0);
            match op {
                0 => p += 1,
                2 => {
                    t = c.read(self.u16(p + 1)? as u32);
                    p += 3;
                }
                3 => {
                    c.write(self.u16(p + 1)? as u32, t);
                    p += 3;
                }
                4 => {
                    t &= !bits(b(1)?).wrapping_shl(b(2)?);
                    p += 3;
                }
                5 => {
                    t |= bits(b(1)?).wrapping_shl(b(2)?);
                    p += 3;
                }
                6..=8 => {
                    let from = [index, self.io_attr, data][op as usize - 6];
                    let m = bits(b(1)?);
                    t = t & !m.wrapping_shl(b(3)?) | (from.wrapping_shr(b(2)?) & m).wrapping_shl(b(3)?);
                    p += 4;
                }
                9 => return Some(t),
                _ => return None,
            }
        }
    }

    /// Runs program `index` with its parameters, which it may change.
    pub fn run(&mut self, c: &mut dyn Card, index: u8, params: &mut [u32]) -> Result<(), Error> {
        self.data_block = 0;
        self.reg_block = 0;
        self.fb_base = 0;
        self.io_mode = 0;
        self.divmul = [0; 2];
        // Programs may look a little past what they are given.
        let mut ps = params.to_vec();
        ps.resize(params.len() + 64, 0);
        let r = self.exec(c, index, &mut ps, 0, 0);
        params.copy_from_slice(&ps[..params.len()]);
        r
    }

    fn exec(&mut self, c: &mut dyn Card, index: u8, ps: &mut [u32], base: usize, depth: u32) -> Result<(), Error> {
        let start = self.u16(self.commands + 4 + 2 * index as usize).filter(|&b| b != 0).ok_or(Error::NoTable(index))? as usize;
        if depth > DEPTH {
            return Err(Error::Stuck(start));
        }
        let ws = self.u8(start + 4).ok_or(Error::BadBios)? as usize;
        let own = self.u8(start + 5).ok_or(Error::BadBios)? as usize & 0x7f;
        let mut r = Run { start, at: start + 6, ws: vec![0; ws], ps: base, ps_shift: own / 4, jump: (0, 0) };
        loop {
            let at = r.at;
            let op = self.u8(at).ok_or(Error::BadCode(at, 0))?;
            r.at += 1;
            match self.step(c, op, &mut r, ps, depth) {
                Some(Ok(true)) => {}
                Some(Ok(false)) => return Ok(()),
                Some(Err(e)) => return Err(e),
                None => return Err(Error::BadCode(at, op)),
            }
        }
    }

    fn get(&mut self, c: &mut dyn Card, r: &mut Run, ps: &[u32], arg: u8, align: u8) -> Option<(u32, u32)> {
        let whole = match arg {
            REG => {
                let i = self.u16(r.at)? as u32 + self.reg_block;
                r.at += 2;
                match self.io_mode {
                    0 => c.read(i),
                    m if m & 0x80 != 0 => self.iio_run(c, m & 0x7f, i, 0)?,
                    _ => return None,
                }
            }
            ID => {
                let i = self.u16(r.at)? as u32 + self.data_block;
                r.at += 2;
                self.u32(i as usize)?
            }
            IMM => {
                let v = match align {
                    0 => self.u32(r.at)?,
                    1..=3 => self.u16(r.at)? as u32,
                    _ => self.u8(r.at)? as u32,
                };
                r.at += [4, 2, 2, 2, 1, 1, 1, 1][align as usize];
                return Some((v, v));
            }
            _ => {
                let i = self.u8(r.at)?;
                r.at += 1;
                match arg {
                    PS => *ps.get(r.ps + i as usize)?,
                    WS => match i {
                        0x40 => self.divmul[0],
                        0x41 => self.divmul[1],
                        0x42 => self.data_block,
                        0x43 => self.shift,
                        0x44 => 1u32.wrapping_shl(self.shift),
                        0x45 => !1u32.wrapping_shl(self.shift),
                        0x46 => self.fb_base,
                        0x47 => self.io_attr,
                        0x48 => self.reg_block,
                        _ => *r.ws.get(i as usize)?,
                    },
                    FB => self.scratch.get(self.fb_base as usize / 4 + i as usize).copied().unwrap_or(0),
                    // The PLL and memory controller spaces of old chips.
                    _ => return None,
                }
            }
        };
        Some(((whole & MASK[align as usize]) >> SHIFT[align as usize], whole))
    }

    fn put(&mut self, c: &mut dyn Card, r: &mut Run, ps: &mut [u32], arg: u8, align: u8, v: u32, saved: u32) -> Option<()> {
        let m = MASK[align as usize];
        let v = v.wrapping_shl(SHIFT[align as usize]) & m | saved & !m;
        if arg == REG {
            let i = self.u16(r.at)? as u32 + self.reg_block;
            r.at += 2;
            match self.io_mode {
                0 => c.write(i, if i == 0 { v << 2 } else { v }),
                m if m & 0x80 != 0 => {
                    self.iio_run(c, m & 0xff, i, v)?;
                }
                _ => return None,
            }
            return Some(());
        }
        let i = self.u8(r.at)?;
        r.at += 1;
        match arg {
            PS => *ps.get_mut(r.ps + i as usize)? = v,
            WS => match i {
                0x40 => self.divmul[0] = v,
                0x41 => self.divmul[1] = v,
                0x42 => self.data_block = v,
                0x43 => self.shift = v,
                0x44 | 0x45 => {}
                0x46 => self.fb_base = v,
                0x47 => self.io_attr = v,
                0x48 => self.reg_block = v,
                _ => *r.ws.get_mut(i as usize)? = v,
            },
            FB => {
                if let Some(s) = self.scratch.get_mut(self.fb_base as usize / 4 + i as usize) {
                    *s = v;
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// One instruction: `None` for one that makes no sense, `Ok(false)` at
    /// the end of the program.
    fn step(&mut self, c: &mut dyn Card, op: u8, r: &mut Run, ps: &mut [u32], depth: u32) -> Option<Result<bool, Error>> {
        // Most come in six, one for each kind of destination.
        const KINDS: [u8; 6] = [REG, PS, WS, FB, 6, 7];
        let in_six = |first: u8| (first..first + 6).contains(&op).then(|| KINDS[(op - first) as usize]);
        // Arithmetic: destination and source.
        const TWO: [u8; 14] = [1, 7, 13, 31, 37, 43, 49, 60, 74, 103, 109, 115, 92, 0];
        if let Some((first, arg)) = TWO.iter().filter(|&&f| f != 0).find_map(|&f| in_six(f).map(|a| (f, a))) {
            let attr = self.u8(r.at)?;
            r.at += 1;
            let (from, part) = (attr >> 3 & 7, DST[(attr >> 3 & 7) as usize][(attr >> 6) as usize]);
            let place = r.at;
            // A whole register that is only written is not read before.
            let (dst, saved) = if first == 1 && from == 0 {
                r.at += if arg == REG { 2 } else { 1 };
                (0, 0)
            } else {
                self.get(c, r, ps, arg, part)?
            };
            let mask = if first == 92 { self.get(c, r, ps, IMM, from)?.0 } else { 0 };
            let src = self.get(c, r, ps, attr & 7, from)?.0;
            let cut = |v: u32| (v & MASK[part as usize]) >> SHIFT[part as usize];
            let out = match first {
                1 => src,
                7 => dst & src,
                13 => dst | src,
                31 => {
                    self.divmul[0] = dst.wrapping_mul(src);
                    return Some(Ok(true));
                }
                37 => {
                    self.divmul = if src != 0 { [dst / src, dst % src] } else { [0; 2] };
                    return Some(Ok(true));
                }
                43 => dst.wrapping_add(src),
                49 => dst.wrapping_sub(src),
                60 => {
                    self.equal = dst == src;
                    self.above = dst > src;
                    return Some(Ok(true));
                }
                74 => {
                    self.equal = dst & src == 0;
                    return Some(Ok(true));
                }
                103 => dst ^ src,
                109 => cut(saved.checked_shl(src & 0xff).unwrap_or(0)),
                115 => cut(saved.checked_shr(src & 0xff).unwrap_or(0)),
                _ => dst & mask | src,
            };
            let next = core::mem::replace(&mut r.at, place);
            self.put(c, r, ps, arg, part, out, saved)?;
            r.at = next;
            return Some(Ok(true));
        }
        // One operand: shift left, shift right, clear.
        if let Some((first, arg)) = [19, 25, 84].iter().find_map(|&f| in_six(f).map(|a| (f, a))) {
            let from = self.u8(r.at)? >> 3 & 7;
            r.at += 1;
            let part = DST[from as usize][DEF_DST[from as usize] as usize];
            let place = r.at;
            let (dst, saved) = self.get(c, r, ps, arg, part)?;
            let out = if first == 84 {
                0
            } else {
                let by = self.u8(r.at)? as u32;
                r.at += 1;
                if first == 19 { dst.checked_shl(by) } else { dst.checked_shr(by) }.unwrap_or(0)
            };
            let next = core::mem::replace(&mut r.at, place);
            self.put(c, r, ps, arg, part, out, saved)?;
            r.at = next;
            return Some(Ok(true));
        }
        match op {
            // Which way registers are reached.
            55 => {
                let port = self.u16(r.at)? as u32;
                r.at += 2;
                self.io_mode = if port == 0 { 0 } else { 0x80 | port };
            }
            // The base of registers.
            58 => {
                self.reg_block = self.u16(r.at)? as u32;
                r.at += 2;
            }
            59 => {
                let attr = self.u8(r.at)?;
                r.at += 1;
                self.fb_base = self.get(c, r, ps, attr & 7, attr >> 3 & 7)?.0;
            }
            66 => {
                let attr = self.u8(r.at)?;
                r.at += 1;
                let v = self.get(c, r, ps, attr & 7, attr >> 3 & 7)?.0;
                loop {
                    if self.u16(r.at)? == 0x5a5a {
                        r.at += 2;
                        break;
                    }
                    if self.u8(r.at)? != 0x63 {
                        return None;
                    }
                    r.at += 1;
                    let case = self.get(c, r, ps, IMM, attr >> 3 & 7)?.0;
                    let to = self.u16(r.at)? as usize;
                    r.at += 2;
                    if case == v {
                        r.at = r.start + to;
                        break;
                    }
                }
            }
            67..=73 => {
                let to = r.start + self.u16(r.at)? as usize;
                r.at += 2;
                let go = match op {
                    67 => true,
                    68 => self.equal,
                    69 => !(self.above || self.equal),
                    70 => self.above,
                    71 => !self.above,
                    72 => self.above || self.equal,
                    _ => !self.equal,
                };
                if go {
                    let now = c.now_ms();
                    if r.jump.0 != to {
                        r.jump = (to, now);
                    } else if now.saturating_sub(r.jump.1) > LOOP_MS {
                        return Some(Err(Error::Stuck(to)));
                    }
                    r.at = to;
                }
            }
            80 | 81 => {
                let n = self.u8(r.at)? as u32;
                r.at += 1;
                c.delay_us(if op == 80 { n * 1000 } else { n });
            }
            82 => {
                let index = self.u8(r.at)?;
                r.at += 1;
                match self.exec(c, index, ps, r.ps + r.ps_shift, depth + 1) {
                    Ok(()) | Err(Error::NoTable(_)) => {}
                    Err(e) => return Some(Err(e)),
                }
            }
            90 | 99 => {}
            91 => return Some(Ok(false)),
            // A code for a debug card, and a debug mark.
            98 | 121 => r.at += 1,
            102 => {
                let i = self.u8(r.at)? as usize;
                r.at += 1;
                self.data_block = match i {
                    0 => 0,
                    255 => r.start as u32,
                    _ => self.u16(self.data + 4 + 2 * i)? as u32,
                };
            }
            122 => r.at += 2 + self.u16(r.at)? as usize,
            // 64-bit products and quotients.
            123..=126 => {
                let arg = if op % 2 == 1 { PS } else { WS };
                let attr = self.u8(r.at)?;
                r.at += 1;
                let from = attr >> 3 & 7;
                let dst = self.get(c, r, ps, arg, DST[from as usize][(attr >> 6) as usize])?.0;
                let src = self.get(c, r, ps, attr & 7, from)?.0;
                let v = if op < 125 {
                    dst as u64 * src as u64
                } else {
                    ((self.divmul[1] as u64) << 32 | dst as u64).checked_div(src as u64).unwrap_or(0)
                };
                self.divmul = [v as u32, (v >> 32) as u32];
            }
            _ => return None,
        }
        Some(Ok(true))
    }
}
