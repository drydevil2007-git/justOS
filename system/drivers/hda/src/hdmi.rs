//! Sound through the monitor: the codec that a graphics card puts on the HD
//! Audio link, with a pin for each HDMI or DisplayPort connector.
//!
//! The graphics driver tells the codec what is plugged in (the ELD, a digest
//! of the monitor's EDID) and mixes the samples into the picture's signal.
//! Here every pin whose monitor plays sound gets a converter of its own; all
//! the converters listen to the same stream, so that every such monitor
//! plays.
//!
//! The verbs are those of the HD Audio specification 1.0a. What Intel, AMD
//! and NVIDIA do their own way follows Linux's patch_hdmi.c, read as a
//! description of the hardware. Never tried on a real card.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// The link to the codecs.
pub trait Bus {
    /// Sends a 20-bit verb; 0 when nothing answers.
    fn command(&self, codec: u32, node: u32, verb: u32) -> u32;
    fn sleep_ms(&self, ms: u64);
    fn connections(&self, codec: u32, node: u32) -> Vec<u32>;
}

const GET_PARAMETER: u32 = 0xF00;
const GET_PIN_SENSE: u32 = 0xF09;
const GET_CONFIG_DEFAULT: u32 = 0xF1C;
const GET_DIP_SIZE: u32 = 0xF2E;
const GET_ELD: u32 = 0xF2F;
const SET_SELECT: u32 = 0x701;
const SET_POWER: u32 = 0x705;
const SET_STREAM: u32 = 0x706;
const SET_PIN_CONTROL: u32 = 0x707;
const SET_DIGITAL: u32 = 0x70D;
const SET_CHANNEL_COUNT: u32 = 0x72D;
const SET_DIP_INDEX: u32 = 0x730;
const SET_DIP_DATA: u32 = 0x731;
const SET_DIP_XMIT: u32 = 0x732;
const SET_CHANNEL_SLOT: u32 = 0x734;
const SET_DIGITAL_3: u32 = 0x73E;
const SET_DEVICE: u32 = 0x735;

// Intel's vendor widget.
const INTEL_GET: u32 = 0xF81;
const INTEL_SET: u32 = 0x781;

// AMD's own verbs, on a pin (the ramp on a converter).
const AMD_RAMP: u32 = 0x770;
const AMD_ALLOCATION: u32 = 0x771;
const AMD_DOWNMIX: u32 = 0x772;
const AMD_SLOTS: u32 = 0x777;
const AMD_SLOT_MODE: u32 = 0x789;
const AMD_SET_DESCRIPTOR: u32 = 0x776;
const AMD_GET_DESCRIPTOR: u32 = 0xF76;
const AMD_GET_SPEAKERS: u32 = 0xF70;
const AMD_SET_INFO: u32 = 0x780;
const AMD_GET_INFO: u32 = 0xF81;

const P_VENDOR: u32 = 0x00;
const P_REVISION: u32 = 0x02;
const P_WIDGET_CAPS: u32 = 0x09;
const P_PIN_CAPS: u32 = 0x0C;
const P_DEVICES: u32 = 0x15;

/// The most monitors looked for behind a pin: Intel has as many as it has
/// pipes, and says how many only once a hub is there.
const DEVICES: u32 = 4;

/// Looks this often (polls) for a monitor's description before it is taken
/// for a plain HDMI one, on Intel.
const PATIENCE: u8 = 4;

/// What a monitor says of its sound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Eld {
    pub name: String,
    pub dp: bool,
}

/// Reads an ELD (HD Audio 1.0a, 7.3.3.34.1).
pub fn parse_eld(b: &[u8]) -> Option<Eld> {
    // Version 2 (CEA-861-D) or 31 (part of it only).
    if b.len() < 20 || !matches!(b[0] >> 3, 2 | 31) {
        return None;
    }
    let len = (b[4] & 31).min(16) as usize;
    let name = b.get(20..20 + len).unwrap_or(&[]).iter().filter(|c| (32..127).contains(*c)).map(|&c| c as char).collect::<String>();
    Some(Eld { name: String::from(name.trim()), dp: b[5] >> 2 & 3 == 1 })
}

/// The audio info frame for two channels, as the hardware wants it.
pub fn info_frame(dp: bool, nvidia: bool) -> [u8; 10] {
    let mut f = [0u8; 10];
    match (dp, nvidia) {
        (true, false) => {
            f[..3].copy_from_slice(&[0x84, 0x1B, 0x11 << 2]);
            f[3] = 1;
        }
        (dp, _) => {
            // NVIDIA wants a DisplayPort header in HDMI's layout.
            f[..3].copy_from_slice(if dp { &[0x84, 0x1B, 0x11 << 2] } else { &[0x84, 1, 10] });
            f[4] = 1;
            f[3] = f.iter().fold(0u8, |a, x| a.wrapping_add(*x)).wrapping_neg();
        }
    }
    f
}

struct Pin {
    node: u32,
    /// Which of the monitors behind the pin: a DisplayPort hub has several
    /// on one plug, and the pin a "device entry" for each.
    device: u32,
    /// The converters it can listen to.
    sources: Vec<u32>,
    /// It has no HDMI: whatever is on it is DisplayPort.
    only_dp: bool,
    playing: Option<(u32, Eld)>,
    /// Polls with a monitor there and no description of it.
    waited: u8,
}

pub struct Hdmi {
    pub addr: u32,
    pub vendor: u32,
    afg: u32,
    /// AMD's third revision: every channel can go to any slot.
    amd_3: bool,
    pins: Vec<Pin>,
    tag: u32,
    format: u16,
}

impl Hdmi {
    /// The HDMI and DisplayPort pins of an audio function group, set up;
    /// `None` when it has none.
    pub fn find(bus: &impl Bus, addr: u32, afg: u32, nodes: core::ops::Range<u32>, tag: u32, format: u16) -> Option<Hdmi> {
        let param = |node, p| bus.command(addr, node, GET_PARAMETER << 8 | p);
        let vendor = param(0, P_VENDOR);
        let h = Hdmi { addr, vendor, afg, amd_3: vendor == 0x1002_AA01 && param(0, P_REVISION) & 0xFF00 >= 0x300, pins: Vec::new(), tag, format };
        h.enable_all(bus);
        let digital = |n: &u32| param(*n, P_WIDGET_CAPS) >> 20 & 15 == 0 && param(*n, P_WIDGET_CAPS) & 1 << 9 != 0;
        let converters: Vec<u32> = nodes.clone().filter(digital).collect();
        let mut pins = Vec::new();
        for node in nodes {
            let caps = param(node, P_WIDGET_CAPS);
            if caps >> 20 & 15 != 4 || caps & 1 << 9 == 0 {
                continue;
            }
            let can = param(node, P_PIN_CAPS);
            let (hdmi, dp) = (can & 1 << 7 != 0, can & 1 << 24 != 0);
            let unused = bus.command(addr, node, GET_CONFIG_DEFAULT << 8) >> 30 == 1;
            if !hdmi && !dp || unused {
                continue;
            }
            let mut sources = bus.connections(addr, node);
            sources.retain(|s| converters.contains(s));
            if sources.is_empty() {
                sources = converters.clone();
            }
            for device in 0..if h.amd() { 1 } else { DEVICES } {
                pins.push(Pin { node, device, sources: sources.clone(), only_dp: !hdmi, playing: None, waited: 0 });
            }
        }
        if pins.is_empty() || converters.is_empty() {
            return None;
        }
        let mut h = Hdmi { pins, ..h };
        h.start(bus);
        Some(h)
    }

    fn intel(&self) -> bool {
        self.vendor >> 16 == 0x8086
    }

    fn amd(&self) -> bool {
        self.vendor >> 16 == 0x1002
    }

    fn verb(&self, bus: &impl Bus, node: u32, verb: u32, payload: u32) {
        bus.command(self.addr, node, verb << 8 | payload);
    }

    /// Turns the pin's verbs to this monitor; whether the pin has it.
    fn choose(&self, bus: &impl Bus, p: &Pin) -> bool {
        // AMD has a pin for each monitor, hub or not.
        if self.amd() {
            return true;
        }
        let v = bus.command(self.addr, p.node, GET_PARAMETER << 8 | P_DEVICES);
        // One less than there are; 0 for a pin that knows of one only.
        let last = if v == u32::MAX { 0 } else { v & 0x3F };
        if last > 0 && p.device <= last {
            self.verb(bus, p.node, SET_DEVICE, p.device);
        }
        p.device <= last
    }

    /// Intel shows a pin and a converter only, and one monitor on each,
    /// until asked for all.
    fn enable_all(&self, bus: &impl Bus) {
        let node = match self.vendor {
            0x8086_2807..=0x8086_280B => 8,
            0x8086_280C | 0x8086_280D | 0x8086_2800 => 0xB,
            0x8086_280F..=0x8086_2822 => 2,
            _ => return,
        };
        let v = bus.command(self.addr, node, INTEL_GET << 8);
        if v != u32::MAX && v & 3 != 3 {
            self.verb(bus, node, INTEL_SET, v & 0xFF | 3);
        }
    }

    /// After a reset of the link: the codec from scratch, nothing playing.
    pub fn start(&mut self, bus: &impl Bus) {
        self.enable_all(bus);
        self.verb(bus, self.afg, SET_POWER, 0);
        for p in &mut self.pins {
            (p.playing, p.waited) = (None, 0);
        }
        for p in &self.pins {
            self.verb(bus, p.node, SET_POWER, 0);
            if self.amd() {
                self.verb(bus, p.node, AMD_DOWNMIX, 0);
                if self.amd_3 {
                    self.verb(bus, p.node, AMD_SLOT_MODE, 1);
                }
            }
        }
    }

    fn eld(&self, bus: &impl Bus, node: u32) -> Option<Eld> {
        if self.amd() {
            return self.eld_amd(bus, node);
        }
        let size = match bus.command(self.addr, node, GET_DIP_SIZE << 8 | 8) & 0xFF {
            0 => 128,
            n => n,
        };
        let mut b = Vec::new();
        for i in 0..size {
            let v = bus.command(self.addr, node, GET_ELD << 8 | i);
            // The graphics driver may be writing it right now.
            if v & 1 << 31 == 0 {
                return None;
            }
            b.push(v as u8);
        }
        parse_eld(&b)
    }

    /// AMD answers piece by piece.
    fn eld_amd(&self, bus: &impl Bus, node: u32) -> Option<Eld> {
        let get = |verb: u32| bus.command(self.addr, node, verb << 8);
        let speakers = get(AMD_GET_SPEAKERS);
        if speakers == 0 || speakers >> 31 != 0 {
            return None;
        }
        // Uncompressed sound is the first of the formats.
        self.verb(bus, node, AMD_SET_DESCRIPTOR, 1 << 3);
        if get(AMD_GET_DESCRIPTOR) & 0xFF00 == 0 {
            return None;
        }
        let mut name = String::new();
        if self.amd_3 {
            let info = |i: u32| {
                self.verb(bus, node, AMD_SET_INFO, i);
                get(AMD_GET_INFO)
            };
            for i in 0..info(2).min(16) {
                name.extend(char::from_u32(info(5 + i) & 0x7F).filter(|c| !c.is_ascii_control()));
            }
        }
        Some(Eld { name: String::from(name.trim()), dp: speakers & 0x200 != 0 })
    }

    /// Looks at every pin: monitors that came start to play, those that
    /// left stop. Whether something changed.
    pub fn poll(&mut self, bus: &impl Bus) -> bool {
        let mut changed = false;
        for i in 0..self.pins.len() {
            let node = self.pins[i].node;
            let there = self.choose(bus, &self.pins[i]) && bus.command(self.addr, node, GET_PIN_SENSE << 8 | self.pins[i].device) & 1 << 31 != 0;
            if !there {
                self.pins[i].waited = 0;
                if self.pins[i].playing.is_some() {
                    self.stop(bus, i);
                    changed = true;
                }
                continue;
            }
            if self.pins[i].playing.is_some() {
                continue;
            }
            let eld = self.eld(bus, node).or_else(|| {
                // On Intel a pin is "there" only while the graphics driver
                // sends its sound, but some do not pass the description on.
                self.pins[i].waited = (self.pins[i].waited + 1).min(PATIENCE);
                (self.intel() && self.pins[i].waited == PATIENCE).then(|| Eld { name: String::new(), dp: self.pins[i].only_dp })
            });
            if let Some(eld) = eld {
                changed |= self.play(bus, i, eld);
            }
        }
        changed
    }

    fn taken(&self, source: u32) -> bool {
        self.pins.iter().any(|p| p.playing.as_ref().is_some_and(|x| x.0 == source))
    }

    fn stop(&mut self, bus: &impl Bus, i: usize) {
        if let Some((source, _)) = self.pins[i].playing.take() {
            self.verb(bus, source, SET_STREAM, 0);
            if self.choose(bus, &self.pins[i]) {
                self.verb(bus, self.pins[i].node, SET_PIN_CONTROL, 0);
            }
        }
    }

    fn play(&mut self, bus: &impl Bus, i: usize, eld: Eld) -> bool {
        let Some(k) = self.pins[i].sources.iter().position(|&s| !self.taken(s)) else { return false };
        let (node, source) = (self.pins[i].node, self.pins[i].sources[k]);
        self.verb(bus, source, SET_POWER, 0);
        self.verb(bus, node, SET_POWER, 0);
        if self.intel() {
            bus.sleep_ms(40);
        }
        if self.pins[i].sources.len() > 1 {
            self.verb(bus, node, SET_SELECT, k as u32);
        }
        let dp = eld.dp;
        self.pins[i].playing = Some((source, eld));
        if self.intel() {
            // A silent pin on the same converter would play too.
            for p in self.pins.iter().filter(|p| p.playing.is_none() && p.sources.len() > 1) {
                if let Some(free) = p.sources.iter().position(|&s| !self.taken(s)) {
                    if self.choose(bus, p) {
                        self.verb(bus, p.node, SET_SELECT, free as u32);
                    }
                }
            }
            self.choose(bus, &self.pins[i]);
        }
        // The amplifier: some forget it each time.
        if bus.command(self.addr, node, GET_PARAMETER << 8 | P_WIDGET_CAPS) & 1 << 2 != 0 {
            bus.command(self.addr, node, 0x3 << 16 | 0xB000);
        }
        self.verb(bus, source, SET_CHANNEL_COUNT, 1);
        if self.amd() {
            for slot in 0..8 {
                // Before the third revision, by pairs.
                if self.amd_3 || slot % 2 == 0 {
                    let on = if slot < 2 { slot << 4 | 1 } else { 0 };
                    self.verb(bus, node, AMD_SLOTS + slot / 2 + slot % 2 * 14, on);
                }
            }
            self.verb(bus, node, AMD_ALLOCATION, 0);
            if self.amd_3 {
                self.verb(bus, source, AMD_RAMP, 180);
            }
        } else {
            for slot in 0..8 {
                let channel = if slot < 2 { slot } else { 15 };
                self.verb(bus, node, SET_CHANNEL_SLOT, channel << 4 | slot);
            }
            self.verb(bus, node, SET_DIP_INDEX, 0);
            self.verb(bus, node, SET_DIP_XMIT, 0);
            self.verb(bus, node, SET_DIP_INDEX, 0);
            for b in info_frame(dp, self.vendor >> 16 == 0x10DE) {
                self.verb(bus, node, SET_DIP_DATA, b as u32);
            }
            self.verb(bus, node, SET_DIP_INDEX, 0);
            self.verb(bus, node, SET_DIP_XMIT, 0xC0);
        }
        self.verb(bus, node, SET_PIN_CONTROL, 0x40);
        if self.intel() {
            // No keeping the link awake with silence.
            self.verb(bus, source, SET_DIGITAL_3, 0);
        }
        self.verb(bus, source, SET_DIGITAL, 1);
        self.verb(bus, source, SET_STREAM, self.tag << 4);
        bus.command(self.addr, source, 0x2 << 16 | self.format as u32);
        true
    }

    /// The monitors playing.
    pub fn playing(&self) -> impl Iterator<Item = &Eld> {
        self.pins.iter().filter_map(|p| p.playing.as_ref().map(|x| &x.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// A codec with converters 2-4 and pins 5-7.
    struct Fake {
        vendor: u32,
        /// Per pin: something is there, its description.
        plugged: RefCell<HashMap<u32, Option<Vec<u8>>>>,
        /// The last payload of each (node, verb).
        set: RefCell<HashMap<(u32, u32), u32>>,
        dip: RefCell<HashMap<u32, Vec<u8>>>,
        all: RefCell<bool>,
        /// Pins with a hub: how many monitors, which is spoken to. From then
        /// on the pin is `device << 8 | node` above.
        hubs: RefCell<HashMap<u32, (u32, u32)>>,
    }

    impl Fake {
        fn new(vendor: u32) -> Fake {
            Fake { vendor, plugged: Default::default(), set: Default::default(), dip: Default::default(), all: RefCell::new(vendor >> 16 != 0x8086), hubs: Default::default() }
        }
        fn get(&self, node: u32, verb: u32) -> Option<u32> {
            self.set.borrow().get(&(node, verb)).copied()
        }
    }

    impl Bus for Fake {
        fn command(&self, codec: u32, node: u32, v: u32) -> u32 {
            assert_eq!(codec, 2);
            let pin = (5..8).contains(&node);
            let hub = self.hubs.borrow().get(&node).copied();
            let real = node;
            let node = node | hub.map_or(0, |h| h.1 << 8);
            if v >> 16 < 7 {
                self.set.borrow_mut().insert((node, v >> 16), v & 0xFFFF);
                return 0;
            }
            let (verb, p) = (v >> 8, v & 0xFF);
            match (verb, p) {
                (GET_PARAMETER, P_DEVICES) => hub.map_or(0, |h| h.0 - 1),
                (SET_DEVICE, p) => {
                    let h = hub.expect("a pin with one monitor");
                    assert!(p < h.0);
                    self.hubs.borrow_mut().insert(real, (h.0, p));
                    0
                }
                (GET_PARAMETER, P_VENDOR) => self.vendor,
                (GET_PARAMETER, P_REVISION) => 0x10_0300,
                (GET_PARAMETER, P_WIDGET_CAPS) if !*self.all.borrow() && node > 2 && node != 5 => 0xF << 20,
                (GET_PARAMETER, P_WIDGET_CAPS) if pin => 4 << 20 | 1 << 9 | 1 << 8 | 1 << 2,
                (GET_PARAMETER, P_WIDGET_CAPS) if (2..5).contains(&node) => 1 << 9,
                (GET_PARAMETER, P_WIDGET_CAPS) => 0xF << 20,
                (GET_PARAMETER, P_PIN_CAPS) => 1 << 4 | 1 << 7 | 1 << 24,
                (GET_CONFIG_DEFAULT, _) => 0x1856_0010,
                (GET_PIN_SENSE, p) if p != hub.map_or(0, |h| h.1) => panic!("another monitor's sense"),
                (GET_PIN_SENSE, _) => (self.plugged.borrow().contains_key(&node) as u32) << 31,
                (GET_DIP_SIZE, 8) => 24,
                (GET_ELD, i) => match self.plugged.borrow().get(&node) {
                    Some(Some(e)) => 1 << 31 | *e.get(i as usize).unwrap_or(&0) as u32,
                    _ => 0,
                },
                (AMD_GET_SPEAKERS, _) if self.vendor >> 16 == 0x1002 => self.plugged.borrow().get(&node).map_or(0, |e| if e.is_some() { 0x201 } else { 0 }),
                (AMD_GET_DESCRIPTOR, _) => {
                    assert_eq!(self.get(node, AMD_SET_DESCRIPTOR), Some(8));
                    0x0707_0709
                }
                (AMD_GET_INFO, _) if self.vendor >> 16 == 0x1002 => match self.get(node, AMD_SET_INFO) {
                    Some(2) => 2,
                    Some(i) => [b'H' as u32, b'i' as u32][i as usize - 5],
                    None => 0,
                },
                (INTEL_GET, _) => 0x14,
                (INTEL_SET, p) => {
                    assert_eq!((node, p), (8, 0x17));
                    *self.all.borrow_mut() = true;
                    0
                }
                _ => {
                    match verb {
                        SET_DIP_XMIT if p == 0 => {
                            self.dip.borrow_mut().insert(node, Vec::new());
                        }
                        SET_DIP_DATA => {
                            // Not while it is being sent.
                            assert_eq!(self.get(node, SET_DIP_XMIT), Some(0));
                            self.dip.borrow_mut().get_mut(&node).unwrap().push(p as u8);
                        }
                        SET_CHANNEL_SLOT => {
                            self.set.borrow_mut().insert((node, verb << 4 | p & 15), p >> 4);
                        }
                        _ => {}
                    }
                    self.set.borrow_mut().insert((node, verb), p);
                    0
                }
            }
        }
        fn sleep_ms(&self, _: u64) {}
        fn connections(&self, _: u32, node: u32) -> Vec<u32> {
            if (5..8).contains(&node) { vec![2, 3, 4] } else { Vec::new() }
        }
    }

    fn eld(name: &str, dp: bool) -> Vec<u8> {
        let mut e = vec![0u8; 20];
        e[0] = 2 << 3;
        e[4] = name.len() as u8;
        e[5] = (dp as u8) << 2;
        e.extend(name.bytes());
        e
    }

    fn find(f: &Fake) -> Hdmi {
        Hdmi::find(f, 2, 1, 2..9, 3, 0x11).unwrap()
    }

    #[test]
    fn monitors_come_and_go() {
        let f = Fake::new(0x8086_2809);
        let mut h = find(&f);
        assert_eq!(h.pins.len(), 12);
        assert!(!h.poll(&f) && h.playing().next().is_none());

        f.plugged.borrow_mut().insert(6, Some(eld("TV", false)));
        assert!(h.poll(&f));
        assert_eq!(h.playing().next().unwrap(), &Eld { name: "TV".into(), dp: false });
        // On the first converter, which nobody else listens to.
        assert_eq!((f.get(6, SET_SELECT), f.get(5, SET_SELECT), f.get(7, SET_SELECT)), (Some(0), Some(1), Some(1)));
        assert_eq!((f.get(2, SET_STREAM), f.get(2, 2), f.get(2, SET_DIGITAL), f.get(2, SET_CHANNEL_COUNT)), (Some(0x30), Some(0x11), Some(1), Some(1)));
        assert_eq!((f.get(6, SET_PIN_CONTROL), f.get(6, 3), f.get(6, SET_DIP_XMIT)), (Some(0x40), Some(0xB000), Some(0xC0)));
        let slots: Vec<_> = (0..4).map(|s| f.get(6, SET_CHANNEL_SLOT << 4 | s).unwrap()).collect();
        assert_eq!(slots, [0, 1, 15, 15]);
        let frame = f.dip.borrow()[&6].clone();
        assert_eq!(frame, [0x84, 1, 10, 0x70, 1, 0, 0, 0, 0, 0]);
        assert!(!h.poll(&f));

        // A second one gets a converter of its own.
        f.plugged.borrow_mut().insert(5, Some(eld("", true)));
        assert!(h.poll(&f));
        assert_eq!((f.get(5, SET_SELECT), f.get(3, SET_STREAM), f.get(7, SET_SELECT)), (Some(1), Some(0x30), Some(2)));
        assert_eq!(f.dip.borrow()[&5], [0x84, 0x1B, 0x44, 1, 0, 0, 0, 0, 0, 0]);

        f.plugged.borrow_mut().remove(&6);
        assert!(h.poll(&f));
        assert_eq!((f.get(2, SET_STREAM), f.get(6, SET_PIN_CONTROL)), (Some(0), Some(0)));
        assert_eq!(h.playing().count(), 1);

        // After sleep everything is told again.
        h.start(&f);
        assert!(h.playing().next().is_none() && h.poll(&f));
    }

    #[test]
    fn several_behind_a_hub() {
        for vendor in [0x8086_2809, 0x10DE_0099] {
            let f = Fake::new(vendor);
            let mut h = find(&f);
            // The first and the third pipe's monitors.
            f.hubs.borrow_mut().insert(6, (3, 0));
            f.plugged.borrow_mut().insert(6, Some(eld("One", true)));
            f.plugged.borrow_mut().insert(0x206, Some(eld("Two", true)));
            assert!(h.poll(&f) && !h.poll(&f));
            assert_eq!(h.playing().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
            assert_eq!((f.get(6, SET_SELECT), f.get(0x206, SET_SELECT)), (Some(0), Some(1)));
            assert_eq!((f.get(2, SET_STREAM), f.get(3, SET_STREAM)), (Some(0x30), Some(0x30)));
            for n in [6, 0x206] {
                assert_eq!((f.get(n, SET_PIN_CONTROL), f.get(n, SET_DIP_XMIT), f.dip.borrow()[&n].len()), (Some(0x40), Some(0xC0), 10));
            }
            assert_eq!(f.get(0x106, SET_PIN_CONTROL), None);
            // One goes, then the hub with the other.
            f.plugged.borrow_mut().remove(&6);
            assert!(h.poll(&f));
            assert_eq!((f.get(6, SET_PIN_CONTROL), f.get(0x206, SET_PIN_CONTROL)), (Some(0), Some(0x40)));
            f.hubs.borrow_mut().clear();
            assert!(h.poll(&f) && h.playing().next().is_none());
            assert_eq!(f.get(3, SET_STREAM), Some(0));
        }
    }

    #[test]
    fn intel_without_a_description() {
        let f = Fake::new(0x8086_280B);
        let mut h = find(&f);
        f.plugged.borrow_mut().insert(5, None);
        assert_eq!((0..4).map(|_| h.poll(&f)).collect::<Vec<_>>(), [false, false, false, true]);
        // Elsewhere it means that the monitor has no sound.
        let f = Fake::new(0x10DE_0099);
        let mut h = find(&f);
        f.plugged.borrow_mut().insert(5, None);
        assert!((0..9).all(|_| !h.poll(&f)));
    }

    #[test]
    fn amd_says_it_its_own_way() {
        let f = Fake::new(0x1002_AA01);
        let mut h = find(&f);
        assert_eq!(f.get(5, AMD_SLOT_MODE), Some(1));
        f.plugged.borrow_mut().insert(7, Some(Vec::new()));
        assert!(h.poll(&f));
        assert_eq!(h.playing().next().unwrap(), &Eld { name: "Hi".into(), dp: true });
        assert_eq!((f.get(7, 0x777), f.get(7, 0x785), f.get(7, 0x778), f.get(7, 0x788)), (Some(1), Some(0x11), Some(0), Some(0)));
        assert_eq!((f.get(2, AMD_RAMP), f.get(7, AMD_ALLOCATION), f.get(7, SET_DIP_DATA)), (Some(180), Some(0), None));
    }

    #[test]
    fn nvidia_frame() {
        let f = info_frame(true, true);
        assert_eq!((f[0], f[1], f[2], f[4]), (0x84, 0x1B, 0x44, 1));
        assert_eq!(f.iter().fold(0u8, |a, x| a.wrapping_add(*x)), 0);
        assert_eq!(info_frame(false, true), info_frame(false, false));
    }

    #[test]
    fn bad_descriptions() {
        assert_eq!(parse_eld(&[0; 24]), None);
        assert_eq!(parse_eld(&[0x10; 8]), None);
        // A name that runs past the end.
        let mut e = eld("abc", false);
        e[4] = 16;
        assert_eq!(parse_eld(&e).unwrap().name, "");
    }
}
