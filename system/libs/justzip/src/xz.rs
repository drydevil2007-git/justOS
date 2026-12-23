//! xz (the .xz container, https://tukaani.org/xz/xz-file-format.txt) with
//! its LZMA2 filter.
//!
//! Only the LZMA2 filter is read: it is what `xz` writes by default and
//! what Debian's `Packages.xz` uses. Blocks with other
//! filters (BCJ, delta) are refused. CRC32 and CRC64 checks are verified;
//! SHA-256 ones are skipped.

use alloc::vec;
use alloc::vec::Vec;

const MAGIC: &[u8] = b"\xfd7zXZ\0";

/// The xz data, all its streams one after another, unpacked; `None` if it
/// is not xz, uses what is not read here, or is damaged.
pub fn unxz(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        at = stream(data, at, &mut out)?;
        // Stream padding: zeros, four at a time.
        while at + 4 <= data.len() && data[at..at + 4] == [0; 4] {
            at += 4;
        }
        if at >= data.len() {
            return Some(out);
        }
        if !data[at..].starts_with(MAGIC) {
            return None;
        }
    }
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn varint(data: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for i in 0..9 {
        let b = *data.get(*at)?;
        *at += 1;
        v |= ((b & 0x7f) as u64) << (7 * i);
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// One stream from `at`, appended to `out`; where it ends.
fn stream(data: &[u8], mut at: usize, out: &mut Vec<u8>) -> Option<usize> {
    let head = data.get(at..at + 12)?;
    if &head[..6] != MAGIC || head[6] != 0 || crate::crc32(&head[6..8]) != le32(&head[8..12]) {
        return None;
    }
    let check = head[7] & 0x0f;
    let check_len = match check {
        0 => 0,
        1..=3 => 4,
        4..=6 => 8,
        7..=9 => 16,
        10..=12 => 32,
        _ => 64,
    };
    at += 12;
    loop {
        let size = *data.get(at)?;
        if size == 0 {
            break; // the index
        }
        let hlen = (size as usize + 1) * 4;
        let h = data.get(at..at + hlen)?;
        if crate::crc32(&h[..hlen - 4]) != le32(&h[hlen - 4..]) {
            return None;
        }
        let flags = h[1];
        let mut p = 2;
        let packed = if flags & 0x40 != 0 { Some(varint(h, &mut p)?) } else { None };
        if flags & 0x80 != 0 {
            varint(h, &mut p)?;
        }
        if flags & 0x03 != 0 {
            return None; // more than one filter: BCJ or delta before LZMA2
        }
        let id = varint(h, &mut p)?;
        let props = varint(h, &mut p)?;
        if id != 0x21 || props != 1 {
            return None;
        }
        at += hlen;
        let start = out.len();
        let used = lzma2(data.get(at..)?, out)?;
        if packed.is_some_and(|n| n != used as u64) {
            return None;
        }
        at += used;
        at = (at + 3) & !3;
        let sum = data.get(at..at + check_len)?;
        let body = &out[start..];
        match check {
            1 if crate::crc32(body).to_le_bytes() != sum[..4] => return None,
            4 if crc64(body).to_le_bytes() != sum[..8] => return None,
            _ => {}
        }
        at += check_len;
    }
    // The index: records, padding, CRC32; then the footer.
    let index = at;
    at += 1;
    let n = varint(data, &mut at)?;
    for _ in 0..n {
        varint(data, &mut at)?;
        varint(data, &mut at)?;
    }
    at = (at + 3) & !3;
    if crate::crc32(data.get(index..at)?) != le32(data.get(at..at + 4)?) {
        return None;
    }
    at += 4;
    let foot = data.get(at..at + 12)?;
    if &foot[10..12] != b"YZ" {
        return None;
    }
    Some(at + 12)
}

fn crc64(data: &[u8]) -> u64 {
    const POLY: u64 = 0xC96C_5795_D787_0F42;
    let mut table = [0u64; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u64;
        for _ in 0..8 {
            c = if c & 1 != 0 { POLY ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut crc = !0u64;
    for &b in data {
        crc = table[((crc ^ b as u64) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

/// The range decoder of one LZMA chunk.
struct Range<'a> {
    data: &'a [u8],
    at: usize,
    range: u32,
    code: u32,
}

impl<'a> Range<'a> {
    fn new(data: &'a [u8]) -> Option<Range<'a>> {
        if data.len() < 5 || data[0] != 0 {
            return None;
        }
        let code = u32::from_be_bytes([data[1], data[2], data[3], data[4]]);
        Some(Range { data, at: 5, range: !0, code })
    }

    fn normalize(&mut self) -> Option<()> {
        if self.range < 1 << 24 {
            self.range <<= 8;
            self.code = self.code << 8 | *self.data.get(self.at)? as u32;
            self.at += 1;
        }
        Some(())
    }

    fn bit(&mut self, p: &mut u16) -> Option<u32> {
        let bound = (self.range >> 11) * *p as u32;
        let b = if self.code < bound {
            self.range = bound;
            *p += (2048 - *p) >> 5;
            0
        } else {
            self.range -= bound;
            self.code -= bound;
            *p -= *p >> 5;
            1
        };
        self.normalize()?;
        Some(b)
    }

    fn tree(&mut self, probs: &mut [u16], bits: u32) -> Option<u32> {
        let mut m = 1;
        for _ in 0..bits {
            m = m << 1 | self.bit(&mut probs[m as usize])?;
        }
        Some(m - (1 << bits))
    }

    fn reverse(&mut self, probs: &mut [u16], bits: u32) -> Option<u32> {
        let mut m = 1;
        let mut sym = 0;
        for i in 0..bits {
            let b = self.bit(&mut probs[m as usize])?;
            m = m << 1 | b;
            sym |= b << i;
        }
        Some(sym)
    }

    fn direct(&mut self, bits: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..bits {
            self.range >>= 1;
            let b = if self.code >= self.range {
                self.code -= self.range;
                1
            } else {
                0
            };
            v = v << 1 | b;
            self.normalize()?;
        }
        Some(v)
    }
}

const PROB: u16 = 1024;

struct Len {
    choice: u16,
    choice2: u16,
    low: [[u16; 8]; 16],
    mid: [[u16; 8]; 16],
    high: [u16; 256],
}

impl Len {
    fn new() -> Len {
        Len { choice: PROB, choice2: PROB, low: [[PROB; 8]; 16], mid: [[PROB; 8]; 16], high: [PROB; 256] }
    }

    fn decode(&mut self, rc: &mut Range<'_>, pos_state: usize) -> Option<usize> {
        Some(if rc.bit(&mut self.choice)? == 0 {
            2 + rc.tree(&mut self.low[pos_state], 3)? as usize
        } else if rc.bit(&mut self.choice2)? == 0 {
            10 + rc.tree(&mut self.mid[pos_state], 3)? as usize
        } else {
            18 + rc.tree(&mut self.high, 8)? as usize
        })
    }
}

/// LZMA's state between chunks of one LZMA2 block.
struct Lzma {
    lc: u32,
    lp: u32,
    pb: u32,
    state: usize,
    reps: [usize; 4],
    is_match: [u16; 192],
    is_rep: [u16; 12],
    is_rep0: [u16; 12],
    is_rep1: [u16; 12],
    is_rep2: [u16; 12],
    is_rep0_long: [u16; 192],
    literal: Vec<u16>,
    dist_slot: [[u16; 64]; 4],
    dist_special: [u16; 115], // one more at the start: reverse trees count from 1
    align: [u16; 16],
    match_len: Len,
    rep_len: Len,
}

impl Lzma {
    fn new(props: u8) -> Option<Lzma> {
        let mut l = Lzma::blank();
        l.props(props)?;
        Some(l)
    }

    fn props(&mut self, props: u8) -> Option<()> {
        if props >= 9 * 5 * 5 {
            return None;
        }
        self.lc = (props % 9) as u32;
        self.lp = (props / 9 % 5) as u32;
        self.pb = (props / 45) as u32;
        if self.lc + self.lp > 4 {
            return None; // LZMA2's limit
        }
        self.reset();
        Some(())
    }

    fn reset(&mut self) {
        let lc = self.lc;
        let lp = self.lp;
        let pb = self.pb;
        *self = Lzma { literal: vec![PROB; 0x300 << (lc + lp)], ..Lzma::blank() };
        self.lc = lc;
        self.lp = lp;
        self.pb = pb;
    }

    fn blank() -> Lzma {
        Lzma {
            lc: 0,
            lp: 0,
            pb: 0,
            state: 0,
            reps: [0; 4],
            is_match: [PROB; 192],
            is_rep: [PROB; 12],
            is_rep0: [PROB; 12],
            is_rep1: [PROB; 12],
            is_rep2: [PROB; 12],
            is_rep0_long: [PROB; 192],
            literal: Vec::new(),
            dist_slot: [[PROB; 64]; 4],
            dist_special: [PROB; 115],
            align: [PROB; 16],
            match_len: Len::new(),
            rep_len: Len::new(),
        }
    }

    /// Decodes one chunk of `size` bytes onto `out`; matches reach back no
    /// further than `dict`, where the dictionary was last reset.
    fn chunk(&mut self, rc: &mut Range<'_>, out: &mut Vec<u8>, dict: usize, size: usize) -> Option<()> {
        let end = out.len() + size;
        let pb_mask = (1usize << self.pb) - 1;
        let lp_mask = (1usize << self.lp) - 1;
        while out.len() < end {
            let pos = out.len();
            let pos_state = pos & pb_mask;
            let s = self.state;
            if rc.bit(&mut self.is_match[s << 4 | pos_state])? == 0 {
                let prev = if pos > dict { out[pos - 1] as usize } else { 0 };
                let base = 0x300 * (((pos & lp_mask) << self.lc) + (prev >> (8 - self.lc)));
                let probs = &mut self.literal[base..base + 0x300];
                let mut sym = 1usize;
                if s >= 7 {
                    let back = self.reps[0] + 1;
                    if back > pos - dict {
                        return None;
                    }
                    let mut matched = out[pos - back] as usize;
                    while sym < 0x100 {
                        let mbit = (matched >> 7) & 1;
                        matched <<= 1;
                        let b = rc.bit(&mut probs[0x100 + (mbit << 8) + sym])? as usize;
                        sym = sym << 1 | b;
                        if mbit != b {
                            break;
                        }
                    }
                }
                while sym < 0x100 {
                    sym = sym << 1 | rc.bit(&mut probs[sym])? as usize;
                }
                out.push(sym as u8);
                self.state = if s < 4 { 0 } else if s < 10 { s - 3 } else { s - 6 };
                continue;
            }
            let len;
            if rc.bit(&mut self.is_rep[s])? == 0 {
                len = self.match_len.decode(rc, pos_state)?;
                self.state = if s < 7 { 7 } else { 10 };
                let dist = self.distance(rc, len)?;
                if dist == 0xFFFF_FFFF {
                    return None; // an end marker: LZMA2 has none
                }
                self.reps = [dist as usize, self.reps[0], self.reps[1], self.reps[2]];
            } else {
                if rc.bit(&mut self.is_rep0[s])? == 0 {
                    if rc.bit(&mut self.is_rep0_long[s << 4 | pos_state])? == 0 {
                        self.state = if s < 7 { 9 } else { 11 };
                        let back = self.reps[0] + 1;
                        if back > pos - dict {
                            return None;
                        }
                        out.push(out[pos - back]);
                        continue;
                    }
                } else {
                    let dist;
                    if rc.bit(&mut self.is_rep1[s])? == 0 {
                        dist = self.reps[1];
                    } else {
                        if rc.bit(&mut self.is_rep2[s])? == 0 {
                            dist = self.reps[2];
                        } else {
                            dist = self.reps[3];
                            self.reps[3] = self.reps[2];
                        }
                        self.reps[2] = self.reps[1];
                    }
                    self.reps[1] = self.reps[0];
                    self.reps[0] = dist;
                }
                len = self.rep_len.decode(rc, pos_state)?;
                self.state = if s < 7 { 8 } else { 11 };
            }
            let back = self.reps[0] + 1;
            if back > pos - dict || pos + len > end {
                return None;
            }
            for i in 0..len {
                out.push(out[pos - back + i]);
            }
        }
        Some(())
    }

    fn distance(&mut self, rc: &mut Range<'_>, len: usize) -> Option<u32> {
        let len_state = (len - 2).min(3);
        let slot = rc.tree(&mut self.dist_slot[len_state], 6)?;
        if slot < 4 {
            return Some(slot);
        }
        let direct = (slot >> 1) - 1;
        let mut dist = (2 | (slot & 1)) << direct;
        if slot < 14 {
            let base = (dist - slot) as usize;
            dist += rc.reverse(&mut self.dist_special[base..], direct)?;
        } else {
            dist = dist.wrapping_add(rc.direct(direct - 4)? << 4);
            dist = dist.wrapping_add(rc.reverse(&mut self.align, 4)?);
        }
        Some(dist)
    }
}

/// One LZMA2 block's chunks onto `out`; how many bytes of `data` they took.
fn lzma2(data: &[u8], out: &mut Vec<u8>) -> Option<usize> {
    let mut at = 0;
    let mut dict = out.len();
    let mut lzma: Option<Lzma> = None;
    let mut first = true;
    loop {
        let c = *data.get(at)?;
        at += 1;
        if c == 0 {
            return Some(at);
        }
        if c == 1 || c == 2 {
            let size = u16::from_be_bytes([*data.get(at)?, *data.get(at + 1)?]) as usize + 1;
            at += 2;
            if c == 1 {
                dict = out.len();
            } else if first {
                return None;
            }
            out.extend_from_slice(data.get(at..at + size)?);
            at += size;
            first = false;
            continue;
        }
        if c < 0x80 {
            return None;
        }
        let size = ((c as usize & 0x1f) << 16 | (*data.get(at)? as usize) << 8 | *data.get(at + 1)? as usize) + 1;
        let packed = u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]) as usize + 1;
        at += 4;
        let reset = (c >> 5) & 3;
        if reset == 3 {
            dict = out.len();
        } else if first {
            return None;
        }
        if reset >= 2 {
            let props = *data.get(at)?;
            at += 1;
            match &mut lzma {
                Some(l) => l.props(props)?,
                None => lzma = Some(Lzma::new(props)?),
            }
        } else if reset == 1 {
            lzma.as_mut()?.reset();
        }
        let l = lzma.as_mut()?;
        let mut rc = Range::new(data.get(at..at + packed)?)?;
        l.chunk(&mut rc, out, dict, size)?;
        at += packed;
        first = false;
    }
}
