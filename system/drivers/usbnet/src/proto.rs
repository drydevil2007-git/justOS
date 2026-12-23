//! The framing of USB network adapters, without hardware access, so that it
//! is tested on the build machine:
//!
//! - CDC-ECM: plain Ethernet frames on the bulk endpoints;
//! - CDC-NCM: frames packed in NTB16 blocks (a header, a table of
//!   datagrams, the datagrams);
//! - RNDIS (Microsoft's, which Android phones and many dongles speak):
//!   control messages through the CDC encapsulated command requests, and
//!   every frame behind a 44-byte packet header.
//!
//! Also what the class-specific descriptors say: which interface carries
//! the data (Union) and where the MAC address is (Ethernet Networking).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::vec::Vec;
use core::ops::Range;

pub const CS_INTERFACE: u8 = 0x24;
pub const CDC_UNION: u8 = 0x06;
pub const CDC_ETHERNET: u8 = 0x0F;

pub const REQ_SEND_ENCAPSULATED_COMMAND: u8 = 0x00;
pub const REQ_GET_ENCAPSULATED_RESPONSE: u8 = 0x01;
pub const REQ_SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
pub const REQ_GET_NTB_PARAMETERS: u8 = 0x80;
/// Directed, broadcast and all-multicast frames.
pub const ECM_FILTER: u16 = 0x0004 | 0x0008 | 0x0002;

/// What one configuration offers, from its class-specific descriptors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Functional {
    /// The data interface (from the Union descriptor).
    pub data: Option<u8>,
    /// The string that holds the MAC address.
    pub mac_string: Option<u8>,
    pub max_segment: Option<u16>,
}

/// Reads the class-specific descriptors that follow a control interface
/// (each is given whole: length, type, subtype, ...).
pub fn functional<'a>(descs: impl Iterator<Item = &'a [u8]>) -> Functional {
    let mut f = Functional::default();
    for d in descs {
        if d.len() < 3 || d[1] != CS_INTERFACE {
            continue;
        }
        match d[2] {
            CDC_UNION if d.len() >= 5 => f.data = Some(d[4]),
            CDC_ETHERNET if d.len() >= 13 => {
                f.mac_string = Some(d[3]).filter(|&s| s != 0);
                f.max_segment = Some(u16::from_le_bytes([d[8], d[9]]));
            }
            _ => {}
        }
    }
    f
}

/// A MAC address written as 12 hex digits (the iMACAddress string).
pub fn parse_mac(s: &[u8]) -> Option<[u8; 6]> {
    if s.len() < 12 {
        return None;
    }
    let hex = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    let mut mac = [0u8; 6];
    for (i, m) in mac.iter_mut().enumerate() {
        *m = hex(s[2 * i])? << 4 | hex(s[2 * i + 1])?;
    }
    Some(mac)
}

/// Whether a frame of `len` bytes needs a byte more, so that its transfer
/// does not end on a whole packet (which would need a zero-length packet
/// the device may wait for). Linux's usbnet pads the same way.
pub fn needs_pad(len: usize, max_packet: u16) -> bool {
    max_packet != 0 && len.is_multiple_of(max_packet as usize)
}

fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(at)?, *b.get(at + 1)?, *b.get(at + 2)?, *b.get(at + 3)?]))
}

// ----------------------------------------------------------------------------
// NCM

pub const NTH16_SIGN: u32 = 0x484D_434E; // "NCMH"
pub const NDP16_SIGN_NOCRC: u32 = 0x304D_434E; // "NCM0"

/// What GET_NTB_PARAMETERS answers (the parts this driver uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NtbParams {
    pub in_max: u32,
    pub out_max: u32,
    pub out_divisor: u16,
    pub out_remainder: u16,
    pub out_alignment: u16,
}

impl NtbParams {
    pub fn parse(b: &[u8]) -> Option<NtbParams> {
        Some(NtbParams {
            in_max: le32(b, 4)?,
            out_max: le32(b, 16)?,
            out_divisor: le16(b, 20)?,
            out_remainder: le16(b, 22)?,
            out_alignment: le16(b, 24)?,
        })
    }
}

impl Default for NtbParams {
    fn default() -> NtbParams {
        NtbParams { in_max: 2048, out_max: 2048, out_divisor: 4, out_remainder: 0, out_alignment: 4 }
    }
}

/// One frame in an NTB16 block: the header, a table of one datagram, the
/// frame where the device wants datagrams to start.
pub fn ncm_wrap(frame: &[u8], seq: u16, p: &NtbParams) -> Vec<u8> {
    let ndp_at = 12usize;
    let ndp_len = 16usize;
    let div = (p.out_divisor as usize).max(1);
    let rem = p.out_remainder as usize % div;
    let mut at = ndp_at + ndp_len;
    while at % div != rem {
        at += 1;
    }
    let total = at + frame.len();
    let mut b = alloc::vec![0u8; total];
    b[0..4].copy_from_slice(&NTH16_SIGN.to_le_bytes());
    b[4..6].copy_from_slice(&12u16.to_le_bytes());
    b[6..8].copy_from_slice(&seq.to_le_bytes());
    b[8..10].copy_from_slice(&(total as u16).to_le_bytes());
    b[10..12].copy_from_slice(&(ndp_at as u16).to_le_bytes());
    b[12..16].copy_from_slice(&NDP16_SIGN_NOCRC.to_le_bytes());
    b[16..18].copy_from_slice(&(ndp_len as u16).to_le_bytes());
    // wNextNdpIndex 0; one datagram; then the (0, 0) end.
    b[20..22].copy_from_slice(&(at as u16).to_le_bytes());
    b[22..24].copy_from_slice(&(frame.len() as u16).to_le_bytes());
    b[at..].copy_from_slice(frame);
    b
}

/// The frames in an NTB16 block, as ranges of it. Bad pointers are left
/// out; a block that is not NTB16 gives nothing.
pub fn ncm_frames(b: &[u8]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if le32(b, 0) != Some(NTH16_SIGN) {
        return out;
    }
    let block = (le16(b, 8).unwrap_or(0) as usize).min(b.len());
    let mut ndp = le16(b, 10).unwrap_or(0) as usize;
    let mut tables = 0;
    while ndp != 0 && ndp + 8 <= block && tables < 16 {
        tables += 1;
        let sign = le32(b, ndp).unwrap_or(0);
        if sign & 0x00FF_FFFF != NDP16_SIGN_NOCRC & 0x00FF_FFFF {
            break;
        }
        let len = le16(b, ndp + 4).unwrap_or(0) as usize;
        let end = (ndp + len).min(block);
        let mut e = ndp + 8;
        while e + 4 <= end {
            let (at, n) = (le16(b, e).unwrap_or(0) as usize, le16(b, e + 2).unwrap_or(0) as usize);
            if at == 0 || n == 0 {
                break;
            }
            if at + n <= block && n >= 14 {
                out.push(at..at + n);
            }
            e += 4;
        }
        ndp = le16(b, ndp + 6).unwrap_or(0) as usize;
    }
    out
}

// ----------------------------------------------------------------------------
// RNDIS

pub const RNDIS_PACKET: u32 = 0x0000_0001;
pub const RNDIS_INITIALIZE: u32 = 0x0000_0002;
pub const RNDIS_QUERY: u32 = 0x0000_0004;
pub const RNDIS_SET: u32 = 0x0000_0005;
pub const RNDIS_KEEPALIVE: u32 = 0x0000_0008;
pub const RNDIS_INITIALIZE_CMPLT: u32 = 0x8000_0002;
pub const RNDIS_QUERY_CMPLT: u32 = 0x8000_0004;
pub const RNDIS_SET_CMPLT: u32 = 0x8000_0005;
pub const RNDIS_INDICATE_STATUS: u32 = 0x0000_0007;

pub const OID_802_3_PERMANENT_ADDRESS: u32 = 0x0101_0101;
pub const OID_GEN_MAXIMUM_FRAME_SIZE: u32 = 0x0001_0106;
pub const OID_GEN_CURRENT_PACKET_FILTER: u32 = 0x0001_010E;
/// Directed, all-multicast, broadcast.
pub const RNDIS_FILTER: u32 = 0x0000_0001 | 0x0000_0004 | 0x0000_0008;
/// Bytes of the header in front of every frame.
pub const RNDIS_PACKET_HDR: usize = 44;
/// The largest transfer this driver takes from the device.
pub const RNDIS_MAX_TRANSFER: u32 = 16384;

fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

pub fn rndis_initialize(id: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(24);
    for v in [RNDIS_INITIALIZE, 24, id, 1, 0, RNDIS_MAX_TRANSFER] {
        put32(&mut b, v);
    }
    b
}

pub fn rndis_query(id: u32, oid: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(28);
    for v in [RNDIS_QUERY, 28, id, oid, 0, 0, 0] {
        put32(&mut b, v);
    }
    b
}

pub fn rndis_set(id: u32, oid: u32, value: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(28 + value.len());
    for v in [RNDIS_SET, 28 + value.len() as u32, id, oid, value.len() as u32, 20, 0] {
        put32(&mut b, v);
    }
    b.extend_from_slice(value);
    b
}

/// A completion: (type, request id, status, the rest after the status).
pub fn rndis_completion(b: &[u8]) -> Option<(u32, u32, u32, &[u8])> {
    let kind = le32(b, 0)?;
    let len = (le32(b, 4)? as usize).min(b.len());
    if len < 16 {
        return None;
    }
    Some((kind, le32(b, 8)?, le32(b, 12)?, &b[16..len]))
}

/// The information a QUERY_CMPLT carries.
pub fn rndis_query_info(b: &[u8]) -> Option<&[u8]> {
    let n = le32(b, 16)? as usize;
    let at = 8 + le32(b, 20)? as usize;
    b.get(at..at + n)
}

/// What INITIALIZE_CMPLT says: the largest transfer the device takes from
/// the host, and how many frames may share one.
pub fn rndis_init_limits(b: &[u8]) -> Option<(u32, u32)> {
    Some((le32(b, 36)?, le32(b, 32)?))
}

pub fn rndis_wrap(frame: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(RNDIS_PACKET_HDR + frame.len());
    put32(&mut b, RNDIS_PACKET);
    put32(&mut b, (RNDIS_PACKET_HDR + frame.len()) as u32);
    put32(&mut b, (RNDIS_PACKET_HDR - 8) as u32);
    put32(&mut b, frame.len() as u32);
    b.resize(RNDIS_PACKET_HDR, 0);
    b.extend_from_slice(frame);
    b
}

/// The frames in a transfer of RNDIS packet messages, as ranges of it.
pub fn rndis_frames(b: &[u8]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + RNDIS_PACKET_HDR <= b.len() {
        let (Some(kind), Some(len)) = (le32(b, at), le32(b, at + 4)) else { break };
        let len = len as usize;
        if len < 8 || at + len > b.len() {
            break;
        }
        if kind == RNDIS_PACKET {
            let off = le32(b, at + 8).unwrap_or(0) as usize;
            let n = le32(b, at + 12).unwrap_or(0) as usize;
            let start = at + 8 + off;
            if n >= 14 && start + n <= at + len {
                out.push(start..start + n);
            }
        }
        at += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_functional_descriptors() {
        let header = [5u8, 0x24, 0x00, 0x10, 0x01];
        let union = [5u8, 0x24, 0x06, 0x00, 0x01];
        let ether = [13u8, 0x24, 0x0F, 0x03, 0, 0, 0, 0, 0xEA, 0x05, 0, 0, 0];
        let f = functional([&header[..], &union[..], &ether[..]].into_iter());
        assert_eq!(f, Functional { data: Some(1), mac_string: Some(3), max_segment: Some(1514) });
        assert_eq!(functional(core::iter::empty()), Functional::default());
    }

    #[test]
    fn reads_macs() {
        assert_eq!(parse_mac(b"40616CA0b1c2"), Some([0x40, 0x61, 0x6C, 0xA0, 0xB1, 0xC2]));
        assert_eq!(parse_mac(b"40616CA0b1"), None);
        assert_eq!(parse_mac(b"40616CA0b1zz"), None);
    }

    #[test]
    fn pads_whole_packets() {
        assert!(needs_pad(512, 512));
        assert!(needs_pad(1024, 512));
        assert!(!needs_pad(1514, 512));
        assert!(!needs_pad(60, 0));
    }

    #[test]
    fn ncm_round_trip() {
        let frame: Vec<u8> = (0..60u8).collect();
        let p = NtbParams { in_max: 8192, out_max: 8192, out_divisor: 4, out_remainder: 2, out_alignment: 4 };
        let b = ncm_wrap(&frame, 7, &p);
        assert_eq!(&b[0..4], b"NCMH");
        assert_eq!(u16::from_le_bytes([b[6], b[7]]), 7);
        assert_eq!(u16::from_le_bytes([b[8], b[9]]) as usize, b.len());
        let r = ncm_frames(&b);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].start % 4, 2);
        assert_eq!(&b[r[0].clone()], &frame[..]);
    }

    #[test]
    fn ncm_reads_several() {
        // A block from a device: header, two frames, then the table at the end.
        let mut b = std::vec![0u8; 12];
        let f1 = [0x11u8; 64];
        let f2 = [0x22u8; 100];
        let a1 = b.len();
        b.extend_from_slice(&f1);
        let a2 = b.len();
        b.extend_from_slice(&f2);
        let ndp = b.len();
        b.extend_from_slice(b"NCM0");
        b.extend_from_slice(&20u16.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        for (a, n) in [(a1, 64u16), (a2, 100), (0, 0)] {
            b.extend_from_slice(&(a as u16).to_le_bytes());
            b.extend_from_slice(&n.to_le_bytes());
        }
        let total = b.len() as u16;
        b[0..4].copy_from_slice(b"NCMH");
        b[4..6].copy_from_slice(&12u16.to_le_bytes());
        b[8..10].copy_from_slice(&total.to_le_bytes());
        b[10..12].copy_from_slice(&(ndp as u16).to_le_bytes());
        let r = ncm_frames(&b);
        assert_eq!(r, std::vec![a1..a1 + 64, a2..a2 + 100]);
        assert!(ncm_frames(&b[..8]).is_empty());
        let p = NtbParams::parse(&[28, 0, 1, 0, 0, 0x40, 0, 0, 4, 0, 0, 0, 4, 0, 0, 0, 0, 0x40, 0, 0, 4, 0, 0, 0, 4, 0, 0, 0]).unwrap();
        assert_eq!((p.in_max, p.out_max, p.out_divisor), (0x4000, 0x4000, 4));
    }

    #[test]
    fn rndis_messages() {
        let init = rndis_initialize(1);
        assert_eq!(init.len(), 24);
        assert_eq!(&init[0..4], &2u32.to_le_bytes());
        let set = rndis_set(3, OID_GEN_CURRENT_PACKET_FILTER, &RNDIS_FILTER.to_le_bytes());
        assert_eq!(set.len(), 32);
        assert_eq!(u32::from_le_bytes([set[20], set[21], set[22], set[23]]), 20);
        // A QUERY_CMPLT with a MAC address.
        let mut q = std::vec::Vec::new();
        for v in [RNDIS_QUERY_CMPLT, 30, 2, 0, 6, 16] {
            q.extend_from_slice(&v.to_le_bytes());
        }
        q.extend_from_slice(&[0x40, 0x54, 0, 0x12, 0x34, 0x56]);
        let (kind, id, status, _) = rndis_completion(&q).unwrap();
        assert_eq!((kind, id, status), (RNDIS_QUERY_CMPLT, 2, 0));
        assert_eq!(rndis_query_info(&q), Some(&[0x40, 0x54, 0, 0x12, 0x34, 0x56][..]));
    }

    #[test]
    fn rndis_packets() {
        let f1: Vec<u8> = (0..60u8).collect();
        let f2: Vec<u8> = (0..90u8).rev().collect();
        let mut b = rndis_wrap(&f1);
        let at = b.len();
        b.extend_from_slice(&rndis_wrap(&f2));
        let r = rndis_frames(&b);
        assert_eq!(r.len(), 2);
        assert_eq!(&b[r[0].clone()], &f1[..]);
        assert_eq!(&b[r[1].clone()], &f2[..]);
        assert_eq!(r[1].start, at + RNDIS_PACKET_HDR);
        assert!(rndis_frames(&b[..30]).is_empty());
    }
}
