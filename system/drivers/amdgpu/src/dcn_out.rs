//! AMD's display engine: the connectors the video BIOS lists, the monitors
//! behind them (DisplayPort's AUX channel, I2C) and the two ends of the cable
//! engine (the stream encoder, "front end", and the link encoder, "back
//! end"). The PHYs themselves are driven by the video BIOS's own tables, as
//! Linux does up to DCN 3.0; from 3.1 on by the display microcontroller, which
//! gets the same orders (`dmub.rs`).
//!
//! No sound goes down the cable, and one DisplayPort connector carries one
//! monitor (no MST).

use crate::atom::Card;
use crate::dcn::{addr, get, has, nth, put, set, wait, wr, Dcn};
use crate::dmub;
use crate::hub::{Behind, Trunk, MODE_MST};
use crate::monitor::{self, Monitor, Timing};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

// ATOM tables.
const DATA_I2C: usize = 10;
const DATA_GPIO: usize = 12;
const DATA_DISPLAY_OBJECTS: usize = 22;
const SET_PIXEL_CLOCK: u8 = 12;
const TRANSMITTER: u8 = 76;
/// The front end's, for what is not DisplayPort.
const STREAM_SETUP: u8 = 4;
// What the transmitter table is asked to do.
const DISABLE: u8 = 0;
const ENABLE: u8 = 1;
const BACKLIGHT_OFF: u8 = 2;
const BACKLIGHT_ON: u8 = 3;
const INIT: u8 = 7;
const LEVELS: u8 = 11;
const POWER_ON: u8 = 12;
// Link encoder modes.
const MODE_DP: u32 = 0;
const MODE_DVI: u32 = 2;
const MODE_HDMI: u32 = 3;
/// The connector's number for the video BIOS.
const USB_C: u16 = 24;
/// Above this an HDMI link is scrambled, its clock divided by 4 (HDMI 2.0).
const SCRAMBLED_KHZ: u32 = 340_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dvi,
    Hdmi,
    Dp,
    Edp,
}

#[derive(Clone, Debug)]
pub struct Output {
    pub kind: Kind,
    /// The connector's and the encoder's numbers for the video BIOS.
    object: u8,
    pub(crate) encoder: u8,
    /// Transmitter, and with it the link encoder and the PHY's PLL.
    pub phy: usize,
    /// The front end, chosen when the output is lit.
    pub(crate) front: usize,
    /// The DDC and AUX line, and the hot plug pin.
    pub(crate) line: Option<usize>,
    hpd: Option<usize>,
    /// The fastest DisplayPort rate (kHz of a symbol), and whether the
    /// connector takes HDMI at 6 Gbit/s.
    pub(crate) max_rate: u32,
    pub(crate) hdmi_6g: bool,
    /// Transmitter initialised by this driver.
    ready: bool,
    pub sink: Option<Sink>,
    /// The hub plugged into it, or the one it is behind of.
    pub(crate) trunk: Option<Trunk>,
    pub(crate) behind: Option<Behind>,
    /// The device passes the picture on; the monitors it had, and has.
    pub(crate) branch: bool,
    pub(crate) sinks: Option<u8>,
    pub(crate) sinks_seen: Option<u8>,
}

/// A connector as the video BIOS lists it: its kind and its encoder's, the
/// register of its DDC line, the bit of its hot plug pin, what the encoder can.
struct Connector {
    object: u16,
    encoder: u16,
    line: Option<u32>,
    hpd: Option<u8>,
    caps: u32,
}

#[derive(Clone, Debug)]
pub enum Sink {
    Dp(DpSink),
    /// HDMI or DVI.
    Tmds(Monitor),
}

#[derive(Clone, Debug)]
pub struct DpSink {
    pub monitor: Monitor,
    pub lanes: u32,
    /// The rates it takes, slowest first; for a panel with a table of its
    /// own, each with its place in it.
    pub rates: Vec<(u32, Option<u8>)>,
    pub(crate) rev: u8,
    pub(crate) interval: u8,
    pub(crate) enhanced: bool,
    pub(crate) tps3: bool,
    pub(crate) tps4: bool,
}

impl Output {
    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Dvi => "DVI",
            Kind::Hdmi => "HDMI",
            Kind::Dp => "DisplayPort",
            Kind::Edp => "panel",
        }
    }
    /// How the video BIOS calls its link.
    pub(crate) fn mode(&self) -> u32 {
        match &self.sink {
            Some(Sink::Tmds(m)) if m.hdmi => MODE_HDMI,
            Some(Sink::Tmds(_)) => MODE_DVI,
            _ => MODE_DP,
        }
    }

    pub(crate) fn monitor(&self) -> Option<&Monitor> {
        match self.sink.as_ref()? {
            Sink::Dp(d) => Some(&d.monitor),
            Sink::Tmds(m) => Some(m),
        }
    }
}

/// The links that carry a pixel clock at 24 bits a pixel, best first: every
/// lane at the slowest rate, then faster ones, then fewer lanes.
pub fn links(pixel_khz: u32, lanes: u32, rates: &[(u32, Option<u8>)]) -> Vec<(u32, Option<u8>, u32)> {
    let mut out = Vec::new();
    for n in [4, 2, 1] {
        if n <= lanes {
            out.extend(rates.iter().filter(|r| r.0 as u64 * n as u64 * 8 >= pixel_khz as u64 * 24).map(|r| (r.0, r.1, n)));
        }
    }
    out
}

/// The AVI info frame: header in the first word, then the body with its
/// checksum. RGB, full range.
pub fn avi_frame(t: &Timing) -> [u32; 5] {
    let wide = t.h[0] * 3 > t.v[0] * 5;
    let mut b = [0u8; 20];
    b[..3].copy_from_slice(&[0x82, 2, 13]);
    b[6] = (if wide { 2 } else { 1 }) << 4 | 8;
    b[7] = 2 << 2;
    b[4] = b.iter().fold(0u8, |a, x| a.wrapping_add(*x)).wrapping_neg();
    core::array::from_fn(|i| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]))
}

/// DPCD 0x202: every lane has the clock; with `symbols`, the symbols too.
pub(crate) fn link_ok(st: &[u8; 6], lanes: u32, symbols: bool) -> bool {
    let want = if symbols { 7 } else { 1 };
    (0..lanes as usize).all(|l| st[l / 2] >> (l % 2 * 4) & want == want) && (!symbols || st[2] & 1 != 0)
}

/// The drive the monitor asks for, as DPCD 0x103 wants it.
fn adjust(st: &[u8; 6], lanes: u32) -> [u8; 4] {
    core::array::from_fn(|l| {
        if l >= lanes as usize {
            return 0;
        }
        let ask = st[4 + l / 2] >> (l % 2 * 4);
        let v = ask & 3;
        let pre = (ask >> 2 & 3).min(3 - v);
        v | (v == 3) as u8 * 4 | pre << 3 | (pre == 3 - v) as u8 * 0x20
    })
}

impl<C: Card> Dcn<C> {
    // ------------------------------------------------------------------------
    // The connectors

    pub(crate) fn find_outputs(&mut self) -> Result<(), String> {
        let (at, major, minor) = self.atom.table(DATA_DISPLAY_OBJECTS).ok_or("the video BIOS lists no connectors")?;
        // 1.5 is the same without the encoders' records, 1.1 and 1.3 are of
        // before Vega.
        let older = matches!((major, minor), (1, 1 | 3));
        if !older && !matches!((major, minor), (1, 4 | 5)) {
            return Err(format!("the video BIOS lists its connectors in an unknown way ({major}.{minor})"));
        }
        match (self.atom.command(TRANSMITTER), self.atom.command(SET_PIXEL_CLOCK)) {
            (Some((_, 5)), Some((_, 6))) if self.shared_plls() => {}
            (Some((_, 4 | 5)), Some((_, 5 | 6))) if self.oldest() => {}
            (Some((_, 6)), Some((_, 7))) if !self.shared_plls() => {}
            // The microcontroller runs them, and takes one form.
            _ if self.recent() => {}
            other => return Err(format!("the video BIOS's tables are of unknown versions: {other:?}")),
        }
        let list = if older { self.older_connectors(at) } else { self.connectors(at, minor) };
        for Connector { object, encoder, line, hpd, caps } in list {
            let kind = match object & 0xff {
                1..=4 => Kind::Dvi,
                12 => Kind::Hdmi,
                // USB-C carries DisplayPort.
                19 | USB_C => Kind::Dp,
                20 => Kind::Edp,
                other => {
                    self.note(format!("connector of kind {other} left alone"));
                    continue;
                }
            };
            let second = (encoder >> 8 & 0xf).saturating_sub(1) as usize;
            let phy = second
                + match encoder & 0xff {
                    0x1e => 0,
                    0x20 => 2,
                    0x21 => 4,
                    0x25 => 6,
                    other => {
                        self.note(format!("encoder of kind {other:#x} left alone"));
                        continue;
                    }
                };
            if !has!(self, DIG0_DIG_BE_CNTL[phy]) {
                continue;
            }
            let line = line.and_then(|reg| (0..6).find(|&n| addr!(self, DC_GPIO_DDC1_A[n]) == Some(reg)));
            let hpd = hpd.and_then(|bit| [0, 8, 16, 24, 26, 28].iter().position(|&b| b == bit));
            self.outs.push(Output {
                kind,
                object: object as u8,
                encoder: encoder as u8,
                phy,
                line,
                hpd,
                max_rate: if caps & 8 != 0 {
                    810_000
                } else if caps & 2 != 0 {
                    540_000
                } else {
                    270_000
                },
                hdmi_6g: caps & 4 != 0 && !self.shared_plls(),
                front: phy,
                ready: false,
                sink: None,
                trunk: None,
                behind: None,
                branch: false,
                sinks: None,
                sinks_seen: None,
            });
        }
        if self.outs.is_empty() {
            return Err(String::from("the video BIOS lists no connectors"));
        }
        for i in 0..self.outs.len() {
            let o = &self.outs[i];
            let s = format!("{} on transmitter {}, line {:?}, hot plug {:?}", o.name(), (b'A' + o.phy as u8) as char, o.line, o.hpd);
            self.note(s);
        }
        Ok(())
    }

    fn connectors(&self, start: usize, minor: u8) -> Vec<Connector> {
        let mut list = Vec::new();
        for i in 0..self.atom.u8(start + 6).unwrap_or(0) as usize {
            let p = start + 8 + i * 16;
            let word = |n: usize| self.atom.u16(p + n * 2).unwrap_or(0);
            let (object, records, encoder, enc_records, tag) = (word(0), word(1), word(2), word(4), word(6));
            if tag == 0 || object == 0 {
                continue;
            }
            let pin = |kind| self.record(start + records as usize, records, kind).and_then(|r| self.atom.u8(r + 2)).and_then(|id| self.gpio(id));
            let caps = match minor {
                4 => self.record(start + enc_records as usize, enc_records, 20).and_then(|r| self.atom.u32(r + 2)).unwrap_or(0),
                _ => 8 | 4,
            };
            list.push(Connector { object, encoder, line: pin(1).map(|p| p.0), hpd: pin(2).map(|p| p.1), caps });
        }
        list
    }

    /// The same from the lists before Vega's: connectors and encoders apart,
    /// each connector with the encoders that may feed it.
    fn older_connectors(&self, start: usize) -> Vec<Connector> {
        let word = |at: usize| self.atom.u16(at).unwrap_or(0);
        let objects = |n: usize| {
            let table = start + word(start + n) as usize;
            let count = if word(start + n) == 0 { 0 } else { self.atom.u8(table).unwrap_or(0) as usize };
            (0..count).map(move |i| table + 4 + i * 8)
        };
        let mut list = Vec::new();
        for p in objects(6) {
            let (object, sources, records) = (word(p), word(p + 2), word(p + 4));
            if object == 0 || sources == 0 || self.atom.u8(start + sources as usize).unwrap_or(0) == 0 {
                continue;
            }
            let encoder = word(start + sources as usize + 1);
            let find = |kind| self.record(start + records as usize, records, kind).and_then(|r| self.atom.u8(r + 2));
            // The line's number in the table of I2C lines.
            let line = find(1).and_then(|id| {
                let (at, 1, _) = self.atom.table(DATA_I2C)? else { return None };
                let entry = 4 + (id & 0xf) as usize * 27;
                (entry + 27 <= word(at) as usize).then(|| word(at + entry + 6) as u32)
            });
            let hpd = find(2).and_then(|id| {
                let (at, 1, _) = self.atom.table(DATA_GPIO)? else { return None };
                (4..word(at) as usize).step_by(4).map(|n| at + n).find(|&p| self.atom.u8(p + 3) == Some(id)).and_then(|p| self.atom.u8(p + 2))
            });
            let caps = objects(10).find(|&e| word(e) == encoder).and_then(|e| self.record(start + word(e + 4) as usize, word(e + 4), 20)).map_or(0, |r| word(r + 2));
            list.push(Connector { object, encoder, line, hpd, caps: caps as u32 });
        }
        list
    }

    /// A record of kind `kind` in the list at `at`.
    fn record(&self, mut at: usize, offset: u16, kind: u8) -> Option<usize> {
        if offset == 0 {
            return None;
        }
        for _ in 0..32 {
            let (k, size) = (self.atom.u8(at)?, self.atom.u8(at + 1)?);
            if k == kind {
                return Some(at);
            }
            if k == 0xff || size == 0 {
                return None;
            }
            at += size as usize;
        }
        None
    }

    /// The register and the bit behind a pin of the video BIOS's list.
    fn gpio(&self, id: u8) -> Option<(u32, u8)> {
        let (at, _, minor) = self.atom.table(DATA_GPIO)?;
        if minor != 1 {
            return None;
        }
        let n = (self.atom.u16(at)? as usize).checked_sub(4)? / 8;
        (0..n).map(|i| at + 4 + i * 8).find(|&p| self.atom.u8(p + 6) == Some(id)).and_then(|p| Some((self.atom.u16(p)? as u32, self.atom.u8(p + 4)?)))
    }

    // ------------------------------------------------------------------------
    // The monitors

    fn plugged(&mut self, o: usize) -> bool {
        match self.outs[o].hpd {
            Some(p) if self.outs[o].kind != Kind::Edp => get!(self, HPD0_DC_HPD_INT_STATUS[p], DC_HPD_SENSE) == 1,
            _ => true,
        }
    }

    pub(crate) fn detect_all(&mut self) {
        for o in 0..self.outs.len() {
            if let Some(p) = self.outs[o].hpd {
                if get!(self, HPD0_DC_HPD_CONTROL[p], DC_HPD_EN) == 0 {
                    set!(self, HPD0_DC_HPD_CONTROL[p], DC_HPD_EN: 1);
                    self.us(10_000);
                }
            }
            self.outs[o].sink = if self.plugged(o) { self.detect(o) } else { None };
        }
    }

    pub(crate) fn detect(&mut self, o: usize) -> Option<Sink> {
        let line = self.outs[o].line?;
        let kind = self.outs[o].kind;
        if matches!(kind, Kind::Dp | Kind::Edp) {
            self.pads(line, true);
            let mut sink = self.detect_dp(o, line);
            if sink.is_none() && kind == Kind::Edp {
                // The panel may have no power yet.
                let _ = self.transmitter(o, POWER_ON, 0, 0, 0);
                self.us(250_000);
                sink = self.detect_dp(o, line);
            }
            // Behind a hub each monitor has an output of its own.
            if sink.is_some() || kind == Kind::Edp || self.outs[o].trunk.is_some() {
                return sink.map(Sink::Dp);
            }
        }
        self.pads(line, false);
        let edid = self.edid(|d, block, out| {
            d.i2c(line, 0x50, &[block as u8 * 128], out).is_some()
        });
        if edid.is_none() {
            // Without hot plug detection silence means nobody is there.
            self.outs[o].hpd?;
            let name = self.outs[o].name();
            self.note(format!("{name}: something is plugged in, but does not say what"));
            if kind == Kind::Dp {
                return None;
            }
        }
        Some(Sink::Tmds(edid.unwrap_or_else(Monitor::unknown)))
    }

    /// The line's pads: AUX or I2C.
    fn pads(&mut self, line: usize, aux: bool) {
        if aux {
            set!(self, DC_GPIO_DDC1_MASK[line], AUX_PAD1_MODE: 1);
        } else {
            set!(self, DC_GPIO_DDC1_MASK[line], DC_GPIO_DDC1DATA_PD_EN: 1, DC_GPIO_DDC1CLK_PD_EN: 1);
            self.us(3000);
            set!(self, DC_GPIO_DDC1_MASK[line], AUX_PAD1_MODE: 0);
        }
        nth!(self, DC_GPIO_AUX_CTRL_5[0], DDC_PAD1_I2CMODE << line, !aux);
    }

    pub(crate) fn edid(&mut self, mut block: impl FnMut(&mut Self, usize, &mut [u8]) -> bool) -> Option<Monitor> {
        let mut e = vec![0u8; 128];
        for _ in 0..3 {
            if block(self, 0, &mut e) && monitor::block_ok(&e) {
                // Later blocks past the first two need the segment pointer.
                if e[126] != 0 {
                    let mut b = [0u8; 128];
                    if block(self, 1, &mut b) && monitor::block_ok(&b) {
                        e.extend_from_slice(&b);
                    }
                }
                return monitor::parse_edid(&e);
            }
            e.truncate(128);
        }
        None
    }

    fn detect_dp(&mut self, o: usize, line: usize) -> Option<DpSink> {
        // A sleeping monitor needs a moment to answer.
        let mut caps = [0u8; 16];
        self.outs[o].branch = false;
        if !self.dpcd_read(line, 0, &mut caps) {
            return None;
        }
        if caps[14] & 0x80 != 0 {
            let mut more = [0u8; 16];
            if self.dpcd_read(line, 0x2200, &mut more) && more[0] >= caps[0] {
                caps = more;
            }
        }
        let max = self.outs[o].max_rate;
        let mut rates: Vec<(u32, Option<u8>)> = Vec::new();
        if caps[1] == 0 {
            // An eDP 1.4 panel: its rates in steps of 200 kHz.
            let mut table = [0u8; 16];
            if self.dpcd_read(line, 0x10, &mut table) {
                let khz = |i: usize| u16::from_le_bytes([table[i * 2], table[i * 2 + 1]]) as u32 * 20;
                rates.extend((0..8).map(|i| (khz(i), Some(i as u8))).filter(|r| r.0 != 0 && r.0 % 27_000 == 0));
            }
        } else {
            let top = caps[1] as u32 * 27_000;
            rates.extend([162_000, 270_000, 540_000, 810_000].iter().filter(|&&r| r <= top).map(|&r| (r, None)));
        }
        rates.retain(|r| r.0 <= max);
        rates.sort_unstable();
        let lanes = (caps[2] & 0x1f) as u32;
        if rates.is_empty() || !matches!(lanes, 1 | 2 | 4) {
            return None;
        }
        self.dpcd_write(line, 0x600, &[1]);
        self.us(1000);
        // A DisplayPort dongle with nothing plugged into it.
        let mut count = [0u8];
        self.outs[o].branch = caps[5] & 1 != 0;
        if caps[5] & 1 != 0 && self.outs[o].kind == Kind::Dp && self.dpcd_read(line, 0x200, &mut count) && count[0] & 0x3f == 0 {
            return None;
        }
        let mut sink = DpSink {
            monitor: Monitor::unknown(),
            lanes,
            rates,
            rev: caps[0],
            interval: caps[14] & 0x7f,
            enhanced: caps[2] & 0x80 != 0,
            tps3: caps[2] & 0x40 != 0,
            tps4: caps[3] & 0x80 != 0,
        };
        if self.hub_start(o, caps[0], &sink) {
            return None;
        }
        if let Some(m) = self.edid(|d, block, out| d.edid_aux(line, block, out).is_some()) {
            sink.monitor = m;
        }
        Some(sink)
    }

    /// The timings the monitor on `o` can show that hold `w` x `h`, the best
    /// first.
    pub fn timings(&self, o: usize, w: u32, h: u32) -> Vec<Timing> {
        let Some(out) = self.outs.get(o) else { return Vec::new() };
        let (Some(m), Some(sink)) = (out.monitor(), &out.sink) else { return Vec::new() };
        let max = match sink {
            Sink::Dp(_) => u32::MAX,
            Sink::Tmds(m) => {
                // An adapter in a DisplayPort connector is taken as the
                // slowest kind.
                let mut max = match out.kind {
                    Kind::Hdmi if m.hdmi && out.hdmi_6g && m.scrambling => 600_000,
                    Kind::Hdmi if m.hdmi => 300_000,
                    _ => 165_000,
                };
                if m.max_tmds_khz != 0 {
                    max = max.min(m.max_tmds_khz.max(165_000));
                }
                max
            }
        };
        let fits = |t: &&Timing| {
            t.h[0] >= w
                && t.v[0] >= h
                && t.h[0] <= 5120
                && t.v[0] <= 4320
                && t.h[3] < 1 << 14
                && t.v[3] < 1 << 14
                && t.clock_khz <= max.min(self.max_pixel_khz())
                && match sink {
                    _ if out.behind.is_some_and(|b| !self.hub_can(&b, t.clock_khz)) => false,
                    Sink::Dp(d) => !links(t.clock_khz, d.lanes, &d.rates).is_empty(),
                    _ => true,
                }
        };
        m.timings.iter().filter(fits).copied().collect()
    }

    /// Each connector's best size, if a monitor is there.
    pub fn outputs(&self) -> Vec<Option<(u32, u32)>> {
        (0..self.outs.len()).map(|o| self.timings(o, 0, 0).first().map(|t| (t.h[0], t.v[0]))).collect()
    }

    /// The sizes the screen can have.
    pub fn modes(&self) -> Vec<(u32, u32)> {
        const USUAL: &[(u32, u32)] = &[
            (640, 480),
            (800, 600),
            (1024, 768),
            (1280, 720),
            (1280, 800),
            (1280, 1024),
            (1366, 768),
            (1440, 900),
            (1600, 900),
            (1680, 1050),
            (1920, 1080),
            (1920, 1200),
            (2560, 1440),
            (2560, 1600),
            (3440, 1440),
            (3840, 2160),
        ];
        let sizes: Vec<_> = self.outputs().into_iter().flatten().collect();
        let mut out = sizes.clone();
        out.extend(USUAL.iter().filter(|u| sizes.iter().any(|s| u.0 <= s.0 && u.1 <= s.1)));
        out.retain(|m| m.0 >= 640 && m.1 >= 480);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Looks for monitors that came or went; true if the layout must change.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for o in 0..self.outs.len() {
            if self.outs[o].kind == Kind::Edp || self.outs[o].hpd.is_none() || self.outs[o].behind.is_some() {
                continue;
            }
            let there = self.plugged(o);
            if there != (self.outs[o].sink.is_some() || self.outs[o].trunk.is_some()) {
                let sink = if there { self.detect(o) } else { None };
                if there && sink.is_none() && self.outs[o].trunk.is_none() {
                    continue;
                }
                if !there {
                    self.hub_stop(o);
                }
                self.dark(o);
                let name = self.outs[o].name();
                self.note(format!("{name}: monitor {}", if there { "plugged in" } else { "gone" }));
                self.outs[o].sink = sink;
                changed = true;
                continue;
            }
            if let (Some(Sink::Dp(_)), Some(line), true) = (&self.outs[o].sink, self.outs[o].line, self.lit.iter().any(|l| l.output == o)) {
                // A link that was lost is trained again by the next layout.
                let (mut st, mut lanes) = ([0u8; 6], [0u8]);
                if self.dpcd_read(line, 0x202, &mut st) && self.dpcd_read(line, 0x101, &mut lanes) && !link_ok(&st, lanes[0] as u32 & 7, true) {
                    self.note(String::from("DisplayPort: the link was lost"));
                    self.dark(o);
                    changed = true;
                }
            }
            changed |= self.hub_news(o);
        }
        changed
    }

    // ------------------------------------------------------------------------
    // The AUX channel

    /// One message: the reply's code and its bytes.
    fn aux(&mut self, n: usize, cmd: u8, address: u32, data: &[u8], want: usize) -> Option<(u8, Vec<u8>)> {
        // 2: the panel's microcontroller has it.
        if get!(self, DP_AUX0_AUX_ARB_CONTROL[n], AUX_REG_RW_CNTL_STATUS) == 2 {
            return None;
        }
        if get!(self, DP_AUX0_AUX_CONTROL[n], AUX_EN) == 0 {
            set!(self, DP_AUX0_AUX_CONTROL[n], AUX_EN: 1, AUX_RESET: 1);
            wait!(self, DP_AUX0_AUX_CONTROL[n], AUX_RESET_DONE == 1, 20);
            set!(self, DP_AUX0_AUX_CONTROL[n], AUX_RESET: 0);
            wait!(self, DP_AUX0_AUX_CONTROL[n], AUX_RESET_DONE == 0, 20);
        }
        set!(self, DP_AUX0_AUX_ARB_CONTROL[n], AUX_SW_USE_AUX_REG_REQ: 1);
        let reply = if get!(self, DP_AUX0_AUX_ARB_CONTROL[n], AUX_REG_RW_CNTL_STATUS) == 1 { self.aux_message(n, cmd, address, data, want) } else { None };
        set!(self, DP_AUX0_AUX_ARB_CONTROL[n], AUX_SW_DONE_USING_AUX_REG: 1, AUX_SW_USE_AUX_REG_REQ: 0);
        reply
    }

    fn aux_message(&mut self, n: usize, cmd: u8, address: u32, data: &[u8], want: usize) -> Option<(u8, Vec<u8>)> {
        set!(self, DP_AUX0_AUX_INTERRUPT_CONTROL[n], AUX_SW_DONE_ACK: 1);
        wait!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_DONE == 0, 1000);
        let size = data.len().max(want);
        let mut m = vec![cmd << 4 | (address >> 16) as u8 & 0xf, (address >> 8) as u8, address as u8];
        if size != 0 {
            m.push(size as u8 - 1);
        }
        m.extend_from_slice(data);
        set!(self, DP_AUX0_AUX_SW_CONTROL[n], AUX_SW_START_DELAY: 0, AUX_SW_WR_BYTES: m.len());
        for (i, b) in m.iter().enumerate() {
            put!(self, DP_AUX0_AUX_SW_DATA[n], AUX_SW_INDEX: 0, AUX_SW_DATA_RW: 0, AUX_SW_AUTOINCREMENT_DISABLE: i == 0, AUX_SW_DATA: *b);
        }
        set!(self, DP_AUX0_AUX_SW_CONTROL[n], AUX_SW_GO: 1);
        if !wait!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_DONE == 1, 4000) {
            return None;
        }
        let bad = get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_HPD_DISCON)
            | get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_RX_TIMEOUT_STATE)
            | get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_RX_TIMEOUT)
            | get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_RX_INVALID_STOP)
            | get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_RX_RECV_NO_DET)
            | get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_RX_RECV_INVALID_H)
            | get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_RX_RECV_INVALID_L);
        let got = get!(self, DP_AUX0_AUX_SW_STATUS[n], AUX_SW_REPLY_BYTE_COUNT);
        if bad != 0 || got == 0 {
            return None;
        }
        put!(self, DP_AUX0_AUX_SW_DATA[n], AUX_SW_INDEX: 0, AUX_SW_AUTOINCREMENT_DISABLE: 1, AUX_SW_DATA_RW: 1);
        let code = get!(self, DP_AUX0_AUX_SW_DATA[n], AUX_SW_DATA) as u8 >> 4;
        let bytes = (1..got.min(17)).map(|_| get!(self, DP_AUX0_AUX_SW_DATA[n], AUX_SW_DATA) as u8).collect();
        Some((code, bytes))
    }

    /// As `aux`, asking again while the monitor is busy or silent.
    fn aux_retry(&mut self, n: usize, cmd: u8, address: u32, data: &[u8], want: usize) -> Option<Vec<u8>> {
        let mut silent = 0;
        for _ in 0..20 {
            match self.aux(n, cmd, address, data, want) {
                Some((0, d)) => return Some(d),
                // 2, 8: "later", from the channel or from the I2C behind it.
                Some((2 | 8, _)) => {}
                Some(_) => return None,
                None if silent == 6 => return None,
                None => silent += 1,
            }
            self.us(500);
        }
        None
    }

    pub(crate) fn dpcd_read(&mut self, n: usize, address: u32, out: &mut [u8]) -> bool {
        let Some(d) = self.aux_retry(n, 9, address, &[], out.len()).filter(|d| d.len() >= out.len()) else { return false };
        out.copy_from_slice(&d[..out.len()]);
        true
    }

    pub(crate) fn dpcd_write(&mut self, n: usize, address: u32, data: &[u8]) -> bool {
        self.aux_retry(n, 8, address, data, 0).is_some()
    }

    fn edid_aux(&mut self, n: usize, block: usize, out: &mut [u8]) -> Option<()> {
        const MORE: u8 = 4;
        self.aux_retry(n, MORE, 0x50, &[block as u8 * 128], 0)?;
        let mut at = 0;
        // A monitor may give fewer bytes than asked for.
        while at < out.len() {
            let want = (out.len() - at).min(16);
            let d = self.aux_retry(n, 1 | MORE, 0x50, &[], want)?;
            let got = d.len().min(want);
            if got == 0 {
                return None;
            }
            out[at..at + got].copy_from_slice(&d[..got]);
            at += got;
        }
        // An empty message without MORE stops the bus.
        self.aux(n, 1, 0x50, &[], 0);
        Some(())
    }

    // ------------------------------------------------------------------------
    // I2C

    /// Writes `out` to the device, then reads.
    fn i2c(&mut self, line: usize, device: u8, out: &[u8], read: &mut [u8]) -> Option<()> {
        if get!(self, DC_I2C_ARBITRATION[0], DC_I2C_REG_RW_CNTL_STATUS) == 2 {
            return None;
        }
        set!(self, DC_I2C_ARBITRATION[0], DC_I2C_SW_USE_I2C_REG_REQ: 1);
        // 50 kHz from the 1 MHz time base's clock.
        let base = get!(self, MICROSECOND_TIME_BASE_DIV[0], MICROSECOND_TIME_BASE_DIV);
        let xtal = match get!(self, MICROSECOND_TIME_BASE_DIV[0], XTAL_REF_DIV) {
            0 => 2,
            n => n,
        };
        let clock = if base != 0 { base * 1000 } else { self.ref_khz * 2 };
        set!(self, DC_I2C_DDC1_SPEED[line], DC_I2C_DDC1_PRESCALE: clock / xtal / 50, DC_I2C_DDC1_THRESHOLD: 2, DC_I2C_DDC1_START_STOP_TIMING_CNTL: 1);
        set!(
            self,
            DC_I2C_CONTROL[0],
            DC_I2C_GO: 0,
            DC_I2C_SOFT_RESET: 0,
            DC_I2C_SEND_RESET: 0,
            DC_I2C_SW_STATUS_RESET: 1,
            DC_I2C_TRANSACTION_COUNT: 0,
            DC_I2C_DDC_SELECT: line,
        );
        set!(self, DC_I2C_DDC1_SETUP[line], DC_I2C_DDC1_TIME_LIMIT: 255, DC_I2C_DDC1_ENABLE: 1, DC_I2C_DDC1_DATA_DRIVE_EN: 0, DC_I2C_DDC1_CLK_DRIVE_EN: 0);
        set!(self, DC_I2C_ARBITRATION[0], DC_I2C_NO_QUEUED_SW_GO: 0);

        // The bytes to write, with the address before each part.
        let mut bytes = vec![device << 1];
        bytes.extend_from_slice(out);
        if !read.is_empty() {
            bytes.push(device << 1 | 1);
        }
        for (i, b) in bytes.iter().enumerate() {
            put!(self, DC_I2C_DATA[0], DC_I2C_DATA_RW: 0, DC_I2C_DATA: *b, DC_I2C_INDEX: 0, DC_I2C_INDEX_WRITE: i == 0);
        }
        put!(
            self,
            DC_I2C_TRANSACTION0[0],
            DC_I2C_RW0: 0,
            DC_I2C_STOP_ON_NACK0: 1,
            DC_I2C_START0: 1,
            DC_I2C_STOP0: read.is_empty(),
            DC_I2C_COUNT0: out.len(),
        );
        // Transaction 1 has the same fields as 0.
        put!(self, DC_I2C_TRANSACTION0[1], DC_I2C_RW0: 1, DC_I2C_STOP_ON_NACK0: 1, DC_I2C_START0: 1, DC_I2C_STOP0: 1, DC_I2C_COUNT0: read.len());
        set!(self, DC_I2C_CONTROL[0], DC_I2C_SW_STATUS_RESET: 0, DC_I2C_TRANSACTION_COUNT: !read.is_empty());
        set!(self, DC_I2C_CONTROL[0], DC_I2C_GO: 1);
        let done = wait!(self, DC_I2C_SW_STATUS[0], DC_I2C_SW_DONE == 1, 100_000);
        let bad = get!(self, DC_I2C_SW_STATUS[0], DC_I2C_SW_STOPPED_ON_NACK)
            | get!(self, DC_I2C_SW_STATUS[0], DC_I2C_SW_TIMEOUT)
            | get!(self, DC_I2C_SW_STATUS[0], DC_I2C_SW_ABORTED);
        let ok = done && bad == 0;
        if ok && !read.is_empty() {
            put!(self, DC_I2C_DATA[0], DC_I2C_DATA_RW: 1, DC_I2C_INDEX: bytes.len(), DC_I2C_INDEX_WRITE: 1);
            for b in read.iter_mut() {
                *b = get!(self, DC_I2C_DATA[0], DC_I2C_DATA) as u8;
            }
        }
        set!(self, DC_I2C_CONTROL[0], DC_I2C_SW_STATUS_RESET: 1);
        set!(self, DC_I2C_DDC1_SETUP[line], DC_I2C_DDC1_ENABLE: 0);
        set!(self, DC_I2C_ARBITRATION[0], DC_I2C_SW_DONE_USING_I2C_REG: 1, DC_I2C_SW_USE_I2C_REG_REQ: 0);
        ok.then_some(())
    }

    // ------------------------------------------------------------------------
    // The video BIOS's tables

    /// The transmitter of output `o`. `mode` is the link's mode, or a lane's
    /// levels.
    fn transmitter(&mut self, o: usize, action: u8, mode: u8, lanes: u32, symbol_khz: u32) -> Result<(), String> {
        let out = &self.outs[o];
        let hpd = out.hpd.map_or(0, |p| p as u32 + 1);
        let mut p = [0u32; 4];
        if self.shared_plls() {
            // The older form. A lane's levels have a place of their own.
            let levels = action == LEVELS;
            let dp = levels || matches!(mode as u32, MODE_DP | MODE_MST);
            let clock = self.phy_clock(o, dp) as u32;
            let (phy, front) = (out.phy as u32, out.front as u32);
            if matches!(self.atom.command(TRANSMITTER), Some((_, 4))) {
                // The oldest: two links a PHY, each fed by its own source.
                p[0] = match action {
                    LEVELS => (mode as u32) << 8,
                    INIT => out.object as u32,
                    _ => symbol_khz / 10,
                };
                let config = 1 << 1 | (phy & 1) << 2 | (front & 1) << 3 | clock << 4 | (phy >> 1) << 6;
                p[0] |= config << 16 | (action as u32) << 24;
                p[1] = lanes;
                return self.atom.run(&mut self.c, TRANSMITTER, &mut p).map_err(|e| format!("the video BIOS's transmitter table: {e:?}"));
            }
            let config = clock << 2 | hpd << 4;
            // Up to DCE 8 the table connects the source, later the driver.
            let source = if matches!(self.v.name, "DCE 6.0" | "DCE 8.0") { 1 << front } else { 0 };
            p[0] = symbol_khz / 10 | (out.phy as u32) << 16 | (action as u32) << 24;
            p[1] = lanes | (out.object as u32) << 8 | if levels { MODE_DP } else { mode as u32 } << 16 | config << 24;
            p[2] = source | if levels { (mode as u32) << 8 } else { 0 };
            return self.atom.run(&mut self.c, TRANSMITTER, &mut p).map_err(|e| format!("the video BIOS's transmitter table: {e:?}"));
        }
        p[0] = out.phy as u32 | (action as u32) << 8 | (mode as u32) << 16 | lanes << 24;
        p[1] = symbol_khz / 10;
        p[2] = hpd | (out.object as u32) << 16;
        if self.dmub.is_some() {
            if matches!(action, BACKLIGHT_OFF | BACKLIGHT_ON | POWER_ON) {
                // The first panel's power sequencer.
                self.dmub_send(dmub::PANEL, 8, &[action as u32, 0])?;
            }
            return self.dmub_send(dmub::DIG1_TRANSMITTER, 60, &p).map(drop);
        }
        self.atom.run(&mut self.c, TRANSMITTER, &mut p).map_err(|e| format!("the video BIOS's transmitter table: {e:?}"))
    }

    pub(crate) fn pixel_clock(&mut self, o: usize, p: usize, t: &Timing, dp: bool) -> Result<(), String> {
        if self.shared_plls() {
            let hub = self.hub_links(o).and_then(|l| l.first().map(|l| l.0));
            let link = match &self.outs[o].sink {
                Some(Sink::Dp(_)) if hub.is_some() => hub,
                Some(Sink::Dp(d)) if dp => Some(links(t.clock_khz, d.lanes, &d.rates).first().map_or(162_000, |l| l.0)),
                _ => None,
            };
            return self.pll_clock(o, p, t, link);
        }
        if has!(self, OTG_PIXEL_RATE_DIV[0]) {
            // One pixel a cycle: the dividers 1 and 4, 3 bits a pipe.
            nth!(self, OTG_PIXEL_RATE_DIV[0], OTG0_PIXEL_RATE_DIVK1 << 3 * p, 0);
            nth!(self, OTG_PIXEL_RATE_DIV[0], OTG0_PIXEL_RATE_DIVK2 << 3 * p, 3);
            nth!(self, DTBCLK_P_CNTL[0], DTBCLK_P0_SRC_SEL << 3 * p, 0);
            nth!(self, DTBCLK_P_CNTL[0], DTBCLK_P0_EN << 3 * p, 1);
            // The FIFOs behind them start over when DISPCLK's divider is
            // written, be it with the value it has.
            let now = get!(self, DENTIST_DISPCLK_CNTL[0], DENTIST_DISPCLK_RDIVIDER);
            if now != 0 {
                set!(self, DENTIST_DISPCLK_CNTL[0], DENTIST_DISPCLK_WDIVIDER: now);
            }
        }
        set!(self, OTG0_PIXEL_RATE_CNTL[p], PIPE0_DTO_SRC_SEL: dp);
        if dp && (self.first() || self.old()) {
            // Here the DTO is the video BIOS's too: "PLL" 11, mode 0.
            let mut a = [t.clock_khz * 10, 11 | (self.outs[o].encoder as u32) << 8, p as u32, 0];
            self.atom.run(&mut self.c, SET_PIXEL_CLOCK, &mut a).map_err(|e| format!("the video BIOS's clock table: {e:?}"))?;
            if self.old() {
                self.dce_clock_source(p, None);
            }
            return Ok(());
        }
        if dp {
            put!(self, DP_DTO0_PHASE[p], DP_DTO0_PHASE: t.clock_khz * 1000);
            put!(self, DP_DTO0_MODULO[p], DP_DTO0_MODULO: self.dp_ref_khz * 1000);
            set!(self, OTG0_PIXEL_RATE_CNTL[p], DP_DTO0_ENABLE: 1);
            return Ok(());
        }
        let out = &self.outs[o];
        let phy = out.phy;
        let mode = if out.monitor().is_some_and(|m| m.hdmi) { MODE_HDMI } else { MODE_DVI };
        // The PHYs' PLLs are numbers 20 and up.
        let mut a = [t.clock_khz * 10, (20 + phy as u32) | (out.encoder as u32) << 8 | mode << 16, p as u32, 0];
        let mut resync = phy;
        if let Some(d) = &self.dmub {
            if d.muxed && matches!(phy, 2 | 3) {
                resync += 3;
            }
            self.dmub_send(dmub::SET_PIXEL_CLOCK, 16, &a)?;
        } else {
            self.atom.run(&mut self.c, SET_PIXEL_CLOCK, &mut a).map_err(|e| format!("the video BIOS's clock table: {e:?}"))?;
        }
        if self.old() {
            self.dce_clock_source(p, Some(phy));
        }
        set!(self, PHYPLLA_PIXCLK_RESYNC_CNTL[resync], PHYPLLA_DCCG_DEEP_COLOR_CNTL: 0, PHYPLLA_PIXCLK_DOUBLE_RATE_ENABLE: 0);
        Ok(())
    }

    // ------------------------------------------------------------------------
    // The front end

    pub(crate) fn front_end(&mut self, o: usize, p: usize, t: &Timing) {
        let f = self.outs[o].front;
        set!(self, DIG0_DIG_FE_CNTL[f], DIG_SOURCE_SELECT: p, DIG_STEREOSYNC_SELECT: p, TMDS_PIXEL_ENCODING: 0, TMDS_COLOR_FORMAT: 0);
        if self.split() {
            let mode = match &self.outs[o].sink {
                Some(Sink::Tmds(m)) if m.hdmi => MODE_HDMI,
                Some(Sink::Tmds(_)) => MODE_DVI,
                _ if self.outs[o].behind.is_some() => MODE_MST,
                _ => MODE_DP,
            };
            let phy = self.outs[o].phy;
            set!(self, DIG0_HDMI_CONTROL[f], TMDS_PIXEL_ENCODING: 0, TMDS_COLOR_FORMAT: 0);
            set!(self, DIG0_DIG_FE_CLK_CNTL[f], DIG_FE_MODE: mode);
            // The transmitter's clock comes to both ends, and the picture goes
            // to it.
            set!(self, SYMCLKA_CLOCK_ENABLE[phy], SYMCLKA_CLOCK_ENABLE: 1);
            set!(self, SYMCLKA_CLOCK_ENABLE[f], SYMCLKA_FE_EN: 1, SYMCLKA_FE_SRC_SEL: phy);
            set!(self, DIG0_STREAM_MAPPER_CONTROL[f], DIG_STREAM_LINK_TARGET: phy);
        }
        if matches!(self.outs[o].sink, Some(Sink::Dp(_))) {
            self.dp_attributes(f, t);
            return;
        }
        if self.old() || self.first() {
            // Later ones need no more than what is below.
            let (mode, depth) = if self.outs[o].monitor().is_some_and(|m| m.hdmi) { (MODE_HDMI, 2) } else { (MODE_DVI, 0) };
            let mut a = [f as u32 | 0x0f << 8 | mode << 16 | 4 << 24, t.clock_khz / 10, depth];
            match self.atom.command(STREAM_SETUP) {
                Some((_, 4)) if self.shared_plls() => {
                    let mut a = [t.clock_khz / 10 | (f as u32) << 20 | 0x0f << 24, mode | 4 << 8 | depth << 16, 0];
                    if let Err(e) = self.atom.run(&mut self.c, STREAM_SETUP, &mut a) {
                        self.note(format!("the video BIOS's stream table: {e:?}"));
                    }
                }
                Some((1, 5)) => {
                    if let Err(e) = self.atom.run(&mut self.c, STREAM_SETUP, &mut a) {
                        self.note(format!("the video BIOS's stream table: {e:?}"));
                    }
                }
                other => self.note(format!("the video BIOS's stream table is of an unknown version: {other:?}")),
            }
        }
        if self.outs[o].monitor().is_some_and(|m| m.hdmi) {
            self.hdmi_attributes(f, t);
        }
    }

    fn dp_attributes(&mut self, f: usize, t: &Timing) {
        set!(self, DP0_DP_PIXEL_FORMAT[f], DP_PIXEL_ENCODING: 0, DP_COMPONENT_DEPTH: 1, DP_PIXEL_COMBINE: 0, DP_PIXEL_PER_CYCLE_PROCESSING_MODE: 0);
        set!(self, DP0_DP_MSA_COLORIMETRY[f], DP_MSA_MISC0: 1 << 5);
        if !self.old() {
            // There the hardware sees to it.
            wr!(self, DP0_DP_MSA_MISC[f], 0);
        }
        put!(self, DP0_DP_MSA_TIMING_PARAM1[f], DP_MSA_HTOTAL: t.h[3], DP_MSA_VTOTAL: t.v[3]);
        put!(self, DP0_DP_MSA_TIMING_PARAM2[f], DP_MSA_HSTART: t.h[3] - t.h[1], DP_MSA_VSTART: t.v[3] - t.v[1]);
        put!(
            self,
            DP0_DP_MSA_TIMING_PARAM3[f],
            DP_MSA_HSYNCWIDTH: t.h[2] - t.h[1],
            DP_MSA_HSYNCPOLARITY: !t.hsync_positive,
            DP_MSA_VSYNCWIDTH: t.v[2] - t.v[1],
            DP_MSA_VSYNCPOLARITY: !t.vsync_positive,
        );
        put!(self, DP0_DP_MSA_TIMING_PARAM4[f], DP_MSA_HWIDTH: t.h[0], DP_MSA_VHEIGHT: t.v[0]);
        wr!(self, DP0_DP_SEC_CNTL[f], 0);
        set!(self, DP0_DP_SEC_FRAMING4[f], DP_SST_SDP_SPLITTING: 0);
    }

    fn hdmi_attributes(&mut self, f: usize, t: &Timing) {
        let fast = t.clock_khz > SCRAMBLED_KHZ;
        set!(
            self,
            DIG0_HDMI_CONTROL[f],
            HDMI_PACKET_GEN_VERSION: 1,
            HDMI_KEEPOUT_MODE: 1,
            HDMI_DEEP_COLOR_ENABLE: 0,
            HDMI_DEEP_COLOR_DEPTH: 0,
            HDMI_DATA_SCRAMBLE_EN: fast,
            HDMI_NO_EXTRA_NULL_PACKET_FILLED: 1,
            HDMI_CLOCK_CHANNEL_RATE: fast,
        );
        set!(self, DIG0_HDMI_VBI_PACKET_CONTROL[f], HDMI_GC_CONT: 1, HDMI_GC_SEND: 1, HDMI_NULL_SEND: 1, HDMI_ACP_SEND: 0);
        set!(self, DIG0_HDMI_GC[f], HDMI_GC_AVMUTE: 0);
        // The AVI info frame, in the generic packet 0.
        let frame = avi_frame(t);
        set!(self, DIG0_AFMT_CNTL[f], AFMT_AUDIO_CLOCK_EN: 1);
        if has!(self, VPG0_VPG_GENERIC_PACKET_ACCESS_CTRL[f]) {
            set!(self, VPG0_VPG_GENERIC_PACKET_ACCESS_CTRL[f], VPG_GENERIC_DATA_INDEX: 0);
            for i in 0..9 {
                wr!(self, VPG0_VPG_GENERIC_PACKET_DATA[f], frame.get(i).copied().unwrap_or(0));
            }
            set!(self, VPG0_VPG_GSP_IMMEDIATE_UPDATE_CTRL[f], VPG_GENERIC0_IMMEDIATE_UPDATE: 1);
        } else {
            wait!(self, DIG0_AFMT_VBI_PACKET_CONTROL[f], AFMT_GENERIC_CONFLICT == 0, 10_000);
            set!(self, DIG0_AFMT_VBI_PACKET_CONTROL[f], AFMT_GENERIC_CONFLICT_CLR: 1);
            set!(self, DIG0_AFMT_VBI_PACKET_CONTROL[f], AFMT_GENERIC_INDEX: 0);
            wr!(self, DIG0_AFMT_GENERIC_HDR[f], frame[0]);
            wr!(self, DIG0_AFMT_GENERIC_0[f], frame[1]);
            wr!(self, DIG0_AFMT_GENERIC_1[f], frame[2]);
            wr!(self, DIG0_AFMT_GENERIC_2[f], frame[3]);
            wr!(self, DIG0_AFMT_GENERIC_3[f], frame[4]);
            wr!(self, DIG0_AFMT_GENERIC_4[f], 0);
            wr!(self, DIG0_AFMT_GENERIC_5[f], 0);
            wr!(self, DIG0_AFMT_GENERIC_6[f], 0);
            wr!(self, DIG0_AFMT_GENERIC_7[f], 0);
            set!(self, DIG0_AFMT_VBI_PACKET_CONTROL1[f], AFMT_GENERIC0_IMMEDIATE_UPDATE: 1);
            set!(self, DIG0_AFMT_VBI_PACKET_CONTROL[f], AFMT_GENERIC0_UPDATE: 1);
        }
        set!(self, DIG0_HDMI_GENERIC_PACKET_CONTROL0[f], HDMI_GENERIC0_CONT: 1, HDMI_GENERIC0_SEND: 1, HDMI_GENERIC0_LINE: 2);
        set!(self, DIG0_HDMI_GENERIC_PACKET_CONTROL1[f], HDMI_GENERIC0_LINE: 2);
        set!(self, DIG0_HDMI_DB_CONTROL[f], HDMI_DB_DISABLE: 1);
    }

    /// Front end `f` no longer sends anything.
    pub(crate) fn front_off(&mut self, f: usize) {
        if self.split() {
            set!(self, DIG0_DIG_FIFO_CTRL0[f], DIG_FIFO_ENABLE: 0);
            set!(self, DIG0_DIG_FE_EN_CNTL[f], DIG_FE_ENABLE: 0);
            set!(self, DIG0_DIG_FE_CLK_CNTL[f], DIG_FE_CLK_EN: 0);
            set!(self, SYMCLKA_CLOCK_ENABLE[f], SYMCLKA_FE_EN: 0, SYMCLKA_FE_SRC_SEL: 0);
        }
    }

    /// Resets the front end's FIFO.
    fn dig_start(&mut self, f: usize) {
        if has!(self, DIG0_DIG_FIFO_CTRL0[f]) {
            set!(self, DIG0_DIG_FE_CLK_CNTL[f], DIG_FE_CLK_EN: 1);
            set!(self, DIG0_DIG_FE_EN_CNTL[f], DIG_FE_ENABLE: 1);
            // The FIFO answers in the link's clock, or not at all without one.
            let runs = get!(self, DIG0_DIG_FE_CNTL[f], DIG_SYMCLK_FE_ON) == 1 || get!(self, DIG0_DIG_FE_CLK_CNTL[f], DIG_FE_SYMCLK_FE_G_CLOCK_ON) == 1;
            let us = if runs { 50_000 } else { 10 };
            set!(self, DIG0_DIG_FIFO_CTRL0[f], DIG_FIFO_OUTPUT_PIXEL_MODE: 0, DIG_FIFO_READ_START_LEVEL: 7);
            for reset in [1, 0] {
                set!(self, DIG0_DIG_FIFO_CTRL0[f], DIG_FIFO_RESET: reset);
                wait!(self, DIG0_DIG_FIFO_CTRL0[f], DIG_FIFO_RESET_DONE == reset, us);
            }
            set!(self, DIG0_DIG_FIFO_CTRL0[f], DIG_FIFO_ENABLE: 1);
            return;
        }
        set!(self, DIG0_DIG_FE_CNTL[f], DIG_START: 1);
        self.us(1);
        set!(self, DIG0_DIG_FE_CNTL[f], DIG_START: 0);
    }

    pub(crate) fn dp_blank(&mut self, f: usize) {
        if get!(self, DP0_DP_VID_STREAM_CNTL[f], DP_VID_STREAM_ENABLE) == 0 {
            return;
        }
        // At the end of a frame.
        set!(self, DP0_DP_VID_STREAM_CNTL[f], DP_VID_STREAM_DIS_DEFER: 2);
        set!(self, DP0_DP_VID_STREAM_CNTL[f], DP_VID_STREAM_ENABLE: 0);
        wait!(self, DP0_DP_VID_STREAM_CNTL[f], DP_VID_STREAM_STATUS == 0, 100_000);
        set!(self, DP0_DP_STEER_FIFO[f], DP_STEER_FIFO_RESET: 1);
        set!(self, DIG0_DIG_FIFO_CTRL0[f], DIG_FIFO_ENABLE: 0);
    }

    fn dp_unblank(&mut self, f: usize, pixel_khz: u32, rate_khz: u32) {
        set!(self, DP0_DP_VID_TIMING[f], DP_VID_M_N_GEN_EN: 0);
        put!(self, DP0_DP_VID_N[f], DP_VID_N: 0x8000);
        put!(self, DP0_DP_VID_M[f], DP_VID_M: 0x8000 * pixel_khz as u64 / rate_khz as u64);
        set!(self, DP0_DP_VID_TIMING[f], DP_VID_M_N_GEN_EN: 1, DP_VID_N_MUL: 0);
        set!(self, DP0_DP_VID_STREAM_CNTL[f], DP_VID_STREAM_ENABLE: 0);
        wait!(self, DP0_DP_VID_STREAM_CNTL[f], DP_VID_STREAM_STATUS == 0, 50_000);
        let fifo = has!(self, DIG0_DIG_FIFO_CTRL0[f]);
        if !fifo {
            self.dig_start(f);
        }
        set!(self, DP0_DP_STEER_FIFO[f], DP_STEER_FIFO_RESET: 1);
        self.us(10);
        set!(self, DP0_DP_STEER_FIFO[f], DP_STEER_FIFO_RESET: 0);
        self.us(100);
        set!(self, DP0_DP_VID_STREAM_CNTL[f], DP_VID_STREAM_ENABLE: 1);
        if fifo {
            self.dig_start(f);
        }
    }

    // ------------------------------------------------------------------------
    // The link

    /// The transmitter of output `o` off, and its link encoder free.
    pub(crate) fn port_off(&mut self, o: usize) {
        let phy = self.outs[o].phy;
        if self.outs[o].kind == Kind::Edp {
            let _ = self.transmitter(o, BACKLIGHT_OFF, 0, 0, 0);
        }
        let mode = self.link_state(phy).1;
        // A hub of ours stays awake, to tell what comes and goes.
        let ours = self.outs[o].trunk.is_some() || self.outs[o].behind.is_some();
        if let (true, false, Some(line)) = (matches!(mode, MODE_DP | MODE_MST), ours, self.outs[o].line) {
            if self.plugged(o) {
                if mode == MODE_MST {
                    // The firmware's streams.
                    self.dpcd_write(line, 0x111, &[0]);
                }
                self.dpcd_write(line, 0x600, &[2]);
            }
        }
        if let Err(e) = self.transmitter(o, DISABLE, mode as u8, 0, 0) {
            self.note(e);
        }
        self.link_enable(phy, false);
        set!(self, DIG0_DIG_BE_CNTL[phy], DIG_FE_SOURCE_SELECT: 0);
        if self.split() {
            set!(self, SYMCLKA_CLOCK_ENABLE[phy], SYMCLKA_CLOCK_ENABLE: 0);
        }
    }

    /// The link of output `o` up, and the picture on it.
    pub(crate) fn link_up(&mut self, o: usize, t: &Timing) -> Result<(), String> {
        let phy = self.outs[o].phy;
        // Monitors behind a hub share the transmitter.
        let main = self.outs[o].behind.map_or(o, |b| b.root);
        if !self.outs[main].ready {
            self.transmitter(o, INIT, 0, 4, 0)?;
            if let Some(line) = self.outs[o].line {
                let pin = self.outs[o].hpd.unwrap_or(0);
                set!(self, DP_AUX0_AUX_CONTROL[line], AUX_HPD_SEL: pin, AUX_LS_READ_EN: 0);
                set!(self, DP_AUX0_AUX_DPHY_RX_CONTROL0[line], AUX_RX_RECEIVE_WINDOW: 0);
            }
            self.outs[main].ready = true;
        }
        if let Some(pin) = self.outs[o].hpd {
            set!(self, DIG0_DIG_BE_CNTL[phy], DIG_HPD_SELECT: pin);
        }
        match self.outs[o].sink.clone() {
            Some(Sink::Dp(d)) => self.dp_up(o, phy, &d, t),
            Some(Sink::Tmds(m)) => self.tmds_up(o, phy, &m, t),
            None => Err(String::from("no monitor")),
        }
    }

    fn tmds_up(&mut self, o: usize, phy: usize, m: &Monitor, t: &Timing) -> Result<(), String> {
        let mode = if m.hdmi { MODE_HDMI } else { MODE_DVI };
        if m.hdmi && m.scrambling {
            if let Some(line) = self.outs[o].line {
                // SCDC: scrambling and the clock's division, or neither.
                let v = if t.clock_khz > SCRAMBLED_KHZ { 3 } else { 0 };
                let _ = self.i2c(line, 0x54, &[0x20, v], &mut []);
            }
        }
        let front = self.outs[o].front;
        self.link_mode(phy, mode, front);
        // Linux writes it by the link encoder's number or by the front end's,
        // which there are the same.
        for n in [phy, front] {
            set!(self, DIG0_DIG_CLOCK_PATTERN[n], DIG_CLOCK_PATTERN: 0x1f);
        }
        self.dig_start(front);
        self.transmitter(o, ENABLE, mode as u8, 4, t.clock_khz)?;
        self.link_enable(phy, true);
        Ok(())
    }

    fn dp_up(&mut self, o: usize, phy: usize, d: &DpSink, t: &Timing) -> Result<(), String> {
        let line = self.outs[o].line.ok_or("no AUX channel")?;
        self.dpcd_write(line, 0x600, &[1]);
        self.us(1000);
        self.hub_wake(o);
        if let Some((rate, lanes)) = self.hub_runs(o) {
            return self.dp_show(o, t, rate, lanes);
        }
        let (front, mode) = (self.outs[o].front, if self.outs[o].behind.is_some() { MODE_MST } else { MODE_DP });
        let mut why = String::from("no link is fast enough");
        let list = match self.hub_links(o) {
            Some(l) => l,
            None => links(t.clock_khz, self.cable_lanes(o, d.lanes), &d.rates),
        };
        for (rate, index, lanes) in list {
            self.link_mode(phy, mode, front);
            set!(self, DP0_DP_CONFIG[phy], DP_UDI_LANES: lanes - 1);
            if self.shared_plls() {
                if let Some(p) = self.lit.iter().find(|l| l.output == o).map(|l| l.pipe) {
                    self.link_clock(o, p, t, rate)?;
                }
            }
            self.transmitter(o, ENABLE, mode as u8, lanes, rate)?;
            self.link_enable(phy, true);
            match self.train(o, phy, line, d, (rate, index, lanes)) {
                Ok(()) => {
                    // The picture's framing, then the picture.
                    set!(self, DP0_DP_LINK_FRAMING_CNTL[phy], DP_IDLE_BS_INTERVAL: 0x2000, DP_VBID_DISABLE: 0, DP_VID_ENHANCED_FRAME_MODE: 1);
                    set!(self, DP0_DP_DPHY_SCRAM_CNTL[phy], DPHY_SCRAMBLER_BS_COUNT: 0x1ff);
                    set!(self, DP0_DP_LINK_CNTL[phy], DP_LINK_TRAINING_COMPLETE: 1);
                    self.dp_show(o, t, rate, lanes)?;
                    if self.outs[o].kind == Kind::Edp {
                        let _ = self.transmitter(o, BACKLIGHT_ON, 0, 0, 0);
                    }
                    self.note(format!("DisplayPort link: {lanes} lanes at {} Mbit/s", rate / 100));
                    return Ok(());
                }
                Err(e) => {
                    why = format!("{lanes} lanes at {} Mbit/s: {e}", rate / 100);
                    self.note(why.clone());
                    self.transmitter(o, DISABLE, mode as u8, 0, 0)?;
                    self.link_enable(phy, false);
                }
            }
        }
        Err(why)
    }

    /// The picture of output `o` on a link that is up.
    fn dp_show(&mut self, o: usize, t: &Timing, rate: u32, lanes: u32) -> Result<(), String> {
        if let Some(p) = self.lit.iter().find(|l| l.output == o).map(|l| l.pipe).filter(|_| self.old()) {
            self.dce_early(p, t, lanes);
        }
        self.hub_join(o, t.clock_khz, rate, lanes)?;
        self.dp_unblank(self.outs[o].front, t.clock_khz, rate);
        Ok(())
    }

    /// The lanes of the cable in output `o`, if the monitor has `most`.
    pub(crate) fn cable_lanes(&mut self, o: usize, most: u32) -> u32 {
        if self.dmub.is_none() || self.outs[o].object as u16 != USB_C {
            return most;
        }
        // The other two pairs may be USB's.
        match self.dmub_send(dmub::QUERY_DP_ALT, 4, &[self.outs[o].phy as u32]).map(u32::to_le_bytes) {
            Ok([_, usb, _, four]) if usb == 0 || four != 0 => most,
            Ok(_) => most.min(2),
            Err(e) => {
                self.note(e);
                most
            }
        }
    }

    fn drive(&mut self, o: usize, levels: &[u8; 4], lanes: u32, rate: u32) -> Result<(), String> {
        for l in 0..lanes {
            // The table takes the lane with the number of lanes; the levels
            // without the "that is all I have" bits.
            self.transmitter(o, LEVELS, levels[l as usize] & 0x1b, lanes, rate)?;
        }
        Ok(())
    }

    fn pattern(&mut self, phy: usize, n: u32) {
        put!(self, DP0_DP_DPHY_TRAINING_PATTERN_SEL[phy], DPHY_TRAINING_PATTERN_SEL: n - 1);
        set!(self, DP0_DP_LINK_CNTL[phy], DP_LINK_TRAINING_COMPLETE: 0);
        set!(self, DP0_DP_DPHY_CNTL[phy], DPHY_BYPASS: 0);
        set!(self, DP0_DP_DPHY_PRBS_CNTL[phy], DPHY_PRBS_EN: 0);
    }

    /// DisplayPort link training: the clock, then the symbols.
    fn train(&mut self, o: usize, phy: usize, line: usize, d: &DpSink, (rate, index, lanes): (u32, Option<u8>, u32)) -> Result<(), String> {
        const SILENT: &str = "the monitor stopped answering";
        let n = lanes as usize;
        // 8b/10b, no spread spectrum; the lanes and the rate.
        let bw = if index.is_some() { 0 } else { (rate / 27_000) as u8 };
        let mut ok = self.dpcd_write(line, 0x107, &[0, 1]) && self.dpcd_write(line, 0x100, &[bw, lanes as u8 | (d.enhanced as u8) << 7]);
        if let Some(i) = index {
            ok = ok && self.dpcd_write(line, 0x115, &[i]);
        }
        if !ok {
            return Err(String::from("the monitor does not take the link's settings"));
        }
        let mut levels = [0u8; 4];
        self.drive(o, &levels, lanes, rate)?;
        self.pattern(phy, 1);
        // Pattern and drive in one message; 0x20: not scrambled.
        if !self.dpcd_write(line, 0x102, &[&[0x21][..], &levels[..n]].concat()) {
            return Err(String::from(SILENT));
        }
        let (mut same, mut full, mut locked) = (1, false, false);
        let mut st = [0u8; 6];
        for _ in 0..if d.rev >= 0x14 { 10 } else { 80 } {
            self.us(if d.interval == 0 || d.rev >= 0x14 { 100 } else { d.interval as u32 * 4000 });
            if !self.dpcd_read(line, 0x202, &mut st) {
                return Err(String::from(SILENT));
            }
            if link_ok(&st, lanes, false) {
                locked = true;
                break;
            }
            if same == 5 || full {
                break;
            }
            let next = adjust(&st, lanes);
            same = if next == levels { same + 1 } else { 1 };
            levels = next;
            self.drive(o, &levels, lanes, rate)?;
            if !self.dpcd_write(line, 0x103, &levels[..n]) {
                return Err(String::from(SILENT));
            }
            full = levels[..n].iter().all(|s| s & 4 != 0);
        }
        if !locked {
            return Err(String::from("the monitor does not lock on the link's clock"));
        }

        // Pattern 4 is scrambled, and its number on the wire is 7.
        let (pattern, code) = match rate {
            810_000 if d.tps4 => (4, 7),
            540_000.. if d.tps3 => (3, 0x23),
            _ => (2, 0x22),
        };
        self.pattern(phy, pattern);
        if !self.dpcd_write(line, 0x102, &[&[code][..], &levels[..n]].concat()) {
            return Err(String::from(SILENT));
        }
        let mut trained = false;
        for _ in 0..6 {
            self.us(if d.interval == 0 { 400 } else { d.interval as u32 * 4000 });
            if !self.dpcd_read(line, 0x202, &mut st) || !link_ok(&st, lanes, false) {
                break;
            }
            if link_ok(&st, lanes, true) {
                trained = true;
                break;
            }
            levels = adjust(&st, lanes);
            self.drive(o, &levels, lanes, rate)?;
            if !self.dpcd_write(line, 0x103, &levels[..n]) {
                break;
            }
        }
        self.dpcd_write(line, 0x102, &[0]);
        if !trained {
            return Err(String::from("the link's symbols do not line up"));
        }
        Ok(())
    }
}
