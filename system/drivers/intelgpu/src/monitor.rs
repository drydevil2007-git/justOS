//! What is plugged in: the monitor's EDID (which timings it takes) and the
//! firmware's video BIOS table (which connectors the board has).
//!
//! EDID: VESA E-EDID 1.4 and CTA-861. Video BIOS table: the layouts of the
//! Linux i915 driver's intel_vbt_defs.h (MIT licensed).

use alloc::vec::Vec;

/// A display timing. Horizontal and vertical: active, sync start, sync end,
/// total.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub clock_khz: u32,
    pub h: [u32; 4],
    pub v: [u32; 4],
    pub hsync_positive: bool,
    pub vsync_positive: bool,
}

impl Timing {
    pub fn width(&self) -> u32 {
        self.h[0]
    }
    pub fn height(&self) -> u32 {
        self.v[0]
    }
    /// Frames a second, rounded.
    pub fn refresh(&self) -> u32 {
        let total = self.h[3] as u64 * self.v[3] as u64;
        if total == 0 {
            return 0;
        }
        ((self.clock_khz as u64 * 1000 + total / 2) / total) as u32
    }
    fn valid(&self) -> bool {
        let rising = |a: &[u32; 4]| a[0] > 0 && a[0] <= a[1] && a[1] < a[2] && a[2] <= a[3] && a[0] < a[3];
        self.clock_khz >= 20_000 && rising(&self.h) && rising(&self.v) && self.h[3] <= 8192 * 2 && self.v[3] <= 8192
    }
}

const fn timing(clock_khz: u32, h: [u32; 4], v: [u32; 4], positive: bool) -> Timing {
    Timing { clock_khz, h, v, hsync_positive: positive, vsync_positive: positive }
}

/// For a monitor whose EDID cannot be read.
pub const FALLBACK: Timing = timing(65_000, [1024, 1048, 1184, 1344], [768, 771, 777, 806], false);

/// The CTA-861 timings worth trying when the preferred one is too fast for
/// the link.
const CTA: &[(u8, Timing)] = &[
    (4, timing(74_250, [1280, 1390, 1430, 1650], [720, 725, 730, 750], true)),
    (16, timing(148_500, [1920, 2008, 2052, 2200], [1080, 1084, 1089, 1125], true)),
    (31, timing(148_500, [1920, 2448, 2492, 2640], [1080, 1084, 1089, 1125], true)),
    (93, timing(297_000, [3840, 5116, 5204, 5500], [2160, 2168, 2178, 2250], true)),
    (94, timing(297_000, [3840, 4896, 4984, 5280], [2160, 2168, 2178, 2250], true)),
    (95, timing(297_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], true)),
    (96, timing(594_000, [3840, 4896, 4984, 5280], [2160, 2168, 2178, 2250], true)),
    (97, timing(594_000, [3840, 4016, 4104, 4400], [2160, 2168, 2178, 2250], true)),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Monitor {
    /// The preferred timing first, then the largest and fastest.
    pub timings: Vec<Timing>,
    /// The sink speaks HDMI, not only DVI.
    pub hdmi: bool,
    /// It lets the source say that RGB uses the full range.
    pub selectable_range: bool,
    /// The fastest TMDS clock it takes, if it says so.
    pub max_tmds_khz: u32,
    /// It descrambles (HDMI 2.0) and has the registers to turn that on.
    pub scrambling: bool,
    /// What the sound's codec is told of it (the ELD); empty when it plays no
    /// sound.
    pub eld: Vec<u8>,
}

impl Monitor {
    pub fn unknown() -> Monitor {
        Monitor { timings: alloc::vec![FALLBACK], ..Default::default() }
    }
    pub fn preferred(&self) -> Timing {
        self.timings.first().copied().unwrap_or(FALLBACK)
    }
}

fn detailed(d: &[u8]) -> Option<Timing> {
    let clock = u16::from_le_bytes([d[0], d[1]]) as u32 * 10;
    // Interlaced timings are left out.
    if clock == 0 || d[17] & 0x80 != 0 {
        return None;
    }
    let wide = |lo: u8, hi: u8, shift: u8| lo as u32 | ((hi >> shift) as u32 & 15) << 8;
    let (ha, hb) = (wide(d[2], d[4], 4), wide(d[3], d[4], 0));
    let (va, vb) = (wide(d[5], d[7], 4), wide(d[6], d[7], 0));
    let hso = d[8] as u32 | (d[11] as u32 >> 6 & 3) << 8;
    let hsw = d[9] as u32 | (d[11] as u32 >> 4 & 3) << 8;
    let vso = d[10] as u32 >> 4 | (d[11] as u32 >> 2 & 3) << 4;
    let vsw = d[10] as u32 & 15 | (d[11] as u32 & 3) << 4;
    let digital = d[17] & 0x18 == 0x18;
    let t = Timing {
        clock_khz: clock,
        h: [ha, ha + hso, ha + hso + hsw, ha + hb],
        v: [va, va + vso, va + vso + vsw, va + vb],
        hsync_positive: digital && d[17] & 2 != 0,
        vsync_positive: digital && d[17] & 4 != 0,
    };
    t.valid().then_some(t)
}

/// Whether a 128-byte EDID block adds up.
pub fn block_ok(b: &[u8]) -> bool {
    b.len() == 128 && b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) == 0
}

/// Reads an EDID: the base block and the extensions that came with it.
pub fn parse_edid(e: &[u8]) -> Option<Monitor> {
    if e.len() < 128 || e[..8] != [0, 255, 255, 255, 255, 255, 255, 0] || !block_ok(&e[..128]) {
        return None;
    }
    let mut m = Monitor::default();
    let mut found: Vec<Timing> = (0..4).filter_map(|i| detailed(&e[54 + i * 18..72 + i * 18])).collect();
    let preferred = found.first().copied();
    let (mut sound, mut speakers, mut formats) = (false, 0, Vec::new());
    for b in e[128..].chunks_exact(128) {
        if b[0] != 2 || !block_ok(b) {
            continue;
        }
        let dtd = (b[2] as usize).min(127);
        sound |= b[1] >= 2 && b[3] & 0x40 != 0;
        if b[1] >= 3 {
            let mut i = 4;
            while i < dtd {
                let (tag, len) = (b[i] >> 5, b[i] as usize & 31);
                let data = &b[i + 1..(i + 1 + len).min(127)];
                match tag {
                    1 => formats.extend_from_slice(&data[..data.len() / 3 * 3]),
                    4 => speakers = data.first().copied().unwrap_or(0),
                    2 => {
                        for &svd in data {
                            // Bit 7 marks a native mode only for codes 1-64.
                            let vic = if (129..=192).contains(&svd) { svd & 127 } else { svd };
                            found.extend(CTA.iter().filter(|c| c.0 == vic).map(|c| c.1));
                        }
                    }
                    3 if data.starts_with(&[0x03, 0x0C, 0x00]) => {
                        m.hdmi = true;
                        if let Some(&n) = data.get(6) {
                            m.max_tmds_khz = m.max_tmds_khz.max(n as u32 * 5000);
                        }
                        // Bit 5 of byte 7: 4K timings; their codes follow
                        // the latency fields. All such sinks take the 30 Hz.
                        if data.get(7).is_some_and(|f| f & 0x20 != 0) {
                            found.push(CTA[5].1);
                        }
                    }
                    3 if data.starts_with(&[0xD8, 0x5D, 0xC4]) => {
                        if let Some(&n) = data.get(4) {
                            m.max_tmds_khz = m.max_tmds_khz.max(n as u32 * 5000);
                        }
                        m.scrambling = data.get(5).is_some_and(|f| f & 0x80 != 0) && m.max_tmds_khz > 340_000;
                    }
                    7 if data.first() == Some(&0) => m.selectable_range = data.get(1).is_some_and(|f| f & 0x40 != 0),
                    _ => {}
                }
                i += 1 + len;
            }
        }
        if dtd >= 4 {
            let mut i = dtd;
            while i + 18 <= 127 {
                found.extend(detailed(&b[i..i + 18]));
                i += 18;
            }
        }
    }
    found.sort_by_key(|t| core::cmp::Reverse((Some(*t) == preferred, t.width() * t.height(), t.clock_khz)));
    found.dedup();
    found.push(FALLBACK);
    m.timings = found;
    if sound {
        m.eld = eld(e, speakers, &formats);
    }
    Some(m)
}

/// The digest of an EDID that the sound's codec keeps (HD Audio 1.0a,
/// 7.3.3.34.1).
fn eld(e: &[u8], speakers: u8, formats: &[u8]) -> Vec<u8> {
    let name = (0..4).map(|i| &e[54 + i * 18..72 + i * 18]).find(|d| d[..4] == [0, 0, 0, 0xFC]).map_or(&[][..], |d| &d[5..18]);
    let name = name.split(|&c| c == b'\n').next().unwrap_or(&[]);
    let formats = &formats[..formats.len().min(45)];
    let mut out = alloc::vec![0u8; 20];
    out[0] = 2 << 3;
    out[4] = 3 << 5 | name.len() as u8;
    out[5] = (formats.len() as u8 / 3) << 4;
    out[7] = speakers;
    out[16..20].copy_from_slice(&e[8..12]);
    out.extend_from_slice(name);
    out.extend_from_slice(formats);
    out.resize(out.len().next_multiple_of(4), 0);
    out[2] = (out.len() as u8 - 4) / 4;
    out
}

// ----------------------------------------------------------------------------
// The firmware's table of connectors

/// A connector in the video BIOS table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Child {
    /// The port's letter, A = 0.
    pub letter: u8,
    pub dp: bool,
    pub hdmi: bool,
    pub internal: bool,
    /// The pin number as the table writes it (0: not said).
    pub ddc_pin: u8,
    /// The AUX channel's letter, A = 0.
    pub aux: Option<u8>,
    pub lane_reversal: bool,
}

/// The ACPI OpRegion is this long; the table may be inside it.
pub const OPREGION_SIZE: usize = 8192;
const OPREGION_VBT: usize = 0x400;

/// Where the table is: inside the OpRegion, or (physical address, length)
/// of a separate one.
pub enum VbtPlace {
    Inside,
    Apart(u64, usize),
}

/// Reads the OpRegion's header. `base` is its physical address.
pub fn vbt_place(op: &[u8], base: u64) -> Option<VbtPlace> {
    if op.len() < OPREGION_SIZE || !op.starts_with(b"IntelGraphicsMem") {
        return None;
    }
    let (minor, major) = (op[22], op[23]);
    let le32 = |o: usize| u32::from_le_bytes([op[o], op[o + 1], op[o + 2], op[o + 3]]);
    // Mailbox 3 (ASLE) has the separate table's address from 2.0 on.
    let rvda = le32(0x3BA) as u64 | (le32(0x3BE) as u64) << 32;
    let rvds = le32(0x3C2) as usize;
    if major >= 2 && le32(0x58) & 4 != 0 && rvda != 0 && rvds != 0 && rvds <= 64 << 10 {
        // Relative to the OpRegion from 2.1 on.
        let relative = major > 2 || minor >= 1;
        return Some(VbtPlace::Apart(if relative { base.checked_add(rvda)? } else { rvda }, rvds));
    }
    Some(VbtPlace::Inside)
}

pub fn vbt_inside(op: &[u8]) -> &[u8] {
    op.get(OPREGION_VBT..0x1C00).unwrap_or(&[])
}

fn le16(b: &[u8], o: usize) -> Option<usize> {
    Some(u16::from_le_bytes([*b.get(o)?, *b.get(o + 1)?]) as usize)
}

/// The digital connectors a video BIOS table lists.
pub fn parse_vbt(vbt: &[u8]) -> Vec<Child> {
    general_definitions(vbt).unwrap_or_default()
}

fn general_definitions(vbt: &[u8]) -> Option<Vec<Child>> {
    if !vbt.starts_with(b"$VBT") {
        return None;
    }
    let bdb = vbt.get(le16(vbt, 28)? | le16(vbt, 30)? << 16..)?;
    if !bdb.starts_with(b"BIOS_DATA_BLOCK") {
        return None;
    }
    let end = le16(bdb, 20)?;
    let mut i = le16(bdb, 18)?;
    // Blocks: a one-byte number, a two-byte length, the data.
    let block = loop {
        if i + 3 > end {
            return None;
        }
        let (id, len) = (*bdb.get(i)?, le16(bdb, i + 1)?);
        if id == 2 {
            break bdb.get(i + 3..i + 3 + len)?;
        }
        i += 3 + len;
    };
    let size = *block.get(4)? as usize;
    if size < 26 {
        return None;
    }
    let mut out: Vec<Child> = Vec::new();
    for c in block[5..].chunks_exact(size) {
        let kind = le16(c, 2)?;
        // Digital, and not a DSI panel.
        if kind == 0 || kind & 1 << 10 != 0 || kind & (1 << 4 | 1 << 2) == 0 {
            continue;
        }
        let letter = match c[16] {
            n @ 0..=3 => n,
            7..=9 => c[16] - 6,
            10 => 0,
            11 | 12 => 4,
            13 | 14 => 5,
            15 | 16 => 6,
            17 | 18 => 7,
            19 | 20 => 8,
            _ => continue,
        };
        let aux = match c[25] {
            0x40 => Some(0),
            n @ (0x10 | 0x20 | 0x30) => Some(n >> 4),
            n @ (0x50 | 0x60 | 0x70 | 0x80 | 0x90) => Some((n >> 4) - 1),
            _ => None,
        };
        let child = Child {
            letter,
            dp: kind & 1 << 2 != 0,
            hdmi: kind & 1 << 4 != 0 && kind & 1 << 11 == 0,
            internal: kind & 1 << 12 != 0,
            ddc_pin: c[19],
            aux,
            lane_reversal: c[23] & 2 != 0,
        };
        // A port may be listed twice, once for each protocol.
        match out.iter_mut().find(|o| o.letter == letter) {
            Some(o) => {
                o.dp |= child.dp;
                o.hdmi |= child.hdmi;
                o.internal |= child.internal;
                o.aux = o.aux.or(aux);
                o.ddc_pin = if o.ddc_pin == 0 { child.ddc_pin } else { o.ddc_pin };
                o.lane_reversal |= child.lane_reversal;
            }
            None => out.push(child),
        }
    }
    Some(out)
}
