//! SCSI disks behind any controller, for justOS drivers.
//!
//! A driver brings the way a command reaches its controller (a
//! [`Transport`]); this finds the disks, registers them and turns the
//! kernel's reads and writes into commands, one at a time for the whole
//! controller. Units that are not disks (CD drives) and disks plugged in
//! later are left alone.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::ffi::c_void;
use justdrv::{BlockDesc, DeviceInfo, Mutex, Status, BLOCK_READONLY, E_INVAL, E_IO, OK};

const KEY_NOT_READY: u8 = 2;
const KEY_ILLEGAL_REQUEST: u8 = 5;
const KEY_UNIT_ATTENTION: u8 = 6;

/// The data of a command, in the bounce buffer, and its bytes.
#[derive(Clone, Copy)]
pub enum Data {
    None,
    In(usize),
    Out(usize),
}

impl Data {
    pub fn bytes(self) -> usize {
        match self {
            Data::None => 0,
            Data::In(n) | Data::Out(n) => n,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Address {
    pub target: u8,
    pub lun: u16,
}

/// How a command came back.
pub enum Answer {
    /// From the unit: its SCSI status and the bytes that did not move.
    Unit { status: u8, left: usize },
    /// The controller asks for a moment.
    Busy,
    /// The controller could not deliver it, or there is no such target.
    Failed,
}

/// A controller that sends one command at a time and waits for it.
pub trait Transport: Send + 'static {
    /// Sends a command of at most 16 bytes and waits for its end. If it is
    /// lost, the controller must have forgotten it before this returns.
    fn send(&mut self, at: Address, cdb: &[u8], data: Data) -> Result<Answer, Status>;
    /// Memory the device reaches; at least 4 KiB.
    fn bounce(&mut self) -> &mut [u8];
    /// The sense data of the last command.
    fn sense(&self) -> &[u8];
    /// Stops the controller, before sleep.
    fn stop(&mut self);
    /// Sets the controller up from the start. False if it does not answer.
    fn restart(&mut self) -> bool;
}

/// Why a command failed.
enum Fail {
    /// The unit refused it, with this sense key.
    Sense(u8),
    Other(Status),
}

impl Fail {
    fn status(&self) -> Status {
        match self {
            Fail::Sense(_) => E_IO,
            Fail::Other(s) => *s,
        }
    }
}

/// A controller with its transport, for good (it is leaked).
pub struct Host<T> {
    inner: Mutex<T>,
    /// Most bytes in one request.
    most: usize,
}

struct Unit<T: 'static> {
    host: &'static Host<T>,
    at: Address,
    sectors: u64,
    sector_size: u32,
}

/// Finds the disks of a running controller, on targets 0 to `last_target`,
/// and registers them and the device's power hooks. `most` is the most
/// bytes one request may move (the bounce buffer is a limit anyway).
/// Returns how many disks there are.
pub fn attach<T: Transport>(dev: &DeviceInfo, mut transport: T, last_target: u8, most: usize) -> usize {
    let most = most.min(transport.bounce().len());
    let host: &'static Host<T> = Box::leak(Box::new(Host { inner: Mutex::new(transport), most }));
    let mut units = Vec::new();
    for target in 0..=last_target {
        let luns = host.units(&mut host.inner.lock(), target);
        for lun in luns {
            let at = Address { target, lun };
            if host.offer(dev, at) {
                units.push(at);
            }
        }
    }
    let count = units.len();
    let power: &'static Power<T> = Box::leak(Box::new(Power { host, units }));
    justdrv::power_hooks(dev.id, power as *const Power<T> as *mut c_void, Some(suspend::<T>), resume::<T>);
    count
}

impl<T: Transport> Host<T> {
    /// A SCSI command; its data goes through the bounce buffer. Returns the
    /// bytes that did not move. A unit attention (every unit has one after
    /// a reset) is taken and the command sent again.
    fn command(&self, d: &mut T, at: Address, cdb: &[u8], data: Data) -> Result<usize, Fail> {
        for _ in 0..8 {
            match d.send(at, cdb, data).map_err(Fail::Other)? {
                Answer::Unit { status: 0, left } => return Ok(left),
                Answer::Unit { status: 2, .. } => {
                    // Sense data in the fixed or in the descriptor format.
                    let s = d.sense();
                    let key = if s[0] & 0x7F >= 0x72 { s[1] } else { s[2] } & 0xF;
                    if key != KEY_UNIT_ATTENTION {
                        return Err(Fail::Sense(key));
                    }
                }
                // Busy, or the unit's queue is full: a moment later.
                Answer::Unit { status: 8 | 0x28, .. } | Answer::Busy => justdrv::sleep_ms(10),
                _ => return Err(Fail::Other(E_IO)),
            }
        }
        Err(Fail::Other(E_IO))
    }

    fn sync(&self, d: &mut T, at: Address) -> Status {
        match self.command(d, at, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], Data::None) {
            // A unit without a cache may not know the command.
            Ok(_) | Err(Fail::Sense(KEY_ILLEGAL_REQUEST)) => OK,
            Err(e) => e.status(),
        }
    }

    /// The logical units of a target, or none if there is no target.
    fn units(&self, d: &mut T, target: u8) -> Vec<u16> {
        const ROOM: usize = 2048;
        // Not every controller says how much came: what did not stays 0.
        d.bounce()[..ROOM].fill(0);
        let mut cdb = [0xA0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        cdb[6..10].copy_from_slice(&(ROOM as u32).to_be_bytes());
        match self.command(d, Address { target, lun: 0 }, &cdb, Data::In(ROOM)) {
            Ok(_) => {
                let b = &d.bounce()[..ROOM];
                let bytes = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
                // Peripheral and flat addresses; the others are not disks.
                b[8..]
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .take(bytes / 8)
                    .filter(|l| l[0] >> 6 < 2)
                    .map(|l| ((l[0] & 0x3F) as u16) << 8 | l[1] as u16)
                    .collect()
            }
            Err(Fail::Sense(_)) => vec![0],
            Err(Fail::Other(_)) => Vec::new(),
        }
    }

    /// Sectors and size of one.
    fn capacity(&self, d: &mut T, at: Address) -> Result<(u64, u32), Fail> {
        self.command(d, at, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], Data::In(8))?;
        let b = d.bounce();
        let (last, size) = (u32::from_be_bytes([b[0], b[1], b[2], b[3]]), u32::from_be_bytes([b[4], b[5], b[6], b[7]]));
        if last != u32::MAX {
            return Ok((last as u64 + 1, size));
        }
        // More than 2^32 sectors.
        self.command(d, at, &[0x9E, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0], Data::In(32))?;
        let b = d.bounce();
        let last = u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        Ok((last.saturating_add(1), u32::from_be_bytes([b[8], b[9], b[10], b[11]])))
    }

    /// Looks at a unit: a disk becomes a disk of the system.
    fn offer(&'static self, dev: &DeviceInfo, at: Address) -> bool {
        let mut d = self.inner.lock();
        if self.command(&mut d, at, &[0x12, 0, 0, 0, 36, 0], Data::In(36)).is_err() {
            return false;
        }
        let b = d.bounce();
        // Peripheral type 0, connected: a disk.
        if b[0] != 0 {
            return false;
        }
        let model = format!("{} {}", text(&b[8..16]), text(&b[16..32]));
        let mut size = self.capacity(&mut d, at);
        for _ in 0..20 {
            if !matches!(size, Err(Fail::Sense(KEY_NOT_READY))) {
                break;
            }
            justdrv::sleep_ms(100);
            size = self.capacity(&mut d, at);
        }
        let Ok((sectors, sector_size)) = size else {
            justdrv::warn!("target {} unit {}: its size can't be read", at.target, at.lun);
            return false;
        };
        if !sector_size.is_power_of_two() || !(512..=4096).contains(&sector_size) {
            justdrv::warn!("target {} unit {}: sectors of {} bytes are not supported", at.target, at.lun, sector_size);
            return false;
        }
        // MODE SENSE(6): bit 7 of the third byte is the write protection.
        let readonly = self.command(&mut d, at, &[0x1A, 0, 0x3F, 0, 4, 0], Data::In(4)).is_ok() && d.bounce()[2] & 0x80 != 0;
        drop(d);
        let unit: &'static Unit<T> = Box::leak(Box::new(Unit::<T> { host: self, at, sectors, sector_size }));
        let desc: &'static BlockDesc = Box::leak(Box::new(BlockDesc {
            ctx: unit as *const Unit<T> as *mut c_void,
            sector_size,
            flags: if readonly { BLOCK_READONLY } else { 0 },
            sector_count: sectors,
            read: read::<T>,
            write: write::<T>,
            flush: Some(flush::<T>),
            model: justdrv::model_name(&model),
        }));
        justdrv::block_register(dev.id, desc) >= 0
    }
}

impl<T: Transport> Unit<T> {
    fn transfer(&self, lba: u64, count: u32, buf: *mut u8, write: bool) -> Status {
        if count == 0 || lba.checked_add(count as u64).is_none_or(|end| end > self.sectors) {
            return E_INVAL;
        }
        let ss = self.sector_size as usize;
        let per = (self.host.most / ss).max(1) as u32;
        let mut d = self.host.inner.lock();
        let mut done = 0;
        while done < count {
            let n = (count - done).min(per);
            let bytes = n as usize * ss;
            // SAFETY: the kernel passes a buffer of `count` sectors.
            let chunk = unsafe { core::slice::from_raw_parts_mut(buf.add(done as usize * ss), bytes) };
            if write {
                d.bounce()[..bytes].copy_from_slice(chunk);
            }
            let at = lba + done as u64;
            let data = if write { Data::Out(bytes) } else { Data::In(bytes) };
            let r = if at + n as u64 <= 1 << 32 {
                // READ(10) and WRITE(10), which every disk knows.
                let mut cdb = [if write { 0x2A } else { 0x28 }, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                cdb[2..6].copy_from_slice(&(at as u32).to_be_bytes());
                cdb[7..9].copy_from_slice(&(n as u16).to_be_bytes());
                self.host.command(&mut d, self.at, &cdb, data)
            } else {
                let mut cdb = [if write { 0x8A } else { 0x88 }, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                cdb[2..10].copy_from_slice(&at.to_be_bytes());
                cdb[10..14].copy_from_slice(&n.to_be_bytes());
                self.host.command(&mut d, self.at, &cdb, data)
            };
            match r {
                Ok(0) => {}
                // Part of the data did not move.
                Ok(_) => return E_IO,
                Err(e) => return e.status(),
            }
            if !write {
                chunk.copy_from_slice(&d.bounce()[..bytes]);
            }
            done += n;
        }
        OK
    }
}

unsafe extern "C" fn read<T: Transport>(ctx: *mut c_void, lba: u64, count: u32, buf: *mut u8) -> Status {
    // SAFETY: ctx is the Unit registered with this descriptor.
    unsafe { &*(ctx as *const Unit<T>) }.transfer(lba, count, buf, false)
}

unsafe extern "C" fn write<T: Transport>(ctx: *mut c_void, lba: u64, count: u32, buf: *mut u8) -> Status {
    // SAFETY: as in read.
    unsafe { &*(ctx as *const Unit<T>) }.transfer(lba, count, buf, true)
}

unsafe extern "C" fn flush<T: Transport>(ctx: *mut c_void) -> Status {
    // SAFETY: as in read.
    let unit = unsafe { &*(ctx as *const Unit<T>) };
    let mut d = unit.host.inner.lock();
    unit.host.sync(&mut d, unit.at)
}

/// The disks of a controller, for the power hooks.
struct Power<T: 'static> {
    host: &'static Host<T>,
    units: Vec<Address>,
}

/// Before sleep: everything written is flushed, then the device stops.
unsafe extern "C" fn suspend<T: Transport>(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Power.
    let p = unsafe { &*(ctx as *const Power<T>) };
    let mut d = p.host.inner.lock();
    for &at in &p.units {
        let st = p.host.sync(&mut d, at);
        if st != OK {
            return st;
        }
    }
    d.stop();
    OK
}

unsafe extern "C" fn resume<T: Transport>(ctx: *mut c_void) -> Status {
    // SAFETY: as in suspend.
    let p = unsafe { &*(ctx as *const Power<T>) };
    if p.host.inner.lock().restart() {
        OK
    } else {
        E_IO
    }
}

fn text(bytes: &[u8]) -> String {
    String::from(core::str::from_utf8(bytes).unwrap_or("").trim_matches([' ', '\0']))
}
