//! QMI over QRTR: the firmware's "WLAN firmware" service, which is given
//! memory, the board's calibration data and the M3 image, and then told to
//! start the Wi-Fi.
//!
//! The messages follow the Linux ath11k driver (qmi.c), Copyright (c)
//! 2018-2019 The Linux Foundation, (c) 2021-2023 Qualcomm Innovation
//! Center, Inc., BSD-3-Clause-Clear licence; written again in Rust, no
//! code copied.

use crate::dev::{dma, Fail};
use crate::mhi::Mhi;
use alloc::vec::Vec;
use ath11k_fw::{self as fw, hal::Chip, qmi, qrtr, Qmi, QmiMsg};
use justdrv::{sleep_ms, time_ms, Dma};

const NODE: u32 = 1;
const PORT: u32 = 0x4001;
const ANSWER_MS: u64 = 10_000;
/// The host has its own power state, the sleep clock is the card's, a
/// global reset and D3cold are possible.
const HOST_CAPS: u8 = 0x1e;
const BDF_BIN: u8 = 0;
const BDF_ELF: u8 = 1;
const BDF_REGDB: u8 = 4;

pub(crate) struct Wlfw {
    pub(crate) mhi: Mhi,
    /// Where the service is.
    server: Option<(u32, u32)>,
    txn: u16,
    /// Messages for us not yet looked at.
    queue: Vec<Vec<u8>>,
    mem: Vec<Dma>,
    pub(crate) chip_id: u32,
    pub(crate) board_id: u32,
}

/// The files the card needs.
pub(crate) struct Files {
    pub(crate) board: Vec<u8>,
    pub(crate) m3: Vec<u8>,
    pub(crate) regdb: Option<Vec<u8>>,
}

impl Wlfw {
    pub(crate) fn new(mhi: Mhi) -> Wlfw {
        Wlfw { mhi, server: None, txn: 0, queue: Vec::new(), mem: Vec::new(), chip_id: 0, board_id: 0xff }
    }

    fn packet(&mut self, kind: u32, from: (u32, u32), to: (u32, u32), p: &[u8]) -> Result<(), Fail> {
        let h = qrtr::Hdr { kind, src: from, dst: to, size: p.len() as u32, confirm: false };
        self.mhi.send(&fw::qrtr_encode(&h, p))
    }

    /// Takes in the packets: the service's arrival here, QMI in the queue.
    pub(crate) fn poll(&mut self) -> Result<(), Fail> {
        self.mhi.poll();
        for p in core::mem::take(&mut self.mhi.packets) {
            let Some((h, d)) = fw::qrtr_decode(&p) else { continue };
            match h.kind {
                qrtr::HELLO => {
                    self.packet(qrtr::HELLO, (NODE, qrtr::PORT_CTRL), (h.src.0, qrtr::PORT_CTRL), &fw::qrtr_ctrl(qrtr::HELLO, &[]))?;
                }
                qrtr::NEW_SERVER => {
                    let w = |i: usize| fw::le32(d, i * 4).unwrap_or(0);
                    if w(1) == qmi::WLFW_SERVICE {
                        self.server = Some((w(3), w(4)));
                    }
                }
                qrtr::DATA if h.dst.1 == PORT => {
                    self.queue.push(d.to_vec());
                    if h.confirm {
                        self.packet(qrtr::RESUME_TX, h.dst, h.src, &fw::qrtr_ctrl(qrtr::RESUME_TX, &[h.dst.0, h.dst.1]))?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Waits for a message of the kind and id (and transaction) asked for.
    fn wait(&mut self, kind: u8, ids: &[u16], txn: Option<u16>, ms: u64) -> Result<(u16, Vec<u8>), Fail> {
        let start = time_ms();
        loop {
            self.poll()?;
            let hit = self.queue.iter().position(|m| Qmi::parse(m).is_some_and(|q| q.kind == kind && ids.contains(&q.id) && txn.is_none_or(|t| t == q.txn)));
            if let Some(i) = hit {
                let m = self.queue.remove(i);
                let id = Qmi::parse(&m).map_or(0, |q| q.id);
                return Ok((id, m));
            }
            if self.mhi.crashed() {
                return Err(Fail("the firmware crashed", u32::from(ids[0])));
            }
            if time_ms() - start > ms {
                return Err(Fail("no QMI message", u32::from(ids[0])));
            }
            sleep_ms(1);
        }
    }

    fn next_txn(&mut self) -> u16 {
        self.txn = self.txn.wrapping_add(1).max(1);
        self.txn
    }

    /// Sends a request; the answer, whatever its result.
    fn ask(&mut self, id: u16, m: &[u8]) -> Result<Vec<u8>, Fail> {
        let to = self.server.ok_or(Fail("no WLAN firmware service", 0))?;
        self.packet(qrtr::DATA, (NODE, PORT), to, m)?;
        let txn = self.txn;
        Ok(self.wait(qmi::RESPONSE, &[id], Some(txn), ANSWER_MS)?.1)
    }

    fn call(&mut self, id: u16, m: &[u8]) -> Result<Vec<u8>, Fail> {
        let a = self.ask(id, m)?;
        match Qmi::parse(&a).map(|q| q.result()) {
            Some(Ok(())) => Ok(a),
            Some(Err(e)) => {
                justdrv::warn!("QMI message {id:#x} refused: error {e}");
                Err(Fail("QMI request refused", u32::from(id)))
            }
            None => Err(Fail("QMI answer not understood", u32::from(id))),
        }
    }

    fn request(&mut self, id: u16) -> QmiMsg {
        let t = self.next_txn();
        QmiMsg::new(qmi::REQUEST, t, id)
    }

    /// The memory the firmware asks for: all of it, or an empty answer and
    /// it asks again for smaller pieces.
    fn memory(&mut self, req: &[u8]) -> Result<(), Fail> {
        let segs = Qmi::parse(req).map(|q| fw::mem_request(&q)).unwrap_or_default();
        self.mem.clear();
        let mut out = Vec::new();
        for &(size, kind) in &segs {
            match Dma::new(size as usize) {
                Some(m) => {
                    out.push((m.phys(), size, kind));
                    self.mem.push(m);
                }
                None => {
                    out.clear();
                    self.mem.clear();
                    break;
                }
            }
        }
        let total: u32 = segs.iter().map(|s| s.0).fold(0, u32::saturating_add);
        justdrv::info!("stage 3: the firmware asks for {} KiB in {} pieces{}", total >> 10, segs.len(), if out.is_empty() { ": too big, smaller ones please" } else { "" });
        let t = self.next_txn();
        let m = fw::respond_mem(t, &out);
        if out.is_empty() {
            // An error is the expected answer.
            self.ask(qmi::RESPOND_MEM, &m).map(|_| ())
        } else {
            self.call(qmi::RESPOND_MEM, &m).map(|_| ())
        }
    }

    fn board_file(&mut self, data: &[u8], kind: u8) -> Result<(), Fail> {
        let mut left = data.len() as u32;
        for (i, c) in data.chunks(qmi::BDF_SEGMENT).enumerate() {
            let t = self.next_txn();
            let m = fw::bdf_segment(t, self.board_id, kind, i as u32, left, c);
            self.call(qmi::BDF_DOWNLOAD, &m)?;
            left -= c.len() as u32;
        }
        Ok(())
    }

    /// Stage 3: up to a firmware ready to start the Wi-Fi.
    pub(crate) fn bring_up(&mut self, chip: Chip, ids: [u16; 4], files: &Files) -> Result<(), Fail> {
        let start = time_ms();
        while self.server.is_none() {
            self.poll()?;
            if time_ms() - start > 20_000 {
                return Err(Fail("the WLAN firmware service did not appear", 0));
            }
            sleep_ms(1);
        }
        let m = self.request(qmi::IND_REGISTER).u8(0x10, 1).u32(0x15, qmi::CLIENT_ID).u8(0x16, 1).u8(0x17, 1).u8(0x18, 1).u8(0x1b, 1).finish();
        self.call(qmi::IND_REGISTER, &m)?;
        let m = self
            .request(qmi::HOST_CAP)
            .u32(0x10, 1)
            .u8(0x13, HOST_CAPS)
            .u8(0x14, 1)
            .u8(0x16, 1)
            .u8(0x17, 1)
            .u8(0x1a, 0)
            .u8(0x1c, 0)
            .finish();
        self.call(qmi::HOST_CAP, &m)?;
        loop {
            let (id, m) = self.wait(qmi::INDICATION, &[qmi::REQUEST_MEM_IND, qmi::FW_MEM_READY_IND], None, ANSWER_MS)?;
            if id == qmi::FW_MEM_READY_IND {
                break;
            }
            self.memory(&m)?;
        }

        let m = self.request(qmi::CAP).finish();
        let a = self.call(qmi::CAP, &m)?;
        if let Some(q) = Qmi::parse(&a) {
            let w = |t: u8| q.tlv(t).and_then(|v| fw::le32(v, 0));
            self.chip_id = w(0x10).unwrap_or(0);
            self.board_id = w(0x11).unwrap_or(0xff);
            justdrv::info!("stage 3: chip id {}, board id {}, firmware {:#x}", self.chip_id, self.board_id, w(0x13).unwrap_or(0));
        }
        if let Some(r) = &files.regdb {
            self.board_file(r, BDF_REGDB)?;
        }
        let list = fw::boards(&files.board);
        let name = fw::board_name((chip == Chip::Wcn6855).then_some(ids), self.chip_id, self.board_id);
        if !list.iter().any(|(n, _)| *n == name) {
            justdrv::warn!("no board data named {name:?}: using the nearest");
        }
        let data = fw::find_board(&list, &name).ok_or(Fail("no board data for this card", self.board_id))?;
        let kind = if data.starts_with(b"\x7fELF") { BDF_ELF } else { BDF_BIN };
        self.board_file(data, kind)?;
        let m3 = dma(files.m3.len())?;
        m3.as_mut_slice()[..files.m3.len()].copy_from_slice(&files.m3);
        let m = self.request(qmi::M3_INFO).tlv(1, &m3.phys().to_le_bytes()).u32(2, files.m3.len() as u32).finish();
        self.mem.push(m3);
        self.call(qmi::M3_INFO, &m)?;
        self.wait(qmi::INDICATION, &[qmi::FW_READY_IND, qmi::FW_INIT_DONE_IND], None, 20_000)?;
        justdrv::info!("stage 3: board data {} KiB sent, the firmware is ready", data.len() >> 10);
        Ok(())
    }

    /// Stage 4: the pipes described, the Wi-Fi started.
    pub(crate) fn wlan_on(&mut self) -> Result<(), Fail> {
        let m = self.request(qmi::WLAN_INI).u8(0x10, 1).finish();
        self.call(qmi::WLAN_INI, &m)?;
        let t = self.next_txn();
        self.call(qmi::WLAN_CFG, &fw::wlan_cfg(t))?;
        let m = self.request(qmi::WLAN_MODE).u32(1, 0).u8(0x10, 0).finish();
        self.call(qmi::WLAN_MODE, &m).map(|_| ())
    }
}
