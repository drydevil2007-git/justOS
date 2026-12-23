//! ath11k protocol pieces that need no hardware: the board-2.bin container,
//! QRTR headers, QMI TLV messages and MHI ring elements.
//!
//! The formats follow the Linux ath11k and MHI drivers (The Linux Foundation,
//! Qualcomm Innovation Center, BSD-3-Clause-Clear licence) and the MHI and
//! QRTR protocols as Linux speaks them; written again in Rust, no code
//! copied.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::vec::Vec;

pub mod hal;
pub mod wmi;

pub fn le32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn round4(n: usize) -> usize {
    (n + 3) & !3
}

// ---- board-2.bin ----
pub const BOARD_MAGIC: &[u8] = b"QCA-ATH11K-BOARD\0";

/// The (name, data) boards in a board-2.bin file.
pub fn boards(d: &[u8]) -> Vec<(&str, &[u8])> {
    let mut out = Vec::new();
    if !d.starts_with(BOARD_MAGIC) {
        return out;
    }
    let mut o = round4(BOARD_MAGIC.len());
    while let (Some(id), Some(len)) = (le32(d, o), le32(d, o + 4)) {
        let (s, len) = (o + 8, len as usize);
        let Some(ie) = d.get(s..s + len) else { break };
        if id == 0 {
            let (mut name, mut data, mut p) = (None, None, 0);
            while let (Some(sid), Some(sl)) = (le32(ie, p), le32(ie, p + 4)) {
                let Some(v) = ie.get(p + 8..p + 8 + sl as usize) else { break };
                match sid {
                    0 => name = core::str::from_utf8(v).ok(),
                    1 => data = Some(v),
                    _ => {}
                }
                p += 8 + round4(sl as usize);
            }
            if let (Some(n), Some(b)) = (name, data) {
                out.push((n, b));
            }
        }
        o = s + round4(len);
    }
    out
}

/// How a card is looked up in board-2.bin: `ids` are its PCI vendor, device
/// and subsystem ids, for the chips whose boards are named after them.
pub fn board_name(ids: Option<[u16; 4]>, chip_id: u32, board_id: u32) -> alloc::string::String {
    match ids {
        Some([v, d, sv, sd]) => alloc::format!(
            "bus=pci,vendor={v:04x},device={d:04x},subsystem-vendor={sv:04x},subsystem-device={sd:04x},qmi-chip-id={chip_id},qmi-board-id={board_id}"
        ),
        None => alloc::format!("bus=pci,qmi-chip-id={chip_id},qmi-board-id={board_id}"),
    }
}

/// The board data of a card: its own name, the same with a variant, or the
/// entry for any board of the bus.
pub fn find_board<'a>(list: &[(&str, &'a [u8])], name: &str) -> Option<&'a [u8]> {
    list.iter()
        .find(|(n, _)| *n == name)
        .or_else(|| list.iter().find(|(n, _)| n.strip_prefix(name).is_some_and(|r| r.starts_with(",variant="))))
        .or_else(|| list.iter().find(|(n, _)| *n == "bus=pci"))
        .map(|&(_, d)| d)
}

// ---- QRTR ----
pub mod qrtr {
    pub const DATA: u32 = 1;
    pub const HELLO: u32 = 2;
    pub const NEW_SERVER: u32 = 4;
    pub const RESUME_TX: u32 = 7;
    pub const NEW_LOOKUP: u32 = 10;
    pub const NODE_BCAST: u32 = 0xffff_ffff;
    pub const PORT_CTRL: u32 = 0xffff_fffe;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Hdr {
        pub kind: u32,
        pub src: (u32, u32),
        pub dst: (u32, u32),
        pub size: u32,
        /// The sender waits for a RESUME_TX before it sends more.
        pub confirm: bool,
    }
}

/// A control packet: the command and its (at most four) words.
pub fn qrtr_ctrl(cmd: u32, args: &[u32]) -> Vec<u8> {
    let mut v = cmd.to_le_bytes().to_vec();
    for i in 0..4 {
        v.extend_from_slice(&args.get(i).copied().unwrap_or(0).to_le_bytes());
    }
    v
}

pub fn qrtr_encode(h: &qrtr::Hdr, payload: &[u8]) -> Vec<u8> {
    let w = [1, h.kind, h.src.0, h.src.1, 0, payload.len() as u32, h.dst.0, h.dst.1];
    let mut v: Vec<u8> = w.iter().flat_map(|x| x.to_le_bytes()).collect();
    v.extend_from_slice(payload);
    v.resize(round4(v.len()), 0);
    v
}

/// A packet with either header: version 1 (32 bytes, words) or version 3
/// (16 bytes, packed, plus options).
pub fn qrtr_decode(d: &[u8]) -> Option<(qrtr::Hdr, &[u8])> {
    let w = |i: usize| le32(d, i * 4);
    let h = |o: usize| Some(u32::from(u16::from_le_bytes([*d.get(o)?, *d.get(o + 1)?])));
    // The short form of the two reserved numbers.
    let wide = |x: u32| if x >= 0xfffe { x | 0xffff_0000 } else { x };
    match *d.first()? {
        1 => {
            let size = w(5)?;
            let hdr = qrtr::Hdr { kind: w(1)?, src: (w(2)?, w(3)?), dst: (w(6)?, w(7)?), size, confirm: w(4)? != 0 };
            Some((hdr, d.get(32..)?.get(..size as usize)?))
        }
        3 => {
            let (kind, flags, opt, size) = (u32::from(d[1]), *d.get(2)?, *d.get(3)? as usize, w(1)?);
            let hdr = qrtr::Hdr {
                kind,
                src: (wide(h(8)?), wide(h(10)?)),
                dst: (wide(h(12)?), wide(h(14)?)),
                size,
                confirm: flags & 1 != 0,
            };
            Some((hdr, d.get(16 + opt..)?.get(..size as usize)?))
        }
        _ => None,
    }
}

// ---- QMI ----
pub mod qmi {
    pub const REQUEST: u8 = 0;
    pub const RESPONSE: u8 = 2;
    pub const INDICATION: u8 = 4;
    pub const WLFW_SERVICE: u32 = 0x45;
    pub const IND_REGISTER: u16 = 0x20;
    pub const FW_READY_IND: u16 = 0x21;
    pub const WLAN_MODE: u16 = 0x22;
    pub const WLAN_CFG: u16 = 0x23;
    pub const CAP: u16 = 0x24;
    pub const BDF_DOWNLOAD: u16 = 0x25;
    pub const HOST_CAP: u16 = 0x34;
    pub const REQUEST_MEM_IND: u16 = 0x35;
    pub const RESPOND_MEM: u16 = 0x36;
    pub const WLAN_INI: u16 = 0x2f;
    pub const FW_MEM_READY_IND: u16 = 0x37;
    pub const FW_INIT_DONE_IND: u16 = 0x38;
    pub const M3_INFO: u16 = 0x3c;
    pub const CLIENT_ID: u32 = 0x4b4e_454c;
    pub const BDF_SEGMENT: usize = 6144;
}

/// Builds a QMI message TLV by TLV.
pub struct QmiMsg(Vec<u8>);
impl QmiMsg {
    pub fn new(kind: u8, txn: u16, id: u16) -> QmiMsg {
        let mut v = alloc::vec![kind];
        v.extend_from_slice(&txn.to_le_bytes());
        v.extend_from_slice(&id.to_le_bytes());
        v.extend_from_slice(&[0, 0]);
        QmiMsg(v)
    }
    pub fn tlv(mut self, t: u8, val: &[u8]) -> QmiMsg {
        self.0.push(t);
        self.0.extend_from_slice(&(val.len() as u16).to_le_bytes());
        self.0.extend_from_slice(val);
        self
    }
    pub fn u8(self, t: u8, v: u8) -> QmiMsg {
        self.tlv(t, &[v])
    }
    pub fn u32(self, t: u8, v: u32) -> QmiMsg {
        self.tlv(t, &v.to_le_bytes())
    }
    pub fn finish(mut self) -> Vec<u8> {
        let n = (self.0.len() - 7) as u16;
        self.0[5..7].copy_from_slice(&n.to_le_bytes());
        self.0
    }
}

/// A decoded QMI message: kind, transaction, id and its TLVs.
pub struct Qmi<'a> {
    pub kind: u8,
    pub txn: u16,
    pub id: u16,
    body: &'a [u8],
}
impl<'a> Qmi<'a> {
    pub fn parse(d: &'a [u8]) -> Option<Qmi<'a>> {
        let len = u16::from_le_bytes([*d.get(5)?, *d.get(6)?]) as usize;
        Some(Qmi {
            kind: d[0],
            txn: u16::from_le_bytes([d[1], d[2]]),
            id: u16::from_le_bytes([d[3], d[4]]),
            body: d.get(7..7 + len)?,
        })
    }
    pub fn tlv(&self, t: u8) -> Option<&'a [u8]> {
        let mut o = 0;
        while o + 3 <= self.body.len() {
            let l = u16::from_le_bytes([self.body[o + 1], self.body[o + 2]]) as usize;
            let v = self.body.get(o + 3..o + 3 + l)?;
            if self.body[o] == t {
                return Some(v);
            }
            o += 3 + l;
        }
        None
    }
    /// The result TLV (0x02): Ok when result and error are both zero.
    pub fn result(&self) -> Result<(), u16> {
        let r = self.tlv(2).ok_or(0xffff_u16)?;
        match (r.first(), r.get(2..4)) {
            (Some(0), _) => Ok(()),
            (_, Some(e)) => Err(u16::from_le_bytes([e[0], e[1]])),
            _ => Err(0xffff),
        }
    }
}

/// REQUEST_MEM_IND: the (size, type) segments the firmware asks for.
pub fn mem_request(q: &Qmi<'_>) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let Some(v) = q.tlv(1) else { return out };
    let mut o = 1;
    for _ in 0..v.first().copied().unwrap_or(0) {
        let (Some(size), Some(kind), Some(&cfgs)) = (le32(v, o), le32(v, o + 4), v.get(o + 8)) else { break };
        out.push((size, kind));
        o += 9 + cfgs as usize * 13;
    }
    out
}

/// The answer: {address, size, type} of each segment (none: "ask again for
/// smaller ones").
pub fn respond_mem(txn: u16, segs: &[(u64, u32, u32)]) -> Vec<u8> {
    let mut v = alloc::vec![segs.len() as u8];
    for &(addr, size, kind) in segs {
        v.extend_from_slice(&addr.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(&kind.to_le_bytes());
        v.push(0);
    }
    QmiMsg::new(qmi::REQUEST, txn, qmi::RESPOND_MEM).tlv(1, &v).finish()
}

/// One piece of a board data (or regulatory) file; `left` counts the bytes
/// from this piece on.
pub fn bdf_segment(txn: u16, board: u32, kind: u8, seg: u32, left: u32, data: &[u8]) -> Vec<u8> {
    let mut v = (data.len() as u16).to_le_bytes().to_vec();
    v.extend_from_slice(data);
    QmiMsg::new(qmi::REQUEST, txn, qmi::BDF_DOWNLOAD)
        .u8(1, 1)
        .u32(0x10, board)
        .u32(0x11, left)
        .u32(0x12, seg)
        .tlv(0x13, &v)
        .u8(0x14, (data.len() as u32 == left) as u8)
        .u8(0x15, kind)
        .finish()
}

/// WLAN_CFG: the copy engine pipes and the service map, as the host set
/// them up.
pub fn wlan_cfg(txn: u16) -> Vec<u8> {
    let mut ce = alloc::vec![hal::TARGET_CE.len() as u8];
    for (i, c) in hal::TARGET_CE.iter().enumerate() {
        for x in [i as u32, c.0, c.1, c.2, c.3] {
            ce.extend_from_slice(&x.to_le_bytes());
        }
    }
    let mut svc = alloc::vec![hal::SERVICES.len() as u8];
    for s in &hal::SERVICES {
        for x in [s.0, s.1, s.2] {
            svc.extend_from_slice(&x.to_le_bytes());
        }
    }
    QmiMsg::new(qmi::REQUEST, txn, qmi::WLAN_CFG).tlv(0x10, b"WIN").tlv(0x11, &ce).tlv(0x12, &svc).finish()
}

// ---- MHI ring elements ----
pub mod mhi {
    pub const TRANSFER: u32 = 2;
    pub const START_CHAN: u32 = 0x12;
    pub const STATE_CHANGE: u32 = 0x20;
    pub const CMD_COMPLETION: u32 = 0x21;
    pub const TX_EVENT: u32 = 0x22;
    pub const EE_EVENT: u32 = 0x40;
}

/// A 16-byte ring element.
pub fn ring_el(ptr: u64, dw0: u32, dw1: u32) -> [u8; 16] {
    let mut e = [0u8; 16];
    e[..8].copy_from_slice(&ptr.to_le_bytes());
    e[8..12].copy_from_slice(&dw0.to_le_bytes());
    e[12..].copy_from_slice(&dw1.to_le_bytes());
    e
}
pub fn cmd_el(kind: u32, chan: u32) -> [u8; 16] {
    ring_el(0, 0, chan << 24 | kind << 16)
}
pub fn xfer_el(buf: u64, len: u32) -> [u8; 16] {
    ring_el(buf, len, mhi::TRANSFER << 16 | 1 << 9 | 1 << 8)
}
/// (type, channel, code, len) of an event element.
pub fn event(e: &[u8; 16]) -> (u32, u32, u32, u32) {
    let dw0 = le32(e, 8).unwrap_or(0);
    let dw1 = le32(e, 12).unwrap_or(0);
    (dw1 >> 16 & 0xff, dw1 >> 24, dw0 >> 24, dw0 & 0xffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_file() {
        let mut f = BOARD_MAGIC.to_vec();
        f.resize(20, 0);
        let name = b"bus=pci,qmi-chip-id=2,qmi-board-id=255";
        let mut ie = Vec::new();
        ie.extend_from_slice(&0u32.to_le_bytes());
        ie.extend_from_slice(&(name.len() as u32).to_le_bytes());
        ie.extend_from_slice(name);
        ie.resize(round4(ie.len()), 0);
        ie.extend_from_slice(&1u32.to_le_bytes());
        ie.extend_from_slice(&3u32.to_le_bytes());
        ie.extend_from_slice(&[7, 8, 9, 0]);
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&(ie.len() as u32).to_le_bytes());
        f.extend_from_slice(&ie);
        let b = boards(&f);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].0, board_name(None, 2, 255));
        assert!(find_board(&b, "bus=pci,qmi-chip-id=2,qmi-board-id=255").is_some());
        assert!(find_board(&b, "bus=pci,qmi-chip-id=3,qmi-board-id=255").is_none());
        assert_eq!(b[0].1, &[7, 8, 9]);
    }

    #[test]
    fn qrtr_round_trip() {
        let h = qrtr::Hdr { kind: qrtr::DATA, src: (1, 0x4000), dst: (0, 5), size: 0, confirm: false };
        let v = qrtr_encode(&h, &[1, 2, 3]);
        assert_eq!(v.len(), 36);
        let (d, p) = qrtr_decode(&v).unwrap();
        assert_eq!((d.kind, d.src, d.dst, d.size), (1, (1, 0x4000), (0, 5), 3));
        assert_eq!(p, &[1, 2, 3]);
        let v3 = [3, 4, 1, 0, 2, 0, 0, 0, 7, 0, 0xfe, 0xff, 0xff, 0xff, 0xfe, 0xff, 9, 8];
        let (d, p) = qrtr_decode(&v3).unwrap();
        assert_eq!((d.kind, d.src, d.dst, d.confirm), (4, (7, qrtr::PORT_CTRL), (qrtr::NODE_BCAST, qrtr::PORT_CTRL), true));
        assert_eq!(p, &[9, 8]);
    }

    #[test]
    fn firmware_memory() {
        let mut v = std::vec![2u8];
        for (size, cfgs) in [(0x1000u32, 1u8), (0x2000, 0)] {
            v.extend_from_slice(&size.to_le_bytes());
            v.extend_from_slice(&1u32.to_le_bytes());
            v.push(cfgs);
            v.resize(v.len() + cfgs as usize * 13, 0xaa);
        }
        let m = QmiMsg::new(qmi::INDICATION, 1, qmi::REQUEST_MEM_IND).tlv(1, &v).finish();
        assert_eq!(mem_request(&Qmi::parse(&m).unwrap()), [(0x1000, 1), (0x2000, 1)]);
        assert_eq!(respond_mem(2, &[(0x1_0000, 0x1000, 1)]).len(), 7 + 3 + 1 + 17);
        assert_eq!(bdf_segment(1, 255, 0, 0, 5, &[1; 5]).len(), 7 + 4 + 7 * 3 + 10 + 4 * 2);
        assert_eq!(wlan_cfg(1).len(), 7 + 6 + 4 + 9 * 20 + 4 + 14 * 12);
    }

    #[test]
    fn qmi_round_trip() {
        let m = QmiMsg::new(qmi::RESPONSE, 7, qmi::CAP)
            .tlv(2, &[0, 0, 0, 0])
            .u32(0x10, 0x1234)
            .finish();
        let q = Qmi::parse(&m).unwrap();
        assert_eq!((q.kind, q.txn, q.id), (2, 7, qmi::CAP));
        assert_eq!(q.result(), Ok(()));
        assert_eq!(q.tlv(0x10), Some(&0x1234u32.to_le_bytes()[..]));
        assert_eq!(q.tlv(0x11), None);
    }

    #[test]
    fn mhi_elements() {
        let e = ring_el(0, 1 << 24 | 40, 0x22 << 16 | 21 << 24);
        assert_eq!(event(&e), (mhi::TX_EVENT, 21, 1, 40));
        assert_eq!(le32(&cmd_el(mhi::START_CHAN, 20), 12), Some(20 << 24 | 0x12 << 16));
    }
}
