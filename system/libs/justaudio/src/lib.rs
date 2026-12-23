//! Sound files, decoded a piece at a time: WAV, MP3 (MPEG-1, 2 and 2.5,
//! Layer III) and FLAC, with their titles.
//!
//! The file is read through a [`Source`] as it is needed, so a song is
//! never whole in memory, neither as it is on the disk nor decoded. What
//! comes out is always stereo, 16 bits. There is no floating point: the
//! kernel has none.
//!
//! Files come from anywhere: nothing here panics on a damaged one, which
//! plays as far as it can be read.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod flac;
mod mp3;
mod tags;
mod wav;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Where a file's bytes come from.
pub trait Source {
    /// The file's length in bytes.
    fn size(&self) -> u64;
    /// Reads at `at` as much of `buf` as there is; returns how much.
    fn read_at(&mut self, at: u64, buf: &mut [u8]) -> usize;
}

impl Source for &[u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&mut self, at: u64, buf: &mut [u8]) -> usize {
        let from = usize::try_from(at).unwrap_or(usize::MAX).min(self.len());
        let n = buf.len().min(self.len() - from);
        buf[..n].copy_from_slice(&self[from..from + n]);
        n
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a sound file, or of a kind not known here.
    Unknown,
    /// The kind is known, but this one uses something that is not
    /// supported (a compressed WAV, for one).
    Unsupported,
    Damaged,
}

impl Error {
    pub fn as_str(self) -> &'static str {
        match self {
            Error::Unknown => "Non è un file audio che si può ascoltare",
            Error::Unsupported => "Questo tipo di file audio non è supportato",
            Error::Damaged => "Il file audio è rovinato",
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// What the file says of itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Info {
    /// Frames (one sample for each channel) per second.
    pub rate: u32,
    pub channels: u32,
    /// How long it is, in frames (an estimate for an MP3 that does not say).
    pub frames: u64,
    pub tags: Tags,
}

impl Info {
    pub fn seconds(&self) -> u64 {
        self.frames / self.rate.max(1) as u64
    }
}

enum Kind {
    Wav(wav::Wav),
    Mp3(alloc::boxed::Box<mp3::Mp3>),
    Flac(alloc::boxed::Box<flac::Flac>),
}

/// A sound file being decoded.
pub struct Decoder<S> {
    src: Window<S>,
    info: Info,
    kind: Kind,
}

impl<S: Source> Decoder<S> {
    /// Reads what is needed to begin: the format and the tags.
    pub fn open(src: S) -> Result<Decoder<S>> {
        let mut src = Window::new(src);
        let mut info = Info::default();
        // ID3 tags come first, usually in an MP3 but not always.
        let start = tags::id3(&mut src, &mut info.tags);
        let mut head = [0u8; 12];
        src.read(start, &mut head);
        let kind = if head.starts_with(b"fLaC") {
            Kind::Flac(alloc::boxed::Box::new(flac::Flac::open(&mut src, start, &mut info)?))
        } else if head.starts_with(b"RIFF") && head.ends_with(b"WAVE") {
            Kind::Wav(wav::Wav::open(&mut src, start, &mut info)?)
        } else {
            Kind::Mp3(alloc::boxed::Box::new(mp3::Mp3::open(&mut src, start, &mut info)?))
        };
        if info.rate == 0 || info.channels == 0 {
            return Err(Error::Damaged);
        }
        Ok(Decoder { src, info, kind })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Decodes some more (a tenth of a second or less, usually) and adds it
    /// to `out`. False at the end.
    pub fn next(&mut self, out: &mut Vec<[i16; 2]>) -> bool {
        match &mut self.kind {
            Kind::Wav(d) => d.next(&mut self.src, out),
            Kind::Mp3(d) => d.next(&mut self.src, out),
            Kind::Flac(d) => d.next(&mut self.src, out),
        }
    }

    /// The next frame decoded is `frame` (or the end, past it).
    pub fn seek(&mut self, frame: u64) {
        match &mut self.kind {
            Kind::Wav(d) => d.seek(frame),
            Kind::Mp3(d) => d.seek(&mut self.src, frame),
            Kind::Flac(d) => d.seek(&mut self.src, frame),
        }
    }
}

/// The part of the file in memory: a decoder asks for bytes here and there,
/// close to one another.
struct Window<S> {
    src: S,
    size: u64,
    buf: Vec<u8>,
    at: u64,
    /// Bytes to read next time.
    chunk: usize,
}

/// Bytes read from the file at a time: few after a jump (the titles are
/// here and there), more and more going straight on.
const CHUNK: (usize, usize) = (4 * 1024, 64 * 1024);
/// Bytes kept before the place asked for: whoever looks for something steps
/// back.
const BEFORE: u64 = 16;

impl<S: Source> Window<S> {
    fn new(src: S) -> Window<S> {
        let size = src.size();
        Window { src, size, buf: Vec::new(), at: 0, chunk: CHUNK.0 }
    }

    fn size(&self) -> u64 {
        self.size
    }

    #[inline]
    fn byte(&mut self, at: u64) -> Option<u8> {
        if at < self.at || at - self.at >= self.buf.len() as u64 {
            if at >= self.size {
                return None;
            }
            let straight = at == self.at + self.buf.len() as u64;
            self.chunk = if straight { (self.chunk * 2).min(CHUNK.1) } else { CHUNK.0 };
            self.at = at.saturating_sub(BEFORE);
            self.buf.resize(self.chunk, 0);
            let n = self.src.read_at(self.at, &mut self.buf);
            self.buf.truncate(n);
        }
        self.buf.get((at - self.at) as usize).copied()
    }

    /// Fills `out` from `at`; returns how much there was (the rest is
    /// zeros).
    fn read(&mut self, at: u64, out: &mut [u8]) -> usize {
        for i in 0..out.len() {
            match at.checked_add(i as u64).and_then(|a| self.byte(a)) {
                Some(b) => out[i] = b,
                None => {
                    out[i..].fill(0);
                    return i;
                }
            }
        }
        out.len()
    }

    /// `n` bytes from `at`, if the file has them all.
    fn take(&mut self, at: u64, n: usize) -> Option<Vec<u8>> {
        if at.checked_add(n as u64)? > self.size {
            return None;
        }
        let mut v = vec![0u8; n];
        (self.read(at, &mut v) == n).then_some(v)
    }
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    const MP3: &[u8] = include_bytes!("../testdata/stereo.mp3");
    /// MPEG-2, 22.05 kHz, without a word on its length.
    const LOW: &[u8] = include_bytes!("../testdata/low.mp3");
    const FLAC: &[u8] = include_bytes!("../testdata/stereo.flac");

    fn from(b: &[u8], frame: u64) -> Vec<[i16; 2]> {
        let mut d = Decoder::open(b).unwrap();
        if frame != 0 {
            d.seek(frame);
        }
        let mut out = vec![];
        while d.next(&mut out) {}
        out
    }

    /// FNV-1a of the samples.
    fn sum(s: &[[i16; 2]]) -> u32 {
        s.iter().flatten().flat_map(|v| v.to_le_bytes()).fold(0x811C_9DC5, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
    }

    /// The sums are of what was checked against another decoder: the same
    /// samples for the FLAC, 1 in 32768 apart at most for the MP3s.
    #[test]
    fn known_files() {
        for (b, rate, frames, want) in [(MP3, 44_100, 22_050, MP3_SUM), (LOW, 22_050, 12_672, LOW_SUM), (FLAC, 44_100, 5_292, FLAC_SUM)] {
            let d = Decoder::open(b).unwrap();
            assert_eq!((d.info().rate, d.info().channels), (rate, 2));
            let out = from(b, 0);
            assert_eq!((out.len(), sum(&out)), (frames, want));
        }
        for b in [MP3, FLAC] {
            let t = Decoder::open(b).unwrap().info().tags.clone();
            assert_eq!((t.title.as_deref(), t.artist.as_deref()), (Some("Prova"), Some("justOS")));
            assert_eq!(Decoder::open(b).unwrap().info().frames, from(b, 0).len() as u64);
        }
        // An estimate: within a tenth.
        let guess = Decoder::open(LOW).unwrap().info().frames;
        assert!((11_000..13_500).contains(&guess), "{guess}");
    }

    #[test]
    fn a_jump_gives_the_same_samples() {
        for b in [MP3, LOW, FLAC] {
            let all = from(b, 0);
            for at in [1, 577, 3000, all.len() - 1] {
                assert_eq!(from(b, at as u64), all[at..]);
            }
            let mut d = Decoder::open(b).unwrap();
            let mut out = vec![];
            d.seek(1 << 40);
            assert!(!d.next(&mut out) && out.is_empty());
            d.seek(0);
            while d.next(&mut out) {}
            assert_eq!(out, all);
        }
    }

    #[test]
    fn damaged_files_do_not_panic() {
        let mut x = 0xACE1_2345u32;
        let mut random = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as usize
        };
        for round in 0..150 {
            for b in [MP3, LOW, FLAC] {
                let mut b = b.to_vec();
                for _ in 0..1 + round % 30 {
                    let at = random() % b.len();
                    b[at] = random() as u8;
                }
                if round % 5 == 0 {
                    b.truncate(random() % b.len());
                }
                if let Ok(mut d) = Decoder::open(&b[..]) {
                    let mut out = vec![];
                    d.seek(random() as u64 % 20_000);
                    while d.next(&mut out) && out.len() < 100_000 {}
                    d.seek(0);
                    while d.next(&mut out) && out.len() < 200_000 {}
                }
            }
        }
        assert_eq!(Decoder::open(&[0u8; 5000][..]).err(), Some(Error::Unknown));
        assert_eq!(Decoder::open(&[][..]).err(), Some(Error::Unknown));
        assert_eq!(Decoder::open(&b"fLaC"[..]).err(), Some(Error::Damaged));
    }

    const MP3_SUM: u32 = 0xF5F3_BE1D;
    const LOW_SUM: u32 = 0xA1B7_82AC;
    const FLAC_SUM: u32 = 0x5322_08DE;
}
