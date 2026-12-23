//! What the Qualcomm Atheros QCA6174 / QCA9377 driver needs that does not
//! touch the card: the register map, the firmware and board files taken
//! apart, the copy engine (CE) tables, and the messages of the four
//! protocols stacked on the copy engines: BMI (the boot loader), HTC (the
//! endpoints and their credits), WMI-TLV (commands and events) and HTT (the
//! data path), with the receive descriptors turned back into 802.11 frames.
//!
//! The layouts come from the Linux ath10k driver (pci.c, ce.c, hw.c, bmi.c,
//! core.c, htc.c, htt_rx.c, htt_tx.c, wmi-tlv.c and their headers),
//! Copyright (c) 2005-2011 Atheros Communications Inc., (c) 2011-2017
//! Qualcomm Atheros, Inc., (c) 2018-2019 The Linux Foundation, licensed
//! ISC; written again in Rust, no code copied.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

// ---------------------------------------------------------------------
// Registers (offsets in BAR 0, QCA6174 / QCA9377 map)

pub mod reg {
    pub const RTC_SOC: usize = 0x800;
    pub const SOC_CORE: usize = 0x3a000;
    pub const CE_WRAPPER: usize = 0x34000;
    pub const PCIE_LOCAL: usize = 0x80000;

    /// The target's state: bit 0 an event (a crash) is pending, bit 1 the
    /// firmware is up.
    pub const FW_INDICATOR: usize = 0x3a028;
    pub const FW_IND_EVENT_PENDING: u32 = 1 << 0;
    pub const FW_IND_INITIALIZED: u32 = 1 << 1;

    pub const CHIP_ID: usize = RTC_SOC + 0xf0;

    pub const CORE_CTRL: usize = SOC_CORE;
    pub const CORE_CTRL_CPU_INTR: u32 = 0x2000;
    pub const CORE_CTRL_PCIE_REG_31: u32 = 0x800;
    pub const PCIE_INTR_ENABLE: usize = SOC_CORE + 0x8;
    pub const PCIE_INTR_CAUSE: usize = SOC_CORE + 0xc;
    pub const PCIE_INTR_CLR: usize = SOC_CORE + 0x14;
    pub const PCIE_INTR_FIRMWARE: u32 = 0x400;
    pub const PCIE_INTR_CE_ALL: u32 = 0x7f800;

    /// Keeping the SoC awake: write 1 to `SOC_WAKE`, wait for `RTC_STATE`
    /// to say on.
    pub const RTC_STATE: usize = PCIE_LOCAL;
    pub const RTC_STATE_MASK: u32 = 0x7;
    pub const RTC_STATE_ON: u32 = 0x3;
    pub const SOC_WAKE: usize = PCIE_LOCAL + 0x4;
    pub const SOC_GLOBAL_RESET: usize = PCIE_LOCAL + 0x8;

    pub const SOC_RESET_CONTROL: usize = RTC_SOC;
    pub const RESET_CE: u32 = 0x1;
    pub const RESET_CPU_WARM: u32 = 0x40;
    pub const RESET_SI0: u32 = 0x1;
    pub const SOC_LF_TIMER_CONTROL0: usize = RTC_SOC + 0x50;
    pub const LF_TIMER_ENABLE: u32 = 0x4;

    /// A copy engine's registers.
    pub const fn ce(n: usize) -> usize {
        0x34400 + n * 0x400
    }
    pub const CE_SR_BA: usize = 0x0;
    pub const CE_SR_SIZE: usize = 0x4;
    pub const CE_DR_BA: usize = 0x8;
    pub const CE_DR_SIZE: usize = 0xc;
    pub const CE_CTRL1: usize = 0x10;
    pub const CE_CTRL1_DMAX: u32 = 0xffff;
    pub const CE_CTRL1_SRC_SWAP: u32 = 1 << 16;
    pub const CE_CTRL1_DST_SWAP: u32 = 1 << 17;
    pub const CE_HOST_IE: usize = 0x2c;
    pub const CE_HOST_IS: usize = 0x30;
    pub const CE_MISC_IE: usize = 0x34;
    pub const CE_SR_WR_IDX: usize = 0x3c;
    pub const CE_DST_WR_IDX: usize = 0x40;
    pub const CE_CURRENT_SRRI: usize = 0x44;
    pub const CE_CURRENT_DRRI: usize = 0x48;
    pub const CE_SRC_WATERMARK: usize = 0x4c;
    pub const CE_DST_WATERMARK: usize = 0x50;
    /// Copy complete and the four watermarks.
    pub const CE_HOST_IS_ALL: u32 = 0x1f;
    pub const CE_HOST_IE_COPY_COMPLETE: u32 = 0x1;
    /// Which copy engines want attention (bits 15:8 of the wrapper's
    /// summary register).
    pub const CE_WRAPPER_SUMMARY: usize = CE_WRAPPER;
}

/// The target's memory map: where the "host interest" area is and what
/// lies in it.
pub mod hi {
    pub const BASE: u32 = 0x0040_0800;
    pub const APP_HOST_INTEREST: u32 = 0x00;
    pub const OPTION_FLAG: u32 = 0x10;
    pub const SERIAL_ENABLE: u32 = 0x14;
    pub const BE: u32 = 0x44;
    pub const BOARD_DATA: u32 = 0x54;
    pub const BOARD_DATA_INITIALIZED: u32 = 0x58;
    pub const DBG_UART_TXPIN: u32 = 0x80;
    pub const HCI_UART_PWR_MGMT_PARAMS_EXT: u32 = 0xbc;
    pub const OPTION_FLAG2: u32 = 0xcc;
    pub const INTERCONNECT_STATE: u32 = 0xf8;
    pub const EARLY_ALLOC: u32 = 0x100;
    pub const FW_SWAP: u32 = 0x104;

    pub const fn addr(item: u32) -> u32 {
        BASE + item
    }

    /// `hi_option_flag`: the firmware's mode (1 = normal), the number of
    /// MAC addresses (2 << 12), no reset on a fatal error... (bit 3).
    pub const OPTION_FLAG_SET: u32 = (1 << 9) | (2 << 12) | (1 << 3);
    /// `hi_option_flag2`: the firmware uses the target address of the
    /// copy engine pipes (bit 4).
    pub const OPTION_FLAG2_USE_PCIE_CONFIG: u32 = 0x10;
    /// `hi_early_alloc`: magic in the high half, the number of IRAM banks.
    pub const EARLY_ALLOC_MAGIC: u32 = 0x6d8a;
    pub const IRAM_BANKS: u32 = 9;
    /// HTC protocol version, given in `hi_app_host_interest`.
    pub const HTC_PROTOCOL_VERSION: u32 = 0x0002;
    /// `pcie_state`: where its fields are.
    pub const PCIE_PIPE_CFG: u32 = 0x0;
    pub const PCIE_SVC_TO_PIPE: u32 = 0x4;
    pub const PCIE_CONFIG_FLAGS: u32 = 0x20;
    pub const PCIE_CONFIG_FLAG_ENABLE_L1: u32 = 0x1;
    /// Where the OTP and the firmware image are loaded.
    pub const APP_LOAD_ADDR: u32 = 0x1234;
    pub const UART_PIN: u32 = 6;
}

// ---------------------------------------------------------------------
// The chips

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    Qca6174,
    Qca9377,
}

impl Chip {
    pub fn from_device(device: u16) -> Option<Chip> {
        match device {
            0x003e | 0x0041 => Some(Chip::Qca6174),
            0x0042 => Some(Chip::Qca9377),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Chip::Qca6174 => "QCA6174",
            Chip::Qca9377 => "QCA9377",
        }
    }

    /// The firmware directory for a chip revision (bits 11:8 of the chip
    /// id), or why it is not there.
    pub fn dir(self, rev: u32) -> Result<&'static str, &'static str> {
        match self {
            // 3.0, 3.1 and 3.2 run the hw3.0 firmware; the 1.x and 2.x
            // engineering samples are not in linux-firmware any more.
            Chip::Qca6174 if (8..=10).contains(&rev) => Ok("ath10k/QCA6174/hw3.0"),
            Chip::Qca6174 => Err("a QCA6174 revision before 3.0"),
            Chip::Qca9377 if rev <= 1 => Ok("ath10k/QCA9377/hw1.0"),
            Chip::Qca9377 => Err("an unknown QCA9377 revision"),
        }
    }

    /// The device id in board file names.
    pub fn board_device(self) -> u16 {
        match self {
            Chip::Qca6174 => 0x003e,
            Chip::Qca9377 => 0x0042,
        }
    }
}

/// The chip revision in the chip id register.
pub fn chip_rev(chip_id: u32) -> u32 {
    (chip_id >> 8) & 0xf
}

// ---------------------------------------------------------------------
// Little-endian helpers

pub fn le16(b: &[u8], o: usize) -> u16 {
    if o + 2 > b.len() {
        return 0;
    }
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub fn le32(b: &[u8], o: usize) -> u32 {
    if o + 4 > b.len() {
        return 0;
    }
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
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

// ---------------------------------------------------------------------
// firmware-N.bin

/// The firmware feature bits that matter here.
pub const FEATURE_IGNORE_OTP_RESULT: u32 = 7;
pub const FEATURE_RAW_MODE: u32 = 10;
pub const FEATURE_NO_NWIFI_DECAP_4ADDR_PADDING: u32 = 15;

pub const WMI_OP_TLV: u32 = 4;
pub const HTT_OP_TLV: u32 = 3;

#[derive(Debug, Clone)]
pub struct Firmware<'a> {
    pub version: String,
    pub features: u64,
    pub otp: &'a [u8],
    pub image: &'a [u8],
    pub wmi_op: u32,
    pub htt_op: u32,
}

impl Firmware<'_> {
    pub fn has(&self, feature: u32) -> bool {
        feature < 64 && self.features & (1 << feature) != 0
    }
}

const FW_MAGIC: &[u8] = b"QCA-ATH10K\0";

/// Takes `firmware-N.bin` apart: a magic, then elements {id, length, data
/// padded to 4}.
pub fn parse_firmware(data: &[u8]) -> Result<Firmware<'_>, &'static str> {
    if !data.starts_with(FW_MAGIC) {
        return Err("not an ath10k firmware file");
    }
    let mut fw = Firmware { version: String::new(), features: 0, otp: &[], image: &[], wmi_op: 0, htt_op: 0 };
    let mut o = round4(FW_MAGIC.len());
    while o + 8 <= data.len() {
        let id = le32(data, o);
        let len = le32(data, o + 4) as usize;
        o += 8;
        if o + len > data.len() {
            return Err("an element runs past the end of the firmware file");
        }
        let d = &data[o..o + len];
        match id {
            0 => fw.version = d.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect(),
            2 => {
                for (i, &b) in d.iter().enumerate().take(8) {
                    fw.features |= (b as u64) << (i * 8);
                }
            }
            3 => fw.image = d,
            4 => fw.otp = d,
            5 => fw.wmi_op = le32(d, 0),
            6 => fw.htt_op = le32(d, 0),
            _ => {}
        }
        o += round4(len);
    }
    if fw.image.is_empty() {
        return Err("no firmware image in the file");
    }
    Ok(fw)
}

// ---------------------------------------------------------------------
// board-2.bin

const BOARD_MAGIC: &[u8] = b"QCA-ATH10K-BOARD\0";

/// The board files' names and data, in file order.
pub fn boards(data: &[u8]) -> Result<Vec<(&str, &[u8])>, &'static str> {
    if !data.starts_with(BOARD_MAGIC) {
        return Err("not an ath10k board file");
    }
    let mut out = Vec::new();
    let mut o = round4(BOARD_MAGIC.len());
    while o + 8 <= data.len() {
        let id = le32(data, o);
        let len = le32(data, o + 4) as usize;
        o += 8;
        if o + len > data.len() {
            return Err("an element runs past the end of the board file");
        }
        if id == 0 {
            let ie = &data[o..o + len];
            let mut names = Vec::new();
            let mut blob: &[u8] = &[];
            let mut p = 0;
            while p + 8 <= ie.len() {
                let sid = le32(ie, p);
                let slen = le32(ie, p + 4) as usize;
                p += 8;
                if p + slen > ie.len() {
                    break;
                }
                let s = &ie[p..p + slen];
                match sid {
                    0 => names.push(core::str::from_utf8(s).unwrap_or("")),
                    1 => blob = s,
                    _ => {}
                }
                p += round4(slen);
            }
            for n in names {
                out.push((n, blob));
            }
        }
        o += round4(len);
    }
    Ok(out)
}

/// The names a board is looked for by, best first.
pub fn board_names(chip: Chip, subsystem_vendor: u16, subsystem: u16, otp: Option<(u32, u32)>) -> Vec<String> {
    let mut v = Vec::new();
    if let Some((chip_id, board_id)) = otp {
        v.push(alloc::format!("bus=pci,bmi-chip-id={chip_id},bmi-board-id={board_id}"));
    }
    v.push(alloc::format!(
        "bus=pci,vendor=168c,device={:04x},subsystem-vendor={subsystem_vendor:04x},subsystem-device={subsystem:04x}",
        chip.board_device()
    ));
    v
}

/// Picks the board data: the first name that is in the file, else (with
/// `false`) the first board of the same chip.
pub fn pick_board<'a>(list: &[(&str, &'a [u8])], names: &[String], chip: Chip) -> Option<(&'a [u8], bool)> {
    for n in names {
        if let Some((_, b)) = list.iter().find(|(name, _)| *name == n.as_str()) {
            return Some((b, true));
        }
    }
    let dev = alloc::format!("device={:04x},", chip.board_device());
    list.iter().find(|(name, b)| name.contains(dev.as_str()) && !b.is_empty()).map(|(_, b)| (*b, false))
}

pub const BOARD_DATA_MAX: usize = 8192;

// ---------------------------------------------------------------------
// Copy engines

/// The host's rings: source entries, destination entries, largest buffer.
pub const CE_COUNT: usize = 8;
pub static CE_HOST: [(u32, u32, u32); CE_COUNT] = [
    (16, 0, 256),   // 0: host to target, HTC control and BMI
    (0, 128, 2048), // 1: target to host, HTT and HTC control, BMI replies
    (0, 64, 2048),  // 2: target to host, WMI
    (32, 0, 2048),  // 3: host to target, WMI
    (256, 0, 256),  // 4: host to target, HTT (no interrupt)
    (0, 128, 512),  // 5: target to host, HTT
    (0, 0, 0),      // 6: the target's own
    (2, 2, 2048),   // 7: diagnostic window
];

/// The copy engines that receive.
pub const CE_RX: [usize; 3] = [1, 2, 5];
pub const CE_BMI_TX: usize = 0;
pub const CE_BMI_RX: usize = 1;
pub const CE_DIAG: usize = 7;

/// The target's view of its pipes: {pipe, direction (1 in, 2 out, 3 both),
/// entries, largest buffer, flags, reserved}, all little-endian u32.
pub fn target_pipe_config() -> Vec<u8> {
    const T: [[u32; 4]; 7] =
        [[0, 2, 32, 256], [1, 1, 32, 2048], [2, 1, 64, 2048], [3, 2, 32, 2048], [4, 2, 256, 256], [5, 1, 32, 512], [6, 3, 32, 4096]];
    let mut v = Vec::new();
    for t in T {
        for x in t {
            put32(&mut v, x);
        }
        put32(&mut v, 0); // flags
        put32(&mut v, 0); // reserved
    }
    v
}

pub mod svc {
    pub const RSVD_CTRL: u16 = 0x0001;
    pub const WMI_CONTROL: u16 = 0x0100;
    pub const WMI_DATA_BE: u16 = 0x0101;
    pub const WMI_DATA_BK: u16 = 0x0102;
    pub const WMI_DATA_VI: u16 = 0x0103;
    pub const WMI_DATA_VO: u16 = 0x0104;
    pub const HTT_DATA: u16 = 0x0300;
    pub const TEST_RAW: u16 = 0xfe00;
}

/// Which pipe each service uses, both ways: {service, direction, pipe}
/// triples ending in zeros.
pub fn service_to_pipe_map() -> Vec<u8> {
    let mut t: Vec<[u32; 3]> = Vec::new();
    for s in [svc::WMI_DATA_VO, svc::WMI_DATA_BK, svc::WMI_DATA_BE, svc::WMI_DATA_VI, svc::WMI_CONTROL] {
        t.push([s as u32, 2, 3]);
        t.push([s as u32, 1, 2]);
    }
    for s in [svc::RSVD_CTRL, svc::TEST_RAW] {
        t.push([s as u32, 2, 0]);
        t.push([s as u32, 1, 1]);
    }
    t.push([svc::HTT_DATA as u32, 2, 4]);
    t.push([svc::HTT_DATA as u32, 1, 5]);
    t.push([0, 0, 0]);
    let mut v = Vec::new();
    for e in t {
        for x in e {
            put32(&mut v, x);
        }
    }
    v
}

/// The pipe a service sends on.
pub fn ul_pipe(service: u16) -> usize {
    match service {
        svc::HTT_DATA => 4,
        svc::RSVD_CTRL | svc::TEST_RAW => 0,
        _ => 3,
    }
}

/// A copy engine descriptor: address, length, flags (bit 0: more
/// fragments follow).
pub const CE_DESC_GATHER: u16 = 1;

pub fn ce_desc(addr: u32, len: u16, flags: u16) -> u64 {
    addr as u64 | (len as u64) << 32 | (flags as u64) << 48
}

/// The diagnostic window's address of a target address (QCA6174 and
/// QCA9377): the CE window base from `CORE_CTRL` bits 10:0.
pub fn diag_addr(core_ctrl: u32, addr: u32) -> u32 {
    ((core_ctrl & 0x7ff) << 21) | (if addr >= 0x100000 { 0x100000 } else { 0 }) | (addr & 0xfffff)
}

// ---------------------------------------------------------------------
// BMI

pub mod bmi {
    use super::put32;
    use alloc::vec::Vec;

    pub const DONE: u32 = 1;
    pub const READ_MEMORY: u32 = 2;
    pub const WRITE_MEMORY: u32 = 3;
    pub const EXECUTE: u32 = 4;
    pub const GET_TARGET_INFO: u32 = 8;
    pub const LZ_STREAM_START: u32 = 13;
    pub const LZ_DATA: u32 = 14;

    pub const MAX_CMD: usize = 256;
    /// The data that fits in one write (after the command, address and
    /// length) and in one LZ data message (after the command and length).
    pub const WRITE_CHUNK: usize = MAX_CMD - 12;
    pub const LZ_CHUNK: usize = MAX_CMD - 8;
    /// OTP parameter asking for the board id.
    pub const PARAM_GET_BOARD_ID: u32 = 0x10;

    fn words(w: &[u32]) -> Vec<u8> {
        let mut v = Vec::new();
        for &x in w {
            put32(&mut v, x);
        }
        v
    }

    pub fn done() -> Vec<u8> {
        words(&[DONE])
    }
    pub fn get_target_info() -> Vec<u8> {
        words(&[GET_TARGET_INFO])
    }
    pub fn read_memory(addr: u32, len: u32) -> Vec<u8> {
        words(&[READ_MEMORY, addr, len])
    }
    pub fn write_memory(addr: u32, data: &[u8]) -> Vec<u8> {
        let mut v = words(&[WRITE_MEMORY, addr, data.len() as u32]);
        v.extend_from_slice(data);
        v
    }
    pub fn execute(addr: u32, param: u32) -> Vec<u8> {
        words(&[EXECUTE, addr, param])
    }
    pub fn lz_stream_start(addr: u32) -> Vec<u8> {
        words(&[LZ_STREAM_START, addr])
    }
    pub fn lz_data(data: &[u8]) -> Vec<u8> {
        let mut v = words(&[LZ_DATA, data.len() as u32]);
        v.extend_from_slice(data);
        v
    }

    /// The chunks of a fast (LZ stream) download: whole words, the last
    /// 1-3 bytes padded to a word.
    pub fn lz_chunks(data: &[u8]) -> Vec<Vec<u8>> {
        let head = data.len() & !3;
        let mut out: Vec<Vec<u8>> = data[..head].chunks(LZ_CHUNK & !3).map(|c| c.to_vec()).collect();
        if head < data.len() {
            let mut t = data[head..].to_vec();
            t.resize(4, 0);
            out.push(t);
        }
        out
    }

    /// The board and chip ids the OTP answers with, if it knows them.
    pub fn otp_board_id(result: u32) -> Option<(u32, u32)> {
        let board = (result & 0x7c00) >> 10;
        let chip = (result & 0x18000) >> 15;
        (result & 0xff == 0 && board != 0).then_some((chip, board))
    }
}

// ---------------------------------------------------------------------
// HTC

pub mod htc {
    use super::{le16, put16, put32};
    use alloc::vec::Vec;

    pub const HDR_LEN: usize = 8;
    pub const FLAG_NEED_CREDIT_UPDATE: u8 = 0x01;
    pub const FLAG_TRAILER_PRESENT: u8 = 0x02;
    pub const EP_CONTROL: u8 = 0;

    pub const MSG_READY: u16 = 1;
    pub const MSG_CONNECT: u16 = 2;
    pub const MSG_CONNECT_RESP: u16 = 3;
    pub const MSG_SETUP_COMPLETE_EX: u16 = 5;

    pub const CONN_DISABLE_CREDIT_FLOW: u16 = 0x8;
    pub const MAX_CTRL_MSG: usize = 256;

    pub fn hdr(eid: u8, flags: u8, payload_len: usize, seq: u8) -> [u8; 8] {
        let l = (payload_len as u16).to_le_bytes();
        [eid, flags, l[0], l[1], 0, seq, 0, 0]
    }

    /// A received message: its endpoint, payload (the trailer taken off),
    /// and the credits the trailer gave back, per endpoint.
    #[derive(Debug)]
    pub struct Rx<'a> {
        pub eid: u8,
        pub payload: &'a [u8],
        pub credits: Vec<(u8, u8)>,
    }

    pub fn parse(b: &[u8]) -> Option<Rx<'_>> {
        if b.len() < HDR_LEN {
            return None;
        }
        let eid = b[0];
        let flags = b[1];
        let len = le16(b, 2) as usize;
        if HDR_LEN + len > b.len() {
            return None;
        }
        let mut payload = &b[HDR_LEN..HDR_LEN + len];
        let mut credits = Vec::new();
        if flags & FLAG_TRAILER_PRESENT != 0 {
            let tl = b[4] as usize;
            if tl > payload.len() {
                return None;
            }
            let trailer = &payload[payload.len() - tl..];
            payload = &payload[..payload.len() - tl];
            let mut p = 0;
            while p + 2 <= trailer.len() {
                let id = trailer[p];
                let rl = trailer[p + 1] as usize;
                if p + 2 + rl > trailer.len() {
                    break;
                }
                if id == 1 {
                    for c in trailer[p + 2..p + 2 + rl].as_chunks::<4>().0 {
                        credits.push((c[0], c[1]));
                    }
                }
                p += 2 + rl;
            }
        }
        Some(Rx { eid, payload, credits })
    }

    /// READY: total credits and the size of one.
    pub fn parse_ready(p: &[u8]) -> Option<(u16, u16)> {
        (p.len() >= 6 && le16(p, 0) == MSG_READY).then(|| (le16(p, 2), le16(p, 4)))
    }

    pub fn connect(service: u16, tx_alloc: u8) -> Vec<u8> {
        let mut v = Vec::new();
        put16(&mut v, MSG_CONNECT);
        put16(&mut v, service);
        let mut flags = (tx_alloc as u16) << 8;
        if service != super::svc::WMI_CONTROL {
            flags |= CONN_DISABLE_CREDIT_FLOW;
        }
        put16(&mut v, flags);
        put16(&mut v, 0);
        v
    }

    /// CONNECT_RESP: service, status (0 = connected), endpoint, largest
    /// message.
    pub fn parse_connect_resp(p: &[u8]) -> Option<(u16, u8, u8, u16)> {
        (p.len() >= 8 && le16(p, 0) == MSG_CONNECT_RESP).then(|| (le16(p, 2), p[4], p[5], le16(p, 6)))
    }

    pub fn setup_complete_ex() -> Vec<u8> {
        let mut v = Vec::new();
        put16(&mut v, MSG_SETUP_COMPLETE_EX);
        put16(&mut v, 0);
        put32(&mut v, 0);
        put32(&mut v, 0);
        v
    }

    /// The credits a message takes.
    pub fn credits_for(len_with_hdr: usize, credit_size: u16) -> u32 {
        let cs = credit_size.max(1) as usize;
        len_with_hdr.div_ceil(cs) as u32
    }
}

// ---------------------------------------------------------------------
// WMI-TLV

pub mod wmi {
    use super::{le16, le32, put16, put32, round4};
    use alloc::vec::Vec;

    pub mod cmd {
        pub const INIT: u32 = 0x1;
        pub const START_SCAN: u32 = 0x3001;
        pub const STOP_SCAN: u32 = 0x3002;
        pub const SCAN_CHAN_LIST: u32 = 0x3003;
        pub const VDEV_CREATE: u32 = 0x5001;
        pub const VDEV_DELETE: u32 = 0x5002;
        pub const VDEV_START: u32 = 0x5003;
        pub const VDEV_UP: u32 = 0x5005;
        pub const VDEV_STOP: u32 = 0x5006;
        pub const VDEV_DOWN: u32 = 0x5007;
        pub const PEER_CREATE: u32 = 0x6001;
        pub const PEER_DELETE: u32 = 0x6002;
        pub const PEER_SET_PARAM: u32 = 0x6004;
        pub const PEER_ASSOC: u32 = 0x6005;
    }

    pub mod ev {
        pub const SERVICE_READY: u32 = 0x1;
        pub const READY: u32 = 0x2;
        pub const SCAN: u32 = 0x3001;
        pub const VDEV_START_RESP: u32 = 0x5001;
        pub const VDEV_STOPPED: u32 = 0x5002;
        pub const PEER_STA_KICKOUT: u32 = 0x6001;
        pub const MGMT_RX: u32 = 0x7001;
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
    }

    /// The ABI the host speaks: version 1.53, namespace "QCAML".
    pub const ABI: [u32; 6] = [0x0100_0000, 53, 0x5F41_4351, 0x0000_4C4D, 0, 0];

    pub const VDEV_TYPE_STA: u32 = 2;
    pub const PEER_AUTHORIZE: u32 = 0x3;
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

    /// The ABI check of SERVICE_READY: the same major version and
    /// namespace.
    pub fn abi_ok(abi: &[u32; 6]) -> bool {
        abi[0] == ABI[0] && abi[2..] == ABI[2..]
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
    pub const NUM_PEERS: u32 = 33;

    /// INIT: the ABI, the resource configuration, the host memory chunks
    /// ({request id, physical address, size}).
    pub fn init(chunks: &[(u32, u32, u32)], decap: u32) -> Vec<u8> {
        let mut abi = ABI.to_vec();
        abi.push(chunks.len() as u32);
        let rc: [u32; 44] = [
            NUM_VDEVS,
            NUM_PEERS,
            0,
            0,
            2,
            2 * (NUM_PEERS),
            0x10,
            7,
            7,
            0x64,
            0x64,
            0x64,
            0x28,
            decap,
            4,
            4,
            4,
            8,
            0,
            0,
            0,
            0x400,
            0x20,
            0,
            0,
            0,
            0,
            2,
            1056,
            2,
            1,
            0x20,
            2,
            5,
            22,
            6,
            0,
            1,
            1,
            0,
            0,
            0,
            0,
            1 << 9,
        ];
        let mut c = Cmd::new(cmd::INIT).words(tag::INIT, &abi).words(tag::RESOURCE_CONFIG, &rc).array_header(tag::ARRAY_STRUCT, chunks.len() * 20);
        for &(id, ptr, size) in chunks {
            c = c.words(tag::MEM_CHUNK, &[id, ptr, size, 0]);
        }
        c.done()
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
        let mut c = Cmd::new(cmd::SCAN_CHAN_LIST).words(tag::SCAN_CHAN_LIST, &[chans.len() as u32]).array_header(tag::ARRAY_STRUCT, chans.len() * 28);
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
        // WMI-TLV firmware reads the probe request filter flag the other
        // way round.
        flags ^= SCAN_FILTER_PROBE_REQ;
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
        Cmd::new(cmd::STOP_SCAN).words(tag::STOP_SCAN, &[1 | SCAN_ID_BASE, id | SCAN_ID_BASE, 0, vdev]).done()
    }

    /// SCAN event: type, reason, frequency, scan id.
    pub fn parse_scan_event(t: &[u8]) -> Option<(u32, u32, u32, u32)> {
        tlvs(t)
            .into_iter()
            .find(|(tg, v)| *tg == tag::SCAN_EVENT && v.len() >= 20)
            .map(|(_, v)| (le32(v, 0), le32(v, 4), le32(v, 8), le32(v, 16) & !SCAN_ID_BASE))
    }

    pub fn vdev_create(vdev: u32, mac: &[u8; 6]) -> Vec<u8> {
        let m = mac_words(mac);
        Cmd::new(cmd::VDEV_CREATE).words(tag::VDEV_CREATE, &[vdev, VDEV_TYPE_STA, 0, m[0], m[1]]).done()
    }

    pub fn vdev_delete(vdev: u32) -> Vec<u8> {
        Cmd::new(cmd::VDEV_DELETE).words(tag::VDEV_DELETE, &[vdev]).done()
    }

    pub fn vdev_start(vdev: u32, ch: u8, ssid: &[u8]) -> Vec<u8> {
        let mut w = Vec::from([vdev, 0, 100, 1, 0]);
        let n = ssid.len().min(32);
        w.push(n as u32);
        let mut b = [0u8; 32];
        b[..n].copy_from_slice(&ssid[..n]);
        for &c in b.as_chunks::<4>().0 {
            w.push(u32::from_le_bytes(c));
        }
        w.extend_from_slice(&[0, 0, 0, 0]);
        Cmd::new(cmd::VDEV_START).words(tag::VDEV_START, &w).words(tag::CHANNEL, &channel(ch)).array_header(tag::ARRAY_STRUCT, 0).done()
    }

    /// VDEV_START_RESP: vdev, status (0 = started).
    pub fn parse_vdev_start_resp(t: &[u8]) -> Option<(u32, u32)> {
        tlvs(t).into_iter().find(|(tg, v)| *tg == tag::VDEV_START_RESP && v.len() >= 16).map(|(_, v)| (le32(v, 0), le32(v, 12)))
    }

    pub fn vdev_up(vdev: u32, aid: u16, bssid: &[u8; 6]) -> Vec<u8> {
        let m = mac_words(bssid);
        Cmd::new(cmd::VDEV_UP).words(tag::VDEV_UP, &[vdev, aid as u32, m[0], m[1]]).done()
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
        let w = [
            m[0],
            m[1],
            vdev,
            1,
            aid as u32,
            PEER_FLAG_AUTH | PEER_FLAG_QOS,
            0,
            1,
            0,
            0,
            0,
            0,
            1,
            0,
            mode,
            0,
            0,
            rates.len() as u32,
            0,
        ];
        Cmd::new(cmd::PEER_ASSOC)
            .words(tag::PEER_ASSOC, &w)
            .bytes(tag::ARRAY_BYTE, &rates)
            .bytes(tag::ARRAY_BYTE, &[])
            .words(tag::VHT_RATE_SET, &[0, 0, 0, 0])
            .done()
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
}

// ---------------------------------------------------------------------
// HTT

pub mod htt {
    use super::{le16, le32, put16, put32};
    use alloc::vec::Vec;

    pub const H2T_VERSION_REQ: u8 = 0;
    pub const H2T_TX_FRM: u8 = 1;
    pub const H2T_RX_RING_CFG: u8 = 2;

    pub const T2H_VERSION_CONF: u8 = 0x0;
    pub const T2H_RX_IND: u8 = 0x1;
    pub const T2H_PEER_MAP: u8 = 0x3;
    pub const T2H_PEER_UNMAP: u8 = 0x4;
    pub const T2H_TX_COMPL_IND: u8 = 0x7;
    pub const T2H_MGMT_TX_COMPL: u8 = 0xe;
    pub const T2H_TX_CREDIT_UPDATE: u8 = 0xf;

    pub fn version_req() -> Vec<u8> {
        Vec::from([H2T_VERSION_REQ, 0, 0, 0])
    }

    /// RX_RING_CFG for one ring: the shared index, the ring, its length,
    /// the buffers' size, every part of the descriptor wanted, and where
    /// each part is (in words).
    pub fn rx_ring_cfg(idx_paddr: u32, ring_paddr: u32, len: u16, buf_size: u16) -> Vec<u8> {
        let mut v = Vec::from([H2T_RX_RING_CFG, 1, 0, 0]);
        put32(&mut v, idx_paddr);
        put32(&mut v, ring_paddr);
        put16(&mut v, len);
        put16(&mut v, buf_size);
        put16(&mut v, 0xffff);
        put16(&mut v, 0);
        // 802.11 header, payload, PPDU start/end, MPDU start/end, MSDU
        // start/end, attention, fragment info.
        for o in [59u16, 75, 21, 31, 3, 20, 6, 10, 1, 2] {
            put16(&mut v, o);
        }
        v
    }

    pub const PKT_RAW: u8 = 0;
    pub const PKT_NWIFI: u8 = 1;
    pub const PKT_MGMT: u8 = 3;
    pub const TID_NON_QOS: u16 = 16;
    pub const TID_MGMT: u16 = 17;
    pub const FLAGS0_HDR_PRESENT: u8 = 0x1;
    pub const FLAGS0_NO_ENCRYPT: u8 = 0x4;
    pub const FLAGS1_POSTPONED: u16 = 1 << 11;
    pub const INVALID_PEER: u16 = 0xffff;

    /// The bytes a frame is sent with: two fragment descriptors (16), the
    /// HTC header (8), the message type (1), the TX_FRM descriptor (15).
    pub const TXBUF_LEN: usize = 40;
    pub const TXBUF_SEND_OFFSET: usize = 16;
    pub const TXBUF_SEND_LEN: usize = 24;

    /// How much of the frame goes with the descriptor (the firmware looks
    /// at it to classify the frame).
    pub fn prefetch_len(frame_len: usize) -> usize {
        (frame_len.min(50) + 3) & !3
    }

    #[derive(Debug, Clone, Copy)]
    pub struct Tx {
        pub eid: u8,
        pub id: u16,
        pub vdev: u8,
        pub tid: u16,
        pub pkt: u8,
        pub no_encrypt: bool,
        pub frame_paddr: u32,
        pub frame_len: u16,
        pub txbuf_paddr: u32,
        pub freq: u16,
    }

    /// The 40 bytes in front of a frame sent through HTT.
    pub fn tx_buf(t: &Tx) -> [u8; TXBUF_LEN] {
        let mut b = [0u8; TXBUF_LEN];
        let frags_paddr = if t.pkt == PKT_MGMT {
            t.frame_paddr
        } else {
            b[0..4].copy_from_slice(&t.frame_paddr.to_le_bytes());
            b[4..8].copy_from_slice(&(t.frame_len as u32).to_le_bytes());
            t.txbuf_paddr
        };
        let htc_len = (1 + 15 + prefetch_len(t.frame_len as usize)) as u16;
        b[16] = t.eid;
        b[18..20].copy_from_slice(&htc_len.to_le_bytes());
        b[24] = H2T_TX_FRM;
        let mut flags0 = FLAGS0_HDR_PRESENT | (t.pkt << 5);
        if t.no_encrypt {
            flags0 |= FLAGS0_NO_ENCRYPT;
        }
        let flags1 = (t.vdev as u16 & 0x3f) | ((t.tid & 0x1f) << 6) | FLAGS1_POSTPONED;
        b[25] = flags0;
        b[26..28].copy_from_slice(&flags1.to_le_bytes());
        b[28..30].copy_from_slice(&t.frame_len.to_le_bytes());
        b[30..32].copy_from_slice(&t.id.to_le_bytes());
        b[32..36].copy_from_slice(&frags_paddr.to_le_bytes());
        b[36..38].copy_from_slice(&INVALID_PEER.to_le_bytes());
        b[38..40].copy_from_slice(&t.freq.to_le_bytes());
        b
    }

    /// The TID a frame goes with.
    pub fn tid(frame: &[u8]) -> u16 {
        let ftype = (frame[0] >> 2) & 3;
        let qos = ftype == 2 && frame[0] & 0x80 != 0;
        if ftype == 0 {
            TID_MGMT
        } else if qos && frame[4] & 1 == 0 {
            let hl = if frame[1] & 3 == 3 { 30 } else { 24 };
            (frame.get(hl).copied().unwrap_or(0) & 0xf) as u16
        } else {
            TID_NON_QOS
        }
    }

    /// TX_COMPL_IND: status (0 ok, 1 discarded, 2 no ack) and the frames'
    /// ids.
    pub fn parse_tx_compl(m: &[u8]) -> (u8, Vec<u16>) {
        if m.len() < 4 {
            return (1, Vec::new());
        }
        let status = m[1] & 0x7;
        let n = m[2] as usize;
        let n = n.min((m.len() - 4) / 2);
        (status, (0..n).map(|i| le16(m, 4 + i * 2)).collect())
    }

    /// RX_IND: the MPDU ranges {count, status}, and the combined RSSI.
    pub fn parse_rx_ind(m: &[u8]) -> Option<(Vec<(u8, u8)>, u8)> {
        if m.len() < 44 {
            return None;
        }
        let num_ranges = (le32(m, 4) >> 24) as usize;
        let rssi = m[8];
        let fw_desc = le16(m, 40) as usize;
        let o = 44 + ((fw_desc + 3) & !3);
        let mut r = Vec::new();
        for i in 0..num_ranges {
            let p = o + i * 4;
            if p + 2 > m.len() {
                break;
            }
            r.push((m[p], m[p + 1]));
        }
        Some((r, rssi))
    }

    pub fn parse_version(m: &[u8]) -> Option<(u8, u8)> {
        (m.len() >= 4 && m[0] == T2H_VERSION_CONF).then(|| (m[3], m[2]))
    }

    /// The receive descriptor's fields (offsets in a 2 KiB buffer).
    pub const RX_BUF: usize = 2048;
    pub const RX_ATTENTION: usize = 4;
    pub const RX_FRAG_INFO: usize = 8;
    pub const RX_MPDU_START: usize = 12;
    pub const RX_MSDU_START: usize = 24;
    pub const RX_MSDU_END: usize = 40;
    pub const RX_PPDU_START: usize = 84;
    pub const RX_HDR_STATUS: usize = 236;
    pub const RX_PAYLOAD: usize = 300;

    pub const ATTN_MSDU_DONE: u32 = 1 << 31;
    pub const ATTN_FCS_ERR: u32 = 1 << 30;
    pub const ATTN_DECRYPT_ERR: u32 = 1 << 29;
    pub const ATTN_TKIP_MIC_ERR: u32 = 1 << 28;
    pub const ATTN_MGMT: u32 = 1 << 8;

    pub fn attention(buf: &[u8]) -> u32 {
        le32(buf, RX_ATTENTION)
    }

    /// The MSDU's length, its first and last flags, and how many more ring
    /// buffers carry the rest.
    pub fn msdu_info(buf: &[u8]) -> (usize, bool, bool, usize) {
        let s0 = le32(buf, RX_MSDU_START);
        let e0 = le32(buf, RX_MSDU_END + 16);
        let len = if s0 & (1 << 17) != 0 { 0 } else { (s0 & 0x3fff) as usize };
        let more = buf[RX_FRAG_INFO + 2] as usize;
        (len, e0 & (1 << 14) != 0, e0 & (1 << 15) != 0, more)
    }
}

/// The length of an 802.11 header.
pub fn hdr_len(f: &[u8]) -> usize {
    if f.len() < 2 {
        return 0;
    }
    let ftype = (f[0] >> 2) & 3;
    let mut l = match ftype {
        1 => {
            // Control: ACK and CTS are 10 bytes, the rest 16.
            match f[0] >> 4 {
                0xc | 0xd => 10,
                _ => 16,
            }
        }
        _ => 24,
    };
    if ftype == 2 {
        if f[1] & 3 == 3 {
            l += 6;
        }
        if f[0] & 0x80 != 0 {
            l += 2;
        }
    }
    if f[1] & 0x80 != 0 && ftype != 1 {
        l += 4; // HT control
    }
    l
}

/// The IV length of an encryption type from the MPDU start (bits 31:28):
/// WEP 4, TKIP and CCMP 8, none 0.
pub fn iv_len(enc: u32) -> usize {
    match enc {
        0 | 1 | 5 => 4,
        2 | 3 | 4 | 6 => 8,
        _ => 0,
    }
}

/// An MSDU taken off the ring: the 802.11 frame the kernel is given, or
/// `None` for one to drop.
///
/// `first` is the first buffer (descriptor and the start of the data),
/// `rest` the data in the buffers that follow (without descriptor).
pub fn rx_frame(first: &[u8], rest: &[u8], decap_pad: bool) -> Option<Vec<u8>> {
    use htt::*;
    let attn = attention(first);
    if attn & ATTN_FCS_ERR != 0 {
        return None;
    }
    let (len, _first, last, _) = msdu_info(first);
    if len == 0 {
        return None;
    }
    let mut data = Vec::from(&first[RX_PAYLOAD..first.len().min(RX_PAYLOAD + len)]);
    if data.len() < len {
        data.extend_from_slice(&rest[..rest.len().min(len - data.len())]);
    }
    let decap = (le32(first, RX_MSDU_START + 8) >> 8) & 3;
    let enc = le32(first, RX_MPDU_START) >> 28;
    match decap {
        // Raw: the whole frame as it was on the air, with the FCS at the
        // end of the last MSDU.
        0 => {
            if last && data.len() >= 4 {
                data.truncate(data.len() - 4);
            }
            Some(data)
        }
        // Native Wi-Fi: an 802.11 header (three addresses, no QoS), then
        // the payload; the original header is in the descriptor.
        1 => {
            let orig = &first[RX_HDR_STATUS..RX_HDR_STATUS + 64];
            let ohl = hdr_len(orig);
            if ohl == 0 || ohl > 64 {
                return None;
            }
            let nhl = hdr_len(&data);
            let nhl_pad = if decap_pad { (nhl + 3) & !3 } else { nhl };
            if nhl == 0 || data.len() < nhl_pad {
                return None;
            }
            let mut out = Vec::with_capacity(ohl + 8 + data.len());
            out.extend_from_slice(&orig[..ohl]);
            // DA and SA as the native Wi-Fi header has them.
            let (da, sa) = (&data[4..10], &data[16..22]);
            let to_ds = out[1] & 1 != 0;
            let from_ds = out[1] & 2 != 0;
            match (to_ds, from_ds) {
                (false, false) => {
                    out[4..10].copy_from_slice(da);
                    out[10..16].copy_from_slice(sa);
                }
                (false, true) => {
                    out[4..10].copy_from_slice(da);
                    out[16..22].copy_from_slice(sa);
                }
                (true, false) => {
                    out[10..16].copy_from_slice(sa);
                    out[16..22].copy_from_slice(da);
                }
                (true, true) => {}
            }
            if out[1] & 0x40 != 0 {
                // The card holds no keys (the kernel decrypts): a
                // protected frame keeps its protection, and its IV, which
                // the descriptor keeps after the header, goes back in.
                let ivl = iv_len(enc);
                let ivo = (ohl + 3) & !3;
                if ivl != 0 && ivo + ivl <= 64 {
                    out.extend_from_slice(&orig[ivo..ivo + ivl]);
                }
            }
            out.extend_from_slice(&data[nhl_pad..]);
            Some(out)
        }
        _ => None,
    }
}

/// The signal of a received frame in dBm.
pub fn rssi_dbm(rssi_comb: u8) -> i8 {
    if rssi_comb == 0x80 || rssi_comb == 0 {
        return -100;
    }
    (-95 + rssi_comb as i32).clamp(-127, 0) as i8
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn file(name: &str) -> Vec<u8> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../rootfs/system/firmware").join(name);
        std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    #[test]
    fn firmware_files() {
        let d = file("ath10k/QCA6174/hw3.0/firmware-6.bin");
        let fw = parse_firmware(&d).unwrap();
        assert!(fw.version.starts_with("WLAN.RM.4.4.1"), "{}", fw.version);
        assert_eq!(fw.otp.len(), 24429);
        assert_eq!(fw.image.len(), 681821);
        assert_eq!(fw.wmi_op, WMI_OP_TLV);
        assert_eq!(fw.htt_op, HTT_OP_TLV);
        assert!(fw.has(FEATURE_IGNORE_OTP_RESULT));
        assert!(!fw.has(FEATURE_RAW_MODE));
        let d = file("ath10k/QCA9377/hw1.0/firmware-6.bin");
        let fw = parse_firmware(&d).unwrap();
        assert!(fw.version.starts_with("WLAN.TF.2.1"), "{}", fw.version);
        assert_eq!(fw.otp.len(), 24193);
        assert_eq!(fw.image.len(), 727125);
        assert_eq!(fw.wmi_op, WMI_OP_TLV);
        assert!(parse_firmware(b"nothing").is_err());
    }

    #[test]
    fn board_files() {
        let d = file("ath10k/QCA6174/hw3.0/board-2.bin");
        let list = boards(&d).unwrap();
        assert!(list.len() >= 90);
        assert!(list.iter().all(|(_, b)| b.len() == 8124));
        let names = board_names(Chip::Qca6174, 0x1a56, 0x1535, None);
        let (b, exact) = pick_board(&list, &names, Chip::Qca6174).unwrap();
        assert_eq!(b.len(), 8124);
        // Some boards are named; a made-up one falls back.
        let named = list.iter().any(|(n, _)| *n == names[0]);
        assert_eq!(exact, named);
        let names = board_names(Chip::Qca6174, 0xffff, 0xffff, Some((99, 99)));
        assert_eq!(names[0], "bus=pci,bmi-chip-id=99,bmi-board-id=99");
        let (_, exact) = pick_board(&list, &names, Chip::Qca6174).unwrap();
        assert!(!exact);
        let d = file("ath10k/QCA9377/hw1.0/board-2.bin");
        let list = boards(&d).unwrap();
        assert!(list.len() >= 37);
        let names = board_names(Chip::Qca9377, 0xffff, 0xffff, None);
        assert!(pick_board(&list, &names, Chip::Qca9377).is_some());
    }

    #[test]
    fn chips() {
        assert_eq!(Chip::from_device(0x003e), Some(Chip::Qca6174));
        assert_eq!(Chip::from_device(0x0042), Some(Chip::Qca9377));
        assert_eq!(Chip::Qca6174.dir(chip_rev(0x0500_0a00)), Ok("ath10k/QCA6174/hw3.0"));
        assert!(Chip::Qca6174.dir(4).is_err());
        assert_eq!(Chip::Qca9377.dir(1), Ok("ath10k/QCA9377/hw1.0"));
        assert_eq!(diag_addr(0x1, 0x400800), 0x0020_0000 | 0x100000 | 0x800);
        assert_eq!(diag_addr(0x0, 0x1234), 0x1234);
    }

    #[test]
    fn copy_engine_tables() {
        let p = target_pipe_config();
        assert_eq!(p.len(), 7 * 24);
        assert_eq!(le32(&p, 24 * 4 + 8), 256);
        let m = service_to_pipe_map();
        assert_eq!(m.len(), (10 + 4 + 2 + 1) * 12);
        assert_eq!(&m[m.len() - 12..], &[0; 12]);
        assert_eq!(le32(&m, 0), svc::WMI_DATA_VO as u32);
        assert_eq!(ce_desc(0x1000, 8, 1), 0x0001_0008_0000_1000);
        for (s, d, _) in CE_HOST {
            assert!(s == 0 || s.is_power_of_two());
            assert!(d == 0 || d.is_power_of_two());
        }
    }

    #[test]
    fn bmi_messages() {
        assert_eq!(bmi::execute(0x1234, 0x10), [4, 0, 0, 0, 0x34, 0x12, 0, 0, 0x10, 0, 0, 0]);
        let w = bmi::write_memory(0x400854, &[1, 2, 3, 4]);
        assert_eq!(w.len(), 16);
        let c = bmi::lz_chunks(&[0u8; 501]);
        assert_eq!(c.iter().map(|c| c.len()).sum::<usize>(), 504);
        assert!(c.iter().all(|c| c.len() % 4 == 0 && c.len() <= bmi::LZ_CHUNK));
        assert!(bmi::lz_data(&c[0]).len() <= bmi::MAX_CMD);
        assert!(bmi::write_memory(0, &[0; bmi::WRITE_CHUNK]).len() <= bmi::MAX_CMD);
        assert_eq!(bmi::otp_board_id((3 << 10) | (1 << 15)), Some((1, 3)));
        assert_eq!(bmi::otp_board_id(1), None);
    }

    #[test]
    fn htc_messages() {
        let mut m = Vec::from(htc::hdr(2, htc::FLAG_TRAILER_PRESENT, 10, 0));
        m[4] = 6;
        m.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd, 1, 4, 1, 5, 0, 0]);
        let rx = htc::parse(&m).unwrap();
        assert_eq!(rx.eid, 2);
        assert_eq!(rx.payload, &[0xaa, 0xbb, 0xcc, 0xdd]);
        assert_eq!(rx.credits, vec![(1, 5)]);
        assert_eq!(htc::parse_ready(&[1, 0, 2, 0, 0x40, 0x06, 3, 0]), Some((2, 1600)));
        let c = htc::connect(svc::HTT_DATA, 0);
        assert_eq!(c, [2, 0, 0, 3, 8, 0, 0, 0]);
        let c = htc::connect(svc::WMI_CONTROL, 2);
        assert_eq!(c, [2, 0, 0, 1, 0, 2, 0, 0]);
        assert_eq!(htc::parse_connect_resp(&[3, 0, 0, 1, 0, 2, 0, 8]), Some((0x100, 0, 2, 2048)));
        assert_eq!(htc::setup_complete_ex().len(), 12);
        assert_eq!(htc::credits_for(1600, 1600), 1);
        assert_eq!(htc::credits_for(1601, 1600), 2);
    }

    #[test]
    fn wmi_commands() {
        let c = wmi::vdev_create(0, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(le32(&c, 0), wmi::cmd::VDEV_CREATE);
        assert_eq!(le16(&c, 4), 20);
        assert_eq!(le16(&c, 6), wmi::tag::VDEV_CREATE);
        assert_eq!(&c[20..26], &[1, 2, 3, 4, 5, 6]);
        let i = wmi::init(&[(1, 0x1000, 0x2000)], 1);
        let t = wmi::tlvs(&i[4..]);
        assert_eq!(t[0].0, wmi::tag::INIT);
        assert_eq!(le32(t[0].1, 24), 1);
        assert_eq!(t[1].0, wmi::tag::RESOURCE_CONFIG);
        assert_eq!(t[1].1.len(), 44 * 4);
        assert_eq!(t[2].0, wmi::tag::ARRAY_STRUCT);
        let inner = wmi::tlvs(t[2].1);
        assert_eq!(inner.len(), 1);
        assert_eq!(inner[0].0, wmi::tag::MEM_CHUNK);
        assert_eq!(le32(inner[0].1, 4), 0x1000);
        let s = wmi::start_scan(&wmi::Scan { id: 3, vdev: 0, ch: 6, dwell: 100, active: true, ssid: b"net" });
        let t = wmi::tlvs(&s[4..]);
        assert_eq!(t.len(), 5);
        assert_eq!(t[0].1.len(), 25 * 4);
        assert_eq!(le32(t[0].1, 0), 3 | 0xa000);
        assert_eq!(le32(t[0].1, 14 * 4) & wmi::SCAN_FILTER_PROBE_REQ, wmi::SCAN_FILTER_PROBE_REQ);
        assert_eq!(le32(t[1].1, 0), 2437);
        assert_eq!(t[2].1.len(), 36);
        assert_eq!(t[3].1.len(), 8);
        let s = wmi::start_scan(&wmi::Scan { id: 4, vdev: 0, ch: 36, dwell: 100, active: false, ssid: &[] });
        let t = wmi::tlvs(&s[4..]);
        assert_eq!(le32(t[0].1, 14 * 4) & 0x21, wmi::SCAN_FLAG_PASSIVE);
        assert_eq!(t[2].1.len(), 0);
        let l = wmi::scan_chan_list(&[1, 36]);
        let t = wmi::tlvs(&l[4..]);
        assert_eq!(t[1].0, wmi::tag::ARRAY_STRUCT);
        let ch = wmi::tlvs(t[1].1);
        assert_eq!(ch.len(), 2);
        assert_eq!(le32(ch[1].1, 0), 5180);
        assert_eq!(le32(ch[1].1, 12), 1 << 7);
        let v = wmi::vdev_start(0, 11, b"x");
        let t = wmi::tlvs(&v[4..]);
        assert_eq!(t[0].1.len(), 18 * 4);
        assert_eq!(le32(t[1].1, 0), 2462);
        assert_eq!(t[2], (wmi::tag::ARRAY_STRUCT, &[][..]));
        let p = wmi::peer_assoc(0, &[2; 6], 5, 1);
        let t = wmi::tlvs(&p[4..]);
        assert_eq!(t[0].1.len(), 19 * 4);
        assert_eq!(le32(t[0].1, 16), 5);
        assert_eq!(t[1].1, &[0x82, 0x84, 0x8b, 0x96, 12, 18, 24, 36, 48, 72, 96, 108]);
        assert_eq!(t[3].0, wmi::tag::VHT_RATE_SET);
        assert_eq!(wmi::freq(14), 2484);
        assert_eq!(wmi::channel_of(5745), 149);
        assert_eq!(wmi::channel_of(2412), 1);
    }

    #[test]
    fn wmi_events() {
        let mut e = wmi::Cmd::new(0)
            .words(wmi::tag::SERVICE_READY, &[7, 0x0100_0000, 53, 0x5F41_4351, 0x4C4D, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .words(wmi::tag::HAL_REG_CAP, &[0x37, 0, 0, 0, 0, 0, 0, 0, 0])
            .words(wmi::tag::ARRAY_UINT32, &[0xff, 0x1])
            .array_header(wmi::tag::ARRAY_STRUCT, 20)
            .words(wmi::tag::MEM_REQ, &[3, 1000, 2, 0])
            .done();
        e.drain(..4);
        let sr = wmi::parse_service_ready(&e).unwrap();
        assert!(wmi::abi_ok(&sr.abi));
        assert_eq!(sr.num_rf_chains, 2);
        assert_eq!(sr.eeprom_rd, 0x37);
        assert_eq!(sr.services, vec![0xff, 1]);
        assert_eq!(sr.mem_reqs, vec![[3, 1000, 2, 0]]);
        assert_eq!(wmi::mem_units(&sr.mem_reqs[0], 4, 33), 34);
        let mut r = Vec::new();
        for w in wmi::ABI {
            r.extend_from_slice(&w.to_le_bytes());
        }
        r.extend_from_slice(&[1, 2, 3, 4, 5, 6, 0, 0, 0, 0, 0, 0]);
        let mut e = wmi::Cmd::new(0).bytes(wmi::tag::READY, &r).done();
        e.drain(..4);
        assert_eq!(wmi::parse_ready(&e), Some(([1, 2, 3, 4, 5, 6], 0)));
        let frame = [0x80u8, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        let mut e = wmi::Cmd::new(wmi::ev::MGMT_RX).words(wmi::tag::MGMT_RX_HDR, &[6, 40, 0, 1, 10, 0, 0, 0, 0, 0]).bytes(wmi::tag::ARRAY_BYTE, &frame).done();
        let (id, t) = wmi::event(&e).unwrap();
        assert_eq!(id, wmi::ev::MGMT_RX);
        let m = wmi::parse_mgmt_rx(t).unwrap();
        assert_eq!((m.channel, m.snr, m.frame.len()), (6, 40, 10));
        e.clear();
        let mut e = wmi::Cmd::new(0).words(wmi::tag::SCAN_EVENT, &[2, 0, 2412, 0xa001, 0xa007, 0]).done();
        e.drain(..4);
        assert_eq!(wmi::parse_scan_event(&e), Some((2, 0, 2412, 7)));
    }

    #[test]
    fn htt_messages() {
        let c = htt::rx_ring_cfg(0x100, 0x200, 512, 2048);
        assert_eq!(c.len(), 4 + 16 + 20);
        assert_eq!(le16(&c, 12), 512);
        assert_eq!(le16(&c, 20), 59);
        let t = htt::Tx {
            eid: 1,
            id: 7,
            vdev: 0,
            tid: 16,
            pkt: htt::PKT_RAW,
            no_encrypt: true,
            frame_paddr: 0x5000,
            frame_len: 100,
            txbuf_paddr: 0x4000,
            freq: 0,
        };
        let b = htt::tx_buf(&t);
        assert_eq!(le32(&b, 0), 0x5000);
        assert_eq!(le32(&b, 4), 100);
        assert_eq!(b[16], 1);
        assert_eq!(le16(&b, 18), 1 + 15 + 52);
        assert_eq!(b[24], htt::H2T_TX_FRM);
        assert_eq!(b[25], 0x1 | 0x4);
        assert_eq!(le16(&b, 26), (16 << 6) | (1 << 11));
        assert_eq!(le32(&b, 32), 0x4000);
        assert_eq!(le16(&b, 36), 0xffff);
        let m = htt::tx_buf(&htt::Tx { pkt: htt::PKT_MGMT, freq: 2437, ..t });
        assert_eq!(le32(&m, 32), 0x5000);
        assert_eq!(le16(&m, 38), 2437);
        assert_eq!(m[25] >> 5, 3);
        assert_eq!(htt::tid(&[0x88, 0x01, 0, 0, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0]), 5);
        assert_eq!(htt::tid(&[0xb0, 0, 0, 0, 0, 0]), 17);
        assert_eq!(htt::tid(&[0x08, 0, 0, 0, 0xff, 0]), 16);
        let (st, ids) = htt::parse_tx_compl(&[7, 0, 2, 0, 3, 0, 9, 0]);
        assert_eq!((st, ids), (0, vec![3, 9]));
        let mut r = vec![0u8; 44];
        r[0] = 1;
        r[7] = 1;
        r[8] = 50;
        r.extend_from_slice(&[2, 0, 0, 0]);
        let (ranges, rssi) = htt::parse_rx_ind(&r).unwrap();
        assert_eq!(ranges, vec![(2, 0)]);
        assert_eq!(rssi_dbm(rssi), -45);
    }

    fn rx_buf(payload: &[u8], decap: u32, enc: u32, hdr: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; htt::RX_BUF];
        b[4..8].copy_from_slice(&htt::ATTN_MSDU_DONE.to_le_bytes());
        b[12..16].copy_from_slice(&(enc << 28).to_le_bytes());
        b[24..28].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        b[32..36].copy_from_slice(&(decap << 8).to_le_bytes());
        b[56..60].copy_from_slice(&((1u32 << 14) | (1 << 15)).to_le_bytes());
        b[236..236 + hdr.len()].copy_from_slice(hdr);
        b[300..300 + payload.len()].copy_from_slice(payload);
        b
    }

    #[test]
    fn rx_frames() {
        // From the AP (FromDS), QoS data, not protected, native Wi-Fi.
        let mut orig = vec![0x88, 0x02, 0, 0];
        orig.extend_from_slice(&[1; 6]); // addr1 = us
        orig.extend_from_slice(&[2; 6]); // addr2 = bssid
        orig.extend_from_slice(&[3; 6]); // addr3 = SA
        orig.extend_from_slice(&[0, 0, 5, 0]); // seq, QoS
        let mut nw = vec![0x08, 0x02, 0, 0];
        nw.extend_from_slice(&[1; 6]);
        nw.extend_from_slice(&[2; 6]);
        nw.extend_from_slice(&[3; 6]);
        nw.extend_from_slice(&[0, 0]);
        nw.extend_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0, 8, 0, 0x45]);
        let b = rx_buf(&nw, 1, 7, &orig);
        let f = rx_frame(&b, &[], false).unwrap();
        assert_eq!(&f[..26], &orig[..]);
        assert_eq!(&f[26..], &[0xaa, 0xaa, 3, 0, 0, 0, 8, 0, 0x45]);
        // Protected and not decrypted: the IV goes back in.
        let mut po = orig.clone();
        po[1] |= 0x40;
        let mut h = po.clone();
        h.extend_from_slice(&[0, 0]); // pad to 28
        h.extend_from_slice(&[9, 9, 0, 0x20, 0, 0, 0, 0]);
        let mut nw2 = nw.clone();
        nw2.truncate(24);
        nw2.extend_from_slice(&[0xde, 0xad]);
        let b = rx_buf(&nw2, 1, 6, &h);
        let f = rx_frame(&b, &[], false).unwrap();
        assert_eq!(&f[..26], &po[..]);
        assert_eq!(&f[26..34], &[9, 9, 0, 0x20, 0, 0, 0, 0]);
        assert_eq!(&f[34..], &[0xde, 0xad]);
        // Raw: the FCS comes off.
        let mut raw = orig.clone();
        raw.extend_from_slice(&[1, 2, 3, 0xf0, 0xf1, 0xf2, 0xf3]);
        let b = rx_buf(&raw, 0, 7, &[]);
        let f = rx_frame(&b, &[], false).unwrap();
        assert_eq!(f.len(), 26 + 3);
        // A broken FCS is dropped.
        let mut b = rx_buf(&raw, 0, 7, &[]);
        b[7] |= 0x40;
        assert!(rx_frame(&b, &[], false).is_none());
        // An MSDU longer than the first buffer.
        let long = vec![7u8; 2000];
        let mut lb = rx_buf(&long[..1748], 0, 7, &[]);
        lb[24..28].copy_from_slice(&2000u32.to_le_bytes());
        let f = rx_frame(&lb, &long[1748..], false).unwrap();
        assert_eq!(f.len(), 1996);
    }

    #[test]
    fn header_lengths() {
        assert_eq!(hdr_len(&[0x80, 0]), 24);
        assert_eq!(hdr_len(&[0x88, 0x03]), 32);
        assert_eq!(hdr_len(&[0x08, 0x01]), 24);
        assert_eq!(hdr_len(&[0xd4, 0]), 10);
        assert_eq!(iv_len(6), 8);
        assert_eq!(iv_len(7), 0);
    }
}
