//! The USB audio class, versions 1 and 2: what a device's descriptors say
//! about one of its streaming interfaces, the format to take, how many
//! frames go in each isochronous packet, and the sample conversions. A
//! library, so that it is tested on the build machine.
//!
//! A streaming interface (class 1, subclass 2) has one alternate setting
//! per format, each with an isochronous endpoint: OUT for playback, IN for
//! recording. Its class descriptors say the format (Type I PCM: channels,
//! bytes per sample, bits; UAC 1 lists the rates there too) and which
//! terminal of the control interface it is. The control interface holds
//! the terminals and units: the feature unit next to the stream has the
//! mute and volume controls, and in UAC 2 the clock source has the rate.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::vec::Vec;
use justdk::usb::{descriptors, Descriptor, EP_ISOCH};

pub const CLASS_AUDIO: u8 = 1;
pub const SUBCLASS_CONTROL: u8 = 1;
pub const SUBCLASS_STREAMING: u8 = 2;
/// bInterfaceProtocol of UAC 2 interfaces.
pub const PROTOCOL_UAC2: u8 = 0x20;

const CS_INTERFACE: u8 = 0x24;
const CS_ENDPOINT: u8 = 0x25;

// Control interface descriptor subtypes.
const AC_HEADER: u8 = 1;
const AC_INPUT_TERMINAL: u8 = 2;
const AC_OUTPUT_TERMINAL: u8 = 3;
const AC_SELECTOR_UNIT: u8 = 5;
const AC_FEATURE_UNIT: u8 = 6;
const AC_CLOCK_SOURCE: u8 = 0x0A;
const AC_CLOCK_SELECTOR: u8 = 0x0B;
const AC_CLOCK_MULTIPLIER: u8 = 0x0C;

// Streaming interface descriptor subtypes.
const AS_GENERAL: u8 = 1;
const AS_FORMAT_TYPE: u8 = 2;

/// Requests (UAC 1 has GET_* for each attribute; UAC 2 has CUR and RANGE).
pub const SET_CUR: u8 = 0x01;
pub const UAC2_RANGE: u8 = 0x02;
pub const GET_CUR: u8 = 0x81;
pub const GET_MIN: u8 = 0x82;
pub const GET_MAX: u8 = 0x83;
/// Feature unit controls.
pub const FU_MUTE: u8 = 1;
pub const FU_VOLUME: u8 = 2;
/// The sampling frequency control: of the endpoint (UAC 1), of the clock
/// source (UAC 2).
pub const SAMPLING_FREQ: u8 = 1;

/// A terminal that is the USB stream itself.
pub const TERMINAL_STREAMING: u16 = 0x0101;

/// One alternate setting of a streaming interface: a format and its
/// endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Format {
    pub alt: u8,
    /// The data endpoint (address with the direction bit).
    pub endpoint: u8,
    /// Bytes per service interval at most (high-bandwidth packets
    /// included).
    pub max_bytes: u32,
    /// bInterval of the data endpoint.
    pub interval: u8,
    /// Synchronisation type (bits 2-3 of bmAttributes): 1 asynchronous,
    /// 2 adaptive, 3 synchronous.
    pub sync: u8,
    /// An explicit feedback endpoint (asynchronous playback): IN, it says
    /// how fast the device consumes.
    pub feedback: Option<u8>,
    pub channels: u8,
    /// Bytes per sample (2, 3 or 4).
    pub subframe: u8,
    pub bits: u8,
    /// UAC 1: the rates the format lists; a continuous range is
    /// `range` instead. UAC 2 asks the clock source.
    pub rates: Vec<u32>,
    pub range: Option<(u32, u32)>,
    /// UAC 1: the endpoint takes a sampling frequency request.
    pub freq_control: bool,
    /// The terminal of the control interface the stream is.
    pub terminal: u8,
}

/// The mute and volume controls of a feature unit: on which channels (0
/// is the master).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feature {
    pub unit: u8,
    pub mute: Vec<u8>,
    pub volume: Vec<u8>,
}

/// What a streaming interface offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream {
    pub uac2: bool,
    /// The endpoint is IN: a microphone or a line in.
    pub capture: bool,
    /// The control interface's number (where unit requests go).
    pub control: u8,
    pub formats: Vec<Format>,
    /// UAC 2: the clock source the stream's terminal runs on.
    pub clock: Option<u8>,
    pub feature: Option<Feature>,
    /// The type of the terminal at the other end (0x0301 speaker, 0x0302
    /// headphones, 0x0201 microphone, 0x0402 headset...), 0 if unknown.
    pub far_end: u16,
}

/// An entity of the control interface.
#[derive(Clone, Copy, Debug)]
enum Entity<'a> {
    Input { id: u8, kind: u16, clock: u8 },
    Output { id: u8, kind: u16, source: u8, clock: u8 },
    Feature { id: u8, source: u8, d: &'a [u8] },
    Selector { id: u8, first: u8 },
    ClockSource { id: u8 },
    ClockSelector { id: u8, first: u8 },
    ClockMultiplier { id: u8, source: u8 },
}

impl Entity<'_> {
    fn id(&self) -> u8 {
        match *self {
            Entity::Input { id, .. }
            | Entity::Output { id, .. }
            | Entity::Feature { id, .. }
            | Entity::Selector { id, .. }
            | Entity::ClockSource { id }
            | Entity::ClockSelector { id, .. }
            | Entity::ClockMultiplier { id, .. } => id,
        }
    }
}

fn w16(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([d[i], d[i + 1]])
}

fn w24(d: &[u8], i: usize) -> u32 {
    d[i] as u32 | (d[i + 1] as u32) << 8 | (d[i + 2] as u32) << 16
}

fn entity(d: &[u8], uac2: bool) -> Option<Entity<'_>> {
    let n = d.len();
    Some(match d[2] {
        AC_INPUT_TERMINAL if n >= 8 => Entity::Input { id: d[3], kind: w16(d, 4), clock: if uac2 { d[7] } else { 0 } },
        AC_OUTPUT_TERMINAL if n >= 9 => Entity::Output { id: d[3], kind: w16(d, 4), source: d[7], clock: if uac2 { d[8] } else { 0 } },
        AC_FEATURE_UNIT if n >= 6 => Entity::Feature { id: d[3], source: d[4], d },
        AC_SELECTOR_UNIT if n >= 6 => Entity::Selector { id: d[3], first: d[5] },
        AC_CLOCK_SOURCE if uac2 && n >= 4 => Entity::ClockSource { id: d[3] },
        AC_CLOCK_SELECTOR if uac2 && n >= 6 => Entity::ClockSelector { id: d[3], first: d[5] },
        AC_CLOCK_MULTIPLIER if uac2 && n >= 5 => Entity::ClockMultiplier { id: d[3], source: d[4] },
        _ => return None,
    })
}

/// The controls of feature unit descriptor `d`.
fn feature_controls(d: &[u8], uac2: bool) -> Feature {
    let mut f = Feature { unit: d[3], ..Feature::default() };
    if uac2 {
        // bmaControls: 4 bytes per channel from byte 5, then iFeature.
        let count = d.len().saturating_sub(6) / 4;
        for ch in 0..count {
            let c = u32::from_le_bytes([d[5 + ch * 4], d[6 + ch * 4], d[7 + ch * 4], d[8 + ch * 4]]);
            // Each control: 2 bits, 0b11 = host programmable.
            if c & 3 == 3 {
                f.mute.push(ch as u8);
            }
            if c >> 2 & 3 == 3 {
                f.volume.push(ch as u8);
            }
        }
    } else if d.len() >= 7 {
        // bControlSize at 5, bmaControls from 6, then iFeature.
        let size = (d[5] as usize).max(1);
        let count = (d.len() - 7) / size;
        for ch in 0..count {
            let c = d[6 + ch * size];
            if c & 1 != 0 {
                f.mute.push(ch as u8);
            }
            if c & 2 != 0 {
                f.volume.push(ch as u8);
            }
        }
    }
    f
}

/// Reads streaming interface `iface` of configuration `config`.
pub fn parse(config: &[u8], iface: u8) -> Option<Stream> {
    // The control interface before it (its entities), and the stream's
    // alternate settings.
    let mut control: Option<(u8, bool)> = None;
    let mut entities: Vec<Entity<'_>> = Vec::new();
    let mut formats: Vec<Format> = Vec::new();
    let mut uac2 = false;
    // Where the walk is: (interface, alt, class, subclass, protocol).
    let mut at = (0xFF, 0, 0, 0, 0);
    let mut cur: Option<Format> = None;
    let mut pcm = false;
    let mut eps: Vec<(u8, u8, u16, u8)> = Vec::new();
    let finish = |cur: &mut Option<Format>, pcm: bool, eps: &mut Vec<(u8, u8, u16, u8)>, formats: &mut Vec<Format>| {
        if let Some(mut f) = cur.take() {
            let iso = |&&(_, attr, _, _): &&(u8, u8, u16, u8)| attr & 3 == EP_ISOCH;
            // The data endpoint (usage 0), and on playback an IN one for
            // feedback.
            if let Some(&(addr, attr, mps, interval)) = eps.iter().filter(iso).find(|e| e.1 >> 4 & 3 == 0) {
                f.endpoint = addr;
                f.sync = attr >> 2 & 3;
                f.max_bytes = (mps & 0x7FF) as u32 * ((mps >> 11 & 3) as u32 + 1);
                f.interval = interval;
                if addr & 0x80 == 0 {
                    f.feedback = eps.iter().filter(iso).find(|e| e.0 & 0x80 != 0).map(|e| e.0);
                }
                if pcm && f.subframe >= 2 && f.subframe <= 4 && (1..=8).contains(&f.channels) {
                    formats.push(f);
                }
            }
        }
        eps.clear();
    };
    for d in descriptors(config) {
        match d {
            Descriptor::Interface(i) => {
                if at.0 == iface {
                    finish(&mut cur, pcm, &mut eps, &mut formats);
                }
                at = (i.number, i.alternate, i.class, i.subclass, i.protocol);
                if i.class == CLASS_AUDIO && i.subclass == SUBCLASS_CONTROL && i.number < iface && i.alternate == 0 {
                    // A newer control interface before the stream: its
                    // entities are the ones that count.
                    control = Some((i.number, i.protocol == PROTOCOL_UAC2));
                    entities.clear();
                }
                if i.number == iface && i.class == CLASS_AUDIO && i.subclass == SUBCLASS_STREAMING {
                    uac2 = i.protocol == PROTOCOL_UAC2;
                    pcm = false;
                    cur = (i.endpoints > 0).then(|| Format {
                        alt: i.alternate,
                        endpoint: 0,
                        max_bytes: 0,
                        interval: 1,
                        sync: 0,
                        feedback: None,
                        channels: 0,
                        subframe: 0,
                        bits: 0,
                        rates: Vec::new(),
                        range: None,
                        freq_control: false,
                        terminal: 0,
                    });
                }
            }
            Descriptor::Endpoint(e) if at.0 == iface && cur.is_some() => eps.push((e.address, e.attributes, e.max_packet, e.interval)),
            Descriptor::Other(CS_INTERFACE, b) if b.len() >= 3 => {
                if Some(at.0) == control.map(|c| c.0) && at.2 == CLASS_AUDIO && at.3 == SUBCLASS_CONTROL {
                    let v2 = control.is_some_and(|c| c.1) || (b[2] == AC_HEADER && b.len() >= 5 && w16(b, 3) >= 0x0200);
                    if let Some((n, _)) = control {
                        control = Some((n, v2));
                    }
                    if let Some(e) = entity(b, v2) {
                        entities.push(e);
                    }
                } else if at.0 == iface {
                    let Some(f) = cur.as_mut() else { continue };
                    match b[2] {
                        AS_GENERAL if uac2 && b.len() >= 11 => {
                            f.terminal = b[3];
                            // bFormatType 1, bmFormats bit 0: PCM.
                            pcm = b[5] == 1 && b[6] & 1 != 0;
                            f.channels = b[10];
                        }
                        AS_GENERAL if !uac2 && b.len() >= 7 => {
                            f.terminal = b[3];
                            pcm = w16(b, 5) == 1;
                        }
                        AS_FORMAT_TYPE if uac2 && b.len() >= 6 && b[3] == 1 => {
                            f.subframe = b[4];
                            f.bits = b[5];
                        }
                        AS_FORMAT_TYPE if !uac2 && b.len() >= 8 && b[3] == 1 => {
                            f.channels = b[4];
                            f.subframe = b[5];
                            f.bits = b[6];
                            let n = b[7] as usize;
                            if n == 0 && b.len() >= 14 {
                                f.range = Some((w24(b, 8), w24(b, 11)));
                            }
                            for k in 0..n {
                                if b.len() >= 11 + k * 3 {
                                    f.rates.push(w24(b, 8 + k * 3));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Descriptor::Other(CS_ENDPOINT, b) if at.0 == iface && b.len() >= 4 && b[2] == 1 => {
                if let Some(f) = cur.as_mut() {
                    // UAC 1: bmAttributes bit 0, a sampling frequency
                    // control (only the data endpoint has this descriptor).
                    f.freq_control |= !uac2 && b[3] & 1 != 0;
                }
            }
            _ => {}
        }
    }
    if at.0 == iface {
        finish(&mut cur, pcm, &mut eps, &mut formats);
    }
    let (control, v2) = control?;
    let uac2 = uac2 || v2;
    let first = formats.first()?;
    let capture = first.endpoint & 0x80 != 0;
    let find = |id: u8| entities.iter().find(|e| e.id() == id).copied();
    let terminal = find(first.terminal);
    // The clock the stream's terminal runs on, through selectors (their
    // first input) and multipliers.
    let mut clock = None;
    if uac2 {
        let mut id = match terminal {
            Some(Entity::Input { clock, .. }) | Some(Entity::Output { clock, .. }) => clock,
            _ => 0,
        };
        for _ in 0..8 {
            match find(id) {
                Some(Entity::ClockSource { id }) => {
                    clock = Some(id);
                    break;
                }
                Some(Entity::ClockSelector { first, .. }) => id = first,
                Some(Entity::ClockMultiplier { source, .. }) => id = source,
                _ => break,
            }
        }
    }
    // The feature unit next to the stream: after the input terminal on
    // playback, before the output terminal on recording; and the terminal
    // at the other end.
    let mut feature = None;
    let mut far_end = 0;
    if capture {
        let mut id = match terminal {
            Some(Entity::Output { source, .. }) => source,
            _ => 0,
        };
        for _ in 0..8 {
            match find(id) {
                Some(Entity::Feature { source, d, .. }) => {
                    feature.get_or_insert_with(|| feature_controls(d, uac2));
                    id = source;
                }
                Some(Entity::Selector { first, .. }) => id = first,
                Some(Entity::Input { kind, .. }) => {
                    far_end = kind;
                    break;
                }
                _ => break,
            }
        }
    } else {
        let mut id = first.terminal;
        for _ in 0..8 {
            let next = entities.iter().find(|e| match **e {
                Entity::Feature { source, .. } | Entity::Output { source, .. } => source == id,
                _ => false,
            });
            match next.copied() {
                Some(Entity::Feature { id: f, d, .. }) => {
                    feature.get_or_insert_with(|| feature_controls(d, uac2));
                    id = f;
                }
                Some(Entity::Output { kind, .. }) => {
                    far_end = kind;
                    break;
                }
                _ => break,
            }
        }
    }
    Some(Stream { uac2, capture, control, formats, clock, feature, far_end })
}

/// UAC 2: the rates of a RANGE answer of the sampling frequency control
/// (wNumSubRanges, then min, max, resolution in 4 bytes each).
pub fn parse_ranges(b: &[u8]) -> Vec<(u32, u32, u32)> {
    if b.len() < 2 {
        return Vec::new();
    }
    let n = w16(b, 0) as usize;
    let d = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    (0..n).filter(|k| 2 + k * 12 + 12 <= b.len()).map(|k| (d(2 + k * 12), d(6 + k * 12), d(10 + k * 12))).collect()
}

/// The rates, in the order they are preferred: the kernel converts any.
pub const PREFERRED_RATES: [u32; 6] = [48_000, 44_100, 96_000, 32_000, 88_200, 192_000];

/// The rate to run at, of those `offered` says the device has.
pub fn pick_rate(offered: impl Fn(u32) -> bool, all: &[u32]) -> Option<u32> {
    PREFERRED_RATES.iter().copied().find(|&r| offered(r)).or_else(|| all.iter().copied().filter(|r| (8000..=192_000).contains(r)).max())
}

/// Whether a UAC 1 format plays at `rate`.
pub fn format_has_rate(f: &Format, rate: u32) -> bool {
    f.rates.contains(&rate) || f.range.is_some_and(|(lo, hi)| (lo..=hi).contains(&rate))
}

/// Whether a UAC 2 clock runs at `rate`.
pub fn ranges_have_rate(ranges: &[(u32, u32, u32)], rate: u32) -> bool {
    ranges.iter().any(|&(lo, hi, res)| rate >= lo && rate <= hi && (res == 0 || (rate - lo).is_multiple_of(res)))
}

/// The format to take: stereo before others, 16-bit samples before wider
/// ones, more room per packet last. `rate_ok` says whether a format can
/// run at a rate the kernel likes (UAC 1; for UAC 2 the clock decides).
pub fn choose(formats: &[Format], rate_ok: impl Fn(&Format) -> bool) -> Option<&Format> {
    formats.iter().max_by_key(|f| {
        let ch = match f.channels {
            2 => 3,
            1 => 1,
            _ => 2,
        };
        let size = match f.subframe {
            2 => 3,
            3 => 2,
            _ => 1,
        };
        (rate_ok(f) as u8, ch, size, f.max_bytes)
    })
}

/// How long a service interval of an isochronous endpoint is, in µs.
pub fn period_us(high_speed: bool, interval: u8) -> u32 {
    let exp = interval.clamp(1, 16) as u32 - 1;
    if high_speed { 125 << exp } else { 1000 << exp.min(5) }
}

/// Frames per packet, as 16.16 fixed point, of `rate` over `period_us`.
pub fn nominal_q16(rate: u32, period_us: u32) -> u32 {
    ((rate as u64 * period_us as u64 * 65536) / 1_000_000) as u32
}

/// How many frames go in each packet: the nominal rate, or what the
/// device's feedback says, with the fractions carried over.
#[derive(Clone, Copy, Debug)]
pub struct Pacer {
    pub q16: u32,
    acc: u32,
}

impl Pacer {
    pub fn new(q16: u32) -> Pacer {
        Pacer { q16, acc: 0 }
    }

    /// Frames for the next packet, `max` at most.
    pub fn next(&mut self, max: u32) -> u32 {
        self.acc += self.q16;
        let n = self.acc >> 16;
        self.acc &= 0xFFFF;
        n.min(max)
    }
}

/// A feedback packet's rate, as frames per data packet in 16.16. Full
/// speed devices send 10.14 in 3 bytes per frame (1 ms); high speed ones
/// 16.16 in 4 bytes per microframe, though some send 10.14 there too:
/// the reading closest to `nominal` (frames per data packet, 16.16) wins,
/// within a quarter of it.
pub fn feedback_q16(data: &[u8], high_speed: bool, period_us: u32, nominal: u32) -> Option<u32> {
    let raw = match data.len() {
        3 => w24(data, 0) as u64,
        n if n >= 4 => u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as u64,
        _ => return None,
    };
    let unit = if high_speed { 125 } else { 1000 };
    let per = period_us as u64 / unit;
    let readings = [raw << 2, raw];
    let best = readings.iter().map(|r| r * per).min_by_key(|r| r.abs_diff(nominal as u64))?;
    (best.abs_diff(nominal as u64) <= nominal as u64 / 4).then_some(best as u32)
}

/// Writes 16-bit samples as `subframe`-byte ones (the top bytes).
pub fn encode(samples: &[i16], subframe: u8, out: &mut Vec<u8>) {
    for &s in samples {
        let b = s.to_le_bytes();
        match subframe {
            3 => out.extend_from_slice(&[0, b[0], b[1]]),
            4 => out.extend_from_slice(&[0, 0, b[0], b[1]]),
            _ => out.extend_from_slice(&b),
        }
    }
}

/// Reads `subframe`-byte samples as 16-bit ones (their top bytes).
pub fn decode(data: &[u8], subframe: u8, out: &mut Vec<i16>) {
    let n = subframe.clamp(2, 4) as usize;
    for c in data.chunks_exact(n) {
        out.push(i16::from_le_bytes([c[n - 2], c[n - 1]]));
    }
}

/// A byte ring of fixed size, for the sound between the kernel and the
/// isochronous stream.
pub struct Ring {
    buf: Vec<u8>,
    head: usize,
    len: usize,
}

impl Ring {
    pub fn new(size: usize) -> Ring {
        Ring { buf: alloc::vec![0; size.max(1)], head: 0, len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn room(&self) -> usize {
        self.buf.len() - self.len
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// Appends as much of `data` as fits; returns how much.
    pub fn push(&mut self, data: &[u8]) -> usize {
        let n = data.len().min(self.room());
        let size = self.buf.len();
        let mut at = (self.head + self.len) % size;
        for &b in &data[..n] {
            self.buf[at] = b;
            at = if at + 1 == size { 0 } else { at + 1 };
        }
        self.len += n;
        n
    }

    /// Takes up to `out.len()` bytes, the oldest first; returns how many.
    pub fn pop(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.len);
        let size = self.buf.len();
        for o in out[..n].iter_mut() {
            *o = self.buf[self.head];
            self.head = if self.head + 1 == size { 0 } else { self.head + 1 };
        }
        self.len -= n;
        n
    }

    /// Drops the oldest `n` bytes.
    pub fn skip(&mut self, n: usize) {
        let n = n.min(self.len);
        self.head = (self.head + n) % self.buf.len();
        self.len -= n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QEMU's usb-audio: UAC 1, a speaker behind a feature unit, 48 kHz
    /// stereo 16-bit on endpoint 1 OUT (adaptive).
    fn uac1() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&[9, 4, 0, 0, 0, 1, 1, 0, 0]);
        d.extend_from_slice(&[9, 0x24, 1, 0x00, 0x01, 0x27, 0, 1, 1]); // header 1.00, stream 1
        d.extend_from_slice(&[12, 0x24, 2, 1, 0x01, 0x01, 0, 2, 3, 0, 0, 0]); // input terminal 1: streaming
        d.extend_from_slice(&[10, 0x24, 6, 2, 1, 1, 0x03, 0, 0, 0]); // feature unit 2: master mute+volume
        d.extend_from_slice(&[9, 0x24, 3, 3, 0x01, 0x03, 0, 2, 0]); // output terminal 3: speaker
        d.extend_from_slice(&[9, 4, 1, 0, 0, 1, 2, 0, 0]);
        d.extend_from_slice(&[9, 4, 1, 1, 1, 1, 2, 0, 0]);
        d.extend_from_slice(&[7, 0x24, 1, 1, 1, 1, 0]); // AS general: terminal 1, PCM
        d.extend_from_slice(&[11, 0x24, 2, 1, 2, 2, 16, 1, 0x80, 0xBB, 0]); // 2 ch, 16 bits, 48000
        d.extend_from_slice(&[9, 5, 0x01, 0x0D, 192, 0, 1, 0, 0]);
        d.extend_from_slice(&[7, 0x25, 1, 1, 0, 0, 0]);
        let mut c = alloc::vec![9, 2, 0, 0, 2, 1, 0, 0x80, 50];
        c.extend_from_slice(&d);
        let n = c.len() as u16;
        c[2..4].copy_from_slice(&n.to_le_bytes());
        c
    }

    /// A UAC 2 headset: a clock source, playback on interface 1 (async,
    /// with feedback), a microphone on interface 2.
    fn uac2() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&[9, 4, 0, 0, 0, 1, 1, 0x20, 0]);
        d.extend_from_slice(&[9, 0x24, 1, 0x00, 0x02, 8, 0x40, 0, 0]); // header 2.00
        d.extend_from_slice(&[8, 0x24, 0x0A, 0x29, 3, 7, 0, 0]); // clock source 0x29
        d.extend_from_slice(&[8, 0x24, 0x0B, 0x28, 1, 0x29, 3, 0]); // clock selector 0x28 -> 0x29
        d.extend_from_slice(&[17, 0x24, 2, 1, 0x01, 0x01, 0, 0x28, 2, 3, 0, 0, 0, 0, 0, 0, 0]); // IT 1 streaming, clock 0x28
        d.extend_from_slice(&[18, 0x24, 6, 2, 1, 0x0F, 0, 0, 0, 0x0C, 0, 0, 0, 0x0C, 0, 0, 0, 0]); // FU 2: mute+vol master, vol ch1, ch2
        d.extend_from_slice(&[12, 0x24, 3, 3, 0x02, 0x04, 0, 2, 0x29, 0, 0, 0]); // OT 3: headset
        d.extend_from_slice(&[17, 0x24, 2, 4, 0x01, 0x02, 0, 0x29, 1, 0, 0, 0, 0, 0, 0, 0, 0]); // IT 4: microphone
        d.extend_from_slice(&[14, 0x24, 6, 5, 4, 0x0F, 0, 0, 0, 0, 0, 0, 0, 0]); // FU 5
        d.extend_from_slice(&[12, 0x24, 3, 6, 0x01, 0x01, 0, 5, 0x29, 0, 0, 0]); // OT 6 streaming
        // Playback.
        d.extend_from_slice(&[9, 4, 1, 0, 0, 1, 2, 0x20, 0]);
        d.extend_from_slice(&[9, 4, 1, 1, 2, 1, 2, 0x20, 0]);
        d.extend_from_slice(&[16, 0x24, 1, 1, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0]);
        d.extend_from_slice(&[6, 0x24, 2, 1, 3, 24]);
        d.extend_from_slice(&[7, 5, 0x01, 0x05, 0x40, 0x02, 1]);
        d.extend_from_slice(&[8, 0x25, 1, 0, 0, 0, 0, 0]);
        d.extend_from_slice(&[7, 5, 0x81, 0x11, 4, 0, 4]);
        d.extend_from_slice(&[9, 4, 1, 2, 2, 1, 2, 0x20, 0]);
        d.extend_from_slice(&[16, 0x24, 1, 1, 0, 1, 1, 0, 0, 0, 2, 3, 0, 0, 0, 0]);
        d.extend_from_slice(&[6, 0x24, 2, 1, 2, 16]);
        d.extend_from_slice(&[7, 5, 0x01, 0x05, 0xC8, 0x00, 1]);
        d.extend_from_slice(&[7, 5, 0x81, 0x11, 4, 0, 4]);
        // Microphone.
        d.extend_from_slice(&[9, 4, 2, 0, 0, 1, 2, 0x20, 0]);
        d.extend_from_slice(&[9, 4, 2, 1, 1, 1, 2, 0x20, 0]);
        d.extend_from_slice(&[16, 0x24, 1, 6, 0, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0]);
        d.extend_from_slice(&[6, 0x24, 2, 1, 2, 16]);
        d.extend_from_slice(&[7, 5, 0x82, 0x05, 0x64, 0, 1]);
        let mut c = alloc::vec![9, 2, 0, 0, 3, 1, 0, 0x80, 50];
        c.extend_from_slice(&d);
        let n = c.len() as u16;
        c[2..4].copy_from_slice(&n.to_le_bytes());
        c
    }

    #[test]
    fn reads_uac1() {
        let s = parse(&uac1(), 1).unwrap();
        assert!(!s.uac2 && !s.capture);
        assert_eq!(s.control, 0);
        assert_eq!(s.formats.len(), 1);
        let f = &s.formats[0];
        assert_eq!((f.alt, f.endpoint, f.max_bytes, f.channels, f.subframe, f.bits), (1, 1, 192, 2, 2, 16));
        assert_eq!(f.rates, [48000]);
        assert!(f.freq_control);
        assert_eq!(f.feedback, None);
        assert_eq!(f.sync, 3);
        assert_eq!(s.feature, Some(Feature { unit: 2, mute: alloc::vec![0], volume: alloc::vec![0] }));
        assert_eq!(s.far_end, 0x0301);
        assert!(parse(&uac1(), 0).is_none());
    }

    #[test]
    fn reads_uac2() {
        let c = uac2();
        let s = parse(&c, 1).unwrap();
        assert!(s.uac2 && !s.capture);
        assert_eq!(s.clock, Some(0x29));
        assert_eq!(s.far_end, 0x0402);
        assert_eq!(s.formats.len(), 2);
        assert_eq!((s.formats[0].subframe, s.formats[0].bits, s.formats[0].max_bytes), (3, 24, 576));
        assert_eq!(s.formats[0].feedback, Some(0x81));
        assert_eq!(s.formats[0].sync, 1);
        assert_eq!(s.feature, Some(Feature { unit: 2, mute: alloc::vec![0], volume: alloc::vec![0, 1, 2] }));
        // 16-bit stereo wins over 24-bit.
        assert_eq!(choose(&s.formats, |_| true).unwrap().alt, 2);
        let m = parse(&c, 2).unwrap();
        assert!(m.capture);
        assert_eq!((m.formats[0].endpoint, m.formats[0].channels), (0x82, 1));
        assert_eq!(m.feature.as_ref().map(|f| f.unit), Some(5));
        assert_eq!(m.far_end, 0x0201);
        assert_eq!(m.clock, Some(0x29));
    }

    #[test]
    fn rates() {
        let mut r = alloc::vec![1u8, 0];
        for v in [44_100u32, 44_100, 0, 48_000, 96_000, 48_000] {
            r.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(parse_ranges(&r).len(), 1);
        r[0] = 2;
        let ranges = parse_ranges(&r);
        assert_eq!(ranges.len(), 2);
        assert!(ranges_have_rate(&ranges, 96_000) && !ranges_have_rate(&ranges, 72_000));
        assert_eq!(pick_rate(|x| ranges_have_rate(&ranges, x), &[]), Some(48_000));
        assert_eq!(pick_rate(|_| false, &[22_050, 11_025]), Some(22_050));
    }

    #[test]
    fn pacing() {
        // 44.1 kHz at full speed: 44 frames, a 45th every tenth packet.
        let mut p = Pacer::new(nominal_q16(44_100, period_us(false, 1)));
        let total: u32 = (0..1000).map(|_| p.next(100)).sum();
        assert_eq!(total, 44_100 - 1);
        assert_eq!(period_us(true, 4), 1000);
        assert_eq!(nominal_q16(48_000, 1000), 48 << 16);
        // Feedback at full speed (10.14): 48.5 frames per ms.
        let fb = (48u32 << 14 | 1 << 13).to_le_bytes();
        assert_eq!(feedback_q16(&fb[..3], false, 1000, 48 << 16), Some(48 << 16 | 1 << 15));
        // High speed, 16.16 per microframe, packets every 1 ms.
        let fb = (6u32 << 16).to_le_bytes();
        assert_eq!(feedback_q16(&fb, true, 1000, 48 << 16), Some(48 << 16));
        // Nonsense is refused.
        assert_eq!(feedback_q16(&[0, 0, 0], false, 1000, 48 << 16), None);
    }

    #[test]
    fn samples() {
        let mut out = Vec::new();
        encode(&[0x1234, -2], 3, &mut out);
        assert_eq!(out, [0, 0x34, 0x12, 0, 0xFE, 0xFF]);
        let mut back = Vec::new();
        decode(&out, 3, &mut back);
        assert_eq!(back, [0x1234, -2]);
        out.clear();
        encode(&[7], 2, &mut out);
        assert_eq!(out, [7, 0]);
    }

    #[test]
    fn ring() {
        let mut r = Ring::new(8);
        assert_eq!(r.push(&[1, 2, 3, 4, 5, 6]), 6);
        let mut o = [0u8; 4];
        assert_eq!(r.pop(&mut o), 4);
        assert_eq!(o, [1, 2, 3, 4]);
        assert_eq!(r.push(&[7, 8, 9, 10, 11, 12, 13]), 6);
        r.skip(1);
        let mut o = [0u8; 8];
        assert_eq!(r.pop(&mut o), 7);
        assert_eq!(&o[..7], &[6, 7, 8, 9, 10, 11, 12][..]);
        assert!(r.is_empty());
    }
}
