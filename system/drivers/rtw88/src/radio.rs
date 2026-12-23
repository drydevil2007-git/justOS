//! Stages 7-9: the running radio.
//!
//! The card sends what the kernel's station gives it (management frames on
//! the management queue at the lowest rate, data at 24 Mbit/s) and hands
//! every received frame to the kernel ([`justdrv::wifi_receive`]). A worker
//! thread, woken by the interrupt or every 10 ms, empties the receive ring
//! and takes back the sent slots; on a USB dongle it reads the bulk IN
//! endpoint instead. On the link the access point's address
//! goes into BSSID and the card becomes a linked station.

use crate::hw::{Dev, Frame};
use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use justdrv::{Event, Mmio, Mutex, Status, WifiDesc, WifiLink, E_BUSY, E_GONE, E_INVAL, E_IO, E_TIMEOUT, OK};
use rtw88_hw::reg;

/// 2.4 GHz 1-13 and the 5 GHz channels without radar detection rules;
/// the RTL8723D has only the first 13.
static CHANNELS: [u8; 22] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 36, 40, 44, 48, 149, 153, 157, 161, 165];

pub(crate) struct State {
    d: Dev,
    rx_frames: u32,
    tx_frames: u32,
    rssi: i8,
}

impl State {
    fn count(&mut self, f: &[Frame]) {
        self.rx_frames += f.len() as u32;
        if let Some(l) = f.last() {
            self.rssi = l.rssi;
        }
    }
}

pub(crate) struct Radio {
    state: Mutex<State>,
    /// The interrupt mask registers, reached without the lock (PCIe).
    bar: Option<Mmio>,
    wake: Event,
    mac: [u8; 6],
    radio: AtomicU32,
    channel: AtomicU8,
    /// The channels of this chip.
    channels: &'static [u8],
    /// HIMR3 exists (not on an 802.11n chip).
    himr3: bool,
}

impl Radio {
    fn service(&self) {
        let frames = {
            let mut st = self.state.lock();
            st.d.reclaim();
            let f = st.d.poll_rx();
            st.count(&f);
            f
        };
        self.deliver(frames);
    }

    fn deliver(&self, frames: alloc::vec::Vec<Frame>) {
        let radio = self.radio.load(Ordering::Relaxed);
        let ch = self.channel.load(Ordering::Relaxed);
        if radio != u32::MAX {
            for f in frames {
                justdrv::wifi_receive(radio, &f.data, ch, f.rssi);
            }
        }
    }

    fn log(&self) {
        let st = self.state.lock();
        justdrv::info!(
            "radio: {} frames received ({} bad), {} sent ({} done), last signal {} dBm, channel {}",
            st.rx_frames,
            st.d.rx_bad,
            st.tx_frames,
            st.d.tx_done,
            st.rssi,
            self.channel.load(Ordering::Relaxed)
        );
    }

    fn send(&self, frame: &[u8]) -> Status {
        if frame.len() < 24 || frame.len() > 2304 {
            return E_INVAL;
        }
        let data = (frame[0] >> 2) & 3 == 2;
        let mut st = self.state.lock();
        match st.d.tx(frame, data) {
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
        if !self.channels.contains(&ch) {
            return E_INVAL;
        }
        if self.channel.load(Ordering::Relaxed) == ch {
            return OK;
        }
        let mut st = self.state.lock();
        st.d.set_channel(ch);
        self.channel.store(ch, Ordering::Relaxed);
        OK
    }

    fn link(&self, link: Option<&WifiLink>) -> Status {
        let Some(l) = link else {
            self.state.lock().d.set_addresses(&self.mac, None);
            justdrv::info!("link: left");
            return OK;
        };
        let s = self.tune(l.channel);
        if s != OK {
            return s;
        }
        self.state.lock().d.set_addresses(&self.mac, Some(&l.bssid));
        justdrv::info!("link: joined {} on channel {}, AID {}", crate::mac_text(&l.bssid), l.channel, l.aid);
        OK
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
    let n = if r.himr3 { 3 } else { 2 };
    if let Some(bar) = r.bar {
        for a in [reg::HIMR0, reg::HIMR1, reg::HIMR3].into_iter().take(n) {
            bar.write32(a as usize, 0);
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
        r.state.lock().d.irq_ack();
        r.service();
        r.state.lock().d.irq_enable();
        let now = justdrv::time_ms();
        if now - last_log >= 60_000 {
            last_log = now;
            r.log();
        }
    }
}

/// The receive thread of a USB dongle: the bulk IN endpoint read outside
/// the lock (so that sending goes on meanwhile), each transfer taken
/// apart under it.
unsafe extern "C" fn c_usb_worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    let Some(rx) = r.state.lock().d.usb_io().map(|u| u.receiver()) else { return };
    let mut buf = alloc::vec![0u8; 32768];
    let mut last_log = justdrv::time_ms();
    loop {
        let n = rx.receive(&mut buf, 100);
        if n > 0 {
            let frames = {
                let mut st = r.state.lock();
                let f = st.d.parse_usb(&buf[..n as usize]);
                st.count(&f);
                f
            };
            r.deliver(frames);
        } else if n == E_GONE {
            justdrv::warn!("radio: the dongle is gone");
            return;
        } else if n != 0 && n != E_TIMEOUT {
            rx.clear();
            justdrv::sleep_ms(50);
        }
        let now = justdrv::time_ms();
        if now - last_log >= 60_000 {
            last_log = now;
            r.log();
        }
    }
}

/// Stages 7-9. Returns the radio number.
pub(crate) fn start(dev: &justdrv::DeviceInfo, d: Dev, mac: [u8; 6]) -> Status {
    d.set_addresses(&mac, None);
    justdrv::info!("stage 7: channel {}, address {}, every frame received", d.channel, crate::mac_text(&mac));
    let bar = d.mmio();
    let usb = d.usb();
    let channel = d.channel;
    let eleven_n = d.chip.wcpu_11n();
    let channels: &'static [u8] = if eleven_n { &CHANNELS[..13] } else { &CHANNELS[..] };
    let st = State { d, rx_frames: 0, tx_frames: 0, rssi: -100 };
    let r: &'static Radio = Box::leak(Box::new(Radio {
        state: Mutex::new(st),
        bar,
        wake: Event::new(),
        mac,
        radio: AtomicU32::new(u32::MAX),
        channel: AtomicU8::new(channel),
        channels,
        himr3: !eleven_n,
    }));
    let ctx = r as *const Radio as *mut c_void;
    if usb {
        if justdrv::spawn("rtw88-usb", c_usb_worker, ctx) < 0 {
            justdrv::warn!("stage 8 failed: no worker thread");
            return E_IO;
        }
        justdrv::info!("stage 8: receive worker running (bulk IN endpoint)");
    } else {
        let attached = justdrv::irq_attach_any(dev, c_irq, ctx);
        r.state.lock().d.irq_enable();
        if justdrv::spawn("rtw88", c_worker, ctx) < 0 {
            justdrv::warn!("stage 8 failed: no worker thread");
            return E_IO;
        }
        justdrv::info!("stage 8: receive worker running ({})", if attached { "interrupt and 10 ms poll" } else { "10 ms poll, no interrupt" });
    }
    let desc: &'static WifiDesc = Box::leak(Box::new(WifiDesc {
        ctx,
        mac: r.mac,
        _pad: [0; 2],
        channels: r.channels.as_ptr(),
        channel_count: r.channels.len() as u32,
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
    justdrv::info!("stage 9: Wi-Fi radio {n} registered, MAC {}, {} channels", crate::mac_text(&mac), r.channels.len());
    n
}
