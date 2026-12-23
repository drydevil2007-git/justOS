//! The Intel 9000 family (9260, 9461, 9462, 9560): the "gen1" layouts the
//! firmware of these cards speaks (firmware 46, the pre-MLD API).
//!
//! The transport is the older one: the driver itself copies the sections
//! into the card through the FH service channel, the TFDs are 128 bytes
//! with 20 buffers, the scheduler (SCD) is set up by the driver, and the
//! firmware comes in two images: INIT (calibrations, whose results the
//! driver keeps and hands back) and the runtime one, which pages part of
//! itself out of host memory.
//!
//! The layouts follow the Linux iwlwifi driver (fw/api/*.h, fw/paging.c,
//! iwl-fh.h, iwl-phy-db.c, pcie/tx.c, mvm/fw.c, mvm/mac-ctxt.c,
//! mvm/phy-ctxt.c, mvm/binding.c, mvm/sta.c, mvm/time-event.c, mvm/tx.c),
//! Copyright(C) 2012-2024 Intel Corporation, licensed "GPL-2.0 OR
//! BSD-3-Clause" and used here under BSD-3-Clause; written again in Rust,
//! no code copied.

use alloc::vec;
use alloc::vec::Vec;

/// A legacy TFD: 3 reserved bytes, the number of buffers, then 20 buffers
/// of {address low u32, (length << 4) | address bits 32-35 u16}, padded.
pub const TFD_LEN: usize = 128;
pub const TFD_MAX_TBS: usize = 20;
/// Every queue's TFD ring has this many entries (the hardware's size).
pub const RING: u32 = 256;
/// The byte-count table of one queue: 256 entries and the first 64 again.
pub const BC_QUEUE_LEN: usize = 320 * 2;
/// Queues the scheduler has.
pub const QUEUES: usize = 31;

/// The TX command (version 6) is 56 bytes; the 802.11 header follows.
pub const TX_CMD_LEN: usize = 56;
/// The part of a command the card reads from the first buffer.
pub const FIRST_TB: usize = 20;

/// TX command flags.
pub const TX_FLG_ACK: u32 = 1 << 3;
pub const TX_FLG_SEQ_CTL: u32 = 1 << 13;
pub const TX_FLG_MH_PAD: u32 = 1 << 20;
/// The TID of frames that are not QoS data.
pub const TID_NON_QOS: u8 = 8;

/// TX FIFOs (mvm's iwl_mvm_tx_fifo).
pub const FIFO_BK: u8 = 0;
pub const FIFO_BE: u8 = 1;
pub const FIFO_VI: u8 = 2;
pub const FIFO_VO: u8 = 3;
pub const FIFO_MCAST: u8 = 5;
pub const FIFO_CMD: u8 = 7;

/// Commands (all of the legacy group 0 but the paging one).
pub const ADD_STA: u8 = 0x18;
pub const REMOVE_STA: u8 = 0x19;
pub const SCD_QUEUE_CFG: u8 = 0x1D;
pub const MAC_CONTEXT: u8 = 0x28;
pub const TIME_EVENT: u8 = 0x29;
pub const BINDING: u8 = 0x2B;
pub const PHY_CONTEXT: u8 = 0x08;
pub const PHY_CONFIGURATION: u8 = 0x6A;
pub const CALIB_RES_NOTIF_PHY_DB: u8 = 0x6B;
pub const PHY_DB: u8 = 0x6C;
/// FW_PAGING_BLOCK_CMD, of the long group 1.
pub const PAGING_GROUP: u8 = 1;
pub const PAGING: u8 = 0x4F;

/// Context actions.
pub const ADD: u32 = 1;
pub const MODIFY: u32 = 2;
pub const REMOVE: u32 = 3;
pub const INVALID: u32 = 0xFFFF_FFFF;

/// MAC_INDEX_AUX: the MAC id the auxiliary station belongs to.
pub const MAC_INDEX_AUX: u32 = 4;
/// Station types (ADD_STA version 10).
pub const STA_LINK: u8 = 0;
pub const STA_AUX: u8 = 4;
/// ADD_STA modify mask: the queues changed.
pub const STA_MODIFY_QUEUES: u8 = 1 << 7;
/// The API flag that says ADD_STA has the station type (version 10).
pub const API_STA_TYPE: u32 = 30;

/// PHY_DB entry types.
pub const PHY_DB_CFG: u16 = 1;
pub const PHY_DB_CALIB_NCH: u16 = 2;
pub const PHY_DB_CALIB_CHG_PAPD: u16 = 4;
pub const PHY_DB_CALIB_CHG_TXP: u16 = 5;

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// A little-endian payload builder.
struct B(Vec<u8>);

impl B {
    fn new(len: usize) -> B {
        B(vec![0; len])
    }
    fn u8(mut self, at: usize, v: u8) -> B {
        self.0[at] = v;
        self
    }
    fn u16(mut self, at: usize, v: u16) -> B {
        self.0[at..at + 2].copy_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(mut self, at: usize, v: u32) -> B {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
        self
    }
    fn bytes(mut self, at: usize, v: &[u8]) -> B {
        self.0[at..at + v.len()].copy_from_slice(v);
        self
    }
}

/// Writes a legacy TFD with the buffers `tbs` (address, length).
pub fn tfd(tfd: &mut [u8], tbs: &[(u64, u16)]) {
    tfd[..TFD_LEN].fill(0);
    let n = tbs.len().min(TFD_MAX_TBS);
    tfd[3] = n as u8;
    for (i, &(addr, len)) in tbs.iter().take(n).enumerate() {
        let at = 4 + i * 6;
        tfd[at..at + 4].copy_from_slice(&(addr as u32).to_le_bytes());
        let hi = ((addr >> 32) & 0xF) as u16 | (len & 0xFFF) << 4;
        tfd[at + 4..at + 6].copy_from_slice(&hi.to_le_bytes());
    }
}

/// The short command header (group 0): command, flags, sequence (queue 0,
/// the index).
pub fn short_header(cmd: u8, index: u16) -> [u8; 4] {
    let s = (index & 0xFF).to_le_bytes();
    [cmd, 0, s[0], s[1]]
}

/// The legacy rate codes: (PLCP value, CCK) for 1, 2, 5.5, 11 Mb/s and
/// 6 to 54 Mb/s.
const CCK: [u32; 4] = [10, 20, 55, 110];
const OFDM: [u32; 8] = [13, 15, 5, 7, 9, 11, 1, 3];

/// rate_n_flags (version 1) of CCK rate `index` (0-3) on antennas `ant`.
pub fn rate_cck(index: usize, ant: u8) -> u32 {
    CCK[index.min(3)] | 1 << 9 | ((ant as u32) & 3) << 14
}
/// rate_n_flags (version 1) of OFDM rate `index` (0-7: 6 to 54 Mb/s).
pub fn rate_ofdm(index: usize, ant: u8) -> u32 {
    OFDM[index.min(7)] | ((ant as u32) & 3) << 14
}

/// What goes into a TX command besides the frame.
#[derive(Clone, Copy, Debug)]
pub struct TxParams {
    pub rate: u32,
    pub sta: u8,
    /// The frame's TID (TID_NON_QOS for all but QoS data).
    pub tid: u8,
    pub data: bool,
    /// Association requests wait longer for the power save of the AP.
    pub assoc: bool,
    pub unicast: bool,
    /// The address of the command's scratch area (the card writes there).
    pub scratch: u64,
}

/// The TX command (version 6) followed by the 802.11 header `hdr`, for a
/// frame of `frame_len` bytes; and whether the buffer after it must be
/// padded (the header's length is not a multiple of 4).
pub fn tx_cmd(frame_len: usize, hdr: &[u8], p: &TxParams) -> Vec<u8> {
    let h = hdr.len();
    let pad = !h.is_multiple_of(4);
    let mut flags = 0;
    if p.unicast {
        flags |= TX_FLG_ACK;
    }
    if p.tid == TID_NON_QOS {
        flags |= TX_FLG_SEQ_CTL;
    }
    if pad {
        flags |= TX_FLG_MH_PAD;
    }
    let offload: u16 = if pad { 1 << 13 } else { 0 };
    let pm_timeout: u16 = if p.data {
        0
    } else if p.assoc {
        3
    } else {
        2
    };
    B::new(TX_CMD_LEN + h)
        .u16(0, frame_len as u16)
        .u16(2, offload)
        .u32(4, flags)
        .u32(12, p.rate)
        .u8(16, p.sta)
        .u32(40, 0xFFFF_FFFF)
        .u32(44, p.scratch as u32)
        .u8(48, (p.scratch >> 32) as u8)
        .u8(49, 3)
        .u8(50, if p.data { 15 } else { 3 })
        .u8(51, p.tid)
        .u16(52, pm_timeout)
        .bytes(TX_CMD_LEN, hdr)
        .0
}

/// The length of the second buffer of a TX: the command header, the TX
/// command and the 802.11 header after the first 20 bytes, rounded to 4.
pub fn tx_tb1_len(hdr_len: usize) -> usize {
    (4 + TX_CMD_LEN + hdr_len - FIRST_TB).next_multiple_of(4)
}

/// The scheduler's byte-count entry for a frame of `len` bytes to `sta`
/// (the frame, its CRC and the delimiter), in dwords as the 9000 reads it.
pub fn byte_count(len: usize, sta: u8) -> u16 {
    ((len + 8).div_ceil(4) as u16 & 0xFFF) | (sta as u16 & 0xF) << 12
}

/// What the ALIVE notification (versions 3 to 5) says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alive {
    pub ok: bool,
    pub lmac_major: u32,
    pub lmac_minor: u32,
    pub umac_major: u32,
    /// Where the scheduler's memory starts.
    pub scd_base: u32,
}

pub fn alive(data: &[u8]) -> Option<Alive> {
    if data.len() < 68 {
        return None;
    }
    // Version 3 has one LMAC, versions 4 and 5 two.
    let umac = if data.len() >= 116 { 100 } else { 52 };
    Some(Alive {
        ok: le16(data, 0) == 0xCAFE,
        lmac_major: le32(data, 4),
        lmac_minor: le32(data, 8),
        umac_major: le32(data, umac),
        scd_base: le32(data, 40),
    })
}

/// A TX response (version 3): (success, the next index the scheduler
/// wants: frames before it are done).
pub fn tx_response(data: &[u8]) -> Option<(bool, u16)> {
    if data.len() < 40 {
        return None;
    }
    let frames = data[0].max(1) as usize;
    let status = le16(data, 36) & 0xFF;
    let at = 36 + frames * 4;
    let ssn = if data.len() >= at + 4 { (le32(data, at) & 0xFFF) as u16 } else { u16::MAX };
    Some((status == 1 || status == 2, ssn))
}

/// PHY_CONFIGURATION (versions 1 and 2): the radio's configuration and
/// the calibrations to run (flow, event).
pub fn phy_configuration(phy_config: u32, calib: (u32, u32)) -> Vec<u8> {
    B::new(12).u32(0, phy_config).u32(4, calib.0).u32(8, calib.1).0
}

/// A calibration result of the INIT image: (type, its data); None if it
/// is not one the runtime image wants back.
pub fn phy_db_entry(notif: &[u8]) -> Option<(u16, &[u8])> {
    if notif.len() < 4 {
        return None;
    }
    let t = le16(notif, 0);
    let len = (le16(notif, 2) as usize).min(notif.len() - 4);
    matches!(t, PHY_DB_CFG | PHY_DB_CALIB_NCH | PHY_DB_CALIB_CHG_PAPD | PHY_DB_CALIB_CHG_TXP).then(|| (t, &notif[4..4 + len]))
}

/// The calibration results, kept per (type, channel group); sent back in
/// the order the firmware wants them.
#[derive(Default)]
pub struct PhyDb {
    entries: Vec<(u16, Vec<u8>)>,
}

impl PhyDb {
    pub fn add(&mut self, t: u16, data: &[u8]) {
        // The channel group is the data's first u16 for PAPD and TXP.
        let group = |d: &[u8]| if matches!(t, PHY_DB_CALIB_CHG_PAPD | PHY_DB_CALIB_CHG_TXP) && d.len() >= 2 { le16(d, 0) } else { 0 };
        let g = group(data);
        match self.entries.iter_mut().find(|(et, ed)| *et == t && group(ed) == g) {
            Some(e) => e.1 = data.to_vec(),
            None => self.entries.push((t, data.to_vec())),
        }
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// The PHY_DB commands: the configuration, the channel calibration,
    /// then every PAPD and every TX power group.
    pub fn commands(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for t in [PHY_DB_CFG, PHY_DB_CALIB_NCH, PHY_DB_CALIB_CHG_PAPD, PHY_DB_CALIB_CHG_TXP] {
            for (_, d) in self.entries.iter().filter(|e| e.0 == t) {
                out.push(B::new(4 + d.len()).u16(0, t).u16(2, d.len() as u16).bytes(4, d).0);
            }
        }
        out
    }
}

/// The paging blocks of a runtime image: the CSS section in a 4 KiB block,
/// then the pages in blocks of 8 (32 KiB).
pub const PAGE: usize = 4096;
pub const PAGING_BLOCK: usize = 8 * PAGE;

/// (blocks after the CSS one, pages in the last block) for `paging_size`.
pub fn paging_layout(paging_size: u32) -> (u32, u32) {
    let pages = paging_size / PAGE as u32;
    let blocks = pages.div_ceil(8).max(1);
    (blocks, pages - 8 * (blocks - 1))
}

/// FW_PAGING_BLOCK_CMD: secured, enabled; `addrs` = the blocks' addresses
/// (the CSS block first).
pub fn paging_cmd(paging_size: u32, addrs: &[u64]) -> Vec<u8> {
    let (blocks, last) = paging_layout(paging_size);
    let mut b = B::new(12 + 33 * 4).u32(0, 1 << 9 | 1 << 8 | last).u32(4, 15).u32(8, blocks);
    for (i, a) in addrs.iter().take(33).enumerate() {
        b = b.u32(12 + i * 4, (a >> 12) as u32);
    }
    b.0
}

/// The PHY band of a channel: 0 = 5 GHz, 1 = 2.4 GHz.
pub fn band(channel: u8) -> u8 {
    if channel <= 14 { 1 } else { 0 }
}

/// PHY_CONTEXT versions 1 and 2, 20 MHz: `wide_channel` when the firmware
/// has the ultra high band capability (32-bit channel number).
pub fn phy_context(id: u32, action: u32, channel: u8, tx_ant: u8, rx_ant: u8, wide_channel: bool) -> Vec<u8> {
    let b = B::new(if wide_channel { 40 } else { 36 }).u32(0, id).u32(4, action);
    let (b, tail) = if wide_channel {
        (b.u32(16, channel as u32).u8(20, band(channel)), 24)
    } else {
        (b.u8(16, band(channel)).u8(17, channel), 20)
    };
    let n = if rx_ant.count_ones() >= 2 { 2 } else { 1 };
    let rx = ((rx_ant as u32) & 7) << 1 | n << 10 | n << 12;
    b.u32(tail, tx_ant as u32).u32(tail + 4, rx).0
}

/// BINDING (version 1): the MAC `mac` bound to PHY `phy`.
pub fn binding(phy: u32, action: u32, mac: u32) -> Vec<u8> {
    B::new(24).u32(0, phy).u32(4, action).u32(8, mac).u32(12, INVALID).u32(16, INVALID).u32(20, phy).0
}

/// The 802.11 EDCA defaults for the firmware's ACs (BK, BE, VI, VO):
/// cw_min, cw_max, aifsn, TXOP (µs), FIFO.
const EDCA: [(u16, u16, u8, u16, u8); 4] =
    [(15, 1023, 7, 0, FIFO_BK), (15, 1023, 3, 0, FIFO_BE), (7, 15, 2, 3008, FIFO_VI), (3, 7, 2, 1504, FIFO_VO)];

/// The station MAC's state.
#[derive(Clone, Copy, Debug)]
pub struct Mac<'a> {
    pub id: u32,
    pub addr: &'a [u8; 6],
    pub bssid: &'a [u8; 6],
    pub channel: u8,
    pub assoc: bool,
    pub aid: u16,
    pub beacon_int: u32,
}

/// MAC_CONTEXT (version 1) for a BSS station: group frames, and beacons
/// too while not associated.
pub fn mac_context(m: &Mac<'_>, action: u32) -> Vec<u8> {
    let mut filter = 1 << 2;
    if !m.assoc {
        filter |= 1 << 6;
    }
    let five = band(m.channel) == 0;
    let mut b = B::new(148)
        .u32(0, m.id)
        .u32(4, action)
        .u32(8, 5)
        .bytes(16, m.addr)
        .bytes(24, m.bssid)
        .u32(32, if five { 0 } else { 0xF })
        .u32(36, 0x15)
        .u32(48, if five { 1 << 4 } else { 0 })
        .u32(52, filter)
        .u32(56, 1);
    for (i, &(cmin, cmax, aifs, txop, fifo)) in EDCA.iter().enumerate() {
        let at = 60 + i * 8;
        b = b.u16(at, cmin).u16(at + 2, cmax).u8(at + 4, aifs).u8(at + 5, 1 << fifo).u16(at + 6, txop);
    }
    if m.assoc {
        b = b.u32(100, 1).u32(116, m.beacon_int).u32(124, m.beacon_int).u32(132, 10).u32(136, m.aid as u32);
    }
    b.0
}

/// A station of ADD_STA.
#[derive(Clone, Copy, Debug)]
pub struct Sta<'a> {
    pub id: u8,
    pub mac: u32,
    pub addr: &'a [u8; 6],
    pub kind: u8,
    pub queues: u32,
    pub aid: u16,
}

/// ADD_STA: add (`modify` false) or modify, with `modify_mask`. Version
/// 10 is 48 bytes; version 7 is its first 44, without the station type.
pub fn add_sta(s: &Sta<'_>, modify: bool, modify_mask: u8, with_type: bool) -> Vec<u8> {
    let b = B::new(48)
        .u8(0, modify as u8)
        .u16(2, 0xFFFF)
        .u32(4, s.mac)
        .bytes(8, s.addr)
        .u8(16, s.id)
        .u8(17, modify_mask)
        .u16(36, s.aid)
        .u32(40, s.queues);
    let mut v = if with_type { b.u8(35, s.kind).0 } else { b.0 };
    if !with_type {
        v.truncate(44);
    }
    v
}

/// ADD_STA's response says success (ADD_STA_SUCCESS).
pub fn add_sta_ok(resp: &[u8]) -> bool {
    resp.len() >= 4 && le32(resp, 0) & 0xFF == 1
}

/// REMOVE_STA.
pub fn remove_sta(id: u8) -> Vec<u8> {
    vec![id, 0, 0, 0]
}

/// SCD_QUEUE_CFG (version 1): enable or disable `queue` for `tid` of
/// `sta`, on `fifo`, starting at `ssn`.
pub fn scd_queue_cfg(queue: u8, sta: u8, tid: u8, fifo: u8, enable: bool, ssn: u16) -> Vec<u8> {
    B::new(12).u8(1, sta).u8(2, tid).u8(3, queue).u8(4, enable as u8).u8(6, fifo).u8(7, 64).u16(8, ssn).0
}

/// TIME_EVENT (version 2): add a time event that keeps the radio on the
/// MAC's channel for `duration` TU from now (TE_BSS_STA_AGGRESSIVE_ASSOC),
/// or remove the one with `unique_id`.
pub fn time_event_add(mac: u32, apply_time: u32, duration: u32) -> Vec<u8> {
    B::new(36)
        .u32(0, mac)
        .u32(4, ADD)
        .u32(12, apply_time)
        .u32(16, duration / 2)
        .u32(24, 1)
        .u32(28, duration)
        .u8(32, 1)
        .u16(34, 1 << 0 | 1 << 1 | 1 << 11)
        .0
}
pub fn time_event_remove(mac: u32, unique_id: u32) -> Vec<u8> {
    B::new(36).u32(0, mac).u32(4, REMOVE).u32(8, unique_id).0
}
/// The TIME_EVENT response: (status, unique id).
pub fn time_event_response(data: &[u8]) -> Option<(u32, u32)> {
    (data.len() >= 12).then(|| (le32(data, 0), le32(data, 8)))
}

/// The sections of a gen1 image, as the driver loads them: those of CPU1,
/// those of CPU2 (each with its address in the card), and the paging ones
/// (the CSS, then the pages).
pub struct Image<'a> {
    pub cpu1: Vec<crate::Section<'a>>,
    pub cpu2: Vec<crate::Section<'a>>,
    pub paging: Vec<&'a [u8]>,
}

pub fn split<'a>(sections: &[crate::Section<'a>]) -> Result<Image<'a>, &'static str> {
    let mut img = Image { cpu1: Vec::new(), cpu2: Vec::new(), paging: Vec::new() };
    let mut part = 0;
    for s in sections {
        if s.offset == crate::SEPARATOR_CPU || s.offset == crate::SEPARATOR_PAGING {
            part = if s.offset == crate::SEPARATOR_PAGING { 2 } else { part.max(1) };
            continue;
        }
        match part {
            0 => img.cpu1.push(*s),
            1 => img.cpu2.push(*s),
            _ => img.paging.push(s.data),
        }
    }
    if img.cpu1.is_empty() {
        return Err("no CPU1 sections");
    }
    if !img.paging.is_empty() && img.paging.len() != 2 {
        return Err("unexpected paging sections");
    }
    Ok(img)
}

// The 7000 and 8000 families: one receive queue, the PHY's report in its
// own notification before each frame (mvm/rx.c), and the NVM read by
// command (mvm/nvm.c, iwl-nvm-parse.c).

pub const RX_PHY: (u8, u8) = (0, 0xC0);
pub const RX_MPDU_OLD: (u8, u8) = (0, 0xC1);
pub const NVM_ACCESS: u8 = 0x88;
/// The NVM sections: the 7000 family's hardware one (big-endian words) and
/// the 8000 family's MAC address override.
pub const NVM_HW_7000: u16 = 0;
pub const NVM_MAC_OVERRIDE: u16 = 11;

/// REPLY_RX_PHY_CMD: (channel, signal in dBm) of the frames that follow.
pub fn rx_phy(data: &[u8]) -> Option<(u8, i8)> {
    if data.len() < 32 {
        return None;
    }
    let ch = le16(data, 22).min(255) as u8;
    let e = le32(data, 28);
    // Energy of antennas A and B, a positive loss; 0: the chain heard nothing.
    let best = [e & 0xFF, (e >> 8) & 0xFF].into_iter().filter(|&v| v != 0).min().unwrap_or(100);
    Some((ch, -(best.min(127) as i8)))
}

/// REPLY_RX_MPDU_CMD: the frame (no padding, no FCS); None if its CRC
/// failed or the FIFO overflowed.
pub fn rx_mpdu_old(data: &[u8]) -> Option<&[u8]> {
    if data.len() < 4 {
        return None;
    }
    let len = le16(data, 0) as usize;
    if 4 + len + 4 > data.len() {
        return None;
    }
    let status = le32(data, 4 + len);
    if status & 3 != 3 {
        return None;
    }
    Some(&data[4..4 + len])
}

/// NVM_ACCESS_CMD (version 2): read `len` bytes of a section.
pub fn nvm_read(section: u16, offset: u16, len: u16) -> Vec<u8> {
    B::new(8).u16(2, section).u16(4, offset).u16(6, len).0
}

/// Its response: the bytes read, None if the status says no.
pub fn nvm_data(r: &[u8]) -> Option<&[u8]> {
    if r.len() < 8 || le16(r, 6) != 0 {
        return None;
    }
    let n = (le16(r, 2) as usize).min(r.len() - 8);
    Some(&r[8..8 + n])
}

/// The 7000 family's address in its NVM hardware section: word 0x15, the
/// bytes of each 16-bit word swapped.
pub fn nvm_mac_7000(hw: &[u8]) -> Option<[u8; 6]> {
    let a = hw.get(0x2A..0x30)?;
    Some([a[1], a[0], a[3], a[2], a[5], a[4]])
}

/// The 8000 family's override section: the address at word 1 as it is,
/// unless it is the placeholder some cards carry.
pub fn nvm_mac_override(sec: &[u8]) -> Option<[u8; 6]> {
    let a: [u8; 6] = sec.get(2..8)?.try_into().ok()?;
    let ok = a[0] & 1 == 0 && a.iter().any(|&b| b != 0) && a != [0x02, 0xCC, 0xAA, 0xFF, 0xEE, 0x00];
    ok.then_some(a)
}

/// The 8000 family's address in the WFMP registers.
pub fn wfmp_mac(a0: u32, a1: u32) -> [u8; 6] {
    let (x, y) = (a0.to_le_bytes(), a1.to_le_bytes());
    [x[3], x[2], x[1], x[0], y[1], y[0]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn tfd_layout() {
        let mut t = [0xEEu8; TFD_LEN];
        tfd(&mut t, &[(0x3_1234_5678, 20), (0x1000, 100)]);
        assert_eq!(t[3], 2);
        assert_eq!(w32(&t, 4), 0x1234_5678);
        assert_eq!(u16::from_le_bytes([t[8], t[9]]), 20 << 4 | 3);
        assert_eq!(u16::from_le_bytes([t[14], t[15]]), 100 << 4);
        assert!(t[16..].iter().all(|&b| b == 0));
    }

    #[test]
    fn tx_command() {
        let hdr = [0u8; 26];
        let p = TxParams { rate: rate_cck(0, 1), sta: 1, tid: TID_NON_QOS, data: false, assoc: true, unicast: true, scratch: 0x1_0000_100C };
        let c = tx_cmd(60, &hdr, &p);
        assert_eq!(c.len(), 56 + 26);
        assert_eq!(u16::from_le_bytes([c[0], c[1]]), 60);
        assert_eq!(u16::from_le_bytes([c[2], c[3]]), 1 << 13);
        assert_eq!(w32(&c, 4), TX_FLG_ACK | TX_FLG_SEQ_CTL | TX_FLG_MH_PAD);
        assert_eq!(w32(&c, 12), 10 | 1 << 9 | 1 << 14);
        assert_eq!((c[16], w32(&c, 44), c[48], c[50], c[51], c[52]), (1, 0x100C, 1, 3, 8, 3));
        assert_eq!(tx_tb1_len(26), 68);
        assert_eq!(tx_tb1_len(24), 64);
        assert_eq!(rate_ofdm(0, 2), 13 | 2 << 14);
        assert_eq!(rate_ofdm(7, 1), 3 | 1 << 14);
        assert_eq!(byte_count(100, 2), 27 | 2 << 12);
    }

    #[test]
    fn old_receive_and_nvm() {
        let mut phy = [0u8; 68];
        phy[22] = 36;
        phy[28] = 0;
        phy[29] = 52;
        assert_eq!(rx_phy(&phy), Some((36, -52)));
        phy[28] = 47;
        assert_eq!(rx_phy(&phy), Some((36, -47)));
        let mut m = vec![30u8, 0, 0, 0];
        m.extend_from_slice(&[0x80; 30]);
        m.extend_from_slice(&3u32.to_le_bytes());
        assert_eq!(rx_mpdu_old(&m).map(|f| f.len()), Some(30));
        let n = m.len();
        m[n - 4] = 1;
        assert!(rx_mpdu_old(&m).is_none());
        assert!(rx_mpdu_old(&m[..20]).is_none());
        assert_eq!(nvm_read(11, 0, 0x30), [0, 0, 11, 0, 0, 0, 0x30, 0]);
        let mut r = vec![0, 0, 0x30, 0, 0, 0, 0, 0];
        r.extend((0..0x30).map(|i| i as u8));
        assert_eq!(nvm_data(&r).map(|d| d.len()), Some(0x30));
        assert_eq!(nvm_mac_7000(nvm_data(&r).unwrap()), Some([0x2B, 0x2A, 0x2D, 0x2C, 0x2F, 0x2E]));
        r[6] = 1;
        assert!(nvm_data(&r).is_none());
        assert_eq!(nvm_mac_override(&[0, 0, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55]), Some([0x00, 0x11, 0x22, 0x33, 0x44, 0x55]));
        assert!(nvm_mac_override(&[0, 0, 0x02, 0xCC, 0xAA, 0xFF, 0xEE, 0x00]).is_none());
        assert_eq!(wfmp_mac(0x0011_2233, 0x4455), [0x00, 0x11, 0x22, 0x33, 0x44, 0x55]);
    }

    #[test]
    fn alive_versions() {
        let mut a = [0u8; 68];
        a[0..2].copy_from_slice(&0xCAFEu16.to_le_bytes());
        a[4] = 46;
        a[40..44].copy_from_slice(&0x80_0000u32.to_le_bytes());
        a[52] = 7;
        let v = alive(&a).unwrap();
        assert!(v.ok);
        assert_eq!((v.lmac_major, v.scd_base, v.umac_major), (46, 0x80_0000, 7));
        let mut b = [0u8; 120];
        b[..68].copy_from_slice(&a);
        b[100] = 9;
        assert_eq!(alive(&b).unwrap().umac_major, 9);
        assert!(alive(&a[..60]).is_none());
    }

    #[test]
    fn tx_responses() {
        let mut t = [0u8; 44];
        t[0] = 1;
        t[36] = 1;
        t[40..44].copy_from_slice(&0x0000_1005u32.to_le_bytes());
        assert_eq!(tx_response(&t), Some((true, 5)));
        t[36] = 0x83;
        assert_eq!(tx_response(&t), Some((false, 5)));
    }

    #[test]
    fn calibrations_and_paging() {
        let mut db = PhyDb::default();
        db.add(PHY_DB_CALIB_CHG_TXP, &[1, 0, 9]);
        db.add(PHY_DB_CFG, &[1, 2, 3]);
        db.add(PHY_DB_CALIB_CHG_TXP, &[1, 0, 8]);
        db.add(PHY_DB_CALIB_CHG_TXP, &[2, 0, 7]);
        let c = db.commands();
        assert_eq!(c.len(), 3);
        assert_eq!(c[0], [1, 0, 3, 0, 1, 2, 3]);
        assert_eq!(c[1], [5, 0, 3, 0, 1, 0, 8]);
        assert_eq!(phy_db_entry(&[4, 0, 2, 0, 9, 9, 9]), Some((4, &[9u8, 9][..])));
        assert_eq!(phy_db_entry(&[3, 0, 0, 0]), None);
        // 241664 bytes: 59 pages, 8 blocks, 3 pages in the last.
        assert_eq!(paging_layout(241_664), (8, 3));
        let p = paging_cmd(241_664, &[0x1000, 0x8000_0000]);
        assert_eq!((p.len(), w32(&p, 0), w32(&p, 4), w32(&p, 8)), (144, 3 | 3 << 8, 15, 8));
        assert_eq!((w32(&p, 12), w32(&p, 16)), (1, 0x8_0000));
        assert_eq!(phy_configuration(0x330018, (1, 2)), [0x18, 0, 0x33, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
    }

    #[test]
    fn contexts_and_stations() {
        let a = [2, 0, 0, 0, 0, 1];
        let bss = [4, 5, 6, 7, 8, 9];
        let p = phy_context(0, ADD, 36, 3, 3, true);
        assert_eq!((p.len(), w32(&p, 16), p[20], w32(&p, 24), w32(&p, 28)), (40, 36, 0, 3, 3 << 1 | 2 << 10 | 2 << 12));
        let p = phy_context(0, MODIFY, 6, 1, 1, false);
        assert_eq!((p.len(), &p[16..20], w32(&p, 20)), (36, &[1u8, 6, 0, 0][..], 1));
        let b = binding(0, ADD, 0);
        assert_eq!((b.len(), w32(&b, 8), w32(&b, 12), w32(&b, 20)), (24, 0, INVALID, 0));
        let m = Mac { id: 0, addr: &a, bssid: &bss, channel: 1, assoc: false, aid: 0, beacon_int: 100 };
        let c = mac_context(&m, ADD);
        assert_eq!((c.len(), w32(&c, 8), w32(&c, 32), w32(&c, 52), w32(&c, 100)), (148, 5, 0xF, 0x44, 0));
        assert_eq!(&c[16..22], &a);
        // BE: cw 15/1023, AIFS 3, FIFO 1.
        assert_eq!(&c[68..76], &[15, 0, 0xFF, 3, 3, 2, 0, 0]);
        let c = mac_context(&Mac { assoc: true, aid: 3, channel: 36, ..m }, MODIFY);
        assert_eq!((w32(&c, 32), w32(&c, 52), w32(&c, 100), w32(&c, 116), w32(&c, 136)), (0, 4, 1, 100, 3));
        let s = Sta { id: 1, mac: MAC_INDEX_AUX, addr: &[0; 6], kind: STA_AUX, queues: 1 << 1, aid: 0 };
        let v = add_sta(&s, false, 0, true);
        assert_eq!((v.len(), v[0], w32(&v, 4), v[16], v[35], w32(&v, 40)), (48, 0, 4, 1, 4, 2));
        let v = add_sta(&Sta { aid: 5, ..s }, true, STA_MODIFY_QUEUES, false);
        assert_eq!((v.len(), v[0], v[17], v[35], v[36], w32(&v, 40)), (44, 1, 0x80, 0, 5, 2));
        assert!(add_sta_ok(&[1, 0, 0, 0]) && !add_sta_ok(&[2, 0, 0, 0]));
        assert_eq!(scd_queue_cfg(10, 0, 0, FIFO_BE, true, 0), [0, 0, 0, 10, 1, 0, 1, 64, 0, 0, 0, 0]);
        let t = time_event_add(0, 7, 900);
        assert_eq!((t.len(), w32(&t, 12), w32(&t, 28), t[32], u16::from_le_bytes([t[34], t[35]])), (36, 7, 900, 1, 0x803));
        assert_eq!(w32(&time_event_remove(0, 42), 8), 42);
        assert_eq!(time_event_response(&[0, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0]), Some((0, 9)));
    }
}
