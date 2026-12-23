//! A2DP (Advanced Audio Distribution Profile 1.3) as a source: the sound
//! of justOS to Bluetooth headphones and speakers.
//!
//! AVDTP (1.3) runs on two L2CAP channels to PSM 25: signalling first,
//! then the media transport. We find the device's sink with SDP, then ask
//! (as the initiator): DISCOVER, GET_CAPABILITIES, SET_CONFIGURATION,
//! OPEN, the media channel, and START when there is sound to play (SUSPEND
//! a few seconds after it stops). Headphones that connect by themselves
//! ask the same of us: we answer as the acceptor, with one stream end
//! point (SEID 1, an SBC source).
//!
//! Once the media channel is open the headphones become a sound output
//! ([`crate::dev::audio::register_kernel`]) and take the place of the
//! speakers; when they go, the sound goes back. The mixer writes to
//! [`Out`]; the `bt-a2dp` thread encodes SBC frames (`justsbc`) and sends
//! them in RTP packets as large as the channel's MTU allows. One device
//! plays at a time.

use super::l2cap;
use super::{addr_text, changed, sdp, ST};
use crate::dev::audio::{self, KernelOutput};
use crate::sync::{IrqLock, Mutex};
use crate::task::{Event, WaitQueue};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use justsbc::{Config, Encoder, Mode};

// Signals (AVDTP 8.5).
const DISCOVER: u8 = 0x01;
const GET_CAPABILITIES: u8 = 0x02;
const SET_CONFIGURATION: u8 = 0x03;
const GET_CONFIGURATION: u8 = 0x04;
const RECONFIGURE: u8 = 0x05;
const OPEN: u8 = 0x06;
const START: u8 = 0x07;
const CLOSE: u8 = 0x08;
const SUSPEND: u8 = 0x09;
const ABORT: u8 = 0x0A;
const GET_ALL_CAPABILITIES: u8 = 0x0C;
const DELAY_REPORT: u8 = 0x0D;

// Message types.
const COMMAND: u8 = 0;
const GENERAL_REJECT: u8 = 1;
const ACCEPT: u8 = 2;

// Service categories.
const MEDIA_TRANSPORT: u8 = 1;
const MEDIA_CODEC: u8 = 7;
const AUDIO: u8 = 0;
const SBC: u8 = 0;

// Error codes.
const BAD_ACP_SEID: u8 = 0x12;
const SEP_IN_USE: u8 = 0x13;
const NOT_SUPPORTED_COMMAND: u8 = 0x19;
const BAD_STATE: u8 = 0x31;
const INVALID_CODEC_TYPE: u8 = 0xC1;
const NOT_SUPPORTED_SUBBANDS: u8 = 0xC8;
const INVALID_CODEC_PARAMETER: u8 = 0x29;

/// Our stream end point: an SBC source.
const OUR_SEID: u8 = 1;
/// What we encode: 16, 32, 44.1 and 48 kHz; every channel mode; 4 to 16
/// blocks; 8 subbands; both allocations; bitpool 2 to 53.
const OUR_SBC: [u8; 4] = [0xFF, 0xF7, 2, 53];

/// Media packets queued for the controller beyond which more are dropped
/// (the link is slower than the sound: better a gap than a growing delay).
const MAX_WAITING: usize = 24;
/// Silence after which the stream is suspended (ms).
const IDLE_MS: u64 = 3000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Idle,
    Configured,
    Open,
    Streaming,
}

struct Session {
    handle: u16,
    /// Our ends of the signalling and media channels.
    sig: u16,
    media: Option<u16>,
    /// The other side's stream end point.
    peer_seid: u8,
    /// The SBC configuration in use (the four bytes of the codec element).
    sbc: Option<[u8; 4]>,
    state: State,
    label: u8,
    output: Option<usize>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// Answers to our commands: (label, signal, message type, parameters).
static REPLIES: IrqLock<VecDeque<(u8, u8, u8, Vec<u8>)>> = IrqLock::new(VecDeque::new());
static REPLY_WAKE: WaitQueue = WaitQueue::new();
/// Changes with each output: the `bt-a2dp` thread of an old one stops.
static GEN: AtomicU64 = AtomicU64::new(0);

// ----------------------------------------------------------------------------
// SBC configurations

/// The configuration we pick from what the sink can do (its codec
/// element), or the error code that says why there is none.
fn choose(caps: &[u8]) -> Result<[u8; 4], u8> {
    let &[a, b, min, max] = caps.get(..4).ok_or(INVALID_CODEC_PARAMETER)? else { return Err(INVALID_CODEC_PARAMETER) };
    let pick = |v: u8, order: &[u8]| order.iter().copied().find(|bit| v & bit != 0);
    let rate = pick(a, &[0x10, 0x20, 0x40, 0x80]).ok_or(0xC4u8)?;
    let mode = pick(a, &[0x01, 0x02, 0x04, 0x08]).ok_or(0xC6u8)?;
    let blocks = pick(b, &[0x10, 0x20, 0x40, 0x80]).ok_or(0xDEu8)?;
    if b & 0x04 == 0 {
        return Err(NOT_SUPPORTED_SUBBANDS);
    }
    let alloc = pick(b, &[0x01, 0x02]).ok_or(0xCAu8)?;
    // A2DP's "high quality": 53 at 44.1 kHz, 51 at 48 kHz (joint stereo).
    let ours = if rate == 0x10 { 51 } else { 53 };
    let max = max.min(ours);
    let min = min.max(2);
    if min > max {
        return Err(0xCB);
    }
    Ok([rate | mode, blocks | 0x04 | alloc, min, max])
}

/// A configuration the sink chose for us: one choice in each field, ours.
fn check(c: &[u8]) -> Result<[u8; 4], u8> {
    let &[a, b, min, max] = c.get(..4).ok_or(INVALID_CODEC_PARAMETER)? else { return Err(INVALID_CODEC_PARAMETER) };
    let one = |v: u8| v.count_ones() == 1;
    if !one(a & 0xF0) || !one(a & 0x0F) || !one(b & 0xF0) || !one(b & 0x03) {
        return Err(INVALID_CODEC_PARAMETER);
    }
    if b & 0x0C != 0x04 {
        return Err(NOT_SUPPORTED_SUBBANDS);
    }
    if min < 2 || min > max || max > 250 {
        return Err(0xCB);
    }
    Ok([a, b, min, max])
}

/// The encoder's configuration for the codec element `c`.
fn sbc_config(c: &[u8; 4]) -> Config {
    let rate = match c[0] & 0xF0 {
        0x80 => 16000,
        0x40 => 32000,
        0x20 => 44100,
        _ => 48000,
    };
    let mode = match c[0] & 0x0F {
        0x08 => Mode::Mono,
        0x04 => Mode::DualChannel,
        0x02 => Mode::Stereo,
        _ => Mode::JointStereo,
    };
    let blocks = match c[1] & 0xF0 {
        0x80 => 4,
        0x40 => 8,
        0x20 => 12,
        _ => 16,
    };
    Config { rate, mode, blocks, snr: c[1] & 0x03 == 0x02, bitpool: c[3] }
}

/// Media transport and SBC with codec element `sbc`, as capabilities.
fn caps(sbc: &[u8; 4]) -> Vec<u8> {
    let mut v = alloc::vec![MEDIA_TRANSPORT, 0, MEDIA_CODEC, 6, AUDIO << 4, SBC];
    v.extend_from_slice(sbc);
    v
}

/// The SBC codec element in a list of capabilities. Err: the category and
/// the error code to reject it with.
fn sbc_in(mut c: &[u8]) -> Result<Vec<u8>, (u8, u8)> {
    while c.len() >= 2 {
        let (cat, len) = (c[0], c[1] as usize);
        let Some(info) = c.get(2..2 + len) else { return Err((cat, 0x11)) };
        if cat == MEDIA_CODEC {
            if info.len() < 2 || info[0] >> 4 != AUDIO || info[1] != SBC {
                return Err((MEDIA_CODEC, INVALID_CODEC_TYPE));
            }
            return Ok(info[2..].to_vec());
        }
        c = &c[2 + len..];
    }
    Err((MEDIA_CODEC, INVALID_CODEC_TYPE))
}

// ----------------------------------------------------------------------------
// Signalling

fn send(handle: u16, sig: u16, label: u8, kind: u8, signal: u8, params: &[u8]) -> bool {
    let mut p = Vec::with_capacity(2 + params.len());
    p.push(label << 4 | kind);
    p.push(signal);
    p.extend_from_slice(params);
    l2cap::chan_send(handle, sig, &p)
}

/// Sends command `signal` and waits for its answer: the parameters if
/// accepted, else the error code.
fn request(signal: u8, params: &[u8]) -> Result<Vec<u8>, u8> {
    let (handle, sig, label) = {
        let mut s = SESSION.lock();
        let x = s.as_mut().ok_or(BAD_STATE)?;
        x.label = (x.label + 1) & 0x0F;
        (x.handle, x.sig, x.label)
    };
    REPLIES.lock().retain(|r| r.0 != label);
    if !send(handle, sig, label, COMMAND, signal, params) {
        return Err(BAD_STATE);
    }
    let r = REPLY_WAKE.wait_for_timeout(if signal == START { 3000 } else { 5000 }, || {
        let mut q = REPLIES.lock();
        let i = q.iter().position(|r| r.0 == label && r.1 == signal)?;
        q.remove(i)
    });
    match r {
        Some((_, _, ACCEPT, p)) => Ok(p),
        Some((_, _, GENERAL_REJECT, _)) => Err(NOT_SUPPORTED_COMMAND),
        Some((_, _, _, p)) => Err(p.last().copied().unwrap_or(BAD_STATE)),
        None => Err(0xFF),
    }
}

/// An AVDTP packet on channel `local` of link `handle`.
pub fn receive(handle: u16, local: u16, p: &[u8]) {
    let sig = SESSION.lock().as_ref().is_some_and(|s| s.handle == handle && s.sig == local);
    // Media from a sink, or signalling fragments (our signals are short):
    // nothing for us.
    if !sig || p.len() < 2 || (p[0] >> 2) & 3 != 0 {
        return;
    }
    let (label, kind, signal) = (p[0] >> 4, p[0] & 3, p[1] & 0x3F);
    if kind != COMMAND {
        let mut q = REPLIES.lock();
        if q.len() >= 16 {
            q.pop_front();
        }
        q.push_back((label, signal, kind, p[2..].to_vec()));
        drop(q);
        REPLY_WAKE.notify_all();
        return;
    }
    let (reply, closed) = command(signal, &p[2..]);
    match reply {
        Ok(params) => send(handle, local, label, ACCEPT, signal, &params),
        Err(Some(params)) => send(handle, local, label, 3, signal, &params),
        Err(None) => send(handle, local, label, GENERAL_REJECT, signal, &[]),
    };
    if closed {
        stop_output();
    }
}

/// The answer to a command of the other side (as the acceptor): accepted
/// with these parameters, rejected with these (or a general reject); and
/// whether the stream closed.
fn command(signal: u8, p: &[u8]) -> (Result<Vec<u8>, Option<Vec<u8>>>, bool) {
    let mut guard = SESSION.lock();
    let Some(s) = guard.as_mut() else { return (Err(None), false) };
    let seid = p.first().map_or(0, |b| b >> 2);
    let reject = |e: u8| Err(Some(alloc::vec![e]));
    let r = match signal {
        DISCOVER => Ok(alloc::vec![OUR_SEID << 2 | ((s.state != State::Idle) as u8) << 1, AUDIO << 4]),
        GET_CAPABILITIES | GET_ALL_CAPABILITIES if seid != OUR_SEID => reject(BAD_ACP_SEID),
        GET_CAPABILITIES | GET_ALL_CAPABILITIES => Ok(caps(&OUR_SBC)),
        SET_CONFIGURATION if seid != OUR_SEID => Err(Some(alloc::vec![0, BAD_ACP_SEID])),
        SET_CONFIGURATION if s.state != State::Idle => Err(Some(alloc::vec![0, SEP_IN_USE])),
        SET_CONFIGURATION => match sbc_in(p.get(2..).unwrap_or(&[])).and_then(|c| check(&c).map_err(|e| (MEDIA_CODEC, e))) {
            Ok(c) => {
                s.peer_seid = p.get(1).map_or(1, |b| b >> 2);
                s.sbc = Some(c);
                s.state = State::Configured;
                crate::info!("bt", "A2DP: configured by the device: {:?}", sbc_config(&c));
                Ok(Vec::new())
            }
            Err((cat, e)) => Err(Some(alloc::vec![cat, e])),
        },
        GET_CONFIGURATION => match s.sbc {
            Some(c) if seid == OUR_SEID => Ok(caps(&c)),
            _ => reject(BAD_STATE),
        },
        RECONFIGURE => Err(Some(alloc::vec![MEDIA_CODEC, NOT_SUPPORTED_COMMAND])),
        OPEN if s.state == State::Configured => {
            s.state = State::Open;
            Ok(Vec::new())
        }
        OPEN => reject(BAD_STATE),
        START if matches!(s.state, State::Open | State::Streaming) => {
            s.state = State::Streaming;
            PCM_WAKE.signal();
            Ok(Vec::new())
        }
        SUSPEND if matches!(s.state, State::Open | State::Streaming) => {
            s.state = State::Open;
            Ok(Vec::new())
        }
        START | SUSPEND => Err(Some(alloc::vec![OUR_SEID << 2, BAD_STATE])),
        CLOSE | ABORT => {
            s.state = State::Idle;
            s.sbc = None;
            return (Ok(Vec::new()), true);
        }
        DELAY_REPORT => Ok(Vec::new()),
        _ => Err(None),
    };
    (r, false)
}

// ----------------------------------------------------------------------------
// Channels and links

/// The other side opened an AVDTP channel: the signalling channel, or,
/// once the stream is open, its media channel.
pub fn channel_opened(handle: u16, local: u16) {
    let mut guard = SESSION.lock();
    match guard.as_mut() {
        None => {
            *guard = Some(Session { handle, sig: local, media: None, peer_seid: 1, sbc: None, state: State::Idle, label: 0, output: None });
            crate::info!("bt", "A2DP: signalling opened by the device");
        }
        Some(s) if s.handle == handle && s.media.is_none() && s.state == State::Open => {
            s.media = Some(local);
            drop(guard);
            start_output(handle);
        }
        Some(_) => {}
    }
}

/// Channel `local` of an AVDTP session closed.
pub fn channel_closed(handle: u16, local: u16) {
    let mut guard = SESSION.lock();
    let Some(s) = guard.as_mut().filter(|s| s.handle == handle) else { return };
    if s.sig == local {
        let output = s.output.take();
        *guard = None;
        drop(guard);
        end_output(handle, output);
    } else if s.media == Some(local) {
        s.media = None;
        s.state = State::Idle;
        s.sbc = None;
        drop(guard);
        stop_output();
    }
}

/// Link `handle` went (None: every link, the controller went).
pub fn link_gone(handle: Option<u16>) {
    let mut guard = SESSION.lock();
    let Some(s) = guard.as_ref() else { return };
    if handle.is_some_and(|h| h != s.handle) {
        return;
    }
    let (h, output) = (s.handle, s.output);
    *guard = None;
    drop(guard);
    end_output(h, output);
}

/// Connects the A2DP sink of the device on link `handle` (secured): finds
/// it with SDP, configures and opens a stream, and makes it the sound
/// output.
pub fn connect(handle: u16) -> Result<(), String> {
    {
        let s = SESSION.lock();
        match s.as_ref() {
            Some(s) if s.handle == handle && s.media.is_some() => return Ok(()),
            Some(s) if s.handle != handle => return Err("un altro dispositivo audio è già collegato".to_string()),
            _ => {}
        }
    }
    let psm = sdp::a2dp_sink(handle).ok_or("il dispositivo non riceve audio (A2DP)")?;
    // The device may have opened signalling while we asked SDP.
    let theirs = SESSION.lock().as_ref().is_some_and(|s| s.handle == handle);
    let mut opened = None;
    if !theirs {
        let sig = l2cap::open(handle, psm)?;
        opened = Some(sig);
        *SESSION.lock() = Some(Session { handle, sig, media: None, peer_seid: 0, sbc: None, state: State::Idle, label: 0, output: None });
    }
    let r = handshake(handle, psm);
    if let Err(e) = &r {
        crate::warn!("bt", "A2DP: {e}");
        if let Some(sig) = opened {
            let output = {
                let mut s = SESSION.lock();
                let o = s.as_mut().and_then(|s| s.output.take());
                *s = None;
                o
            };
            end_output(handle, output);
            l2cap::close(handle, sig);
        }
    }
    r
}

/// DISCOVER, GET_CAPABILITIES, SET_CONFIGURATION, OPEN, the media channel.
fn handshake(handle: u16, psm: u16) -> Result<(), String> {
    if SESSION.lock().as_ref().is_some_and(|s| s.state != State::Idle) {
        // The device is configuring the stream itself: wait for it.
        let ok =
            super::wait(10_000, |_| Some(()).filter(|_| SESSION.try_lock().is_some_and(|s| s.as_ref().is_some_and(|s| s.media.is_some()))));
        return ok.ok_or_else(|| "il dispositivo non apre lo stream audio".to_string());
    }
    let seps = request(DISCOVER, &[]).map_err(|e| format!("il dispositivo non elenca i suoi stream (codice {e:02x})"))?;
    // Sinks for audio not in use.
    let sinks: Vec<u8> =
        seps.chunks_exact(2).filter(|e| e[0] & 0x02 == 0 && e[1] >> 4 == AUDIO && e[1] & 0x08 != 0).map(|e| e[0] >> 2).collect();
    let mut chosen = None;
    for &seid in &sinks {
        let Ok(c) = request(GET_CAPABILITIES, &[seid << 2]) else { continue };
        if let Ok(cfg) = sbc_in(&c).map_err(|_| 0).and_then(|sbc| choose(&sbc)) {
            chosen = Some((seid, cfg));
            break;
        }
    }
    let (seid, cfg) = chosen.ok_or("nessuno stream SBC libero sul dispositivo")?;
    let mut p = alloc::vec![seid << 2, OUR_SEID << 2];
    p.extend_from_slice(&caps(&cfg));
    request(SET_CONFIGURATION, &p).map_err(|e| format!("configurazione audio rifiutata (codice {e:02x})"))?;
    if let Some(s) = SESSION.lock().as_mut() {
        s.peer_seid = seid;
        s.sbc = Some(cfg);
        s.state = State::Configured;
    }
    crate::info!("bt", "A2DP: stream {seid} configured: {:?}", sbc_config(&cfg));
    request(OPEN, &[seid << 2]).map_err(|e| format!("il dispositivo non apre lo stream (codice {e:02x})"))?;
    if let Some(s) = SESSION.lock().as_mut() {
        s.state = State::Open;
    }
    let media = l2cap::open(handle, psm)?;
    match SESSION.lock().as_mut() {
        Some(s) if s.handle == handle => s.media = Some(media),
        _ => return Err("collegamento audio perso".to_string()),
    }
    start_output(handle);
    Ok(())
}

// ----------------------------------------------------------------------------
// The sound output

/// What the mixer wrote and the sender has not sent yet.
struct Pcm {
    /// Stereo samples, interleaved.
    samples: VecDeque<i16>,
    rate: u32,
    /// When what was sent will have played (uptime, ns).
    sent_until: u64,
    /// The mixer has nothing more: send the rest, however short.
    drain: bool,
}

static PCM: IrqLock<Pcm> = IrqLock::new(Pcm { samples: VecDeque::new(), rate: 48000, sent_until: 0, drain: false });
static PCM_WAKE: Event = Event::new();

/// The headphones, as the mixer sees them.
struct Out;

impl KernelOutput for Out {
    fn write(&self, samples: &[i16], frames: usize) {
        super::hfp::played(samples, frames, PCM.lock().rate);
        let mut p = PCM.lock();
        p.samples.extend(samples.iter().take(frames * 2).copied());
        // At most two seconds: the sender is stuck, the rest goes.
        let max = p.rate as usize * 4;
        if p.samples.len() > max {
            let over = p.samples.len() - max;
            p.samples.drain(..over);
        }
        p.drain = false;
        drop(p);
        PCM_WAKE.signal();
    }

    fn queued(&self) -> usize {
        let p = PCM.lock();
        let now = crate::time::uptime_ns();
        let ahead = p.sent_until.saturating_sub(now) as u128 * p.rate as u128 / 1_000_000_000;
        p.samples.len() / 2 + ahead as usize
    }

    fn drain(&self) {
        PCM.lock().drain = true;
        PCM_WAKE.signal();
    }
}

/// The name the output gets: the device's.
fn device_name(handle: u16) -> String {
    let st = ST.lock();
    let Some(addr) = st.conns.iter().find(|c| c.handle == handle).map(|c| c.addr) else { return "Cuffie Bluetooth".to_string() };
    st.devices.iter().find(|d| d.addr == addr).map(|d| d.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| addr_text(&addr))
}

/// The media channel is open: the headphones become the sound output.
fn start_output(handle: u16) {
    let Some(cfg) = SESSION.lock().as_ref().and_then(|s| s.sbc) else { return };
    let cfg = sbc_config(&cfg);
    {
        let mut p = PCM.lock();
        p.samples.clear();
        p.rate = cfg.rate;
        p.sent_until = 0;
        p.drain = false;
    }
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let name = device_name(handle);
    let index = audio::register_kernel(&name, cfg.rate, 2, Arc::new(Out));
    let old = SESSION.lock().as_mut().and_then(|s| s.output.replace(index));
    if let Some(o) = old {
        audio::remove_output(o);
    }
    if let Some(c) = ST.lock().conns.iter_mut().find(|c| c.handle == handle) {
        c.audio = true;
    }
    crate::info!(
        "bt",
        "A2DP: {name} plays the sound ({} Hz, {:?}, bitpool {}, {} kbit/s)",
        cfg.rate,
        cfg.mode,
        cfg.bitpool,
        cfg.bitrate() / 1000
    );
    if crate::task::spawn("bt-a2dp", move || sender(gen)).is_none() {
        crate::warn!("bt", "A2DP: no thread to send the sound");
    }
    changed();
    crate::dev::input::wake_gui();
}

/// The stream closed (the link stays): the sound goes back.
fn stop_output() {
    let (handle, output) = {
        let mut s = SESSION.lock();
        let Some(s) = s.as_mut() else { return };
        (s.handle, s.output.take())
    };
    end_output(handle, output);
}

fn end_output(handle: u16, output: Option<usize>) {
    GEN.fetch_add(1, Ordering::AcqRel);
    PCM_WAKE.signal();
    if let Some(o) = output {
        audio::remove_output(o);
        crate::info!("bt", "A2DP: stream closed, the sound goes back to the speakers");
    }
    if let Some(c) = ST.lock().conns.iter_mut().find(|c| c.handle == handle) {
        c.audio = false;
    }
    changed();
    crate::dev::input::wake_gui();
}

/// What the sender needs of the session.
struct Snap {
    handle: u16,
    media: Option<u16>,
    peer_seid: u8,
    sbc: [u8; 4],
    state: State,
}

fn snap() -> Option<Snap> {
    let s = SESSION.lock();
    let s = s.as_ref()?;
    Some(Snap { handle: s.handle, media: s.media, peer_seid: s.peer_seid, sbc: s.sbc?, state: s.state })
}

fn set_state(from: State, to: State) {
    if let Some(s) = SESSION.lock().as_mut().filter(|s| s.state == from) {
        s.state = to;
    }
}

/// The `bt-a2dp` thread of output `gen`: SBC frames in RTP packets, as
/// the mixer writes.
fn sender(gen: u64) {
    let mut enc: Option<(Encoder, [u8; 4])> = None;
    let (mut seq, mut ts) = (0u16, 0u32);
    let mut last_sound = crate::time::uptime_ms();
    let mut start_failed = 0u64;
    let (mut packets, mut dropped) = (0u64, 0u64);
    loop {
        PCM_WAKE.wait(Some(250));
        if GEN.load(Ordering::Acquire) != gen {
            return;
        }
        let Some(s) = snap() else { return };
        let Some(media) = s.media else { continue };
        if !l2cap::chan_ready(s.handle, media) {
            continue;
        }
        if enc.as_ref().is_none_or(|e| e.1 != s.sbc) {
            enc = Some((Encoder::new(sbc_config(&s.sbc)), s.sbc));
        }
        let (e, _) = enc.as_mut().unwrap();
        let cfg = *e.config();
        let mtu = l2cap::chan_mtu(s.handle, media).unwrap_or(l2cap::DEFAULT_MTU) as usize;
        // RTP header (12 bytes) and the SBC payload header (1): frames
        // as many as fit, 15 at most.
        let per = (mtu.saturating_sub(13) / cfg.frame_len()).clamp(1, 15);
        let frame_samples = cfg.samples() * 2;
        let mut state = s.state;
        loop {
            let pcm: Vec<i16> = {
                let mut p = PCM.lock();
                let n = if p.samples.len() >= per * frame_samples {
                    per * frame_samples
                } else if p.drain && !p.samples.is_empty() {
                    p.drain = false;
                    p.samples.len()
                } else {
                    break;
                };
                p.samples.drain(..n).collect()
            };
            let now = crate::time::uptime_ms();
            last_sound = now;
            if state != State::Streaming {
                if now.saturating_sub(start_failed) < 1000 {
                    continue;
                }
                match request(START, &[s.peer_seid << 2]) {
                    Ok(_) => {
                        set_state(State::Open, State::Streaming);
                        state = State::Streaming;
                        crate::info!("bt", "A2DP: streaming");
                    }
                    // Already streaming, as far as the device goes.
                    Err(BAD_STATE) if snap().is_some_and(|s| s.state == State::Streaming) => state = State::Streaming,
                    Err(c) => {
                        crate::warn!("bt", "A2DP: START refused (code {c:02x})");
                        start_failed = now;
                        continue;
                    }
                }
            }
            let frames = pcm.len().div_ceil(frame_samples);
            let mut pkt = Vec::with_capacity(13 + frames * cfg.frame_len());
            pkt.extend_from_slice(&[0x80, 96]);
            pkt.extend_from_slice(&seq.to_be_bytes());
            pkt.extend_from_slice(&ts.to_be_bytes());
            pkt.extend_from_slice(&1u32.to_be_bytes());
            pkt.push(frames as u8 & 0x0F);
            for f in pcm.chunks(frame_samples) {
                if cfg.mode == Mode::Mono {
                    let mono: Vec<i16> = f.chunks(2).map(|lr| ((lr[0] as i32 + *lr.get(1).unwrap_or(&lr[0]) as i32) / 2) as i16).collect();
                    e.encode(&mono, &mut pkt);
                } else {
                    e.encode(f, &mut pkt);
                }
            }
            seq = seq.wrapping_add(1);
            ts = ts.wrapping_add((frames * cfg.samples()) as u32);
            if super::acl_waiting(s.handle) > MAX_WAITING {
                dropped += 1;
                if dropped.is_power_of_two() {
                    crate::warn!("bt", "A2DP: the link is slow, {dropped} packets dropped");
                }
            } else if l2cap::chan_send(s.handle, media, &pkt) {
                packets += 1;
                if packets == 1 || packets == 100 {
                    crate::info!("bt", "A2DP: {packets} packets sent ({per} SBC frames of {} bytes each)", cfg.frame_len());
                }
            }
            let dur = (frames * cfg.samples()) as u64 * 1_000_000_000 / cfg.rate as u64;
            let mut p = PCM.lock();
            p.sent_until = p.sent_until.max(crate::time::uptime_ns()) + dur;
        }
        let idle = crate::time::uptime_ms().saturating_sub(last_sound) > IDLE_MS && PCM.lock().samples.is_empty();
        if state == State::Streaming && idle {
            match request(SUSPEND, &[s.peer_seid << 2]) {
                Ok(_) => crate::info!("bt", "A2DP: suspended (silence)"),
                Err(c) => crate::warn!("bt", "A2DP: SUSPEND refused (code {c:02x})"),
            }
            set_state(State::Streaming, State::Open);
        }
    }
}

#[allow(dead_code)]
fn _assert_send() {
    fn is_send<T: Send>() {}
    is_send::<Session>();
}
