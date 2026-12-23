//! WAV: integer samples of 8 to 32 bits and 32-bit floating point.

use crate::{le16, le32, Error, Info, Result, Source, Window};
use alloc::vec::Vec;

/// Frames decoded at a time.
const PIECE: u64 = 4096;

pub struct Wav {
    /// Where the samples are, and how many frames.
    data: u64,
    frames: u64,
    channels: usize,
    /// Bytes of a sample.
    width: usize,
    float: bool,
    at: u64,
}

impl Wav {
    pub fn open<S: Source>(src: &mut Window<S>, start: u64, info: &mut Info) -> Result<Wav> {
        let mut at = start + 12;
        let mut fmt = None;
        let mut data = None;
        let mut head = [0u8; 8];
        while src.read(at, &mut head) == 8 {
            let len = le32(&head[4..]) as u64;
            let body = at + 8;
            match &head[..4] {
                b"fmt " => {
                    let mut f = [0u8; 26];
                    if src.read(body, &mut f[..(len as usize).min(26)]) < 16 {
                        return Err(Error::Damaged);
                    }
                    // WAVE_FORMAT_EXTENSIBLE has the format further on.
                    let format = if le16(&f) == 0xFFFE { le16(&f[24..]) } else { le16(&f) };
                    fmt = Some((format, le16(&f[2..]) as usize, le32(&f[4..]), le16(&f[14..]) as usize));
                }
                // A recording cut short says 0 or too much.
                b"data" => data = data.or(Some((body, len.min(src.size().saturating_sub(body))))),
                b"LIST" if len < 1 << 16 => {
                    if let Some(l) = src.take(body, len as usize) {
                        crate::tags::riff_info(&l, &mut info.tags);
                    }
                }
                _ => {}
            }
            at = body + len + (len & 1);
        }
        let (Some((format, channels, rate, bits)), Some((data, len))) = (fmt, data) else { return Err(Error::Damaged) };
        let float = match (format, bits) {
            (1, 8 | 16 | 24 | 32) => false,
            (3, 32) => true,
            _ => return Err(Error::Unsupported),
        };
        if channels == 0 || channels > 32 || !(1000..=384_000).contains(&rate) {
            return Err(Error::Unsupported);
        }
        let frames = len / (channels * bits / 8) as u64;
        (info.rate, info.channels, info.frames) = (rate, channels as u32, frames);
        Ok(Wav { data, frames, channels, width: bits / 8, float, at: 0 })
    }

    pub fn next<S: Source>(&mut self, src: &mut Window<S>, out: &mut Vec<[i16; 2]>) -> bool {
        let n = PIECE.min(self.frames - self.at);
        if n == 0 {
            return false;
        }
        let frame = self.channels * self.width;
        let Some(b) = src.take(self.data + self.at * frame as u64, n as usize * frame) else {
            self.at = self.frames;
            return false;
        };
        for f in b.chunks_exact(frame) {
            let mut s = f.chunks_exact(self.width).map(|s| match (self.width, self.float) {
                (1, _) => (s[0] as i16 - 128) << 8,
                (2, _) => i16::from_le_bytes([s[0], s[1]]),
                (3, _) => i16::from_le_bytes([s[1], s[2]]),
                (_, false) => i16::from_le_bytes([s[2], s[3]]),
                (_, true) => float(le32(s)),
            });
            let l = s.next().unwrap_or(0);
            out.push([l, s.next().unwrap_or(l)]);
        }
        self.at += n;
        true
    }

    pub fn seek(&mut self, frame: u64) {
        self.at = frame.min(self.frames);
    }
}

/// A sample in floating point (1.0 is full) as 16 bits, from its bits.
fn float(b: u32) -> i16 {
    let exp = (b >> 23 & 0xFF) as i32;
    let m = (b & 0x7F_FFFF | 0x80_0000) as i64;
    // m * 2^(exp - 127 - 23), times 2^15.
    let v = match 135 - exp {
        _ if exp == 0xFF && b & 0x7F_FFFF != 0 => 0,
        s if s <= 0 => 32768,
        s if s < 63 => (m + (1 << (s - 1))) >> s,
        _ => 0,
    };
    (if b >> 31 != 0 { -v } else { v }).clamp(-32768, 32767) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Decoder;
    use alloc::vec;

    pub fn wav(format: u16, channels: u16, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&format.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&[0; 6]);
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(data);
        b
    }

    fn all(b: &[u8]) -> Vec<[i16; 2]> {
        let mut d = Decoder::open(b).unwrap();
        let mut out = vec![];
        while d.next(&mut out) {}
        assert_eq!(out.len() as u64, d.info().frames);
        out
    }

    #[test]
    fn widths() {
        assert_eq!(all(&wav(1, 1, 8, &[0, 128, 255])), [[-32768; 2], [0; 2], [32512; 2]]);
        assert_eq!(all(&wav(1, 2, 16, &[1, 0, 2, 0, 0xFF, 0xFF, 4, 0])), [[1, 2], [-1, 4]]);
        assert_eq!(all(&wav(1, 1, 24, &[9, 1, 0, 9, 0, 0x80])), [[1; 2], [-32768; 2]]);
        let f: Vec<u8> = [0.5f32, -1.0, 2.0, 1.0 / 32768.0, 0.0, f32::NAN, -0.25].iter().flat_map(|f| f.to_le_bytes()).collect();
        assert_eq!(all(&wav(3, 1, 32, &f)).iter().map(|s| s[0]).collect::<Vec<_>>(), [16384, -32768, 32767, 1, 0, 0, -8192]);
        assert_eq!(Decoder::open(&wav(2, 1, 4, &[0; 8])[..]).err(), Some(Error::Unsupported));
    }

    #[test]
    fn seeks_and_ends() {
        let data: Vec<u8> = (0..10_000i16).flat_map(|v| v.to_le_bytes()).collect();
        let b = wav(1, 1, 16, &data);
        let mut d = Decoder::open(&b[..]).unwrap();
        d.seek(9_990);
        let mut out = vec![];
        assert!(d.next(&mut out));
        assert_eq!((out.len(), out[0]), (10, [9990; 2]));
        assert!(!d.next(&mut out));
        d.seek(20_000);
        assert!(!d.next(&mut out));
    }
}
