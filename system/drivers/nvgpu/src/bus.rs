//! The wires to a monitor: I2C (bit by bit), the DisplayPort AUX channel and
//! the GPIO lines. From nouveau's `nvkm/subdev/{i2c,gpio}` (MIT licensed).

use alloc::vec::Vec;

use crate::regs::{Chip, Regs};
use crate::vbios::{Bios, Gpio, Wires};

/// A shared pad: turned to I2C or to AUX.
fn pad_mode<R: Regs>(r: &R, chip: Chip, wires: &Wires, aux: bool) {
    let Some(pad) = wires.pad else { return };
    let base = if chip.maxwell2() { 0xd970 } else { 0xe500 } + pad as u32 * 0x50;
    r.mask(base, 0xc003, if aux { 2 } else { 0xc001 });
    r.mask(base + 0xc, 1, 0);
}

/// An I2C bus driven by hand.
pub struct I2c<'a, R: Regs> {
    r: &'a R,
    reg: u32,
}

const SCL: u32 = 1;
const SDA: u32 = 2;
const SCL_IN: u32 = 0x10;
const SDA_IN: u32 = 0x20;

impl<'a, R: Regs> I2c<'a, R> {
    pub fn open(r: &'a R, chip: Chip, wires: &Wires) -> Option<I2c<'a, R>> {
        let reg = 0xd014 + wires.i2c? as u32 * 0x20;
        pad_mode(r, chip, wires, false);
        r.wr(reg, 7);
        Some(I2c { r, reg })
    }

    fn set(&self, line: u32, high: bool) {
        self.r.mask(self.reg, line, if high { line } else { 0 });
    }
    fn high(&self, line: u32) -> bool {
        self.r.rd(self.reg) & line != 0
    }
    /// Lets the clock rise; a slow device may hold it down for a while.
    fn raise(&self) -> bool {
        self.set(SCL, true);
        for _ in 0..2200 {
            if self.high(SCL_IN) {
                return true;
            }
            self.r.delay_us(1);
        }
        false
    }
    fn start(&self) -> bool {
        let mut ok = true;
        if !self.high(SCL_IN) || !self.high(SDA_IN) {
            self.set(SCL, false);
            self.set(SDA, true);
            ok = self.raise();
        }
        self.set(SDA, false);
        self.r.delay_us(5);
        self.set(SCL, false);
        self.r.delay_us(5);
        ok
    }
    fn stop(&self) {
        self.set(SCL, false);
        self.set(SDA, false);
        self.r.delay_us(1);
        self.set(SCL, true);
        self.r.delay_us(5);
        self.set(SDA, true);
        self.r.delay_us(5);
    }
    fn put_bit(&self, bit: bool) -> bool {
        self.set(SDA, bit);
        self.r.delay_us(1);
        let ok = self.raise();
        self.r.delay_us(5);
        self.set(SCL, false);
        self.r.delay_us(5);
        ok
    }
    fn get_bit(&self) -> Option<bool> {
        self.set(SDA, true);
        self.r.delay_us(1);
        let ok = self.raise();
        self.r.delay_us(5);
        let bit = self.high(SDA_IN);
        self.set(SCL, false);
        self.r.delay_us(5);
        ok.then_some(bit)
    }
    /// Sends a byte; true when the device acknowledged it.
    fn put(&self, byte: u8) -> bool {
        (0..8).rev().all(|i| self.put_bit(byte >> i & 1 != 0)) && self.get_bit() == Some(false)
    }
    fn get(&self, more: bool) -> Option<u8> {
        let mut v = 0;
        for _ in 0..8 {
            v = v << 1 | self.get_bit()? as u8;
        }
        self.put_bit(!more).then_some(v)
    }

    /// Writes `out`, then reads into `into` after a repeated start.
    pub fn transfer(&self, address: u8, out: &[u8], into: &mut [u8]) -> bool {
        let ok = (|| {
            if !out.is_empty() || into.is_empty() {
                if !self.start() || !self.put(address << 1) || !out.iter().all(|&b| self.put(b)) {
                    return false;
                }
            }
            if into.is_empty() {
                return true;
            }
            if !self.start() || !self.put(address << 1 | 1) {
                return false;
            }
            let last = into.len() - 1;
            for (i, b) in into.iter_mut().enumerate() {
                match self.get(i < last) {
                    Some(v) => *b = v,
                    None => return false,
                }
            }
            true
        })();
        self.stop();
        ok
    }
}

/// The AUX channel of a DisplayPort connector.
pub struct Aux<'a, R: Regs> {
    pub(crate) r: &'a R,
    /// The first data register.
    base: u32,
    /// The bits that say who owns the channel.
    owner: u32,
}

const ADDRESS: u32 = 0x20;
const CONTROL: u32 = 0x24;
const STATUS: u32 = 0x28;
/// Native AUX and I2C-over-AUX commands; +1 to read.
const I2C: u8 = 0;
const MORE: u8 = 4;
const NATIVE: u8 = 8;

enum Reply {
    Ok(usize),
    Defer,
    /// Refused, or nobody there.
    No,
}

impl<'a, R: Regs> Aux<'a, R> {
    pub fn open(r: &'a R, chip: Chip, wires: &Wires) -> Option<Aux<'a, R>> {
        let ch = wires.aux? as u32 * 0x50;
        pad_mode(r, chip, wires, true);
        let (base, owner) = if chip.maxwell2() { (0xd930, 0x0700_0000) } else { (0xe4c0, 0x0300_0000) };
        Some(Aux { r, base: base + ch, owner })
    }

    fn release(&self) {
        self.r.mask(self.base + CONTROL, self.owner >> 4 | 0x1_0000, 0);
    }
    fn claim(&self) -> bool {
        let c = self.base + CONTROL;
        if !self.r.wait(c, self.owner | 0x1_0000, 0, 1) {
            return false;
        }
        self.r.mask(c, self.owner >> 4, 0x0010_0000);
        if !self.r.wait(c, self.owner, 0x0100_0000, 1) {
            self.release();
            return false;
        }
        true
    }

    /// Whether a monitor pulls the channel up.
    pub fn connected(&self) -> bool {
        self.r.rd(self.base + STATUS) & 0x1000_0000 != 0
    }

    /// One command of at most 16 bytes.
    fn once(&self, kind: u8, address: u32, data: &mut [u8]) -> Reply {
        if !self.claim() {
            return Reply::No;
        }
        let reply = self.command(kind, address, data);
        self.release();
        reply
    }

    fn command(&self, kind: u8, address: u32, data: &mut [u8]) -> Reply {
        let r = self.r;
        if !self.connected() {
            return Reply::No;
        }
        let read = kind & 1 != 0;
        if !read {
            for i in 0..4 {
                let word = (0..4).fold(0, |w, k| w | (data.get(i * 4 + k).copied().unwrap_or(0) as u32) << (8 * k));
                r.wr(self.base + i as u32 * 4, word);
            }
        }
        let c = self.base + CONTROL;
        let size = if data.is_empty() { 0x100 } else { data.len() as u32 - 1 };
        let control = r.rd(c) & !0x1_f1ff | (kind as u32) << 12 | size;
        r.wr(self.base + ADDRESS, address);
        for tries in 0..32 {
            r.wr(c, control | 0x8000_0000);
            r.wr(c, control);
            if tries > 0 {
                r.delay_us(400);
            }
            r.wr(c, control | 0x1_0000);
            if !r.wait(c, 0x1_0000, 0, 2) {
                return Reply::No;
            }
            let status = r.mask(self.base + STATUS, 0, 0);
            match status {
                s if matches!(s & 0xf_0000, 0x8_0000 | 0x2_0000) => continue,
                s if s & 0x100 != 0 => continue,
                s if s & 0xe00 != 0 => return Reply::No,
                s if s & 0xf_0000 != 0 => return Reply::No,
                s => {
                    let got = if read { (s as usize & 0x1f).min(data.len()) } else { data.len() };
                    if read {
                        for (i, b) in data[..got].iter_mut().enumerate() {
                            *b = (r.rd(self.base + 0x10 + (i as u32 & !3)) >> (8 * (i & 3))) as u8;
                        }
                    }
                    return Reply::Ok(got);
                }
            }
        }
        Reply::Defer
    }

    /// Reads the monitor's DisplayPort registers.
    pub fn read(&self, address: u32, into: &mut [u8]) -> bool {
        into.chunks_mut(16).enumerate().all(|(i, part)| {
            let len = part.len();
            matches!(self.once(NATIVE | 1, address + i as u32 * 16, part), Reply::Ok(n) if n == len)
        })
    }
    pub fn write(&self, address: u32, data: &[u8]) -> bool {
        data.chunks(16).enumerate().all(|(i, part)| {
            let mut copy = [0; 16];
            copy[..part.len()].copy_from_slice(part);
            matches!(self.once(NATIVE, address + i as u32 * 16, &mut copy[..part.len()]), Reply::Ok(_))
        })
    }
    pub fn byte(&self, address: u32) -> Option<u8> {
        let mut b = [0];
        self.read(address, &mut b).then_some(b[0])
    }

    /// An I2C transfer carried by the channel, as the EDID needs.
    pub fn i2c(&self, address: u8, out: &[u8], into: &mut [u8]) -> bool {
        let a = address as u32;
        let ok = (|| {
            for part in out.chunks(16) {
                let mut copy = [0; 16];
                copy[..part.len()].copy_from_slice(part);
                if !matches!(self.once(I2C | MORE, a, &mut copy[..part.len()]), Reply::Ok(_)) {
                    return false;
                }
            }
            let mut at = 0;
            while at < into.len() {
                let end = into.len().min(at + 16);
                match self.once(I2C | MORE | 1, a, &mut into[at..end]) {
                    Reply::Ok(n) if n > 0 => at += n,
                    _ => return false,
                }
            }
            true
        })();
        // An empty command without "more" ends the transfer.
        let _ = self.once(if into.is_empty() { I2C } else { I2C | 1 }, a, &mut []);
        ok
    }
}

/// The GPIO lines the board's table names.
pub struct Gpios {
    list: Vec<Gpio>,
    base: u32,
}

/// Functions of a line (the ones used here).
pub const PANEL_POWER: u8 = 0x01;

impl Gpios {
    pub fn new(bios: &Bios, chip: Chip) -> Gpios {
        Gpios { list: bios.gpios(), base: if chip.ampere() { 0x2_1200 } else { 0xd610 } }
    }
    pub fn find(&self, func: u8) -> Option<&Gpio> {
        self.list.iter().find(|g| g.func == func)
    }
    /// The level at the pin.
    pub fn level<R: Regs>(&self, r: &R, line: u8) -> bool {
        r.rd(self.base + line as u32 * 4) & 0x4000 != 0
    }
    /// Whether the function is on; none when the board has no such line.
    pub fn get<R: Regs>(&self, r: &R, func: u8) -> Option<bool> {
        let g = self.find(func)?;
        Some(self.level(r, g.line) == (g.log[1] & 1 != 0))
    }
    pub fn set<R: Regs>(&self, r: &R, func: u8, on: bool) -> bool {
        let Some(g) = self.find(func) else { return false };
        let v = g.log[on as usize];
        self.drive(r, g.line, v & 2 != 0, v & 1 != 0);
        true
    }
    fn drive<R: Regs>(&self, r: &R, line: u8, dir: bool, out: bool) {
        r.mask(self.base + line as u32 * 4, 0x3000, (!dir as u32) << 13 | (out as u32) << 12);
        r.mask(0xd604, 1, 1);
    }
    /// Puts the lines back to their power-up state, except these functions.
    pub fn reset<R: Regs>(&self, r: &R, except: &[u8]) {
        for g in self.list.iter().filter(|g| !except.contains(&g.func)) {
            self.power_up(r, g);
        }
    }
    fn power_up<R: Regs>(&self, r: &R, g: &Gpio) {
        let v = g.log[g.defs as usize];
        self.drive(r, g.line, v & 2 != 0, v & 1 != 0);
        r.mask(self.base + g.line as u32 * 4, 0xff, g.unk0 as u32);
        if g.unk1 != 0 {
            r.mask(0xd740 + (g.unk1 as u32 - 1) * 4, 0xff, g.line as u32);
        }
    }
}
