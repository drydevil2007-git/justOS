//! MP3: the frames of the file, one after the other.
//!
//! The headers are walked to find a place in the song (a jump to the middle
//! reads the file up to there: some megabytes at most), so a position is
//! exact whatever the bit rate does. What the encoder says it added at the
//! start and at the end (the LAME tag) is left out.

mod layer3;
mod tables;

use crate::{be32, Error, Info, Result, Source, Window};
use alloc::vec;
use alloc::vec::Vec;
use layer3::Layer3;

/// Samples a decoder adds before the first, besides the encoder's own.
const DECODER_DELAY: u64 = 529;
/// How far into the file the first frame is looked for, and how far a good
/// one after a bad stretch.
const SEARCH: u64 = 256 * 1024;
/// A place is kept each time this many frames have gone by.
const MARK: u64 = 64;
/// Frames decoded, and thrown away, before the place jumped to: what they
/// leave behind (the bit reservoir, the overlap) is needed.
const LEAD_IN: u64 = 30;

#[derive(Clone, Copy)]
pub struct Header {
    /// MPEG-2 and 2.5: half the granules, other scale factors.
    lsf: bool,
    /// The row of the tables: 44.1, 48, 32, 22.05, 24, 16, 11.025, 12, 8.
    row: usize,
    rate: u32,
    /// Bits per second.
    bitrate: u32,
    channels: usize,
    ms: bool,
    intensity: bool,
    crc: bool,
    /// Bytes of the frame, this header included.
    len: usize,
}

impl Header {
    fn parse(b: [u8; 4]) -> Option<Header> {
        const RATES: [u32; 9] = [44_100, 48_000, 32_000, 22_050, 24_000, 16_000, 11_025, 12_000, 8_000];
        const KBIT: [[u32; 14]; 2] =
            [[32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320], [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]];
        let version = match b[1] >> 3 & 3 {
            3 => 0, // MPEG-1
            2 => 1, // MPEG-2
            0 => 2, // MPEG-2.5
            _ => return None,
        };
        let (bits, rate) = ((b[2] >> 4) as usize, (b[2] >> 2 & 3) as usize);
        // Layer III, with a bit rate (0 is "free", which nobody uses).
        if b[0] != 0xFF || b[1] & 0xE6 != 0xE2 || bits == 0 || bits == 15 || rate == 3 || b[3] & 3 == 2 {
            return None;
        }
        let lsf = version != 0;
        let row = version * 3 + rate;
        let bitrate = KBIT[lsf as usize][bits - 1] * 1000;
        let per = if lsf { 72 } else { 144 };
        let joint = b[3] >> 6 == 1;
        Some(Header {
            lsf,
            row,
            rate: RATES[row],
            bitrate,
            channels: if b[3] >> 6 == 3 { 1 } else { 2 },
            ms: joint && b[3] & 0x20 != 0,
            intensity: joint && b[3] & 0x10 != 0,
            crc: b[1] & 1 == 0,
            len: (per * bitrate / RATES[row] + (b[2] >> 1 & 1) as u32) as usize,
        })
    }

    /// Samples of a frame.
    fn samples(&self) -> u64 {
        if self.lsf {
            576
        } else {
            1152
        }
    }

    /// Bytes of the side information.
    fn side(&self) -> usize {
        match (self.lsf, self.channels) {
            (false, 1) | (true, 2) => 17,
            (false, _) => 32,
            (true, _) => 9,
        }
    }

    /// Frames of one stream: they share these.
    fn like(&self, o: &Header) -> bool {
        self.row == o.row && self.channels == o.channels
    }
}

pub struct Mp3 {
    layer: Layer3,
    /// The stream's first header.
    first: Header,
    /// Where every [`MARK`]th frame is, as far as the file was walked.
    marks: Vec<u64>,
    /// The next frame: where it is and its number.
    at: u64,
    number: u64,
    /// Samples at the start that are not of the song.
    lead: u64,
    /// The song's length, if the file says it.
    total: Option<u64>,
    /// Samples still to throw away, and still to give.
    skip: u64,
    left: u64,
    frame: Vec<u8>,
    pcm: Vec<[i16; 2]>,
}

fn header<S: Source>(src: &mut Window<S>, at: u64) -> Option<Header> {
    let mut b = [0u8; 4];
    if src.byte(at) != Some(0xFF) || src.read(at, &mut b) != 4 {
        return None;
    }
    Header::parse(b)
}

/// The first frame from `from` on, like `like` if given: one followed by
/// another, or that ends the file.
fn find<S: Source>(src: &mut Window<S>, from: u64, like: Option<&Header>) -> Option<(u64, Header)> {
    let size = src.size();
    (from..size.min(from + SEARCH)).find_map(|at| {
        let h = header(src, at).filter(|h| like.is_none_or(|l| l.like(h)))?;
        let next = at + h.len as u64;
        let ends = next == size || next + 128 == size || like.is_some() && next > size;
        (ends || header(src, next).is_some_and(|n| n.like(&h))).then_some((at, h))
    })
}

impl Mp3 {
    pub fn open<S: Source>(src: &mut Window<S>, start: u64, info: &mut Info) -> Result<Mp3> {
        let (mut at, first) = find(src, start, None).ok_or(Error::Unknown)?;
        let mut lead = 0;
        let mut total = None;
        let mut frames = None;
        // The first frame may be a note about the others.
        let note = at + 4 + first.side() as u64 + if first.crc { 2 } else { 0 };
        let mut b = [0u8; 156];
        src.read(note, &mut b);
        let mut v = [0u8; 18];
        src.read(at + 36, &mut v);
        if b.starts_with(b"Xing") || b.starts_with(b"Info") {
            let flags = be32(&b[4..]);
            let mut o = 8;
            if flags & 1 != 0 {
                frames = Some(be32(&b[o..]) as u64).filter(|&n| n != 0);
                o += 4;
            }
            o += (flags >> 1 & 1) as usize * 4 + (flags >> 2 & 1) as usize * 100 + (flags >> 3 & 1) as usize * 4;
            let lame = &b[o..];
            if lame.starts_with(b"LAME") || lame.starts_with(b"Lav") {
                let gap = (lame[21] as u64) << 16 | (lame[22] as u64) << 8 | lame[23] as u64;
                lead = (gap >> 12) + DECODER_DELAY;
                total = frames.map(|n| (n * first.samples()).saturating_sub((gap >> 12) + (gap & 0xFFF)));
            }
            at += first.len as u64;
        } else if v.starts_with(b"VBRI") {
            frames = Some(be32(&v[14..]) as u64).filter(|&n| n != 0);
            at += first.len as u64;
        }
        let bytes = src.size().saturating_sub(at);
        let guess = || match frames {
            Some(n) => n * first.samples(),
            None => bytes * 8 * first.rate as u64 / first.bitrate as u64,
        };
        (info.rate, info.channels, info.frames) = (first.rate, first.channels as u32, total.unwrap_or_else(guess));
        Ok(Mp3 {
            layer: Layer3::new(),
            first,
            marks: vec![at],
            at,
            number: 0,
            lead,
            total,
            skip: lead,
            left: total.unwrap_or(u64::MAX),
            frame: Vec::new(),
            pcm: Vec::new(),
        })
    }

    /// Goes past the next frame: where it is and its header.
    fn step<S: Source>(&mut self, src: &mut Window<S>) -> Option<(u64, Header)> {
        let (at, h) = match header(src, self.at).filter(|h| h.like(&self.first)) {
            Some(h) => (self.at, h),
            None => find(src, self.at, Some(&self.first))?,
        };
        if self.number == self.marks.len() as u64 * MARK {
            self.marks.push(at);
        }
        self.at = at + h.len as u64;
        self.number += 1;
        Some((at, h))
    }

    pub fn next<S: Source>(&mut self, src: &mut Window<S>, out: &mut Vec<[i16; 2]>) -> bool {
        if self.left == 0 {
            return false;
        }
        let Some((at, h)) = self.step(src) else {
            self.left = 0;
            return false;
        };
        self.frame.resize(h.len, 0);
        src.read(at, &mut self.frame);
        self.pcm.clear();
        self.layer.decode(&h, &self.frame, &mut self.pcm);
        let skip = self.skip.min(self.pcm.len() as u64);
        let n = self.left.min(self.pcm.len() as u64 - skip);
        out.extend_from_slice(&self.pcm[skip as usize..(skip + n) as usize]);
        self.skip -= skip;
        self.left -= n;
        true
    }

    pub fn seek<S: Source>(&mut self, src: &mut Window<S>, frame: u64) {
        let frame = frame.min(self.total.unwrap_or(u64::MAX - self.lead));
        self.left = self.total.map_or(u64::MAX, |t| t - frame);
        let sample = frame + self.lead;
        let from = (sample / self.first.samples()).saturating_sub(LEAD_IN);
        let mark = ((from / MARK) as usize).min(self.marks.len() - 1);
        (self.at, self.number) = (self.marks[mark], mark as u64 * MARK);
        while self.number < from {
            if self.step(src).is_none() {
                self.left = 0;
                return;
            }
        }
        self.skip = sample - from * self.first.samples();
        self.layer.reset();
    }
}
