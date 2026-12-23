//! The radio as justOS's Wi-Fi station sees it. The station thinks in
//! 802.11 frames; this firmware scans, joins and encrypts by itself. So
//! what the station sends becomes commands, and what the firmware reports
//! becomes the frames the station waits for.

use crate::pcie::Fail;
use crate::rings::Rings;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use brcm_fw::cmd;
use brcm_fw::conv::{self, Tx, Writer};
use brcm_fw::le32;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};
use justdrv::{time_ms, DeviceInfo, Mutex, Status, WifiDesc, WifiKey, WifiLink, E_INVAL, E_IO, OK};

static CHANNELS: [u8; 22] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 36, 40, 44, 48, 149, 153, 157, 161, 165];

/// How long a scan of one channel may take before it is given up.
const SCAN_LIMIT: u64 = 1500;
/// How long the station waits for its frame that names the network: the
/// scan of the channel asks for that one too.
const SCAN_DELAY: u64 = 5;
const JOIN_LIMIT: u64 = 5000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    Down,
    Joining { bssid: [u8; 6], until: u64 },
    Up([u8; 6]),
}

struct State {
    r: Rings,
    w: Writer,
    ac: bool,
    scan_v2: bool,
    /// Channels to scan, and when each was asked.
    queue: Vec<(u8, u64)>,
    scanning: Option<(u8, u64)>,
    sync: u16,
    /// The hidden network looked for, and until when.
    name: Option<(Vec<u8>, u64)>,
    link: Link,
    /// Frames for the station, with channel and signal.
    out: Vec<(Vec<u8>, u8, i8)>,
    channel: u8,
    rssi: i8,
    /// The channel of the networks seen.
    seen: Vec<([u8; 6], u8, i8)>,
    received: u64,
    told: bool,
}

fn told(what: &str, r: Result<(), Fail>) -> bool {
    if let Err(Fail(w, v)) = &r {
        justdrv::warn!("radio: {what}: {w} ({v:#x})");
    }
    r.is_ok()
}

impl State {
    fn tell(&mut self, f: Vec<u8>) {
        self.out.push((f, self.channel, self.rssi));
    }

    // ------------------------------------------------------------------------
    // Scanning

    fn scan_step(&mut self) {
        let now = time_ms();
        if let Some((ch, since)) = self.scanning {
            if now - since < SCAN_LIMIT {
                return;
            }
            justdrv::warn!("radio: the scan of channel {ch} never ended");
            self.scanning = None;
        }
        if matches!(self.link, Link::Joining { .. }) {
            return;
        }
        match self.queue.first() {
            Some(&(ch, asked)) if now >= asked + SCAN_DELAY => {
                self.queue.remove(0);
                self.sync = self.sync.wrapping_add(1);
                let name = self.name.as_ref().filter(|(_, until)| now < *until).map(|(n, _)| &n[..]);
                let p = cmd::escan(ch, self.ac, name, self.sync, self.scan_v2);
                match self.r.set_var("escan", &p) {
                    Ok(()) => self.scanning = Some((ch, now)),
                    // A channel this country does not allow, usually.
                    Err(Fail(w, v)) => justdrv::info!("radio: channel {ch} not scanned: {w} ({v:#x})"),
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------------
    // Joining and leaving

    fn join(&mut self, bssid: [u8; 6], ssid: &[u8], rsn: Option<&[u8]>) -> Result<(), Fail> {
        self.queue.clear();
        self.scanning = None; // joining ends it
        let sec = match rsn {
            Some(e) => cmd::security(e).ok_or(Fail("a kind of security the firmware does not know", 0))?,
            None => cmd::Security::default(),
        };
        let &(_, ch, rssi) = self.seen.iter().find(|s| s.0 == bssid).ok_or(Fail("an access point never seen", 0))?;
        (self.channel, self.rssi) = (ch, rssi);
        self.r.set_var("wpaie", rsn.unwrap_or(&[]))?;
        self.r.set_var32("wpa_auth", sec.auth)?;
        self.r.set_var32("auth", 0)?;
        self.r.set_var32("wsec", sec.ciphers)?;
        self.link = Link::Joining { bssid, until: time_ms() + JOIN_LIMIT };
        let spec = cmd::chanspec(ch, self.ac);
        if self.r.set_var("join", &cmd::join(ssid, &bssid, spec)).is_err() {
            self.r.ioctl(cmd::SET_SSID, &cmd::join_old(ssid, &bssid, spec), 0)?;
        }
        Ok(())
    }

    fn joined(&mut self, ok: bool) {
        let Link::Joining { bssid, .. } = self.link else { return };
        self.link = if ok { Link::Up(bssid) } else { Link::Down };
        let f = self.w.assoc(&bssid, if ok { 0 } else { 1 });
        self.tell(f);
        justdrv::info!("link: {} {}", if ok { "joined" } else { "could not join" }, crate::mac_text(&bssid));
    }

    fn lost(&mut self, reason: u16) {
        let Link::Up(bssid) = self.link else { return };
        self.link = Link::Down;
        self.r.close_flows();
        let f = self.w.deauth(&bssid, reason);
        self.tell(f);
        justdrv::info!("link: {} is gone (reason {reason})", crate::mac_text(&bssid));
    }

    fn leave(&mut self, bssid: [u8; 6], reason: u16) {
        if self.link == Link::Down {
            return;
        }
        self.link = Link::Down;
        let mut p = [0; 12];
        p[..2].copy_from_slice(&reason.to_le_bytes());
        p[4..10].copy_from_slice(&bssid);
        told("leaving", self.r.ioctl(cmd::DISASSOC, &p, 0).map(|_| ()));
        self.r.close_flows();
    }

    // ------------------------------------------------------------------------
    // What the firmware says

    fn event(&mut self, f: &[u8]) {
        let Some(e) = cmd::event(f) else { return };
        let ours = match self.link {
            Link::Up(b) | Link::Joining { bssid: b, .. } => b == e.addr,
            Link::Down => false,
        };
        match e.kind {
            cmd::EV_ESCAN => {
                let here = self.scanning.map_or(self.channel, |s| s.0);
                if e.status == cmd::PARTIAL {
                    for n in cmd::found(e.data) {
                        let ch = n.channel.unwrap_or(here);
                        self.seen.retain(|s| s.0 != n.bssid);
                        if self.seen.len() >= 256 {
                            self.seen.remove(0);
                        }
                        self.seen.push((n.bssid, ch, n.rssi));
                        let f = self.w.probe_response(&n);
                        self.out.push((f, ch, n.rssi));
                    }
                } else {
                    self.scanning = None;
                }
            }
            cmd::EV_SET_SSID => self.joined(e.status == 0),
            cmd::EV_LINK if e.status == cmd::NO_NETWORKS => self.joined(false),
            cmd::EV_LINK if e.flags & 1 != 0 => {}
            cmd::EV_DEAUTH | cmd::EV_DEAUTH_IND | cmd::EV_DISASSOC_IND | cmd::EV_LINK if ours => {
                // While joining, SET_SSID tells how it ends.
                self.lost(if e.reason == 0 { 1 } else { e.reason as u16 });
            }
            _ => {}
        }
    }

    fn service(&mut self) {
        self.r.poll();
        while !self.r.events.is_empty() {
            for e in core::mem::take(&mut self.r.events) {
                self.event(&e);
            }
        }
        for f in core::mem::take(&mut self.r.frames) {
            // Without a network there is nobody to have sent it; while
            // joining it may come before the event that says we are in.
            if let Link::Up(b) | Link::Joining { bssid: b, .. } = self.link {
                self.joined(true);
                if let Some(f) = self.w.data(&b, &f) {
                    self.received += 1;
                    self.tell(f);
                }
            }
        }
        if self.r.halted {
            if !self.told {
                self.told = true;
                justdrv::warn!("radio: the firmware has stopped");
                self.joined(false);
                self.lost(1);
            }
            return;
        }
        if let Link::Joining { until, bssid } = self.link {
            if time_ms() > until {
                self.leave(bssid, 3);
                self.link = Link::Joining { bssid, until };
                self.joined(false);
            }
        }
        self.scan_step();
    }

    fn send(&mut self, f: &[u8]) -> Status {
        match conv::from_station(f) {
            None => return E_INVAL,
            Some(Tx::Probe(Some(n))) => self.name = Some((n.to_vec(), time_ms() + 10_000)),
            Some(Tx::Auth(b)) => {
                let f = self.w.auth(&b, 0, 0);
                self.tell(f);
            }
            Some(Tx::AuthOther(b, alg)) => {
                let f = self.w.auth(&b, alg, 13); // not supported
                self.tell(f);
            }
            Some(Tx::Assoc { bssid, ssid, rsn }) => {
                if let Link::Up(b) = self.link {
                    self.leave(b, 8);
                }
                if self.link == Link::Down && !told("joining", self.join(bssid, ssid, rsn)) {
                    self.link = Link::Joining { bssid, until: 0 };
                    self.joined(false);
                }
            }
            Some(Tx::Leave { bssid, reason }) => self.leave(bssid, reason),
            Some(Tx::Data { eth, payload, prio }) => {
                if !matches!(self.link, Link::Up(_)) || self.r.send(&eth, payload, prio).is_err() {
                    return E_IO;
                }
            }
            Some(Tx::Probe(None) | Tx::Nothing) => {}
        }
        OK
    }

    fn key(&mut self, k: &WifiKey) -> Status {
        let Link::Up(bssid) = self.link else { return E_IO };
        let Some(key) = k.key.get(..k.len.into()) else { return E_INVAL };
        self.r.drain_eapol();
        let pair = k.pairwise != 0;
        let v = cmd::key(k.index, key, k.tkip != 0, pair.then_some(&bssid), k.rsc);
        if !told("a key", self.r.set_var("wsec_key", &v)) {
            return E_IO;
        }
        if !pair {
            // With both keys in, the firmware lets data through.
            let bit = if k.tkip != 0 { 2 } else { 4 };
            let on = self.r.get_var32("wsec").and_then(|w| self.r.set_var32("wsec", w | bit));
            told("encryption", on);
            told("opening the port", self.r.ioctl(cmd::SCB_AUTHORIZE, &bssid, 0).map(|_| ()));
        }
        OK
    }
}

/// Makes the freshly started firmware a station.
fn init(r: &mut Rings, clm: Option<&[u8]>) -> Result<([u8; 6], bool, bool), Fail> {
    let m = r.get_var("cur_etheraddr", 6)?;
    let mac: [u8; 6] = m.get(..6).and_then(|m| m.try_into().ok()).ok_or(Fail("no address", 0))?;
    if mac == [0; 6] || mac[0] & 1 != 0 {
        return Err(Fail("its address makes no sense", le32(&mac, 0)));
    }
    if let Some(blob) = clm {
        for p in cmd::clm(blob) {
            r.set_var("clmload", &p)?;
        }
        if let Ok(s @ 1..) = r.get_var32("clmload_status") {
            justdrv::warn!("the table of countries was refused ({s})");
        }
    }
    if let Ok(v) = r.get_var("ver", 256) {
        let text: String = v.iter().take_while(|c| c.is_ascii_graphic() || **c == b' ').map(|&c| c as char).collect();
        justdrv::info!("firmware: {text}");
    }
    let io = r.ioctl(cmd::GET_VERSION, &[0; 4], 4).map(|v| le32(&v, 0))?;
    let v2 = r.get_var("scan_ver", 16).is_ok();
    let _ = r.set_var32("mpc", 1);
    let _ = r.set_var("join_pref", &[4, 2, 8, 1, 1, 2, 0, 0]);
    let mut mask = r.get_var("event_msgs", 18)?;
    mask.resize(18, 0);
    for e in cmd::EVENTS {
        mask[(e / 8) as usize] |= 1 << (e % 8);
    }
    r.set_var("event_msgs", &mask)?;
    let _ = r.set_var32("txbf", 1);
    r.set(cmd::UP, 0)?;
    r.set(cmd::SET_SCAN_CHANNEL_TIME, 40)?;
    r.set(cmd::SET_SCAN_UNASSOC_TIME, 40)?;
    r.set(cmd::SET_SCAN_PASSIVE_TIME, 120)?;
    r.set(cmd::SET_PM, 0)?;
    // The station chooses the access point, not the firmware.
    let _ = r.set_var32("bcn_timeout", 4);
    told("roaming off", r.set_var32("roam_off", 1));
    r.set(cmd::SET_INFRA, 1)?;
    let _ = r.set(cmd::SET_FAKEFRAG, 1);
    Ok((mac, io == 2, v2))
}

struct Radio {
    state: Mutex<State>,
    irq: &'static crate::Irq,
    radio: AtomicU32,
}

unsafe extern "C" fn c_send(ctx: *mut c_void, frame: *const u8, len: usize) -> Status {
    if frame.is_null() {
        return E_INVAL;
    }
    // SAFETY: ctx is the leaked Radio; the kernel passes a valid buffer.
    let (r, f) = unsafe { (&*(ctx as *const Radio), core::slice::from_raw_parts(frame, len)) };
    let s = r.state.lock().send(f);
    r.irq.wake.signal();
    s
}

unsafe extern "C" fn c_set_channel(ctx: *mut c_void, ch: u32) -> Status {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    if !CHANNELS.iter().any(|&c| u32::from(c) == ch) {
        return E_INVAL;
    }
    let mut st = r.state.lock();
    let ch = ch as u8;
    st.queue.retain(|q| q.0 != ch);
    st.queue.push((ch, time_ms()));
    OK
}

/// The firmware knows about the link before the station does.
unsafe extern "C" fn c_set_link(_ctx: *mut c_void, _link: *const WifiLink) -> Status {
    OK
}

unsafe extern "C" fn c_set_key(ctx: *mut c_void, key: *const WifiKey) -> Status {
    // SAFETY: ctx is the leaked Radio; the kernel passes a valid key.
    let (r, k) = unsafe { (&*(ctx as *const Radio), key.as_ref()) };
    k.map_or(E_INVAL, |k| r.state.lock().key(k))
}

unsafe extern "C" fn c_worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    let mut last = time_ms();
    loop {
        r.irq.wake.wait(10);
        let out = {
            let mut st = r.state.lock();
            st.service();
            core::mem::take(&mut st.out)
        };
        let radio = r.radio.load(Ordering::Relaxed);
        if radio != u32::MAX {
            for (f, ch, rssi) in &out {
                justdrv::wifi_receive(radio, f, *ch, *rssi);
            }
        }
        let now = time_ms();
        if now - last >= 60_000 {
            last = now;
            let st = r.state.lock();
            justdrv::info!("radio: {} frames received, {} sent, {} not sent", st.received, st.r.sent, st.r.lost);
        }
    }
}

/// Stages 4 to 6. Returns the radio number.
pub(crate) fn start(dev: &DeviceInfo, irq: &'static crate::Irq, mut r: Rings, clm: Option<&[u8]>) -> Status {
    let (mac, ac, scan_v2) = match init(&mut r, clm) {
        Ok(v) => v,
        Err(Fail(w, v)) => {
            justdrv::warn!("stage 4 failed: {w} ({v:#x})");
            return E_IO;
        }
    };
    justdrv::info!("stage 4: the firmware is a station, {} channel numbers", if ac { "802.11ac" } else { "802.11n" });
    let st = State {
        r,
        w: Writer::new(mac),
        ac,
        scan_v2,
        queue: Vec::new(),
        scanning: None,
        sync: 0,
        name: None,
        link: Link::Down,
        out: Vec::new(),
        channel: 1,
        rssi: -100,
        seen: Vec::new(),
        received: 0,
        told: false,
    };
    let radio: &'static Radio = Box::leak(Box::new(Radio { state: Mutex::new(st), irq, radio: AtomicU32::new(u32::MAX) }));
    let ctx = radio as *const Radio as *mut c_void;
    if justdrv::spawn("brcmfmac", c_worker, ctx) < 0 {
        justdrv::warn!("stage 5 failed: no worker thread");
        return E_IO;
    }
    let how = if irq.attached.load(Ordering::Relaxed) { "interrupt and 10 ms poll" } else { "10 ms poll, no interrupt" };
    justdrv::info!("stage 5: receive worker running ({how})");
    let desc: &'static WifiDesc = Box::leak(Box::new(WifiDesc {
        ctx,
        mac,
        _pad: [0; 2],
        channels: CHANNELS.as_ptr(),
        channel_count: CHANNELS.len() as u32,
        flags: justdrv::WIFI_FULLMAC,
        set_key: Some(c_set_key),
        send: c_send,
        set_channel: c_set_channel,
        set_link: c_set_link,
    }));
    let n = justdrv::wifi_register(dev.id, desc);
    if n < 0 {
        justdrv::warn!("stage 6 failed: wifi_register said {n}");
        return n;
    }
    radio.radio.store(n as u32, Ordering::Relaxed);
    justdrv::info!("stage 6: Wi-Fi radio {n} registered, MAC {}, {} channels", crate::mac_text(&mac), CHANNELS.len());
    n
}
