//! AVRCP (Audio/Video Remote Control Profile 1.6) beside A2DP: the
//! buttons and the volume of Bluetooth headphones.
//!
//! AVCTP (1.4) runs on one L2CAP channel to PSM 23; each packet carries an
//! AV/C frame. Both sides play both roles:
//! - the headphones' buttons (play, pause, next, previous, louder,
//!   softer) come to us as PASS THROUGH commands: we are the *target*
//!   for them and turn them into the keys a keyboard would send
//!   ([`Key::PlayPause`], [`Key::NextTrack`], [`Key::VolumeUp`]...);
//! - when the headphones have their own volume (absolute volume, AVRCP
//!   1.4), we are the *controller*: the system volume is sent to them
//!   (SET_ABSOLUTE_VOLUME) instead of scaling the samples, and when their
//!   volume changes (their own buttons) they tell us (a VOLUME_CHANGED
//!   notification) and the system volume follows.
//!
//! The channel opens from either side: the headphones usually open it
//! after the A2DP stream, else we open it a moment later.

use super::l2cap::{self, PSM_AVCTP};
use super::ST;
use crate::dev::audio;
use crate::dev::input::{self, Key, KeyEvent};
use crate::sync::{IrqLock, Mutex};
use crate::task::WaitQueue;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// The profile id in every AVCTP packet: A/V remote control.
const PID: [u8; 2] = [0x11, 0x0E];

// Command types and response codes (AV/C).
const CONTROL: u8 = 0x00;
const STATUS: u8 = 0x01;
const NOTIFY: u8 = 0x03;
const NOT_IMPLEMENTED: u8 = 0x08;
const ACCEPTED: u8 = 0x09;
const REJECTED: u8 = 0x0A;
const STABLE: u8 = 0x0C;
const CHANGED: u8 = 0x0D;
const INTERIM: u8 = 0x0F;

/// Subunit: a panel, number 0.
const PANEL: u8 = 9 << 3;

const OP_VENDOR: u8 = 0x00;
const OP_UNIT_INFO: u8 = 0x30;
const OP_SUBUNIT_INFO: u8 = 0x31;
const OP_PASS_THROUGH: u8 = 0x7C;

/// The Bluetooth SIG's company id, on every AVRCP-specific command.
const BT_SIG: [u8; 3] = [0x00, 0x19, 0x58];

// AVRCP PDUs.
const GET_CAPABILITIES: u8 = 0x10;
const REGISTER_NOTIFICATION: u8 = 0x31;
const SET_ABSOLUTE_VOLUME: u8 = 0x50;

const EVENT_PLAYBACK_STATUS: u8 = 0x01;
const EVENT_VOLUME_CHANGED: u8 = 0x0D;

// Errors of a rejected AVRCP PDU.
const INVALID_COMMAND: u8 = 0x00;
const INVALID_PARAMETER: u8 = 0x01;

struct Session {
    handle: u16,
    chan: u16,
    gen: u64,
    /// Our next transaction label.
    label: u8,
    /// The headphones registered for our playback status with this label.
    play_label: Option<u8>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static GEN: AtomicU64 = AtomicU64::new(0);
/// The answers to our commands, and the notifications: (label, frame).
static REPLIES: IrqLock<VecDeque<(u8, Vec<u8>)>> = IrqLock::new(VecDeque::new());
static REPLY_WAKE: WaitQueue = WaitQueue::new();

/// An AVCTP packet with this AV/C frame.
fn packet(label: u8, response: bool, frame: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(3 + frame.len());
    v.push(label << 4 | (response as u8) << 1);
    v.extend_from_slice(&PID);
    v.extend_from_slice(frame);
    v
}

/// An AVRCP-specific frame (vendor dependent, Bluetooth SIG).
fn vendor(ctype: u8, pdu: u8, params: &[u8]) -> Vec<u8> {
    let mut f = alloc::vec![ctype, PANEL, OP_VENDOR];
    f.extend_from_slice(&BT_SIG);
    f.push(pdu);
    f.push(0); // a single packet
    f.extend_from_slice(&(params.len() as u16).to_be_bytes());
    f.extend_from_slice(params);
    f
}

fn send(handle: u16, chan: u16, data: &[u8]) -> bool {
    l2cap::chan_send(handle, chan, data)
}

/// Sends a command of ours: its label.
fn command(frame: &[u8]) -> Option<u8> {
    let (handle, chan, label) = {
        let mut s = SESSION.lock();
        let s = s.as_mut()?;
        let label = s.label;
        s.label = (s.label + 1) & 0x0F;
        (s.handle, s.chan, label)
    };
    send(handle, chan, &packet(label, false, frame)).then_some(label)
}

/// The answer to our command `label` (the frame), within `ms`.
fn reply(label: u8, ms: u64) -> Option<Vec<u8>> {
    REPLY_WAKE.wait_for_timeout(ms, || {
        let mut q = REPLIES.lock();
        let i = q.iter().position(|r| r.0 == label)?;
        q.remove(i).map(|r| r.1)
    })
}

/// The system volume (0-100) as AVRCP's (0-127), and back.
fn to_avrcp(v: u32) -> u8 {
    ((v.min(100) * 127 + 50) / 100) as u8
}

fn from_avrcp(a: u8) -> u32 {
    ((a & 0x7F) as u32 * 100 + 63) / 127
}

fn playing() -> bool {
    audio::progress().3
}

/// A key as a keyboard would give it.
fn key(k: Key) {
    input::remote_key(KeyEvent { key: k, ctrl: false, alt: false, shift: false });
}

/// What a PASS THROUGH operation does when pressed.
fn pressed(op: u8) {
    let (name, k) = match op {
        0x41 => ("volume up", Some(Key::VolumeUp)),
        0x42 => ("volume down", Some(Key::VolumeDown)),
        0x43 => ("mute", Some(Key::Mute)),
        0x44 => ("play", (!playing()).then_some(Key::PlayPause)),
        0x46 | 0x45 => ("pause", playing().then_some(Key::PlayPause)),
        0x4B => ("next", Some(Key::NextTrack)),
        0x4C => ("previous", Some(Key::PrevTrack)),
        _ => {
            crate::info!("bt", "AVRCP: button {op:#04x} from the device");
            return;
        }
    };
    crate::info!("bt", "AVRCP: {name} from the device");
    if let Some(k) = k {
        key(k);
    }
}

/// An AVCTP packet on channel `local` of link `handle`.
pub fn receive(handle: u16, local: u16, p: &[u8]) {
    if !SESSION.lock().as_ref().is_some_and(|s| s.handle == handle && s.chan == local) {
        return;
    }
    // Single packets only: AV/C frames here are short.
    if p.len() < 3 || (p[0] >> 2) & 3 != 0 {
        return;
    }
    let (label, response) = (p[0] >> 4, p[0] & 0x02 != 0);
    if p[1..3] != PID {
        // Invalid profile id: the header alone, IPID set.
        if !response {
            send(handle, local, &[label << 4 | 0x03, p[1], p[2]]);
        }
        return;
    }
    let f = &p[3..];
    if f.len() < 3 {
        return;
    }
    if response {
        let mut q = REPLIES.lock();
        if q.len() >= 16 {
            q.pop_front();
        }
        q.push_back((label, f.to_vec()));
        drop(q);
        REPLY_WAKE.notify_all();
        return;
    }
    let answer = target(label, f);
    if let Some(a) = answer {
        send(handle, local, &packet(label, true, &a));
    }
}

/// Our answer, as the target, to the command frame `f` (label `label`).
fn target(label: u8, f: &[u8]) -> Option<Vec<u8>> {
    let (ctype, subunit, opcode, ops) = (f[0] & 0x0F, f[1], f[2], &f[3..]);
    let with = |code: u8, ops: &[u8]| {
        let mut a = alloc::vec![code, subunit, opcode];
        a.extend_from_slice(ops);
        a
    };
    Some(match opcode {
        OP_UNIT_INFO => with(STABLE, &[0x07, PANEL, BT_SIG[0], BT_SIG[1], BT_SIG[2]]),
        OP_SUBUNIT_INFO => with(STABLE, &[0x07, PANEL, 0xFF, 0xFF, 0xFF]),
        OP_PASS_THROUGH if ops.len() >= 2 => {
            if ops[0] & 0x80 == 0 {
                pressed(ops[0] & 0x7F);
            }
            with(ACCEPTED, ops)
        }
        OP_VENDOR if ops.len() >= 7 && ops[..3] == BT_SIG => {
            let pdu = ops[3];
            let params = ops.get(7..).unwrap_or(&[]);
            match (pdu, ctype) {
                (GET_CAPABILITIES, STATUS) => match params.first() {
                    Some(2) => vendor(STABLE, pdu, &[2, 1, BT_SIG[0], BT_SIG[1], BT_SIG[2]]),
                    Some(3) => vendor(STABLE, pdu, &[3, 1, EVENT_PLAYBACK_STATUS]),
                    _ => vendor(REJECTED, pdu, &[INVALID_PARAMETER]),
                },
                (REGISTER_NOTIFICATION, NOTIFY) if params.first() == Some(&EVENT_PLAYBACK_STATUS) => {
                    if let Some(s) = SESSION.lock().as_mut() {
                        s.play_label = Some(label);
                    }
                    vendor(INTERIM, pdu, &[EVENT_PLAYBACK_STATUS, playing() as u8])
                }
                (REGISTER_NOTIFICATION, NOTIFY) => vendor(REJECTED, pdu, &[INVALID_PARAMETER]),
                (SET_ABSOLUTE_VOLUME, CONTROL) if !params.is_empty() => {
                    let a = params[0] & 0x7F;
                    crate::gui::change_volume(from_avrcp(a));
                    vendor(ACCEPTED, pdu, &[a])
                }
                _ => vendor(REJECTED, pdu, &[INVALID_COMMAND]),
            }
        }
        _ => with(NOT_IMPLEMENTED, ops),
    })
}

/// The other side opened an AVCTP channel.
pub fn channel_opened(handle: u16, local: u16) {
    if start(handle, local) {
        crate::info!("bt", "AVRCP: opened by the device");
    }
}

/// A session on channel `local`, and its controller thread; false if one
/// is there already.
fn start(handle: u16, local: u16) -> bool {
    let gen = {
        let mut s = SESSION.lock();
        if s.is_some() {
            return false;
        }
        let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
        *s = Some(Session { handle, chan: local, gen, label: 0, play_label: None });
        gen
    };
    REPLIES.lock().clear();
    if crate::task::spawn("bt-avrcp", move || controller(gen)).is_none() {
        crate::warn!("bt", "AVRCP: no thread");
    }
    true
}

/// Opens AVRCP to the device on link `handle` after A2DP, unless it does
/// so itself.
pub fn connect(handle: u16) {
    let _ = crate::task::spawn("bt-avrcp-open", move || {
        crate::task::sleep_ms(1000);
        if SESSION.lock().is_some() || !ST.lock().conns.iter().any(|c| c.handle == handle) {
            return;
        }
        match l2cap::open(handle, PSM_AVCTP) {
            Ok(chan) => {
                if start(handle, chan) {
                    crate::info!("bt", "AVRCP: opened");
                } else {
                    l2cap::close(handle, chan);
                }
            }
            Err(e) => crate::info!("bt", "AVRCP: not there ({e})"),
        }
    });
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
}

fn end() {
    if audio::hardware_volume() {
        audio::set_hardware_volume(false);
        crate::info!("bt", "AVRCP: the volume is ours again");
    }
    REPLY_WAKE.notify_all();
}

fn alive(gen: u64) -> bool {
    SESSION.lock().as_ref().is_some_and(|s| s.gen == gen)
}

/// The event list the device's GET_CAPABILITIES answer gives.
fn events(f: &[u8]) -> Vec<u8> {
    // ctype, subunit, opcode, company (3), pdu, packet, length (2), cap id, count, events.
    match f.get(10..) {
        Some([3, n, ev @ ..]) if f[0] & 0x0F == STABLE => ev.iter().take(*n as usize).copied().collect(),
        _ => Vec::new(),
    }
}

/// Our side as the controller: absolute volume if the device has it, and
/// our playback status to the device when it changes.
fn controller(gen: u64) {
    let mut abs = false;
    if let Some(label) = command(&vendor(STATUS, GET_CAPABILITIES, &[3])) {
        if let Some(f) = reply(label, 2000) {
            abs = events(&f).contains(&EVENT_VOLUME_CHANGED);
        }
    }
    let mut vol_label = None;
    if abs {
        vol_label = command(&vendor(NOTIFY, REGISTER_NOTIFICATION, &[EVENT_VOLUME_CHANGED, 0, 0, 0, 0]));
        audio::set_hardware_volume(true);
        crate::info!("bt", "AVRCP: the device keeps the volume (absolute volume)");
    }
    // The system volume last sent or taken from the device.
    let mut synced: Option<u32> = None;
    let mut was_playing = playing();
    while alive(gen) {
        // Answers and notifications.
        let mut got = Vec::new();
        REPLY_WAKE.wait_for_timeout(200, || {
            let mut q = REPLIES.lock();
            got.extend(q.drain(..));
            (!got.is_empty()).then_some(())
        });
        for (label, f) in got {
            let (code, pdu, params) = (f[0] & 0x0F, f.get(6).copied(), f.get(10..).unwrap_or(&[]));
            match (pdu, code, params) {
                (Some(REGISTER_NOTIFICATION), CHANGED, [EVENT_VOLUME_CHANGED, a, ..]) if Some(label) == vol_label => {
                    let v = from_avrcp(*a);
                    crate::info!("bt", "AVRCP: volume {v} from the device");
                    synced = Some(v);
                    crate::gui::change_volume(v);
                    vol_label = command(&vendor(NOTIFY, REGISTER_NOTIFICATION, &[EVENT_VOLUME_CHANGED, 0, 0, 0, 0]));
                }
                (Some(REGISTER_NOTIFICATION), REJECTED | NOT_IMPLEMENTED, _) if Some(label) == vol_label => {
                    vol_label = None;
                }
                _ => {}
            }
        }
        if abs {
            let v = audio::volume();
            if synced != Some(v) {
                synced = Some(v);
                let a = to_avrcp(v);
                if let Some(label) = command(&vendor(CONTROL, SET_ABSOLUTE_VOLUME, &[a])) {
                    crate::info!("bt", "AVRCP: volume {v} to the device ({a}/127)");
                    let _ = label;
                }
            }
        }
        let now = playing();
        if now != was_playing {
            was_playing = now;
            let (target, label) = {
                let mut s = SESSION.lock();
                match s.as_mut() {
                    Some(s) if s.gen == gen => (Some((s.handle, s.chan)), s.play_label.take()),
                    _ => (None, None),
                }
            };
            if let (Some((handle, chan)), Some(label)) = (target, label) {
                send(handle, chan, &packet(label, true, &vendor(CHANGED, REGISTER_NOTIFICATION, &[EVENT_PLAYBACK_STATUS, now as u8])));
            }
        }
    }
}
