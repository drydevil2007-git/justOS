//! Universal Flash Storage driver (UFSHCI 2.0 and later, on PCI).
//!
//! One request at a time in slot 0 of the transfer list, polled, through a
//! 64 KiB bounce buffer. The device speaks SCSI: every logical unit that
//! answers READ CAPACITY becomes a disk. After the link comes up it runs at
//! the slowest speed there is; the driver asks for high-speed gear 1 and,
//! if the device no longer answers, starts again without it. After sleep
//! host and link are brought up from nothing.
//!
//! Written from JEDEC JESD223 (UFSHCI) and JESD220 (UFS).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use justdrv::{BlockDesc, DeviceInfo, Dma, Mmio, Mutex, Status, E_INVAL, E_IO, E_NODEV, E_NOMEM, E_TIMEOUT, OK, RES_MEMORY};

justdrv::driver! {
    name: "ufs",
    version: "1.0.0",
    probe: probe,
}

const REG_CAP: usize = 0x00;
const REG_VER: usize = 0x08;
const REG_IS: usize = 0x20;
const REG_IE: usize = 0x24;
const REG_HCS: usize = 0x30;
const REG_HCE: usize = 0x34;
const REG_UTRLBA: usize = 0x50;
const REG_UTRLBAU: usize = 0x54;
const REG_UTRLDBR: usize = 0x58;
const REG_UTRLCLR: usize = 0x5C;
const REG_UTRLRSR: usize = 0x60;
const REG_UICCMD: usize = 0x90;
const REG_UCMDARG1: usize = 0x94;
const REG_UCMDARG2: usize = 0x98;
const REG_UCMDARG3: usize = 0x9C;

/// Interrupt status: a power mode change ended, a UIC command ended, and
/// the errors after which the host needs a reset (device, UTP, host, bus).
const IS_POWER_MODE: u32 = 1 << 4;
const IS_UIC_DONE: u32 = 1 << 10;
const IS_FATAL: u32 = 1 << 11 | 1 << 12 | 1 << 16 | 1 << 17;
/// Host status: device present, transfer list ready, UIC commands ready.
const HCS_DEVICE: u32 = 1;
const HCS_LIST_READY: u32 = 1 << 1;
const HCS_UIC_READY: u32 = 1 << 3;

const DME_GET: u32 = 0x01;
const DME_SET: u32 = 0x02;
const DME_LINK_STARTUP: u32 = 0x16;
// Attributes of UniPro's physical adapter layer.
const PA_LOCAL_TX_LCC_ENABLE: u32 = 0x155E;
const PA_ACTIVE_TX_LANES: u32 = 0x1560;
const PA_CONNECTED_TX_LANES: u32 = 0x1561;
const PA_TX_GEAR: u32 = 0x1568;
const PA_TX_TERMINATION: u32 = 0x1569;
const PA_HS_SERIES: u32 = 0x156A;
const PA_POWER_MODE: u32 = 0x1571;
const PA_ACTIVE_RX_LANES: u32 = 0x1580;
const PA_CONNECTED_RX_LANES: u32 = 0x1581;
const PA_RX_GEAR: u32 = 0x1583;
const PA_RX_TERMINATION: u32 = 0x1584;

const UPIU_NOP_OUT: u8 = 0x00;
const UPIU_COMMAND: u8 = 0x01;
const UPIU_QUERY: u8 = 0x16;
const UPIU_NOP_IN: u8 = 0x20;
const UPIU_RESPONSE: u8 = 0x21;
const UPIU_QUERY_RESPONSE: u8 = 0x36;

const QUERY_READ_FLAG: u8 = 5;
const QUERY_SET_FLAG: u8 = 6;
const FLAG_DEVICE_INIT: u8 = 1;

/// A command descriptor: request and response UPIU, then the table that
/// says where the data is.
const RESPONSE_AT: usize = 512;
const TABLE_AT: usize = 1024;
const UPIU_ROOM: usize = 512;
const BOUNCE: usize = 64 * 1024;
const SLOTS: usize = 32;
const MAX_LUNS: u8 = 8;

struct Host {
    regs: Mmio,
    list: Dma,
    cmd: Dma,
    bounce: Dma,
    tag: u8,
    /// False once the device stopped answering at high speed.
    fast: bool,
    /// While looking for units, one that isn't there is no news.
    probing: bool,
}

struct Unit {
    host: &'static Mutex<Host>,
    lun: u8,
    sectors: u64,
    sector_size: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Data {
    None,
    In(usize),
    Out(usize),
}

impl Host {
    /// A command to the link layer. Returns the value of a DME_GET.
    fn uic(&self, op: u32, attribute: u32, value: u32) -> Result<u32, Status> {
        let r = &self.regs;
        if !justdrv::wait_until(100, || r.read32(REG_HCS) & HCS_UIC_READY != 0) {
            return Err(E_TIMEOUT);
        }
        r.write32(REG_IS, IS_UIC_DONE);
        r.write32(REG_UCMDARG1, attribute << 16);
        r.write32(REG_UCMDARG2, 0);
        r.write32(REG_UCMDARG3, value);
        r.write32(REG_UICCMD, op);
        if !justdrv::wait_until(500, || r.read32(REG_IS) & IS_UIC_DONE != 0) {
            return Err(E_TIMEOUT);
        }
        r.write32(REG_IS, IS_UIC_DONE);
        match r.read32(REG_UCMDARG2) & 0xFF {
            0 => Ok(r.read32(REG_UCMDARG3)),
            _ => Err(E_IO),
        }
    }

    /// Resets the host controller, starts the link and the transfer list.
    fn start(&mut self) -> Result<(), Status> {
        let r = &self.regs;
        r.write32(REG_HCE, 0);
        if !justdrv::wait_until(100, || r.read32(REG_HCE) & 1 == 0) {
            return Err(E_TIMEOUT);
        }
        r.write32(REG_HCE, 1);
        if !justdrv::wait_until(1000, || r.read32(REG_HCE) & 1 != 0) {
            return Err(E_TIMEOUT);
        }
        // Line control commands are off where the host has them: many
        // devices don't take them. A host without the attribute says no.
        let _ = self.uic(DME_SET, PA_LOCAL_TX_LCC_ENABLE, 0);
        // The first start may fail while the device wakes up.
        let linked = (0..3).any(|_| self.uic(DME_LINK_STARTUP, 0, 0).is_ok() && justdrv::wait_until(100, || r.read32(REG_HCS) & HCS_DEVICE != 0));
        if !linked {
            return Err(E_NODEV);
        }
        r.write32(REG_IE, 0);
        r.write32(REG_IS, r.read32(REG_IS));
        self.list.as_mut_slice().fill(0);
        r.write32(REG_UTRLBA, self.list.phys() as u32);
        r.write32(REG_UTRLBAU, (self.list.phys() >> 32) as u32);
        if !justdrv::wait_until(100, || r.read32(REG_HCS) & HCS_LIST_READY != 0) {
            return Err(E_TIMEOUT);
        }
        r.write32(REG_UTRLRSR, 1);
        Ok(())
    }

    /// Host, link and device ready for commands, at the best speed that
    /// works.
    fn bring_up(&mut self) -> Result<(), Status> {
        self.start()?;
        self.hello()?;
        if self.fast {
            match self.high_speed().and_then(|()| self.hello()) {
                Ok(()) => {}
                // The host refused before changing anything.
                Err(E_NODEV) => self.fast = false,
                Err(_) => {
                    justdrv::warn!("no answer at high speed, back to the slow one");
                    self.fast = false;
                    self.start()?;
                    self.hello()?;
                }
            }
        }
        // The device finishes its own start when asked to.
        self.query(QUERY_SET_FLAG, FLAG_DEVICE_INIT)?;
        for _ in 0..150 {
            if self.query(QUERY_READ_FLAG, FLAG_DEVICE_INIT)? & 1 == 0 {
                return Ok(());
            }
            justdrv::sleep_ms(10);
        }
        Err(E_TIMEOUT)
    }

    /// High-speed gear 1, series A, on every connected lane. E_NODEV: the
    /// host does not do it, and the link is as it was.
    fn high_speed(&self) -> Result<(), Status> {
        let get = |a| self.uic(DME_GET, a, 0).ok().filter(|&v| v != 0).ok_or(E_NODEV);
        let (tx, rx) = (get(PA_CONNECTED_TX_LANES)?, get(PA_CONNECTED_RX_LANES)?);
        let settings = [
            (PA_ACTIVE_TX_LANES, tx),
            (PA_ACTIVE_RX_LANES, rx),
            (PA_TX_GEAR, 1),
            (PA_RX_GEAR, 1),
            (PA_TX_TERMINATION, 1),
            (PA_RX_TERMINATION, 1),
            (PA_HS_SERIES, 1),
        ];
        for (a, v) in settings {
            self.uic(DME_SET, a, v)?;
        }
        self.regs.write32(REG_IS, IS_POWER_MODE);
        self.uic(DME_SET, PA_POWER_MODE, 0x11)?;
        if !justdrv::wait_until(500, || self.regs.read32(REG_IS) & IS_POWER_MODE != 0) {
            return Err(E_TIMEOUT);
        }
        self.regs.write32(REG_IS, IS_POWER_MODE);
        // Host status 8-10: how the change went; 1 is "done".
        match (self.regs.read32(REG_HCS) >> 8) & 7 {
            1 => Ok(()),
            _ => Err(E_IO),
        }
    }

    /// Sends the request UPIU in the command descriptor and waits for the
    /// response, whose type must be `answer`.
    fn send(&mut self, data: Data, answer: u8, timeout_ms: u64) -> Result<(), Status> {
        let cmd = self.cmd.phys();
        self.cmd.as_mut_slice()[RESPONSE_AT..RESPONSE_AT + UPIU_ROOM].fill(0);
        let (direction, bytes) = match data {
            Data::None => (0, 0),
            Data::Out(n) => (1, n),
            Data::In(n) => (2, n),
        };
        if bytes > 0 {
            let at = self.bounce.phys();
            self.cmd.write::<u64>(TABLE_AT, at);
            self.cmd.write::<u32>(TABLE_AT + 8, 0);
            self.cmd.write::<u32>(TABLE_AT + 12, bytes as u32 - 1);
        }
        // The transfer request descriptor: command type 1 (UFS), direction;
        // the status field starts as "invalid" (0xF).
        let entry = [
            1 << 28 | direction << 25,
            0,
            0xF,
            0,
            cmd as u32,
            (cmd >> 32) as u32,
            (RESPONSE_AT as u32 / 4) << 16 | (UPIU_ROOM as u32 / 4),
            (TABLE_AT as u32 / 4) << 16 | (bytes > 0) as u32,
        ];
        for (i, v) in entry.into_iter().enumerate() {
            self.list.write::<u32>(i * 4, v);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        let r = &self.regs;
        r.write32(REG_IS, 1 | IS_FATAL);
        r.write32(REG_UTRLDBR, 1);
        let ended = justdrv::wait_until(timeout_ms, || r.read32(REG_UTRLDBR) & 1 == 0 || r.read32(REG_IS) & IS_FATAL != 0);
        if !ended || r.read32(REG_UTRLDBR) & 1 != 0 {
            // Zero clears the slot, ones leave the others alone.
            r.write32(REG_UTRLCLR, !1);
            justdrv::wait_until(100, || r.read32(REG_UTRLDBR) & 1 == 0);
            justdrv::warn!("request lost: IS {:#x}, HCS {:#x}", r.read32(REG_IS), r.read32(REG_HCS));
            return Err(E_TIMEOUT);
        }
        let status = self.list.read::<u32>(8) & 0xFF;
        let response = self.cmd.as_slice()[RESPONSE_AT] & 0x3F;
        if status != 0 || response != answer || self.cmd.as_slice()[RESPONSE_AT + 3] != self.tag {
            if !self.probing {
                justdrv::warn!("request failed: status {:#x}, response {:#x}", status, response);
            }
            return Err(E_IO);
        }
        Ok(())
    }

    /// Starts a request UPIU: type, flags, unit, a new tag.
    fn upiu(&mut self, kind: u8, flags: u8, lun: u8) -> &mut [u8] {
        self.tag = self.tag.wrapping_add(1);
        let u = &mut self.cmd.as_mut_slice()[..UPIU_ROOM];
        u.fill(0);
        u[..4].copy_from_slice(&[kind, flags, lun, self.tag]);
        u
    }

    /// NOP OUT until the device answers.
    fn hello(&mut self) -> Result<(), Status> {
        let mut last = Err(E_IO);
        for _ in 0..10 {
            self.upiu(UPIU_NOP_OUT, 0, 0);
            last = self.send(Data::None, UPIU_NOP_IN, 100);
            if last.is_ok() {
                break;
            }
        }
        last
    }

    /// Reads or sets one of the device's flags. Returns its value.
    fn query(&mut self, op: u8, flag: u8) -> Result<u32, Status> {
        let u = self.upiu(UPIU_QUERY, 0, 0);
        u[5] = if op == QUERY_READ_FLAG { 0x01 } else { 0x81 };
        u[12] = op;
        u[13] = flag;
        self.send(Data::None, UPIU_QUERY_RESPONSE, 1500)?;
        let r = &self.cmd.as_slice()[RESPONSE_AT..];
        if r[6] != 0 {
            justdrv::warn!("query {} of flag {} refused: {:#x}", op, flag, r[6]);
            return Err(E_IO);
        }
        Ok(u32::from_be_bytes([r[20], r[21], r[22], r[23]]))
    }

    /// A SCSI command; its data goes through the bounce buffer. A unit
    /// attention (every unit has one after a reset) is taken and the
    /// command sent again.
    fn scsi(&mut self, lun: u8, cdb: &[u8], data: Data) -> Result<(), Status> {
        for _ in 0..4 {
            let (flags, bytes) = match data {
                Data::None => (0, 0),
                Data::In(n) => (0x40, n),
                Data::Out(n) => (0x20, n),
            };
            let u = self.upiu(UPIU_COMMAND, flags, lun);
            u[12..16].copy_from_slice(&(bytes as u32).to_be_bytes());
            u[16..16 + cdb.len()].copy_from_slice(cdb);
            self.send(data, UPIU_RESPONSE, 30_000)?;
            let r = &self.cmd.as_slice()[RESPONSE_AT..RESPONSE_AT + UPIU_ROOM];
            match (r[6], r[7]) {
                // Flags: 0x20 is less data than asked, 0x40 more.
                (0, 0) if r[1] & 0x60 == 0 || cdb[0] == 0x12 => return Ok(()),
                (_, 2) => match r[34 + 2] & 0xF {
                    6 => continue,
                    key => {
                        // 5, illegal request: a unit that isn't there.
                        if key != 5 {
                            justdrv::warn!("unit {}: command {:#x} failed, sense {:#x}/{:#x}", lun, cdb[0], key, r[34 + 12]);
                        }
                        return Err(E_IO);
                    }
                },
                // Busy, or the queue is full: a moment later.
                (_, 8 | 0x28) => justdrv::sleep_ms(10),
                _ => return Err(E_IO),
            }
        }
        Err(E_IO)
    }

    /// A SCSI command; if the request is lost, host and link are started
    /// again and it is sent once more.
    fn command(&mut self, lun: u8, cdb: &[u8], data: Data) -> Result<(), Status> {
        match self.scsi(lun, cdb, data) {
            Err(E_TIMEOUT) => {
                self.bring_up()?;
                self.scsi(lun, cdb, data)
            }
            r => r,
        }
    }

    fn sync(&mut self, lun: u8) -> Result<(), Status> {
        self.command(lun, &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0], Data::None)
    }
}

impl Unit {
    fn transfer(&self, lba: u64, count: u32, buf: *mut u8, write: bool) -> Status {
        if count == 0 || lba.checked_add(count as u64).is_none_or(|end| end > self.sectors) {
            return E_INVAL;
        }
        let ss = self.sector_size as usize;
        let per = (BOUNCE / ss) as u32;
        let mut h = self.host.lock();
        let mut done = 0;
        while done < count {
            let n = (count - done).min(per);
            let bytes = n as usize * ss;
            // SAFETY: the kernel passes a buffer of `count` sectors.
            let chunk = unsafe { core::slice::from_raw_parts_mut(buf.add(done as usize * ss), bytes) };
            if write {
                h.bounce.as_mut_slice()[..bytes].copy_from_slice(chunk);
            }
            // READ(10) and WRITE(10): the unit has at most 2^32 sectors.
            let mut cdb = [if write { 0x2A } else { 0x28 }, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            cdb[2..6].copy_from_slice(&((lba + done as u64) as u32).to_be_bytes());
            cdb[7..9].copy_from_slice(&(n as u16).to_be_bytes());
            if let Err(e) = h.command(self.lun, &cdb, if write { Data::Out(bytes) } else { Data::In(bytes) }) {
                return e;
            }
            if !write {
                chunk.copy_from_slice(&h.bounce.as_slice()[..bytes]);
            }
            done += n;
        }
        OK
    }
}

unsafe extern "C" fn read(ctx: *mut c_void, lba: u64, count: u32, buf: *mut u8) -> Status {
    // SAFETY: ctx is the Unit registered with this descriptor.
    unsafe { &*(ctx as *const Unit) }.transfer(lba, count, buf, false)
}

unsafe extern "C" fn write(ctx: *mut c_void, lba: u64, count: u32, buf: *mut u8) -> Status {
    // SAFETY: as in read.
    unsafe { &*(ctx as *const Unit) }.transfer(lba, count, buf, true)
}

unsafe extern "C" fn flush(ctx: *mut c_void) -> Status {
    // SAFETY: as in read.
    let unit = unsafe { &*(ctx as *const Unit) };
    unit.host.lock().sync(unit.lun).err().unwrap_or(OK)
}

/// The units of a host, for the power hooks.
struct Power {
    host: &'static Mutex<Host>,
    luns: Vec<u8>,
}

/// Before sleep: everything written goes to flash, then the host stops.
unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: ctx is the leaked Power.
    let p = unsafe { &*(ctx as *const Power) };
    let mut h = p.host.lock();
    for &lun in &p.luns {
        if let Err(e) = h.sync(lun) {
            return e;
        }
    }
    h.regs.write32(REG_UTRLRSR, 0);
    h.regs.write32(REG_HCE, 0);
    OK
}

unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: as in suspend.
    let p = unsafe { &*(ctx as *const Power) };
    p.host.lock().bring_up().err().unwrap_or(OK)
}

fn text(bytes: &[u8]) -> String {
    String::from(core::str::from_utf8(bytes).unwrap_or("").trim_matches([' ', '\0']))
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.class != 0x01 || dev.subclass != 0x09 {
        return E_NODEV;
    }
    let bar = dev.resources[0];
    if bar.kind != RES_MEMORY || bar.base == 0 {
        return E_IO;
    }
    justdrv::Pci(dev.id).enable(false, true, true);
    let Some(regs) = Mmio::map(bar.base, (bar.size as usize).clamp(0x100, 0x1000)) else { return E_NOMEM };
    let version = regs.read32(REG_VER);
    // Before 2.0 the request descriptors were different.
    if (version >> 8) & 0xFF < 2 || version == u32::MAX {
        justdrv::warn!("UFSHCI version {:#x} is not supported", version);
        return E_NODEV;
    }
    let (Some(list), Some(cmd), Some(bounce)) = (Dma::new(SLOTS * 32), Dma::new(4096), Dma::new(BOUNCE)) else {
        return E_NOMEM;
    };
    // CAP bit 24: the host takes addresses above 4 GiB.
    if regs.read32(REG_CAP) & 1 << 24 == 0 && [&list, &cmd, &bounce].iter().any(|d| d.phys() + d.len() as u64 > 1 << 32) {
        justdrv::warn!("the host needs memory below 4 GiB");
        return E_NOMEM;
    }
    let mut h = Host { regs, list, cmd, bounce, tag: 0, fast: true, probing: true };
    if let Err(e) = h.bring_up() {
        justdrv::warn!("the flash does not start ({})", e);
        h.regs.write32(REG_HCE, 0);
        return e;
    }
    justdrv::info!("UFSHCI {}.{}, link at {}", (version >> 8) & 0xFF, (version >> 4) & 0xF, if h.fast { "high speed" } else { "low speed" });

    let mut found = Vec::new();
    for lun in 0..MAX_LUNS {
        // READ CAPACITY(10): the last sector and the size of one.
        if h.scsi(lun, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], Data::In(8)).is_err() {
            continue;
        }
        let c = h.bounce.as_slice();
        let last = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        let size = u32::from_be_bytes([c[4], c[5], c[6], c[7]]);
        if last == u32::MAX || !size.is_power_of_two() || !(512..=4096).contains(&size) {
            justdrv::warn!("unit {}: size not supported ({} sectors of {})", lun, last, size);
            continue;
        }
        let model = match h.scsi(lun, &[0x12, 0, 0, 0, 36, 0], Data::In(36)) {
            Ok(()) => format!("{} {}", text(&h.bounce.as_slice()[8..16]), text(&h.bounce.as_slice()[16..32])),
            Err(_) => String::from("UFS"),
        };
        found.push((lun, last as u64 + 1, size, model));
    }
    if found.is_empty() {
        justdrv::warn!("no usable unit");
        h.regs.write32(REG_HCE, 0);
        return E_NODEV;
    }
    h.probing = false;
    let host: &'static Mutex<Host> = Box::leak(Box::new(Mutex::new(h)));
    let power: &'static Power = Box::leak(Box::new(Power { host, luns: found.iter().map(|f| f.0).collect() }));
    justdrv::power_hooks(dev.id, power as *const Power as *mut c_void, Some(suspend), resume);
    for (lun, sectors, sector_size, model) in found {
        let unit: &'static Unit = Box::leak(Box::new(Unit { host, lun, sectors, sector_size }));
        let desc: &'static BlockDesc = Box::leak(Box::new(BlockDesc {
            ctx: unit as *const Unit as *mut c_void,
            sector_size,
            flags: 0,
            sector_count: sectors,
            read,
            write,
            flush: Some(flush),
            model: justdrv::model_name(&model),
        }));
        justdrv::block_register(dev.id, desc);
    }
    OK
}
