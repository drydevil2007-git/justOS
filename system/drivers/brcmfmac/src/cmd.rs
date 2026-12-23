//! The firmware's commands, the data they take, and its events.

use crate::{be16, be32, le16, le32, put};
use alloc::vec::Vec;

pub const GET_VERSION: u32 = 1;
pub const UP: u32 = 2;
pub const SET_INFRA: u32 = 20;
pub const SET_SSID: u32 = 26;
pub const DISASSOC: u32 = 52;
pub const SET_PM: u32 = 86;
pub const SCB_AUTHORIZE: u32 = 121;
pub const SET_SCAN_CHANNEL_TIME: u32 = 185;
pub const SET_SCAN_UNASSOC_TIME: u32 = 187;
pub const SET_FAKEFRAG: u32 = 219;
pub const SET_SCAN_PASSIVE_TIME: u32 = 258;
pub const GET_VAR: u32 = 262;
pub const SET_VAR: u32 = 263;

/// The buffer of a named variable: its name, then its value.
pub fn var(name: &str, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(name.len() + 1 + data.len());
    v.extend_from_slice(name.as_bytes());
    v.push(0);
    v.extend_from_slice(data);
    v
}

fn ssid_le(ssid: &[u8]) -> [u8; 36] {
    let mut b = [0; 36];
    let n = ssid.len().min(32);
    b[0] = n as u8;
    b[4..4 + n].copy_from_slice(&ssid[..n]);
    b
}

/// A 20 MHz channel in the firmware's numbering; `ac` for the chips that
/// use the one of 802.11ac.
pub fn chanspec(ch: u8, ac: bool) -> u16 {
    let five = ch > 14;
    u16::from(ch)
        | match (ac, five) {
            (true, false) => 0x1000,
            (true, true) => 0xD000,
            (false, false) => 0x2B00,
            (false, true) => 0x1B00,
        }
}

/// The "escan" variable: look for networks on one channel, asking for
/// `ssid` too when it is given. `v2` for the firmwares that have "scan_ver".
pub fn escan(ch: u8, ac: bool, ssid: Option<&[u8]>, sync: u16, v2: bool) -> Vec<u8> {
    let names = 1 + u32::from(ssid.is_some());
    let mut p = Vec::new();
    p.extend_from_slice(&ssid_le(&[]));
    p.extend_from_slice(&[0xFF; 6]);
    if v2 {
        p.extend_from_slice(&[2, 0]); // any kind of network
        p.extend_from_slice(&0u32.to_le_bytes());
    } else {
        p.extend_from_slice(&[2, 0]); // the same, active
    }
    p.extend_from_slice(&[0xFF; 16]); // probes and times: the usual ones
    p.extend_from_slice(&(1 | names << 16).to_le_bytes());
    p.extend_from_slice(&chanspec(ch, ac).to_le_bytes());
    p.extend_from_slice(&[0; 2]);
    p.extend_from_slice(&ssid_le(&[]));
    if let Some(s) = ssid {
        p.extend_from_slice(&ssid_le(s));
    }
    let mut v = Vec::new();
    v.extend_from_slice(&if v2 { 2u32 } else { 1 }.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // start
    v.extend_from_slice(&sync.to_le_bytes());
    if v2 {
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&(p.len() as u16 + 4).to_le_bytes());
    }
    v.extend_from_slice(&p);
    v
}

/// The "join" variable: the network, one access point and its channel.
pub fn join(ssid: &[u8], bssid: &[u8; 6], spec: u16) -> Vec<u8> {
    let mut v = ssid_le(ssid).to_vec();
    v.extend_from_slice(&[0xFF, 0, 0, 0]);
    // Probes, then the time to listen on the channel: longer than usual, as
    // Linux does, to hear a beacon even beside other radios.
    for t in [320i32 / 20, 320, 400, -1] {
        v.extend_from_slice(&t.to_le_bytes());
    }
    v.extend_from_slice(&one_ap(bssid, spec));
    v
}

fn one_ap(bssid: &[u8; 6], spec: u16) -> [u8; 16] {
    let mut b = [0; 16];
    put(&mut b, 0, bssid);
    b[8] = 1;
    put(&mut b, 12, &spec.to_le_bytes());
    b
}

/// The same for the SET_SSID command, for firmwares without "join".
pub fn join_old(ssid: &[u8], bssid: &[u8; 6], spec: u16) -> Vec<u8> {
    let mut v = ssid_le(ssid).to_vec();
    v.extend_from_slice(&one_ap(bssid, spec));
    v
}

/// The security of a network as the firmware wants it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Security {
    /// The key management, for "wpa_auth".
    pub auth: u32,
    /// The ciphers, for "wsec".
    pub ciphers: u32,
}

/// Reads an RSN element (with its two bytes of header).
pub fn security(rsn: &[u8]) -> Option<Security> {
    let cipher = |o: usize| match rsn.get(o..o + 4)? {
        [0, 0x0F, 0xAC, 2] => Some(2),
        [0, 0x0F, 0xAC, 4] => Some(4),
        _ => None,
    };
    let group = cipher(4)?;
    let n = usize::from(le16(rsn, 8));
    if n == 0 {
        return None;
    }
    let pair = cipher(10)?;
    let at = 10 + 4 * n + 2;
    let auth = match rsn.get(at..at + 4)? {
        [0, 0x0F, 0xAC, 1] => 0x40,
        [0, 0x0F, 0xAC, 2] => 0x80,
        [0, 0x0F, 0xAC, 5] => 0x1000,
        [0, 0x0F, 0xAC, 6] => 0x8000,
        _ => return None,
    };
    Some(Security { auth, ciphers: group | pair })
}

/// The "wsec_key" variable. `peer` is the access point for its own key,
/// None for the group's.
pub fn key(index: u8, key: &[u8], tkip: bool, peer: Option<&[u8; 6]>, rsc: u64) -> [u8; 164] {
    let mut b = [0; 164];
    let n = key.len().min(32);
    b[0] = index;
    b[4] = n as u8;
    b[8..8 + n].copy_from_slice(&key[..n]);
    if tkip && n == 32 {
        // The two Michael keys the other way round.
        b[24..32].copy_from_slice(&key[24..32]);
        b[32..40].copy_from_slice(&key[16..24]);
    }
    b[112] = if tkip { 2 } else { 4 };
    if peer.is_none() {
        b[116] = 2; // the network's key
        b[132] = 1;
        put(&mut b, 140, &((rsc >> 16) as u32).to_le_bytes());
        put(&mut b, 144, &(rsc as u16).to_le_bytes());
    }
    if let Some(p) = peer {
        put(&mut b, 156, p);
    }
    b
}

pub const EV_SET_SSID: u32 = 0;
pub const EV_DEAUTH: u32 = 5;
pub const EV_DEAUTH_IND: u32 = 6;
pub const EV_DISASSOC: u32 = 11;
pub const EV_DISASSOC_IND: u32 = 12;
pub const EV_LINK: u32 = 16;
pub const EV_ESCAN: u32 = 69;
/// The events asked for.
pub const EVENTS: [u32; 7] = [EV_SET_SSID, EV_DEAUTH, EV_DEAUTH_IND, EV_DISASSOC, EV_DISASSOC_IND, EV_LINK, EV_ESCAN];

pub const NO_NETWORKS: u32 = 3;
pub const PARTIAL: u32 = 8;

#[derive(Debug, PartialEq, Eq)]
pub struct Event<'a> {
    pub kind: u32,
    pub flags: u16,
    pub status: u32,
    pub reason: u32,
    pub addr: [u8; 6],
    pub data: &'a [u8],
}

/// Reads an event out of the Ethernet frame it comes in.
pub fn event(f: &[u8]) -> Option<Event<'_>> {
    const DATA: usize = 24 + 48;
    if f.len() < DATA || be16(f, 12) != 0x886C || f[19..22] != [0, 0x10, 0x18] || be16(f, 22) != 1 {
        return None;
    }
    let m = &f[24..];
    let len = be32(m, 20) as usize;
    Some(Event {
        kind: be32(m, 4),
        flags: be16(m, 2),
        status: be32(m, 8),
        reason: be32(m, 12),
        addr: m[24..30].try_into().ok()?,
        data: f[DATA..].get(..len)?,
    })
}

/// A network found.
#[derive(Debug, PartialEq, Eq)]
pub struct Found<'a> {
    pub bssid: [u8; 6],
    pub interval: u16,
    pub capability: u16,
    pub ssid: &'a [u8],
    pub channel: Option<u8>,
    pub rssi: i8,
    pub elements: &'a [u8],
}

/// The networks in the data of an ESCAN event.
pub fn found(data: &[u8]) -> Vec<Found<'_>> {
    let mut v = Vec::new();
    let mut at = 12;
    for _ in 0..le16(data, 10) {
        let Some(b) = data.get(at..) else { break };
        let len = le32(b, 4) as usize;
        if len < 126 || len > b.len() {
            break;
        }
        let b = &b[..len];
        let (ie, n) = (usize::from(le16(b, 116)), le32(b, 120) as usize);
        let spec = le16(b, 72);
        // The control channel; else a channel of 20 MHz names itself.
        let channel = match b[88] {
            0 if spec & 0x3800 == 0x1000 || spec & 0x0C00 == 0x0800 => Some(spec as u8),
            0 => None,
            c => Some(c),
        };
        v.push(Found {
            bssid: [b[8], b[9], b[10], b[11], b[12], b[13]],
            interval: le16(b, 14),
            capability: le16(b, 16),
            ssid: &b[19..19 + usize::from(b[18].min(32))],
            channel,
            rssi: (le16(b, 78) as i16).clamp(-128, 0) as i8,
            elements: ie.checked_add(n).and_then(|e| b.get(ie..e)).unwrap_or(&[]),
        });
        at += len;
    }
    v
}

/// The pieces of a "clmload" (the table of what each country allows).
pub fn clm(blob: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    const PIECE: usize = 1400;
    let n = blob.len().div_ceil(PIECE);
    blob.chunks(PIECE).enumerate().map(move |(i, c)| {
        let flags = 1u16 << 12 | if i == 0 { 2 } else { 0 } | if i + 1 == n { 4 } else { 0 };
        let mut v = Vec::new();
        v.extend_from_slice(&flags.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&(c.len() as u32).to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(c);
        v
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        // As a C compiler lays out Linux's structures.
        assert_eq!(escan(6, true, None, 1, false).len(), 8 + 64 + 4 + 36);
        assert_eq!(escan(6, true, Some(b"x"), 1, true).len(), 8 + 4 + 68 + 4 + 72);
        assert_eq!(join(b"casa", &[1; 6], 0x1006).len(), 36 + 20 + 16);
        assert_eq!(join_old(b"casa", &[1; 6], 0x1006).len(), 36 + 16);
        let e = escan(36, false, Some(b"casa"), 0x1234, false);
        assert_eq!((le32(&e, 0), le16(&e, 4), le16(&e, 6), le32(&e, 8 + 60), le16(&e, 8 + 64)), (1, 1, 0x1234, 0x2_0001, 0x1B24));
        assert_eq!(&e[8 + 68 + 36..][..8], b"\x04\0\0\0casa");
        assert_eq!(chanspec(36, true), 0xD024);
    }

    #[test]
    fn rsn() {
        let mut e = *b"\x30\x14\x01\0\0\x0f\xac\x02\x01\0\0\x0f\xac\x04\x01\0\0\x0f\xac\x02\0\0";
        assert_eq!(security(&e), Some(Security { auth: 0x80, ciphers: 6 }));
        e[19] = 8; // SAE
        assert_eq!(security(&e), None);
        assert_eq!(security(&e[..12]), None);
    }

    #[test]
    fn keys() {
        let k: [u8; 32] = core::array::from_fn(|i| i as u8);
        let g = key(1, &k[..16], false, None, 0x0605_0403_0201);
        assert_eq!((g[0], g[4], g[8 + 15], g[112], g[116], g[132]), (1, 16, 15, 4, 2, 1));
        assert_eq!((le32(&g, 140), le16(&g, 144), &g[156..162]), (0x0605_0403, 0x0201, &[0; 6][..]));
        let t = key(0, &k, true, Some(&[7; 6]), 0);
        assert_eq!((t[8 + 16], t[8 + 24], t[112], t[116], t[156]), (24, 16, 2, 0, 7));
    }

    #[test]
    fn events_and_networks() {
        let mut bss = alloc::vec![0u8; 128];
        bss[4] = 128 + 6;
        bss[8..14].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        bss[14] = 100;
        bss[16] = 0x11;
        bss[18] = 4;
        bss[19..23].copy_from_slice(b"casa");
        bss[78..80].copy_from_slice(&(-40i16).to_le_bytes());
        bss[88] = 11;
        bss[116] = 128;
        bss[120] = 6;
        bss.extend_from_slice(b"\0\x04casa");
        let mut f = alloc::vec![0u8; 72];
        f[12] = 0x88;
        f[13] = 0x6C;
        f[20] = 0x10;
        f[21] = 0x18;
        f[23] = 1;
        f[24 + 7] = 69;
        f[24 + 11] = 8;
        f[24 + 22..24 + 24].copy_from_slice(&(12 + bss.len() as u16).to_be_bytes());
        f.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0x34, 0x12, 1, 0]);
        f.extend_from_slice(&bss);
        let e = event(&f).unwrap();
        assert_eq!((e.kind, e.status), (EV_ESCAN, PARTIAL));
        let n = found(e.data);
        assert_eq!(n.len(), 1);
        assert_eq!((n[0].ssid, n[0].channel, n[0].rssi, n[0].elements), (&b"casa"[..], Some(11), -40, &b"\0\x04casa"[..]));
        // Cut short, anywhere: nothing, and no panic.
        for i in 0..f.len() {
            assert!(event(&f[..i]).is_none());
            let _ = found(&e.data[..i.min(e.data.len())]);
        }
    }

    #[test]
    fn country_table() {
        let blob = alloc::vec![9u8; 3000];
        let v: Vec<_> = clm(&blob).collect();
        assert_eq!(v.iter().map(|p| (le16(p, 0), le32(p, 4))).collect::<Vec<_>>(), [(0x1002, 1400), (0x1000, 1400), (0x1004, 200)]);
    }
}
