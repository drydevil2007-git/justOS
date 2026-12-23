//! WMI, the commands and events of the Wi-Fi firmware, as TLVs.
//!
//! The same protocol as ath10k's WMI-TLV (this file started from that
//! driver's module) with the longer commands of the Wi-Fi 6 firmware. The
//! numbers and layouts follow the Linux ath11k driver (wmi.h, wmi.c),
//! Copyright (c) 2018-2019 The Linux Foundation, (c) 2021-2023 Qualcomm
//! Innovation Center, Inc., BSD-3-Clause-Clear licence; written again in
//! Rust, no code copied.
use alloc::vec::Vec;

/// A little-endian word (0 past the end).
pub fn le32(d: &[u8], o: usize) -> u32 {
    crate::le32(d, o).unwrap_or(0)
}
fn le16(d: &[u8], o: usize) -> u16 {
    d.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}
fn put16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn round4(n: usize) -> usize {
    (n + 3) & !3
}

pub mod cmd {
    pub const INIT: u32 = 0x1;
    pub const START_SCAN: u32 = 0x3001;
    pub const STOP_SCAN: u32 = 0x3002;
    pub const SCAN_CHAN_LIST: u32 = 0x3003;
    pub const PDEV_SET_HW_MODE: u32 = 0x401e;
    pub const VDEV_CREATE: u32 = 0x5001;
    pub const VDEV_DELETE: u32 = 0x5002;
    pub const VDEV_START: u32 = 0x5003;
    pub const VDEV_UP: u32 = 0x5005;
    pub const VDEV_STOP: u32 = 0x5006;
    pub const VDEV_DOWN: u32 = 0x5007;
    pub const VDEV_SET_PARAM: u32 = 0x5008;
    pub const PEER_CREATE: u32 = 0x6001;
    pub const PEER_DELETE: u32 = 0x6002;
    pub const PEER_SET_PARAM: u32 = 0x6004;
    pub const PEER_ASSOC: u32 = 0x6005;
    pub const REORDER_QUEUE_SETUP: u32 = 0x6013;
    pub const MGMT_TX_SEND: u32 = 0x7008;
}

pub mod ev {
    pub const SERVICE_READY: u32 = 0x1;
    pub const READY: u32 = 0x2;
    pub const SCAN: u32 = 0x3001;
    pub const VDEV_START_RESP: u32 = 0x5001;
    pub const VDEV_STOPPED: u32 = 0x5002;
    pub const PEER_STA_KICKOUT: u32 = 0x6001;
    pub const PEER_ASSOC_CONF: u32 = 0x6006;
    pub const PEER_DELETE_RESP: u32 = 0x6007;
    pub const MGMT_RX: u32 = 0x7001;
    pub const MGMT_TX_COMPLETION: u32 = 0x7006;
    pub const DEBUG_MESG: u32 = 0x1d003;
}

pub mod tag {
    pub const ARRAY_UINT32: u16 = 0x10;
    pub const ARRAY_BYTE: u16 = 0x11;
    pub const ARRAY_STRUCT: u16 = 0x12;
    pub const ARRAY_FIXED_STRUCT: u16 = 0x13;
    pub const SERVICE_READY: u16 = 0x20;
    pub const HAL_REG_CAP: u16 = 0x21;
    pub const MEM_REQ: u16 = 0x22;
    pub const READY: u16 = 0x23;
    pub const SCAN_EVENT: u16 = 0x24;
    pub const VDEV_START_RESP: u16 = 0x28;
    pub const PEER_STA_KICKOUT: u16 = 0x2b;
    pub const MGMT_RX_HDR: u16 = 0x2c;
    pub const INIT: u16 = 0x4a;
    pub const RESOURCE_CONFIG: u16 = 0x4b;
    pub const MEM_CHUNK: u16 = 0x4c;
    pub const START_SCAN: u16 = 0x4d;
    pub const STOP_SCAN: u16 = 0x4e;
    pub const SCAN_CHAN_LIST: u16 = 0x4f;
    pub const CHANNEL: u16 = 0x50;
    pub const VDEV_CREATE: u16 = 0x56;
    pub const VDEV_DELETE: u16 = 0x57;
    pub const VDEV_START: u16 = 0x58;
    pub const VDEV_UP: u16 = 0x5c;
    pub const VDEV_STOP: u16 = 0x5d;
    pub const VDEV_DOWN: u16 = 0x5e;
    pub const PEER_CREATE: u16 = 0x61;
    pub const PEER_DELETE: u16 = 0x62;
    pub const PEER_SET_PARAM: u16 = 0x64;
    pub const PEER_ASSOC: u16 = 0x65;
    pub const VHT_RATE_SET: u16 = 0x66;
    pub const VDEV_SET_PARAM: u16 = 0x5f;
    pub const VDEV_TXRX_STREAMS: u16 = 0x19b;
    pub const MGMT_TX_SEND: u16 = 0x1a6;
    pub const MGMT_TX_COMPL: u16 = 0x1a7;
    pub const PDEV_SET_HW_MODE: u16 = 0x203;
    pub const REORDER_QUEUE_SETUP: u16 = 0x225;
}

pub const VDEV_TYPE_STA: u32 = 2;
pub const PEER_AUTHORIZE: u32 = 0x3;
/// The receive ring a peer's frames go to: the hash off or on, ring << 1.
pub const PEER_DEFAULT_ROUTING: u32 = 0x13;
pub const VDEV_TX_ENCAP: u32 = 0x30;
pub const VDEV_RX_DECAP: u32 = 0x5b;
/// Frames as they are on the air, for both of the above.
pub const DECAP_RAW: u32 = 0;
/// VDEV_START: the host encrypts and decrypts.
pub const START_SW_CRYPTO: u32 = 1 << 4;
pub const PEER_FLAG_AUTH: u32 = 0x1;
pub const PEER_FLAG_QOS: u32 = 0x2;
pub const MODE_11A: u32 = 0;
pub const MODE_11G: u32 = 1;

pub const SCAN_ID_BASE: u32 = 0xA000;
pub const SCAN_FLAG_PASSIVE: u32 = 0x1;
pub const SCAN_ADD_BCAST_PROBE: u32 = 0x2;
pub const SCAN_ADD_CCK: u32 = 0x4;
pub const SCAN_ADD_OFDM: u32 = 0x8;
pub const SCAN_CHAN_STAT: u32 = 0x10;
pub const SCAN_FILTER_PROBE_REQ: u32 = 0x20;
/// started, completed, BSS channel, foreign channel, dequeued, foreign
/// exit.
pub const SCAN_NOTIFY: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x100;
pub const SCAN_EVENT_STARTED: u32 = 0x1;
pub const SCAN_EVENT_COMPLETED: u32 = 0x2;
pub const SCAN_EVENT_DEQUEUED: u32 = 0x10;
pub const SCAN_EVENT_START_FAILED: u32 = 0x40;

pub const RX_STATUS_ERR_CRC: u32 = 0x1;
pub const RX_STATUS_ERR_DECRYPT: u32 = 0x8;
pub const RX_STATUS_ERR_MIC: u32 = 0x10;

/// A command being built: the WMI header, then TLVs.
pub struct Cmd(pub Vec<u8>);

impl Cmd {
    pub fn new(id: u32) -> Cmd {
        let mut v = Vec::new();
        put32(&mut v, id & 0x00ff_ffff);
        Cmd(v)
    }

    /// A TLV whose value is the given little-endian words.
    pub fn words(mut self, tag: u16, w: &[u32]) -> Cmd {
        put16(&mut self.0, (w.len() * 4) as u16);
        put16(&mut self.0, tag);
        for &x in w {
            put32(&mut self.0, x);
        }
        self
    }

    pub fn bytes(mut self, tag: u16, b: &[u8]) -> Cmd {
        let l = round4(b.len());
        put16(&mut self.0, l as u16);
        put16(&mut self.0, tag);
        self.0.extend_from_slice(b);
        self.0.resize(self.0.len() + l - b.len(), 0);
        self
    }

    /// The length of the TLV last added, changed (to wrap TLVs in an
    /// array).
    pub fn array_header(mut self, tag: u16, len: usize) -> Cmd {
        put16(&mut self.0, len as u16);
        put16(&mut self.0, tag);
        self
    }

    pub fn done(self) -> Vec<u8> {
        self.0
    }
}

/// A MAC address as WMI carries it: two words.
pub fn mac_words(m: &[u8; 6]) -> [u32; 2] {
    [u32::from_le_bytes([m[0], m[1], m[2], m[3]]), u32::from_le_bytes([m[4], m[5], 0, 0])]
}

pub fn mac_from(b: &[u8], o: usize) -> [u8; 6] {
    let mut m = [0u8; 6];
    if o + 6 <= b.len() {
        m.copy_from_slice(&b[o..o + 6]);
    }
    m
}

/// The TLVs of an event (after the WMI header): tag and value.
pub fn tlvs(b: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    let mut o = 0;
    while o + 4 <= b.len() {
        let len = le16(b, o) as usize;
        let tag = le16(b, o + 2);
        o += 4;
        if o + len > b.len() {
            break;
        }
        out.push((tag, &b[o..o + len]));
        o += len;
    }
    out
}

/// An event: its id and TLVs.
pub fn event(b: &[u8]) -> Option<(u32, &[u8])> {
    (b.len() >= 4).then(|| (le32(b, 0) & 0x00ff_ffff, &b[4..]))
}

#[derive(Debug, Clone, Default)]
pub struct ServiceReady {
    pub abi: [u32; 6],
    pub fw_build: u32,
    pub num_rf_chains: u32,
    pub eeprom_rd: u32,
    /// {request id, unit size, unit info, units}.
    pub mem_reqs: Vec<[u32; 4]>,
    pub services: Vec<u32>,
    pub mac: Option<[u8; 6]>,
}

pub fn parse_service_ready(t: &[u8]) -> Option<ServiceReady> {
    let mut sr = ServiceReady::default();
    let mut seen = false;
    for (tag, v) in tlvs(t) {
        match tag {
            tag::SERVICE_READY if v.len() >= 4 * 7 => {
                seen = true;
                sr.fw_build = le32(v, 0);
                for i in 0..6 {
                    sr.abi[i] = le32(v, 4 + i * 4);
                }
                sr.num_rf_chains = le32(v, 4 * 9);
            }
            tag::HAL_REG_CAP => sr.eeprom_rd = le32(v, 0),
            tag::ARRAY_UINT32 if sr.services.is_empty() => {
                sr.services = v.as_chunks::<4>().0.iter().map(|&c| u32::from_le_bytes(c)).collect();
            }
            tag::ARRAY_STRUCT => {
                for (t2, r) in tlvs(v) {
                    if t2 == tag::MEM_REQ && r.len() >= 16 {
                        sr.mem_reqs.push([le32(r, 0), le32(r, 4), le32(r, 8), le32(r, 12)]);
                    }
                }
            }
            _ => {}
        }
    }
    seen.then_some(sr)
}

/// The units a memory request needs: per peer or per vdev, or as
/// given.
pub fn mem_units(req: &[u32; 4], vdevs: u32, peers: u32) -> u32 {
    let info = req[2];
    if info & 0x1 != 0 {
        vdevs + 1
    } else if info & 0x6 != 0 {
        peers + 1
    } else {
        req[3]
    }
}

pub const NUM_VDEVS: u32 = 4;
pub const NUM_PEERS: u32 = 16;

/// INIT: the ABI (left at zero), the resource configuration of the PCIe
/// station chips, the host memory chunks ({request id, address, size}).
pub fn init(chunks: &[(u32, u32, u32)], rf_chains: u32) -> Vec<u8> {
    let mask = (1 << rf_chains.clamp(1, 8)) - 1;
    let mut abi = [0u32; 7];
    abi[6] = chunks.len() as u32;
    let mut rc = [0u32; 72];
    for (i, v) in [
        (0, NUM_VDEVS),
        (1, NUM_PEERS),
        (2, 3),   // offload peers
        (3, 3),   // offload reorder buffers
        (4, 2),   // keys per peer
        (5, 32),  // TIDs
        (6, 16),  // address search skid
        (7, mask),
        (8, mask),
        (9, 100), // receive timeouts of the four access categories
        (10, 100),
        (11, 100),
        (12, 40),
        (13, DECAP_RAW),
        (14, 4), // scans pending
        (15, 3), // beacon miss offload vdevs
        (16, 3), // roaming offload vdevs
        (17, 8), // roaming profiles
        (21, 1024),
        (27, 2),     // group key offload vdevs
        (28, 0x400), // MSDU descriptors
        (29, 0xa),   // fragments
        (30, 1),     // TDLS vdevs
        (31, 8),
        (32, 2), // beacon offload vdevs
        (33, 0x20),
        (34, 0x16),
        (43, 0x20),  // flag1
        (53, 1),     // pdev ids are used
        (67, 0x200), // flags2: no per-packet statistics
    ] {
        rc[i] = v;
    }
    let mut c = Cmd::new(cmd::INIT).words(tag::INIT, &abi).words(tag::RESOURCE_CONFIG, &rc).array_header(tag::ARRAY_STRUCT, chunks.len() * 16);
    for &(id, ptr, size) in chunks {
        c = c.words(tag::MEM_CHUNK, &[id, ptr, size]);
    }
    c.done()
}

/// Both bands at once (hardware mode 1), after READY.
pub fn set_hw_mode_dbs() -> Vec<u8> {
    Cmd::new(cmd::PDEV_SET_HW_MODE).words(tag::PDEV_SET_HW_MODE, &[0, 1, 0]).done()
}

/// READY: the firmware's MAC address and status.
pub fn parse_ready(t: &[u8]) -> Option<([u8; 6], u32)> {
    tlvs(t).into_iter().find(|(tg, v)| *tg == tag::READY && v.len() >= 36).map(|(_, v)| (mac_from(v, 24), le32(v, 32)))
}

pub fn freq(ch: u8) -> u32 {
    match ch {
        14 => 2484,
        1..=13 => 2407 + 5 * ch as u32,
        _ => 5000 + 5 * ch as u32,
    }
}

pub fn channel_of(mhz: u32) -> u8 {
    match mhz {
        2484 => 14,
        2412..=2472 => ((mhz - 2407) / 5) as u8,
        5000..=5900 => ((mhz - 5000) / 5) as u8,
        _ => 0,
    }
}

/// The channels passive only: 12, 13 and 14 (not everywhere) and the
/// 5 GHz ones (the regulatory domain is not read).
pub fn passive(ch: u8) -> bool {
    ch >= 12
}

/// A `wmi_channel`: 6 words.
pub fn channel(ch: u8) -> [u32; 6] {
    let f = freq(ch);
    let mode = if ch > 14 { MODE_11A } else { MODE_11G };
    let mut flags = mode;
    if passive(ch) {
        flags |= 1 << 7;
    }
    // 20 dBm in half dBm: min, max, regulatory power; antenna gain 0
    // and the maximum transmit power.
    let reginfo0 = 40 << 8 | 40 << 16;
    let reginfo1 = 40 << 8;
    [f, f, 0, flags, reginfo0, reginfo1]
}

pub fn scan_chan_list(chans: &[u8]) -> Vec<u8> {
    let mut c = Cmd::new(cmd::SCAN_CHAN_LIST).words(tag::SCAN_CHAN_LIST, &[chans.len() as u32, 0, 0]).array_header(tag::ARRAY_STRUCT, chans.len() * 28);
    for &ch in chans {
        c = c.words(tag::CHANNEL, &channel(ch));
    }
    c.done()
}

/// What a scan does: one channel, active (with an SSID, or a
/// wildcard) or passive, for `dwell` ms.
#[derive(Debug, Clone)]
pub struct Scan<'a> {
    pub id: u32,
    pub vdev: u32,
    pub ch: u8,
    pub dwell: u32,
    pub active: bool,
    pub ssid: &'a [u8],
}

pub fn start_scan(s: &Scan<'_>) -> Vec<u8> {
    let mut flags = if s.active { SCAN_ADD_BCAST_PROBE | SCAN_CHAN_STAT } else { SCAN_FLAG_PASSIVE | SCAN_FILTER_PROBE_REQ };
    if s.ch <= 14 {
        flags |= SCAN_ADD_CCK;
    } else {
        flags |= SCAN_ADD_OFDM;
    }
    let nssid = if s.active { 1 } else { 0 };
    let common = [
        s.id | SCAN_ID_BASE,
        1 | SCAN_ID_BASE,
        s.vdev,
        1,
        SCAN_NOTIFY,
        s.dwell,
        s.dwell,
        50,
        500,
        if s.active { s.dwell / 2 } else { 0 },
        0,
        0,
        s.dwell * 2 + 1000,
        if s.active { 5 } else { 0 },
        flags,
    ];
    let mut w = common.to_vec();
    // burst, channels, bssids, ssids, IE length, probes, MAC and mask.
    w.extend_from_slice(&[0, 1, 1, nssid, 0, 3, 0, 0, 0, 0]);
    // IE bitmap, vendor OUIs, extended flags, the dwell times by band and
    // the start offset.
    w.extend_from_slice(&[0; 8]);
    w.extend_from_slice(&[0, 0, if s.active { s.dwell } else { 0 }, 0, 0, 0]);
    let mut ssid = Vec::new();
    if s.active {
        let n = s.ssid.len().min(32);
        put32(&mut ssid, n as u32);
        let mut b = [0u8; 32];
        b[..n].copy_from_slice(&s.ssid[..n]);
        ssid.extend_from_slice(&b);
    }
    Cmd::new(cmd::START_SCAN)
        .words(tag::START_SCAN, &w)
        .words(tag::ARRAY_UINT32, &[freq(s.ch)])
        .bytes(tag::ARRAY_FIXED_STRUCT, &ssid)
        .words(tag::ARRAY_FIXED_STRUCT, &mac_words(&[0xff; 6]))
        .bytes(tag::ARRAY_BYTE, &[])
        .done()
}

pub fn stop_scan(id: u32, vdev: u32) -> Vec<u8> {
    Cmd::new(cmd::STOP_SCAN).words(tag::STOP_SCAN, &[1 | SCAN_ID_BASE, id | SCAN_ID_BASE, 0, vdev, 0]).done()
}

/// SCAN event: type, reason, frequency, scan id.
pub fn parse_scan_event(t: &[u8]) -> Option<(u32, u32, u32, u32)> {
    tlvs(t)
        .into_iter()
        .find(|(tg, v)| *tg == tag::SCAN_EVENT && v.len() >= 20)
        .map(|(_, v)| (le32(v, 0), le32(v, 4), le32(v, 8), le32(v, 16) & !SCAN_ID_BASE))
}

pub fn vdev_create(vdev: u32, mac: &[u8; 6], streams: u32) -> Vec<u8> {
    let m = mac_words(mac);
    Cmd::new(cmd::VDEV_CREATE)
        .words(tag::VDEV_CREATE, &[vdev, VDEV_TYPE_STA, 0, m[0], m[1], 2, 0, 0, 0])
        .array_header(tag::ARRAY_STRUCT, 2 * 16)
        .words(tag::VDEV_TXRX_STREAMS, &[0, streams, streams])
        .words(tag::VDEV_TXRX_STREAMS, &[1, streams, streams])
        .done()
}

pub fn vdev_set_param(vdev: u32, param: u32, value: u32) -> Vec<u8> {
    Cmd::new(cmd::VDEV_SET_PARAM).words(tag::VDEV_SET_PARAM, &[vdev, param, value]).done()
}

pub fn vdev_delete(vdev: u32) -> Vec<u8> {
    Cmd::new(cmd::VDEV_DELETE).words(tag::VDEV_DELETE, &[vdev]).done()
}

pub fn vdev_start(vdev: u32, ch: u8, ssid: &[u8], streams: u32) -> Vec<u8> {
    // vdev, requestor, beacon interval, DTIM period, flags.
    let mut w = Vec::from([vdev, 0, 100, 1, START_SW_CRYPTO]);
    let n = ssid.len().min(32);
    w.push(n as u32);
    let mut b = [0u8; 32];
    b[..n].copy_from_slice(&ssid[..n]);
    for &c in b.as_chunks::<4>().0 {
        w.push(u32::from_le_bytes(c));
    }
    // Beacon rate and power, NoA descriptors, hardware ACK, streams (tx,
    // rx), HE, CAC time, regulatory domain, minimum rate, multi-BSSID.
    w.extend_from_slice(&[0, 0, 0, 0, streams, streams, 0, 0, 0, 0, 0, 0]);
    Cmd::new(cmd::VDEV_START).words(tag::VDEV_START, &w).words(tag::CHANNEL, &channel(ch)).array_header(tag::ARRAY_STRUCT, 0).done()
}

/// VDEV_START_RESP: vdev, status (0 = started).
pub fn parse_vdev_start_resp(t: &[u8]) -> Option<(u32, u32)> {
    tlvs(t).into_iter().find(|(tg, v)| *tg == tag::VDEV_START_RESP && v.len() >= 16).map(|(_, v)| (le32(v, 0), le32(v, 12)))
}

pub fn vdev_up(vdev: u32, aid: u16, bssid: &[u8; 6]) -> Vec<u8> {
    let m = mac_words(bssid);
    Cmd::new(cmd::VDEV_UP).words(tag::VDEV_UP, &[vdev, aid as u32, m[0], m[1], 0, 0, 0, 0]).done()
}

pub fn vdev_down(vdev: u32) -> Vec<u8> {
    Cmd::new(cmd::VDEV_DOWN).words(tag::VDEV_DOWN, &[vdev]).done()
}

pub fn vdev_stop(vdev: u32) -> Vec<u8> {
    Cmd::new(cmd::VDEV_STOP).words(tag::VDEV_STOP, &[vdev]).done()
}

pub fn peer_create(vdev: u32, mac: &[u8; 6]) -> Vec<u8> {
    let m = mac_words(mac);
    Cmd::new(cmd::PEER_CREATE).words(tag::PEER_CREATE, &[vdev, m[0], m[1], 0]).done()
}

pub fn peer_delete(vdev: u32, mac: &[u8; 6]) -> Vec<u8> {
    let m = mac_words(mac);
    Cmd::new(cmd::PEER_DELETE).words(tag::PEER_DELETE, &[vdev, m[0], m[1]]).done()
}

pub fn peer_set_param(vdev: u32, mac: &[u8; 6], param: u32, value: u32) -> Vec<u8> {
    let m = mac_words(mac);
    Cmd::new(cmd::PEER_SET_PARAM).words(tag::PEER_SET_PARAM, &[vdev, m[0], m[1], param, value]).done()
}

/// The legacy rates of a band, in 500 kb/s units (CCK with bit 7).
pub fn legacy_rates(ch: u8) -> Vec<u8> {
    let ofdm = [12u8, 18, 24, 36, 48, 72, 96, 108];
    let mut v = Vec::new();
    if ch <= 14 {
        v.extend_from_slice(&[2 | 0x80, 4 | 0x80, 11 | 0x80, 22 | 0x80]);
    }
    v.extend_from_slice(&ofdm);
    v
}

pub fn peer_assoc(vdev: u32, mac: &[u8; 6], aid: u16, ch: u8) -> Vec<u8> {
    let m = mac_words(mac);
    let rates = legacy_rates(ch);
    let mode = if ch > 14 { MODE_11A } else { MODE_11G };
    let mut w = [0u32; 40];
    let head = [
        m[0],
        m[1],
        vdev,
        1, // a new association
        aid as u32,
        PEER_FLAG_AUTH | PEER_FLAG_QOS,
        0,
        1, // listen interval
        0,
        0,
        0,
        0,
        1, // one stream
        0,
        mode,
        0,
        0,
        rates.len() as u32,
        0,
    ];
    w[..head.len()].copy_from_slice(&head);
    Cmd::new(cmd::PEER_ASSOC)
        .words(tag::PEER_ASSOC, &w)
        .bytes(tag::ARRAY_BYTE, &rates)
        .bytes(tag::ARRAY_BYTE, &[])
        .words(tag::VHT_RATE_SET, &[0; 5])
        .array_header(tag::ARRAY_STRUCT, 0)
        .done()
}

/// The queue the card reorders one TID of a peer in (`paddr`: its
/// descriptor), with a window of one frame.
pub fn reorder_queue_setup(vdev: u32, mac: &[u8; 6], tid: u32, paddr: u32) -> Vec<u8> {
    let m = mac_words(mac);
    Cmd::new(cmd::REORDER_QUEUE_SETUP).words(tag::REORDER_QUEUE_SETUP, &[vdev, m[0], m[1], tid, paddr, 0, tid, 1, 1]).done()
}

/// A management frame to send on the vdev's channel: where it is, and its
/// first 64 bytes.
pub fn mgmt_tx(vdev: u32, id: u32, paddr: u32, frame: &[u8]) -> Vec<u8> {
    let head = &frame[..frame.len().min(64)];
    Cmd::new(cmd::MGMT_TX_SEND)
        .words(tag::MGMT_TX_SEND, &[vdev, id, 0, paddr, 0, frame.len() as u32, head.len() as u32, 0])
        .bytes(tag::ARRAY_BYTE, head)
        .done()
}

/// MGMT_TX_COMPLETION: descriptor id, status (0 = acknowledged).
pub fn parse_mgmt_tx_done(t: &[u8]) -> Option<(u32, u32)> {
    tlvs(t).into_iter().find(|(tg, v)| *tg == tag::MGMT_TX_COMPL && v.len() >= 8).map(|(_, v)| (le32(v, 0), le32(v, 4)))
}

/// A management frame the firmware received.
#[derive(Debug)]
pub struct MgmtRx<'a> {
    pub channel: u32,
    pub snr: u32,
    pub status: u32,
    pub frame: &'a [u8],
}

pub fn parse_mgmt_rx(t: &[u8]) -> Option<MgmtRx<'_>> {
    let v = tlvs(t);
    let (_, h) = v.iter().find(|(tg, h)| *tg == tag::MGMT_RX_HDR && h.len() >= 24)?;
    let (_, f) = v.iter().find(|(tg, _)| *tg == tag::ARRAY_BYTE)?;
    let len = (le32(h, 16) as usize).min(f.len());
    Some(MgmtRx { channel: le32(h, 0), snr: le32(h, 4), status: le32(h, 20), frame: &f[..len] })
}

/// PEER_STA_KICKOUT: the peer the firmware gave up on.
pub fn parse_kickout(t: &[u8]) -> Option<[u8; 6]> {
    tlvs(t).into_iter().find(|(tg, v)| *tg == tag::PEER_STA_KICKOUT && v.len() >= 6).map(|(_, v)| mac_from(v, 0))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lengths() {
        // The word counts of the Linux structures (without the TLV header).
        let len = |c: &[u8]| le16(c, 4) as usize / 4;
        assert_eq!(len(&init(&[(1, 0x1000, 64)], 2)), 7);
        assert_eq!(len(&vdev_start(0, 36, b"x", 2)), 26);
        assert_eq!(len(&vdev_up(0, 1, &[0; 6])), 8);
        assert_eq!(len(&peer_assoc(0, &[0; 6], 1, 1)), 40);
        let s = Scan { id: 1, vdev: 0, ch: 1, dwell: 100, active: true, ssid: b"abc" };
        assert_eq!(len(&start_scan(&s)), 39);
        assert_eq!(len(&reorder_queue_setup(0, &[0; 6], 3, 0x80)), 9);
    }

    #[test]
    fn events() {
        let ready = Cmd::new(ev::READY).words(tag::READY, &[0, 0, 0, 0, 0, 0, 0x3322_1100, 0x5544, 0]).done();
        let (id, t) = event(&ready).unwrap();
        assert_eq!(id, ev::READY);
        assert_eq!(parse_ready(t), Some(([0, 0x11, 0x22, 0x33, 0x44, 0x55], 0)));
        let tx = mgmt_tx(0, 7, 0x1000, &[0xb0; 70]);
        assert_eq!(tx.len(), 4 + 4 + 32 + 4 + 64);
        let done = Cmd::new(ev::MGMT_TX_COMPLETION).words(tag::MGMT_TX_COMPL, &[7, 1, 0, 0, 0]).done();
        assert_eq!(parse_mgmt_tx_done(event(&done).unwrap().1), Some((7, 1)));
    }
}
