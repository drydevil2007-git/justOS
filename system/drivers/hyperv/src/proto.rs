//! What goes over Hyper-V's VMBus: the messages that set it up, the rings
//! of its channels, and the messages of the devices this driver knows.
//! Nothing here touches the machine.

#![no_std]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{fence, AtomicU32, Ordering};

pub const PAGE: usize = 4096;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

// ----------------------------------------------------------------------------
// The bus

pub type Guid = [u8; 16];

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

pub const SCSI: Guid = guid(0xBA6163D9, 0x04A1, 0x4D29, [0xB6, 0x05, 0x72, 0xE2, 0xFF, 0xB1, 0xDC, 0x7F]);
pub const NETWORK: Guid = guid(0xF8615163, 0xDF3E, 0x46C5, [0x91, 0x3F, 0xF2, 0xD2, 0xF9, 0x65, 0xED, 0x0E]);
pub const KEYBOARD: Guid = guid(0xF912AD6D, 0x2B17, 0x48EA, [0xBD, 0x65, 0xF9, 0x27, 0xA6, 0x1C, 0x76, 0x84]);
pub const MOUSE: Guid = guid(0xCFA8B69E, 0x5B4A, 0x4CC0, [0xB9, 0x8B, 0x8B, 0xA1, 0xA1, 0xF3, 0xF9, 0x5A]);

pub const OFFER: u32 = 1;
pub const RESCIND: u32 = 2;
pub const REQUEST_OFFERS: u32 = 3;
pub const OFFERS_DONE: u32 = 4;
pub const OPEN: u32 = 5;
pub const OPENED: u32 = 6;
pub const CLOSE: u32 = 7;
pub const PAGES: u32 = 8;
pub const MORE_PAGES: u32 = 9;
pub const PAGES_TAKEN: u32 = 10;
pub const PAGES_BACK: u32 = 11;
pub const PAGES_RETURNED: u32 = 12;
pub const RELEASED: u32 = 13;
pub const CONNECT: u32 = 14;
pub const CONNECTED: u32 = 15;
pub const DISCONNECT: u32 = 16;
pub const DISCONNECTED: u32 = 17;

/// The protocol versions asked for: Windows 10, 8.1 and 8. From them on
/// every channel has its own connection and its own event flag.
pub const VERSIONS: [u32; 3] = [4 << 16, 3 << 16, 2 << 16 | 4];

/// A message: its type and its 32-bit fields.
pub fn message(kind: u32, fields: &[u32]) -> Vec<u8> {
    let mut b = words(&[kind, 0]);
    b.extend(words(fields));
    b
}

/// `processor`: the one that hears the host. `pages`: the event flags, and
/// the two monitor pages.
pub fn connect(version: u32, processor: u32, pages: [u64; 3]) -> Vec<u8> {
    let mut b = message(CONNECT, &[version, processor]);
    b.extend(pages.iter().flat_map(|p| p.to_le_bytes()));
    b
}

pub fn open(channel: u32, pages: u32, processor: u32, send_pages: u32) -> Vec<u8> {
    let mut b = message(OPEN, &[channel, channel, pages, processor, send_pages]);
    b.resize(b.len() + 120, 0);
    b
}

/// The messages that give the host `bytes` of memory at `phys` (whole
/// pages, one after the other) under the name `handle`.
pub fn pages(channel: u32, handle: u32, phys: u64, bytes: usize) -> Vec<Vec<u8>> {
    const FIRST: usize = 26;
    const MORE: usize = 28;
    let count = bytes / PAGE;
    let page = |i: usize| (phys / PAGE as u64 + i as u64).to_le_bytes();
    let mut head = message(PAGES, &[channel, handle, (8 + 8 * count) as u32 | 1 << 16, bytes as u32, 0]);
    head.extend((0..count.min(FIRST)).flat_map(page));
    let mut out = vec![head];
    let mut at = FIRST;
    while at < count {
        let mut b = message(MORE_PAGES, &[out.len() as u32 - 1, handle]);
        b.extend((at..count.min(at + MORE)).flat_map(page));
        out.push(b);
        at += MORE;
    }
    out
}

/// A device the host offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    pub class: Guid,
    pub instance: Guid,
    pub channel: u32,
    /// What signals to its host's side name.
    pub connection: u32,
    /// Not 0: one more channel of a device that has one already.
    pub sub: u16,
}

impl Offer {
    pub fn parse(b: &[u8]) -> Option<Offer> {
        Some(Offer {
            class: b.get(8..24)?.try_into().ok()?,
            instance: b.get(24..40)?.try_into().ok()?,
            sub: u16_at(b, 180)?,
            channel: u32_at(b, 184)?,
            connection: u32_at(b, 192)?,
        })
    }
}

// ----------------------------------------------------------------------------
// Rings

pub const INBAND: u16 = 6;
pub const RECEIVE_BUFFER: u16 = 7;
pub const DIRECT: u16 = 9;
pub const COMPLETION: u16 = 11;
/// The sender wants a completion.
pub const ASKS: u16 = 1;

const HEADER: usize = 16;
const TRAILER: usize = 8;

// The first page of a ring.
const WRITE: usize = 0;
const READ: usize = 4;
const MASK: usize = 8;
const PENDING: usize = 12;
const FEATURES: usize = 64;
/// PENDING works: a full ring's writer says how much room it waits for.
const FEATURE_PENDING: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub kind: u16,
    pub flags: u16,
    pub tid: u64,
    /// Between the header and the data: where the rest of the data is.
    pub descriptor: Vec<u8>,
    pub data: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// No room now.
    Full,
    /// The other side wrote nonsense.
    Broken,
}

/// One direction of a channel: a page of indices, then the data.
pub struct Ring {
    base: *mut u8,
    size: usize,
}

// SAFETY: the memory belongs to the ring's channel, whose locks allow one
// reader and one writer.
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

impl Ring {
    /// # Safety
    /// `base` points at `bytes` of memory (whole pages, at least two) that
    /// stay this ring's; only one thread at a time sends or receives.
    pub unsafe fn new(base: *mut u8, bytes: usize) -> Ring {
        Ring { base, size: bytes - PAGE }
    }

    fn field(&self, at: usize) -> &AtomicU32 {
        // SAFETY: aligned and inside the first page.
        unsafe { &*(self.base.add(at) as *const AtomicU32) }
    }

    /// Empty, and with what this side can do said.
    pub fn reset(&self) {
        // SAFETY: the ring's own memory, not in use yet.
        unsafe { core::ptr::write_bytes(self.base, 0, PAGE + self.size) };
        self.field(FEATURES).store(FEATURE_PENDING, Ordering::Release);
    }

    fn copy_in(&self, at: usize, data: &[u8]) -> usize {
        let first = data.len().min(self.size - at);
        // SAFETY: both parts are inside the ring's data.
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.base.add(PAGE + at), first);
            core::ptr::copy_nonoverlapping(data.as_ptr().add(first), self.base.add(PAGE), data.len() - first);
        }
        (at + data.len()) % self.size
    }

    fn copy_out(&self, at: usize, data: &mut [u8]) {
        let at = at % self.size;
        let first = data.len().min(self.size - at);
        // SAFETY: both parts are inside the ring's data.
        unsafe {
            core::ptr::copy_nonoverlapping(self.base.add(PAGE + at), data.as_mut_ptr(), first);
            core::ptr::copy_nonoverlapping(self.base.add(PAGE), data.as_mut_ptr().add(first), data.len() - first);
        }
    }

    /// The indices, or an error if the other side's is not one.
    fn indices(&self) -> Result<(usize, usize), Error> {
        let (w, r) = (self.field(WRITE).load(Ordering::Acquire) as usize, self.field(READ).load(Ordering::Acquire) as usize);
        if w >= self.size || r >= self.size || (w | r) % 8 != 0 {
            return Err(Error::Broken);
        }
        Ok((w, r))
    }

    /// Puts a packet in. Returns whether the host has to be told: it is not
    /// while it still reads. `descriptor` is a multiple of 8 bytes.
    pub fn push(&self, kind: u16, flags: u16, tid: u64, descriptor: &[u8], data: &[u8]) -> Result<bool, Error> {
        let (w, r) = self.indices()?;
        let bytes = (HEADER + descriptor.len() + data.len()).next_multiple_of(8);
        let used = (w + self.size - r) % self.size;
        // A ring filled to the last byte would look empty.
        if used + bytes + TRAILER >= self.size {
            return Err(Error::Full);
        }
        let mut header = [0u8; HEADER];
        header[..2].copy_from_slice(&kind.to_le_bytes());
        header[2..4].copy_from_slice(&(((HEADER + descriptor.len()) / 8) as u16).to_le_bytes());
        header[4..6].copy_from_slice(&((bytes / 8) as u16).to_le_bytes());
        header[6..8].copy_from_slice(&flags.to_le_bytes());
        header[8..].copy_from_slice(&tid.to_le_bytes());
        let mut at = self.copy_in(w, &header);
        at = self.copy_in(at, descriptor);
        at = self.copy_in(at, data);
        at = self.copy_in(at, &[0u8; 8][..bytes - HEADER - descriptor.len() - data.len()]);
        at = self.copy_in(at, &((w as u64) << 32).to_le_bytes());
        self.field(WRITE).store(at as u32, Ordering::Release);
        fence(Ordering::SeqCst);
        Ok(self.field(MASK).load(Ordering::Acquire) == 0 && self.field(READ).load(Ordering::Acquire) as usize == w)
    }

    /// Takes the next packet out, if there is one. The flag says whether
    /// the host waits to hear that there is room again.
    pub fn pop(&self) -> Result<Option<(Packet, bool)>, Error> {
        let (w, r) = self.indices()?;
        let used = (w + self.size - r) % self.size;
        if used == 0 {
            return Ok(None);
        }
        if used < HEADER + TRAILER {
            return Err(Error::Broken);
        }
        let mut h = [0u8; HEADER];
        self.copy_out(r, &mut h);
        let field = |at: usize| u16::from_le_bytes([h[at], h[at + 1]]);
        let (start, bytes) = (field(2) as usize * 8, field(4) as usize * 8);
        if start < HEADER || bytes < start || bytes + TRAILER > used {
            return Err(Error::Broken);
        }
        let mut p = Packet {
            kind: field(0),
            flags: field(6),
            tid: u64::from_le_bytes([h[8], h[9], h[10], h[11], h[12], h[13], h[14], h[15]]),
            descriptor: vec![0; start - HEADER],
            data: vec![0; bytes - start],
        };
        self.copy_out(r + HEADER, &mut p.descriptor);
        self.copy_out(r + start, &mut p.data);
        self.field(READ).store(((r + bytes + TRAILER) % self.size) as u32, Ordering::Release);
        // The host may find the ring full and say so just now.
        fence(Ordering::SeqCst);
        let waits_for = self.field(PENDING).load(Ordering::Acquire) as usize;
        let (before, after) = (self.size - used, self.size - used + bytes + TRAILER);
        Ok(Some((p, waits_for != 0 && before <= waits_for && after > waits_for)))
    }
}

/// The descriptor of a DIRECT packet: `bytes` of memory at `phys`, one
/// page after the other.
pub fn direct(phys: u64, bytes: usize) -> Vec<u8> {
    let offset = phys as usize % PAGE;
    let mut b = words(&[0, 1, bytes as u32, offset as u32]);
    b.extend((0..(offset + bytes).div_ceil(PAGE) as u64).flat_map(|i| (phys / PAGE as u64 + i).to_le_bytes()));
    b
}

/// The (offset, length) ranges of the receive buffer that a RECEIVE_BUFFER
/// packet names.
pub fn ranges(descriptor: &[u8]) -> Vec<(usize, usize)> {
    let count = u32_at(descriptor, 4).unwrap_or(0) as usize;
    let Some(rest) = descriptor.get(8..) else { return Vec::new() };
    rest.as_chunks::<8>().0.iter().take(count).map(|r| (u32_at(r, 4).unwrap_or(0) as usize, u32_at(r, 0).unwrap_or(0) as usize)).collect()
}

// ----------------------------------------------------------------------------
// Storage

pub mod storage {
    /// Every packet is as long.
    pub const BYTES: usize = 64;
    pub type Packet = [u8; BYTES];

    pub const DONE: u32 = 1;
    pub const SCSI: u32 = 3;
    pub const BEGIN: u32 = 7;
    pub const END: u32 = 8;
    pub const VERSION: u32 = 9;
    pub const PROPERTIES: u32 = 10;

    /// Windows 10, 8.1 and 8.
    pub const VERSIONS: [u16; 3] = [0x602, 0x600, 0x501];

    const SENSE: usize = 20;
    const REQUEST: usize = 52;

    pub fn packet(op: u32) -> Packet {
        let mut p = [0; BYTES];
        p[..4].copy_from_slice(&op.to_le_bytes());
        p[4] = 1; // wants a completion
        p
    }

    pub fn version(v: u16) -> Packet {
        let mut p = packet(VERSION);
        p[12..14].copy_from_slice(&v.to_le_bytes());
        p
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Direction {
        ToDisk,
        FromDisk,
        None,
    }

    /// A SCSI command of at most 16 bytes.
    pub fn command(target: u8, lun: u8, cdb: &[u8], direction: Direction, bytes: usize) -> Packet {
        let mut p = packet(SCSI);
        p[12..14].copy_from_slice(&(REQUEST as u16).to_le_bytes());
        p[18] = target;
        p[19] = lun;
        p[20] = cdb.len() as u8;
        p[21] = SENSE as u8;
        p[22] = match direction {
            Direction::ToDisk => 0,
            Direction::FromDisk => 1,
            Direction::None => 2,
        };
        p[24..28].copy_from_slice(&(bytes as u32).to_le_bytes());
        p[28..28 + cdb.len()].copy_from_slice(cdb);
        let flags: u32 = match direction {
            Direction::ToDisk => 0x80,
            Direction::FromDisk => 0x40,
            Direction::None => 0,
        };
        p[52..56].copy_from_slice(&flags.to_le_bytes());
        p[56..60].copy_from_slice(&30u32.to_le_bytes()); // seconds
        p
    }

    /// How a command ended.
    #[derive(Debug, PartialEq, Eq)]
    pub enum End<'a> {
        /// The unit's SCSI status, the bytes that moved, the sense data.
        Unit { status: u8, moved: usize, sense: &'a [u8] },
        /// The host did not deliver it: there is no such unit, mostly.
        Undelivered,
    }

    pub fn end(p: &Packet) -> End<'_> {
        let (host, status) = (p[14], p[15]);
        let moved = u32::from_le_bytes([p[24], p[25], p[26], p[27]]) as usize;
        match (host & 0x3F, status) {
            (1, 0) => End::Unit { status, moved, sense: &[] },
            // Sense data are there only if the host says so.
            (_, 2) if host & 0x80 != 0 => End::Unit { status, moved, sense: &p[28..28 + (p[21] as usize).min(SENSE)] },
            (_, 0 | 2) => End::Undelivered,
            _ => End::Unit { status, moved, sense: &[] },
        }
    }
}

// ----------------------------------------------------------------------------
// Network

pub mod network {
    use super::{u32_at, words};
    use alloc::vec::Vec;

    /// The host leaves shorter messages without an answer.
    pub const BYTES: usize = 32;

    pub const INIT: u32 = 1;
    pub const INIT_DONE: u32 = 2;
    pub const NDIS_VERSION: u32 = 100;
    pub const RECEIVE_BUFFER: u32 = 101;
    pub const RECEIVE_BUFFER_TAKEN: u32 = 102;
    pub const RECEIVE_BUFFER_BACK: u32 = 103;
    pub const RNDIS: u32 = 107;
    pub const RNDIS_DONE: u32 = 108;
    pub const CONFIG: u32 = 125;

    /// Windows 10, 8.1 and 8.
    pub const VERSIONS: [u32; 3] = [0x50000, 0x40000, 0x30002];
    pub const SIGNATURE: u32 = 0x2409;

    pub fn message(kind: u32, fields: &[u32]) -> Vec<u8> {
        let mut b = words(&[kind]);
        b.extend(words(fields));
        b.resize(b.len().max(BYTES), 0);
        b
    }

    /// In front of an RNDIS message in pages of its own.
    pub fn rndis(control: bool) -> Vec<u8> {
        message(RNDIS, &[control as u32, u32::MAX, 0])
    }

    pub const PACKET: u32 = 1;
    pub const INITIALIZE: u32 = 2;
    pub const QUERY: u32 = 4;
    pub const SET: u32 = 5;
    pub const STATUS: u32 = 7;
    const KEEPALIVE: u32 = 8;
    /// The answer to a request has its type and this bit.
    pub const ANSWER: u32 = 1 << 31;

    pub const PERMANENT_ADDRESS: u32 = 0x0101_0101;
    pub const LINK: u32 = 0x0001_0114;
    pub const FILTER: u32 = 0x0001_010E;
    /// Directed, all multicast and broadcast frames.
    pub const FILTER_ON: u32 = 1 | 4 | 8;
    pub const HEADER: usize = 44;

    pub fn initialize(id: u32) -> Vec<u8> {
        words(&[INITIALIZE, 24, id, 1, 0, 0x4000])
    }

    pub fn query(id: u32, what: u32) -> Vec<u8> {
        words(&[QUERY, 28, id, what, 0, 0, 0])
    }

    pub fn set(id: u32, what: u32, value: u32) -> Vec<u8> {
        words(&[SET, 32, id, what, 4, 20, 0, value])
    }

    /// The header in front of a frame of `bytes`.
    pub fn header(bytes: usize) -> Vec<u8> {
        words(&[PACKET, (HEADER + bytes) as u32, HEADER as u32 - 8, bytes as u32, 0, 0, 0, 0, 0, 0, 0])
    }

    /// What the host says.
    #[derive(Debug, PartialEq, Eq)]
    pub enum Heard<'a> {
        Frame(&'a [u8]),
        Link(bool),
        /// The host asks whether anybody is there; the id for the answer.
        Alive(u32),
        /// The answer to request `id`: its status and what it brings.
        Answer { id: u32, status: u32, info: &'a [u8] },
        Other,
    }

    pub fn hear(b: &[u8]) -> Option<Heard<'_>> {
        let (kind, bytes) = (u32_at(b, 0)?, u32_at(b, 4)? as usize);
        let b = b.get(..bytes)?;
        // Offsets count from the third word.
        let part = |at: u32, n: u32| b.get(8usize.checked_add(at as usize)?..)?.get(..n as usize);
        Some(match kind {
            PACKET => Heard::Frame(part(u32_at(b, 8)?, u32_at(b, 12)?)?),
            STATUS => match u32_at(b, 8)? {
                0x4001_000B => Heard::Link(true),
                0x4001_000C => Heard::Link(false),
                _ => Heard::Other,
            },
            KEEPALIVE => Heard::Alive(u32_at(b, 8)?),
            _ if kind & ANSWER != 0 => {
                let info = if kind == QUERY | ANSWER { part(u32_at(b, 20)?, u32_at(b, 16)?)? } else { &[] };
                Heard::Answer { id: u32_at(b, 8)?, status: u32_at(b, 12)?, info }
            }
            _ => Heard::Other,
        })
    }

    pub fn alive(id: u32) -> Vec<u8> {
        words(&[KEEPALIVE | ANSWER, 16, id, 0])
    }
}

// ----------------------------------------------------------------------------
// Keyboard and mouse

pub mod input {
    use super::{u16_at, u32_at, words};
    use alloc::vec::Vec;

    /// The first message to the keyboard: the protocol's version.
    pub fn keyboard_hello() -> Vec<u8> {
        words(&[1, 0x10000])
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum Keyboard {
        /// The answer to the hello.
        Accepted(bool),
        /// A key's make code in scan code set 1.
        Key { code: u8, extended: bool, released: bool },
    }

    pub fn keyboard(b: &[u8]) -> Option<Keyboard> {
        match u32_at(b, 0)? {
            2 => Some(Keyboard::Accepted(u32_at(b, 4)? & 1 != 0)),
            3 => {
                let info = u32_at(b, 8)?;
                // A character without a key (text the host types), and
                // Pause's 0xE1 codes.
                if info & (1 | 8) != 0 {
                    return None;
                }
                let code = u8::try_from(u16_at(b, 4)?).ok()?;
                Some(Keyboard::Key { code, extended: info & 4 != 0, released: info & 2 != 0 })
            }
            _ => None,
        }
    }

    fn piped(kind: u32, body: &[u8]) -> Vec<u8> {
        let mut b = words(&[1, 8 + body.len() as u32, kind, body.len() as u32]);
        b.extend(body);
        b
    }

    pub fn mouse_hello() -> Vec<u8> {
        piped(0, &0x20000u32.to_le_bytes())
    }

    /// The mouse's description arrived.
    pub fn mouse_ready() -> Vec<u8> {
        piped(3, &[0])
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum Mouse<'a> {
        Accepted(bool),
        /// Its HID report descriptor.
        Description(&'a [u8]),
        Report(&'a [u8]),
    }

    pub fn mouse(b: &[u8]) -> Option<Mouse<'_>> {
        if u32_at(b, 0)? != 1 {
            return None;
        }
        let body = b.get(16..)?.get(..u32_at(b, 12)? as usize)?;
        match u32_at(b, 8)? {
            1 => Some(Mouse::Accepted(*body.get(4)? != 0)),
            2 => {
                // 32 bytes about the device, then its HID descriptor.
                let hid = body.get(32..)?;
                let bytes = u16_at(hid, 7)? as usize;
                Some(Mouse::Description(hid.get(*hid.first()? as usize..)?.get(..bytes)?))
            }
            4 => Some(Mouse::Report(body)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory for a ring, aligned as a page is.
    #[repr(align(4096))]
    struct Memory([u8; PAGE * 2]);

    fn ring(m: &mut Memory) -> Ring {
        // SAFETY: the test keeps the memory as long as the ring.
        let r = unsafe { Ring::new(m.0.as_mut_ptr(), PAGE * 2) };
        r.reset();
        r
    }

    #[test]
    fn packets_go_round_the_ring() {
        let mut m = Memory([0; PAGE * 2]);
        let r = ring(&mut m);
        assert_eq!(r.pop(), Ok(None));
        for i in 0..500u64 {
            let data: Vec<u8> = (0..i % 97).map(|b| (b + i) as u8).collect();
            let descriptor = vec![i as u8; (i % 5) as usize * 8];
            // An empty ring's reader has to hear of the packet.
            assert_eq!(r.push(DIRECT, ASKS, i, &descriptor, &data), Ok(true));
            assert_eq!(r.push(INBAND, 0, i, &[], &data), Ok(false));
            let (p, _) = r.pop().unwrap().unwrap();
            assert_eq!((p.kind, p.flags, p.tid), (DIRECT, ASKS, i));
            assert_eq!(p.descriptor, descriptor);
            assert_eq!(p.data[..data.len()], data);
            assert_eq!(p.data.len(), (descriptor.len() + data.len()).next_multiple_of(8) - descriptor.len());
            assert_eq!(r.pop().unwrap().unwrap().0.kind, INBAND);
            assert_eq!(r.pop(), Ok(None));
        }
    }

    #[test]
    fn a_ring_is_never_filled() {
        let mut m = Memory([0; PAGE * 2]);
        let r = ring(&mut m);
        // 16 + 40 + 8 bytes each: 64 would fill the 4096 bytes.
        for i in 0..63 {
            assert!(r.push(INBAND, 0, i, &[], &[7; 40]).is_ok());
        }
        assert_eq!(r.push(INBAND, 0, 63, &[], &[7; 40]), Err(Error::Full));
        // The writer waits for more than 128 free bytes.
        r.field(PENDING).store(128, Ordering::Relaxed);
        assert!(!r.pop().unwrap().unwrap().1);
        assert!(r.pop().unwrap().unwrap().1);
        assert!(!r.pop().unwrap().unwrap().1);
    }

    #[test]
    fn nonsense_in_a_ring_is_refused() {
        let mut m = Memory([0; PAGE * 2]);
        let r = ring(&mut m);
        r.field(WRITE).store(4096, Ordering::Relaxed);
        assert_eq!(r.pop(), Err(Error::Broken));
        r.field(WRITE).store(32, Ordering::Relaxed); // a header of zeros
        assert_eq!(r.pop(), Err(Error::Broken));
        r.reset();
        r.push(INBAND, 0, 0, &[], &[1; 8]).unwrap();
        r.copy_in(4, &[200, 0]); // longer than what is there
        assert_eq!(r.pop(), Err(Error::Broken));
    }

    #[test]
    fn memory_is_given_in_pieces() {
        let m = pages(5, 0x99, 0x1234_5000, 60 * PAGE);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].len(), 28 + 26 * 8);
        assert_eq!(m[0][16..20], [232, 1, 1, 0]);
        assert_eq!(u32_at(&m[0], 20), Some(60 * PAGE as u32));
        assert_eq!(m[0][28..36], 0x12345u64.to_le_bytes());
        assert_eq!((u32_at(&m[1], 8), u32_at(&m[2], 8)), (Some(0), Some(1)));
        assert_eq!(m[1].len(), 16 + 28 * 8);
        assert_eq!(m[2].len(), 16 + 6 * 8);
        assert_eq!(m[2][16..24], (0x12345u64 + 54).to_le_bytes());
        assert!(m.iter().all(|m| m.len() <= 240));
        assert_eq!(open(1, 2, 0, 3).len(), 148);
        assert_eq!(connect(VERSIONS[0], 0, [1, 2, 3]).len(), 40);
    }

    #[test]
    fn names_are_in_the_order_of_the_wire() {
        assert_eq!(SCSI[..8], [0xD9, 0x63, 0x61, 0xBA, 0xA1, 0x04, 0x29, 0x4D]);
        let mut b = vec![0u8; 196];
        b[8..24].copy_from_slice(&MOUSE);
        b[184] = 9;
        b[192] = 77;
        let o = Offer::parse(&b).unwrap();
        assert_eq!((o.class, o.channel, o.connection, o.sub), (MOUSE, 9, 77, 0));
        assert_eq!(Offer::parse(&b[..190]), None);
    }

    #[test]
    fn pages_of_a_buffer() {
        let d = direct(0x5800, 0x1000);
        assert_eq!(d, [words(&[0, 1, 0x1000, 0x800]), words(&[5, 0, 6, 0])].concat());
        assert_eq!(ranges(&words(&[0xCAFE, 2, 60, 0, 70, 1728])), [(0, 60), (1728, 70)]);
        assert_eq!(ranges(&words(&[0xCAFE, 9, 60, 0])), [(0, 60)]);
        assert!(ranges(&[0; 6]).is_empty());
    }

    #[test]
    fn storage_commands_and_their_ends() {
        use storage::*;
        let mut p = command(1, 3, &[0x12, 0, 0, 0, 36, 0], Direction::FromDisk, 36);
        assert_eq!(p[12..24], [52, 0, 0, 0, 0, 0, 1, 3, 6, 20, 1, 0]);
        assert_eq!((p[24], p[28], p[32], p[52]), (36, 0x12, 36, 0x40));
        p[14] = 1;
        assert_eq!(end(&p), End::Unit { status: 0, moved: 36, sense: &[] });
        p[14] = 0x20;
        assert_eq!(end(&p), End::Undelivered);
        (p[14], p[15], p[28], p[30]) = (0x84, 2, 0x70, 6);
        let End::Unit { status: 2, sense, .. } = end(&p) else { panic!() };
        assert_eq!((sense.len(), sense[0], sense[2]), (20, 0x70, 6));
        (p[14], p[15]) = (4, 8);
        assert_eq!(end(&p), End::Unit { status: 8, moved: 36, sense: &[] });
    }

    #[test]
    fn hears_the_network() {
        use network::*;
        let mut b = header(4);
        b.extend([1, 2, 3, 4]);
        assert_eq!(b.len(), HEADER + 4);
        assert_eq!(hear(&b), Some(Heard::Frame(&[1, 2, 3, 4])));
        b[12] = 5; // beyond the end
        assert_eq!(hear(&b), None);
        assert_eq!(hear(&words(&[7, 20, 0x4001_000C, 0, 0])), Some(Heard::Link(false)));
        assert_eq!(
            hear(&words(&[QUERY | ANSWER, 28, 9, 0, 4, 16, 77])),
            Some(Heard::Answer { id: 9, status: 0, info: &[77, 0, 0, 0] })
        );
        assert_eq!(hear(&words(&[SET | ANSWER, 16, 3, 1])), Some(Heard::Answer { id: 3, status: 1, info: &[] }));
        assert_eq!(message(INIT, &[1]).len(), 32);
    }

    #[test]
    fn hears_keys_and_mice() {
        use input::*;
        assert_eq!(keyboard(&words(&[3, 0x48, 4 | 2])), Some(Keyboard::Key { code: 0x48, extended: true, released: true }));
        assert_eq!(keyboard(&words(&[3, 0x41, 1])), None);
        assert_eq!(keyboard(&words(&[2, 1])), Some(Keyboard::Accepted(true)));
        let mut body = vec![0u8; 32];
        body.extend([9, 0x21, 0, 1, 0, 1, 0x22, 3, 0, 5, 1, 9]);
        let mut b = words(&[1, 8 + body.len() as u32, 2, body.len() as u32]);
        b.extend(&body);
        assert_eq!(mouse(&b), Some(Mouse::Description(&[5, 1, 9])));
        b.pop();
        assert_eq!(mouse(&b), None);
        assert_eq!(mouse_ready().len(), 17);
    }
}
