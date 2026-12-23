//! The interpreter of the video BIOS's init scripts: small programs the
//! board's maker wrote, to run around a mode change (power a connector, tune
//! its pads). The opcodes as nouveau (`nvkm/subdev/bios/init.c`, MIT
//! licensed) runs them.
//!
//! Only the display's scripts are run here, never the power-up ones: the
//! opcodes that reset the card or program its memory are refused.

use alloc::format;
use alloc::string::String;

use crate::bus::{Aux, Gpios, I2c};
use crate::regs::{Chip, Regs};
use crate::vbios::{Bios, OutKind, Output, ScriptTables};

/// Which output, output resource, link (1 A, 2 B) and head a script is for.
#[derive(Clone, Copy)]
pub struct Target {
    pub out: Output,
    pub or: u8,
    pub link: u8,
    pub head: u8,
}

const DEPTH: u8 = 16;
const STEPS: u32 = 200_000;

const VGA: u32 = 0x60_1000;

struct Run<'a, R: Regs> {
    r: &'a R,
    chip: Chip,
    bios: &'a Bios,
    gpios: &'a Gpios,
    t: Target,
    tables: ScriptTables,
    /// Bit 0 running, bit 1 a condition failed, bit 2 forced.
    state: u8,
    steps: u32,
}

/// Runs the script at `start`.
pub fn run<R: Regs>(r: &R, chip: Chip, bios: &Bios, gpios: &Gpios, target: Target, start: usize) -> Result<(), String> {
    let tables = bios.script_tables().ok_or("the video BIOS has no script tables")?;
    let mut run = Run { r, chip, bios, gpios, t: target, tables, state: 1, steps: 0 };
    run.script(start, 0, false).map(|_| ())
}

fn shift(v: u32, by: u8) -> u32 {
    if by < 0x80 { v.checked_shr(by as u32).unwrap_or(0) } else { v.checked_shl(0x100 - by as u32).unwrap_or(0) }
}

impl<R: Regs> Run<'_, R> {
    fn on(&self) -> bool {
        self.state == 1 || self.state & 5 == 5
    }
    fn stop(&mut self) {
        self.state |= 2;
    }

    /// A register number as scripts write it: some bits stand for the head,
    /// the output resource and the link.
    fn reg(&self, mut reg: u32) -> u32 {
        reg &= !3;
        if reg & 0x8000_0000 != 0 {
            reg = (reg & !0x8000_0000) + self.t.head as u32 * 0x800;
        }
        if reg & 0x4000_0000 != 0 {
            reg = (reg & !0x4000_0000) + self.t.or as u32 * 0x800;
            if reg & 0x2000_0000 != 0 {
                reg = (reg & !0x2000_0000) + if self.t.link == 2 { 0x80 } else { 0 };
            }
        }
        reg
    }
    fn rd(&self, reg: u32) -> u32 {
        if self.on() { self.r.rd(self.reg(reg)) } else { 0 }
    }
    fn wr(&self, reg: u32, value: u32) {
        if self.on() {
            self.r.wr(self.reg(reg), value);
        }
    }
    /// Keeps the bits of `keep`, sets those of `set`.
    fn change(&self, reg: u32, keep: u32, set: u32) {
        if self.on() {
            let reg = self.reg(reg);
            self.r.wr(reg, self.r.rd(reg) & keep | set);
        }
    }

    fn port(&self, port: u16) -> u8 {
        if self.on() { self.r.rd8(VGA + port as u32) } else { 0 }
    }
    fn set_port(&self, port: u16, value: u8) {
        if self.on() {
            self.r.wr8(VGA + port as u32, value);
        }
    }
    fn indexed(&self, port: u16, index: u8) -> u8 {
        self.set_port(port, index);
        self.port(port + 1)
    }
    fn set_indexed(&self, port: u16, index: u8, value: u8) {
        self.set_port(port, index);
        self.set_port(port + 1, value);
    }

    fn i2c(&self, index: u8, address: u8, out: &[u8], into: &mut [u8]) -> bool {
        if !self.on() {
            return false;
        }
        let bus = match index {
            0xff | 0x80 => self.bios.default_wires()[0],
            0x81 => self.bios.default_wires()[1],
            i => i,
        };
        I2c::open(self.r, self.chip, &self.bios.wires(bus)).is_some_and(|b| b.transfer(address, out, into))
    }
    fn i2c_byte(&self, index: u8, address: u8, reg: u8) -> Option<u8> {
        let mut b = [0];
        self.i2c(index, address, &[reg], &mut b).then_some(b[0])
    }
    fn aux(&self) -> Option<Aux<'_, R>> {
        if !self.on() || self.t.out.kind != OutKind::Dp {
            return None;
        }
        Aux::open(self.r, self.chip, &self.bios.wires(self.t.out.i2c))
    }

    fn condition(&self, index: u8) -> bool {
        let e = self.tables.conditions + index as usize * 12;
        let b = self.bios;
        self.tables.conditions != 0 && self.rd(b.u32(e)) & b.u32(e + 4) == b.u32(e + 8)
    }
    fn io_condition(&self, index: u8) -> bool {
        let e = self.tables.io_conditions + index as usize * 5;
        let b = self.bios;
        self.tables.io_conditions != 0 && self.indexed(b.u16(e), b.u8(e + 2)) & b.u8(e + 3) == b.u8(e + 4)
    }
    fn io_flag(&self, index: u8) -> bool {
        let e = self.tables.io_flags + index as usize * 9;
        let b = self.bios;
        if self.tables.io_flags == 0 {
            return false;
        }
        let v = (self.indexed(b.u16(e), b.u8(e + 2)) & b.u8(e + 3)).checked_shr(b.u8(e + 4) as u32).unwrap_or(0);
        b.u8(b.u16(e + 5) as usize + v as usize) & b.u8(e + 7) == b.u8(e + 8)
    }

    /// Runs from `at` to the end of the script (or of a repeated part);
    /// gives where it ended.
    fn script(&mut self, mut at: usize, depth: u8, repeating: bool) -> Result<usize, String> {
        if depth > DEPTH {
            return Err("an init script calls itself without end".into());
        }
        let b = self.bios;
        loop {
            self.steps += 1;
            if self.steps > STEPS || at >= b.len().max(0x1_0000) * 4 {
                return Err("an init script does not end".into());
            }
            let op = b.u8(at);
            let (b8, b16, b32) = (|o: usize| b.u8(at + o), |o: usize| b.u16(at + o), |o: usize| b.u32(at + o));
            let mut len;
            match op {
                // A register from a list, chosen by a VGA register.
                0x32 => {
                    let (port, idx, mask, by, count) = (b16(1), b8(3), b8(4), b8(5), b8(6));
                    len = 11 + count as usize * 4;
                    let pick = (self.indexed(port, idx) & mask).checked_shr(by as u32).unwrap_or(0);
                    if self.on() && pick < count {
                        self.wr(b32(7), b32(11 + pick as usize * 4));
                    }
                }
                0x33 => {
                    let mut end = at + 2;
                    for _ in 0..b8(1).max(1) {
                        end = self.script(at + 2, depth + 1, true)?;
                    }
                    len = end - at;
                }
                0x36 => {
                    if repeating {
                        return Ok(at + 1);
                    }
                    len = 1;
                }
                // Clock generators: the driver sets the display's itself, and
                // nothing else may change here.
                0x34 => len = 12 + b8(7) as usize * 2,
                0x4a => len = 11 + b8(6) as usize * 4,
                0x4b => len = 9,
                0x59 | 0x79 => len = 7,
                0x37 => {
                    let (port, idx) = (b16(7), b8(9));
                    let v = shift(self.rd(b32(1)), b8(5)) as u8 & b8(6);
                    let old = self.indexed(port, idx) & b8(10);
                    self.set_indexed(port, idx, old | v);
                    len = 11;
                }
                0x38 => {
                    self.state ^= 2;
                    len = 1;
                }
                0x39 => {
                    if !self.io_flag(b8(1)) {
                        self.stop();
                    }
                    len = 2;
                }
                0x3a => {
                    len = 3;
                    self.generic_condition(b8(1), b8(2), &mut len);
                }
                0x3b | 0x3c => {
                    let bit = 1u8.checked_shl(self.t.or as u32).unwrap_or(0);
                    let v = self.indexed(0x3d4, b8(1));
                    self.set_indexed(0x3d4, b8(1), if op == 0x3b { v & !bit } else { v | bit });
                    len = 2;
                }
                0x47 => {
                    self.change(b32(1), !b32(5), 0);
                    len = 9;
                }
                0x48 => {
                    self.change(b32(1), !0, b32(5));
                    len = 9;
                }
                0x49 => {
                    let count = b8(17) as usize;
                    for i in 0..count {
                        self.wr(b32(5), b8(19 + i * 2) as u32);
                        self.change(b32(1), b32(9), b32(13) | b8(18 + i * 2) as u32);
                    }
                    len = 18 + count * 2;
                }
                0x4c => {
                    let (bus, address, count) = (b8(1), b8(2) >> 1, b8(3) as usize);
                    for i in 0..count {
                        let (reg, mask, data) = (b8(4 + i * 3), b8(5 + i * 3), b8(6 + i * 3));
                        if let Some(v) = self.i2c_byte(bus, address, reg) {
                            self.i2c(bus, address, &[reg, v & mask | data], &mut []);
                        }
                    }
                    len = 4 + count * 3;
                }
                0x4d => {
                    let count = b8(3) as usize;
                    for i in 0..count {
                        self.i2c(b8(1), b8(2) >> 1, &[b8(4 + i * 2), b8(5 + i * 2)], &mut []);
                    }
                    len = 4 + count * 2;
                }
                0x4e => {
                    let count = b8(3) as usize;
                    let mut data = [0u8; 255];
                    for (i, d) in data[..count].iter_mut().enumerate() {
                        *d = b8(4 + i);
                    }
                    self.i2c(b8(1), b8(2) >> 1, &data[..count], &mut []);
                    len = 4 + count;
                }
                0x51 => {
                    let (a0, a1, count) = (b8(1), b8(2), b8(4) as usize);
                    let saved = self.indexed(0x3d4, a0);
                    for i in 0..count {
                        self.set_indexed(0x3d4, a0, b8(3).wrapping_add(i as u8));
                        self.set_indexed(0x3d4, a1, b8(5 + i));
                    }
                    self.set_indexed(0x3d4, a0, saved);
                    len = 5 + count;
                }
                0x52 => {
                    let v = self.indexed(0x3d4, b8(1)) & b8(2);
                    self.set_indexed(0x3d4, b8(1), v | b8(3));
                    len = 4;
                }
                0x53 => {
                    self.set_indexed(0x3d4, b8(1), b8(2));
                    len = 3;
                }
                0x54 => {
                    let count = b8(1) as usize;
                    for i in 0..count {
                        self.set_indexed(0x3d4, b8(2 + i * 2), b8(3 + i * 2));
                    }
                    len = 2 + count * 2;
                }
                0x56 => {
                    if self.on() {
                        let mut met = false;
                        for _ in 0..(b8(2) as u16 * 50).min(100) {
                            met = self.condition(b8(1));
                            if met {
                                break;
                            }
                            self.r.delay_us(20_000);
                        }
                        if !met {
                            self.stop();
                        }
                    }
                    len = 3;
                }
                0x57 => {
                    if self.on() {
                        self.r.delay_us(b16(1) as u32 * 1000);
                    }
                    len = 3;
                }
                0x58 => {
                    let count = b8(5) as usize;
                    for i in 0..count {
                        self.wr(b32(1).wrapping_add(i as u32 * 4), b32(6 + i * 4));
                    }
                    len = 6 + count * 4;
                }
                0x5a => {
                    self.wr(b32(1), b.u32(b16(5) as usize));
                    len = 7;
                }
                0x5b => {
                    if self.on() {
                        self.script(b16(1) as usize, depth + 1, false)?;
                    }
                    len = 3;
                }
                0x5c => {
                    if self.on() {
                        at = b16(1) as usize;
                        continue;
                    }
                    len = 3;
                }
                0x5e => {
                    self.state |= 4;
                    let v = self.i2c_byte(b8(1), b8(2), b8(3)).unwrap_or(0);
                    if v & b8(4) != b8(5) {
                        self.stop();
                    }
                    self.state &= !4;
                    len = 6;
                }
                0x5f => {
                    let v = shift(self.rd(b32(1)), b8(5)) & b32(6) ^ b32(10);
                    self.change(b32(14), b32(18), v);
                    len = 22;
                }
                0x62 => {
                    self.set_indexed(b16(1), b8(3), b8(4));
                    len = 5;
                }
                0x69 => {
                    let (port, mask, data) = (b16(1), b8(3), b8(4));
                    if port == 0x3c3 && data == 1 {
                        return Err("an init script wants to restart the display engine".into());
                    }
                    let v = self.port(port) & mask;
                    self.set_port(port, v | data);
                    len = 5;
                }
                0x6b => {
                    let to = b.u16(self.tables.scripts + b8(1) as usize * 2) as usize;
                    if self.on() && self.tables.scripts != 0 && to != 0 {
                        self.script(to, depth + 1, false)?;
                    }
                    len = 2;
                }
                0x6d | 0x73 => {
                    let (reg, mask, value) = if op == 0x6d {
                        (0x10_0000, b8(1) as u32, b8(2) as u32)
                    } else {
                        (0x10_1000, b32(1), b32(5))
                    };
                    if self.rd(reg) & mask != value {
                        self.stop();
                    }
                    len = if op == 0x6d { 3 } else { 9 };
                }
                0x6e => {
                    self.change(b32(1), b32(5), b32(9));
                    len = 13;
                }
                0x6f => {
                    let e = self.tables.macros + b8(1) as usize * 8;
                    if self.tables.macros != 0 {
                        self.wr(b.u32(e), b.u32(e + 4));
                    }
                    len = 2;
                }
                0x71 => return Ok(at + 1),
                0x72 => {
                    self.state &= !2;
                    len = 1;
                }
                0x74 => {
                    if self.on() {
                        self.r.delay_us(b16(1) as u32);
                    }
                    len = 3;
                }
                0x75 => {
                    if !self.condition(b8(1)) {
                        self.stop();
                    }
                    len = 2;
                }
                0x76 => {
                    if !self.io_condition(b8(1)) {
                        self.stop();
                    }
                    len = 2;
                }
                0x77 => {
                    self.wr(b32(1), b16(5) as u32);
                    len = 7;
                }
                0x78 => {
                    let v = self.indexed(b16(1), b8(3)) & b8(4);
                    self.set_indexed(b16(1), b8(3), v | b8(5));
                    len = 6;
                }
                0x7a => {
                    self.wr(b32(1), b32(5) | (b32(1) == 0x200) as u32);
                    len = 9;
                }
                0x8c | 0x8d | 0x92 => len = 1,
                0xaa => len = 4,
                0x8e => {
                    if self.on() {
                        self.gpios.reset(self.r, &[]);
                    }
                    len = 1;
                }
                0x90 => {
                    self.wr(b32(5), self.rd(b32(1)));
                    len = 9;
                }
                0x91 => {
                    let count = b8(5) as usize;
                    for i in 0..count {
                        self.wr(b32(1), b32(6 + i * 4));
                    }
                    len = 6 + count * 4;
                }
                0x96 => {
                    let v = shift(self.rd(b32(1)), b8(5)) as u8 & b8(6);
                    let table = b.u16(self.tables.xlat + b8(7) as usize * 2) as usize;
                    let v = if self.tables.xlat != 0 && table != 0 { b.u8(table + v as usize) } else { 0 };
                    self.change(b32(8), b32(12), (v as u32).checked_shl(b8(16) as u32).unwrap_or(0));
                    len = 17;
                }
                0x97 => {
                    let (reg, mask) = (b32(1), b32(5));
                    let v = self.rd(reg);
                    self.wr(reg, v & mask | v.wrapping_add(b32(9)) & !mask);
                    len = 13;
                }
                0x98 | 0x99 => {
                    let (address, count) = (b32(1), b8(5) as usize);
                    let size = if op == 0x98 { 2 } else { 1 };
                    for i in 0..count {
                        let Some(aux) = self.aux() else { break };
                        let v = if op == 0x98 {
                            aux.byte(address).unwrap_or(0) & b8(6 + i * 2) | b8(7 + i * 2)
                        } else {
                            b8(6 + i)
                        };
                        aux.write(address, &[v]);
                    }
                    len = 6 + count * size;
                }
                0x9a => {
                    self.state |= 4;
                    let mut v = [0];
                    self.i2c(b8(1), b8(2) >> 1, &[b8(4), b8(3)], &mut v);
                    if v[0] & b8(5) != b8(6) {
                        self.stop();
                    }
                    self.state &= !4;
                    len = 7;
                }
                0xa9 => {
                    let count = b8(1) as usize;
                    let mut keep = [0u8; 255];
                    for (i, k) in keep[..count].iter_mut().enumerate() {
                        *k = b8(2 + i);
                    }
                    if self.on() {
                        self.gpios.reset(self.r, &keep[..count]);
                    }
                    len = 2 + count;
                }
                _ => return Err(format!("init script opcode {op:#04x} at {at:#06x} is not for a display script")),
            }
            at += len;
        }
    }

    fn generic_condition(&mut self, what: u8, size: u8, len: &mut usize) {
        let met = match what {
            0 => self.bios.connector(self.t.out.connector).is_some_and(|c| c.kind == 0x47),
            1 | 2 => match self.bios.dp(&self.t.out) {
                Some(dp) => dp.flags & what != 0,
                None => true,
            },
            5 => self.aux().and_then(|a| a.byte(0xd)).unwrap_or(0) & 1 != 0,
            7 => false,
            _ => {
                *len += size as usize;
                true
            }
        };
        if !met {
            self.stop();
        }
    }
}
