//! FLAC: every sample as it was recorded, 4 to 32 bits (given here in 16).

use crate::{Error, Info, Result, Source, Window};
use alloc::vec::Vec;

/// How far a frame is looked for past where one should be.
const SEARCH: u64 = 1 << 20;
/// A jump stops halving the file at this distance and decodes on.
const NEAR: u64 = 64 * 1024;

pub struct Flac {
    rate: u32,
    channels: usize,
    bits: u32,
    /// The size of the blocks, when they are all the same.
    block: u64,
    total: u64,
    /// Where the frames start.
    first: u64,
    /// The next frame.
    at: u64,
    /// The next sample to give.
    want: u64,
    samples: [Vec<i64>; 2],
    /// The channels past the second, decoded and left out.
    other: Vec<i64>,
}

/// The header of a frame.
#[derive(Clone, Copy)]
struct Header {
    /// Its first sample, and how many it has.
    sample: u64,
    size: usize,
    /// 0 to 7: that many channels and one; 8, 9, 10: left and side, side and
    /// right, middle and side.
    channels: u8,
    bits: u32,
}

/// Bits from the file, the most significant first.
struct Bits<'a, S> {
    src: &'a mut Window<S>,
    at: u64,
    cache: u64,
    have: u32,
    crc8: u8,
    crc16: u16,
}

impl<S: Source> Bits<'_, S> {
    /// One more byte in the cache (never one that is not needed yet: the
    /// checksums are of the bytes read).
    #[inline]
    fn fill(&mut self) -> Option<()> {
        let b = self.src.byte(self.at)?;
        self.at += 1;
        self.cache = self.cache << 8 | b as u64;
        self.have += 8;
        self.crc8 = (0..8).fold(self.crc8 ^ b, |c, _| c << 1 ^ if c & 0x80 != 0 { 0x07 } else { 0 });
        self.crc16 = self.crc16 << 8 ^ CRC16[(self.crc16 >> 8) as usize ^ b as usize];
        Some(())
    }

    /// `n` bits, 32 at most.
    #[inline]
    fn get(&mut self, n: u32) -> Option<u32> {
        while self.have < n {
            self.fill()?;
        }
        self.have -= n;
        Some((self.cache >> self.have & ((1 << n) - 1)) as u32)
    }

    /// `n` bits (33 at most) with a sign.
    fn signed(&mut self, n: u32) -> Option<i64> {
        let v = if n > 32 { (self.get(n - 32)? as u64) << 32 | self.get(32)? as u64 } else { self.get(n)? as u64 };
        Some(((v << (64 - n)) as i64) >> (64 - n))
    }

    /// Zeros up to the next one.
    #[inline]
    fn unary(&mut self) -> Option<u32> {
        let mut n = 0;
        loop {
            let left = self.cache & ((1 << self.have) - 1);
            if left != 0 {
                let zeros = self.have - (64 - left.leading_zeros());
                self.have -= zeros + 1;
                return Some(n + zeros);
            }
            n += self.have;
            self.have = 0;
            self.fill()?;
        }
    }
}

const CRC16: [u16; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut k = 0;
        while k < 8 {
            c = c << 1 ^ if c & 0x8000 != 0 { 0x8005 } else { 0 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

impl Flac {
    pub fn open<S: Source>(src: &mut Window<S>, start: u64, info: &mut Info) -> Result<Flac> {
        let mut at = start + 4;
        let mut stream = None;
        loop {
            let mut h = [0u8; 4];
            if src.read(at, &mut h) < 4 {
                return Err(Error::Damaged);
            }
            let len = u32::from_be_bytes([0, h[1], h[2], h[3]]);
            match h[0] & 0x7F {
                0 if len >= 34 => stream = src.take(at + 4, 34),
                4 if len <= 1 << 20 => {
                    if let Some(c) = src.take(at + 4, len as usize) {
                        crate::tags::vorbis(&c, &mut info.tags);
                    }
                }
                _ => {}
            }
            at += 4 + len as u64;
            if h[0] & 0x80 != 0 {
                break;
            }
        }
        let s = stream.ok_or(Error::Damaged)?;
        let (min, max) = (u16::from_be_bytes([s[0], s[1]]), u16::from_be_bytes([s[2], s[3]]));
        let v = u64::from_be_bytes([s[10], s[11], s[12], s[13], s[14], s[15], s[16], s[17]]);
        let (rate, channels, bits) = ((v >> 44) as u32, (v >> 41 & 7) as usize + 1, (v >> 36 & 31) as u32 + 1);
        if rate == 0 || bits < 4 {
            return Err(Error::Damaged);
        }
        let mut f = Flac {
            rate,
            channels,
            bits,
            block: if min == max { max as u64 } else { 0 },
            total: v & 0xF_FFFF_FFFF,
            first: at,
            at,
            want: 0,
            samples: [Vec::new(), Vec::new()],
            other: Vec::new(),
        };
        if f.total == 0 {
            f.total = f.last_sample(src);
        }
        (info.rate, info.channels, info.frames) = (rate, channels as u32, f.total);
        Ok(f)
    }

    /// The length of a stream that does not say it: from its last frame.
    fn last_sample<S: Source>(&self, src: &mut Window<S>) -> u64 {
        let mut back = NEAR;
        loop {
            let mut at = src.size().saturating_sub(back).max(self.first);
            let whole = at == self.first;
            let mut end = 0;
            while let Some((from, h, _)) = self.find(src, at) {
                end = h.sample + h.size as u64;
                at = from + 1;
            }
            if end != 0 || whole || back > SEARCH {
                return end;
            }
            back *= 4;
        }
    }

    /// The header of the frame at `at`, if there is one, and where its
    /// first channel starts.
    fn header<S: Source>(&self, src: &mut Window<S>, at: u64) -> Option<(Header, u64)> {
        if src.byte(at)? != 0xFF || src.byte(at + 1)? & 0xFE != 0xF8 {
            return None;
        }
        let mut b = Bits { src, at, cache: 0, have: 0, crc8: 0, crc16: 0 };
        let by_sample = b.get(16)? & 1 != 0;
        let (size, rate) = (b.get(4)?, b.get(4)?);
        let (channels, bits) = (b.get(4)? as u8, b.get(3)?);
        b.get(1)?;
        // The number is written as UTF-8 does (up to 36 bits).
        let lead = b.get(8)? as u8;
        let more = match lead.leading_ones() {
            0 => 0,
            n @ 2..=7 => n - 1,
            _ => return None,
        };
        let mut number = if more == 0 { lead as u64 } else { lead as u64 & ((1 << (6 - more.min(6))) - 1) };
        for _ in 0..more {
            let c = b.get(8)?;
            if c >> 6 != 2 {
                return None;
            }
            number = number << 6 | (c & 0x3F) as u64;
        }
        let size = match size {
            1 => 192,
            2..=5 => 576 << (size - 2),
            6 => b.get(8)? + 1,
            7 => b.get(16)? + 1,
            8..=15 => 256 << (size - 8),
            _ => return None,
        };
        let rate = match rate {
            0 => self.rate,
            1 => 88_200,
            2 => 176_400,
            3 => 192_000,
            4 => 8_000,
            5 => 16_000,
            6 => 22_050,
            7 => 24_000,
            8 => 32_000,
            9 => 44_100,
            10 => 48_000,
            11 => 96_000,
            12 => b.get(8)? * 1000,
            13 => b.get(16)?,
            14 => b.get(16)? * 10,
            _ => return None,
        };
        let bits = match bits {
            0 => self.bits,
            1 => 8,
            2 => 12,
            4 => 16,
            5 => 20,
            6 => 24,
            7 => 32,
            _ => return None,
        };
        b.get(8)?;
        let count = if channels < 8 { channels as usize + 1 } else { 2 };
        // The checksum of all of it, itself included, is zero.
        if b.crc8 != 0 || rate != self.rate || bits != self.bits || count != self.channels || channels > 10 {
            return None;
        }
        let sample = if by_sample { number } else { number * if self.block != 0 { self.block } else { size as u64 } };
        Some((Header { sample, size: size as usize, channels, bits }, b.at))
    }

    /// The first frame from `from` on.
    fn find<S: Source>(&self, src: &mut Window<S>, from: u64) -> Option<(u64, Header, u64)> {
        (from..src.size().min(from + SEARCH)).find_map(|at| self.header(src, at).map(|(h, body)| (at, h, body)))
    }

    /// Decodes the frame at `at` into `samples`; returns its header and
    /// where the next is. None: it is damaged.
    fn frame<S: Source>(&mut self, src: &mut Window<S>, at: u64, h: &Header, body: u64) -> Option<u64> {
        let mut b = Bits { src, at, cache: 0, have: 0, crc8: 0, crc16: 0 };
        while b.at < body {
            b.get(8)?;
        }
        for c in 0..self.channels {
            let bits = h.bits + matches!((h.channels, c), (8 | 10, 1) | (9, 0)) as u32;
            let out = if c < 2 { &mut self.samples[c] } else { &mut self.other };
            subframe(&mut b, bits, h.size, out)?;
        }
        b.have -= b.have % 8;
        b.get(16)?;
        if b.crc16 != 0 {
            return None;
        }
        let [l, r] = &mut self.samples;
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            let (a, s) = (*l, *r);
            match h.channels {
                8 => *r = a.wrapping_sub(s),
                9 => *l = a.wrapping_add(s),
                10 => {
                    let m = a << 1 | s & 1;
                    (*l, *r) = (m.wrapping_add(s) >> 1, m.wrapping_sub(s) >> 1);
                }
                _ => {}
            }
        }
        Some(b.at)
    }

    pub fn next<S: Source>(&mut self, src: &mut Window<S>, out: &mut Vec<[i16; 2]>) -> bool {
        let end = if self.total != 0 { self.total } else { u64::MAX };
        while self.want < end {
            let Some((at, h, body)) = self.find(src, self.at) else { break };
            let good = self.frame(src, at, &h, body);
            // Past a damaged frame (which sounds as silence), the next good
            // header.
            self.at = good.unwrap_or(at + 1);
            let last = h.sample + h.size as u64;
            if last <= self.want {
                continue;
            }
            let from = self.want.saturating_sub(h.sample) as usize;
            let n = (end - self.want).min((h.size - from) as u64) as usize;
            if good.is_none() {
                out.resize(out.len() + n, [0; 2]);
            } else {
                let to16 = |v: i64| (if h.bits > 16 { v >> (h.bits - 16) } else { v << (16 - h.bits) }) as i16;
                let l = &self.samples[0][from..from + n];
                let r = &self.samples[if self.channels > 1 { 1 } else { 0 }][from..from + n];
                out.extend(l.iter().zip(r).map(|(&l, &r)| [to16(l), to16(r)]));
            }
            self.want = h.sample.max(self.want) + n as u64;
            return true;
        }
        self.want = end;
        false
    }

    pub fn seek<S: Source>(&mut self, src: &mut Window<S>, sample: u64) {
        self.want = if self.total != 0 { sample.min(self.total) } else { sample };
        // Halves the file until the place is near enough.
        let (mut low, mut high) = (self.first, src.size());
        while high.saturating_sub(low) > NEAR {
            let mid = low + (high - low) / 2;
            match self.find(src, mid) {
                Some((at, h, _)) if h.sample <= self.want => {
                    if at >= high {
                        break;
                    }
                    low = at;
                }
                _ => high = mid,
            }
        }
        self.at = low;
    }
}

/// One channel of a frame: `size` samples of `bits`.
fn subframe<S: Source>(b: &mut Bits<'_, S>, bits: u32, size: usize, out: &mut Vec<i64>) -> Option<()> {
    out.clear();
    if b.get(1)? != 0 {
        return None;
    }
    let kind = b.get(6)?;
    // Low bits that are always zero.
    let wasted = if b.get(1)? != 0 { b.unary()? + 1 } else { 0 };
    let bits = bits.checked_sub(wasted).filter(|&b| b != 0)?;
    match kind {
        0 => {
            let v = b.signed(bits)?;
            out.resize(size, v);
        }
        1 => {
            for _ in 0..size {
                out.push(b.signed(bits)?);
            }
        }
        8..=12 => {
            const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            let order = kind as usize - 8;
            warm_up(b, bits, order, size, out)?;
            residual(b, order, size, out)?;
            predict(out, FIXED[order], 0);
        }
        32..=63 => {
            let order = kind as usize - 31;
            warm_up(b, bits, order, size, out)?;
            let precision = b.get(4)? + 1;
            let shift = b.signed(5)?;
            if precision == 16 || shift < 0 {
                return None;
            }
            let mut coefs = [0i64; 32];
            for c in &mut coefs[..order] {
                *c = b.signed(precision)?;
            }
            residual(b, order, size, out)?;
            predict(out, &coefs[..order], shift as u32);
        }
        _ => return None,
    }
    if wasted != 0 {
        out.iter_mut().for_each(|v| *v <<= wasted);
    }
    Some(())
}

/// The first samples, as they are.
fn warm_up<S: Source>(b: &mut Bits<'_, S>, bits: u32, order: usize, size: usize, out: &mut Vec<i64>) -> Option<()> {
    if order > size {
        return None;
    }
    for _ in 0..order {
        out.push(b.signed(bits)?);
    }
    Some(())
}

/// What the prediction misses, for the samples after the first `order`.
fn residual<S: Source>(b: &mut Bits<'_, S>, order: usize, size: usize, out: &mut Vec<i64>) -> Option<()> {
    let width = match b.get(2)? {
        0 => 4,
        1 => 5,
        _ => return None,
    };
    let parts = b.get(4)?;
    let each = size >> parts;
    if each << parts != size || each < order {
        return None;
    }
    for p in 0..1usize << parts {
        let n = if p == 0 { each - order } else { each };
        let rice = b.get(width)?;
        if rice == (1 << width) - 1 {
            // As they are.
            let raw = b.get(5)?;
            for _ in 0..n {
                out.push(if raw == 0 { 0 } else { b.signed(raw)? });
            }
        } else {
            for _ in 0..n {
                let v = (b.unary()? as u64) << rice | b.get(rice)? as u64;
                out.push((v >> 1) as i64 ^ -((v & 1) as i64));
            }
        }
    }
    Some(())
}

/// Adds to each sample what the ones before it (the nearest first, by
/// `coefs`) foretell.
fn predict(out: &mut [i64], coefs: &[i64], shift: u32) {
    for i in coefs.len()..out.len() {
        let sum = coefs.iter().zip(out[..i].iter().rev()).fold(0i64, |s, (&c, &v)| s.wrapping_add(c.wrapping_mul(v)));
        out[i] = out[i].wrapping_add(sum >> shift);
    }
}
