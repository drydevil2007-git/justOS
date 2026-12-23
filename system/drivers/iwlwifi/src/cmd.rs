//! Host commands: their identifiers (group, command, header version) and
//! payloads, in the versions the firmware files justOS carries speak (MLD
//! API: MAC, link and station configuration of group 3, PHY context
//! version 4, transmit queues by SCD_QUEUE_CONFIG version 3).

use alloc::vec;
use alloc::vec::Vec;

/// A command: group, opcode, the version written in its header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id(pub u8, pub u8, pub u8);

pub const INIT_EXTENDED_CFG: Id = Id(2, 0x03, 0);
pub const SOC_CONFIG: Id = Id(2, 0x01, 0);
pub const NVM_ACCESS_COMPLETE: Id = Id(0xC, 0x00, 0);
pub const TX_ANT_CONFIG: Id = Id(0, 0x98, 0);
pub const BT_CONFIG: Id = Id(0, 0x9B, 0);
pub const POWER_TABLE: Id = Id(0, 0x77, 0);
pub const MCC_UPDATE: Id = Id(0, 0xC8, 0);
pub const PHY_CONTEXT: Id = Id(0, 0x08, 0);
pub const DQA_ENABLE: Id = Id(5, 0x00, 0);
pub const RLC_CONFIG: Id = Id(5, 0x08, 2);
pub const SCD_QUEUE_CONFIG: Id = Id(5, 0x17, 0);
pub const SESSION_PROTECTION: Id = Id(3, 0x05, 0);
pub const MAC_CONFIG: Id = Id(3, 0x08, 0);
pub const LINK_CONFIG: Id = Id(3, 0x09, 0);
pub const STA_CONFIG: Id = Id(3, 0x0A, 0);
pub const STA_REMOVE: Id = Id(3, 0x0C, 0);

/// Context actions.
pub const ADD: u32 = 1;
pub const MODIFY: u32 = 2;
pub const REMOVE: u32 = 3;
/// "No context" for an id field.
pub const INVALID: u32 = 0xFFFF_FFFF;

/// Station types.
pub const STA_PEER: u32 = 0;
pub const STA_BCAST_MGMT: u32 = 1;

/// The TID of management frames' queues.
pub const TID_MGMT: u8 = 15;

/// A little-endian payload builder.
struct B(Vec<u8>);

impl B {
    fn new(len: usize) -> B {
        B(vec![0; len])
    }
    fn u16(mut self, at: usize, v: u16) -> B {
        self.0[at..at + 2].copy_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(mut self, at: usize, v: u32) -> B {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(mut self, at: usize, v: u64) -> B {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
        self
    }
    fn bytes(mut self, at: usize, v: &[u8]) -> B {
        self.0[at..at + v.len()].copy_from_slice(v);
        self
    }
}

/// INIT_EXTENDED_CFG: the firmware waits for the NVM step only.
pub fn init_extended_cfg() -> Vec<u8> {
    B::new(4).u32(0, 1 << 1).0
}

/// NVM_ACCESS_COMPLETE.
pub fn nvm_access_complete() -> Vec<u8> {
    vec![0; 4]
}

/// SOC_CONFIGURATION: discrete or integrated, the LTR delay and the
/// crystal's latency.
pub fn soc_config(cfg: &crate::TransCfg) -> Vec<u8> {
    let mut flags = 0u32;
    if !cfg.integrated {
        flags |= 1;
    }
    if cfg.low_latency_xtal {
        flags |= 1 << 1;
    }
    if cfg.integrated {
        flags |= (cfg.ltr_delay & 3) << 2;
    }
    B::new(8).u32(0, flags).u32(4, cfg.xtal_latency).0
}

/// TX_ANT_CONFIGURATION: the antennas the card may send on.
pub fn tx_ant(mask: u8) -> Vec<u8> {
    B::new(4).u32(0, mask as u32).0
}

/// BT_CONFIG: coexistence as Linux sets it by default (mode NW, with the
/// lookup table and the high-band retention).
pub fn bt_config() -> Vec<u8> {
    B::new(8).u32(0, 1).u32(4, 1 | 1 << 4).0
}

/// POWER_TABLE (device): always awake.
pub fn power_cam() -> Vec<u8> {
    vec![0; 4]
}

/// MCC_UPDATE asking for the current regulatory domain ("ZZ", the world).
pub fn mcc_get_current() -> Vec<u8> {
    B::new(28).u16(0, u16::from_be_bytes(*b"ZZ")).bytes(2, &[0x10]).0
}

/// DQA_ENABLE with the command queue 0.
pub fn dqa_enable() -> Vec<u8> {
    vec![0; 4]
}

/// The PHY band of a channel number: 0 = 5 GHz, 1 = 2.4 GHz.
pub fn band(channel: u8) -> u8 {
    if channel <= 14 { 1 } else { 0 }
}

/// PHY_CONTEXT version 4 (20 MHz wide): `wide_channel` when the firmware
/// has the "ultra high band" capability (a 32-bit channel number).
pub fn phy_context(id: u32, action: u32, channel: u8, lmac: u32, wide_channel: bool) -> Vec<u8> {
    let b = B::new(32).u32(0, id).u32(4, action);
    let b = if wide_channel { b.u32(8, channel as u32).bytes(12, &[band(channel), 0, 0]) } else { b.bytes(8, &[band(channel), channel, 0, 0]) };
    b.u32(16, lmac).0
}

/// RLC_CONFIG version 2: the receive chains of a PHY context (`valid` the
/// antenna mask; one chain idle and active, both for diversity).
pub fn rlc_config(phy: u32, valid: u8) -> Vec<u8> {
    let n = if valid.count_ones() >= 2 { 2 } else { 1 };
    let info = ((valid as u32) & 7) << 1 | n << 10 | n << 12;
    B::new(32).u32(0, phy).u32(4, info).0
}

/// MAC_CONFIG for our station interface (BSS station): hear group frames,
/// beacons too while not associated.
pub fn mac_config(id: u32, action: u32, addr: &[u8; 6], assoc: bool, aid: u16) -> Vec<u8> {
    let mut filter = 1 << 2;
    if !assoc {
        filter |= 1 << 3;
    }
    B::new(52)
        .u32(0, id)
        .u32(4, action)
        .u32(8, 5)
        .bytes(12, addr)
        .u32(20, filter)
        .bytes(36, &[assoc as u8])
        .u16(40, aid)
        .0
}

/// The defaults of 802.11 EDCA for the firmware's ACs (BK, BE, VI, VO):
/// cw_min, cw_max, aifsn, txop (µs), and the gen2 FIFO of each.
const EDCA: [(u16, u16, u8, u16, u8); 4] = [(15, 1023, 7, 0, 1), (15, 1023, 3, 0, 2), (7, 15, 2, 3008, 3), (3, 7, 2, 1504, 4)];

/// The link's parameters.
#[derive(Clone, Copy)]
pub struct Link<'a> {
    pub id: u32,
    pub mac: u32,
    pub phy: u32,
    pub addr: &'a [u8; 6],
    pub active: bool,
    pub channel: u8,
    pub beacon_int: u32,
}

/// LINK_CONFIG (add, or modify with `modify_mask`). listen_lmac (version
/// 1) stays 0, the LMAC of the first band.
pub fn link_config(l: &Link<'_>, action: u32, modify_mask: u32) -> Vec<u8> {
    let mut b = B::new(208).u32(0, action).u32(4, l.id).u32(8, l.mac).u32(12, l.phy).bytes(16, l.addr);
    b = b.u32(24, modify_mask).u32(28, l.active as u32);
    // Basic rates: CCK 1-11 on 2.4 GHz; OFDM 6, 12, 24.
    b = b.u32(36, if band(l.channel) == 1 { 0xF } else { 0 }).u32(40, 0x15);
    b = b.u32(48, 1).u32(56, 1);
    for (i, &(cmin, cmax, aifs, txop, fifo)) in EDCA.iter().enumerate() {
        let at = 60 + i * 8;
        b = b.u16(at, cmin).u16(at + 2, cmax).bytes(at + 4, &[aifs, 1 << fifo]).u16(at + 6, txop);
    }
    // 104 + trig_based_txf (32), then the beacon interval and the DTIM.
    b = b.u32(136, l.beacon_int).u32(140, l.beacon_int);
    // BSS colour disabled (LINK_FLG_BSS_COLOR_DIS).
    b = b.u32(148, 1).u32(152, 1);
    b.0
}

/// LINK_CONFIG modify masks.
pub const LINK_MODIFY_ACTIVE: u32 = 1 << 0;
pub const LINK_MODIFY_RATES: u32 = 1 << 1;
pub const LINK_MODIFY_PROTECT: u32 = 1 << 2;
pub const LINK_MODIFY_QOS: u32 = 1 << 3;
pub const LINK_MODIFY_BEACON: u32 = 1 << 4;

/// STA_CONFIG version 1: a station of `kind` (peer, or the broadcast
/// management station) on `link`.
pub fn sta_config(sta: u32, link: u32, addr: &[u8; 6], kind: u32) -> Vec<u8> {
    B::new(96).u32(0, sta).u32(4, link).bytes(8, addr).bytes(16, addr).u32(24, kind).0
}

/// STA_REMOVE.
pub fn sta_remove(sta: u32) -> Vec<u8> {
    B::new(4).u32(0, sta).0
}

/// SCD_QUEUE_CONFIG version 3, add: a queue for `tid` of the stations in
/// `sta_mask`, `size` TFDs long.
pub fn queue_add(sta_mask: u32, tid: u8, size: u32, bc_table: u64, tfds: u64) -> Vec<u8> {
    let cb = 31 - size.leading_zeros() - 3;
    B::new(36).u32(0, 0).u32(4, sta_mask).bytes(8, &[tid]).u32(16, cb).u64(20, bc_table).u64(28, tfds).0
}

/// SCD_QUEUE_CONFIG version 3, remove.
pub fn queue_remove(sta_mask: u32, tid: u8) -> Vec<u8> {
    B::new(12).u32(0, 1).u32(4, sta_mask).u32(8, tid as u32).0
}

/// The queue number the firmware gave (TX_QUEUE_CFG response).
pub fn queue_add_response(data: &[u8]) -> Option<u16> {
    (data.len() >= 2).then(|| u16::from_le_bytes([data[0], data[1]]))
}

/// SESSION_PROTECTION: stay on the link's channel for `duration_tu`
/// (association).
pub fn session_protection(link_or_mac: u32, action: u32, duration_tu: u32) -> Vec<u8> {
    B::new(24).u32(0, link_or_mac).u32(4, action).u32(8, 0).u32(12, duration_tu).u32(16, 1).0
}

/// The status and country of an MCC_UPDATE response.
pub fn mcc_response(data: &[u8]) -> Option<(u32, [u8; 2])> {
    if data.len() < 6 {
        return None;
    }
    let status = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    Some((status, [data[5], data[4]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn contexts() {
        let a = [2, 0, 0, 0, 0, 1];
        let p = phy_context(0, ADD, 36, 1, true);
        assert_eq!((p.len(), w32(&p, 8), p[12], w32(&p, 16)), (32, 36, 0, 1));
        let p = phy_context(0, ADD, 6, 0, false);
        assert_eq!(&p[8..12], &[1, 6, 0, 0]);
        let m = mac_config(0, ADD, &a, false, 0);
        assert_eq!((m.len(), w32(&m, 8), w32(&m, 20)), (52, 5, 0xC));
        assert_eq!(&m[12..18], &a);
        let m = mac_config(0, MODIFY, &a, true, 3);
        assert_eq!((w32(&m, 20), m[36], m[40]), (4, 1, 3));
        let l = link_config(&Link { id: 0, mac: 0, phy: 0, addr: &a, active: true, channel: 1, beacon_int: 100 }, MODIFY, 0x1F);
        assert_eq!((l.len(), w32(&l, 24), w32(&l, 28), w32(&l, 36)), (208, 0x1F, 1, 0xF));
        // BE: cw 15/1023, AIFS 3, FIFO 2.
        assert_eq!(&l[68..74], &[15, 0, 0xFF, 3, 3, 4]);
        assert_eq!(w32(&l, 136), 100);
        let r = rlc_config(0, 3);
        assert_eq!(w32(&r, 4), 3 << 1 | 2 << 10 | 2 << 12);
    }

    #[test]
    fn stations_and_queues() {
        let s = sta_config(1, 0, &[0xFF; 6], STA_BCAST_MGMT);
        assert_eq!((s.len(), w32(&s, 0), w32(&s, 24)), (96, 1, 1));
        assert_eq!(&s[16..22], &[0xFF; 6]);
        let q = queue_add(1 << 1, TID_MGMT, 256, 0x1000, 0x2000);
        assert_eq!((q.len(), w32(&q, 4), q[8], w32(&q, 16)), (36, 2, 15, 5));
        assert_eq!(u64::from_le_bytes(q[28..36].try_into().unwrap()), 0x2000);
        assert_eq!(queue_add_response(&[5, 0, 0, 0]), Some(5));
        let m = mcc_get_current();
        assert_eq!((m.len(), m[0], m[1], m[2]), (28, b'Z', b'Z', 0x10));
        assert_eq!(mcc_response(&[0, 0, 0, 0, b'T', b'I']), Some((0, *b"IT")));
        let soc = soc_config(&crate::TransCfg { integrated: true, low_latency_xtal: true, xtal_latency: 12000, ltr_delay: 2, ..Default::default() });
        assert_eq!((w32(&soc, 0), w32(&soc, 4)), (2 | 2 << 2, 12000));
    }
}
