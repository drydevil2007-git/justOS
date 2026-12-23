//! The card's rings and descriptors, as numbers: the copy engine tables,
//! where each ring's registers are, the entries of the data path rings,
//! the HTT messages and the receive descriptor.
//!
//! Layouts and values follow the Linux ath11k driver (hal.h, hal_desc.h,
//! hw.c, rx_desc.h, dp.h), Copyright (c) 2018-2019 The Linux Foundation,
//! (c) 2021-2023 Qualcomm Innovation Center, Inc., BSD-3-Clause-Clear
//! licence; written again in Rust, no code copied.

use crate::wmi::le32;
use alloc::vec::Vec;

pub mod svc {
    pub const RSVD_CTRL: u32 = 0x001;
    pub const WMI_CONTROL: u32 = 0x100;
    pub const HTT_DATA: u32 = 0x300;
}

const PIPE_IN: u32 = 1;
const PIPE_OUT: u32 = 2;
const DIS_INTR: u32 = 8;

/// The copy engines as the firmware sees them: direction, entries, bytes,
/// flags.
pub const TARGET_CE: [(u32, u32, u32, u32); 9] = [
    (PIPE_OUT, 32, 2048, 0),
    (PIPE_IN, 32, 2048, 0),
    (PIPE_IN, 32, 2048, 0),
    (PIPE_OUT, 32, 2048, 0),
    (PIPE_OUT, 256, 256, DIS_INTR),
    (PIPE_IN, 32, 2048, 0),
    (3, 32, 16384, 0),
    (4, 0, 0, DIS_INTR),
    (3, 32, 16384, 0),
];

/// The host's side: source entries, buffer size, destination entries (the
/// data messages, few here, have 64 entries instead of Linux's 2048).
pub const HOST_CE: [(usize, usize, usize); 9] =
    [(16, 2048, 0), (0, 2048, 512), (0, 2048, 512), (32, 2048, 0), (64, 2048, 0), (0, 2048, 512), (0, 0, 0), (32, 2048, 0), (0, 0, 0)];

/// Service, direction, pipe.
pub const SERVICES: [(u32, u32, u32); 14] = [
    (0x104, PIPE_OUT, 3),
    (0x104, PIPE_IN, 2),
    (0x102, PIPE_OUT, 3),
    (0x102, PIPE_IN, 2),
    (0x101, PIPE_OUT, 3),
    (0x101, PIPE_IN, 2),
    (0x103, PIPE_OUT, 3),
    (0x103, PIPE_IN, 2),
    (svc::WMI_CONTROL, PIPE_OUT, 3),
    (svc::WMI_CONTROL, PIPE_IN, 2),
    (svc::RSVD_CTRL, PIPE_OUT, 0),
    (svc::RSVD_CTRL, PIPE_IN, 2),
    (svc::HTT_DATA, PIPE_OUT, 4),
    (svc::HTT_DATA, PIPE_IN, 1),
];

/// The pipe a service's messages leave by.
pub fn ul_pipe(service: u32) -> usize {
    SERVICES.iter().find(|s| s.0 == service && s.1 == PIPE_OUT).map_or(0, |s| s.2 as usize)
}

// ---------------------------------------------------------------------
// Rings

/// Ring ids: also the index of the ring's pointer in shared memory.
pub mod ring {
    pub const REO2SW1: usize = 0;
    pub const REO2TCL: usize = 4;
    pub const SW2REO: usize = 5;
    pub const REO_CMD: usize = 8;
    pub const REO_STATUS: usize = 9;
    pub const SW2TCL1: usize = 16;
    pub const TCL_CMD: usize = 24;
    pub const TCL_STATUS: usize = 25;
    pub const CE_SRC: usize = 32;
    pub const CE_DST: usize = 56;
    pub const CE_STATUS: usize = 80;
    pub const WBM_IDLE_LINK: usize = 104;
    pub const SW2WBM_RELEASE: usize = 105;
    pub const WBM2SW0: usize = 106;
    pub const WBM2SW3: usize = 109;
    /// Rings of the radio's own processor start here, `LMAC_RINGS` each.
    pub const LMAC: usize = 128;
    pub const LMAC_RINGS: usize = 15;
    pub const SW2RXDMA0_BUF: usize = 128;
    pub const SW2RXDMA1_BUF: usize = 129;
    pub const SW2RXDMA1_STATBUF: usize = 132;
    pub const RXDMA2SW0: usize = 133;
}

/// Where the registers of the two chips differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    Qca6390,
    Wcn6855,
}

pub const REO: usize = 0x00a3_8000;
pub const TCL: usize = 0x00a4_4000;
pub const WBM: usize = 0x00a3_4000;

/// The registers of a ring: its set-up block and its head pointer (the
/// tail pointer is the next word).
pub fn ring_regs(chip: Chip, id: usize) -> Option<(usize, usize)> {
    let old = chip == Chip::Qca6390;
    let pick = |a: usize, b: usize| if old { a } else { b };
    let (ce_src, ce_dst) = if old { (0xa0_0000, 0xa0_1000) } else { (0x1b8_0000, 0x1b8_1000) };
    Some(match id {
        0..=3 => (REO + 0x244 + id * 0x58, REO + 0x3030 + id * 8),
        ring::REO2TCL => (REO + pick(0x3a4, 0x454), REO + pick(0x3050, 0x3060)),
        ring::SW2REO => (REO + 0x1ec, REO + 0x3028),
        ring::REO_CMD => (REO + 0x194, REO + 0x3020),
        ring::REO_STATUS => (REO + pick(0x4ac, 0x55c), REO + pick(0x3068, 0x3078)),
        ring::SW2TCL1 => (TCL + pick(0x684, 0x690), TCL + 0x2000),
        ring::TCL_CMD => (TCL + pick(0x78c, 0x798), TCL + 0x2018),
        ring::TCL_STATUS => (TCL + pick(0x894, 0x8a0), TCL + 0x2030),
        32..=43 => {
            let b = ce_src + (id - ring::CE_SRC) * 0x2000;
            (b, b + 0x400)
        }
        56..=67 => {
            let b = ce_dst + (id - ring::CE_DST) * 0x2000;
            (b, b + 0x400)
        }
        80..=91 => {
            let b = ce_dst + (id - ring::CE_STATUS) * 0x2000;
            (b + 0x58, b + 0x408)
        }
        ring::WBM_IDLE_LINK => (WBM + pick(0x860, 0x870), WBM + 0x30b0),
        ring::SW2WBM_RELEASE => (WBM + pick(0x1d8, 0x1e8), WBM + 0x3018),
        106..=110 => {
            let n = id - ring::WBM2SW0;
            (WBM + pick(0x910, 0x920) + n * 0x58, WBM + 0x30c0 + n * 8)
        }
        _ => return None,
    })
}

/// The first of the four REO aging thresholds.
pub fn reo_aging(chip: Chip) -> usize {
    REO + if chip == Chip::Qca6390 { 0x50c } else { 0x5bc }
}

/// The table that spreads received frames over the four receive rings.
pub fn reo_hash_map(chip: Chip) -> u32 {
    (0..8).fold(0, |v, i| {
        let to = i % 4 + 1;
        v | if chip == Chip::Qca6390 { to << (i * 3 + 8) } else { to << (i * 4) }
    })
}

// ---------------------------------------------------------------------
// Buffer addresses and descriptors

/// Who gets a buffer back.
pub const RBM_IDLE_DESC: u32 = 1;
pub const RBM_SW0: u32 = 3;
pub const RBM_SW1: u32 = 4;
pub const RBM_SW3: u32 = 6;

/// A buffer address entry: the address, its owner and our cookie.
pub fn buf_addr(paddr: u64, rbm: u32, cookie: u32) -> [u32; 2] {
    [paddr as u32, (paddr >> 32) as u32 & 0xff | rbm << 8 | cookie << 11]
}
/// (address, owner, cookie).
pub fn buf_addr_get(w: [u32; 2]) -> (u64, u32, u32) {
    (u64::from(w[0]) | u64::from(w[1] & 0xff) << 32, w[1] >> 8 & 7, w[1] >> 11)
}

pub const LINK_DESC: usize = 128;
/// The buffers a link descriptor holds: cookies, up to the first empty one.
pub fn link_buffers(d: &[u8]) -> Vec<u32> {
    let mut out = Vec::new();
    for i in 0..6 {
        let o = 32 + i * 16;
        let (addr, _, cookie) = buf_addr_get([le32(d, o), le32(d, o + 4)]);
        if addr == 0 {
            break;
        }
        out.push(cookie);
    }
    out
}

/// Gives a link descriptor back to the idle list: a release ring entry.
pub fn link_release(addr: [u32; 2]) -> [u32; 8] {
    // From software (4), into the idle list (0), an MSDU link (1).
    [addr[0], addr[1], 4 | 1 << 6, 0, 0, 0, 0, 0]
}

/// The first word of a TCL entry (type and length of what follows).
pub const TCL_DATA_TLV: u32 = 0x144 << 1 | 28 << 10;

/// A frame to send, raw and not encrypted by the card.
pub fn tcl_data(paddr: u64, id: u32, len: usize, tid: u8, vdev: u32) -> [u32; 8] {
    let b = buf_addr(paddr, RBM_SW0, id << 2);
    let meta = 1 | vdev << 2;
    [
        TCL_DATA_TLV,
        b[0],
        b[1],
        // A buffer, raw, no encryption; the peer is looked up by the
        // receiver's address.
        7 << 4 | 2 << 14 | meta << 16,
        len as u32,
        1 << 21 | u32::from(tid & 15) << 22,
        0,
        0,
    ]
}
/// The frame a transmit completion is about.
pub fn tx_done_id(e: &[u32]) -> u32 {
    buf_addr_get([e[0], e[1]]).2 >> 2 & 0xffff
}

pub const REO_QUEUE: usize = 512;
/// The queue descriptor of one TID (16 = the frames without QoS).
pub fn reo_queue(tid: u32) -> [u32; 128] {
    let hdr = |kind: u32, magic: u32| 4 | kind << 4 | magic << 8;
    let mut w = [0u32; 128];
    let window = if tid == 16 { 1 } else { 2 };
    let ac = match tid {
        1 | 2 => 1,
        4 | 5 => 2,
        0 | 3 => 0,
        _ => 3,
    };
    w[0] = hdr(8, 0xDD_BEEF);
    w[1] = tid;
    w[2] = 1 | 1 << 1 | ac << 5 | (window - 1) << 11 | 1 << 25;
    if tid == 16 {
        w[2] |= 1 << 8;
    } else {
        for (i, magic) in [0xAD_BEEF, 0xBD_BEEF, 0xCD_BEEF].into_iter().enumerate() {
            w[32 * (i + 1)] = hdr(9, magic);
        }
    }
    w
}

// ---------------------------------------------------------------------
// Received frames

pub const RX_BUF: usize = 2048;

/// Where the parts of a receive descriptor are.
struct RxLayout {
    msdu_end2: usize,
    pad_shift: u32,
    attention: usize,
    msdu_start: usize,
    payload: usize,
}
const fn layout(chip: Chip) -> RxLayout {
    match chip {
        Chip::Qca6390 => RxLayout { msdu_end2: 24, pad_shift: 26, attention: 76, msdu_start: 92, payload: 384 },
        Chip::Wcn6855 => RxLayout { msdu_end2: 44, pad_shift: 26, attention: 84, msdu_start: 100, payload: 392 },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RxInfo {
    /// Where the frame starts in its first buffer, and its whole length.
    pub at: usize,
    pub len: usize,
    pub raw: bool,
    /// The signal over the noise floor.
    pub snr: u8,
    pub mhz: u32,
    pub bad: bool,
}

/// What the card wrote in front of a frame, or None if it is not finished.
/// `last` is the frame's last buffer (the first one, if it has just one).
pub fn rx_info(chip: Chip, first: &[u8], last: &[u8]) -> Option<RxInfo> {
    let l = layout(chip);
    if le32(last, l.attention + 8) >> 31 == 0 {
        return None;
    }
    // Checksum of the frame, decryption, lengths, overflow.
    const ERRORS: u32 = 1 << 31 | 1 << 29 | 1 << 27 | 1 << 17 | 1 << 16;
    let s = |o: usize| le32(first, l.msdu_start + o);
    Some(RxInfo {
        at: l.payload + (le32(last, l.msdu_end2) >> l.pad_shift & 3) as usize,
        len: (s(4) & 0x3fff) as usize,
        raw: s(8) >> 8 & 3 == 0,
        snr: s(20) as u8,
        mhz: s(28) & 0xffff,
        bad: le32(last, l.attention + 4) & ERRORS != 0,
    })
}

/// Clears the "done" mark before a buffer goes back to the card.
pub fn rx_done_at(chip: Chip) -> usize {
    layout(chip).attention + 8
}

/// One frame out of its buffers, without its checksum.
pub fn rx_frame(chip: Chip, bufs: &[Vec<u8>]) -> Option<(Vec<u8>, RxInfo)> {
    let i = rx_info(chip, bufs.first()?, bufs.last()?)?;
    let head = layout(chip).payload;
    let mut f = Vec::with_capacity(i.len);
    for (n, b) in bufs.iter().enumerate() {
        let at = if n == 0 { i.at } else { head };
        let left = i.len.saturating_sub(f.len());
        let room = b.len().saturating_sub(at);
        f.extend_from_slice(&b[at.min(b.len())..][..left.min(room)]);
    }
    if i.bad || !i.raw || f.len() != i.len || f.len() < 24 + 4 {
        return None;
    }
    f.truncate(i.len - 4);
    Some((f, i))
}

/// An entry of a receive ring: buffer, and whether the frame goes on in
/// the next one; None when the card says it is an error.
pub fn reo_entry(e: &[u32]) -> (u32, bool, bool) {
    let cookie = buf_addr_get([e[0], e[1]]).2;
    // Word 7 has why the frame is here: 1 = it was sent to this ring.
    (cookie, e[4] & 1 << 2 != 0, e[7] >> 9 & 3 == 1)
}

// ---------------------------------------------------------------------
// HTT

pub mod htt {
    use super::le32;

    pub const T2H_VERSION_CONF: u32 = 0;
    pub const T2H_PEER_MAP: u32 = 0x3;
    pub const T2H_PEER_MAP2: u32 = 0x1e;

    pub const HW_TO_SW: u32 = 0;
    pub const SW_TO_HW: u32 = 1;
    pub const SW_TO_SW: u32 = 2;
    /// What a ring is for the firmware.
    pub const RX_HOST_BUF: u32 = 0;
    pub const RX_MON_STATUS: u32 = 1;
    pub const RX_NON_MON_DEST: u32 = 7;
    pub const HOST_TO_FW_RXBUF: u32 = 5;

    pub fn version_req() -> [u8; 4] {
        [0; 4]
    }

    /// A ring of the radio's processor, described to it.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct Srng {
        pub mac: u32,
        pub ring: u32,
        pub kind: u32,
        pub base: u64,
        pub entries: u32,
        /// Words in an entry.
        pub entry: u32,
        /// Where the head and the tail are in host memory.
        pub head: u64,
        pub tail: u64,
        pub msi: Option<(u64, u32)>,
        pub batch: u32,
        pub timer_us: u32,
        pub low: u32,
    }

    pub fn srng_setup(s: &Srng) -> [u32; 13] {
        let pdev = if s.kind == SW_TO_SW { s.mac } else { s.mac + 1 };
        let (ma, md) = s.msi.unwrap_or((0, 0));
        [
            0xb | pdev << 8 | s.ring << 16 | s.kind << 24,
            s.base as u32,
            (s.base >> 32) as u32,
            (s.entries * s.entry) | s.entry << 16 | u32::from(s.kind == SW_TO_HW) << 25,
            s.head as u32,
            (s.head >> 32) as u32,
            s.tail as u32,
            (s.tail >> 32) as u32,
            ma as u32,
            (ma >> 32) as u32,
            md,
            s.batch * s.entry | (s.timer_us >> 3) << 16,
            s.low,
        ]
    }

    /// (major, minor).
    pub fn parse_version(m: &[u8]) -> (u8, u8) {
        let w = le32(m, 0);
        ((w >> 16) as u8, (w >> 8) as u8)
    }

    /// PEER_MAP: the address the firmware now knows.
    pub fn parse_peer_map(m: &[u8]) -> [u8; 6] {
        let (lo, hi) = (le32(m, 4).to_le_bytes(), le32(m, 8).to_le_bytes());
        [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1]]
    }
}

// ---------------------------------------------------------------------
// HTC

pub mod htc {
    use super::le32;
    use alloc::vec::Vec;

    pub const HDR: usize = 8;
    pub const READY: u32 = 1;
    pub const CONNECT_RESP: u32 = 3;
    const NEED_CREDITS: u32 = 1;
    const TRAILER: u32 = 2;

    pub fn header(eid: u8, len: usize, seq: u8, credits: bool) -> [u8; 8] {
        let w = u32::from(eid) | if credits { NEED_CREDITS << 8 } else { 0 } | (len as u32) << 16;
        let mut h = [0; 8];
        h[..4].copy_from_slice(&w.to_le_bytes());
        h[5] = seq;
        h
    }

    /// A received message: endpoint, payload, and the credits given back
    /// (endpoint, count).
    pub fn parse(d: &[u8]) -> Option<(u8, &[u8], Vec<(u8, u8)>)> {
        let w = le32(d, 0);
        let len = (w >> 16) as usize;
        let mut body = d.get(HDR..HDR + len)?;
        let mut credits = Vec::new();
        if w >> 8 & TRAILER != 0 {
            let t = d[4] as usize;
            let mut r = body.get(len.checked_sub(t)?..)?;
            body = &body[..len - t];
            while r.len() >= 4 {
                let n = r[1] as usize;
                let Some(v) = r.get(4..4 + n) else { break };
                if r[0] == 1 {
                    credits.extend(v.as_chunks::<4>().0.iter().map(|c| (c[0], c[1])));
                }
                r = &r[4 + n..];
            }
        }
        Some((w as u8, body, credits))
    }

    /// Connects a service; only WMI is held back by credits.
    pub fn connect(service: u32, credits: u32) -> [u8; 8] {
        let flags = if service == super::svc::WMI_CONTROL { credits << 8 } else { 1 << 3 };
        let mut m = [0; 8];
        m[..4].copy_from_slice(&(2 | service << 16).to_le_bytes());
        m[4..].copy_from_slice(&flags.to_le_bytes());
        m
    }

    /// (service, status, endpoint, longest message).
    pub fn parse_connect(m: &[u8]) -> (u32, u8, u8, u32) {
        let (a, b) = (le32(m, 0), le32(m, 4));
        (a >> 16, b as u8, (b >> 8) as u8, b >> 16)
    }

    /// Set-up complete: messages may flow.
    pub fn start() -> [u8; 12] {
        let mut m = [0; 12];
        m[0] = 5;
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables() {
        assert_eq!(ul_pipe(svc::WMI_CONTROL), 3);
        assert_eq!(ul_pipe(svc::HTT_DATA), 4);
        // Every ring we use has registers, and no two share them.
        for chip in [Chip::Qca6390, Chip::Wcn6855] {
            let all: Vec<_> = (0..128).filter_map(|i| ring_regs(chip, i)).collect();
            for (i, a) in all.iter().enumerate() {
                assert!(all[..i].iter().all(|b| a.0 != b.0 && a.1 != b.1), "{a:x?}");
            }
        }
        assert_eq!(reo_hash_map(Chip::Wcn6855), 0x4321_4321);
        // The first map from the Linux source, worked out: 1,2,3,4 in
        // three bits each, twice.
        assert_eq!(reo_hash_map(Chip::Qca6390) >> 8, 0o43214321);
    }

    #[test]
    fn addresses() {
        let w = buf_addr(0x12_3456_7880, RBM_SW1, 0x1234);
        assert_eq!(buf_addr_get(w), (0x12_3456_7880, RBM_SW1, 0x1234));
        let t = tcl_data(0x1000, 77, 100, 6, 0);
        assert_eq!(tx_done_id(&t[1..3]), 77);
        let q = reo_queue(5);
        assert_eq!((q[0] & 0xf, q[0] >> 4 & 0xf, q[2] >> 11 & 0xff), (4, 8, 1));
    }

    #[test]
    fn link_descriptor() {
        let mut d = [0u8; 128];
        for i in 0..2u32 {
            let o = 32 + i as usize * 16;
            let a = buf_addr(0x1000 * u64::from(i + 1), RBM_SW1, 10 + i);
            d[o..o + 4].copy_from_slice(&a[0].to_le_bytes());
            d[o + 4..o + 8].copy_from_slice(&a[1].to_le_bytes());
        }
        assert_eq!(link_buffers(&d), [10, 11]);
    }

    fn put(b: &mut [u8], o: usize, v: u32) {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn received_frames() {
        for (chip, end, attn, start, data) in [(Chip::Qca6390, 24, 76, 92, 384), (Chip::Wcn6855, 44, 84, 100, 392)] {
            // 3000 bytes over two buffers, two bytes of padding.
            let mut a = std::vec![0u8; RX_BUF];
            let mut b = std::vec![0u8; RX_BUF];
            put(&mut a, start + 4, 3000);
            put(&mut a, start + 20, 40);
            put(&mut a, start + 28, 5180);
            a[data + 2..].fill(1);
            b[data..].fill(2);
            assert!(rx_frame(chip, &[a.clone(), b.clone()]).is_none());
            put(&mut b, attn + 8, 1 << 31);
            put(&mut b, end, 2 << 26);
            let (f, i) = rx_frame(chip, &[a.clone(), b.clone()]).unwrap();
            assert_eq!((f.len(), i.snr, i.mhz), (2996, 40, 5180));
            let n = RX_BUF - data - 2;
            assert!(f[..n].iter().all(|&x| x == 1) && f[n..].iter().all(|&x| x == 2));
            // A bad checksum.
            put(&mut b, attn + 4, 1 << 31);
            assert!(rx_frame(chip, &[a, b]).is_none());
        }
    }

    #[test]
    fn htc_messages() {
        let mut m = htc::header(2, 12, 9, false).to_vec();
        m[1] = 2;
        m[4] = 8;
        m.extend_from_slice(&[1, 2, 3, 4, 1, 4, 0, 0, 2, 1, 0, 0]);
        let (eid, p, c) = htc::parse(&m).unwrap();
        assert_eq!((eid, p, &c[..]), (2, &[1u8, 2, 3, 4][..], &[(2u8, 1u8)][..]));
        assert_eq!(htc::parse_connect(&[3, 0, 0, 1, 0, 1, 0, 8]), (0x100, 0, 1, 0x800));
    }

    #[test]
    fn htt_messages() {
        let s = htt::Srng { mac: 0, ring: htt::RX_HOST_BUF, kind: htt::SW_TO_HW, base: 0x1000, entries: 1024, entry: 2, ..Default::default() };
        let m = htt::srng_setup(&s);
        assert_eq!((m[0], m[3]), (0x0100_010b, 2048 | 2 << 16 | 1 << 25));
        assert_eq!(htt::parse_version(&[0, 28, 3, 0]), (3, 28));
        assert_eq!(htt::parse_peer_map(&[3, 0, 1, 0, 1, 2, 3, 4, 5, 6, 0, 0]), [1, 2, 3, 4, 5, 6]);
    }
}
