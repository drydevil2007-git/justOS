//! Titles: ID3 (versions 1 and 2), the comments of FLAC, the INFO list of
//! WAV.

use crate::{be32, le32, Source, Tags, Window};
use alloc::string::String;
use alloc::vec::Vec;

/// The longest text kept.
const TEXT_MAX: usize = 1024;

fn set(slot: &mut Option<String>, text: &str) {
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if slot.is_none() && !text.is_empty() {
        *slot = Some(text.chars().filter(|c| !c.is_control()).take(TEXT_MAX).collect());
    }
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&b| b as char).collect()
}

/// The text of an ID3 frame: its encoding, then the text (the first one, if
/// there are many).
fn text(b: &[u8]) -> String {
    let Some((&enc, b)) = b.split_first() else { return String::new() };
    match enc {
        1 | 2 => {
            let (big, b) = match b {
                [0xFE, 0xFF, r @ ..] => (true, r),
                [0xFF, 0xFE, r @ ..] => (false, r),
                _ => (enc == 2, b),
            };
            let units = b.chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
            char::decode_utf16(units.take_while(|&u| u != 0)).map(|c| c.unwrap_or('\u{FFFD}')).collect()
        }
        _ => {
            let b = b.split(|&b| b == 0).next().unwrap_or(b);
            if enc == 3 {
                String::from_utf8_lossy(b).into_owned()
            } else {
                latin1(b)
            }
        }
    }
}

/// A number of 28 bits in four bytes of seven.
fn syncsafe(b: &[u8]) -> u32 {
    b[..4].iter().fold(0, |n, &b| n << 7 | (b & 0x7F) as u32)
}

/// Undoes the "unsynchronisation": the zero put after each 0xFF goes.
fn resync(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut after = false;
    for &x in b {
        if !(after && x == 0) {
            out.push(x);
        }
        after = x == 0xFF;
    }
    out
}

/// Reads the ID3 tags at the start of the file (and the old one at its end,
/// for what they lack); returns where what follows begins.
pub fn id3<S: Source>(src: &mut Window<S>, tags: &mut Tags) -> u64 {
    let mut at = 0;
    let mut h = [0u8; 10];
    while src.read(at, &mut h) == 10 && h.starts_with(b"ID3") && h[3] < 0xFF {
        let len = syncsafe(&h[6..]) as u64;
        let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
        frames(src, at + 10, at + 10 + len, h[3], h[5], tags);
        at += 10 + len + footer;
    }
    if src.size() >= 128 {
        let mut old = [0u8; 128];
        src.read(src.size() - 128, &mut old);
        if old.starts_with(b"TAG") {
            set(&mut tags.title, &latin1(&old[3..33]));
            set(&mut tags.artist, &latin1(&old[33..63]));
            set(&mut tags.album, &latin1(&old[63..93]));
        }
    }
    at
}

/// The frames of an ID3v2 tag from `at` to `end`.
fn frames<S: Source>(src: &mut Window<S>, mut at: u64, end: u64, version: u8, flags: u8, tags: &mut Tags) {
    let (id_len, head) = if version <= 2 { (3, 6) } else { (4, 10) };
    let mut h = [0u8; 10];
    if version >= 3 && flags & 0x40 != 0 {
        // The extended header (its size counts itself only in 2.4).
        src.read(at, &mut h);
        at += if version == 3 { 4 + be32(&h) as u64 } else { syncsafe(&h) as u64 };
    }
    while at + head as u64 <= end && src.read(at, &mut h[..head]) == head && h[0] != 0 {
        let len = match version {
            0..=2 => (h[3] as u32) << 16 | (h[4] as u32) << 8 | h[5] as u32,
            3 => be32(&h[4..]),
            _ => syncsafe(&h[4..]),
        } as u64;
        let slot = match &h[..id_len] {
            b"TIT2" | b"TT2" => Some(&mut tags.title),
            b"TPE1" | b"TP1" => Some(&mut tags.artist),
            b"TALB" | b"TAL" => Some(&mut tags.album),
            _ => None,
        };
        let body = at + head as u64;
        if let Some(slot) = slot.filter(|_| len <= 1 << 16 && body + len <= end) {
            if let Some(mut b) = src.take(body, len as usize) {
                let mut from = 0;
                if version >= 4 && h[9] & 1 != 0 {
                    from = 4; // the length before the text was changed
                }
                if flags & 0x80 != 0 || version >= 4 && h[9] & 2 != 0 {
                    b = resync(&b);
                }
                // Compressed or encrypted: not worth the trouble.
                let odd = if version == 3 {
                    h[9] & 0xC0
                } else if version >= 4 {
                    h[9] & 0x0C
                } else {
                    0
                };
                if odd == 0 {
                    set(slot, &text(b.get(from..).unwrap_or(&[])));
                }
            }
        }
        at = body + len;
    }
}

/// The comments of a FLAC file ("TITLE=..." and so on).
pub fn vorbis(b: &[u8], tags: &mut Tags) {
    let mut at = 0usize;
    let mut next = |n: usize| {
        let s = b.get(at..at.checked_add(n)?)?;
        at += n;
        Some(s)
    };
    let mut run = || {
        let vendor = le32(next(4)?) as usize;
        next(vendor)?;
        for _ in 0..le32(next(4)?) {
            let len = le32(next(4)?) as usize;
            let c = next(len)?;
            let Some(eq) = c.iter().position(|&b| b == b'=') else { continue };
            let value = String::from_utf8_lossy(&c[eq + 1..]);
            match &c[..eq] {
                k if k.eq_ignore_ascii_case(b"TITLE") => set(&mut tags.title, &value),
                k if k.eq_ignore_ascii_case(b"ARTIST") => set(&mut tags.artist, &value),
                k if k.eq_ignore_ascii_case(b"ALBUM") => set(&mut tags.album, &value),
                _ => {}
            }
        }
        Some(())
    };
    let _ = run();
}

/// A WAV's LIST chunk, if it is the INFO one.
pub fn riff_info(b: &[u8], tags: &mut Tags) {
    let Some(mut b) = b.strip_prefix(b"INFO") else { return };
    while b.len() >= 8 {
        let len = le32(&b[4..]) as usize;
        let body = &b[8..];
        let v = &body[..len.min(body.len())];
        let v = core::str::from_utf8(v).map(String::from).unwrap_or_else(|_| latin1(v));
        match &b[..4] {
            b"INAM" => set(&mut tags.title, &v),
            b"IART" => set(&mut tags.artist, &v),
            b"IPRD" => set(&mut tags.album, &v),
            _ => {}
        }
        b = body.get(len.saturating_add(len & 1)..).unwrap_or(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(version: u8, flags: u8, body: &[u8]) -> Vec<u8> {
        let n = body.len();
        let mut b = vec![b'I', b'D', b'3', version, 0, flags, 0, 0, (n >> 7) as u8, (n & 0x7F) as u8];
        b.extend_from_slice(body);
        b
    }

    fn read(b: &[u8]) -> (u64, Tags) {
        let mut t = Tags::default();
        let at = id3(&mut Window::new(b), &mut t);
        (at, t)
    }

    #[test]
    fn id3_versions() {
        let mut f = Vec::new();
        f.extend_from_slice(b"APIC\0\0\0\x05\0\0abcde");
        f.extend_from_slice(b"TIT2\0\0\0\x09\0\0\x01\xFF\xFEP\0e\0r\0");
        f.extend_from_slice(b"TPE1\0\0\0\x05\0\0\0Caf\xE9");
        f.extend_from_slice(&[0; 20]);
        let b = tag(3, 0, &f);
        let (at, t) = read(&b);
        assert_eq!(at, b.len() as u64);
        assert_eq!((t.title.as_deref(), t.artist.as_deref(), t.album), (Some("Per"), Some("Café"), None));
        // 2.2, and 2.4 in UTF-8.
        assert_eq!(read(&tag(2, 0, b"TT2\0\0\x04\0Uno")).1.title.as_deref(), Some("Uno"));
        assert_eq!(read(&tag(4, 0, b"TALB\0\0\0\x05\0\0\x03\xC3\xA8 x")).1.album.as_deref(), Some("è x"));
    }

    #[test]
    fn the_old_tag_fills_in() {
        let mut b = tag(3, 0, b"TIT2\0\0\0\x04\0\0\0Uno");
        let mut old = [0u8; 128];
        old[..8].copy_from_slice(b"TAGDue  ");
        old[33..36].copy_from_slice(b"Chi");
        b.extend_from_slice(&[1; 50]);
        b.extend_from_slice(&old);
        let t = read(&b).1;
        assert_eq!((t.title.as_deref(), t.artist.as_deref()), (Some("Uno"), Some("Chi")));
    }

    #[test]
    fn noise() {
        let mut x = 7u32;
        for n in 0..500 {
            let mut b: Vec<u8> = (0..200 + n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect();
            b[..5].copy_from_slice(&[b'I', b'D', b'3', 2 + n as u8 % 3, 0]);
            b[6..9].fill(0);
            b[10..14].copy_from_slice(b"TIT2");
            read(&b);
            vorbis(&b, &mut Tags::default());
            riff_info(&b, &mut Tags::default());
        }
    }
}
