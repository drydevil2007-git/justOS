//! Between 802.11 frames, which justOS's station sends and expects, and
//! what the firmware wants: Ethernet frames, commands, events.

use crate::{be16, cmd::Found, le16};
use alloc::vec::Vec;

/// What the station asks with a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Tx<'a> {
    /// Is this network (None: any) here?
    Probe(Option<&'a [u8]>),
    /// Open authentication with an access point.
    Auth([u8; 6]),
    /// Another kind of it, which the firmware does not do for us.
    AuthOther([u8; 6], u16),
    /// Joins a network: access point, name, RSN element with its header.
    Assoc { bssid: [u8; 6], ssid: &'a [u8], rsn: Option<&'a [u8]> },
    /// Leaves it, for this reason.
    Leave { bssid: [u8; 6], reason: u16 },
    /// Data: Ethernet header, payload, priority.
    Data { eth: [u8; 14], payload: &'a [u8], prio: u8 },
    /// Nothing the firmware needs to know.
    Nothing,
}

/// The elements of a management frame, each with its header.
fn element(mut b: &[u8], id: u8) -> Option<&[u8]> {
    while b.len() >= 2 {
        let n = 2 + usize::from(b[1]);
        let e = b.get(..n)?;
        if e[0] == id {
            return Some(e);
        }
        b = &b[n..];
    }
    None
}

pub fn from_station(f: &[u8]) -> Option<Tx<'_>> {
    let body = f.get(24..)?;
    let bssid: [u8; 6] = f[4..10].try_into().ok()?;
    Some(match f[0] {
        0x40 => Tx::Probe(element(body, 0).map(|e| &e[2..]).filter(|e| !e.is_empty() && e.len() <= 32)),
        0xB0 => match (le16(body, 0), le16(body, 2)) {
            (0, 1) => Tx::Auth(bssid),
            (a, _) => Tx::AuthOther(bssid, a),
        },
        0x00 => {
            let e = body.get(4..)?;
            Tx::Assoc { bssid, ssid: &element(e, 0)?[2..], rsn: element(e, 48) }
        }
        0xA0 | 0xC0 => Tx::Leave { bssid, reason: le16(body, 0) },
        0x08 | 0x88 => {
            if f[1] & 3 != 1 {
                return None; // not to an access point
            }
            let (prio, body) = if f[0] == 0x88 { (*body.first()? & 7, body.get(2..)?) } else { (0, body) };
            let mut eth = [0; 14];
            eth[..6].copy_from_slice(&f[16..22]);
            eth[6..12].copy_from_slice(&f[10..16]);
            let payload = match body {
                [0xAA, 0xAA, 3, 0, 0, 0 | 0xF8, a, b, rest @ ..] => {
                    eth[12..].copy_from_slice(&[*a, *b]);
                    rest
                }
                b => {
                    eth[12..].copy_from_slice(&(b.len() as u16).to_be_bytes());
                    b
                }
            };
            if body.is_empty() {
                return Some(Tx::Nothing);
            }
            Tx::Data { eth, payload, prio }
        }
        _ => Tx::Nothing,
    })
}

/// Writes the frames the station expects to hear.
pub struct Writer {
    pub mac: [u8; 6],
    seq: u16,
}

impl Writer {
    pub fn new(mac: [u8; 6]) -> Writer {
        Writer { mac, seq: 0 }
    }

    fn head(&mut self, fc: [u8; 2], a1: &[u8], a2: &[u8], a3: &[u8]) -> Vec<u8> {
        self.seq = (self.seq + 1) & 0xFFF;
        let mut f = Vec::with_capacity(64);
        f.extend_from_slice(&fc);
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(a1);
        f.extend_from_slice(a2);
        f.extend_from_slice(a3);
        f.extend_from_slice(&(self.seq << 4).to_le_bytes());
        f
    }

    /// The answer of a network found.
    pub fn probe_response(&mut self, n: &Found<'_>) -> Vec<u8> {
        let mac = self.mac;
        let mut f = self.head([0x50, 0], &mac, &n.bssid, &n.bssid);
        f.extend_from_slice(&[0; 8]);
        f.extend_from_slice(&n.interval.to_le_bytes());
        f.extend_from_slice(&n.capability.to_le_bytes());
        if element(n.elements, 0).is_none() {
            f.extend_from_slice(&[0, n.ssid.len() as u8]);
            f.extend_from_slice(n.ssid);
        }
        f.extend_from_slice(n.elements);
        f
    }

    pub fn auth(&mut self, bssid: &[u8; 6], alg: u16, status: u16) -> Vec<u8> {
        let mac = self.mac;
        let mut f = self.head([0xB0, 0], &mac, bssid, bssid);
        for v in [alg, 2, status] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        f
    }

    pub fn assoc(&mut self, bssid: &[u8; 6], status: u16) -> Vec<u8> {
        let mac = self.mac;
        let mut f = self.head([0x10, 0], &mac, bssid, bssid);
        let aid = if status == 0 { 0xC001 } else { 0 };
        for v in [0x0001, status, aid] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        f.extend_from_slice(&[1, 4, 0x82, 0x84, 0x8B, 0x96]);
        f
    }

    pub fn deauth(&mut self, bssid: &[u8; 6], reason: u16) -> Vec<u8> {
        let mac = self.mac;
        let mut f = self.head([0xC0, 0], &mac, bssid, bssid);
        f.extend_from_slice(&reason.to_le_bytes());
        f
    }

    /// An Ethernet frame received, as the access point sent it.
    pub fn data(&mut self, bssid: &[u8; 6], eth: &[u8]) -> Option<Vec<u8>> {
        if eth.len() < 14 {
            return None;
        }
        let mut f = self.head([0x08, 0x02], &eth[..6], bssid, &eth[6..12]);
        if be16(eth, 12) >= 0x600 {
            f.extend_from_slice(&[0xAA, 0xAA, 3, 0, 0, 0]);
            f.extend_from_slice(&eth[12..]);
        } else {
            f.extend_from_slice(&eth[14..]);
        }
        Some(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AP: [u8; 6] = [2, 0, 0, 0, 0, 1];
    const ME: [u8; 6] = [2, 0, 0, 0, 0, 2];

    fn frame(fc: u16, a1: &[u8; 6], a3: &[u8; 6], body: &[u8]) -> Vec<u8> {
        let mut f = fc.to_le_bytes().to_vec();
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(a1);
        f.extend_from_slice(&ME);
        f.extend_from_slice(a3);
        f.extend_from_slice(&[0x10, 0]);
        f.extend_from_slice(body);
        f
    }

    #[test]
    fn what_the_station_sends() {
        let b = [0xFF; 6];
        assert_eq!(from_station(&frame(0x40, &b, &b, b"\0\0\x01\x01\x82")), Some(Tx::Probe(None)));
        assert_eq!(from_station(&frame(0x40, &b, &b, b"\0\x04casa")), Some(Tx::Probe(Some(b"casa"))));
        assert_eq!(from_station(&frame(0xB0, &AP, &AP, &[0, 0, 1, 0, 0, 0])), Some(Tx::Auth(AP)));
        assert_eq!(from_station(&frame(0xB0, &AP, &AP, &[3, 0, 1, 0, 0, 0])), Some(Tx::AuthOther(AP, 3)));
        let f = frame(0, &AP, &AP, b"\x31\x04\x0a\0\0\x04casa\x01\x01\x82\x30\x02\x01\0");
        assert_eq!(from_station(&f), Some(Tx::Assoc { bssid: AP, ssid: b"casa", rsn: Some(b"\x30\x02\x01\0") }));
        assert_eq!(from_station(&frame(0xC0, &AP, &AP, &[3, 0])), Some(Tx::Leave { bssid: AP, reason: 3 }));
        let f = frame(0x0188, &AP, &b, b"\x07\0\xaa\xaa\x03\0\0\0\x08\0ping");
        let Some(Tx::Data { eth, payload, prio }) = from_station(&f) else { panic!() };
        assert_eq!((&eth[..6], &eth[6..12], &eth[12..], payload, prio), (&b[..], &ME[..], &[8, 0][..], &b"ping"[..], 7));
        assert_eq!(from_station(&f[..20]), None);
    }

    #[test]
    fn data_there_and_back() {
        let mut w = Writer::new(ME);
        let mut eth = Vec::new();
        eth.extend_from_slice(&ME);
        eth.extend_from_slice(&[9; 6]);
        eth.extend_from_slice(b"\x86\xddciao");
        let f = w.data(&AP, &eth).unwrap();
        assert_eq!((&f[..2], &f[4..10], &f[10..16], &f[16..22]), (&[8, 2][..], &ME[..], &AP[..], &[9; 6][..]));
        assert_eq!(&f[24..], b"\xaa\xaa\x03\0\0\0\x86\xddciao");
        assert!(w.data(&AP, &eth[..13]).is_none());
        assert_ne!(f[22..24], w.data(&AP, &eth).unwrap()[22..24]);
    }

    #[test]
    fn hidden_name() {
        let mut w = Writer::new(ME);
        let mut n = Found { bssid: AP, interval: 100, capability: 0x11, ssid: b"casa", channel: Some(1), rssi: -4, elements: b"\x03\x01\x01" };
        assert_eq!(&w.probe_response(&n)[24 + 12..], b"\0\x04casa\x03\x01\x01");
        n.elements = b"\0\x01x";
        assert_eq!(&w.probe_response(&n)[24 + 12..], b"\0\x01x");
    }
}
