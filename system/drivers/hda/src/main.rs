//! Intel High Definition Audio driver: plays sound through the analog
//! outputs of the first codec that has them, records from its best analog
//! input (a microphone, else the line in), and plays through the monitors on
//! HDMI and DisplayPort that have loudspeakers (see `hdmi.rs`).
//!
//! The controller talks to its codecs through two rings in memory (CORB for
//! commands, RIRB for answers). The driver walks the codec's widgets, finds
//! the output pins (speakers, headphones, line out) and, for each, a path
//! back to a digital-to-analog converter through mixers and selectors. Every
//! amplifier on the way is unmuted at 0 dB and every converter listens to
//! one output stream: 48 kHz, 16-bit stereo, played from a ring of four
//! periods. Recording goes the other way: from the input pin through
//! selectors to an analog-to-digital converter, which feeds the first input
//! stream, in the same format, into a ring of its own while a program
//! records.
//!
//! The monitors are a second output with a stream of its own, offered while
//! one that plays sound is plugged in. A graphics card has a controller for
//! them alone; Intel's graphics put their codec next to the analog one.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;
use justdrv::pcm::{CaptureRing, Hardware, PcmRing};
use justdrv::{
    AudioDesc, CaptureDesc, DeviceInfo, Dma, Mmio, Mutex, Pci, Status, AUDIO_SECONDARY, AUDIO_UNPLUGGED, E_IO, E_NODEV, E_NOMEM, OK, RES_MEMORY,
};
use hda_hdmi::{Bus, Hdmi};
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

justdrv::driver! {
    name: "hda",
    version: "1.4.0",
    probe: probe,
}

const GCAP: usize = 0x00;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0E;
const INTCTL: usize = 0x20;
const INTSTS: usize = 0x24;
const WALCLK: usize = 0x30;
const CORBLBASE: usize = 0x40;
const CORBWP: usize = 0x48;
const CORBRP: usize = 0x4A;
const CORBCTL: usize = 0x4C;
const CORBSIZE: usize = 0x4E;
const RIRBLBASE: usize = 0x50;
const RIRBWP: usize = 0x58;
const RINTCNT: usize = 0x5A;
const RIRBCTL: usize = 0x5C;
const RIRBSTS: usize = 0x5D;
const RIRBSIZE: usize = 0x5E;
const ICOI: usize = 0x60;
const ICII: usize = 0x64;
const ICIS: usize = 0x68;

// Stream descriptor registers, from the descriptor's base.
const SD_CTL: usize = 0x00;
const SD_STS: usize = 0x03;
const SD_LPIB: usize = 0x04;
const SD_CBL: usize = 0x08;
const SD_LVI: usize = 0x0C;
const SD_FMT: usize = 0x12;
const SD_BDPL: usize = 0x18;
const SD_BDPU: usize = 0x1C;

const CTL_RESET: u32 = 1 << 0;
const CTL_RUN: u32 = 1 << 1;
const CTL_IOCE: u32 = 1 << 2;
const STS_BCIS: u8 = 1 << 2;

// Verbs
const GET_PARAMETER: u32 = 0xF00;
const GET_CONNECTION: u32 = 0xF02;
const GET_CONFIG_DEFAULT: u32 = 0xF1C;
const SET_SELECT: u32 = 0x701;
const SET_POWER: u32 = 0x705;
const SET_STREAM: u32 = 0x706;
const SET_PIN_CONTROL: u32 = 0x707;
const SET_EAPD: u32 = 0x70C;
/// 4-bit verbs, with a 16-bit payload.
const SET_FORMAT: u32 = 0x2;
const SET_AMP: u32 = 0x3;

// Parameters
const P_NODE_COUNT: u32 = 0x04;
const P_FUNCTION_TYPE: u32 = 0x05;
const P_WIDGET_CAPS: u32 = 0x09;
const P_PIN_CAPS: u32 = 0x0C;
const P_CONNECTIONS: u32 = 0x0E;
const P_OUT_AMP: u32 = 0x12;
const P_IN_AMP: u32 = 0x0D;
const P_VENDOR: u32 = 0x00;

const W_OUTPUT: u32 = 0;
const W_INPUT: u32 = 1;
const W_MIXER: u32 = 2;
const W_SELECTOR: u32 = 3;
const W_PIN: u32 = 4;

/// 48 kHz, 16 bits, 2 channels.
const FORMAT: u16 = 0x0011;
const RATE: u32 = 48_000;
const STREAM_TAG: u32 = 1;
const PERIODS: usize = 4;
const PERIOD_BYTES: usize = 4096 * 4;
/// Recording has a tag of its own (some controllers want them different
/// in the two directions) and shorter periods, read as they fill: 170 ms
/// in all.
const CAPTURE_TAG: u32 = 2;
const MONITOR_TAG: u32 = 3;
const CAPTURE_PERIODS: usize = 8;
const CAPTURE_PERIOD_BYTES: usize = 4096;

struct Controller {
    regs: Mmio,
    corb: Dma,
    rirb: Dma,
    rirb_read: core::cell::Cell<u16>,
    immediate: core::cell::Cell<bool>,
    /// The device does not look in the processor's caches.
    flush: bool,
}

/// Writes out, and forgets, what the processor's caches have of `bytes`.
fn flush_cache(bytes: &[u8]) {
    let start = bytes.as_ptr() as usize & !63;
    for line in (start..bytes.as_ptr() as usize + bytes.len()).step_by(64) {
        // SAFETY: a line of memory that `bytes` covers; its contents stay.
        unsafe { core::arch::asm!("clflush [{}]", in(reg) line, options(nostack, preserves_flags)) };
    }
    core::sync::atomic::fence(Ordering::SeqCst);
}

impl Bus for Controller {
    fn command(&self, codec: u32, node: u32, verb: u32) -> u32 {
        Controller::command(self, codec, node, verb).unwrap_or(0)
    }
    fn sleep_ms(&self, ms: u64) {
        justdrv::sleep_ms(ms);
    }
    fn connections(&self, codec: u32, node: u32) -> Vec<u32> {
        Controller::connections(self, codec, node)
    }
}

impl Controller {
    /// Sends a verb to a codec and returns its answer.
    fn command(&self, codec: u32, node: u32, verb: u32) -> Option<u32> {
        let word = codec << 28 | node << 20 | verb;
        if self.immediate.get() {
            return self.command_immediate(word);
        }
        let wp = (self.regs.read16(CORBWP) as usize + 1) % 256;
        self.corb.write::<u32>(wp * 4, word);
        if self.flush {
            flush_cache(&self.corb.as_slice()[wp * 4..wp * 4 + 4]);
        }
        self.regs.write16(CORBWP, wp as u16);
        let want = (self.rirb_read.get() + 1) % 256;
        if !justdrv::wait_until(100, || self.regs.read16(RIRBWP) & 0xFF == want) {
            // The rings do not work on this controller: use the immediate
            // command registers from now on.
            justdrv::warn!("command rings do not answer; using immediate commands");
            self.immediate.set(true);
            return self.command_immediate(word);
        }
        self.rirb_read.set(want);
        // Some controllers hold further answers until the status is cleared.
        self.regs.write8(RIRBSTS, 0x05);
        if self.flush {
            flush_cache(&self.rirb.as_slice()[want as usize * 8..want as usize * 8 + 8]);
        }
        Some(self.rirb.read::<u32>(want as usize * 8))
    }

    fn command_immediate(&self, word: u32) -> Option<u32> {
        if !justdrv::wait_until(100, || self.regs.read16(ICIS) & 1 == 0) {
            return None;
        }
        self.regs.write16(ICIS, 2); // clear "answer valid"
        self.regs.write32(ICOI, word);
        self.regs.write16(ICIS, 1);
        justdrv::wait_until(100, || self.regs.read16(ICIS) & 3 == 2).then(|| self.regs.read32(ICII))
    }

    fn param(&self, codec: u32, node: u32, p: u32) -> u32 {
        self.command(codec, node, GET_PARAMETER << 8 | p).unwrap_or(0)
    }

    /// The nodes a widget takes its input from.
    fn connections(&self, codec: u32, node: u32) -> Vec<u32> {
        let info = self.param(codec, node, P_CONNECTIONS);
        let long = info & 0x80 != 0;
        let count = info & 0x7F;
        let (per_word, bits) = if long { (2, 16) } else { (4, 8) };
        let mut out: Vec<u32> = Vec::new();
        let mut i = 0;
        while i < count {
            let word = self.command(codec, node, GET_CONNECTION << 8 | i).unwrap_or(0);
            for k in 0..per_word {
                if i + k >= count {
                    break;
                }
                let e = (word >> (k * bits)) & ((1 << bits) - 1);
                let range = e & (1 << (bits - 1)) != 0;
                let id = e & ((1 << (bits - 1)) - 1);
                match (range, out.last().copied()) {
                    // A range: every node from the previous entry to this one.
                    (true, Some(prev)) if id > prev && id - prev < 64 => out.extend(prev + 1..=id),
                    _ => out.push(id),
                }
            }
            i += per_word;
        }
        out
    }
}

/// The widgets of an audio function group.
struct Codec<'a> {
    hda: &'a Controller,
    addr: u32,
    afg: u32,
    first: u32,
    count: u32,
}

impl<'a> Codec<'a> {
    fn new(hda: &'a Controller, addr: u32, afg: u32) -> Codec<'a> {
        let widgets = hda.param(addr, afg, P_NODE_COUNT);
        Codec { hda, addr, afg, first: (widgets >> 16) & 0xFF, count: widgets & 0xFF }
    }

    fn caps(&self, node: u32) -> u32 {
        self.hda.param(self.addr, node, P_WIDGET_CAPS)
    }

    fn kind(&self, node: u32) -> u32 {
        (self.caps(node) >> 20) & 0xF
    }

    fn verb(&self, node: u32, verb: u32, payload: u32) {
        self.hda.command(self.addr, node, verb << 8 | payload);
    }

    /// Unmutes an amplifier at 0 dB: output (`input` None) or one input.
    fn unmute(&self, node: u32, input: Option<u32>) {
        let caps = self.caps(node);
        let (present, p) = match input {
            None => (caps & (1 << 2) != 0, P_OUT_AMP),
            Some(_) => (caps & (1 << 1) != 0, P_IN_AMP),
        };
        if !present {
            return;
        }
        // Amplifier capabilities of the widget, or of the group by default.
        let amp = if caps & (1 << 3) != 0 { self.hda.param(self.addr, node, p) } else { self.hda.param(self.addr, self.afg, p) };
        let zero_db = amp & 0x7F;
        let payload = match input {
            None => 0xB000 | zero_db,
            Some(i) => 0x7000 | i << 8 | zero_db,
        };
        self.hda.command(self.addr, node, SET_AMP << 16 | payload);
    }

    /// Finds a path from `node` back to a converter: the nodes on the way,
    /// each with the index of the input taken.
    fn path_to_dac(&self, node: u32, depth: u32, path: &mut Vec<(u32, u32)>) -> Option<u32> {
        if depth > 6 {
            return None;
        }
        for (i, c) in self.hda.connections(self.addr, node).into_iter().enumerate() {
            if c < self.first || c >= self.first + self.count || path.iter().any(|&(n, _)| n == c) {
                continue;
            }
            let caps = self.caps(c);
            if caps & (1 << 9) != 0 {
                continue; // digital (S/PDIF, HDMI)
            }
            path.push((node, i as u32));
            match (caps >> 20) & 0xF {
                W_OUTPUT => return Some(c),
                W_MIXER | W_SELECTOR => {
                    if let Some(dac) = self.path_to_dac(c, depth + 1, path) {
                        return Some(dac);
                    }
                }
                _ => {}
            }
            path.pop();
        }
        None
    }

    /// Sets up every analog output pin. Returns the pins' kinds and the
    /// converters used.
    fn setup_outputs(&self) -> (Vec<&'static str>, Vec<u32>) {
        let mut kinds = Vec::new();
        let mut dacs: Vec<u32> = Vec::new();
        for node in self.first..self.first + self.count {
            if self.kind(node) != W_PIN || self.caps(node) & (1 << 9) != 0 {
                continue;
            }
            let pin_caps = self.hda.param(self.addr, node, P_PIN_CAPS);
            if pin_caps & (1 << 4) == 0 {
                continue; // cannot output
            }
            let config = self.hda.command(self.addr, node, GET_CONFIG_DEFAULT << 8).unwrap_or(0);
            if config >> 30 == 1 {
                continue; // nothing is connected to it
            }
            let kind = match (config >> 20) & 0xF {
                0 => "line out",
                1 => "speaker",
                2 => "headphones",
                _ => continue,
            };
            let mut path = Vec::new();
            let Some(dac) = self.path_to_dac(node, 0, &mut path) else { continue };
            // Power, route and unmute everything from the converter to the pin.
            self.verb(dac, SET_POWER, 0);
            self.unmute(dac, None);
            for &(n, input) in &path {
                self.verb(n, SET_POWER, 0);
                if self.hda.connections(self.addr, n).len() > 1 && self.kind(n) != W_MIXER {
                    self.verb(n, SET_SELECT, input);
                }
                if self.kind(n) == W_MIXER {
                    self.unmute(n, Some(input));
                }
                self.unmute(n, None);
            }
            // Output on, headphone amplifier for headphones, external
            // amplifier (EAPD) on where there is one.
            let control = if kind == "headphones" { 0xC0 } else { 0x40 };
            self.verb(node, SET_PIN_CONTROL, control);
            if pin_caps & (1 << 16) != 0 {
                self.verb(node, SET_EAPD, 2);
            }
            if !dacs.contains(&dac) {
                dacs.push(dac);
            }
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        for &dac in &dacs {
            self.verb(dac, SET_STREAM, STREAM_TAG << 4);
            self.hda.command(self.addr, dac, SET_FORMAT << 16 | FORMAT as u32);
        }
        (kinds, dacs)
    }

    /// What an input pin records, if it is an analog one connected to
    /// something: a microphone, the line in or the auxiliary input, with
    /// a rank (the lower, the better to record from).
    fn input_kind(&self, pin: u32) -> Option<(u32, &'static str)> {
        if self.caps(pin) & (1 << 9) != 0 || self.hda.param(self.addr, pin, P_PIN_CAPS) & (1 << 5) == 0 {
            return None; // digital, or cannot input
        }
        let config = self.hda.command(self.addr, pin, GET_CONFIG_DEFAULT << 8).unwrap_or(0);
        if config >> 30 == 1 {
            return None; // nothing is connected to it
        }
        match (config >> 20) & 0xF {
            0xA => Some((0, "mic")),
            8 => Some((1, "line in")),
            9 => Some((2, "aux in")),
            _ => None,
        }
    }

    /// Finds a path from `node` (a converter, or a mixer or selector on the
    /// way) to an input pin of rank `want`: the nodes on the way, each with
    /// the index of the input taken, and the pin.
    fn path_to_pin(&self, node: u32, want: u32, depth: u32, path: &mut Vec<(u32, u32)>) -> Option<u32> {
        if depth > 6 {
            return None;
        }
        for (i, c) in self.hda.connections(self.addr, node).into_iter().enumerate() {
            if c < self.first || c >= self.first + self.count || path.iter().any(|&(n, _)| n == c) {
                continue;
            }
            path.push((node, i as u32));
            match self.kind(c) {
                W_PIN if self.input_kind(c).is_some_and(|(rank, _)| rank == want) => return Some(c),
                W_MIXER | W_SELECTOR => {
                    if let Some(pin) = self.path_to_pin(c, want, depth + 1, path) {
                        return Some(pin);
                    }
                }
                _ => {}
            }
            path.pop();
        }
        None
    }

    /// Sets up the best input to record from, on the first analog
    /// converter that reaches it. Returns its kind.
    fn setup_input(&self) -> Option<&'static str> {
        let adcs: Vec<u32> =
            (self.first..self.first + self.count).filter(|&n| self.kind(n) == W_INPUT && self.caps(n) & (1 << 9) == 0).collect();
        for want in 0..3 {
            for &adc in &adcs {
                let mut path = Vec::new();
                let Some(pin) = self.path_to_pin(adc, want, 0, &mut path) else { continue };
                // Power, route and unmute everything from the pin to the
                // converter; a converter's amplifier is on its inputs, like
                // a mixer's.
                for &(n, input) in &path {
                    self.verb(n, SET_POWER, 0);
                    if self.hda.connections(self.addr, n).len() > 1 && self.kind(n) != W_MIXER {
                        self.verb(n, SET_SELECT, input);
                    }
                    if self.kind(n) == W_MIXER || n == adc {
                        self.unmute(n, Some(input));
                    }
                    self.unmute(n, None);
                }
                // Input on, with a microphone's bias voltage at 80 % where
                // the pin has one, and the pin's boost at 0 dB.
                let pin_caps = self.hda.param(self.addr, pin, P_PIN_CAPS);
                let vref = if want == 0 && pin_caps & (1 << 12) != 0 { 4 } else { 0 };
                self.verb(pin, SET_POWER, 0);
                self.verb(pin, SET_PIN_CONTROL, 0x20 | vref);
                self.unmute(pin, Some(0));
                self.verb(adc, SET_STREAM, CAPTURE_TAG << 4);
                self.hda.command(self.addr, adc, SET_FORMAT << 16 | FORMAT as u32);
                return self.input_kind(pin).map(|(_, kind)| kind);
            }
        }
        None
    }

}

/// A stream, for its PCM ring.
struct Stream {
    regs: Mmio,
    base: usize,
    /// As the controller's.
    flush: bool,
}

impl Stream {
    fn ctl(&self) -> u32 {
        self.regs.read32(self.base + SD_CTL) & 0x00FF_FFFF
    }

    fn set_ctl(&self, v: u32) {
        // CTL is 3 bytes; the fourth is the status register.
        self.regs.write16(self.base + SD_CTL, v as u16);
        self.regs.write8(self.base + SD_CTL + 2, (v >> 16) as u8);
    }
}

impl Hardware for Stream {
    fn position(&self) -> usize {
        self.regs.read32(self.base + SD_LPIB) as usize
    }

    fn start(&self) {
        self.regs.write8(self.base + SD_STS, 0x1C);
        self.set_ctl(self.ctl() | CTL_RUN | CTL_IOCE);
    }

    fn stop(&self) {
        self.set_ctl(self.ctl() & !CTL_RUN);
        justdrv::wait_until(10, || self.ctl() & CTL_RUN == 0);
    }

    fn wrote(&self, bytes: &[u8]) {
        if self.flush {
            flush_cache(bytes);
        }
    }
}

// SAFETY: MMIO registers; the ring serialises use.
unsafe impl Sync for Stream {}

/// A sound output: the ring its stream plays and what sets the stream up.
struct Card {
    ring: PcmRing<Stream>,
    bdl: u64,
    tag: u32,
    /// The stream's bit in INTCTL.
    bit: u32,
}

impl Card {
    /// Output stream `n` of the controller, which has `inputs` input ones.
    fn new(regs: Mmio, inputs: u16, n: u32, tag: u32, flush: bool) -> Option<Card> {
        let index = inputs as u32 + n;
        let (buf, bdl) = buffers(PERIODS, PERIOD_BYTES)?;
        let c = Card { ring: PcmRing::new(Stream { regs, base: 0x80 + index as usize * 0x20, flush }, buf), bdl, tag, bit: 1 << index };
        c.setup();
        Some(c)
    }

    fn setup(&self) {
        setup_stream(&self.ring.hw, self.bdl, self.tag, PERIODS * PERIOD_BYTES, PERIODS);
    }
}

/// The codecs of the monitors' connectors.
struct Monitors {
    codecs: Vec<Hdmi>,
    /// The codecs looked at (STATESTS): others may show up once the
    /// graphics driver has powered them.
    seen: u16,
    /// What `audio_register` said, once a monitor with sound came.
    output: Option<Status>,
    /// The controller is off, or did not come back: the thread waits.
    asleep: bool,
}

struct Device {
    id: u32,
    /// The speakers, headphones and line outputs, if the codec has any.
    analog: Option<Card>,
    /// The input stream, if the codec has an input to record from.
    capture: Option<CaptureRing<Stream>>,
    capture_bdl: u64,
    /// Used at probe and with `monitors` locked.
    hda: Controller,
    pci: Pci,
    vendor: u16,
    /// Broadwell's controller for the monitors, inside the graphics.
    broadwell: bool,
    /// The codec and audio function group playing.
    codec: (u32, u32),
    inputs: u16,
    /// The output stream for the monitors, if one is left.
    spare: Option<u32>,
    monitors: Mutex<Monitors>,
    /// The monitors' output: made when the first one comes, kept for good.
    monitor_card: AtomicPtr<Card>,
    has_irq: AtomicBool,
}

impl Device {
    fn monitor_card(&self) -> Option<&'static Card> {
        // SAFETY: null, or leaked.
        unsafe { self.monitor_card.load(Ordering::Acquire).as_ref() }
    }

    fn cards(&self) -> impl Iterator<Item = &Card> {
        self.analog.iter().chain(self.monitor_card())
    }

    /// Turns on the interrupts wanted: the controller's and those of the
    /// streams in use.
    fn interrupts(&self) {
        if self.has_irq.load(Ordering::Relaxed) {
            let bits = self.cards().fold(1 << 31 | self.capture.is_some() as u32, |b, c| b | c.bit);
            self.hda.regs.write32(INTCTL, bits);
        }
    }

    /// The controller after sleep, which forgot everything, as did the
    /// codecs: set up again.
    fn restart(&self, m: &mut Monitors) -> bool {
        let regs = &self.hda.regs;
        if regs.read16(GCAP) == 0xFFFF {
            return false;
        }
        quirks(self.pci, self.vendor);
        if self.broadwell {
            set_link_clock(regs);
        }
        if !reset(regs) {
            return false;
        }
        start_rings(regs, &self.hda.corb, &self.hda.rirb);
        self.hda.rirb_read.set(0);
        let mut ok = true;
        if self.analog.is_some() {
            let (addr, afg) = self.codec;
            self.hda.command(addr, afg, SET_POWER << 8);
            let codec = Codec::new(&self.hda, addr, afg);
            ok = !codec.setup_outputs().1.is_empty();
            if let Some(c) = &self.capture {
                codec.setup_input();
                setup_stream(&c.hw, self.capture_bdl, CAPTURE_TAG, CAPTURE_PERIODS * CAPTURE_PERIOD_BYTES, CAPTURE_PERIODS);
            }
        }
        self.cards().for_each(Card::setup);
        // A monitors' codec that is not back yet is found again later.
        m.seen = regs.read16(STATESTS);
        m.codecs.retain(|h| m.seen & 1 << h.addr != 0);
        for h in &mut m.codecs {
            h.start(&self.hda);
        }
        self.interrupts();
        ok
    }

    /// Looks for codecs that showed up and monitors that came or left.
    fn look(&self, m: &mut Monitors) {
        let present = self.hda.regs.read16(STATESTS);
        if present == 0xFFFF {
            return;
        }
        for addr in (0..15).filter(|a| present & !m.seen & 1 << a != 0) {
            m.codecs.extend(function_groups(&self.hda, addr).into_iter().filter_map(|fg| find_monitors(&self.hda, addr, fg)));
        }
        m.seen |= present;
        let mut changed = false;
        for h in &mut m.codecs {
            changed |= h.poll(&self.hda);
        }
        if !changed {
            return;
        }
        let playing: Vec<&str> = m.codecs.iter().flat_map(|h| h.playing()).map(|e| if e.name.is_empty() { "a monitor" } else { e.name.as_str() }).collect();
        let plugged = !playing.is_empty();
        justdrv::info!("sound through {}", if plugged { playing.join(", ") } else { "no monitor".into() });
        if plugged && m.output.is_none() {
            m.output = self.add_output();
        }
        if let Some(n) = m.output {
            justdrv::audio_state(n, AUDIO_SECONDARY | if plugged { 0 } else { AUDIO_UNPLUGGED });
        }
    }

    /// The monitors' output, when the first of them comes.
    fn add_output(&self) -> Option<Status> {
        let regs = self.hda.regs;
        let card: &'static Card = Box::leak(Box::new(Card::new(regs, self.inputs, self.spare?, MONITOR_TAG, self.hda.flush)?));
        self.monitor_card.store(card as *const Card as *mut Card, Ordering::Release);
        self.interrupts();
        let n = add_card(self.id, card, "Monitor (HDMI, DisplayPort)");
        if n < 0 {
            justdrv::warn!("the monitors' sound output was refused ({n})");
        }
        Some(n)
    }
}

/// Registers a card with the kernel.
fn add_card(device: u32, card: &'static Card, name: &str) -> Status {
    let ctx = card as *const Card as *mut c_void;
    let desc: &'static AudioDesc = Box::leak(Box::new(AudioDesc { ctx, rate: RATE, channels: 2, write, drain, name: justdrv::model_name(name) }));
    let n = justdrv::audio_register(device, desc);
    justdrv::audio_queued(n, queued);
    n
}

/// Watches the monitors' connectors.
unsafe extern "C" fn watch(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Device.
    let d = unsafe { &*(ctx as *const Device) };
    loop {
        {
            let mut m = d.monitors.lock();
            if !m.asleep {
                d.look(&mut m);
            }
        }
        justdrv::sleep_ms(1000);
    }
}

/// Before sleep: playing stops, so do the controller's interrupts and rings.
unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Device.
    let d = unsafe { &*(ctx as *const Device) };
    d.monitors.lock().asleep = true;
    d.cards().for_each(|c| c.ring.pause());
    if let Some(c) = &d.capture {
        c.pause();
    }
    let regs = &d.hda.regs;
    regs.write32(INTCTL, 0);
    regs.write8(CORBCTL, 0);
    regs.write8(RIRBCTL, 0);
    OK
}

/// After sleep.
unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Device.
    let d = unsafe { &*(ctx as *const Device) };
    let mut m = d.monitors.lock();
    // Broadwell's own controller has no power until the graphics is back.
    if d.broadwell {
        justdrv::wait_until(3000, || d.hda.regs.read16(GCAP) != 0xFFFF);
    }
    let ok = d.restart(&mut m);
    m.asleep = !ok;
    drop(m);
    d.cards().for_each(|c| c.ring.unpause());
    if let Some(c) = &d.capture {
        c.unpause();
    }
    if ok {
        OK
    } else {
        E_IO
    }
}

/// What a maker's controllers want in configuration space.
fn quirks(pci: Pci, vendor: u16) {
    match vendor {
        // Traffic class 0 for the stream DMA (TCSEL).
        0x8086 => pci.write32(0x44, pci.read32(0x44) & !7),
        // NVIDIA: every access looks in the processor's caches.
        0x10DE => pci.write32(0x4C, pci.read32(0x4C) & !(0xF << 16) | 0xF << 16 | 1 << 8 | 1),
        _ => {}
    }
}

/// Broadwell's controller for the monitors makes the link's 24 MHz from the
/// graphics' core clock with a ratio that depends on that clock: the one
/// with which the link's own counter runs at the right speed.
fn set_link_clock(regs: &Mmio) {
    let set = |m: u16, n: u16| {
        regs.write16(0x100C, m);
        regs.write16(0x1010, n);
    };
    // For 337.5, 450, 540 and 675 MHz.
    let ratios = [(16, 225, 337_500), (4, 75, 450_000), (4, 90, 540_000), (8, 225, 675_000)];
    set(4, 75);
    regs.write32(GCTL, regs.read32(GCTL) | 1);
    justdrv::wait_until(100, || regs.read32(GCTL) & 1 != 0);
    let (from, start) = (regs.read32(WALCLK), justdrv::time_ms());
    justdrv::sleep_ms(100);
    let ticks = regs.read32(WALCLK).wrapping_sub(from) as u64;
    let core = ticks * 75 / 4 / (justdrv::time_ms() - start).max(1);
    let best = ratios.iter().min_by_key(|r| core.abs_diff(r.2)).unwrap_or(&ratios[1]);
    justdrv::info!("core clock about {} MHz", core / 1000);
    set(best.0, best.1);
}

/// A codec's audio function groups, powered.
fn function_groups(hda: &Controller, addr: u32) -> Vec<u32> {
    let nodes = hda.param(addr, 0, P_NODE_COUNT);
    let first = (nodes >> 16) & 0xFF;
    let groups: Vec<u32> = (first..first + (nodes & 0xFF)).filter(|&fg| hda.param(addr, fg, P_FUNCTION_TYPE) & 0xFF == 1).collect();
    for &fg in &groups {
        hda.command(addr, fg, SET_POWER << 8);
    }
    groups
}

/// The monitors' pins of a function group.
fn find_monitors(hda: &Controller, addr: u32, afg: u32) -> Option<Hdmi> {
    let c = Codec::new(hda, addr, afg);
    let h = Hdmi::find(hda, addr, afg, c.first..c.first + c.count, MONITOR_TAG, FORMAT)?;
    justdrv::info!("codec {:04x}:{:04x}: monitors", h.vendor >> 16, h.vendor & 0xFFFF);
    Some(h)
}

/// A stream reset and pointed at its buffer list (`periods` entries,
/// `bytes` in all), with stream tag `tag`.
fn setup_stream(stream: &Stream, bdl: u64, tag: u32, bytes: usize, periods: usize) {
    let (regs, base) = (&stream.regs, stream.base);
    stream.set_ctl(CTL_RESET);
    justdrv::wait_until(10, || stream.ctl() & CTL_RESET != 0);
    stream.set_ctl(0);
    justdrv::wait_until(10, || stream.ctl() & CTL_RESET == 0);
    regs.write32(base + SD_BDPL, bdl as u32);
    regs.write32(base + SD_BDPU, (bdl >> 32) as u32);
    regs.write32(base + SD_CBL, bytes as u32);
    regs.write16(base + SD_LVI, (periods - 1) as u16);
    regs.write16(base + SD_FMT, FORMAT);
    stream.set_ctl(tag << 20);
}

/// A buffer of `periods` periods of `bytes` each and its descriptor list,
/// with an interrupt at the end of each period. The list is kept for good:
/// it must outlive the stream.
fn buffers(periods: usize, bytes: usize) -> Option<(Dma, u64)> {
    let (buf, bdl) = (Dma::new(periods * bytes)?, Dma::new(4096)?);
    for i in 0..periods {
        bdl.write::<u64>(i * 16, buf.phys() + (i * bytes) as u64);
        bdl.write::<u32>(i * 16 + 8, bytes as u32);
        bdl.write::<u32>(i * 16 + 12, 1); // interrupt on completion
    }
    flush_cache(bdl.as_slice());
    let phys = bdl.phys();
    core::mem::forget(bdl);
    Some((buf, phys))
}

unsafe extern "C" fn write(ctx: *mut c_void, samples: *const i16, frames: usize) -> Status {
    // SAFETY: ctx is the leaked Card; samples hold frames * 2 values.
    let d = unsafe { &*(ctx as *const Card) };
    let bytes = unsafe { core::slice::from_raw_parts(samples as *const u8, frames * 4) };
    d.ring.write(bytes);
    OK
}

unsafe extern "C" fn drain(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Card.
    unsafe { &*(ctx as *const Card) }.ring.drain();
    OK
}

unsafe extern "C" fn queued(ctx: *mut c_void) -> usize {
    // SAFETY: ctx is the leaked Card; a frame is four bytes.
    unsafe { &*(ctx as *const Card) }.ring.queued() / 4
}

/// Starts (`on` 1) or stops recording.
unsafe extern "C" fn capture(ctx: *mut c_void, on: u32) -> Status {
    // SAFETY: ctx is the leaked Device.
    let d = unsafe { &*(ctx as *const Device) };
    let Some(c) = &d.capture else { return E_NODEV };
    if on != 0 {
        c.start();
    } else {
        c.stop();
    }
    OK
}

unsafe extern "C" fn read(ctx: *mut c_void, samples: *mut i16, frames: usize) -> Status {
    // SAFETY: ctx is the leaked Device; samples has room for frames * 2
    // values.
    let d = unsafe { &*(ctx as *const Device) };
    let Some(c) = &d.capture else { return 0 };
    let bytes = unsafe { core::slice::from_raw_parts_mut(samples as *mut u8, frames * 4) };
    // A frame is four bytes; about two of the capture's periods at most.
    (c.read(bytes, 4, 50) / 4) as Status
}

/// A stream's "buffer completed" status, cleared; true if it was set.
fn completed(s: &Stream) -> bool {
    let sts = s.regs.read8(s.base + SD_STS);
    if sts & STS_BCIS == 0 {
        return false;
    }
    s.regs.write8(s.base + SD_STS, sts & 0x1C);
    true
}

unsafe extern "C" fn irq(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Device.
    let d = unsafe { &*(ctx as *const Device) };
    for c in d.cards().filter(|c| completed(&c.ring.hw)) {
        c.ring.progress.signal();
    }
    if let Some(c) = d.capture.as_ref().filter(|c| completed(&c.hw)) {
        c.progress.signal();
    }
    let regs = &d.hda.regs;
    let int = regs.read32(INTSTS);
    if int & (1 << 30) != 0 {
        regs.write8(RIRBSTS, 0x05); // the answers are polled
    }
}

fn reset(regs: &Mmio) -> bool {
    regs.write32(GCTL, regs.read32(GCTL) & !1);
    if !justdrv::wait_until(100, || regs.read32(GCTL) & 1 == 0) {
        return false;
    }
    justdrv::sleep_ms(1);
    regs.write32(GCTL, regs.read32(GCTL) | 1);
    if !justdrv::wait_until(100, || regs.read32(GCTL) & 1 != 0) {
        return false;
    }
    // Codecs announce themselves within 521 µs.
    justdrv::sleep_ms(2);
    true
}

fn start_rings(regs: &Mmio, corb: &Dma, rirb: &Dma) {
    regs.write8(CORBCTL, 0);
    regs.write8(RIRBCTL, 0);
    justdrv::wait_until(10, || regs.read8(CORBCTL) & 2 == 0 && regs.read8(RIRBCTL) & 2 == 0);
    regs.write8(CORBSIZE, 2); // 256 entries
    regs.write32(CORBLBASE, corb.phys() as u32);
    regs.write32(CORBLBASE + 4, (corb.phys() >> 32) as u32);
    regs.write16(CORBRP, 1 << 15);
    justdrv::wait_until(10, || regs.read16(CORBRP) & (1 << 15) != 0);
    regs.write16(CORBRP, 0);
    justdrv::wait_until(10, || regs.read16(CORBRP) & (1 << 15) == 0);
    regs.write16(CORBWP, 0);
    regs.write8(RIRBSIZE, 2);
    regs.write32(RIRBLBASE, rirb.phys() as u32);
    regs.write32(RIRBLBASE + 4, (rirb.phys() >> 32) as u32);
    regs.write16(RIRBWP, 1 << 15);
    regs.write16(RINTCNT, 0xFF);
    regs.write8(CORBCTL, 2);
    regs.write8(RIRBCTL, 2);
}

/// Broadwell's controller for the monitors: it has no power until the
/// graphics driver turns it on.
unsafe extern "C" fn wait_for_power(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked DeviceInfo.
    let dev = unsafe { &*(ctx as *const DeviceInfo) };
    let Some(regs) = Mmio::map(dev.resources[0].base, 0x4000) else { return };
    while regs.read16(GCAP) == 0xFFFF {
        justdrv::sleep_ms(1000);
    }
    start(dev, regs);
}

fn probe(dev: &DeviceInfo) -> Status {
    let bar = dev.resources[0];
    if bar.kind != RES_MEMORY || bar.base == 0 {
        return E_NODEV;
    }
    Pci(dev.id).enable(false, true, true);
    let Some(regs) = Mmio::map(bar.base, 0x4000) else { return E_NOMEM };
    if is_broadwell(dev) && regs.read16(GCAP) == 0xFFFF {
        let dev: &'static DeviceInfo = Box::leak(Box::new(*dev));
        return justdrv::spawn("hda", wait_for_power, dev as *const DeviceInfo as *mut c_void);
    }
    start(dev, regs)
}

fn is_broadwell(dev: &DeviceInfo) -> bool {
    (dev.vendor, dev.device) == (0x8086, 0x160C)
}

fn start(dev: &DeviceInfo, regs: Mmio) -> Status {
    let pci = Pci(dev.id);
    quirks(pci, dev.vendor);
    let broadwell = is_broadwell(dev);
    if broadwell {
        set_link_clock(&regs);
    }
    if !reset(&regs) {
        justdrv::warn!("the controller does not come out of reset");
        return E_IO;
    }
    let gcap = regs.read16(GCAP);
    let (outputs, inputs) = ((gcap >> 12) & 0xF, (gcap >> 8) & 0xF);
    if outputs == 0 {
        justdrv::warn!("no output stream");
        return E_NODEV;
    }
    let (Some(corb), Some(rirb)) = (Dma::new(1024), Dma::new(2048)) else { return E_NOMEM };
    start_rings(&regs, &corb, &rirb);
    // AMD's graphics cards read memory without asking the processor's caches.
    let flush = dev.vendor == 0x1002;
    let hda = Controller { regs, corb, rirb, rirb_read: core::cell::Cell::new(0), immediate: core::cell::Cell::new(false), flush };

    let present = regs.read16(STATESTS);
    let mut chosen = None;
    let mut codecs = Vec::new();
    for addr in (0..15u32).filter(|a| present & (1 << a) != 0) {
        for fg in function_groups(&hda, addr) {
            if chosen.is_none() {
                let (kinds, dacs) = Codec::new(&hda, addr, fg).setup_outputs();
                if !dacs.is_empty() {
                    let vendor = hda.param(addr, 0, P_VENDOR);
                    justdrv::info!("codec {:04x}:{:04x}: {}", vendor >> 16, vendor & 0xFFFF, kinds.join(", "));
                    chosen = Some((kinds, (addr, fg)));
                }
            }
            codecs.extend(find_monitors(&hda, addr, fg));
        }
    }
    // The codec of Intel's graphics may have no power yet.
    if chosen.is_none() && codecs.is_empty() && dev.vendor != 0x8086 {
        justdrv::info!("nothing to play through on the codecs");
        return E_NODEV;
    }

    // The first output stream for the speakers, the next for the monitors.
    let mut analog = None;
    if chosen.is_some() {
        analog = Card::new(regs, inputs, 0, STREAM_TAG, flush);
        if analog.is_none() {
            return E_NOMEM;
        }
    }
    let spare = Some(analog.is_some() as u32).filter(|&n| n < outputs as u32);

    // The first input stream, if there is one and an input to record from.
    let codec = chosen.as_ref().map_or((0, 0), |c| c.1);
    let input = if inputs > 0 && analog.is_some() { Codec::new(&hda, codec.0, codec.1).setup_input() } else { None };
    let mut capture_bdl = 0;
    let capture = match input.and_then(|_| buffers(CAPTURE_PERIODS, CAPTURE_PERIOD_BYTES)) {
        Some((buf, bdl)) => {
            let stream = Stream { regs, base: 0x80, flush };
            setup_stream(&stream, bdl, CAPTURE_TAG, CAPTURE_PERIODS * CAPTURE_PERIOD_BYTES, CAPTURE_PERIODS);
            capture_bdl = bdl;
            Some(CaptureRing::new(stream, buf))
        }
        None => None,
    };

    let watched = spare.is_some() && (dev.vendor == 0x8086 || !codecs.is_empty());
    let d: &'static Device = Box::leak(Box::new(Device {
        id: dev.id,
        analog,
        capture,
        capture_bdl,
        hda,
        pci,
        vendor: dev.vendor,
        broadwell,
        codec,
        inputs,
        spare,
        monitors: Mutex::new(Monitors { codecs, seen: present, output: None, asleep: false }),
        monitor_card: AtomicPtr::new(core::ptr::null_mut()),
        has_irq: AtomicBool::new(false),
    }));
    let ctx = d as *const Device as *mut c_void;
    // Many of NVIDIA's cards lose message interrupts: there the rings are
    // looked at by the clock.
    if dev.vendor != 0x10DE && justdrv::irq_attach_any(dev, irq, ctx) {
        d.has_irq.store(true, Ordering::Relaxed);
        d.interrupts();
    }
    if let (Some(card), Some((kinds, _))) = (&d.analog, &chosen) {
        let n = add_card(dev.id, card, &format!("HD Audio, {}", kinds.join(", ")));
        if n < 0 {
            return n;
        }
    }
    if let Some(kind) = input.filter(|_| d.capture.is_some()) {
        let name = justdrv::model_name(&format!("HD Audio, {kind}"));
        let desc: &'static CaptureDesc = Box::leak(Box::new(CaptureDesc { ctx, rate: RATE, channels: 2, capture: self::capture, read, name }));
        justdrv::info!("recording from the {kind}");
        justdrv::capture_register(dev.id, desc);
    }
    if watched {
        justdrv::spawn("hda", watch, ctx);
    }
    justdrv::power_hooks(dev.id, ctx, Some(suspend), resume);
    OK
}
