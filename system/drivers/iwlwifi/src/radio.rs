//! Stages 8-10: the firmware set up for a station, and the running radio.
//!
//! The init commands, then one MAC context, one PHY context and one link
//! (all id 0), and the auxiliary station (id 1) with a queue that carries
//! the broadcast probe requests of the kernel's scan. The access point's
//! station (id 0) and its two queues (management, TID 15; data, TID 0) are
//! added when the kernel first sends it a frame (authentication), and
//! removed when the link goes. A worker thread, woken by the interrupt or
//! every 10 ms, hands the received frames to the kernel
//! ([`justdrv::wifi_receive`]) and reclaims the sent ones.
//!
//! The sequences follow the Linux iwlwifi driver (mvm/fw.c, mvm/mld-*.c,
//! mvm/tx.c, mvm/rxmq.c), Copyright(C) 2012-2024 Intel Corporation, used
//! under BSD-3-Clause; written again in Rust, no code copied.

use crate::trans::{Fail, Irq, Trans};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use iwl_fw::cmd::{self, Id, Link};
use iwl_fw::{rx, tx, Ucode};
use justdrv::{Event, Mutex, Status, WifiDesc, WifiLink, E_BUSY, E_INVAL, E_IO, OK};

/// The channels tuned to here: 2.4 GHz 1-13 and the 5 GHz channels
/// without radar detection rules (DFS is not written yet).
static CHANNELS: [u8; 22] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 36, 40, 44, 48, 149, 153, 157, 161, 165];

/// Capabilities beyond those `iwl_fw` names.
const CAPA_CDB: u32 = 40;
const CAPA_ULTRA_HB_CHANNELS: u32 = 48;

/// Context and station ids.
const MAC_ID: u32 = 0;
const PHY_ID: u32 = 0;
const LINK_ID: u32 = 0;
const STA_PEER: u32 = 0;
const STA_AUX: u32 = 1;
/// STATION_TYPE_AUX.
const STA_KIND_AUX: u32 = 3;
/// The auxiliary station's queue TID (IWL_MAX_TID_COUNT).
const TID_AUX: u8 = 8;
const TID_DATA: u8 = 0;
/// Index of the auxiliary queue in `Trans::data`.
const AUX_Q: usize = 0;
/// How long the firmware stays on the channel for an association (TU).
const PROTECT_TU: u32 = 900;

/// What the firmware file says the driver must do.
#[derive(Clone, Copy)]
pub(crate) struct Features {
    pub tx_ant: u8,
    pub rx_ant: u8,
    pub cdb: bool,
    pub wide_channel: bool,
    pub rlc_version: u8,
    pub soc_latency: bool,
}

impl Features {
    pub(crate) fn of(uc: &Ucode<'_>) -> Features {
        let nz = |m: u8| if m == 0 { 3 } else { m };
        Features {
            tx_ant: nz(iwl_fw::phy_tx_chains(uc.phy_config)),
            rx_ant: nz(iwl_fw::phy_rx_chains(uc.phy_config)),
            cdb: uc.has_capa(CAPA_CDB),
            wide_channel: uc.has_capa(CAPA_ULTRA_HB_CHANNELS),
            rlc_version: uc.cmd_version(5, 0x08, 0),
            soc_latency: uc.has_capa(iwl_fw::CAPA_SOC_LATENCY),
        }
    }
}

/// The access point's station while it exists.
struct Peer {
    bssid: [u8; 6],
    /// Indexes in `Trans::data`, once the firmware made the queues.
    mgmt_q: Option<usize>,
    data_q: Option<usize>,
}

pub(crate) struct State {
    t: Trans,
    peer: Option<Peer>,
    /// Whether the auxiliary queue exists (probe requests).
    aux: bool,
    rx_frames: u32,
    rx_other: u32,
    tx_frames: u32,
    tx_failed: u32,
    rssi: i8,
}

pub(crate) struct Radio {
    state: Mutex<State>,
    irq: Irq,
    wake: Event,
    mac: [u8; 6],
    feats: Features,
    radio: AtomicU32,
    channel: AtomicU8,
}

fn send(t: &mut Trans, id: Id, payload: &[u8]) -> Result<Vec<u8>, Fail> {
    t.send_cmd(id.0, id.1, id.2, payload)
}

/// Logs a failed command; true if it went through.
fn ok(what: &str, r: Result<Vec<u8>, Fail>) -> bool {
    match r {
        Ok(_) => true,
        Err(Fail(w, v)) => {
            justdrv::warn!("{what}: {w} ({v:#010x})");
            false
        }
    }
}

/// The LMAC a channel's PHY context runs on: the second one serves 5 GHz
/// on cards that have two (CDB).
fn lmac(feats: &Features, ch: u8) -> u32 {
    if feats.cdb && ch > 14 { 1 } else { 0 }
}

impl State {
    fn phy(&mut self, feats: &Features, action: u32, ch: u8) -> Result<(), Fail> {
        send(&mut self.t, cmd::PHY_CONTEXT, &cmd::phy_context(PHY_ID, action, ch, lmac(feats, ch), feats.wide_channel))?;
        if feats.rlc_version >= 2 {
            send(&mut self.t, cmd::RLC_CONFIG, &cmd::rlc_config(PHY_ID, feats.rx_ant))?;
        }
        Ok(())
    }

    /// A queue for `tid` of the stations in `sta_mask`: memory, then the
    /// firmware's number for it.
    fn queue(&mut self, sta_mask: u32, tid: u8) -> Result<usize, Fail> {
        let q = self.t.alloc_queue().ok_or(Fail("DMA memory for a queue", tid as u32))?;
        let r = send(&mut self.t, cmd::SCD_QUEUE_CONFIG, &cmd::queue_add(sta_mask, tid, q.size(), q.bc_phys(), q.tfds_phys()))?;
        let id = cmd::queue_add_response(&r).ok_or(Fail("SCD_QUEUE_CONFIG response too short", r.len() as u32))?;
        let wp = if r.len() >= 6 { u16::from_le_bytes([r[4], r[5]]) } else { 0 };
        Ok(self.t.add_queue(q, id, wp))
    }

    /// The access point's station, its queues and the time on its channel
    /// for the authentication and association.
    fn add_peer(&mut self, feats: &Features, bssid: [u8; 6], ch: u8) -> Result<(), Fail> {
        let l = Link { id: LINK_ID, mac: MAC_ID, phy: PHY_ID, addr: &bssid, active: true, channel: ch, beacon_int: 100 };
        let mask = cmd::LINK_MODIFY_RATES | cmd::LINK_MODIFY_PROTECT | cmd::LINK_MODIFY_QOS | cmd::LINK_MODIFY_BEACON;
        send(&mut self.t, cmd::LINK_CONFIG, &cmd::link_config(&l, cmd::MODIFY, mask))?;
        let _ = feats;
        send(&mut self.t, cmd::STA_CONFIG, &cmd::sta_config(STA_PEER, LINK_ID, &bssid, cmd::STA_PEER))?;
        // Noted a step at a time: what exists goes again if a later one fails.
        self.peer = Some(Peer { bssid, mgmt_q: None, data_q: None });
        let mgmt_q = self.queue(1 << STA_PEER, cmd::TID_MGMT)?;
        self.peer = Some(Peer { bssid, mgmt_q: Some(mgmt_q), data_q: None });
        let data_q = self.queue(1 << STA_PEER, TID_DATA)?;
        self.peer = Some(Peer { bssid, mgmt_q: Some(mgmt_q), data_q: Some(data_q) });
        if let Err(Fail(w, v)) = send(&mut self.t, cmd::SESSION_PROTECTION, &cmd::session_protection(LINK_ID, cmd::ADD, PROTECT_TU)) {
            justdrv::warn!("session protection: {w} ({v:#010x})");
        }
        justdrv::info!("peer {}: station {STA_PEER}, queues {} and {}", crate::mac_text(&bssid), self.t.data[mgmt_q].id, self.t.data[data_q].id);
        Ok(())
    }

    fn remove_peer(&mut self, mac: &[u8; 6]) {
        let Some(p) = self.peer.take() else { return };
        for (q, tid) in [(p.mgmt_q, cmd::TID_MGMT), (p.data_q, TID_DATA)] {
            if q.is_some() {
                ok("queue removal", send(&mut self.t, cmd::SCD_QUEUE_CONFIG, &cmd::queue_remove(1 << STA_PEER, tid)));
            }
        }
        ok("STA_REMOVE", send(&mut self.t, cmd::STA_REMOVE, &cmd::sta_remove(STA_PEER)));
        ok("MAC_CONFIG", send(&mut self.t, cmd::MAC_CONFIG, &cmd::mac_config(MAC_ID, cmd::MODIFY, mac, false, 0)));
        self.t.drop_queues(AUX_Q + self.aux as usize);
    }
}

/// Stage 8: the init commands.
fn init(t: &mut Trans, f: &Features) -> Result<(), Fail> {
    send(t, cmd::INIT_EXTENDED_CFG, &cmd::init_extended_cfg())?;
    send(t, cmd::NVM_ACCESS_COMPLETE, &cmd::nvm_access_complete())?;
    if t.wait_for(rx::INIT_COMPLETE, 2000).is_none() {
        return Err(Fail("INIT_COMPLETE", 0));
    }
    send(t, cmd::TX_ANT_CONFIG, &cmd::tx_ant(f.tx_ant))?;
    send(t, cmd::BT_CONFIG, &cmd::bt_config())?;
    if f.soc_latency {
        let c = t.cfg;
        send(t, cmd::SOC_CONFIG, &cmd::soc_config(&c))?;
    }
    send(t, cmd::DQA_ENABLE, &cmd::dqa_enable())?;
    send(t, cmd::POWER_TABLE, &cmd::power_cam())?;
    match send(t, cmd::MCC_UPDATE, &cmd::mcc_get_current()) {
        Ok(r) => match cmd::mcc_response(&r) {
            Some((status, cc)) => {
                justdrv::info!("stage 8: regulatory domain {}{} (status {status})", cc[0] as char, cc[1] as char)
            }
            None => justdrv::info!("stage 8: regulatory domain not said"),
        },
        Err(Fail(w, v)) => justdrv::warn!("stage 8: MCC_UPDATE: {w} ({v:#010x}); going on"),
    }
    Ok(())
}

/// Stage 9: the contexts and the auxiliary station.
fn contexts(st: &mut State, mac: &[u8; 6], f: &Features) -> Result<(), Fail> {
    send(&mut st.t, cmd::MAC_CONFIG, &cmd::mac_config(MAC_ID, cmd::ADD, mac, false, 0))?;
    st.phy(f, cmd::ADD, 1)?;
    let zero = [0u8; 6];
    let l = Link { id: LINK_ID, mac: MAC_ID, phy: PHY_ID, addr: &zero, active: false, channel: 1, beacon_int: 100 };
    send(&mut st.t, cmd::LINK_CONFIG, &cmd::link_config(&l, cmd::ADD, 0))?;
    let l = Link { active: true, ..l };
    send(&mut st.t, cmd::LINK_CONFIG, &cmd::link_config(&l, cmd::MODIFY, cmd::LINK_MODIFY_ACTIVE))?;
    match send(&mut st.t, cmd::STA_CONFIG, &cmd::sta_config(STA_AUX, LINK_ID, &zero, STA_KIND_AUX)).and_then(|_| st.queue(1 << STA_AUX, TID_AUX)) {
        Ok(q) => {
            st.aux = q == AUX_Q;
            justdrv::info!("stage 9: auxiliary station {STA_AUX}, queue {} (probe requests)", st.t.data[q].id);
        }
        Err(Fail(w, v)) => justdrv::warn!("stage 9: no auxiliary station ({w}, {v:#010x}): scanning will only listen"),
    }
    Ok(())
}

impl Radio {
    /// Empties the receive ring once.
    fn service(&self) {
        let radio = self.radio.load(Ordering::Relaxed);
        let ch = self.channel.load(Ordering::Relaxed);
        let mut frames = Vec::new();
        {
            let mut st = self.state.lock();
            let ax = st.t.ax210();
            st.t.rx_poll();
            while let Some(p) = st.t.next() {
                match p.id() {
                    rx::RX_MPDU => {
                        if let Some(f) = rx::mpdu(&p.data, ax) {
                            st.rx_frames += 1;
                            st.rssi = f.rssi;
                            frames.push(f);
                        }
                    }
                    rx::TX_RESPONSE => {
                        if let Some((good, queue, ssn)) = rx::tx_response(&p.data) {
                            if !good {
                                st.tx_failed += 1;
                            }
                            st.t.reclaim(queue, ssn);
                        }
                    }
                    rx::FW_ERROR => {
                        st.t.fw_errors += 1;
                        let code = p.data.get(..4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).unwrap_or(0);
                        justdrv::warn!("firmware error {code:#010x}");
                    }
                    id => {
                        st.rx_other += 1;
                        if st.rx_other <= 16 || st.rx_other.is_multiple_of(256) {
                            justdrv::info!("notification #{}: group {:#x} command {:#04x} ({} bytes)", st.rx_other, id.0, id.1, p.data.len());
                        }
                    }
                }
            }
        }
        if radio != u32::MAX {
            for f in frames {
                // The card says on which channel it heard the frame.
                let c = if f.channel != 0 { f.channel } else { ch };
                justdrv::wifi_receive(radio, &f.data, c, f.rssi);
            }
        }
    }

    fn send(&self, frame: &[u8]) -> Status {
        if frame.len() < 24 || frame.len() > 2304 {
            return E_INVAL;
        }
        let ch = self.channel.load(Ordering::Relaxed);
        let ftype = (frame[0] >> 2) & 3;
        let mut addr1 = [0u8; 6];
        addr1.copy_from_slice(&frame[4..10]);
        let group = addr1[0] & 1 != 0;
        let ant = tx::first_antenna(self.feats.tx_ant);
        let mut st = self.state.lock();
        if st.t.dead {
            return E_IO;
        }
        let q = if ftype == 2 {
            match st.peer.as_ref().and_then(|p| p.data_q) {
                Some(q) => q,
                None => return E_BUSY,
            }
        } else if group {
            if !st.aux {
                return E_BUSY;
            }
            AUX_Q
        } else {
            // The first frame to an access point (authentication): its
            // station and queues first.
            let same = st.peer.as_ref().is_some_and(|p| p.bssid == addr1);
            if !same {
                st.remove_peer(&self.mac);
                if let Err(Fail(w, v)) = st.add_peer(&self.feats, addr1, ch) {
                    justdrv::warn!("peer {}: {w} ({v:#010x})", crate::mac_text(&addr1));
                    st.remove_peer(&self.mac);
                    return E_IO;
                }
            }
            st.peer.as_ref().and_then(|p| p.mgmt_q).unwrap_or(AUX_Q)
        };
        let rate = if ftype == 2 {
            tx::rate_ofdm(2, ant)
        } else if ch > 14 {
            tx::rate_ofdm(0, ant)
        } else {
            tx::rate_cck(0, ant)
        };
        match st.t.tx(q, frame, rate, tx::FLAG_CMD_RATE | tx::FLAG_ENCRYPT_DIS) {
            Ok(()) => {
                st.tx_frames += 1;
                OK
            }
            Err("queue full") => E_BUSY,
            Err(e) => {
                justdrv::warn!("send: {e}");
                E_INVAL
            }
        }
    }

    fn tune(&self, ch: u8) -> Status {
        if !CHANNELS.contains(&ch) {
            return E_INVAL;
        }
        if self.channel.load(Ordering::Relaxed) == ch {
            return OK;
        }
        let mut st = self.state.lock();
        match st.phy(&self.feats, cmd::MODIFY, ch) {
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
            st.remove_peer(&self.mac);
            justdrv::info!("link: left");
            return OK;
        };
        let s = self.tune(l.channel);
        if s != OK {
            return s;
        }
        let ch = l.channel;
        let mut st = self.state.lock();
        if !st.peer.as_ref().is_some_and(|p| p.bssid == l.bssid) {
            st.remove_peer(&self.mac);
            if let Err(Fail(w, v)) = st.add_peer(&self.feats, l.bssid, ch) {
                justdrv::warn!("link: {w} ({v:#010x})");
                st.remove_peer(&self.mac);
                return E_IO;
            }
        }
        let t = &mut st.t;
        let mac_ok = ok("MAC_CONFIG (associated)", send(t, cmd::MAC_CONFIG, &cmd::mac_config(MAC_ID, cmd::MODIFY, &self.mac, true, l.aid)));
        let ln = Link { id: LINK_ID, mac: MAC_ID, phy: PHY_ID, addr: &l.bssid, active: true, channel: ch, beacon_int: 100 };
        let mask = cmd::LINK_MODIFY_RATES | cmd::LINK_MODIFY_PROTECT | cmd::LINK_MODIFY_QOS | cmd::LINK_MODIFY_BEACON;
        let link_ok = ok("LINK_CONFIG (associated)", send(t, cmd::LINK_CONFIG, &cmd::link_config(&ln, cmd::MODIFY, mask)));
        justdrv::info!("link: joined {} on channel {ch}, AID {}, firmware told: {}", crate::mac_text(&l.bssid), l.aid, mac_ok && link_ok);
        if mac_ok && link_ok {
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
    r.irq.irq_mask();
    r.wake.signal();
}

unsafe extern "C" fn c_worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    let mut last_log = justdrv::time_ms();
    loop {
        r.wake.wait(10);
        let causes = r.irq.irq_ack();
        if causes != 0 && r.irq.fatal(causes) {
            let mut st = r.state.lock();
            if !st.t.dead {
                st.t.dead = true;
                justdrv::warn!("interrupt causes {causes:#010x}: the firmware or the card failed; the radio is off until the computer restarts");
            }
        }
        r.service();
        r.irq.irq_unmask();
        let now = justdrv::time_ms();
        if now - last_log >= 60_000 {
            last_log = now;
            let st = r.state.lock();
            justdrv::info!(
                "radio: {} frames received, {} sent ({} reported failed), {} other notifications, {} firmware errors, \
                 last signal {} dBm, channel {}",
                st.rx_frames,
                st.tx_frames,
                st.tx_failed,
                st.rx_other,
                st.t.fw_errors,
                st.rssi,
                r.channel.load(Ordering::Relaxed)
            );
        }
    }
}

/// Stages 8-10. Returns the radio number.
pub(crate) fn start(dev: &justdrv::DeviceInfo, mut t: Trans, mac: [u8; 6], feats: Features) -> Status {
    if let Err(Fail(w, v)) = init(&mut t, &feats) {
        justdrv::warn!("stage 8 failed: {w} ({v:#010x})");
        return E_IO;
    }
    justdrv::info!("stage 8: firmware initialised (antennas {:#x})", feats.tx_ant);
    let mut st = State { t, peer: None, aux: false, rx_frames: 0, rx_other: 0, tx_frames: 0, tx_failed: 0, rssi: -100 };
    if let Err(Fail(w, v)) = contexts(&mut st, &mac, &feats) {
        justdrv::warn!("stage 9 failed: {w} ({v:#010x})");
        return E_IO;
    }
    justdrv::info!("stage 9: MAC, PHY and link contexts on channel 1");

    let irq = st.t.irq();
    let r: &'static Radio = Box::leak(Box::new(Radio {
        state: Mutex::new(st),
        irq,
        wake: Event::new(),
        mac,
        feats,
        radio: AtomicU32::new(u32::MAX),
        channel: AtomicU8::new(1),
    }));
    let ctx = r as *const Radio as *mut c_void;
    let irq = justdrv::irq_attach_any(dev, c_irq, ctx);
    r.irq.enable_interrupts();
    if justdrv::spawn("iwlwifi", c_worker, ctx) < 0 {
        justdrv::warn!("stage 10 failed: no worker thread");
        return E_IO;
    }
    justdrv::info!("stage 10: receive worker running ({})", if irq { "interrupt and 10 ms poll" } else { "10 ms poll, no interrupt" });
    let desc: &'static WifiDesc = Box::leak(Box::new(WifiDesc {
        ctx,
        mac,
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
        justdrv::warn!("stage 10 failed: wifi_register said {n}");
        return n;
    }
    r.radio.store(n as u32, Ordering::Relaxed);
    justdrv::info!("stage 10: Wi-Fi radio {n} registered, MAC {}, {} channels", crate::mac_text(&mac), CHANNELS.len());
    n
}
