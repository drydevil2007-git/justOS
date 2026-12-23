//! HFP (Hands-Free Profile 1.8), the audio gateway side: the microphone of
//! a Bluetooth headset.
//!
//! The headset (the hands-free unit) and we talk AT commands over one
//! RFCOMM channel. RFCOMM (TS 07.10 as Bluetooth adapts it) runs on an
//! L2CAP channel to PSM 3: a multiplexer session on DLCI 0, then one data
//! channel, with credit-based flow control when both sides agree (PN). Once
//! the headset has asked our features (+BRSF), the indicators (+CIND) and
//! turned event reporting on (+CMER), the service level connection is up:
//! its microphone becomes a sound input ([`capture`]).
//!
//! The sound goes over a SCO link, opened only while something records from
//! that input: CVSD at 8 kHz, 16-bit samples, set up with Setup Synchronous
//! Connection (the controller encodes the air format). What the headset
//! hears meanwhile is what the system plays (the A2DP stream, taken down to
//! 8 kHz mono), since a headset plays only one of the two at a time.
//!
//! Either side opens RFCOMM: headsets usually do on their own; else we look
//! up its hands-free channel with SDP and open it a moment after A2DP.

use super::l2cap::{self, PSM_RFCOMM};
use super::{sdp, ST};
use crate::dev::capture;
use crate::sync::{IrqLock, Mutex};
use crate::task::{Event, WaitQueue};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use justdk::{CaptureDesc, Status, OK};

/// The RFCOMM channel of our audio gateway (in our SDP record).
pub const AG_CHANNEL: u8 = 3;

// Frame types (control field, P/F bit apart).
const SABM: u8 = 0x2F;
const UA: u8 = 0x63;
const DM: u8 = 0x0F;
const DISC: u8 = 0x43;
const UIH: u8 = 0xEF;
const PF: u8 = 0x10;

// Multiplexer commands on DLCI 0 (type with its C/R and EA bits cleared).
const MCC_PN: u8 = 0x80;
const MCC_MSC: u8 = 0xE0;
const MCC_RPN: u8 = 0x90;
const MCC_RLS: u8 = 0x50;
const MCC_TEST: u8 = 0x20;
const MCC_NSC: u8 = 0x10;

/// Credits we give the headset at a time.
const CREDITS: u8 = 7;
/// Our largest RFCOMM frame.
const MTU: u16 = 127;

/// CVSD, 16-bit linear samples, two's complement: the voice setting.
const VOICE_SETTING: u16 = 0x0060;
/// SCO data per packet: 3 ms at 8 kHz (as USB adapters carry it, in three
/// 17-byte isochronous packets with the header).
const SCO_LEN: usize = 48;
const RATE: u32 = 8000;

/// The audio gateway's features we tell (+BRSF): none of the optional ones
/// (no calls to handle, no codec negotiation: CVSD).
const AG_FEATURES: u32 = 0;

struct Session {
    handle: u16,
    chan: u16,
    /// We opened the multiplexer: the C/R bit of our commands.
    initiator: bool,
    /// The data channel, once there (0 before).
    dlci: u8,
    open: bool,
    /// Credit-based flow control agreed (PN).
    credits: bool,
    tx_credits: u32,
    /// Frames the headset sent since we last gave credits back.
    rx_used: u32,
    /// Data waiting for credits.
    pending: VecDeque<Vec<u8>>,
    /// AT text so far (a command ends with CR).
    line: String,
    slc: bool,
    /// Replies from the multiplexer for a waiting `connect`: frame type
    /// and DLCI, or the PN answer.
    events: VecDeque<(u8, u8)>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static WAKE: WaitQueue = WaitQueue::new();

// ----------------------------------------------------------------------------
// RFCOMM frames

/// The frame check sequence: CRC-8 (x^8 + x^2 + x + 1, reflected) over
/// `b`, inverted.
fn fcs(b: &[u8]) -> u8 {
    let mut crc: u8 = 0xFF;
    for &x in b {
        crc ^= x;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xE0 } else { crc >> 1 };
        }
    }
    0xFF - crc
}

fn frame(addr: u8, control: u8, credits: Option<u8>, data: &[u8]) -> Vec<u8> {
    let mut f = alloc::vec![addr, control];
    if data.len() < 128 {
        f.push((data.len() as u8) << 1 | 1);
    } else {
        f.push((data.len() as u8) << 1);
        f.push((data.len() >> 7) as u8);
    }
    if let Some(c) = credits {
        f.push(c);
    }
    f.extend_from_slice(data);
    // UIH frames check only the address and control; the others also the
    // length.
    let n = if control & !PF == UIH { 2 } else { 2 + if data.len() < 128 { 1 } else { 2 } };
    f.push(fcs(&f[..n]));
    f
}

fn addr(cr: bool, dlci: u8) -> u8 {
    dlci << 2 | (cr as u8) << 1 | 1
}

fn send_raw(handle: u16, chan: u16, f: &[u8]) {
    let _ = l2cap::chan_send(handle, chan, f);
}

/// A command frame (SABM, DISC) to `dlci`.
fn command_frame(s: &Session, control: u8, dlci: u8) -> Vec<u8> {
    frame(addr(s.initiator, dlci), control | PF, None, &[])
}

/// A response frame (UA, DM) to `dlci`.
fn response_frame(s: &Session, control: u8, dlci: u8) -> Vec<u8> {
    frame(addr(!s.initiator, dlci), control | PF, None, &[])
}

/// A multiplexer command or response on DLCI 0.
fn mcc(s: &Session, kind: u8, command: bool, values: &[u8]) -> Vec<u8> {
    let mut d = alloc::vec![kind | (command as u8) << 1 | 1, (values.len() as u8) << 1 | 1];
    d.extend_from_slice(values);
    frame(addr(s.initiator, 0), UIH, None, &d)
}

/// Data on the open channel, when credits allow; with the credits we owe.
fn data(s: &mut Session, payload: &[u8]) -> Option<Vec<u8>> {
    if s.credits && s.tx_credits == 0 {
        s.pending.push_back(payload.to_vec());
        return None;
    }
    if s.credits {
        s.tx_credits -= 1;
    }
    let give = s.credits.then(|| core::mem::take(&mut s.rx_used) as u8);
    let control = if give.is_some_and(|g| g > 0) { UIH | PF } else { UIH };
    Some(frame(addr(s.initiator, s.dlci), control, give.filter(|&g| g > 0), payload))
}

// ----------------------------------------------------------------------------
// Receiving

/// The headset opened RFCOMM (PSM 3) to us on link `handle`.
pub fn channel_opened(handle: u16, local: u16) {
    let mut s = SESSION.lock();
    if s.is_some() {
        return;
    }
    *s = Some(new_session(handle, local, false));
    crate::info!("bt", "HFP: RFCOMM opened by the device");
}

fn new_session(handle: u16, chan: u16, initiator: bool) -> Session {
    Session {
        handle,
        chan,
        initiator,
        dlci: 0,
        open: false,
        credits: false,
        tx_credits: 0,
        rx_used: 0,
        pending: VecDeque::new(),
        line: String::new(),
        slc: false,
        events: VecDeque::new(),
    }
}

/// An RFCOMM frame from link `handle`, channel `local`.
pub fn receive(handle: u16, local: u16, p: &[u8]) {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut commands: Vec<String> = Vec::new();
    {
        let mut guard = SESSION.lock();
        let Some(s) = guard.as_mut().filter(|s| s.handle == handle && s.chan == local) else { return };
        if p.len() < 4 {
            return;
        }
        let dlci = p[0] >> 2;
        let control = p[1] & !PF;
        let (len, mut at) = if p[2] & 1 != 0 { ((p[2] >> 1) as usize, 3) } else { ((p[2] >> 1) as usize | (p[3] as usize) << 7, 4) };
        let mut credit = 0;
        if control == UIH && p[1] & PF != 0 && dlci != 0 && s.credits {
            credit = *p.get(at).unwrap_or(&0) as u32;
            at += 1;
        }
        let Some(body) = p.get(at..at + len) else { return };
        match control {
            SABM => {
                out.push(response_frame(s, UA, dlci));
                if dlci != 0 {
                    s.dlci = dlci;
                    s.open = true;
                    out.push(mcc(s, MCC_MSC, true, &[addr(true, dlci), 0x8D]));
                    crate::info!("bt", "HFP: channel {} open", dlci >> 1);
                }
            }
            DISC => {
                out.push(response_frame(s, UA, dlci));
                if dlci == 0 || dlci == s.dlci {
                    s.open = false;
                    s.dlci = 0;
                }
            }
            UA | DM => s.events.push_back((control, dlci)),
            UIH if dlci == 0 => multiplexer(s, body, &mut out),
            UIH if dlci == s.dlci && s.open => {
                s.tx_credits += credit;
                if !body.is_empty() {
                    s.rx_used += 1;
                    s.line.push_str(&String::from_utf8_lossy(body));
                    while let Some(i) = s.line.find('\r') {
                        let cmd: String = s.line.drain(..=i).collect();
                        let cmd = cmd.trim().trim_start_matches('\n');
                        if !cmd.is_empty() {
                            commands.push(String::from(cmd));
                        }
                    }
                }
                // Data waiting for the credits that just came.
                while s.tx_credits > 0 {
                    let Some(d) = s.pending.pop_front() else { break };
                    if let Some(f) = data(s, &d) {
                        out.push(f);
                    }
                }
                // Credits back before the headset runs out.
                if s.credits && s.rx_used >= u32::from(CREDITS) / 2 && commands.is_empty() {
                    let give = core::mem::take(&mut s.rx_used) as u8;
                    out.push(frame(addr(s.initiator, s.dlci), UIH | PF, Some(give), &[]));
                }
            }
            _ => {}
        }
        for f in &out {
            send_raw(handle, local, f);
        }
    }
    WAKE.notify_all();
    for c in commands {
        at_command(&c);
    }
}

/// A multiplexer command or answer.
fn multiplexer(s: &mut Session, body: &[u8], out: &mut Vec<Vec<u8>>) {
    let (Some(&kind), Some(&len)) = (body.first(), body.get(1)) else { return };
    let command = kind & 0x02 != 0;
    let kind = kind & 0xFC;
    let values = body.get(2..2 + (len >> 1) as usize).unwrap_or(&[]);
    match (kind, command) {
        (MCC_PN, true) if values.len() >= 8 => {
            // Their parameters for a channel: credits if they ask for them,
            // a frame size we both take.
            let wants = values[1] >> 4 == 0x0F;
            let mtu = u16::from_le_bytes([values[4], values[5]]).clamp(23, MTU);
            s.credits = wants;
            s.tx_credits = if wants { u32::from(values[7] & 7) } else { 0 };
            let mut v = values[..8].to_vec();
            v[1] = if wants { 0xE0 } else { 0 };
            v[4..6].copy_from_slice(&mtu.to_le_bytes());
            v[7] = if wants { CREDITS } else { 0 };
            out.push(mcc(s, MCC_PN, false, &v));
        }
        (MCC_PN, false) if values.len() >= 8 => {
            s.credits = values[1] >> 4 == 0x0E;
            s.tx_credits = if s.credits { u32::from(values[7] & 7) } else { 0 };
            s.events.push_back((MCC_PN, values[0] & 0x3F));
        }
        (MCC_MSC, true) => out.push(mcc(s, MCC_MSC, false, values)),
        (MCC_RPN | MCC_RLS, true) => out.push(mcc(s, kind, false, values)),
        (MCC_TEST, true) => out.push(mcc(s, MCC_TEST, false, values)),
        (_, true) => out.push(mcc(s, MCC_NSC, false, &[body[0]])),
        _ => {}
    }
}

/// Sends AT text to the headset (CR LF around it).
fn reply(text: &str) {
    let mut guard = SESSION.lock();
    let Some(s) = guard.as_mut().filter(|s| s.open) else { return };
    let (handle, chan) = (s.handle, s.chan);
    let msg = format!("\r\n{text}\r\n");
    if let Some(f) = data(s, msg.as_bytes()) {
        send_raw(handle, chan, &f);
    }
}

/// One AT command of the headset.
fn at_command(c: &str) {
    let upper = c.to_ascii_uppercase();
    let ok = |extra: &[&str]| {
        for e in extra {
            reply(e);
        }
        reply("OK");
    };
    if let Some(v) = upper.strip_prefix("AT+BRSF=") {
        crate::info!("bt", "HFP: the headset's features {v}");
        ok(&[&format!("+BRSF: {AG_FEATURES}")]);
    } else if upper == "AT+CIND=?" {
        ok(&["+CIND: (\"service\",(0,1)),(\"call\",(0,1)),(\"callsetup\",(0-3)),(\"callheld\",(0-2)),(\"signal\",(0-5)),(\"roam\",(0,1)),(\"battchg\",(0-5))"]);
    } else if upper == "AT+CIND?" {
        ok(&["+CIND: 1,0,0,0,5,0,5"]);
    } else if upper.starts_with("AT+CMER=") {
        ok(&[]);
        connected();
    } else if upper == "AT+CHLD=?" {
        ok(&["+CHLD: (0,1,2,3)"]);
    } else if upper == "AT+COPS?" {
        ok(&["+COPS: 0,0,\"justOS\""]);
    } else if let Some(v) = upper.strip_prefix("AT+VGS=") {
        crate::info!("bt", "HFP: speaker volume {v}/15");
        ok(&[]);
    } else if let Some(v) = upper.strip_prefix("AT+VGM=") {
        crate::info!("bt", "HFP: microphone volume {v}/15");
        ok(&[]);
    } else if ["AT+BAC=", "AT+CLIP", "AT+CCWA", "AT+CMEE", "AT+NREC", "AT+BIA", "AT+XAPL", "AT+IPHONEACCEV", "AT+XEVENT", "AT+BIND", "AT+BIEV", "AT+COPS=", "AT+CLCC", "AT+CNUM", "AT+BTRH", "AT+CHUP", "AT+CKPD"]
        .iter()
        .any(|p| upper.starts_with(p))
    {
        ok(&[]);
    } else {
        reply("ERROR");
    }
}

/// The service level connection is up: the headset's microphone is a
/// sound input.
fn connected() {
    let mut guard = SESSION.lock();
    let Some(s) = guard.as_mut() else { return };
    if s.slc {
        return;
    }
    s.slc = true;
    drop(guard);
    crate::info!("bt", "HFP: connected, the headset's microphone is a sound input");
    MIC.register();
}

// ----------------------------------------------------------------------------
// Opening RFCOMM ourselves

/// A moment after A2DP connects on link `handle`: unless the headset opened
/// RFCOMM itself, look up its hands-free channel and open it.
pub fn connect(handle: u16) {
    let _ = crate::task::spawn("bt-hfp", move || {
        crate::task::sleep_ms(1500);
        if SESSION.lock().is_some() {
            return;
        }
        let Some(channel) = sdp::rfcomm_channel(handle, sdp::UUID_HANDSFREE) else {
            crate::info!("bt", "HFP: the device has no hands-free service");
            return;
        };
        match open(handle, channel) {
            Ok(()) => crate::info!("bt", "HFP: channel {channel} opened"),
            Err(e) => {
                crate::info!("bt", "HFP: not there ({e})");
                let chan = SESSION.lock().take().filter(|s| s.handle == handle).map(|s| s.chan);
                if let Some(c) = chan {
                    l2cap::close(handle, c);
                }
            }
        }
    });
}

/// Waits for the multiplexer's answer `kind` on `dlci`.
fn wait_event(kind: u8, dlci: u8, ms: u64) -> Result<(), &'static str> {
    let got = WAKE.wait_for_timeout(ms, || {
        let mut g = SESSION.lock();
        let s = g.as_mut()?;
        let i = s.events.iter().position(|&(k, d)| d == dlci && (k == kind || k == DM))?;
        s.events.remove(i)
    });
    match got {
        Some((k, _)) if k == kind => Ok(()),
        Some(_) => Err("refused"),
        None => Err("no answer"),
    }
}

fn open(handle: u16, channel: u8) -> Result<(), &'static str> {
    let chan = l2cap::open(handle, PSM_RFCOMM).map_err(|_| "no RFCOMM channel")?;
    let dlci = channel << 1;
    let first = {
        let mut g = SESSION.lock();
        if g.is_some() {
            return Err("already open");
        }
        let s = new_session(handle, chan, true);
        let f = command_frame(&s, SABM, 0);
        *g = Some(s);
        f
    };
    send_raw(handle, chan, &first);
    wait_event(UA, 0, 5000)?;
    let pn = {
        let g = SESSION.lock();
        let s = g.as_ref().ok_or("gone")?;
        let mtu = MTU.to_le_bytes();
        mcc(s, MCC_PN, true, &[dlci, 0xF0, 0, 0, mtu[0], mtu[1], 0, CREDITS])
    };
    send_raw(handle, chan, &pn);
    wait_event(MCC_PN, dlci, 5000)?;
    let sabm = {
        let mut g = SESSION.lock();
        let s = g.as_mut().ok_or("gone")?;
        s.dlci = dlci;
        command_frame(s, SABM, dlci)
    };
    send_raw(handle, chan, &sabm);
    wait_event(UA, dlci, 5000)?;
    let msc = {
        let mut g = SESSION.lock();
        let s = g.as_mut().ok_or("gone")?;
        s.open = true;
        mcc(s, MCC_MSC, true, &[addr(true, dlci), 0x8D])
    };
    send_raw(handle, chan, &msc);
    Ok(())
}

/// Channel `local` of link `handle` closed.
pub fn channel_closed(handle: u16, local: u16) {
    let mut s = SESSION.lock();
    if s.as_ref().is_some_and(|s| s.handle == handle && s.chan == local) {
        *s = None;
        drop(s);
        end();
    }
}

/// Link `handle` went (None: all of them).
pub fn link_gone(handle: Option<u16>) {
    let mut s = SESSION.lock();
    if s.as_ref().is_some_and(|s| handle.is_none_or(|h| h == s.handle)) {
        *s = None;
        drop(s);
        end();
    }
    let sco = SCO.lock().filter(|l| handle.is_none_or(|h| l.acl == h));
    if let Some(l) = sco {
        sco_gone(l.handle);
    }
}

fn end() {
    WAKE.notify_all();
    if MIC.registered.swap(false, Ordering::AcqRel) {
        capture::remove_device(capture::BLUETOOTH);
        crate::info!("bt", "HFP: the headset's microphone is gone");
    }
}

// ----------------------------------------------------------------------------
// The SCO link and the sound

#[derive(Clone, Copy)]
struct Sco {
    handle: u16,
    /// The ACL link it belongs to.
    acl: u16,
}

static SCO: IrqLock<Option<Sco>> = IrqLock::new(None);
/// Samples from the headset's microphone (8 kHz, mono), until read.
static MIC_IN: IrqLock<VecDeque<i16>> = IrqLock::new(VecDeque::new());
static MIC_WAKE: Event = Event::new();
/// What the headset hears: the system's sound at 8 kHz, mono.
static EAR: IrqLock<Ear> = IrqLock::new(Ear { samples: VecDeque::new(), pos: 0 });

struct Ear {
    samples: VecDeque<i16>,
    /// Where the next 8 kHz sample is, in the source, in 1/65536.
    pos: u64,
}

/// The A2DP output got `frames` stereo frames at `rate`: the headset hears
/// them too while the SCO link is up.
pub fn played(samples: &[i16], frames: usize, rate: u32) {
    if SCO.lock().is_none() || rate == 0 {
        return;
    }
    let step = (u64::from(rate) << 16) / u64::from(RATE);
    let mut e = EAR.lock();
    let mut pos = e.pos;
    while ((pos >> 16) as usize) < frames {
        let i = (pos >> 16) as usize * 2;
        let (l, r) = (samples.get(i).copied().unwrap_or(0), samples.get(i + 1).copied().unwrap_or(0));
        e.samples.push_back(((i32::from(l) + i32::from(r)) / 2) as i16);
        pos += step;
    }
    e.pos = pos - ((frames as u64) << 16);
    let max = RATE as usize;
    if e.samples.len() > max {
        let over = e.samples.len() - max;
        e.samples.drain(..over);
    }
}

/// A Synchronous Connection Complete event.
pub fn sco_complete(p: &[u8]) {
    if p.len() < 17 {
        return;
    }
    let handle = u16::from_le_bytes([p[1], p[2]]) & 0x0FFF;
    if p[0] != 0 {
        crate::warn!("bt", "HFP: no SCO link (status {:02x})", p[0]);
        SCO_WAKE.notify_all();
        return;
    }
    let mut a = [0u8; 6];
    a.copy_from_slice(&p[3..9]);
    let acl = ST.lock().conns.iter().find(|c| c.addr == a).map(|c| c.handle).unwrap_or(0);
    *SCO.lock() = Some(Sco { handle, acl });
    MIC_IN.lock().clear();
    *EAR.lock() = Ear { samples: VecDeque::new(), pos: 0 };
    crate::info!("bt", "HFP: SCO link {handle:#x} open (air mode {})", p[16]);
    SCO_WAKE.notify_all();
    let gen = SCO_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if crate::task::spawn("bt-sco", move || sender(gen)).is_none() {
        crate::warn!("bt", "HFP: no thread for the SCO link");
    }
}

static SCO_WAKE: WaitQueue = WaitQueue::new();
static SCO_GEN: AtomicU64 = AtomicU64::new(0);

/// A link went: if it was the SCO link, the sound stops.
pub fn sco_gone(handle: u16) {
    let mut s = SCO.lock();
    if s.is_some_and(|l| l.handle == handle) {
        *s = None;
        drop(s);
        SCO_GEN.fetch_add(1, Ordering::AcqRel);
        MIC_WAKE.signal();
        SCO_WAKE.notify_all();
        crate::info!("bt", "HFP: SCO link closed");
    }
}

/// SCO data from the controller.
pub fn sco_data(p: &[u8]) {
    if p.len() < 3 {
        return;
    }
    let handle = u16::from_le_bytes([p[0], p[1]]) & 0x0FFF;
    if SCO.lock().is_none_or(|l| l.handle != handle) {
        return;
    }
    let n = (p[2] as usize).min(p.len() - 3);
    let mut m = MIC_IN.lock();
    m.extend(p[3..3 + n].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
    let max = RATE as usize;
    if m.len() > max {
        let over = m.len() - max;
        m.drain(..over);
    }
    drop(m);
    MIC_WAKE.signal();
}

/// Sends what the headset hears, in real time, while the link is up.
fn sender(gen: u64) {
    let start = crate::time::uptime_ns();
    let mut sent: u64 = 0;
    let mut packets: u64 = 0;
    while SCO_GEN.load(Ordering::Acquire) == gen {
        let Some(l) = *SCO.lock() else { break };
        let due = (crate::time::uptime_ns() - start) * u64::from(RATE) / 1_000_000_000;
        while sent + (SCO_LEN as u64 / 2) <= due {
            let mut pkt = Vec::with_capacity(3 + SCO_LEN);
            pkt.extend_from_slice(&l.handle.to_le_bytes());
            pkt.push(SCO_LEN as u8);
            let mut e = EAR.lock();
            for _ in 0..SCO_LEN / 2 {
                pkt.extend_from_slice(&e.samples.pop_front().unwrap_or(0).to_le_bytes());
            }
            drop(e);
            if super::send_sco(&pkt) != OK {
                break;
            }
            sent += SCO_LEN as u64 / 2;
            packets += 1;
        }
        crate::task::sleep_ms(6);
    }
    crate::info!("bt", "HFP: {packets} SCO packets sent");
}

fn open_sco() {
    if SCO.lock().is_some() {
        return;
    }
    let Some(acl) = SESSION.lock().as_ref().filter(|s| s.slc).map(|s| s.handle) else { return };
    let mut c = Vec::with_capacity(17);
    c.extend_from_slice(&acl.to_le_bytes());
    c.extend_from_slice(&8000u32.to_le_bytes());
    c.extend_from_slice(&8000u32.to_le_bytes());
    c.extend_from_slice(&0xFFFFu16.to_le_bytes()); // any latency
    c.extend_from_slice(&VOICE_SETTING.to_le_bytes());
    c.push(0xFF); // retransmissions: don't care
    // HV1-HV3 and EV3 allowed; no EDR packets.
    c.extend_from_slice(&0x03C7u16.to_le_bytes());
    if let Err(e) = super::command(0x0428, &c) {
        crate::warn!("bt", "HFP: SCO refused ({e:02x})");
        return;
    }
    if SCO_WAKE.wait_for_timeout(5000, || SCO.lock().map(|_| ())).is_none() {
        crate::warn!("bt", "HFP: the SCO link did not come");
    }
}

fn close_sco() {
    let Some(l) = *SCO.lock() else { return };
    let _ = super::command(0x0406, &[l.handle as u8, (l.handle >> 8) as u8, 0x13]);
}

/// The parameters to accept a SCO link the headset asks for (Accept
/// Synchronous Connection Request), after its address.
pub fn accept_params() -> Vec<u8> {
    let mut c = Vec::with_capacity(15);
    c.extend_from_slice(&8000u32.to_le_bytes());
    c.extend_from_slice(&8000u32.to_le_bytes());
    c.extend_from_slice(&0xFFFFu16.to_le_bytes());
    c.extend_from_slice(&VOICE_SETTING.to_le_bytes());
    c.push(0xFF);
    c.extend_from_slice(&0x003Fu16.to_le_bytes());
    c
}

// ----------------------------------------------------------------------------
// The microphone, as a sound input

struct Mic {
    desc: CaptureDesc,
    registered: AtomicBool,
}

// SAFETY: the descriptor's context is unused; the functions take no state
// from it.
unsafe impl Sync for Mic {}

static MIC: Mic = Mic {
    desc: CaptureDesc { ctx: core::ptr::null_mut(), rate: RATE, channels: 1, capture: mic_capture, read: mic_read, name: name() },
    registered: AtomicBool::new(false),
};

const fn name() -> [u8; 40] {
    let mut n = [0u8; 40];
    let s = b"Bluetooth headset";
    let mut i = 0;
    while i < s.len() {
        n[i] = s[i];
        i += 1;
    }
    n
}

impl Mic {
    fn register(&'static self) {
        if !self.registered.swap(true, Ordering::AcqRel) {
            capture::register(capture::BLUETOOTH, &self.desc);
        }
    }
}

unsafe extern "C" fn mic_capture(_ctx: *mut c_void, on: u32) -> Status {
    // Opening the link waits for the controller: not in the capture thread.
    let _ = crate::task::spawn("bt-sco-open", move || if on != 0 { open_sco() } else { close_sco() });
    OK
}

unsafe extern "C" fn mic_read(_ctx: *mut c_void, samples: *mut i16, frames: usize) -> Status {
    if MIC_IN.lock().is_empty() && SCO.lock().is_some() {
        MIC_WAKE.wait(Some(20));
    }
    let mut m = MIC_IN.lock();
    let n = frames.min(m.len());
    for i in 0..n {
        // SAFETY: the capture thread gives room for `frames` samples.
        unsafe { *samples.add(i) = m.pop_front().unwrap_or(0) };
    }
    n as Status
}
