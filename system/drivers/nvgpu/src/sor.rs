//! A serial output resource ("SOR"): the block that turns a head's pixels
//! into HDMI, DVI or DisplayPort. From nouveau's
//! `nvkm/engine/disp/{gf119,gk104,gm107,gm200,gv100,tu102,ga102}.c` (MIT
//! licensed).

use crate::regs::{Chip, Regs};
use crate::vbios::{Drive, Output};

/// How a SOR sends, as the display engine numbers it.
pub const TMDS_A: u8 = 1;
pub const TMDS_B: u8 = 2;
pub const TMDS_DUAL: u8 = 5;
pub const DP_A: u8 = 8;
pub const DP_B: u8 = 9;

/// The links a protocol uses: 1 A, 2 B, 3 both.
pub fn link_of(proto: u8) -> u8 {
    match proto {
        TMDS_B | DP_B => 2,
        TMDS_DUAL => 3,
        _ => 1,
    }
}

pub struct Sor<'a, R: Regs> {
    pub r: &'a R,
    pub chip: Chip,
    pub id: u8,
    pub link: u8,
}

impl<R: Regs> Sor<'_, R> {
    fn at(&self) -> u32 {
        self.id as u32 * 0x800
    }
    fn link_at(&self) -> u32 {
        self.at() + if self.link == 2 { 0x80 } else { 0 }
    }

    /// Powers the SOR up; it stays so.
    pub fn power(&self) -> bool {
        let r = self.r;
        r.wait(0x61_c004 + self.at(), 0x8000_0000, 0, 2000)
            && {
                r.mask(0x61_c004 + self.at(), 0x8000_0001, 0x8000_0001);
                r.wait(0x61_c004 + self.at(), 0x8000_0000, 0, 2000)
            }
            && r.wait(0x61_c030 + self.at(), 0x1000_0000, 0, 2000)
    }

    /// The clock divider; `tmds` for HDMI and DVI.
    pub fn clock(&self, tmds: bool, high_speed: bool) {
        let r = self.r;
        let high_speed = tmds && high_speed;
        if self.chip.0 >= 0x172 {
            r.wr(0xec08 + self.id as u32 * 0x10, 0);
            r.wr(0xec04 + self.id as u32 * 0x10, high_speed as u32);
            return;
        }
        if tmds {
            r.mask(0x61_2300 + self.at(), 0x7c_0000, if high_speed { 0x14 } else { 0x0a } << 18);
        }
        let dual = self.link == 3;
        r.mask(0x61_2300 + self.at(), 0x707, ((dual || high_speed) as u32) << 8 | dual as u32);
    }

    /// The link rate (in 270 MB/s units) and lanes; `streams`: for several
    /// pictures.
    pub fn dp_links(&self, bw: u8, lanes: u8, enhanced: bool, streams: bool) -> bool {
        let r = self.r;
        let mut control = ((1u32 << lanes) - 1) << 16;
        if enhanced {
            control |= 0x4000;
        }
        if streams {
            control |= 0x4000_0000;
        }
        if self.chip.turing() {
            let clock = if self.chip.0 >= 0x172 {
                match bw {
                    0x06 => 0,
                    0x0a => 0x4_0000,
                    0x14 => 0x8_0000,
                    0x1e => 0xc_0000,
                    0x08 => 0x10_0000,
                    0x09 => 0x14_0000,
                    0x0c => 0x18_0000,
                    0x10 => 0x1c_0000,
                    _ => return false,
                }
            } else {
                (bw as u32) << 18
            };
            r.mask(0x61_2300 + self.at(), 0x7c_0000, clock);
            r.delay_us(40_000);
            r.mask(0x61_2300 + self.at(), 0x3_0000, 0x1_0000);
            r.mask(0x61_c10c + self.link_at(), 3, 1);
        } else {
            r.mask(0x61_2300 + self.at(), 0x7c_0000, (bw as u32) << 18);
        }
        r.mask(0x61_c10c + self.link_at(), 0x401f_4000, control);
        true
    }

    /// Where a lane sits in the registers; Kepler has them in disorder.
    fn lane(&self, lane: u8) -> u32 {
        if self.chip.0 < 0x110 { [2, 1, 0, 3][lane as usize & 3] } else { lane as u32 }
    }

    /// Powers `lanes` lanes, or none.
    pub fn dp_power(&self, lanes: u8) -> bool {
        let r = self.r;
        r.mask(0x61_c130 + self.link_at(), 0xf, (0..lanes).fold(0, |m, i| m | 1 << self.lane(i)));
        r.mask(0x61_c034 + self.at(), 0x8000_0000, 0x8000_0000);
        r.wait(0x61_c034 + self.at(), 0x8000_0000, 0, 2000)
    }

    pub fn dp_pattern(&self, pattern: u8) {
        let v = match pattern {
            0 => 0x1010_1010,
            1 => 0x0101_0101,
            2 => 0x0202_0202,
            3 => 0x0303_0303,
            _ => 0x1b1b_1b1b,
        };
        // Kepler has one register for both links.
        let reg = if self.link & 1 != 0 || self.chip.0 < 0x110 { 0x61_c110 } else { 0x61_c12c };
        self.r.mask(reg + self.at(), 0x1f1f_1f1f, v);
    }

    pub fn dp_drive(&self, lane: u8, d: &Drive) {
        let (r, at, by) = (self.r, self.link_at(), self.lane(lane) * 8);
        let byte = |reg: u32, v: u8| {
            r.mask(reg + at, 0xff << by, (v as u32) << by);
        };
        byte(0x61_c118, d.dc);
        byte(0x61_c120, d.pe);
        let field = if self.chip.maxwell2() { 0xf00 } else { 0xff00 };
        let pull = (d.tx as u32) << 8 & field;
        if lane == 0 || r.rd(0x61_c130 + at) & field < pull {
            r.mask(0x61_c130 + at, field, pull);
        }
        byte(0x61_c13c, d.pc);
    }

    /// HDMI 2.0: scrambling and the four times slower clock.
    pub fn scdc(&self, high_speed: bool, scramble: bool) {
        if !self.chip.maxwell2() {
            return;
        }
        self.r.mask(0x61_c5bc + self.at(), 3, (high_speed as u32) << 1 | scramble as u32);
    }
}

/// The time slots of a head's picture on a link with several, from `start`,
/// and its data in units of the hub's: as they are, and as whole slots.
pub fn dp_slots<R: Regs>(r: &R, chip: Chip, head: u8, start: u32, count: u32, pbn: u32, whole: u32) {
    let at = head as u32 * 0x800;
    let (slots, data) = if chip.turing() { (0x61_6578, 0x61_657c) } else { (0x61_6588, 0x61_658c) };
    if chip.turing() {
        r.wr(data + at, whole << 16 | pbn);
    }
    r.mask(slots + at, 0x3f3f, count << 8 | start);
    if !chip.turing() {
        r.wr(data + at, whole << 16 | pbn);
    }
}

/// Connects an output's pads to a SOR, or to none. Before the second
/// Maxwell they are wired to one for good.
pub fn route<R: Regs>(r: &R, chip: Chip, out: &Output, sor: Option<(u8, u8)>) {
    if !chip.maxwell2() {
        return;
    }
    let pads = out.or.trailing_zeros() * 0x100;
    let mut v = sor.map_or(0, |(id, link)| ((link == 2) as u32) << 4 | (id as u32 + 1));
    for half in 0..2 {
        if out.link & 1 << half != 0 {
            r.mask(0x61_2308 + pads + half * 0x80, 0x1f, v);
            if sor.is_some() {
                v += 0x10;
            }
        }
    }
}

/// The SOR an output's pads are connected to, and its link.
pub fn routed<R: Regs>(r: &R, chip: Chip, out: &Output) -> Option<(u8, u8)> {
    let half = out.link.trailing_zeros().min(1);
    if !chip.maxwell2() {
        return Some((out.or.trailing_zeros() as u8, half as u8 + 1));
    }
    let v = r.rd(0x61_2308 + out.or.trailing_zeros() * 0x100 + half * 0x80);
    let id = (v & 0xf) as u8;
    (id != 0).then(|| (id - 1, if v & 0x10 != 0 { 2 } else { 1 }))
}

/// A head's HDMI packets and its HDMI control.
fn hdmi_regs(chip: Chip, head: u8) -> (u32, u32) {
    let (frames, control) = if chip.volta() { (0x6f_0000, 0x61_65c0) } else { (0x69_0000, 0x61_6798) };
    (frames + head as u32 * 0x400, control + head as u32 * 0x800)
}

/// Stops the HDMI extras of a head.
pub fn hdmi_off<R: Regs>(r: &R, chip: Chip, head: u8) {
    let (frames, control) = hdmi_regs(chip, head);
    r.mask(control, 0x4000_0000, 0);
    for reg in [0x100, 0xc0, 0] {
        r.mask(frames + reg, 1, 0);
    }
}

/// The picture's description for the monitor (an "AVI infoframe"): plain
/// RGB, the full range named if the monitor lets itself be told.
fn picture_frame(selectable_range: bool) -> [u8; 14] {
    let mut b = [0u8; 14];
    b[1] = 0x10;
    b[2] = 8;
    b[3] = if selectable_range { 2 << 2 } else { 0 };
    let head = 0x82u8 + 2 + 13;
    b[0] = b.iter().fold(head, |s, v| s.wrapping_add(*v)).wrapping_neg();
    b
}

/// Makes a head's output HDMI and not only DVI.
pub fn hdmi_on<R: Regs>(r: &R, chip: Chip, head: u8, t: &crate::monitor::Timing, selectable_range: bool) {
    let (frames, control) = hdmi_regs(chip, head);
    let f = picture_frame(selectable_range);
    let word = |i: usize| u32::from_le_bytes([0, 1, 2, 3].map(|n| f.get(i + n).copied().unwrap_or(0)));
    r.mask(frames, 1, 0);
    r.wr(frames + 0x8, 0x82 | 2 << 8 | 13 << 16);
    r.wr(frames + 0xc, word(0));
    r.wr(frames + 0x10, word(4) & 0xff_ffff);
    r.wr(frames + 0x14, word(7));
    r.wr(frames + 0x18, word(11) & 0xff_ffff);
    r.mask(frames, 1, 1);
    r.mask(frames + 0x100, 0x1_0001, 0);
    // The "general control" packet, and audio's clock made by the hardware.
    r.mask(frames + 0xc0, 1, 0);
    r.wr(frames + 0xcc, 0x10);
    r.mask(frames + 0xc0, 1, 1);
    r.wr(frames + 0x80, 0x8200_0000);
    let packets = (t.h[3] - t.h[0]).saturating_sub(56 + 18) / 32;
    r.mask(control, 0x401f_007f, 0x4000_0000 | packets.min(31) << 16 | 56);
}

// ----------------------------------------------------------------------------
// Sound through the monitor

/// Lets the card's sound function appear on the PCI bus, where some
/// firmware leaves it hidden; the kernel finds it at its next scan.
pub fn show_sound_card<R: Regs>(r: &R) {
    if r.rd(0x8_8488) & 1 << 25 == 0 {
        r.mask(0x8_8488, 0, 1 << 25);
    }
}

/// The output resources that carry sound: all of them on the older chips.
pub fn with_sound<R: Regs>(r: &R, chip: Chip) -> u8 {
    if !chip.maxwell2() {
        return 0xff;
    }
    let mut fuses = r.rd(0x8_a15c);
    if !chip.turing() && fuses & 0x4000_0000 == 0 {
        fuses = match chip {
            c if c.volta() => r.rd(0x11_8fb0) >> 8,
            c if c.pascal() => r.rd(0x10_ebb0) >> 8,
            _ => r.rd(0x10_1034),
        };
    }
    fuses as u8
}

/// The sound function's view of one output resource fed by one head.
fn sound_regs(head: u8, sor: u8) -> u32 {
    0x10_ec00 + sor as u32 * 0x30 + head as u32 * 4
}

/// Sound in a head's DisplayPort stream.
fn dp_sound<R: Regs>(r: &R, chip: Chip, head: u8, on: bool) {
    let reg = if chip.volta() { 0x61_6560 } else { 0x61_6618 } + head as u32 * 0x800;
    r.mask(reg, 0x8000_000d, 0x8000_0000 | on as u32);
    r.wait(reg, 0x8000_0000, 0, 2000);
}

/// Tells the sound function that a monitor with this description ("ELD")
/// is there.
pub fn sound_on<R: Regs>(r: &R, chip: Chip, head: u8, sor: u8, dp: bool, eld: &[u8]) {
    if dp {
        dp_sound(r, chip, head, true);
    }
    let at = sound_regs(head, sor);
    let device = if chip.volta() { 0x61_6528 } else { 0x61_6548 } + head as u32 * 0x800;
    r.mask(device, 0x70, (head as u32) << 4);
    r.mask(at + 0x10, 0x8000_0001, 0x8000_0001);
    for i in 0..0x60 {
        r.wr(at, (i as u32) << 8 | eld.get(i).copied().unwrap_or(0) as u32);
    }
    r.mask(at + 0x10, 0x8000_0002, 0x8000_0002);
}

/// The monitor is gone, for the sound function.
pub fn sound_off<R: Regs>(r: &R, chip: Chip, head: u8, sor: u8, dp: bool) {
    r.mask(sound_regs(head, sor) + 0x10, 0x8000_0003, 0x8000_0000);
    if dp {
        dp_sound(r, chip, head, false);
    }
}
