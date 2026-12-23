//! MPEG audio Layer III (ISO/IEC 11172-3, 13818-3) in fixed point.
//!
//! A frame has two granules of 576 samples (one, for the low rates). Of
//! each, for each channel: Huffman-coded numbers become spectral lines
//! ([`Granule::lines`], [`requantize`]), joint stereo is undone, the lines of
//! short blocks go in order, the aliasing between subbands is cancelled,
//! each of the 32 subbands goes back in time with an inverse MDCT
//! overlapped with the granule before, and the polyphase filter bank puts
//! the subbands together.
//!
//! Lines and samples are `i32` in 1/2^[`FRAC`] (1.0 is the loudest sample):
//! 16 times full scale fits, and the noise of the arithmetic is far below
//! that of 16 bits. The transforms are done from their definitions: with 18
//! and 32 points it is some millions of products for a second of music.

use super::tables::*;
use super::Header;
use alloc::vec;
use alloc::vec::Vec;

const FRAC: u32 = 26;
/// The largest value kept (a damaged file can ask for more).
const MAX: i64 = 1 << 30;
/// Lines (and samples) of a granule.
const LINES: usize = 576;
/// The scale factors of a granule: of the 22 long bands, then of the 13
/// short ones for each window.
const SHORTS: usize = 22;
const FACTORS: usize = SHORTS + 13 * 3;
/// An intensity position that means "not intensity stereo".
const ILLEGAL: u8 = 255;

/// `sum` of products with coefficients in 1/2^27, back to a value.
#[inline]
fn round(sum: i64) -> i32 {
    ((sum + (1 << 26)) >> 27).clamp(-MAX, MAX) as i32
}

struct Bits<'a> {
    b: &'a [u8],
    /// In bits. Past the end there are zeros.
    at: usize,
}

impl Bits<'_> {
    /// The next 32 bits (25 of them at least are real).
    #[inline]
    fn peek(&self) -> u32 {
        let i = self.at >> 3;
        let w = match self.b.get(i..i + 4) {
            Some(b) => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
            None => (0..4).fold(0, |w, k| w << 8 | self.b.get(i + k).copied().unwrap_or(0) as u32),
        };
        w << (self.at & 7)
    }

    /// Up to 25 bits.
    #[inline]
    fn get(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = self.peek() >> (32 - n);
        self.at += n as usize;
        v
    }
}

/// A Huffman table as a tree: two branches for each node, the number of
/// another node or, negative, the complement of a value.
struct Tree(Vec<[i16; 2]>);

impl Tree {
    /// `codes` as in the tables; the value of each is its place, split in
    /// rows of `width` for the pairs.
    fn new(codes: &[u32], width: usize) -> Tree {
        let mut t = vec![[0i16; 2]];
        for (i, &c) in codes.iter().enumerate() {
            let value = ((i / width) << 4 | i % width) as i16;
            let (code, len) = (c >> 5, c & 31);
            let mut at = 0;
            for bit in (0..len).rev() {
                let side = (code >> bit & 1) as usize;
                if bit == 0 {
                    t[at][side] = !value;
                } else {
                    if t[at][side] == 0 {
                        t[at][side] = t.len() as i16;
                        t.push([0; 2]);
                    }
                    at = t[at][side] as usize;
                }
            }
        }
        Tree(t)
    }

    #[inline]
    fn read(&self, b: &mut Bits<'_>) -> u32 {
        let mut at = 0;
        loop {
            // The longest code has 19 bits.
            let mut w = b.peek();
            for _ in 0..24 {
                let next = self.0[at][(w >> 31) as usize];
                b.at += 1;
                if next <= 0 {
                    return if next == 0 { 0 } else { !next as u32 };
                }
                at = next as usize;
                w <<= 1;
            }
        }
    }
}

/// The side information of a granule for a channel.
#[derive(Clone, Copy, Default)]
struct Granule {
    /// Bits of its scale factors and lines.
    bits: usize,
    big: usize,
    gain: i32,
    compress: usize,
    /// 0 normal, 1 start, 2 short, 3 stop.
    block: u8,
    mixed: bool,
    tables: [usize; 3],
    window_gain: [i32; 3],
    /// Where the first two regions of the big values end.
    regions: [usize; 2],
    pre: bool,
    /// How much a scale factor counts, in quarters of a bit.
    scale: i32,
    quad: bool,
}

/// A stretch of lines with one scale factor.
#[derive(Clone, Copy, Default)]
struct Band {
    from: usize,
    to: usize,
    /// Its place among the scale factors, and the window (3: a long block).
    factor: usize,
    window: usize,
}

/// The bands of a granule, in the order of the file.
struct Bands {
    list: [Band; 48],
    n: usize,
}

impl Bands {
    fn of(g: &Granule, h: &Header) -> Bands {
        let mut b = Bands { list: [Band::default(); 48], n: 0 };
        let long = match (g.block, g.mixed) {
            (2, false) => 0,
            (2, true) if h.lsf => 6,
            (2, true) => 8,
            _ => 22,
        };
        for i in 0..long {
            b.add(LONG[h.row][i] as usize, LONG[h.row][i + 1] as usize, i, 3);
        }
        if g.block == 2 {
            for i in if g.mixed { 3 } else { 0 }..13 {
                let (from, to) = (SHORT[h.row][i] as usize, SHORT[h.row][i + 1] as usize);
                for w in 0..3 {
                    let at = from * 3 + w * (to - from);
                    b.add(at, at + to - from, SHORTS + i * 3 + w, w);
                }
            }
        }
        b
    }

    fn add(&mut self, from: usize, to: usize, factor: usize, window: usize) {
        self.list[self.n] = Band { from, to, factor, window };
        self.n += 1;
    }

    fn iter(&self) -> core::slice::Iter<'_, Band> {
        self.list[..self.n].iter()
    }
}

impl Granule {
    fn read(b: &mut Bits<'_>, h: &Header) -> Granule {
        let mut g = Granule { bits: b.get(12) as usize, big: (b.get(9) as usize * 2).min(LINES), ..Granule::default() };
        g.gain = b.get(8) as i32;
        g.compress = b.get(if h.lsf { 9 } else { 4 }) as usize;
        let long = &LONG[h.row];
        if b.get(1) != 0 {
            g.block = b.get(2) as u8;
            g.mixed = b.get(1) != 0;
            g.tables = [b.get(5) as usize, b.get(5) as usize, 0];
            g.window_gain = [b.get(3) as i32, b.get(3) as i32, b.get(3) as i32];
            let first = if g.block == 2 { SHORT[h.row][3] * 3 } else { long[8] };
            g.regions = [first as usize, LINES];
        } else {
            g.tables = [b.get(5) as usize, b.get(5) as usize, b.get(5) as usize];
            let (r0, r1) = (b.get(4) as usize, b.get(3) as usize);
            g.regions = [long[r0 + 1] as usize, long[(r0 + r1 + 2).min(22)] as usize];
        }
        g.pre = !h.lsf && b.get(1) != 0;
        g.scale = if b.get(1) != 0 { 4 } else { 2 };
        g.quad = b.get(1) != 0;
        g
    }

    /// The scale factors of MPEG-1. `shared`: which groups of bands are the
    /// first granule's, still in `f`.
    fn factors(&self, b: &mut Bits<'_>, shared: u32, f: &mut [u8; FACTORS]) {
        const LEN: [(u32, u32); 16] = [
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (3, 0),
            (1, 1),
            (1, 2),
            (1, 3),
            (2, 1),
            (2, 2),
            (2, 3),
            (3, 1),
            (3, 2),
            (3, 3),
            (4, 2),
            (4, 3),
        ];
        let (a, c) = LEN[self.compress & 15];
        if self.block == 2 {
            let long = if self.mixed { 8 } else { 0 };
            f[..long].iter_mut().for_each(|v| *v = b.get(a) as u8);
            let short = if self.mixed { 3 } else { 0 };
            for i in short * 3..12 * 3 {
                f[SHORTS + i] = b.get(if i < 6 * 3 { a } else { c }) as u8;
            }
            f[SHORTS + 36..].fill(0);
        } else {
            for (group, (from, to, len)) in [(0, 6, a), (6, 11, a), (11, 16, c), (16, 21, c)].into_iter().enumerate() {
                if shared >> (3 - group) & 1 == 0 {
                    f[from..to].iter_mut().for_each(|v| *v = b.get(len) as u8);
                }
            }
            f[21] = 0;
        }
    }

    /// The scale factors of MPEG-2 and 2.5. For the right channel of
    /// intensity stereo they are written in another way and are positions
    /// too, where that channel has nothing: these go in `positions`.
    fn factors_lsf(&mut self, b: &mut Bits<'_>, positions: Option<&mut [u8; FACTORS]>, f: &mut [u8; FACTORS]) {
        /// How many factors each of the four lengths is for: by the kind of
        /// block (long, short, mixed).
        const COUNT: [[[u8; 4]; 3]; 6] = [
            [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
            [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
            [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
            [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
            [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
            [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
        ];
        let c = self.compress;
        let (table, len) = if positions.is_some() {
            match c / 2 {
                c @ 0..180 => (3, [c / 36, c % 36 / 6, c % 6, 0]),
                c @ 180..244 => (4, [(c - 180) >> 4, (c - 180) >> 2 & 3, (c - 180) & 3, 0]),
                c => (5, [(c - 244) / 3, (c - 244) % 3, 0, 0]),
            }
        } else {
            match c {
                0..400 => (0, [(c >> 4) / 5, (c >> 4) % 5, c >> 2 & 3, c & 3]),
                400..500 => (1, [((c - 400) >> 2) / 5, ((c - 400) >> 2) % 5, c & 3, 0]),
                _ => {
                    self.pre = true;
                    (2, [(c - 500) / 3, (c - 500) % 3, 0, 0])
                }
            }
        };
        let kind = if self.block != 2 { 0 } else { 1 + self.mixed as usize };
        let mut order = (0..if kind == 0 { 21 } else { 6 * (kind - 1) }).chain(SHORTS + 9 * kind.saturating_sub(1)..SHORTS + 36);
        f.fill(0);
        let mut none = [0; FACTORS];
        let positions = positions.unwrap_or(&mut none);
        positions.fill(0);
        for (&n, len) in COUNT[table][kind].iter().zip(len) {
            for i in order.by_ref().take(n as usize) {
                f[i] = b.get(len as u32) as u8;
                // The largest number stands for "no position".
                positions[i] = if len != 0 && f[i] as u32 == (1 << len) - 1 { ILLEGAL } else { f[i] };
            }
        }
    }

    /// The lines as numbers: up to `end` (bits) of the main data. Returns
    /// how many there are before the zeros at the end.
    fn lines(&self, b: &mut Bits<'_>, end: usize, trees: &Trees, q: &mut [i32]) -> usize {
        const EXTRA: [u32; 16] = [1, 2, 3, 4, 6, 8, 10, 13, 4, 5, 6, 7, 8, 9, 11, 13];
        q.fill(0);
        let mut i = 0;
        for (r, &table) in self.tables.iter().enumerate() {
            let to = self.regions.get(r).map_or(self.big, |&e| e.min(self.big));
            let extra = if table >= 16 { EXTRA[table - 16] } else { 0 };
            let Some(tree) = trees.pair(table) else {
                i = i.max(to);
                continue;
            };
            while i < to && b.at < end {
                let v = tree.read(b);
                for x in [v >> 4, v & 15] {
                    let mut x = x as i32;
                    if x == 15 && extra != 0 {
                        x += b.get(extra) as i32;
                    }
                    if x != 0 && b.get(1) != 0 {
                        x = -x;
                    }
                    q[i] = x;
                    i += 1;
                }
            }
            i = i.max(to);
        }
        while b.at < end && i + 4 <= LINES {
            let v = if self.quad { !b.get(4) & 15 } else { trees.quad.read(b) };
            for k in 0..4 {
                if v >> (3 - k) & 1 != 0 {
                    q[i + k] = if b.get(1) != 0 { -1 } else { 1 };
                }
            }
            if b.at > end {
                // Not a quadruple: bits left over before the end.
                q[i..i + 4].fill(0);
                break;
            }
            i += 4;
        }
        q.iter().rposition(|&x| x != 0).map_or(0, |l| l + 1)
    }
}

struct Trees {
    /// Tables 1 to 13 (there is no 4), 15, 16 to 23 and 24 to 31.
    pairs: Vec<Tree>,
    quad: Tree,
}

impl Trees {
    fn new() -> Trees {
        let pairs = vec![
            Tree::new(&HUFF_1, 2),
            Tree::new(&HUFF_2, 3),
            Tree::new(&HUFF_3, 3),
            Tree::new(&HUFF_5, 4),
            Tree::new(&HUFF_6, 4),
            Tree::new(&HUFF_7, 6),
            Tree::new(&HUFF_8, 6),
            Tree::new(&HUFF_9, 6),
            Tree::new(&HUFF_10, 8),
            Tree::new(&HUFF_11, 8),
            Tree::new(&HUFF_12, 8),
            Tree::new(&HUFF_13, 16),
            Tree::new(&HUFF_15, 16),
            Tree::new(&HUFF_16, 16),
            Tree::new(&HUFF_24, 16),
        ];
        Trees { pairs, quad: Tree::new(&HUFF_QUAD, 16) }
    }

    fn pair(&self, table: usize) -> Option<&Tree> {
        let i = match table {
            1..=3 => table - 1,
            5..=13 => table - 2,
            15 => 12,
            16..=23 => 13,
            24..=31 => 14,
            _ => return None, // 0: all zeros; 4 and 14 do not exist
        };
        self.pairs.get(i)
    }
}

/// The largest number a line can be: 15 and 13 more bits.
const LARGEST: usize = 15 + 8191;

/// n^(4/3) for each number, as (m, e): m / 2^31 * 2^e, m with the top bit
/// set.
fn powers() -> Vec<(u32, u32)> {
    let mut v = Vec::with_capacity(LARGEST + 1);
    v.push((0, 0));
    for n in 1..=LARGEST as u128 {
        let n4 = n * n * n * n;
        let e = n4.ilog2() / 3;
        // The cube root of n^4 * 2^(3 (31 - e)), 32 bits.
        let cube = n4 << (3 * (31 - e));
        let mut m = 0u128;
        for bit in (0..32).rev() {
            let t = m | 1 << bit;
            if t * t * t <= cube {
                m = t;
            }
        }
        v.push((m as u32, e));
    }
    v
}

/// sign(q) |q|^(4/3) 2^(exp / 4), as a line.
#[inline]
fn requantize(powers: &[(u32, u32)], q: i32, exp: i32) -> i32 {
    let Some(&(m, e)) = powers.get(q.unsigned_abs() as usize) else { return 0 };
    let p = m as u64 * QUARTER[(exp & 3) as usize] as u64;
    let v = match 31 + 30 - FRAC as i32 - e as i32 - (exp >> 2) {
        s if s <= 0 => MAX,
        s if s < 64 => ((p >> (s - 1)) as i64 + 1 >> 1).min(MAX),
        _ => 0,
    };
    (if q < 0 { -v } else { v }) as i32
}

/// What a channel keeps from a granule to the next.
struct Channel {
    /// The second half of the last inverse transforms.
    overlap: Vec<i32>,
    /// The filter bank's memory, and where its newest part starts.
    bank: Vec<i32>,
    at: usize,
    factors: [u8; FACTORS],
}

pub struct Layer3 {
    trees: Trees,
    powers: Vec<(u32, u32)>,
    /// The main data of the last frames: a frame's can begin in them.
    reservoir: Vec<u8>,
    channels: [Channel; 2],
    lines: [Vec<i32>; 2],
    spare: Vec<i32>,
    /// Intensity stereo's position of each band.
    positions: [u8; FACTORS],
}

impl Layer3 {
    pub fn new() -> Layer3 {
        let channel = || Channel { overlap: vec![0; LINES], bank: vec![0; 1024], at: 0, factors: [0; FACTORS] };
        Layer3 {
            trees: Trees::new(),
            powers: powers(),
            reservoir: Vec::new(),
            channels: [channel(), channel()],
            lines: [vec![0; LINES], vec![0; LINES]],
            spare: vec![0; LINES],
            positions: [0; FACTORS],
        }
    }

    /// Forgets the frames before: the next is not theirs.
    pub fn reset(&mut self) {
        self.reservoir.clear();
        for c in &mut self.channels {
            c.overlap.fill(0);
            c.bank.fill(0);
        }
    }

    /// Decodes a frame, header included: its samples at the end of `out`
    /// (silence, if it needs a frame before that is not there).
    pub fn decode(&mut self, h: &Header, frame: &[u8], out: &mut Vec<[i16; 2]>) {
        let from = out.len();
        out.resize(from + h.samples() as usize, [0; 2]);
        let side_at = 4 + if h.crc { 2 } else { 0 };
        let Some(side) = frame.get(side_at..side_at + h.side()) else { return };
        let mut b = Bits { b: side, at: 0 };
        let begin = b.get(if h.lsf { 8 } else { 9 }) as usize;
        b.get(match (h.lsf, h.channels) {
            (false, 1) => 5,
            (false, _) => 3,
            (true, n) => n as u32,
        });
        let mut shared = [0; 2];
        if !h.lsf {
            shared[..h.channels].iter_mut().for_each(|s| *s = b.get(4));
        }
        let granules = if h.lsf { 1 } else { 2 };
        let mut info = [[Granule::default(); 2]; 2];
        for g in &mut info[..granules] {
            g[..h.channels].iter_mut().for_each(|g| *g = Granule::read(&mut b, h));
        }
        // The main data: some at the end of the last frames, then here.
        let mut data = core::mem::take(&mut self.reservoir);
        let old = data.len();
        data.extend_from_slice(&frame[side_at + h.side()..]);
        if begin <= old {
            let mut b = Bits { b: &data[old - begin..], at: 0 };
            for (n, g) in info[..granules].iter_mut().enumerate() {
                let pcm = &mut out[from + n * LINES..from + (n + 1) * LINES];
                self.granule(h, g, &mut b, if n == 1 { shared } else { [0; 2] }, pcm);
            }
        }
        data.drain(..data.len().saturating_sub(511));
        self.reservoir = data;
    }

    fn granule(&mut self, h: &Header, info: &mut [Granule; 2], b: &mut Bits<'_>, shared: [u32; 2], pcm: &mut [[i16; 2]]) {
        let mut used = [0; 2];
        for c in 0..h.channels {
            let g = &mut info[c];
            let end = b.at + g.bits;
            let f = &mut self.channels[c].factors;
            if h.lsf {
                g.factors_lsf(b, (h.intensity && c == 1).then_some(&mut self.positions), f);
            } else {
                g.factors(b, shared[c], f);
                if c == 1 {
                    self.positions = *f;
                }
            }
            let lines = &mut self.lines[c];
            used[c] = g.lines(b, end, &self.trees, lines);
            b.at = end;
            // The numbers as lines.
            for band in Bands::of(g, h).iter().take_while(|b| b.from < used[c]) {
                let f = f[band.factor] as i32;
                let exp = g.gain
                    - 210
                    - match band.window {
                        3 => g.scale * (f + if g.pre { PRETAB[band.factor] } else { 0 }),
                        w => 8 * g.window_gain[w] + g.scale * f,
                    };
                for l in &mut lines[band.from..band.to] {
                    if *l != 0 {
                        *l = requantize(&self.powers, *l, exp);
                    }
                }
            }
        }
        if h.channels == 2 && (h.ms || h.intensity) {
            self.stereo(h, &info[1], &mut used);
        }
        for c in 0..h.channels {
            let g = &info[c];
            if g.block == 2 {
                self.reorder(c, g, h);
                used[c] = LINES;
            }
            let lines = &mut self.lines[c];
            let borders = match (g.block, g.mixed) {
                (2, false) => 0,
                (2, true) => 1,
                _ => 31,
            };
            for sb in (1..=borders).take_while(|sb| (sb - 1) * 18 < used[c]) {
                for (i, &(cs, ca)) in ALIAS.iter().enumerate() {
                    let (u, d) = (lines[sb * 18 - 1 - i] as i64, lines[sb * 18 + i] as i64);
                    lines[sb * 18 - 1 - i] = round(u * cs as i64 - d * ca as i64);
                    lines[sb * 18 + i] = round(d * cs as i64 + u * ca as i64);
                }
            }
            hybrid(g, lines, &mut self.channels[c].overlap);
            self.channels[c].synthesis(lines, pcm, c);
        }
        if h.channels == 1 {
            pcm.iter_mut().for_each(|s| s[1] = s[0]);
        }
    }

    /// Undoes joint stereo: middle and side, and the high bands sent once
    /// with a position between the speakers.
    fn stereo(&mut self, h: &Header, g: &Granule, used: &mut [usize; 2]) {
        let [left, right] = &mut self.lines;
        let ms = |l: &mut [i32], r: &mut [i32]| {
            for (l, r) in l.iter_mut().zip(r) {
                let (m, s) = (*l as i64, *r as i64);
                *l = round((m + s) * SQRT_HALF as i64);
                *r = round((m - s) * SQRT_HALF as i64);
            }
        };
        let top = used[0].max(used[1]);
        *used = [top; 2];
        if !h.intensity {
            ms(&mut left[..top], &mut right[..top]);
            return;
        }
        let bands = Bands::of(g, h);
        // From the top: intensity until the right channel has something (in
        // the same window, for short blocks).
        let mut found = [false; 3];
        for band in bands.iter().rev() {
            let (l, r) = (&mut left[band.from..band.to], &mut right[band.from..band.to]);
            let mut bound = match band.window {
                3 => found.iter().any(|&f| f),
                w => found[w],
            };
            if !bound && r.iter().any(|&v| v != 0) {
                bound = true;
                match band.window {
                    3 => found = [true; 3],
                    w => found[w] = true,
                }
            }
            // The last band has no position of its own: the one before's.
            let position = self.positions[match (band.factor, band.window) {
                (21, 3) => 20,
                (f, 0..3) if f >= SHORTS + 36 => f - 3,
                (f, _) => f,
            }];
            let shares = match position {
                _ if bound => None,
                p if h.lsf && p != ILLEGAL => {
                    let q = (p as i32 + 1 >> 1) << (g.compress & 1);
                    // 2^(-q / 4), in 1/2^27.
                    let less = (QUARTER[(-q & 3) as usize] as i64 >> 3) >> -(-q >> 2);
                    Some(if p & 1 != 0 { (less, 1 << 27) } else { (1 << 27, less) })
                }
                p if !h.lsf && p < 7 => Some((INTENSITY[p as usize] as i64, (1 << 27) - INTENSITY[p as usize] as i64)),
                _ => None,
            };
            match shares {
                Some((a, b)) => {
                    for (l, r) in l.iter_mut().zip(r) {
                        let v = *l as i64;
                        (*l, *r) = (round(v * a), round(v * b));
                    }
                }
                None if h.ms => ms(l, r),
                None => {}
            }
        }
    }

    /// The lines of short blocks come window by window in each band: they
    /// go one for each window in turn.
    fn reorder(&mut self, c: usize, g: &Granule, h: &Header) {
        let lines = &mut self.lines[c];
        self.spare.copy_from_slice(lines);
        for band in Bands::of(g, h).iter().filter(|b| b.window < 3) {
            let n = band.to - band.from;
            let start = band.from - band.window * n;
            for (i, &v) in self.spare[band.from..band.to].iter().enumerate() {
                lines[start + i * 3 + band.window] = v;
            }
        }
    }
}

const PRETAB: [i32; 22] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0];

/// The inverse MDCT of `N` lines, `step` apart: 2N samples.
fn imdct<const N: usize>(x: &[i32], step: usize, out: &mut [i32]) {
    // cos(pi / 4N (2i + 1 + N) (2k + 1)), on the circle of 144 steps.
    let unit = 18 / N;
    let at = |i: usize| {
        let odd = (2 * i + 1 + N) * unit;
        let (mut angle, mut sum) = (odd % 144, 0i64);
        for k in 0..N {
            sum += x[k * step] as i64 * COS72[angle] as i64;
            angle = (angle + 2 * odd) % 144;
        }
        round(sum)
    };
    // Each half mirrors itself: the first with the sign changed.
    for i in 0..N / 2 {
        let (a, b) = (at(i), at(N + i));
        (out[i], out[N - 1 - i]) = (a, -a);
        (out[N + i], out[2 * N - 1 - i]) = (b, b);
    }
}

/// From lines to the samples of the subbands (18 for each of the 32, one
/// subband after the other).
fn hybrid(g: &Granule, lines: &mut [i32], overlap: &mut [i32]) {
    let times = |v: i32, w: i32| round(v as i64 * w as i64);
    for (sb, (x, over)) in lines.chunks_exact_mut(18).zip(overlap.chunks_exact_mut(18)).enumerate() {
        let mut out = [0i32; 36];
        let block = if g.mixed && sb < 2 { 0 } else { g.block };
        if x.iter().all(|&v| v == 0) {
            // Silence: only what is left of the granule before.
        } else if block == 2 {
            for w in 0..3 {
                let mut y = [0i32; 12];
                imdct::<6>(&x[w..], 3, &mut y);
                for i in 0..12 {
                    out[6 + w * 6 + i] += times(y[i], SIN12[i]);
                }
            }
        } else {
            imdct::<18>(x, 1, &mut out);
            for (i, v) in out.iter_mut().enumerate() {
                *v = match (block, i) {
                    (1, 18..24) | (3, 12..18) => *v,
                    (1, 24..30) => times(*v, SIN12[i - 18]),
                    (3, 6..12) => times(*v, SIN12[i - 6]),
                    (1, 30..) | (3, 0..6) => 0,
                    _ => times(*v, SIN36[i]),
                };
            }
        }
        for i in 0..18 {
            let v = (out[i] as i64 + over[i] as i64).clamp(-MAX, MAX) as i32;
            // Every other subband is upside down.
            x[i] = if sb & i & 1 != 0 { -v } else { v };
            over[i] = out[18 + i];
        }
    }
}

impl Channel {
    /// The polyphase filter bank: a granule's subbands into samples, on side
    /// `side` of `pcm`.
    fn synthesis(&mut self, bands: &[i32], pcm: &mut [[i16; 2]], side: usize) {
        for (t, pcm) in pcm.chunks_exact_mut(32).enumerate().take(18) {
            self.at = (self.at + 1024 - 64) & 1023;
            let new = &mut self.bank[self.at..self.at + 64];
            // new[i] = sum of band k by cos(pi / 64 (16 + i) (2k + 1)): only
            // 17 to 48 are different from one another.
            for (i, new) in new.iter_mut().enumerate().take(49).skip(17) {
                let (mut angle, mut sum) = (16 + i, 0i64);
                for sb in 0..32 {
                    sum += bands[sb * 18 + t] as i64 * COS64[angle & 127] as i64;
                    angle += 2 * (16 + i);
                }
                *new = round(sum);
            }
            new[16] = 0;
            for i in 0..16 {
                new[i] = -new[32 - i];
            }
            for i in 49..64 {
                new[i] = new[96 - i];
            }
            for (j, out) in pcm.iter_mut().enumerate() {
                let mut sum = 0i64;
                for i in 0..8 {
                    sum += self.bank[(self.at + i * 128 + j) & 1023] as i64 * WINDOW[i * 64 + j] as i64;
                    sum += self.bank[(self.at + i * 128 + 96 + j) & 1023] as i64 * WINDOW[i * 64 + 32 + j] as i64;
                }
                // FRAC + 16 bits of fraction, down to 15.
                const DOWN: u32 = FRAC + 16 - 15;
                out[side] = ((sum + (1 << (DOWN - 1))) >> DOWN).clamp(-32768, 32767) as i16;
            }
        }
    }
}
