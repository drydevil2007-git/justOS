//! Stages 7-9: the firmware set up for a station, and the running radio.
//!
//! The MAC turned on, the channels said, the receive path set, the radio
//! (and its LED) on, the device (our MAC address) told to the firmware,
//! the receive filter open to every network. The access point's BSS and
//! station records are given when the kernel first sends it a frame
//! (authentication), marked associated on the link, removed when the link
//! goes. A worker thread, woken by the interrupt or every 10 ms, hands the
//! received frames to the kernel ([`justdrv::wifi_receive`]) and takes
//! back the sent ones. On a USB dongle there is no interrupt: the worker
//! reads the bulk IN endpoints every 10 ms.
//!
//! The MT7925 has no command to switch channels: the radio is asked for a
//! channel for a while (remain on channel, renewed by the worker before it
//! runs out) until the link, when the BSS's own channel holds it.
//!
//! The sequences follow the Linux mt76 driver (mt7921/main.c, mt7921/mcu.c,
//! mt7925/main.c, mt7925/mcu.c, mt76_connac_mcu.c), Copyright (C) 2020-2024
//! MediaTek Inc., ISC licence; written again in Rust, no code copied.

use crate::dev::{Dev, Fail};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use justdrv::{Event, Mmio, Mutex, Status, WifiDesc, WifiLink, E_BUSY, E_INVAL, E_IO, OK};
use mt76_fw::{self as fw, c3, cmd, reg, Packet};

/// 2.4 GHz 1-13 and the 5 GHz channels without radar detection rules.
static CHANNELS: [u8; 22] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 36, 40, 44, 48, 149, 153, 157, 161, 165];

const LED_CTRL_ENABLE: u8 = 1;
const LED_RADIO_ON: u8 = 2;

/// How long the MT7925 is asked to stay on a channel, and how long before
/// the end the worker asks again.
const ROC_MS: u32 = 4000;
const ROC_RENEW_MS: u64 = 400;

pub(crate) struct State {
    d: Dev,
    mac: [u8; 6],
    peer: Option<[u8; 6]>,
    rx_frames: u32,
    tx_frames: u32,
    tx_done: u32,
    rx_other: u32,
    rssi: i8,
    /// MT7925: the last channel request, when it runs out (0: none), and
    /// whether the link holds the channel instead.
    roc_token: u8,
    roc_until: u64,
    linked: bool,
}

/// The interrupt enable (and, on the MT7925, disable) register, reached
/// without the lock.
struct Irq {
    bar: Mmio,
    ena: usize,
    dis: Option<usize>,
}

pub(crate) struct Radio {
    state: Mutex<State>,
    irq: Option<Irq>,
    wake: Event,
    mac: [u8; 6],
    radio: AtomicU32,
    channel: AtomicU8,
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

impl State {
    fn tune(&mut self, ch: u8) -> Result<(), Fail> {
        if self.d.c3() {
            if self.linked {
                return Err(Fail("the link holds the channel", ch as u32));
            }
            return self.roc(ch);
        }
        self.d.mcu(cmd::CHANNEL_SWITCH, &fw::chan_info(ch, false), true).map(|_| ())
    }

    /// MT7925: gives the last channel request back.
    fn roc_abort(&mut self) {
        if self.roc_until != 0 {
            self.roc_until = 0;
            ok("ROC abort", self.d.mcu(c3::ROC, &c3::roc_abort(self.roc_token), false));
        }
    }

    /// MT7925: asks for channel `ch` and waits for the grant.
    fn roc(&mut self, ch: u8) -> Result<(), Fail> {
        self.roc_abort();
        self.roc_token = self.roc_token.wrapping_add(1);
        let token = self.roc_token;
        self.d.grants.clear();
        self.d.mcu(c3::ROC, &c3::roc_acquire(ch, token, c3::ROC_LISTEN, ROC_MS), false)?;
        let end = justdrv::time_ms() + 500;
        loop {
            let (events, other) = self.d.poll_rx();
            self.d.pending.extend(other);
            for e in events {
                self.d.stray_event(e);
            }
            let granted = self.d.grants.drain(..).filter_map(|g| c3::roc_grant(&g)).any(|(t, _, _)| t == token);
            if granted {
                self.roc_until = justdrv::time_ms() + ROC_MS as u64;
                return Ok(());
            }
            if justdrv::time_ms() > end {
                // The firmware may still grant it; tried again by the worker.
                self.roc_until = justdrv::time_ms() + ROC_RENEW_MS + 100;
                return Err(Fail("no channel grant", ch as u32));
            }
            justdrv::sleep_ms(1);
        }
    }

    /// The access point's BSS and station.
    fn add_peer(&mut self, bssid: [u8; 6], ch: u8) -> Result<(), Fail> {
        if self.d.c3() {
            self.d.mcu(cmd::BSS_INFO_UPDATE, &c3::bss_info(&self.mac, &bssid, ch, false), true)?;
            self.d.mcu(cmd::STA_REC_UPDATE, &c3::sta_rec(Some(&bssid), ch, 0, true, fw::STA_NONE), true)?;
            self.peer = Some(bssid);
            justdrv::info!("peer {}: station {}", crate::mac_text(&bssid), fw::WCID_PEER);
            return Ok(());
        }
        self.d.mcu(cmd::BSS_INFO_UPDATE, &fw::bss_basic(&bssid, ch, false), true)?;
        ok("BSS RLM", self.d.mcu(cmd::BSS_INFO_UPDATE, &fw::bss_rlm(ch), true));
        self.d.mcu(cmd::STA_REC_UPDATE, &fw::sta_rec(Some(&bssid), &bssid, ch, 0, true, fw::STA_NONE, true), true)?;
        self.peer = Some(bssid);
        justdrv::info!("peer {}: station {}", crate::mac_text(&bssid), fw::WCID_PEER);
        Ok(())
    }

    fn remove_peer(&mut self, ch: u8) {
        let Some(bssid) = self.peer.take() else { return };
        if self.d.c3() {
            ok("STA_REC (remove)", self.d.mcu(cmd::STA_REC_UPDATE, &c3::sta_rec(Some(&bssid), ch, 0, false, fw::STA_NONE), true));
            ok("BSS_INFO (disconnected)", self.d.mcu(cmd::BSS_INFO_UPDATE, &c3::bss_info(&self.mac, &bssid, ch, false), true));
            if self.linked {
                self.linked = false;
                if let Err(Fail(w, v)) = self.roc(ch) {
                    justdrv::warn!("channel {ch}: {w} ({v:#010x})");
                }
            }
            return;
        }
        ok("STA_REC (remove)", self.d.mcu(cmd::STA_REC_UPDATE, &fw::sta_rec(Some(&bssid), &bssid, ch, 0, false, fw::STA_NONE, false), true));
        ok("BSS_INFO (disconnected)", self.d.mcu(cmd::BSS_INFO_UPDATE, &fw::bss_basic(&bssid, ch, false), true));
    }
}

/// Stage 7 on the MT7925: the channels, the RTS threshold, our device and
/// its BSS, the receive filter (the radio is asked for channel 1 after).
fn init_7925(d: &mut Dev, mac: &[u8; 6]) -> Result<(), Fail> {
    d.mcu(c3::SET_DOMAIN_INFO, &c3::chan_domain(&CHANNELS), false)?;
    d.mcu(c3::BAND_CONFIG, &c3::rts_thresh(), true)?;
    d.mcu(cmd::DEV_INFO_UPDATE, &c3::dev_info(mac, true), true)?;
    d.mcu(cmd::BSS_INFO_UPDATE, &c3::bss_add_dev(true), true)?;
    d.mcu(c3::BAND_CONFIG, &c3::rx_filter(), true)?;
    Ok(())
}

/// Stage 7: the MAC, the channels, the radio on, our device.
fn init(d: &mut Dev, mac: &[u8; 6]) -> Result<(), Fail> {
    if d.c3() {
        return init_7925(d, mac);
    }
    d.mcu(cmd::MAC_INIT_CTRL, &[1, 0, 0, 0], true)?;
    d.mcu(cmd::SET_CHAN_DOMAIN, &fw::chan_domain(&CHANNELS), false)?;
    d.mcu(cmd::SET_RX_PATH, &fw::chan_info(1, true), true)?;
    d.mcu(cmd::RADIO_ON_OFF_CTRL, &[LED_CTRL_ENABLE, 0, 0, 0], false)?;
    d.mcu(cmd::RADIO_ON_OFF_CTRL, &[LED_RADIO_ON, 0, 0, 0], false)?;
    d.mcu(cmd::DEV_INFO_UPDATE, &fw::dev_info(mac, true), true)?;
    d.mcu(cmd::SET_RX_FILTER, &fw::rx_filter(), false)?;
    d.mcu(cmd::CHANNEL_SWITCH, &fw::chan_info(1, false), true)?;
    Ok(())
}

impl Radio {
    /// Empties the receive rings once.
    fn service(&self) {
        let radio = self.radio.load(Ordering::Relaxed);
        let ch = self.channel.load(Ordering::Relaxed);
        let mut out: Vec<(Vec<u8>, u8, i8)> = Vec::new();
        {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            let (events, mut other) = st.d.poll_rx();
            other.append(&mut st.d.pending);
            for e in events {
                st.d.stray_event(e);
            }
            let is_c3 = st.d.c3();
            for p in other {
                match fw::packet_kind(&p) {
                    Packet::Frame => {
                        let f = if is_c3 { c3::rx_frame(&p) } else { fw::rx_frame(&p) };
                        if let Some(f) = f {
                            st.rx_frames += 1;
                            st.rssi = f.rssi;
                            out.push((f.data.to_vec(), f.channel, f.rssi));
                        }
                    }
                    Packet::TxFree => {
                        let tokens = if is_c3 { c3::tx_free(&p) } else { fw::tx_free(&p) };
                        st.tx_done += st.d.tx_done(&tokens) as u32;
                    }
                    _ => st.rx_other += 1,
                }
            }
        }
        if radio != u32::MAX {
            for (data, c, rssi) in out {
                let c = if c != 0 { c } else { ch };
                justdrv::wifi_receive(radio, &data, c, rssi);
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
        let mut st = self.state.lock();
        let wcid = if ftype == 2 {
            if st.peer.is_none() {
                return E_BUSY;
            }
            fw::WCID_PEER
        } else if group {
            fw::WCID_VIF
        } else {
            // The first frame to an access point (authentication): its BSS
            // and station first.
            if st.peer != Some(addr1) {
                st.remove_peer(ch);
                if let Err(Fail(w, v)) = st.add_peer(addr1, ch) {
                    justdrv::warn!("peer {}: {w} ({v:#010x})", crate::mac_text(&addr1));
                    st.remove_peer(ch);
                    return E_IO;
                }
            }
            fw::WCID_PEER
        };
        let rate = if st.d.c3() {
            // Unicast data at the firmware's rate, the rest at the lowest
            // basic rate.
            if ftype == 2 && !group { None } else { Some(c3::basic_rate_idx(ch) as u16) }
        } else if ftype == 2 {
            Some(fw::RATE_OFDM_24M)
        } else if ch > 14 {
            Some(fw::RATE_OFDM_6M)
        } else {
            Some(fw::RATE_CCK_1M)
        };
        match st.d.tx(frame, wcid, rate) {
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
        let mut st = self.state.lock();
        if self.channel.load(Ordering::Relaxed) == ch && (!st.d.c3() || st.linked || st.roc_until != 0) {
            return OK;
        }
        match st.tune(ch) {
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
        let ch = self.channel.load(Ordering::Relaxed);
        let Some(l) = link else {
            let mut st = self.state.lock();
            st.remove_peer(ch);
            justdrv::info!("link: left");
            return OK;
        };
        let s = self.tune(l.channel);
        if s != OK {
            return s;
        }
        let ch = l.channel;
        let mut st = self.state.lock();
        if st.peer != Some(l.bssid) {
            st.remove_peer(ch);
            if let Err(Fail(w, v)) = st.add_peer(l.bssid, ch) {
                justdrv::warn!("link: {w} ({v:#010x})");
                return E_IO;
            }
        }
        let b = l.bssid;
        if st.d.c3() {
            let mac = st.mac;
            let bss_ok = ok("BSS_INFO (connected)", st.d.mcu(cmd::BSS_INFO_UPDATE, &c3::bss_info(&mac, &b, ch, true), true));
            let sta_ok = ok("STA_REC (associated)", st.d.mcu(cmd::STA_REC_UPDATE, &c3::sta_rec(Some(&b), ch, l.aid, true, fw::STA_ASSOC), true));
            ok("STA_REC (own)", st.d.mcu(cmd::STA_REC_UPDATE, &c3::sta_rec(None, ch, l.aid, true, fw::STA_ASSOC), true));
            if bss_ok {
                // The BSS's channel holds the radio now.
                st.linked = true;
                st.roc_abort();
            }
            justdrv::info!("link: joined {} on channel {ch}, AID {}, firmware told: {}", crate::mac_text(&b), l.aid, bss_ok && sta_ok);
            return if bss_ok && sta_ok { OK } else { E_IO };
        }
        let bss_ok = ok("BSS_INFO (connected)", st.d.mcu(cmd::BSS_INFO_UPDATE, &fw::bss_basic(&b, ch, true), true));
        let sta_ok = ok(
            "STA_REC (associated)",
            st.d.mcu(cmd::STA_REC_UPDATE, &fw::sta_rec(Some(&b), &b, ch, l.aid, true, fw::STA_ASSOC, false), true),
        );
        ok("STA_REC (own, associated)", st.d.mcu(cmd::STA_REC_UPDATE, &fw::sta_rec(None, &b, ch, l.aid, true, fw::STA_ASSOC, false), true));
        justdrv::info!("link: joined {} on channel {ch}, AID {}, firmware told: {}", crate::mac_text(&b), l.aid, bss_ok && sta_ok);
        if bss_ok && sta_ok {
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
    if let Some(i) = &r.irq {
        i.bar.write32(i.ena, 0);
        if let Some(dis) = i.dis {
            i.bar.write32(dis, reg::INT_ALL_7925);
        }
    }
    r.wake.signal();
}

unsafe extern "C" fn c_worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    let mut last_log = justdrv::time_ms();
    loop {
        r.wake.wait(10);
        {
            let mut st = r.state.lock();
            st.d.irq_ack();
        }
        r.service();
        r.state.lock().d.irq_enable();
        let now = justdrv::time_ms();
        {
            // MT7925: the channel asked again before the request runs out.
            let mut st = r.state.lock();
            if st.d.c3() && !st.linked && st.roc_until != 0 && now + ROC_RENEW_MS >= st.roc_until {
                let ch = r.channel.load(Ordering::Relaxed);
                if let Err(Fail(w, v)) = st.roc(ch) {
                    justdrv::warn!("channel {ch}: {w} ({v:#010x})");
                }
            }
        }
        if now - last_log >= 60_000 {
            last_log = now;
            let st = r.state.lock();
            justdrv::info!(
                "radio: {} frames received, {} sent ({} reported done), {} other packets, {} unexpected events, \
                 last signal {} dBm, channel {}",
                st.rx_frames,
                st.tx_frames,
                st.tx_done,
                st.rx_other,
                st.d.unsolicited,
                st.rssi,
                r.channel.load(Ordering::Relaxed)
            );
        }
    }
}

/// Stages 7-9. Returns the radio number.
pub(crate) fn start(dev: &justdrv::DeviceInfo, mut d: Dev, mac: [u8; 6]) -> Status {
    if let Err(Fail(w, v)) = init(&mut d, &mac) {
        justdrv::warn!("stage 7 failed: {w} ({v:#010x})");
        return E_IO;
    }
    let is_c3 = d.c3();
    let usb = d.is_usb();
    let irq = match (d.r.mmio(), d.r.offset(crate::dev::int_ena(is_c3))) {
        (Some(bar), Some(ena)) => Some(Irq { bar, ena, dis: if is_c3 { d.r.offset(reg::HOST_INT_DIS_7925) } else { None } }),
        _ => None,
    };
    let mut st =
        State { d, mac, peer: None, rx_frames: 0, tx_frames: 0, tx_done: 0, rx_other: 0, rssi: -100, roc_token: 0, roc_until: 0, linked: false };
    if is_c3 {
        if let Err(Fail(w, v)) = st.roc(1) {
            justdrv::warn!("stage 7: channel 1: {w} ({v:#010x}), asked again later");
        }
    }
    justdrv::info!("stage 7: MAC on, radio on, channel 1");
    let r: &'static Radio = Box::leak(Box::new(Radio {
        state: Mutex::new(st),
        irq,
        wake: Event::new(),
        mac,
        radio: AtomicU32::new(u32::MAX),
        channel: AtomicU8::new(1),
    }));
    let ctx = r as *const Radio as *mut c_void;
    let attached = !usb && justdrv::irq_attach_any(dev, c_irq, ctx);
    r.state.lock().d.irq_enable();
    if justdrv::spawn("mt7921e", c_worker, ctx) < 0 {
        justdrv::warn!("stage 8 failed: no worker thread");
        return E_IO;
    }
    let how = if usb {
        "bulk IN endpoints read every 10 ms"
    } else if attached {
        "interrupt and 10 ms poll"
    } else {
        "10 ms poll, no interrupt"
    };
    justdrv::info!("stage 8: receive worker running ({how})");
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
