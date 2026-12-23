//! SDP (core spec vol 3, part B): our server, with one record (the A2DP
//! source: headphones that connect by themselves look for it), and the
//! client query that finds a device's A2DP sink.
//!
//! The HID descriptor query is in `classic`.

use super::l2cap::{self, PSM_AVDTP, PSM_SDP};
use alloc::vec::Vec;

const ERROR_RSP: u8 = 0x01;
const SEARCH_REQ: u8 = 0x02;
const SEARCH_RSP: u8 = 0x03;
const ATTR_REQ: u8 = 0x04;
const ATTR_RSP: u8 = 0x05;
const SEARCH_ATTR_REQ: u8 = 0x06;
const SEARCH_ATTR_RSP: u8 = 0x07;

pub const UUID_L2CAP: u16 = 0x0100;
pub const UUID_AVDTP: u16 = 0x0019;
pub const UUID_AUDIO_SOURCE: u16 = 0x110A;
pub const UUID_AUDIO_SINK: u16 = 0x110B;
pub const UUID_A2DP: u16 = 0x110D;
const UUID_AVCTP: u16 = 0x0017;
const UUID_AVRCP_TARGET: u16 = 0x110C;
const UUID_AVRCP: u16 = 0x110E;
const UUID_AVRCP_CONTROLLER: u16 = 0x110F;
const UUID_PUBLIC_BROWSE: u16 = 0x1002;
const UUID_RFCOMM: u16 = 0x0003;
pub const UUID_HANDSFREE: u16 = 0x111E;
const UUID_HANDSFREE_AG: u16 = 0x111F;
const UUID_GENERIC_AUDIO: u16 = 0x1203;

/// AVDTP and A2DP 1.3.
const VERSION: u16 = 0x0103;

const RECORD_HANDLE: u32 = 0x0001_0001;

// ----------------------------------------------------------------------------
// Data elements

fn uuid16(v: &mut Vec<u8>, u: u16) {
    v.push(0x19);
    v.extend_from_slice(&u.to_be_bytes());
}

fn uint16(v: &mut Vec<u8>, x: u16) {
    v.push(0x09);
    v.extend_from_slice(&x.to_be_bytes());
}

/// A sequence of what `f` writes.
fn seq(v: &mut Vec<u8>, f: impl FnOnce(&mut Vec<u8>)) {
    let mut inner = Vec::new();
    f(&mut inner);
    if inner.len() < 256 {
        v.extend_from_slice(&[0x35, inner.len() as u8]);
    } else {
        v.push(0x36);
        v.extend_from_slice(&(inner.len() as u16).to_be_bytes());
    }
    v.extend_from_slice(&inner);
}

/// A data element at the start of `b`: (type, header length, data length).
fn element(b: &[u8]) -> Option<(u8, usize, usize)> {
    let d = *b.first()?;
    let (kind, size) = (d >> 3, d & 7);
    let (head, len) = match size {
        0 if kind == 0 => (1, 0),
        0..=4 => (1, 1usize << size),
        5 => (2, *b.get(1)? as usize),
        6 => (3, u16::from_be_bytes([*b.get(1)?, *b.get(2)?]) as usize),
        _ => (5, u32::from_be_bytes(b.get(1..5)?.try_into().ok()?) as usize),
    };
    (b.len() >= head + len).then_some((kind, head, len))
}

/// The elements in the sequence at the start of `b`, and what follows it.
fn items(b: &[u8]) -> Option<(Vec<&[u8]>, &[u8])> {
    let (kind, head, len) = element(b)?;
    if kind != 6 {
        return None;
    }
    let mut body = &b[head..head + len];
    let mut out = Vec::new();
    while !body.is_empty() {
        let (_, h, l) = element(body)?;
        out.push(&body[..h + l]);
        body = &body[h + l..];
    }
    Some((out, &b[head + len..]))
}

/// A UUID element as 16 bits (128-bit ones on the Bluetooth base).
fn uuid_of(e: &[u8]) -> Option<u32> {
    match e.first()? {
        0x19 => Some(u16::from_be_bytes([e[1], e[2]]) as u32),
        0x1A => Some(u32::from_be_bytes(e.get(1..5)?.try_into().ok()?)),
        0x1C if e.len() >= 17 && e[5..17] == [0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB] => {
            Some(u32::from_be_bytes(e[1..5].try_into().ok()?))
        }
        _ => None,
    }
}

// ----------------------------------------------------------------------------
// The server

/// Our record, attribute by attribute (id, value), ids rising.
fn record_a2dp() -> Vec<(u16, Vec<u8>)> {
    let mut attrs = Vec::new();
    let mut v = alloc::vec![0x0A];
    v.extend_from_slice(&RECORD_HANDLE.to_be_bytes());
    attrs.push((0x0000, v));
    let mut v = Vec::new();
    seq(&mut v, |s| uuid16(s, UUID_AUDIO_SOURCE));
    attrs.push((0x0001, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        seq(s, |p| {
            uuid16(p, UUID_L2CAP);
            uint16(p, PSM_AVDTP);
        });
        seq(s, |p| {
            uuid16(p, UUID_AVDTP);
            uint16(p, VERSION);
        });
    });
    attrs.push((0x0004, v));
    let mut v = Vec::new();
    seq(&mut v, |s| uuid16(s, UUID_PUBLIC_BROWSE));
    attrs.push((0x0005, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        seq(s, |p| {
            uuid16(p, UUID_A2DP);
            uint16(p, VERSION);
        })
    });
    attrs.push((0x0009, v));
    let name = b"justOS Audio";
    let mut v = alloc::vec![0x25, name.len() as u8];
    v.extend_from_slice(name);
    attrs.push((0x0100, v));
    let mut v = Vec::new();
    uint16(&mut v, 0x0001); // a player
    attrs.push((0x0311, v));
    attrs
}

/// An AVRCP record: the target (category 1, a player: it takes the
/// headphones' buttons) or the controller (category 2, a volume: it sets
/// the headphones' volume).
fn record_avrcp(handle: u32, controller: bool) -> Vec<(u16, Vec<u8>)> {
    let mut attrs = Vec::new();
    let mut v = alloc::vec![0x0A];
    v.extend_from_slice(&handle.to_be_bytes());
    attrs.push((0x0000, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        if controller {
            uuid16(s, UUID_AVRCP);
            uuid16(s, UUID_AVRCP_CONTROLLER);
        } else {
            uuid16(s, UUID_AVRCP_TARGET);
        }
    });
    attrs.push((0x0001, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        seq(s, |p| {
            uuid16(p, UUID_L2CAP);
            uint16(p, l2cap::PSM_AVCTP);
        });
        seq(s, |p| {
            uuid16(p, UUID_AVCTP);
            uint16(p, 0x0104);
        });
    });
    attrs.push((0x0004, v));
    let mut v = Vec::new();
    seq(&mut v, |s| uuid16(s, UUID_PUBLIC_BROWSE));
    attrs.push((0x0005, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        seq(s, |p| {
            uuid16(p, UUID_AVRCP);
            uint16(p, 0x0106);
        })
    });
    attrs.push((0x0009, v));
    let name: &[u8] = if controller { b"justOS Remote" } else { b"justOS Player" };
    let mut v = alloc::vec![0x25, name.len() as u8];
    v.extend_from_slice(name);
    attrs.push((0x0100, v));
    let mut v = Vec::new();
    uint16(&mut v, if controller { 0x0002 } else { 0x0001 });
    attrs.push((0x0311, v));
    attrs
}

/// A record: its handle, the UUIDs a search finds it by, its attributes.
type Record = (u32, &'static [u16], Vec<(u16, Vec<u8>)>);

/// The hands-free audio gateway (HFP 1.8): RFCOMM channel
/// [`hfp::AG_CHANNEL`], no optional features.
fn record_hfp_ag(handle: u32) -> Vec<(u16, Vec<u8>)> {
    let mut attrs = Vec::new();
    let mut v = alloc::vec![0x0A];
    v.extend_from_slice(&handle.to_be_bytes());
    attrs.push((0x0000, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        uuid16(s, UUID_HANDSFREE_AG);
        uuid16(s, UUID_GENERIC_AUDIO);
    });
    attrs.push((0x0001, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        seq(s, |p| uuid16(p, UUID_L2CAP));
        seq(s, |p| {
            uuid16(p, UUID_RFCOMM);
            p.extend_from_slice(&[0x08, super::hfp::AG_CHANNEL]);
        });
    });
    attrs.push((0x0004, v));
    let mut v = Vec::new();
    seq(&mut v, |s| uuid16(s, UUID_PUBLIC_BROWSE));
    attrs.push((0x0005, v));
    let mut v = Vec::new();
    seq(&mut v, |s| {
        seq(s, |p| {
            uuid16(p, UUID_HANDSFREE);
            uint16(p, 0x0108);
        })
    });
    attrs.push((0x0009, v));
    let name = b"Voice Gateway";
    let mut v = alloc::vec![0x25, name.len() as u8];
    v.extend_from_slice(name);
    attrs.push((0x0100, v));
    attrs.push((0x0301, alloc::vec![0x08, 0x01])); // can reject calls
    let mut v = Vec::new();
    uint16(&mut v, 0);
    attrs.push((0x0311, v));
    attrs
}

/// Our records.
fn records() -> [Record; 4] {
    [
        (RECORD_HANDLE, &[UUID_AUDIO_SOURCE, UUID_L2CAP, UUID_AVDTP, UUID_PUBLIC_BROWSE, UUID_A2DP], record_a2dp()),
        (
            RECORD_HANDLE + 1,
            &[UUID_AVRCP_TARGET, UUID_L2CAP, UUID_AVCTP, UUID_PUBLIC_BROWSE, UUID_AVRCP],
            record_avrcp(RECORD_HANDLE + 1, false),
        ),
        (
            RECORD_HANDLE + 2,
            &[UUID_AVRCP, UUID_AVRCP_CONTROLLER, UUID_L2CAP, UUID_AVCTP, UUID_PUBLIC_BROWSE],
            record_avrcp(RECORD_HANDLE + 2, true),
        ),
        (
            RECORD_HANDLE + 3,
            &[UUID_HANDSFREE_AG, UUID_GENERIC_AUDIO, UUID_L2CAP, UUID_RFCOMM, UUID_PUBLIC_BROWSE, UUID_HANDSFREE],
            record_hfp_ag(RECORD_HANDLE + 3),
        ),
    ]
}

/// Whether a record with these UUIDs has all those of a search pattern.
fn matches(uuids: &[u16], pattern: &[&[u8]]) -> Option<bool> {
    let mut all = !pattern.is_empty();
    for e in pattern {
        let u = uuid_of(e)?;
        all &= uuids.iter().any(|&x| x as u32 == u);
    }
    Some(all)
}

/// The attributes of our record that an attribute id list asks for, as
/// one sequence.
fn attributes(record: &[(u16, Vec<u8>)], list: &[&[u8]]) -> Option<Vec<u8>> {
    let mut ranges = Vec::new();
    for e in list {
        match e.first()? {
            0x09 => {
                let id = u16::from_be_bytes([e[1], e[2]]);
                ranges.push((id, id));
            }
            0x0A => ranges.push((u16::from_be_bytes([e[1], e[2]]), u16::from_be_bytes([e[3], e[4]]))),
            _ => return None,
        }
    }
    let mut out = Vec::new();
    seq(&mut out, |s| {
        for (id, value) in record {
            if ranges.iter().any(|&(a, b)| (a..=b).contains(id)) {
                uint16(s, *id);
                s.extend_from_slice(value);
            }
        }
    });
    Some(out)
}

/// An answer that may not fit in `max` bytes: the part from the offset the
/// continuation state gives, and the state for the rest.
fn part(all: &[u8], cont: &[u8], max: usize) -> Option<(Vec<u8>, Vec<u8>)> {
    let from = match cont {
        [0] => 0,
        [2, hi, lo] => u16::from_be_bytes([*hi, *lo]) as usize,
        _ => return None,
    };
    if from > all.len() {
        return None;
    }
    let to = (from + max.max(7)).min(all.len());
    let state = if to < all.len() { alloc::vec![2, (to >> 8) as u8, to as u8] } else { alloc::vec![0] };
    Some((all[from..to].to_vec(), state))
}

fn pdu(code: u8, tid: &[u8], params: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![code];
    v.extend_from_slice(tid);
    v.extend_from_slice(&(params.len() as u16).to_be_bytes());
    v.extend_from_slice(params);
    v
}

/// The answer to a request the other side sent on its SDP channel.
pub fn serve(req: &[u8]) -> Vec<u8> {
    let tid = req.get(1..3).unwrap_or(&[0, 0]);
    // Invalid request syntax.
    answer(req).unwrap_or_else(|| pdu(ERROR_RSP, tid, &[0x00, 0x03]))
}

fn answer(req: &[u8]) -> Option<Vec<u8>> {
    let (code, tid) = (*req.first()?, req.get(1..3)?);
    let len = u16::from_be_bytes([*req.get(3)?, *req.get(4)?]) as usize;
    let p = req.get(5..5 + len)?;
    match code {
        SEARCH_REQ => {
            let (pattern, rest) = items(p)?;
            let max = u16::from_be_bytes([*rest.first()?, *rest.get(1)?]);
            let mut found = Vec::new();
            for (h, uuids, _) in records() {
                if matches(uuids, &pattern)? && found.len() < max as usize {
                    found.push(h);
                }
            }
            let mut out = Vec::new();
            let n = found.len() as u16;
            out.extend_from_slice(&n.to_be_bytes());
            out.extend_from_slice(&n.to_be_bytes());
            for h in found {
                out.extend_from_slice(&h.to_be_bytes());
            }
            out.push(0);
            Some(pdu(SEARCH_RSP, tid, &out))
        }
        ATTR_REQ => {
            let handle = u32::from_be_bytes(p.get(0..4)?.try_into().ok()?);
            let Some((_, _, record)) = records().into_iter().find(|r| r.0 == handle) else {
                return Some(pdu(ERROR_RSP, tid, &[0x00, 0x02])); // invalid record handle
            };
            let max = u16::from_be_bytes([*p.get(4)?, *p.get(5)?]) as usize;
            let (list, rest) = items(&p[6..])?;
            let all = attributes(&record, &list)?;
            let (bytes, state) = part(&all, rest, max)?;
            let mut out = (bytes.len() as u16).to_be_bytes().to_vec();
            out.extend_from_slice(&bytes);
            out.extend_from_slice(&state);
            Some(pdu(ATTR_RSP, tid, &out))
        }
        SEARCH_ATTR_REQ => {
            let (pattern, rest) = items(p)?;
            let max = u16::from_be_bytes([*rest.first()?, *rest.get(1)?]) as usize;
            let (list, rest) = items(rest.get(2..)?)?;
            let mut all = Vec::new();
            let mut found = Vec::new();
            for (_, uuids, record) in records() {
                if matches(uuids, &pattern)? {
                    found.push(attributes(&record, &list)?);
                }
            }
            seq(&mut all, |s| {
                for attrs in &found {
                    s.extend_from_slice(attrs);
                }
            });
            let (bytes, state) = part(&all, rest, max)?;
            let mut out = (bytes.len() as u16).to_be_bytes().to_vec();
            out.extend_from_slice(&bytes);
            out.extend_from_slice(&state);
            Some(pdu(SEARCH_ATTR_RSP, tid, &out))
        }
        _ => Some(pdu(ERROR_RSP, tid, &[0x00, 0x03])),
    }
}

// ----------------------------------------------------------------------------
// The client

/// The A2DP sink of the device on link `handle`: the PSM its AVDTP is on
/// (25, nearly always). None: it has no sink record, or did not answer.
pub fn a2dp_sink(handle: u16) -> Option<u16> {
    psm_in(&protocols(handle, UUID_AUDIO_SINK)?)
}

/// The RFCOMM channel of the device's service `class` (the hands-free
/// unit's), from its protocol descriptor list.
pub fn rfcomm_channel(handle: u16, class: u16) -> Option<u8> {
    let all = protocols(handle, class)?;
    let (records, _) = items(&all)?;
    let rec = records.first()?;
    rec.windows(5).find(|w| w[..3] == [0x19, 0x00, 0x03] && w[3] == 0x08).map(|w| w[4])
}

/// The protocol descriptor lists of the device's records of `class`, as
/// the answers carry them (a sequence of attribute lists). None: no answer.
fn protocols(handle: u16, class: u16) -> Option<Vec<u8>> {
    let ch = l2cap::open(handle, PSM_SDP).ok()?;
    let mut all = Vec::new();
    let mut cont: Vec<u8> = alloc::vec![0];
    let mut tid: u16 = 1;
    let mut answered = false;
    for _ in 0..16 {
        // Search for the Audio Sink class, the protocol descriptor list.
        let mut params = alloc::vec![0x35, 0x03];
        uuid16(&mut params, class);
        params.extend_from_slice(&[0x02, 0x00, 0x35, 0x03]);
        uint16(&mut params, 0x0004);
        params.extend_from_slice(&cont);
        let req = pdu(SEARCH_ATTR_REQ, &tid.to_be_bytes(), &params);
        if !l2cap::chan_send(handle, ch, &req) {
            break;
        }
        let Some(rsp) = l2cap::chan_recv(handle, ch, 5000) else { break };
        if rsp.len() < 8 || rsp[0] != SEARCH_ATTR_RSP {
            break;
        }
        answered = true;
        let count = u16::from_be_bytes([rsp[5], rsp[6]]) as usize;
        let Some(lists) = rsp.get(7..7 + count) else { break };
        all.extend_from_slice(lists);
        let Some(&clen) = rsp.get(7 + count) else { break };
        if clen == 0 {
            break;
        }
        let Some(c) = rsp.get(7 + count..8 + count + clen as usize) else { break };
        cont = c.to_vec();
        tid = tid.wrapping_add(1);
    }
    l2cap::close(handle, ch);
    answered.then_some(all)
}

/// The PSM after the L2CAP UUID in a protocol descriptor list: the AVDTP
/// one when AVDTP follows, 25 when the list says no PSM.
fn psm_in(b: &[u8]) -> Option<u16> {
    // An empty list of records: no sink.
    let (records, _) = items(b)?;
    let rec = records.first()?;
    let psm = rec.windows(6).find(|w| w[..3] == [0x19, 0x01, 0x00] && w[3] == 0x09).map(|w| u16::from_be_bytes([w[4], w[5]]));
    Some(psm.unwrap_or(PSM_AVDTP))
}
