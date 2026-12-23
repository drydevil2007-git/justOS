//! Stages 7-9: the firmware set up for a station, and the running radio.
//!
//! WMI (the firmware's commands and events) and HTT (the data path) run
//! over HTC. After SERVICE_READY the host gives the firmware the memory it
//! asks for (INIT), READY brings the MAC address; HTT gets its receive
//! ring (512 buffers of 2 KiB), the firmware the channel list, and our
//! station vdev is made.
//!
//! The firmware has no "stay on this channel" command for a vdev that is
//! not started: to listen on a channel the driver runs a passive scan of
//! it, ten seconds long and started again as soon as it ends, and the
//! beacons and probe responses come as MGMT_RX events. A probe request
//! from the kernel becomes an active scan with its SSID. The first
//! unicast management frame to an access point (authentication) starts
//! the vdev on its channel and makes the peer; the link sets the peer
//! associated and authorized and brings the vdev up; leaving undoes it
//! all and goes back to scanning.
//!
//! Frames go out through HTT: management with the management packet type,
//! data as native Wi-Fi when it is not protected, raw otherwise, always
//! with "no encryption" (the kernel encrypts). Frames come in through the
//! HTT receive ring (data) and MGMT_RX (management).
//!
//! The sequences follow the Linux ath10k driver (wmi-tlv.c, htt_rx.c,
//! htt_tx.c, mac.c), Copyright (c) 2005-2011 Atheros Communications Inc.,
//! (c) 2011-2017 Qualcomm Atheros, Inc., (c) 2018-2019 The Linux
//! Foundation, ISC licence; written again in Rust, no code copied.

use crate::dev::{Dev, Fail, Pool};
use alloc::boxed::Box;
use alloc::vec::Vec;
use ath10k_fw::{self as fw, htt, reg, svc, wmi};
use core::ffi::c_void;
use core::sync::atomic::{fence, AtomicU32, AtomicU8, Ordering};
use justdrv::{Dma, Event, Mmio, Mutex, Status, WifiDesc, WifiLink, E_BUSY, E_INVAL, E_IO, E_NOMEM, OK};

/// 2.4 GHz 1-13 and the 5 GHz channels without radar detection rules.
static CHANNELS: [u8; 22] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 36, 40, 44, 48, 149, 153, 157, 161, 165];

const VDEV: u32 = 0;
const RX_RING: usize = 512;
const TX_SLOTS: usize = 64;
const TX_SLOT: usize = 4096;
const TX_FRAME_AT: usize = 64;
/// A slot whose completion never came is taken back after this long.
const TX_STALE_MS: u64 = 2000;
const SCAN_DWELL_MS: u32 = 10_000;
const ACTIVE_DWELL_MS: u32 = 2000;
const WMI_WAIT_MS: u64 = 3000;

/// The HTT receive ring: a ring of buffer addresses (slot i always holds
/// buffer i) and the index the host has filled up to.
struct RxRing {
    idx: Dma,
    ring: Dma,
    bufs: Pool,
    rd: usize,
}

impl RxRing {
    fn new() -> Result<RxRing, Fail> {
        let idx = Dma::new(64).ok_or(Fail("out of DMA memory", 64))?;
        let ring = Dma::new(RX_RING * 4).ok_or(Fail("out of DMA memory", RX_RING as u32 * 4))?;
        let bufs = Pool::new(RX_RING, htt::RX_BUF)?;
        for i in 0..RX_RING {
            ring.write::<u32>(i * 4, bufs.phys(i));
        }
        idx.write::<u32>(0, (RX_RING - 1) as u32);
        Ok(RxRing { idx, ring, bufs, rd: 0 })
    }

    /// The buffer at the read index, if the card has finished it.
    fn ready(&self) -> bool {
        fence(Ordering::Acquire);
        let b = self.bufs.buf(self.rd);
        fw::le32(b, htt::RX_ATTENTION) & htt::ATTN_MSDU_DONE != 0
    }

    /// Takes one buffer: copied out, its place given back to the card.
    fn take(&mut self) -> Vec<u8> {
        fence(Ordering::Acquire);
        let b = self.bufs.buf(self.rd);
        let out = b.to_vec();
        b[htt::RX_ATTENTION..htt::RX_ATTENTION + 4].fill(0);
        self.rd = (self.rd + 1) % RX_RING;
        fence(Ordering::Release);
        self.idx.write::<u32>(0, ((self.rd + RX_RING - 1) % RX_RING) as u32);
        out
    }

    /// One MSDU: its first buffer, the data in the buffers chained to it,
    /// and whether it ends the MPDU.
    fn pop(&mut self) -> Option<(Vec<u8>, Vec<u8>, bool)> {
        if !justdrv::wait_until(5, || self.ready()) {
            return None;
        }
        let first = self.take();
        let (_, _, last, more) = htt::msdu_info(&first);
        let mut rest = Vec::new();
        for _ in 0..more {
            rest.extend_from_slice(&self.take());
        }
        Some((first, rest, last))
    }
}

/// The frames on their way out: 40 bytes of HTT descriptor, the frame at
/// +64.
struct TxPool {
    bufs: Pool,
    used: [u64; TX_SLOTS],
}

impl TxPool {
    fn alloc(&mut self) -> Option<usize> {
        let now = justdrv::time_ms();
        let i = self.used.iter().position(|&t| t == 0).or_else(|| self.used.iter().position(|&t| now - t > TX_STALE_MS))?;
        self.used[i] = now.max(1);
        Some(i)
    }

    fn free(&mut self, id: usize) -> bool {
        if id < TX_SLOTS && self.used[id] != 0 {
            self.used[id] = 0;
            true
        } else {
            false
        }
    }
}

pub(crate) struct State {
    d: Dev,
    mac: [u8; 6],
    wmi_eid: u8,
    htt_eid: u8,
    wmi_pipe: usize,
    htt_pipe: usize,
    /// WMI events waited for, not yet taken.
    events: Vec<(u32, Vec<u8>)>,
    /// Frames for the kernel: data, channel, signal.
    rx_out: Vec<(Vec<u8>, u8, i8)>,
    rx: RxRing,
    tx: TxPool,
    /// The memory given to the firmware at INIT.
    _mem: Vec<Dma>,
    decap_pad: bool,
    htt_version: Option<(u8, u8)>,
    channel: u8,
    /// The scan running (its id), and the next id.
    scan: Option<u32>,
    scan_next: u32,
    /// A listening scan the firmware refused is asked again after this.
    scan_retry: u64,
    /// The channel the vdev was started on, and the peer.
    started: Option<u8>,
    peer: Option<[u8; 6]>,
    linked: bool,
    rx_frames: u32,
    rx_mgmt: u32,
    rx_dropped: u32,
    tx_frames: u32,
    tx_done: u32,
    rssi: i8,
}

/// Logs a failed step; true if it went through.
fn ok(what: &str, r: Result<(), Fail>) -> bool {
    match r {
        Ok(()) => true,
        Err(Fail(w, v)) => {
            justdrv::warn!("{what}: {w} ({v:#010x})");
            false
        }
    }
}

/// The SSID a probe request asks for (empty: any).
fn probe_ssid(frame: &[u8]) -> &[u8] {
    let mut p = 24;
    while p + 2 <= frame.len() {
        let (id, l) = (frame[p], frame[p + 1] as usize);
        if p + 2 + l > frame.len() {
            break;
        }
        if id == 0 {
            return &frame[p + 2..p + 2 + l.min(32)];
        }
        p += 2 + l;
    }
    &[]
}

impl State {
    // -----------------------------------------------------------------
    // Messages in

    /// Takes in everything the card has sent.
    fn pump(&mut self) {
        for (eid, p) in self.d.htc_poll() {
            if eid == self.wmi_eid {
                if let Some((id, t)) = wmi::event(&p) {
                    self.wmi_event(id, t);
                }
            } else if eid == self.htt_eid {
                self.htt_message(&p);
            }
        }
    }

    fn wmi_event(&mut self, id: u32, t: &[u8]) {
        match id {
            wmi::ev::MGMT_RX => {
                let Some(m) = wmi::parse_mgmt_rx(t) else { return };
                if m.status & (wmi::RX_STATUS_ERR_CRC | wmi::RX_STATUS_ERR_MIC) != 0 || m.frame.len() < 24 {
                    self.rx_dropped += 1;
                    return;
                }
                let ch = if (1..=196).contains(&m.channel) { m.channel as u8 } else { self.channel };
                let rssi = (m.snr as i32 - 95).clamp(-127, 0) as i8;
                self.rx_mgmt += 1;
                self.rssi = rssi;
                self.rx_out.push((m.frame.to_vec(), ch, rssi));
            }
            wmi::ev::SCAN => {
                if let Some((ty, _reason, _freq, sid)) = wmi::parse_scan_event(t) {
                    if self.scan == Some(sid) && ty & (wmi::SCAN_EVENT_COMPLETED | wmi::SCAN_EVENT_DEQUEUED | wmi::SCAN_EVENT_START_FAILED) != 0 {
                        self.scan = None;
                    }
                    self.events.push((id, t.to_vec()));
                }
            }
            wmi::ev::PEER_STA_KICKOUT => {
                if let Some(m) = wmi::parse_kickout(t) {
                    justdrv::warn!("the firmware lost {}", crate::mac_text(&m));
                }
            }
            wmi::ev::DEBUG_MESG => {}
            _ => {
                if self.events.len() > 32 {
                    self.events.remove(0);
                }
                self.events.push((id, t.to_vec()));
            }
        }
    }

    fn htt_message(&mut self, m: &[u8]) {
        let Some(&ty) = m.first() else { return };
        match ty {
            htt::T2H_VERSION_CONF => self.htt_version = htt::parse_version(m),
            htt::T2H_RX_IND => self.rx_ind(m),
            htt::T2H_TX_COMPL_IND => {
                let (_status, ids) = htt::parse_tx_compl(m);
                for id in ids {
                    if self.tx.free(id as usize) {
                        self.tx_done += 1;
                    }
                }
            }
            htt::T2H_MGMT_TX_COMPL if m.len() >= 8 && self.tx.free(fw::le32(m, 4) as usize) => self.tx_done += 1,
            _ => {}
        }
    }

    /// RX_IND: the MPDUs the card put in the ring, in order.
    fn rx_ind(&mut self, m: &[u8]) {
        let Some((ranges, rssi_comb)) = htt::parse_rx_ind(m) else { return };
        let rssi = fw::rssi_dbm(rssi_comb);
        for (count, status) in ranges {
            for _ in 0..count {
                // One MPDU: MSDUs up to the one marked last.
                let mut msdus = Vec::new();
                loop {
                    let Some((first, rest, last)) = self.rx.pop() else {
                        justdrv::warn!("receive ring: a buffer the card announced is not done");
                        return;
                    };
                    msdus.push((first, rest));
                    if last || msdus.len() > 64 {
                        break;
                    }
                }
                // Status 1: the MPDU is good.
                if status != 1 {
                    self.rx_dropped += 1;
                    continue;
                }
                for (first, rest) in msdus {
                    match fw::rx_frame(&first, &rest, self.decap_pad) {
                        // Management comes through MGMT_RX.
                        Some(f) if f.len() >= 24 && (f[0] >> 2) & 3 != 0 => {
                            self.rx_frames += 1;
                            self.rssi = rssi;
                            self.rx_out.push((f, self.channel, rssi));
                        }
                        _ => self.rx_dropped += 1,
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------
    // Messages out

    fn wmi(&mut self, cmd: &[u8]) -> Result<(), Fail> {
        let start = justdrv::time_ms();
        loop {
            match self.d.htc_send(self.wmi_eid, self.wmi_pipe, cmd) {
                Ok(()) => return Ok(()),
                Err(Fail("no HTC credits", _)) | Err(Fail("copy engine full", _)) if justdrv::time_ms() - start < WMI_WAIT_MS => {
                    self.pump();
                    justdrv::sleep_ms(1);
                }
                Err(f) => return Err(f),
            }
        }
    }

    fn htt(&mut self, msg: &[u8]) -> Result<(), Fail> {
        self.d.htc_send(self.htt_eid, self.htt_pipe, msg)
    }

    /// Waits for a WMI event (the first that `pick` takes).
    fn wait(&mut self, id: u32, ms: u64, mut pick: impl FnMut(&[u8]) -> bool) -> Result<Vec<u8>, Fail> {
        let start = justdrv::time_ms();
        loop {
            if let Some(i) = self.events.iter().position(|(e, t)| *e == id && pick(t)) {
                return Ok(self.events.remove(i).1);
            }
            if justdrv::time_ms() - start > ms {
                return Err(Fail("no WMI event", id));
            }
            self.pump();
            justdrv::sleep_ms(1);
        }
    }

    // -----------------------------------------------------------------
    // Scans, the vdev and the peer

    fn stop_scan(&mut self) {
        let Some(id) = self.scan else { return };
        self.events.retain(|(e, _)| *e != wmi::ev::SCAN);
        if ok("stop scan", self.wmi(&wmi::stop_scan(id, VDEV))) {
            let _ = self.wait(wmi::ev::SCAN, 200, |t| {
                wmi::parse_scan_event(t).is_some_and(|(ty, _, _, s)| s == id && ty & (wmi::SCAN_EVENT_COMPLETED | wmi::SCAN_EVENT_DEQUEUED) != 0)
            });
        }
        self.scan = None;
    }

    /// Listens on a channel (a passive scan), or asks for an SSID there.
    fn start_scan(&mut self, ch: u8, ssid: Option<&[u8]>) -> Result<(), Fail> {
        self.stop_scan();
        let id = wmi::SCAN_ID_BASE + (self.scan_next & 0xfff);
        self.scan_next = self.scan_next.wrapping_add(1);
        let s = wmi::Scan {
            id,
            vdev: VDEV,
            ch,
            dwell: if ssid.is_some() { ACTIVE_DWELL_MS } else { SCAN_DWELL_MS },
            active: ssid.is_some() && !wmi::passive(ch),
            ssid: ssid.unwrap_or(&[]),
        };
        self.wmi(&wmi::start_scan(&s))?;
        self.scan = Some(id);
        self.channel = ch;
        Ok(())
    }

    /// The vdev started on a channel, with the access point as its peer.
    fn add_peer(&mut self, bssid: [u8; 6], ch: u8) -> Result<(), Fail> {
        self.stop_scan();
        self.events.retain(|(e, _)| *e != wmi::ev::VDEV_START_RESP);
        self.wmi(&wmi::vdev_start(VDEV, ch, &[]))?;
        let r = self.wait(wmi::ev::VDEV_START_RESP, WMI_WAIT_MS, |_| true)?;
        if let Some((_, status)) = wmi::parse_vdev_start_resp(&r) {
            if status != 0 {
                return Err(Fail("the vdev did not start", status));
            }
        }
        self.started = Some(ch);
        self.channel = ch;
        self.wmi(&wmi::peer_create(VDEV, &bssid))?;
        self.peer = Some(bssid);
        Ok(())
    }

    /// Back to no vdev and no peer.
    fn remove_peer(&mut self) {
        if self.linked {
            ok("vdev down", self.wmi(&wmi::vdev_down(VDEV)));
            self.linked = false;
        }
        if let Some(p) = self.peer.take() {
            ok("peer delete", self.wmi(&wmi::peer_delete(VDEV, &p)));
        }
        if self.started.take().is_some() {
            self.events.retain(|(e, _)| *e != wmi::ev::VDEV_STOPPED);
            if ok("vdev stop", self.wmi(&wmi::vdev_stop(VDEV))) {
                let _ = self.wait(wmi::ev::VDEV_STOPPED, 500, |_| true);
            }
        }
    }

    // -----------------------------------------------------------------
    // Sending

    fn send_frame(&mut self, frame: &[u8]) -> Result<(), &'static str> {
        let Some(id) = self.tx.alloc() else { return Err("queue full") };
        let ftype = (frame[0] >> 2) & 3;
        let tid = htt::tid(frame);
        let protected = frame[1] & 0x40 != 0;
        let base = self.tx.bufs.phys(id);
        let buf = self.tx.bufs.buf(id);
        let (pkt, len) = if ftype == 0 {
            buf[TX_FRAME_AT..TX_FRAME_AT + frame.len()].copy_from_slice(frame);
            (htt::PKT_MGMT, frame.len())
        } else if !protected && frame[0] & 0x80 != 0 && frame[1] & 3 != 3 && frame.len() >= 26 {
            // Native Wi-Fi: the header without its QoS field.
            let mut n = 0;
            for (k, &b) in frame.iter().enumerate() {
                if k == 24 || k == 25 {
                    continue;
                }
                buf[TX_FRAME_AT + n] = if k == 0 { b & !0x80 } else { b };
                n += 1;
            }
            (htt::PKT_NWIFI, n)
        } else {
            buf[TX_FRAME_AT..TX_FRAME_AT + frame.len()].copy_from_slice(frame);
            (if protected { htt::PKT_RAW } else { htt::PKT_NWIFI }, frame.len())
        };
        let t = htt::Tx {
            eid: self.htt_eid,
            id: id as u16,
            vdev: VDEV as u8,
            tid,
            pkt,
            no_encrypt: true,
            frame_paddr: base + TX_FRAME_AT as u32,
            frame_len: len as u16,
            txbuf_paddr: base,
            freq: wmi::freq(self.channel) as u16,
        };
        buf[..htt::TXBUF_LEN].copy_from_slice(&htt::tx_buf(&t));
        fence(Ordering::Release);
        let items = [(base + htt::TXBUF_SEND_OFFSET as u32, htt::TXBUF_SEND_LEN as u16), (base + TX_FRAME_AT as u32, htt::prefetch_len(len) as u16)];
        if self.d.send_sg(self.htt_pipe, &items).is_err() {
            self.tx.free(id);
            return Err("queue full");
        }
        self.tx_frames += 1;
        Ok(())
    }
}

/// Stage 7: WMI and HTT up, the channel list, our vdev, a first scan.
fn init(st: &mut State) -> Result<(), Fail> {
    let t = st.wait(wmi::ev::SERVICE_READY, 5000, |_| true)?;
    let sr = wmi::parse_service_ready(&t).ok_or(Fail("SERVICE_READY not understood", t.len() as u32))?;
    if !wmi::abi_ok(&sr.abi) {
        justdrv::warn!("stage 7: WMI ABI {:#x} {:#x}, expected {:#x} {:#x}; going on", sr.abi[0], sr.abi[2], wmi::ABI[0], wmi::ABI[2]);
    }
    let mut chunks = Vec::new();
    let mut mem = Vec::new();
    for req in &sr.mem_reqs {
        let units = wmi::mem_units(req, wmi::NUM_VDEVS, wmi::NUM_PEERS);
        let size = units.saturating_mul(req[1]);
        if size == 0 {
            continue;
        }
        let m = Dma::new(size as usize).ok_or(Fail("out of DMA memory for the firmware", size))?;
        chunks.push((req[0], m.phys() as u32, size));
        mem.push(m);
    }
    st._mem = mem;
    justdrv::info!(
        "stage 7: firmware build {:#x}, {} RF chains, regulatory domain {:#x}, {} memory chunks ({} KiB)",
        sr.fw_build,
        sr.num_rf_chains,
        sr.eeprom_rd,
        chunks.len(),
        chunks.iter().map(|c| c.2).sum::<u32>() >> 10
    );
    // Native Wi-Fi decapsulation.
    st.wmi(&wmi::init(&chunks, 1))?;
    let t = st.wait(wmi::ev::READY, 5000, |_| true)?;
    let (mac, status) = wmi::parse_ready(&t).ok_or(Fail("READY not understood", t.len() as u32))?;
    if status != 0 {
        return Err(Fail("the firmware is not ready", status));
    }
    st.mac = if mac != [0; 6] { mac } else { sr.mac.unwrap_or(mac) };
    if st.mac == [0; 6] {
        return Err(Fail("no MAC address", 0));
    }

    st.htt(&htt::version_req())?;
    let start = justdrv::time_ms();
    while st.htt_version.is_none() {
        if justdrv::time_ms() - start > 1000 {
            return Err(Fail("no HTT version", 0));
        }
        st.pump();
        justdrv::sleep_ms(1);
    }
    let cfg = htt::rx_ring_cfg(st.rx.idx.phys() as u32, st.rx.ring.phys() as u32, RX_RING as u16, htt::RX_BUF as u16);
    st.htt(&cfg)?;

    st.wmi(&wmi::scan_chan_list(&CHANNELS))?;
    let mac = st.mac;
    st.wmi(&wmi::vdev_create(VDEV, &mac))?;
    let (major, minor) = st.htt_version.unwrap_or((0, 0));
    justdrv::info!("stage 7: WMI ready, HTT {major}.{minor}, receive ring of {RX_RING}, station vdev made");
    st.start_scan(1, None)
}

/// The interrupt register, reached without the lock.
struct Irq {
    bar: Mmio,
}

pub(crate) struct Radio {
    state: Mutex<State>,
    irq: Irq,
    wake: Event,
    mac: [u8; 6],
    radio: AtomicU32,
    channel: AtomicU8,
}

impl Radio {
    /// Takes in what the card sent and hands the frames to the kernel.
    fn service(&self) {
        let radio = self.radio.load(Ordering::Relaxed);
        let out = {
            let mut st = self.state.lock();
            st.pump();
            // The listening scan ended: started again.
            let now = justdrv::time_ms();
            if st.scan.is_none() && st.started.is_none() && now >= st.scan_retry {
                let ch = st.channel;
                if !ok("scan", st.start_scan(ch, None)) {
                    st.scan_retry = now + 1000;
                }
            }
            st.events.retain(|(e, _)| *e != wmi::ev::SCAN);
            core::mem::take(&mut st.rx_out)
        };
        if radio != u32::MAX {
            for (data, c, rssi) in out {
                justdrv::wifi_receive(radio, &data, c, rssi);
            }
        }
    }

    fn send(&self, frame: &[u8]) -> Status {
        if frame.len() < 24 || frame.len() > TX_SLOT - TX_FRAME_AT {
            return E_INVAL;
        }
        let ftype = (frame[0] >> 2) & 3;
        let subtype = frame[0] >> 4;
        let mut addr1 = [0u8; 6];
        addr1.copy_from_slice(&frame[4..10]);
        let group = addr1[0] & 1 != 0;
        let mut st = self.state.lock();
        if ftype == 0 && subtype == 4 {
            // A probe request: the firmware sends it, in a scan.
            if st.started.is_some() {
                return OK;
            }
            let ch = st.channel;
            let ssid: Vec<u8> = probe_ssid(frame).to_vec();
            return if ok("probe", st.start_scan(ch, Some(&ssid))) { OK } else { E_IO };
        }
        if ftype == 2 && st.peer.is_none() {
            return E_BUSY;
        }
        if ftype == 0 && !group && st.peer != Some(addr1) {
            // The first frame to an access point (authentication): the
            // vdev on its channel and its peer first.
            let ch = st.channel;
            st.remove_peer();
            if let Err(Fail(w, v)) = st.add_peer(addr1, ch) {
                justdrv::warn!("peer {}: {w} ({v:#010x})", crate::mac_text(&addr1));
                st.remove_peer();
                return E_IO;
            }
        }
        match st.send_frame(frame) {
            Ok(()) => OK,
            Err(_) => E_BUSY,
        }
    }

    fn tune(&self, ch: u8) -> Status {
        if !CHANNELS.contains(&ch) {
            return E_INVAL;
        }
        let mut st = self.state.lock();
        if st.channel == ch && (st.scan.is_some() || st.started == Some(ch)) {
            return OK;
        }
        if st.started.is_some_and(|c| c != ch) {
            st.remove_peer();
        }
        match st.start_scan(ch, None) {
            Ok(()) => {
                self.channel.store(ch, Ordering::Relaxed);
                OK
            }
            Err(Fail(w, v)) => {
                justdrv::warn!("channel {ch}: {w} ({v:#010x})");
                E_IO
            }
        }
    }

    fn link(&self, link: Option<&WifiLink>) -> Status {
        let Some(l) = link else {
            let mut st = self.state.lock();
            st.remove_peer();
            let ch = st.channel;
            ok("scan", st.start_scan(ch, None));
            justdrv::info!("link: left");
            return OK;
        };
        let ch = l.channel;
        let mut st = self.state.lock();
        if st.peer != Some(l.bssid) || st.started != Some(ch) {
            st.remove_peer();
            if let Err(Fail(w, v)) = st.add_peer(l.bssid, ch) {
                justdrv::warn!("link: {w} ({v:#010x})");
                return E_IO;
            }
        }
        self.channel.store(ch, Ordering::Relaxed);
        let b = l.bssid;
        let assoc = ok("peer assoc", st.wmi(&wmi::peer_assoc(VDEV, &b, l.aid, ch)));
        let auth = ok("peer authorize", st.wmi(&wmi::peer_set_param(VDEV, &b, wmi::PEER_AUTHORIZE, 1)));
        let up = ok("vdev up", st.wmi(&wmi::vdev_up(VDEV, l.aid, &b)));
        st.linked = up;
        justdrv::info!("link: joined {} on channel {ch}, AID {}, firmware told: {}", crate::mac_text(&b), l.aid, assoc && auth && up);
        if assoc && auth && up {
            OK
        } else {
            E_IO
        }
    }
}

unsafe extern "C" fn c_send(ctx: *mut c_void, frame: *const u8, len: usize) -> Status {
    // SAFETY: ctx is the leaked Radio; the kernel passes a valid buffer.
    let r = unsafe { &*(ctx as *const Radio) };
    if frame.is_null() {
        return E_INVAL;
    }
    r.send(unsafe { core::slice::from_raw_parts(frame, len) })
}

unsafe extern "C" fn c_set_channel(ctx: *mut c_void, ch: u32) -> Status {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    if ch > 255 {
        return E_INVAL;
    }
    r.tune(ch as u8)
}

unsafe extern "C" fn c_set_link(ctx: *mut c_void, link: *const WifiLink) -> Status {
    // SAFETY: ctx is the leaked Radio; link is null or valid for the call.
    let r = unsafe { &*(ctx as *const Radio) };
    r.link(unsafe { link.as_ref() })
}

unsafe extern "C" fn c_irq(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    // The legacy interrupt off and cleared until the worker is done.
    r.irq.bar.write32(reg::PCIE_INTR_ENABLE, 0);
    r.irq.bar.write32(reg::PCIE_INTR_CLR, reg::PCIE_INTR_FIRMWARE | reg::PCIE_INTR_CE_ALL);
    r.wake.signal();
}

unsafe extern "C" fn c_worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    let mut last_log = justdrv::time_ms();
    let mut crash_told = false;
    loop {
        r.wake.wait(10);
        r.state.lock().d.irq_ack();
        r.service();
        {
            let st = r.state.lock();
            st.d.irq_enable();
            if !crash_told && st.d.fw_crashed() {
                crash_told = true;
                justdrv::warn!("radio: the firmware crashed");
            }
        }
        let now = justdrv::time_ms();
        if now - last_log >= 60_000 {
            last_log = now;
            let st = r.state.lock();
            justdrv::info!(
                "radio: {} data and {} management frames received, {} dropped, {} sent ({} reported done), \
                 last signal {} dBm, channel {}, {}",
                st.rx_frames,
                st.rx_mgmt,
                st.rx_dropped,
                st.tx_frames,
                st.tx_done,
                st.rssi,
                st.channel,
                if st.linked { "linked" } else { "scanning" }
            );
        }
    }
}

/// Stages 7-9. Returns the radio number.
pub(crate) fn start(dev: &justdrv::DeviceInfo, d: Dev, decap_pad: bool) -> Status {
    let rx = match RxRing::new() {
        Ok(r) => r,
        Err(Fail(w, v)) => {
            justdrv::warn!("stage 7 failed: {w} ({v:#010x})");
            return E_NOMEM;
        }
    };
    let tx = match Pool::new(TX_SLOTS, TX_SLOT) {
        Ok(b) => TxPool { bufs: b, used: [0; TX_SLOTS] },
        Err(Fail(w, v)) => {
            justdrv::warn!("stage 7 failed: {w} ({v:#010x})");
            return E_NOMEM;
        }
    };
    let bar = d.bar;
    let mut st = State {
        wmi_eid: d.htc.wmi_eid,
        htt_eid: d.htc.htt_eid,
        wmi_pipe: fw::ul_pipe(svc::WMI_CONTROL),
        htt_pipe: fw::ul_pipe(svc::HTT_DATA),
        d,
        mac: [0; 6],
        events: Vec::new(),
        rx_out: Vec::new(),
        rx,
        tx,
        _mem: Vec::new(),
        decap_pad,
        htt_version: None,
        channel: 1,
        scan: None,
        scan_next: 0,
        scan_retry: 0,
        started: None,
        peer: None,
        linked: false,
        rx_frames: 0,
        rx_mgmt: 0,
        rx_dropped: 0,
        tx_frames: 0,
        tx_done: 0,
        rssi: -100,
    };
    if let Err(Fail(w, v)) = init(&mut st) {
        if st.d.fw_crashed() {
            justdrv::warn!("stage 7: the firmware crashed");
        }
        justdrv::warn!("stage 7 failed: {w} ({v:#010x})");
        return E_IO;
    }
    let mac = st.mac;
    justdrv::info!("stage 7: listening on channel 1");
    let r: &'static Radio = Box::leak(Box::new(Radio {
        state: Mutex::new(st),
        irq: Irq { bar },
        wake: Event::new(),
        mac,
        radio: AtomicU32::new(u32::MAX),
        channel: AtomicU8::new(1),
    }));
    let ctx = r as *const Radio as *mut c_void;
    let attached = justdrv::irq_attach_any(dev, c_irq, ctx);
    r.state.lock().d.irq_enable();
    if justdrv::spawn("ath10k", c_worker, ctx) < 0 {
        justdrv::warn!("stage 8 failed: no worker thread");
        return E_IO;
    }
    justdrv::info!("stage 8: receive worker running ({})", if attached { "interrupt and 10 ms poll" } else { "10 ms poll, no interrupt" });
    let desc: &'static WifiDesc = Box::leak(Box::new(WifiDesc {
        ctx,
        mac: r.mac,
        _pad: [0; 2],
        channels: CHANNELS.as_ptr(),
        channel_count: CHANNELS.len() as u32,
        flags: 0,
        set_key: None,
        send: c_send,
        set_channel: c_set_channel,
        set_link: c_set_link,
    }));
    let n = justdrv::wifi_register(dev.id, desc);
    if n < 0 {
        justdrv::warn!("stage 9 failed: wifi_register said {n}");
        return n;
    }
    r.radio.store(n as u32, Ordering::Relaxed);
    justdrv::info!("stage 9: Wi-Fi radio {n} registered, MAC {}, {} channels", crate::mac_text(&mac), CHANNELS.len());
    n
}
