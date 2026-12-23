//! USB video class (UVC) webcams: the parts that need no hardware.
//!
//! * [`parse`] reads a configuration descriptor: the UVC version, the
//!   picture formats and sizes of a video streaming interface, and the
//!   isochronous alternate settings it can stream on;
//! * [`choose`] picks a format and size; [`probe_control`] and
//!   [`ProbeResult`] are the probe/commit negotiation;
//! * [`Assembler`] puts the payloads of the isochronous packets back
//!   together into pictures.
//!
//! The `uvc` driver does the transfers.

use crate::usb::{descriptors, Descriptor, EP_BULK, EP_ISOCH, SPEED_HIGH};
use alloc::vec::Vec;

/// Class-specific interface descriptor.
const CS_INTERFACE: u8 = 0x24;
/// Subclasses of the video class.
const SC_CONTROL: u8 = 1;
const SC_STREAMING: u8 = 2;
// Video streaming descriptor subtypes.
const VS_FORMAT_UNCOMPRESSED: u8 = 0x04;
const VS_FRAME_UNCOMPRESSED: u8 = 0x05;
const VS_FORMAT_MJPEG: u8 = 0x06;
const VS_FRAME_MJPEG: u8 = 0x07;
/// Video control header.
const VC_HEADER: u8 = 0x01;

/// Class requests.
pub const SET_CUR: u8 = 0x01;
pub const GET_CUR: u8 = 0x81;
/// Video streaming controls (the high byte of wValue).
pub const VS_PROBE: u8 = 1;
pub const VS_COMMIT: u8 = 2;

const GUID_YUY2: [u8; 16] = *b"YUY2\x00\x00\x10\x00\x80\x00\x00\xAA\x00\x38\x9B\x71";
const GUID_NV12: [u8; 16] = *b"NV12\x00\x00\x10\x00\x80\x00\x00\xAA\x00\x38\x9B\x71";

/// What the pictures of a format look like.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Yuy2,
    Nv12,
    Mjpeg,
}

/// A picture size of a format.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    /// bFrameIndex.
    pub index: u8,
    pub width: u16,
    pub height: u16,
    /// dwDefaultFrameInterval, in 100 ns.
    pub interval: u32,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Format {
    /// bFormatIndex.
    pub index: u8,
    pub kind: Kind,
    pub frames: Vec<Frame>,
}

/// An alternate setting of the streaming interface with an isochronous
/// IN endpoint.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Alternate {
    pub alt: u8,
    pub endpoint: u8,
    /// Bytes the endpoint moves per service interval.
    pub bytes: u32,
}

/// A video streaming interface.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Stream {
    /// bcdUVC of the video control interface (0x0100, 0x0110, 0x0150).
    pub uvc: u16,
    pub formats: Vec<Format>,
    pub alternates: Vec<Alternate>,
    /// The bulk IN endpoint of alternate setting 0, for cameras that
    /// stream over bulk instead of isochronous transfers.
    pub bulk: Option<u8>,
}

/// Reads streaming interface `iface` of a configuration. `speed` is the
/// device's (`SPEED_*`): at high speed the endpoint may move up to three
/// packets per microframe.
pub fn parse(config: &[u8], iface: u8, speed: u8) -> Stream {
    let mut s = Stream::default();
    // (number, alternate, class, subclass) of the interface being read.
    let mut cur: Option<(u8, u8, u8, u8)> = None;
    let mut last_alt: Option<usize> = None;
    for d in descriptors(config) {
        match d {
            Descriptor::Interface(i) => {
                cur = Some((i.number, i.alternate, i.class, i.subclass));
                last_alt = None;
            }
            Descriptor::Other(CS_INTERFACE, b) if b.len() >= 3 => {
                let Some((num, _, class, sub)) = cur else { continue };
                if class != crate::usb::CLASS_VIDEO {
                    continue;
                }
                if sub == SC_CONTROL && b[2] == VC_HEADER && b.len() >= 5 {
                    s.uvc = u16::from_le_bytes([b[3], b[4]]);
                    continue;
                }
                if sub != SC_STREAMING || num != iface {
                    continue;
                }
                match b[2] {
                    VS_FORMAT_UNCOMPRESSED if b.len() >= 21 => {
                        let guid: &[u8] = &b[5..21];
                        let kind = if guid == GUID_YUY2 {
                            Some(Kind::Yuy2)
                        } else if guid == GUID_NV12 {
                            Some(Kind::Nv12)
                        } else {
                            None
                        };
                        // Formats we cannot show still get a place, so their
                        // frames are not taken for another's.
                        s.formats.push(Format { index: b[3], kind: kind.unwrap_or(Kind::Yuy2), frames: Vec::new() });
                        if let (None, Some(f)) = (kind, s.formats.last_mut()) {
                            f.index |= 0x80; // marks it unusable
                        }
                    }
                    VS_FORMAT_MJPEG if b.len() >= 4 => s.formats.push(Format { index: b[3], kind: Kind::Mjpeg, frames: Vec::new() }),
                    VS_FRAME_UNCOMPRESSED | VS_FRAME_MJPEG if b.len() >= 26 => {
                        let Some(f) = s.formats.last_mut() else { continue };
                        let le16 = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
                        let le32 = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
                        f.frames.push(Frame { index: b[3], width: le16(5), height: le16(7), interval: le32(21) });
                    }
                    _ => {}
                }
            }
            Descriptor::Endpoint(e) => {
                let Some((num, alt, _, _)) = cur else { continue };
                if num != iface || !e.is_in() {
                    continue;
                }
                if alt == 0 && e.kind() == EP_BULK {
                    s.bulk.get_or_insert(e.address);
                    continue;
                }
                if alt == 0 || e.kind() != EP_ISOCH {
                    continue;
                }
                let mult = if speed == SPEED_HIGH { ((e.max_packet >> 11) & 3) as u32 } else { 0 };
                s.alternates.push(Alternate { alt, endpoint: e.address, bytes: e.packet_size() as u32 * (mult + 1) });
                last_alt = Some(s.alternates.len() - 1);
            }
            Descriptor::Other(0x30, c) if c.len() >= 6 => {
                // SuperSpeed companion: the bytes per interval are given.
                if let Some(i) = last_alt.take() {
                    let bpi = u16::from_le_bytes([c[4], c[5]]) as u32;
                    if bpi != 0 {
                        s.alternates[i].bytes = bpi;
                    }
                }
            }
            _ => {}
        }
    }
    s.formats.retain(|f| f.index & 0x80 == 0 && !f.frames.is_empty());
    s
}

/// Picks what to stream: YUY2 near 640 x 480 (the size every webcam has,
/// small enough for the bandwidth), else Motion JPEG, else NV12. Returns
/// the format and the frame.
pub fn choose(s: &Stream) -> Option<(&Format, Frame)> {
    const AREA: u32 = 640 * 480;
    let best = |f: &Format| {
        // The largest at most 640 x 480; else the smallest.
        let area = |fr: &Frame| fr.width as u32 * fr.height as u32;
        let fit = f.frames.iter().filter(|fr| area(fr) <= AREA).max_by_key(|fr| area(fr));
        fit.or_else(|| f.frames.iter().min_by_key(|fr| area(fr))).copied()
    };
    [Kind::Yuy2, Kind::Mjpeg, Kind::Nv12]
        .into_iter()
        .find_map(|k| s.formats.iter().find(|f| f.kind == k).and_then(|f| Some((f, best(f)?))))
}

/// Length of the probe/commit control for a UVC version.
pub fn probe_len(uvc: u16) -> usize {
    match uvc {
        0x0150.. => 48,
        0x0110.. => 34,
        _ => 26,
    }
}

/// The probe/commit control asking for `format`, `frame` at `interval`
/// (100 ns units).
pub fn probe_control(uvc: u16, format: u8, frame: u8, interval: u32) -> Vec<u8> {
    let mut b = alloc::vec![0u8; probe_len(uvc)];
    b[0] = 1; // bmHint: keep the frame interval
    b[2] = format;
    b[3] = frame;
    b[4..8].copy_from_slice(&interval.to_le_bytes());
    b
}

/// What the camera answered to a probe.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ProbeResult {
    pub format: u8,
    pub frame: u8,
    pub max_frame: u32,
    pub max_payload: u32,
}

impl ProbeResult {
    pub fn read(b: &[u8]) -> Option<ProbeResult> {
        if b.len() < 26 {
            return None;
        }
        let le32 = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Some(ProbeResult { format: b[2], frame: b[3], max_frame: le32(18), max_payload: le32(22) })
    }
}

/// The alternate setting to stream on: the smallest that carries
/// `payload` bytes per interval, else the largest.
pub fn pick_alternate(alts: &[Alternate], payload: u32) -> Option<Alternate> {
    alts.iter().filter(|a| a.bytes >= payload).min_by_key(|a| a.bytes).or_else(|| alts.iter().max_by_key(|a| a.bytes)).copied()
}

/// Puts pictures back together from the payloads of isochronous packets:
/// each starts with a header whose FID bit flips from one picture to the
/// next, and whose EOF bit ends one.
pub struct Assembler {
    buf: Vec<u8>,
    fid: Option<bool>,
    error: bool,
    /// Pictures larger than this are thrown away.
    limit: usize,
}

const HDR_FID: u8 = 1 << 0;
const HDR_EOF: u8 = 1 << 1;
const HDR_ERR: u8 = 1 << 6;

impl Assembler {
    pub fn new(limit: usize) -> Assembler {
        Assembler { buf: Vec::new(), fid: None, error: false, limit }
    }

    /// One packet's bytes (maybe none). Returns a picture once one is
    /// whole; `done` gets it.
    pub fn push(&mut self, packet: &[u8], mut done: impl FnMut(&[u8])) {
        if packet.len() < 2 {
            return;
        }
        let hlen = packet[0] as usize;
        if hlen < 2 || hlen > packet.len() {
            return;
        }
        let info = packet[1];
        let fid = info & HDR_FID != 0;
        // The FID flipped: the picture before ended without EOF.
        if self.fid.is_some_and(|f| f != fid) && !self.buf.is_empty() {
            self.finish(&mut done);
        }
        self.fid = Some(fid);
        if info & HDR_ERR != 0 {
            self.error = true;
        }
        let data = &packet[hlen..];
        if self.buf.len() + data.len() > self.limit {
            self.error = true;
        } else {
            self.buf.extend_from_slice(data);
        }
        if info & HDR_EOF != 0 {
            self.finish(&mut done);
            // The next packet starts a new picture whatever its FID.
            self.fid = None;
        }
    }

    fn finish(&mut self, done: &mut impl FnMut(&[u8])) {
        if !self.error && !self.buf.is_empty() {
            done(&self.buf);
        }
        self.buf.clear();
        self.error = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A webcam's configuration: a control interface (UVC 1.10), a
    /// streaming interface 1 with YUY2 (640x480, 1280x720) and MJPEG
    /// (1920x1080), and two isochronous alternates.
    fn config() -> Vec<u8> {
        let mut c = alloc::vec![9, 2, 0, 0, 2, 1, 0, 0x80, 250];
        // Interface 0: video control, with its header.
        c.extend_from_slice(&[9, 4, 0, 0, 0, 0x0E, 1, 0, 0]);
        c.extend_from_slice(&[13, 0x24, 1, 0x10, 0x01, 0, 0, 0, 0, 0, 0, 0, 0]);
        // Interface 1, alternate 0: no endpoints, the formats.
        c.extend_from_slice(&[9, 4, 1, 0, 0, 0x0E, 2, 0, 0]);
        let mut fmt = alloc::vec![27, 0x24, 4, 1, 2];
        fmt.extend_from_slice(&GUID_YUY2);
        fmt.extend_from_slice(&[16, 1, 0, 0, 0, 0]);
        c.extend_from_slice(&fmt);
        let frame = |index: u8, w: u16, h: u16, sub: u8| {
            let mut f = alloc::vec![30, 0x24, sub, index, 0];
            f.extend_from_slice(&w.to_le_bytes());
            f.extend_from_slice(&h.to_le_bytes());
            f.extend_from_slice(&[0; 12]); // bit rates, max frame size
            f.extend_from_slice(&333_333u32.to_le_bytes());
            f.extend_from_slice(&[1, 0x15, 0x16, 0x05, 0]);
            f
        };
        c.extend_from_slice(&frame(1, 1280, 720, 5));
        c.extend_from_slice(&frame(2, 640, 480, 5));
        c.extend_from_slice(&[11, 0x24, 6, 2, 1, 0, 1, 0, 0, 0, 0]);
        c.extend_from_slice(&frame(1, 1920, 1080, 7));
        // Alternates 1 (1 x 1024) and 2 (3 x 1024 at high speed).
        c.extend_from_slice(&[9, 4, 1, 1, 1, 0x0E, 2, 0, 0]);
        c.extend_from_slice(&[7, 5, 0x81, 5, 0x00, 0x04, 1]);
        c.extend_from_slice(&[9, 4, 1, 2, 1, 0x0E, 2, 0, 0]);
        c.extend_from_slice(&[7, 5, 0x81, 5, 0x00, 0x14, 1]);
        let n = c.len() as u16;
        c[2..4].copy_from_slice(&n.to_le_bytes());
        c
    }

    #[test]
    fn reads_a_webcam() {
        let s = parse(&config(), 1, SPEED_HIGH);
        assert_eq!(s.uvc, 0x0110);
        assert_eq!(s.formats.len(), 2);
        assert_eq!(s.formats[0].kind, Kind::Yuy2);
        assert_eq!(s.formats[0].frames.len(), 2);
        assert_eq!(s.formats[1].kind, Kind::Mjpeg);
        assert_eq!(s.formats[1].frames[0].width, 1920);
        assert_eq!(s.formats[0].frames[1].interval, 333_333);
        assert_eq!(s.alternates, [Alternate { alt: 1, endpoint: 0x81, bytes: 1024 }, Alternate { alt: 2, endpoint: 0x81, bytes: 3072 }]);
        let (f, fr) = choose(&s).unwrap();
        assert_eq!((f.kind, fr.width, fr.height, fr.index), (Kind::Yuy2, 640, 480, 2));
        assert_eq!(pick_alternate(&s.alternates, 2000).unwrap().alt, 2);
        assert_eq!(pick_alternate(&s.alternates, 800).unwrap().alt, 1);
        assert_eq!(pick_alternate(&s.alternates, 9000).unwrap().alt, 2);
        assert_eq!(s.bulk, None);
    }

    #[test]
    fn reads_a_bulk_webcam() {
        // The same camera streaming over bulk: one endpoint on alternate 0.
        let mut c = config();
        let alts = c.len() - 2 * (9 + 7);
        c.truncate(alts);
        c[9 + 9 + 13 + 4] = 1; // alternate 0 has an endpoint
        c.extend_from_slice(&[7, 5, 0x82, 2, 0x00, 0x02, 0]);
        let n = c.len() as u16;
        c[2..4].copy_from_slice(&n.to_le_bytes());
        let s = parse(&c, 1, SPEED_HIGH);
        assert!(s.alternates.is_empty());
        assert_eq!(s.bulk, Some(0x82));
        assert_eq!(s.formats.len(), 2);
    }

    #[test]
    fn negotiation() {
        let p = probe_control(0x0110, 1, 2, 333_333);
        assert_eq!(p.len(), 34);
        assert_eq!((p[0], p[2], p[3]), (1, 1, 2));
        let mut answer = p.clone();
        answer[18..22].copy_from_slice(&614_400u32.to_le_bytes());
        answer[22..26].copy_from_slice(&3072u32.to_le_bytes());
        let r = ProbeResult::read(&answer).unwrap();
        assert_eq!((r.format, r.frame, r.max_frame, r.max_payload), (1, 2, 614_400, 3072));
        assert_eq!(probe_len(0x0100), 26);
        assert_eq!(probe_len(0x0150), 48);
    }

    #[test]
    fn reassembles_pictures() {
        let mut a = Assembler::new(100);
        let mut got: Vec<Vec<u8>> = Vec::new();
        let mut push = |a: &mut Assembler, p: &[u8]| a.push(p, |f| got.push(f.to_vec()));
        push(&mut a, &[2, 0x80, 1, 2]);
        push(&mut a, &[2, 0x80]); // empty packet
        push(&mut a, &[2, 0x82, 3]); // EOF
        push(&mut a, &[2, 0x81, 4, 5]); // next picture, FID 1
        push(&mut a, &[2, 0x80, 6]); // FID flipped without EOF
        push(&mut a, &[2, 0xC2, 7]); // error: dropped
        push(&mut a, &[12, 0x83, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8]); // long header
        push(&mut a, &[1, 0x80, 9]); // bad header: ignored
        assert_eq!(got, [alloc::vec![1, 2, 3], alloc::vec![4, 5], alloc::vec![8]]);
    }
}
