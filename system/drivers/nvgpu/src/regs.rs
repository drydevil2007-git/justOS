//! The card's registers as the display code sees them, and which generation
//! the card is.

pub trait Regs {
    fn rd(&self, reg: u32) -> u32;
    fn wr(&self, reg: u32, value: u32);
    fn rd8(&self, reg: u32) -> u8;
    fn wr8(&self, reg: u32, value: u8);
    fn delay_us(&self, us: u32);
    fn now_ms(&self) -> u64;

    /// Changes the bits of `mask`; gives the value before.
    fn mask(&self, reg: u32, mask: u32, value: u32) -> u32 {
        let was = self.rd(reg);
        self.wr(reg, was & !mask | value);
        was
    }

    /// Waits until the bits of `mask` read as `value`.
    fn wait(&self, reg: u32, mask: u32, value: u32, ms: u64) -> bool {
        let start = self.now_ms();
        loop {
            if self.rd(reg) & mask == value {
                return true;
            }
            if self.now_ms().saturating_sub(start) > ms {
                return false;
            }
            self.delay_us(10);
        }
    }
}

/// The chipset number, for example 0x164 for TU104.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip(pub u16);

impl Chip {
    pub fn maxwell2(self) -> bool {
        self.0 >= 0x120
    }
    pub fn pascal(self) -> bool {
        self.0 >= 0x130
    }
    pub fn volta(self) -> bool {
        self.0 >= 0x140
    }
    pub fn turing(self) -> bool {
        self.0 >= 0x160
    }
    pub fn ampere(self) -> bool {
        self.0 >= 0x170
    }

    /// Whether this driver can program the chip's display: from Kepler to
    /// Ampere. Later ones only take orders through NVIDIA's own firmware,
    /// and GK20A (0xea, in Tegra) and GA100 (0x170) have no display here.
    pub fn display(self) -> bool {
        matches!(self.0, 0xe0..0x180) && !matches!(self.0, 0xea | 0x170)
    }
}

/// The video memory's size in bytes.
pub fn vram_size<R: Regs>(r: &R, chip: Chip) -> u64 {
    if chip.ampere() {
        return (r.rd(0x11_83a4) as u64) << 20;
    }
    if !chip.volta() {
        return parts_size(r, chip);
    }
    let v = r.rd(0x10_0ce0);
    let size = ((v >> 4 & 0x3f) as u64) << ((v & 0xf) + 20);
    if v & 0x4000_0000 != 0 { size / 16 * 15 } else { size }
}

/// Kepler to Pascal: the memory hangs on partitions, some of which may be
/// missing or larger than others. Only the part spread evenly over all of
/// them is one plain range from 0, so only that counts.
fn parts_size<R: Regs>(r: &R, chip: Chip) -> u64 {
    let maxwell2 = chip.maxwell2();
    let groups = r.rd(0x2_2438).min(16);
    let per_group = if maxwell2 { r.rd(0x2_2458) } else { r.rd(0x2_243c) / groups.max(1) }.min(8);
    let missing = r.rd(if chip.0 >= 0x110 { 0x2_1c14 } else { 0x2_2554 });
    let size_of = |part: u32| {
        let reg = if chip.pascal() { 0x90_020c + part * 0x4000 } else { 0x11_020c + part * 0x1000 };
        if part >= 32 || missing & 1 << part != 0 { 0 } else { r.rd(reg) as u64 }
    };
    let (mut slices, mut least) = (0, u64::MAX);
    for group in 0..groups {
        let size: u64 = (0..per_group).map(|i| size_of(group * per_group + i)).sum();
        // The cache slices the group's memory is spread over.
        let own = if !maxwell2 {
            1
        } else if r.rd(0x2_1d38) & 1 << group != 0 {
            0
        } else {
            let all = (1u32 << r.rd(0x2_2450).min(31)) - 1;
            (!r.rd(0x2_1d70 + group * 4) & all).count_ones() as u64
        };
        if size != 0 && own != 0 {
            slices += own;
            least = least.min(size / own);
        }
    }
    if slices == 0 { 0 } else { (least * slices) << 20 }
}

/// Video memory through the small window in the register space; addresses
/// must be multiples of 4.
pub struct Vram<'a, R: Regs>(pub &'a R);

const WINDOW: u32 = 0x1700;
const WINDOW_AT: u32 = 0x70_0000;

impl<R: Regs> Vram<'_, R> {
    fn at(&self, address: u64) -> u32 {
        // 1 MiB windows, placed in steps of 64 KiB.
        let base = (address >> 20 << 4) as u32;
        if self.0.rd(WINDOW) != base {
            self.0.wr(WINDOW, base);
        }
        WINDOW_AT + (address as u32 & 0xf_ffff)
    }
    pub fn read(&self, address: u64) -> u32 {
        self.0.rd(self.at(address))
    }
    pub fn write(&self, address: u64, value: u32) {
        self.0.wr(self.at(address), value);
    }
    pub fn fill(&self, address: u64, bytes: u32, value: u32) {
        for i in (0..bytes).step_by(4) {
            self.write(address + i as u64, value);
        }
    }
    /// Makes the card see what was written.
    pub fn flush(&self) -> bool {
        self.0.wr(0x7_0000, 1);
        self.0.wait(0x7_0000, 2, 0, 2000)
    }
}

/// Reads the video BIOS: from the copy the firmware left in video memory,
/// else from the ROM chip.
pub fn read_vbios<R: Regs>(r: &R, chip: Chip) -> Option<crate::vbios::Bios> {
    use crate::vbios::{Bios, read_images};
    let off = if chip.ampere() {
        0x82_0c04
    } else if chip.0 >= 0x110 {
        0x2_1c04
    } else {
        0x2_2500
    };
    if r.rd(off) & 1 != 0 {
        return None;
    }
    let copy = r.rd(if chip.volta() { 0x62_5f04 } else { 0x61_9f04 });
    if copy & 0xb == 9 {
        let mut at = ((copy & 0xffff_ff00) as u64) << 8;
        let saved = r.rd(WINDOW);
        if at == 0 {
            at = ((saved as u64) << 16) + 0xf_0000;
        }
        r.wr(WINDOW, (at >> 16) as u32);
        let data = read_images(|i| r.rd(WINDOW_AT + i));
        r.wr(WINDOW, saved);
        if let Some(bios) = Bios::new(data) {
            return Some(bios);
        }
    }
    // The ROM chip, with the PCI shadow out of the way.
    let shadow = r.mask(0x8_8050, 1, 0);
    let rom = |a: u32| r.rd(0x30_0000 + (a & 0xf_fffc));
    let start = rom_start(&rom);
    let data = read_images(|i| rom(start + i));
    r.wr(0x8_8050, shadow);
    Bios::new(data)
}

/// Newer ROM chips begin with a header of their own ("NVGI").
fn rom_start(rom: &impl Fn(u32) -> u32) -> u32 {
    if rom(0) != 0x4947_564e {
        return 0;
    }
    let fixed = rom(4);
    match fixed >> 8 & 0xff {
        1 | 2 => rom((fixed >> 16 & 0x7fff) + 4),
        3 => {
            let directory = rom(rom(8) & 0xf_ffff) + 4096;
            if rom(directory) == 0x4452_4652 { rom(directory + 8) } else { 0 }
        }
        _ => 0,
    }
}

/// Where BAR1, the processor's window on video memory, is told how to look:
/// with the top bit set through the GPU's page tables, else straight.
pub fn window_mode(chip: Chip) -> u32 {
    if chip.turing() { 0xb8_0f40 } else { 0x1704 }
}
pub const WINDOW_VIRTUAL: u32 = 1 << 31;

/// The start of the display engine's own memory (its size is 1 MiB at
/// most), as the firmware left it.
pub fn engine_memory<R: Regs>(r: &R, chip: Chip) -> (u64, u64) {
    let at = if chip.volta() { (r.rd(0x61_0014) as u64) << 16 } else { ((r.rd(0x61_0010) & !0xff) as u64) << 8 };
    (at, 1 << 20)
}

/// Picks video memory for the display engine and the picture: the largest
/// part under `end` that `busy` (start and size) leaves free. Gives the
/// engine's place, the picture's and the picture's size.
pub fn place(end: u64, engine: u64, busy: &[(u64, u64)]) -> Option<(u64, u64, u64)> {
    const MIB: u64 = 1 << 20;
    // The first and the last megabytes hold things of the firmware's.
    let (start, end) = (16 * MIB, end.checked_sub(16 * MIB)?);
    let starts = busy.iter().map(|b| b.0 + b.1).chain([start]);
    let (at, room) = starts
        .map(|s| s.max(start).next_multiple_of(MIB))
        .filter(|&s| !busy.iter().any(|b| s >= b.0 && s < b.0 + b.1))
        .map(|s| (s, busy.iter().map(|b| b.0).filter(|&b| b > s).fold(end, u64::min).saturating_sub(s)))
        .max_by_key(|g| g.1)?;
    let picture = at + engine.next_multiple_of(MIB);
    // Four 4K monitors side by side fit in this.
    let room = (at + room).checked_sub(picture)?.min(256 * MIB) & !0xffff;
    (room >= 16 * MIB).then_some((at, picture, room))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places() {
        const M: u64 = 1 << 20;
        assert_eq!(place(256 * M, 0x3_0000, &[]), Some((16 * M, 17 * M, 223 * M)));
        // Around the firmware's picture, in the larger half.
        assert_eq!(place(256 * M, 0x3_0000, &[(0, 32 * M)]), Some((32 * M, 33 * M, 207 * M)));
        assert_eq!(place(256 * M, 0x3_0000, &[(200 * M, 8 * M), (0, 0)]), Some((16 * M, 17 * M, 183 * M)));
        assert_eq!(place(8192 * M, 0x3_0000, &[(20 * M, 8 * M), (24 * M, 8 * M)]), Some((32 * M, 33 * M, 256 * M)));
        assert_eq!(place(48 * M, 0x3_0000, &[(20 * M, 8 * M)]), None);
        assert_eq!(place(M, 0, &[]), None);
    }
}
