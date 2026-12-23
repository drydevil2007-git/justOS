//! Stages 18-20: the running radio. A worker thread empties the receive
//! ring (802.11 frames to the kernel's station through
//! [`justdrv::wifi_receive`], PPDU status for the signal strength, the
//! firmware's C2H messages to the log) and the release report ring, woken
//! by the card's interrupt or every 10 ms; `send` queues management frames
//! on CH8 and data frames on ACH0 with a WD page each; `set_channel` tunes;
//! `set_link` tells the firmware and the address CAM about the access
//! point.
//!
//! The data path follows the Linux rtw89 driver (pci.c, core.c, txrx.h),
//! Copyright(c) 2019-2022 Realtek Corporation, used under BSD-3-Clause;
//! written again in Rust, no code copied.

use crate::pci::{self, Rings};
use crate::Chip;
use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use justdrv::{Event, Mutex, Status, WifiDesc, WifiLink, E_BUSY, E_INVAL, E_IO, OK};
use rtw8852b_fw::desc::{self, RxDesc, TxDesc};
use rtw8852b_fw::h2c::{self, Cmd};

/// The station's MAC id and port (rtw89 gives the first interface 0/0).
pub(crate) const MAC_ID: u8 = 0;
pub(crate) const PORT: u8 = 0;

/// The channels the 8852B tunes to here: 2.4 GHz 1-13, and the 5 GHz
/// channels without radar detection rules (DFS is not written yet).
static CHANNELS: [u8; 22] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 36, 40, 44, 48, 149, 153, 157, 161, 165];

pub(crate) struct State {
    pub rings: Rings,
    pub seq: desc::H2cSeq,
    pub rssi: i8,
    pub rx_frames: u32,
    pub rx_c2h: u32,
    pub tx_frames: u32,
    pub tx_failed: u32,
}

pub(crate) struct Radio {
    pub chip: Chip,
    pub state: Mutex<State>,
    pub wake: Event,
    pub mac: [u8; 6],
    pub radio: AtomicU32,
    pub channel: AtomicU8,
}

impl State {
    /// Sends a firmware command (header from the sequence counter).
    pub fn h2c(&mut self, chip: &Chip, c: &Cmd) -> bool {
        let mut pkt = alloc::vec::Vec::with_capacity(desc::H2C_HDR_LEN + c.body.len());
        pkt.extend_from_slice(&self.seq.next(c.cat, c.class, c.func, c.body.len(), false, c.dack));
        pkt.extend_from_slice(&c.body);
        match self.rings.h2c(chip, &pkt, false) {
            Ok(()) => true,
            Err(crate::Fail(w, v)) => {
                justdrv::warn!("H2C {}/{}/{}: {w} ({v:#010x})", c.cat, c.class, c.func);
                false
            }
        }
    }
}

/// Reads one receive buffer; returns a frame to hand to the kernel (start
/// and length in the buffer) after updating the state's counters.
fn rx_one(st: &mut State, buf: &[u8]) -> Option<(usize, usize)> {
    let info = desc::rx_info(buf);
    if !info.fs || !info.ls {
        return None;
    }
    let d = RxDesc::parse(buf, desc::RXBD_INFO_LEN)?;
    let at = desc::RXBD_INFO_LEN + d.payload();
    let end = at.checked_add(d.pkt_size)?;
    if end > buf.len() {
        return None;
    }
    match d.pkt_type {
        desc::RX_WIFI => {
            if d.crc32_err || d.icv_err || d.pkt_size < 10 + 4 {
                return None;
            }
            st.rx_frames += 1;
            // The MAC appends the FCS (MPDU_PROC APPEND_FCS).
            Some((at, d.pkt_size - 4))
        }
        desc::RX_PPDU_STAT => {
            if let Some(r) = desc::ppdu_phy_status(&buf[at..end]).and_then(desc::phy_rssi) {
                st.rssi = r;
            }
            None
        }
        desc::RX_C2H => {
            st.rx_c2h += 1;
            if let Some(c) = h2c::c2h(&buf[at..end]) {
                // The first ones, and every 256th, to the log: enough to
                // see the firmware talks without filling it.
                if st.rx_c2h <= 16 || st.rx_c2h.is_multiple_of(256) {
                    justdrv::info!("C2H #{}: category {} class {} function {} ({} bytes)", st.rx_c2h, c.cat, c.class, c.func, c.len);
                }
            }
            None
        }
        _ => None,
    }
}

/// A receive buffer's bytes, not tied to the lock guard's borrow: the
/// buffer is only handed back to the card after its bytes were used.
fn dma_bytes(d: &justdrv::Dma) -> &'static [u8] {
    // SAFETY: the rings live as long as the leaked Radio (for ever once
    // started) or the probe that reads them; the card does not write a
    // buffer it has not been given back.
    unsafe { core::slice::from_raw_parts(d.as_ptr(), d.len()) }
}

impl Radio {
    /// Empties the receive and release rings once.
    pub(crate) fn service(&self) {
        let chip = &self.chip;
        let radio = self.radio.load(Ordering::Relaxed);
        let ch = self.channel.load(Ordering::Relaxed);
        let mut guard = self.state.lock();
        let st = &mut *guard;
        let n = st.rings.rxq.filled(chip);
        for i in 0..n {
            let slot = ((st.rings.rxq.wp + i) % st.rings.rxq.len) as usize;
            let buf = dma_bytes(&st.rings.rxq.bufs[slot]);
            if let Some((at, len)) = rx_one(st, buf) {
                if radio != u32::MAX {
                    justdrv::wifi_receive(radio, &buf[at..at + len], ch, st.rssi);
                }
            }
        }
        if n > 0 {
            st.rings.rxq.give_back(chip, n);
        }
        let n = st.rings.rpq.filled(chip);
        for i in 0..n {
            let slot = ((st.rings.rpq.wp + i) % st.rings.rpq.len) as usize;
            let buf = dma_bytes(&st.rings.rpq.bufs[slot]);
            let Some(d) = RxDesc::parse(buf, desc::RXBD_INFO_LEN) else { continue };
            let at = desc::RXBD_INFO_LEN + d.payload();
            let at = at.min(buf.len());
            let end = (at + d.pkt_size).min(buf.len());
            let mut failed = 0;
            let mut seqs = alloc::vec::Vec::new();
            for w in buf[at..end].as_chunks::<8>().0 {
                let r = desc::rpp(u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
                if r.status != 0 {
                    failed += 1;
                }
                seqs.push((r.qsel, r.seq));
            }
            st.tx_failed += failed;
            for (qsel, s) in seqs {
                // The page's number counts in its own queue only.
                let ring = if qsel == desc::QSEL_B0_MGMT { &mut st.rings.mgmt } else { &mut st.rings.ach0 };
                if let Some(b) = ring.busy.get_mut(s as usize) {
                    *b = false;
                }
            }
        }
        if n > 0 {
            st.rings.rpq.give_back(chip, n);
        }
    }

    fn send(&self, frame: &[u8]) -> Status {
        if frame.len() < 24 || frame.len() > pci::TX_BUF - pci::TX_FRAME_AT {
            return E_INVAL;
        }
        let ch = self.channel.load(Ordering::Relaxed);
        let ftype = (frame[0] >> 2) & 0x3;
        let chip = &self.chip;
        let mut st = self.state.lock();
        let (ring, d) = if ftype == 2 {
            let seq = (u16::from_le_bytes([frame[22], frame[23]]) >> 4) as u32;
            let bmc = frame[4] & 1 != 0;
            (&mut st.rings.ach0, TxDesc::data(frame.len(), desc::RATE_OFDM12, seq, bmc))
        } else {
            let rate = if ch > 14 { desc::RATE_OFDM6 } else { desc::RATE_CCK1 };
            (&mut st.rings.mgmt, TxDesc::mgmt(frame.len(), rate))
        };
        ring.reclaim(chip);
        if ring.free() == 0 {
            return E_BUSY;
        }
        let slot = ring.wp as usize % ring.bufs.len();
        if ring.busy[slot] {
            // The card took the descriptor but still reads the page: its
            // release report has not come.
            return E_BUSY;
        }
        let buf = &ring.bufs[slot];
        let b = buf.as_mut_slice();
        b[pci::TX_FRAME_AT..pci::TX_FRAME_AT + frame.len()].copy_from_slice(frame);
        let phys = buf.phys();
        let at = phys + pci::TX_FRAME_AT as u64;
        let n = if chip.c {
            desc::wd_page_v1(b, &d, slot as u16, frame.len(), at)
        } else {
            desc::wd_page(b, &d, slot as u16, frame.len(), at)
        };
        ring.busy[slot] = true;
        ring.push(chip, n, phys);
        st.tx_frames += 1;
        OK
    }

    pub(crate) fn tune(&self, ch: u8) -> Status {
        if !CHANNELS.contains(&ch) {
            return E_INVAL;
        }
        let _st = self.state.lock();
        let (rf18, locked) = self.chip.set_channel(ch);
        self.channel.store(ch, Ordering::Relaxed);
        if !locked {
            justdrv::warn!("channel {ch}: the synthesizer did not lock (RF 0x18 {rf18:#07x})");
        }
        OK
    }

    fn link(&self, link: Option<&WifiLink>) -> Status {
        let chip = &self.chip;
        let bssid = link.map(|l| l.bssid).unwrap_or([0; 6]);
        let linked = link.is_some();
        if let Some(l) = link {
            self.tune(l.channel);
        }
        let mut st = self.state.lock();
        chip.port0(linked);
        let ok =
            st.h2c(chip, &h2c::addr_cam(&self.mac, &bssid, linked, MAC_ID, PORT)) && st.h2c(chip, &h2c::join_info(MAC_ID, PORT, linked));
        justdrv::info!(
            "link: {} (BSSID {}), firmware told: {}",
            if linked { "joined" } else { "left" },
            crate::mac_text(&bssid),
            if ok { "yes" } else { "no" }
        );
        if ok {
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
    // Masked here, causes read and unmasked again by the worker.
    r.chip.irq_disable();
    r.wake.signal();
}

unsafe extern "C" fn c_worker(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Radio.
    let r = unsafe { &*(ctx as *const Radio) };
    let mut last_log = justdrv::time_ms();
    loop {
        r.wake.wait(10);
        let _ = r.chip.irq_causes();
        r.service();
        r.chip.irq_enable();
        let now = justdrv::time_ms();
        if now - last_log >= 60_000 {
            last_log = now;
            let st = r.state.lock();
            justdrv::info!(
                "radio: {} frames received, {} sent ({} reported failed), {} C2H, last signal {} dBm, channel {}",
                st.rx_frames,
                st.tx_frames,
                st.tx_failed,
                st.rx_c2h,
                st.rssi,
                r.channel.load(Ordering::Relaxed)
            );
        }
    }
}

/// Stages 18-20: starts the worker and the interrupt, then registers the
/// radio. Returns the radio number.
pub(crate) fn start(dev: &justdrv::DeviceInfo, radio: Radio) -> Status {
    let r: &'static Radio = Box::leak(Box::new(radio));
    let ctx = r as *const Radio as *mut c_void;
    let irq = justdrv::irq_attach_any(dev, c_irq, ctx);
    r.chip.irq_enable();
    if justdrv::spawn("rtw8852be", c_worker, ctx) < 0 {
        justdrv::warn!("stage 18 failed: no worker thread");
        r.chip.irq_disable();
        return E_IO;
    }
    justdrv::info!("stage 18: receive worker running ({})", if irq { "interrupt and 10 ms poll" } else { "10 ms poll, no interrupt" });
    justdrv::info!("stage 19: transmit ready (management on CH8 at CCK 1M or OFDM 6M, data on ACH0 at OFDM 12M)");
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
        justdrv::warn!("stage 20 failed: wifi_register said {n}");
        return n;
    }
    r.radio.store(n as u32, Ordering::Relaxed);
    justdrv::info!("stage 20: Wi-Fi radio {n} registered, MAC {}, {} channels", crate::mac_text(&r.mac), CHANNELS.len());
    n
}
