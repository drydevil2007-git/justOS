//! The GuC: the microcontroller Meteor Lake's engines take their work
//! from. This module loads its firmware, tells it about the render engine
//! and talks to it: requests and answers go through two rings in memory.
//!
//! From Linux's i915 (MIT) and the interface it documents for version 70 of
//! the firmware. The memory is addressed by its place in the global GTT.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::display::Io;
use crate::setup::{self, Change};
use crate::{Family, Platform, LRC_PAGES};

/// The registers and the memory shared with the firmware.
pub trait Shared: Io {
    fn peek(&self, at: u32) -> u32;
    fn poke(&self, at: u32, v: u32);
}

/// The firmware's file, for Meteor Lake and Arrow Lake.
pub const FILE: &str = "i915/mtl_guc_70.bin";
/// The GuC does not see the global GTT from here on.
pub const GGTT_TOP: u32 = 0xFEE0_0000;

const PAGE: u32 = 4096;

const GDRST: usize = 0x941C;
const GDRST_GUC: u32 = 1 << 3;
const STATUS: usize = 0xC000;
const IN_RESET: u32 = 1;
const WOPCM_SIZE: usize = 0xC050;
const SHIM_CONTROL: usize = 0xC064;
const SCRATCH: usize = 0xC180;
const KEY: usize = 0xC200;
const DMA_SOURCE: usize = 0xC300;
const DMA_TARGET: usize = 0xC308;
const DMA_SIZE: usize = 0xC310;
const DMA_CONTROL: usize = 0xC314;
const WOPCM_OFFSET: usize = 0xC340;
const SEMAPHORES: usize = 0xC71C;
const TLB_INVALIDATE: usize = 0xCEE8;
const PM_CONFIG: usize = 0x13_816C;
const NOTIFY: usize = 0x19_01F0;
const MESSAGE: usize = 0x19_0240;

/// What the file holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Image {
    /// Bytes to load: the header and the code.
    pub load: u32,
    /// Bytes of the signature, which follows them.
    pub key: u32,
    /// Bytes of memory the firmware wants for itself.
    pub private: u32,
    pub version: (u32, u32, u32),
}

const HEADER: u32 = 128;

/// Reads the file's header.
pub fn image(file: &[u8]) -> Result<Image, &'static str> {
    let dw = |i: usize| file.get(i * 4..i * 4 + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if file.len() < HEADER as usize || dw(0) != 6 || dw(4) != 0x8086 {
        return Err("not a GuC firmware");
    }
    let (header, size, key, modulus, exponent) = (dw(1), dw(6), dw(7), dw(8), dw(9));
    if key > 1024 || modulus > 1024 || exponent > 16 || header != HEADER / 4 + key + modulus + exponent {
        return Err("a header of another shape");
    }
    if size <= header || size > 1 << 20 {
        return Err("a wrong size in the header");
    }
    let load = HEADER + (size - header) * 4;
    if file.len() < (load + key * 4) as usize {
        return Err("a cut file");
    }
    let v = dw(16);
    let version = (v >> 16 & 0xFF, v >> 8 & 0xFF, v & 0xFF);
    if version.0 != 70 || version.1 < 10 {
        return Err("a version with another interface");
    }
    let private = dw(30);
    if private > 64 << 20 {
        return Err("too much memory asked for");
    }
    Ok(Image { load, key: key * 4, private, version })
}

// Where everything is, from the start of the memory: first what has a fixed
// size.

/// The rings: two descriptors, then the requests and the answers.
const RINGS: u32 = 0;
const OUT_DESC: u32 = RINGS;
const IN_DESC: u32 = RINGS + 0x800;
const OUT: u32 = RINGS + 0x1000;
const OUT_BYTES: u32 = 0x1000;
const IN: u32 = RINGS + 0x2000;
const IN_BYTES: u32 = 0x4000;
/// The table of the hardware's configuration, which the firmware writes.
const CONFIG: u32 = 0x6000;
const CONFIG_BYTES: u32 = 0x4000;
/// The signature.
const SIGNATURE: u32 = 0xA000;
/// The errata's list.
const ERRATA: u32 = 0xB000;
/// An empty page: the empty lists of what to save of a hung engine.
const EMPTY: u32 = 0xC000;
/// The description of the engines ("additional data structures").
const ADS: u32 = 0xD000;
const ADS_BYTES: u32 = 0x7000;
/// The image of a fresh context, for an engine reset.
const GOLDEN: u32 = ADS + ADS_BYTES;
/// Its bytes: what Linux uses, less than the image's own pages.
pub const GOLDEN_BYTES: u32 = 14 * PAGE;
const _: () = assert!(GOLDEN_BYTES as usize <= LRC_PAGES * 4096);
/// The firmware's code, then its private memory.
const CODE: u32 = GOLDEN + GOLDEN_BYTES;

const fn pages(bytes: u32) -> u32 {
    bytes.div_ceil(PAGE) * PAGE
}

/// The bytes of memory the firmware needs with all that is told to it.
pub fn memory(f: &Image) -> u32 {
    CODE + pages(f.load) + pages(f.private)
}

// The description's parts: 16 classes of engines, up to 32 of each.
const POLICIES: u32 = ADS + 4572;
const SYSTEM: u32 = POLICIES + 96;
const REGISTERS: u32 = SYSTEM + 640 + 16 * 32 * 32;

/// A register the firmware saves and restores around an engine's reset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Saved {
    pub reg: u32,
    pub flags: u32,
}

/// The render engine's: the ring's, the errata's, what programs may write
/// and the caching tables, in order.
pub fn saved(changes: &[Change], unit: (u32, u32)) -> Vec<Saved> {
    const MASKED: u32 = 1;
    let base = crate::reg::RCS_BASE as u32;
    let mut v: Vec<(u32, bool)> = alloc::vec![(base + 0x29C, true), (base + 0x80, false), (base + 0xA8, false)];
    // The others are outside the engine, and its reset leaves them alone.
    let own = |c: &&Change| c.reg >= 0xE000 || c.reg & !0xFFF == base;
    v.extend(changes.iter().filter(own).map(|c| (c.reg, c.masked())));
    v.extend((0..12).map(|i| (base + setup::FORCE_TO_NONPRIV as u32 + i * 4, false)));
    v.extend((0..32).map(|i| (0xB020 + i * 4, false)));
    v.extend([0xE458, 0xE558, 0xE658, 0xE758, 0xE45C, 0xE55C, 0xE65C].map(|r| (r, false)));
    v.sort_by_key(|r| r.0);
    v.dedup_by_key(|r| r.0);
    v.iter()
        .map(|&(reg, masked)| {
            let steer = setup::steering(reg, unit).map_or(0, |(group, n)| 1 << 1 | group << 12 | n << 20);
            Saved { reg, flags: if masked { MASKED } else { 0 } | steer }
        })
        .collect()
}

/// Puts the microcontroller into its reset.
pub fn reset(io: &impl Shared) -> Result<(), String> {
    io.wr(GDRST, GDRST_GUC);
    let done = io.wait(GDRST, GDRST_GUC, 0, 2000);
    io.us(50);
    let status = io.rd(STATUS);
    if !done || status & IN_RESET == 0 {
        return Err(format!("the GuC does not reset (status {status:#x})"));
    }
    Ok(())
}

/// The global GTT's changes, before the rings work.
pub fn invalidate_ggtt(io: &impl Shared) {
    io.wr(TLB_INVALIDATE, 1);
}

/// The chip, as the firmware wants to know it.
#[derive(Clone, Copy)]
pub struct Chip {
    pub platform: Platform,
    pub device: u16,
    pub revision: u8,
}

/// What came from the firmware.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// A context's scheduling is on or off, as last asked.
    Scheduled(u32),
    /// A context is forgotten: its memory may be used again.
    Forgotten(u32),
    /// A context hung and was taken off the engine.
    Hung(u32),
    /// The translations are invalidated.
    Invalidated(u32),
    /// The firmware or the engine cannot go on: only a reset helps.
    Broken(&'static str, u32),
}

/// The firmware, running.
pub struct Guc {
    at: u32,
    fence: u16,
    /// Next dword to write and to read in the rings.
    out: u32,
    next: u32,
    events: VecDeque<Event>,
    answers: VecDeque<(u16, u32)>,
}

// The first dword of a message.
const FROM_GUC: u32 = 1 << 31;
const REQUEST: u32 = 0;
const EVENT: u32 = 1;
const FAST_REQUEST: u32 = 2;
const BUSY: u32 = 3;
const RETRY: u32 = 5;
const SUCCESS: u32 = 7;

fn kind(m: u32) -> u32 {
    m >> 28 & 7
}

// Requests.
const SELF_CONFIG: u32 = 0x0508;
const CONTEXT_POLICIES: u32 = 0x100B;
const RUN: u32 = 0x1000;
const SET_SCHEDULING: u32 = 0x1001;
const GET_CONFIG: u32 = 0x4100;
const REGISTER: u32 = 0x4502;
const FORGET: u32 = 0x4503;
const RINGS_ON: u32 = 0x4509;
const INVALIDATE: u32 = 0x7000;

/// Why the firmware did not start, from its status.
fn failure(status: u32) -> Option<&'static str> {
    match status >> 8 & 0xFF {
        0x02 => return Some("it is for another chip"),
        0x03 | 0x04 => return Some("it is for another platform"),
        0x07 => return Some("no hardware configuration"),
        0x60 | 0x70 => return Some("it crashed"),
        0x71 => return Some("it refuses the description of the engines"),
        0x73 => return Some("wrong memory protection"),
        0x74 => return Some("it refuses the list of registers"),
        0x75 => return Some("it refuses the list of errata"),
        _ => {}
    }
    match status >> 1 & 0x7F {
        0x13 => Some("no key"),
        0x2B | 0x50 => Some("its signature is refused"),
        0x73..=0x75 | 0x77 | 0x79 | 0x7A | 0x7E => Some("the boot code failed"),
        _ => None,
    }
}

/// A request through the registers, for before the rings work: the answer's
/// 28 bits.
fn ask(io: &impl Shared, request: &[u32]) -> Result<u32, String> {
    for _ in 0..10 {
        for (i, &v) in request.iter().enumerate() {
            io.wr(MESSAGE + i * 4, v);
        }
        io.wr(NOTIFY, 1);
        if !io.wait(MESSAGE, FROM_GUC, FROM_GUC, 10_000) {
            return Err(format!("the GuC does not answer {:#x}", request[0]));
        }
        let mut left = 1000;
        let mut answer = io.rd(MESSAGE);
        while answer & FROM_GUC != 0 && kind(answer) == BUSY && left > 0 {
            io.us(1000);
            left -= 1;
            answer = io.rd(MESSAGE);
        }
        match kind(answer) {
            SUCCESS => return Ok(answer & 0x0FFF_FFFF),
            RETRY => io.us(1000),
            _ => return Err(format!("the GuC refuses {:#x} ({answer:#x})", request[0])),
        }
    }
    Err(format!("the GuC never takes {:#x}", request[0]))
}

fn describe(io: &impl Shared, at: u32, f: &Image, regs: &[Saved]) {
    for a in (0..CODE).step_by(4) {
        // The fresh context stays: it does not change with a reload, and is
        // empty the first time as the memory is.
        if !(GOLDEN..CODE).contains(&a) {
            io.poke(at + a, 0);
        }
    }
    let put = |a: u32, v: u32| io.poke(at + a, v);
    // The registers of render engine 0.
    put(ADS, at + REGISTERS);
    put(ADS + 4, regs.len() as u32);
    for (i, r) in regs.iter().enumerate() {
        put(REGISTERS + i as u32 * 16, r.reg);
        put(REGISTERS + i as u32 * 16 + 8, r.flags);
    }
    let rest = ADS + 16 * 32 * 8;
    put(rest + 4, at + POLICIES);
    put(rest + 8, at + SYSTEM);
    // The fresh context, and the bytes after its status page and rings'
    // registers (96 dwords).
    put(rest + 20, at + GOLDEN);
    put(rest + 84, GOLDEN_BYTES - PAGE - 96 * 4);
    put(rest + 148, at + CODE + pages(f.load));
    // The lists of registers to save of a hung engine: all empty.
    for i in 0..2 * 16 + 2 * 16 + 2 {
        put(rest + 156 + i * 4, at + EMPTY);
    }
    let errata = rest + 156 + 66 * 4;
    put(errata, at + ERRATA);
    put(errata + 8, 4);
    put(ERRATA, 0x9001 << 16);

    put(POLICIES + 64, 500_000);
    put(POLICIES + 68, 1);
    put(POLICIES + 72, 15);

    // One render engine: number 0 is 0, and no other exists.
    for i in 0..16 * 32 / 4 {
        put(SYSTEM + i * 4, if i == 0 { 0x2020_2000 } else { 0x2020_2020 });
    }
    put(SYSTEM + 512, 1);
    put(SYSTEM + 576, 1);
    put(SYSTEM + 584, (io.rd(0xD08) >> 16 & 0xFF) + 1);

    for a in (0..f.private).step_by(4) {
        put(CODE + pages(f.load) + a, 0);
    }
}

impl Guc {
    /// Loads the firmware into the microcontroller, which is in its reset,
    /// and waits for it to run. `at` is the global GTT address of
    /// `memory` bytes, all zeros the first time.
    pub fn start(io: &impl Shared, chip: &Chip, file: &[u8], at: u32, regs: &[Saved]) -> Result<Guc, String> {
        let f = image(file)?;
        if regs.len() as u32 * 16 > ADS + ADS_BYTES - REGISTERS {
            return Err(format!("too many registers to save ({})", regs.len()));
        }
        // The microcontroller's own memory: the BIOS chose and locked it.
        let (size, offset) = (io.rd(WOPCM_SIZE), io.rd(WOPCM_OFFSET));
        if size & 1 == 0 || offset & 1 == 0 {
            return Err(format!("the BIOS left no memory to the GuC ({size:#x}, {offset:#x})"));
        }
        if at % PAGE != 0 || at < size & !0xFFF || at as u64 + memory(&f) as u64 > GGTT_TOP as u64 {
            return Err(format!("the GuC does not reach {at:#x}"));
        }
        describe(io, at, &f, regs);
        let word = |i: usize| file[i..].iter().take(4).rev().fold(0u32, |v, &b| v << 8 | b as u32);
        for i in (0..f.load).step_by(4) {
            io.poke(at + CODE + i, word(i as usize));
        }
        for i in (0..f.key).step_by(4) {
            io.poke(at + SIGNATURE + i, word((f.load + i) as usize));
        }

        // What it is told as it starts: no log, the errata, no management of
        // the clocks, the description, the chip.
        let errata = 1 << 16 | if chip.platform.family == Family::MeteorLake { 1 << 22 } else { 0 };
        let mut told = [0u32; 14];
        told[1] = errata;
        told[3] = 1 << 6;
        told[4] = ((at + ADS) >> 12) << 1;
        told[5] = (chip.device as u32) << 16 | chip.revision as u32;
        io.wr(SCRATCH, 0);
        for (i, &v) in told.iter().enumerate() {
            io.wr(SCRATCH + 4 + i * 4, v);
        }

        io.wr(SHIM_CONTROL, 1 << 1 | 1 << 9 | 1 << 10 | 1 << 15);
        io.wr(PM_CONFIG, 1);
        if f.key > 256 {
            io.wr(KEY, at + SIGNATURE);
        } else {
            for i in (0..f.key).step_by(4) {
                io.wr(KEY + i as usize, word((f.load + i) as usize));
            }
        }
        io.wr(DMA_SOURCE, at + CODE);
        io.wr(DMA_SOURCE + 4, 8 << 16);
        io.wr(DMA_TARGET, 0x2000);
        io.wr(DMA_TARGET + 4, 7 << 16);
        io.wr(DMA_SIZE, f.load);
        const GO: u32 = 1 << 4 | 1;
        io.wr(DMA_CONTROL, GO << 16 | GO);
        let copied = io.wait(DMA_CONTROL, 1, 0, 100_000);
        io.wr(DMA_CONTROL, GO << 16);
        if !copied {
            return Err(String::from("the firmware is not copied"));
        }
        let mut waited = 0;
        loop {
            let status = io.rd(STATUS);
            if status >> 8 & 0xFF == 0xF0 {
                break;
            }
            if let Some(why) = failure(status) {
                return Err(format!("the firmware did not start: {why} (status {status:#x})"));
            }
            if waited >= 3000 {
                return Err(format!("the firmware does not start (status {status:#x})"));
            }
            io.us(1000);
            waited += 1;
        }
        Ok(Guc { at, fence: 0, out: 0, next: 0, events: VecDeque::new(), answers: VecDeque::new() })
    }

    /// The table that describes the hardware, which programs ask for.
    pub fn hardware_config(&self, io: &impl Shared) -> Result<Vec<u8>, String> {
        let size = ask(io, &[GET_CONFIG, 0, 0, 0])?;
        if size == 0 || size > CONFIG_BYTES || size % 4 != 0 {
            return Err(format!("a hardware table of {size} bytes"));
        }
        ask(io, &[GET_CONFIG, self.at + CONFIG, 0, size])?;
        Ok((0..size).step_by(4).flat_map(|i| io.peek(self.at + CONFIG + i).to_le_bytes()).collect())
    }

    /// Puts the rings to work.
    pub fn connect(&mut self, io: &impl Shared) -> Result<(), String> {
        let at = self.at;
        let settings = [
            (0x0906, 2, at + IN_DESC),
            (0x0905, 2, at + IN),
            (0x0907, 1, IN_BYTES),
            (0x0903, 2, at + OUT_DESC),
            (0x0902, 2, at + OUT),
            (0x0904, 1, OUT_BYTES),
        ];
        for (key, len, value) in settings {
            if ask(io, &[SELF_CONFIG, key << 16 | len, value, 0])? != 1 {
                return Err(format!("the GuC does not know setting {key:#x}"));
            }
        }
        ask(io, &[RINGS_ON, 1])?;
        io.wr(SEMAPHORES, 1 << 31 | 0xFF);
        Ok(())
    }

    /// Puts a message in the ring; the fence its answer will carry.
    fn send(&mut self, io: &impl Shared, kind: u32, message: &[u32]) -> Result<u16, String> {
        const DWORDS: u32 = OUT_BYTES / 4;
        let need = message.len() as u32 + 1;
        let mut waited = 0;
        loop {
            let (head, status) = (io.peek(self.at + OUT_DESC), io.peek(self.at + OUT_DESC + 8));
            if status != 0 || head >= DWORDS {
                return Err(format!("the ring of the requests is broken ({status:#x}, {head})"));
            }
            if (head + DWORDS - self.out - 1) % DWORDS >= need {
                break;
            }
            if waited >= 1000 {
                return Err(String::from("the GuC takes no more requests"));
            }
            io.us(1000);
            waited += 1;
        }
        self.fence = self.fence.wrapping_add(1);
        let first = (self.fence as u32) << 16 | message.len() as u32;
        let header = kind << 28 | message[0];
        for v in [first, header].iter().chain(&message[1..]) {
            io.poke(self.at + OUT + self.out * 4, *v);
            self.out = (self.out + 1) % DWORDS;
        }
        // The message before the position.
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        io.poke(self.at + OUT_DESC + 4, self.out);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        io.wr(NOTIFY, 1);
        Ok(self.fence)
    }

    /// Takes what the firmware wrote.
    pub fn receive(&mut self, io: &impl Shared) {
        const DWORDS: u32 = IN_BYTES / 4;
        let (tail, status) = (io.peek(self.at + IN_DESC + 4), io.peek(self.at + IN_DESC + 8));
        if status != 0 || tail >= DWORDS {
            self.events.push_back(Event::Broken("the ring of the answers", status));
            return;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        while self.next != tail {
            let at = |i: u32| io.peek(self.at + IN + (self.next + i) % DWORDS * 4);
            let first = at(0);
            let len = first & 0xFF;
            if len == 0 || len >= (tail + DWORDS - self.next) % DWORDS {
                self.events.push_back(Event::Broken("a cut answer", first));
                return;
            }
            let (header, data) = (at(1), if len > 1 { at(2) } else { 0 });
            self.next = (self.next + len + 1) % DWORDS;
            io.poke(self.at + IN_DESC, self.next);
            if kind(header) > EVENT {
                self.answers.push_back(((first >> 16) as u16, header));
                // Failures of requests nobody waits for are kept a while.
                if self.answers.len() > 64 {
                    self.answers.pop_front();
                }
                continue;
            }
            self.events.push_back(match header & 0xFFFF {
                0x1002 => Event::Scheduled(data),
                0x4600 => Event::Forgotten(data),
                0x1008 => Event::Hung(data),
                0x7001 => Event::Invalidated(data),
                0x1009 => Event::Broken("the engine does not reset", data),
                0x8004 => Event::Broken("the firmware crashed", data),
                0x8005 => Event::Broken("the firmware hit an exception", data),
                // Logs and captures: neither is on.
                _ => continue,
            });
        }
    }

    /// The next thing that happened.
    pub fn event(&mut self, io: &impl Shared) -> Option<Event> {
        self.receive(io);
        // Of the requests sent without waiting only the failures come back.
        while let Some((_, header)) = self.answers.pop_front() {
            if kind(header) == 6 {
                self.events.push_back(Event::Broken("it refuses a request", header));
            }
        }
        self.events.pop_front()
    }

    /// Asks and waits for the answer's 28 bits.
    fn request(&mut self, io: &impl Shared, message: &[u32]) -> Result<u32, String> {
        for _ in 0..10 {
            let fence = self.send(io, REQUEST, message)?;
            let mut waited = 0;
            let answer = loop {
                self.receive(io);
                let found = self.answers.iter().position(|a| a.0 == fence).and_then(|i| self.answers.remove(i));
                match found {
                    Some((_, header)) if kind(header) != BUSY => break header,
                    _ if waited >= 1000 => return Err(format!("the GuC does not answer {:#x}", message[0])),
                    _ => {}
                }
                io.us(100);
                waited += 1;
            };
            match kind(answer) {
                SUCCESS => return Ok(answer & 0x0FFF_FFFF),
                RETRY => io.us(1000),
                _ => return Err(format!("the GuC refuses {:#x} ({answer:#x})", message[0])),
            }
        }
        Err(format!("the GuC never takes {:#x}", message[0]))
    }

    /// Makes a context known: its number and its descriptor (`descriptor`).
    /// It shares the engine with the others by turns of `turn` microseconds.
    pub fn register(&mut self, io: &impl Shared, id: u32, descriptor: u64, turn: u32) -> Result<(), String> {
        let (low, high) = (descriptor as u32, (descriptor >> 32) as u32);
        self.request(io, &[REGISTER, 1, id, 0, 1, 0, 0, 0, 0, 0, low, high])?;
        // Normal priority, the turn, and how long it may take to give way.
        let policies = [0x2003 << 16 | 1, 2, 0x2001 << 16 | 1, turn, 0x2002 << 16 | 1, 640_000];
        let mut m = alloc::vec![CONTEXT_POLICIES, id];
        m.extend(policies);
        self.request(io, &m)?;
        Ok(())
    }

    /// Lets a context run, which also runs what its ring holds, or stops it:
    /// `Event::Scheduled` says when it is so.
    pub fn schedule(&mut self, io: &impl Shared, id: u32, on: bool) -> Result<(), String> {
        self.send(io, FAST_REQUEST, &[SET_SCHEDULING, id, on as u32]).map(drop)
    }

    /// The ring of a context that may run has more commands.
    pub fn run(&mut self, io: &impl Shared, id: u32) -> Result<(), String> {
        self.send(io, FAST_REQUEST, &[RUN, id]).map(drop)
    }

    /// Forgets a stopped context; `Event::Forgotten` when it has.
    pub fn forget(&mut self, io: &impl Shared, id: u32) -> Result<(), String> {
        self.send(io, FAST_REQUEST, &[FORGET, id]).map(drop)
    }

    /// Invalidates the global GTT's translations in the firmware's own
    /// buffers; `Event::Invalidated` with `n` when done.
    pub fn invalidate(&mut self, io: &impl Shared, n: u32) -> Result<(), String> {
        self.send(io, FAST_REQUEST, &[INVALIDATE, n, 1 << 31 | 3]).map(drop)
    }

    /// Waits for an event; the ones that come before it are lost, except
    /// that something broken is an error.
    pub fn wait_event(&mut self, io: &impl Shared, wanted: Event, ms: u32) -> Result<(), String> {
        for _ in 0..=ms * 10 {
            while let Some(e) = self.event(io) {
                match e {
                    _ if e == wanted => return Ok(()),
                    Event::Broken(what, code) => return Err(format!("{what} ({code:#x})")),
                    Event::Hung(id) => return Err(format!("context {id} hung")),
                    _ => {}
                }
            }
            io.us(100);
        }
        Err(format!("no {wanted:?} from the GuC"))
    }

    /// Gives the firmware the image of a fresh context, saved by the engine:
    /// `word(i)` is its dword `i`.
    pub fn fresh_context(&self, io: &impl Shared, word: impl Fn(usize) -> u32) {
        for i in 0..GOLDEN_BYTES / 4 {
            io.poke(self.at + GOLDEN + i * 4, word(i as usize));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guc_fake::{file, Micro, AT};
    use crate::platform;
    use alloc::vec;

    const REAL: &[u8] = include_bytes!("../../../../rootfs/system/firmware/i915/mtl_guc_70.bin");

    fn chip() -> Chip {
        Chip { platform: platform(0x7D55).unwrap(), device: 0x7D55, revision: 4 }
    }

    fn regs() -> Vec<Saved> {
        saved(&setup::engine_changes(&chip().platform, (1, 2)), (1, 2))
    }

    fn card(f: &[u8]) -> Micro {
        Micro::new(memory(&image(f).unwrap()))
    }

    fn started() -> (Micro, Guc) {
        let f = file(3000);
        let io = card(&f);
        reset(&io).unwrap();
        invalidate_ggtt(&io);
        let mut g = Guc::start(&io, &chip(), &f, AT, &regs()).unwrap();
        g.connect(&io).unwrap();
        assert_eq!(io.faults(), [""; 0]);
        (io, g)
    }

    #[test]
    fn the_file() {
        let i = image(REAL).unwrap();
        assert_eq!(i, Image { load: 128 + 319_808, key: 384, private: 8 << 20, version: (70, 83, 0) });
        // It fits what the driver keeps for it.
        assert!(memory(&i) < 16 << 20);
        assert!(image(&REAL[..REAL.len() - 1]).is_err());
        assert!(image(&REAL[..100]).is_err());
        for (byte, v) in [(0, 7), (4, 0xE0), (16, 0), (66, 71), (65, 9), (123, 0x7F), (27, 9), (24, 0)] {
            let mut f = REAL.to_vec();
            f[byte] = v;
            if byte == 24 {
                f[25..28].fill(0);
            }
            assert!(image(&f).is_err(), "{byte}");
        }
    }

    #[test]
    fn the_registers() {
        let r = regs();
        assert!(r.windows(2).all(|w| w[0].reg < w[1].reg));
        let twice = setup::context_changes(&chip().platform)[0];
        assert_eq!(saved(&[twice, twice], (1, 2)).iter().filter(|s| s.reg == 0x209C).count(), 1);
        let flags = |reg: u32| r.iter().find(|s| s.reg == reg).map(|s| s.flags);
        assert_eq!(flags(0x229C), Some(1));
        assert_eq!(flags(0x2080), Some(0));
        assert_eq!(flags(0x20A8), Some(0));
        assert_eq!(flags(0x20C4), Some(1));
        assert_eq!(flags(0x24D0), Some(0));
        assert_eq!(flags(0x24FC), Some(0));
        // The caching tables: any unit; the units' own: the one that exists.
        assert_eq!(flags(0xB020), Some(2));
        assert_eq!(flags(0xB09C), Some(2));
        assert_eq!(flags(0xE458), Some(2 | 1 << 12 | 2 << 20));
        assert_eq!(flags(0xE49C), Some(3 | 1 << 12 | 2 << 20));
        assert_eq!(flags(0xE530), Some(2 | 1 << 12 | 2 << 20));
        // What the engine's reset does not touch.
        assert_eq!(flags(0xFD4), None);
        assert_eq!(flags(0xCF2C), None);
        assert_eq!(flags(0x8718), None);
    }

    #[test]
    fn work() {
        let (io, mut g) = started();
        assert_eq!(io.get(0xC71C), 0x8000_00FF);
        assert_eq!(io.get(0xCEE8), 1);
        assert_eq!(io.get(0xC314), 0);
        assert_eq!(g.hardware_config(&io).unwrap()[8..12], [42, 0, 0, 0]);
        g.register(&io, 5, 0x1_2345_6789, 5000).unwrap();
        assert_eq!(io.contexts(), [(5, 0x1_2345_6789, true, false)]);
        g.schedule(&io, 5, true).unwrap();
        g.wait_event(&io, Event::Scheduled(5), 10).unwrap();
        g.run(&io, 5).unwrap();
        assert_eq!(io.runs(), [5, 5]);
        g.schedule(&io, 5, false).unwrap();
        g.wait_event(&io, Event::Scheduled(5), 10).unwrap();
        g.forget(&io, 5).unwrap();
        g.wait_event(&io, Event::Forgotten(5), 10).unwrap();
        assert_eq!(g.event(&io), None);
        assert!(io.contexts().is_empty());
        g.fresh_context(&io, |i| i as u32 + 1);
        // After a reset it starts again, and the fresh context is still there.
        reset(&io).unwrap();
        let mut g = Guc::start(&io, &chip(), &file(3000), AT, &regs()).unwrap();
        assert_eq!((io.peek(AT + GOLDEN), io.peek(AT + GOLDEN + GOLDEN_BYTES - 4)), (1, GOLDEN_BYTES / 4));
        g.connect(&io).unwrap();
        g.register(&io, 5, 1, 5000).unwrap();
        assert_eq!(io.faults(), [""; 0]);
    }

    #[test]
    fn around_the_rings() {
        let (io, mut g) = started();
        g.register(&io, 1, 0x1000, 5000).unwrap();
        for on in [true, false, true] {
            g.schedule(&io, 1, on).unwrap();
        }
        for n in 0..3000 {
            g.invalidate(&io, n).unwrap();
            g.run(&io, 1).unwrap();
            g.wait_event(&io, Event::Invalidated(n), 1).unwrap();
        }
        assert_eq!(io.runs().len(), 3002);
        assert_eq!(io.faults(), [""; 0]);
    }

    #[test]
    fn slow_and_busy() {
        let f = file(10);
        let io = card(&f);
        reset(&io).unwrap();
        io.slow.set(true);
        io.later.set(SELF_CONFIG);
        let mut g = Guc::start(&io, &chip(), &f, AT, &regs()).unwrap();
        g.connect(&io).unwrap();
        io.later.set(REGISTER);
        g.register(&io, 1, 0x1000, 5000).unwrap();
        assert_eq!(io.faults(), [""; 0]);
    }

    #[test]
    fn refusals() {
        let (io, mut g) = started();
        io.refuses.set(REGISTER);
        assert!(g.register(&io, 1, 0x1000, 5000).unwrap_err().contains("refuses 0x4502"));
        io.refuses.set(0);
        io.mute.set(REGISTER);
        assert!(g.register(&io, 1, 0x1000, 5000).unwrap_err().contains("does not answer"));
        // Nobody waits for this one's answer, but the refusal is noticed.
        g.run(&io, 9).unwrap();
        assert!(matches!(g.event(&io), Some(Event::Broken(..))));
        // Nor is it taken for the answer to another.
        io.mute.set(0);
        g.run(&io, 9).unwrap();
        g.register(&io, 1, 0x1000, 5000).unwrap();
        assert!(matches!(g.event(&io), Some(Event::Broken(..))));
        while g.event(&io).is_some() {}
        // Something broken ends a wait.
        g.run(&io, 9).unwrap();
        assert!(g.wait_event(&io, Event::Forgotten(1), 10).unwrap_err().contains("refuses"));
        io.tell(1 << 28 | 0x1008, &[3], 0);
        assert_eq!(g.event(&io), Some(Event::Hung(3)));
        io.tell(1 << 28 | 0x1008, &[3], 0);
        assert!(g.wait_event(&io, Event::Forgotten(1), 10).unwrap_err().contains("hung"));
        // Logs are not looked at.
        io.tell(1 << 28 | 0x8003, &[], 0);
        assert_eq!(g.event(&io), None);
        for (code, _) in [(0x1009, 0), (0x8004, 0), (0x8005, 0)] {
            io.tell(1 << 28 | code, &[1, 2, 3], 0);
            assert!(matches!(g.event(&io), Some(Event::Broken(..))));
        }
        let before = io.waited.get();
        assert!(g.wait_event(&io, Event::Forgotten(1), 10).is_err());
        assert!(io.waited.get() - before >= 10_000);
        // A ring that nobody reads fills up, without writing over anything.
        io.deaf.set(true);
        let sent = (0..2000).take_while(|&n| g.invalidate(&io, n).is_ok()).count();
        assert_eq!(sent, 1023 / 4);
        io.deaf.set(false);
        io.break_ring(false);
        assert!(g.run(&io, 1).unwrap_err().contains("broken"));
        while g.event(&io).is_some() {}
        io.babble(3);
        assert_eq!(g.event(&io), Some(Event::Broken("a cut answer", 200)));
        io.break_ring(true);
        assert!(matches!(g.event(&io), Some(Event::Broken("the ring of the answers", 2))));
        assert_eq!(io.faults(), [""; 0]);
    }

    #[test]
    fn no_start() {
        let f = file(10);
        let io = card(&f);
        io.no_reset.set(true);
        assert!(reset(&io).is_err());
        io.no_reset.set(false);
        reset(&io).unwrap();
        let start = |at: u32| Guc::start(&io, &chip(), &f, at, &regs()).err().unwrap();
        for (status, why) in [(0x71 << 8, "description"), (0x74 << 8, "registers"), (0x50 << 1, "signature"), (0x33 << 8, "does not start")] {
            io.stuck.set(status);
            reset(&io).unwrap();
            assert!(start(AT).contains(why), "{why}");
        }
        io.no_copy.set(true);
        reset(&io).unwrap();
        assert!(start(AT).contains("not copied"));
        // Outside what the firmware reaches, or without its own memory.
        assert!(start(0x10_0000).contains("reach"));
        assert!(start(AT + 4).contains("reach"));
        assert!(start(GGTT_TOP - 0x1000).contains("reach"));
        for r in [0xC050, 0xC340] {
            let old = io.get(r);
            io.set(r, old & !1);
            assert!(start(AT).contains("BIOS"));
            io.set(r, old);
        }
        assert!(Guc::start(&io, &chip(), &f, AT, &vec![Saved { reg: 0, flags: 0 }; 1000]).is_err());
        let (io, mut g) = started();
        io.refuses.set(SELF_CONFIG);
        assert!(g.connect(&io).unwrap_err().contains("refuses"));
        io.refuses.set(0);
        io.mute.set(SELF_CONFIG);
        assert!(g.connect(&io).unwrap_err().contains("does not answer"));
    }
}
