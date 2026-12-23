//! HID report descriptors: which fields an input device's reports carry,
//! where they sit and what they mean.
//!
//! [`parse`] gives the input reports, and [`decode`] reads what the justOS
//! input layer uses from them: keys (keyboard page), pointer axes (X, Y,
//! wheel), buttons. [`parse_all`] gives the feature reports too, with the
//! collections every field sits in: what a touchpad's driver needs to find
//! its fingers and to switch it from mouse to touchpad mode.

use alloc::vec::Vec;

pub const PAGE_DESKTOP: u16 = 0x01;
pub const PAGE_KEYBOARD: u16 = 0x07;
pub const PAGE_BUTTON: u16 = 0x09;
pub const PAGE_CONSUMER: u16 = 0x0C;
pub const PAGE_DIGITIZER: u16 = 0x0D;
/// The consumer page's horizontal wheel ("AC Pan").
pub const USAGE_AC_PAN: u16 = 0x238;

/// Digitizer usages (page 0x0D).
pub const USAGE_TOUCH_SCREEN: u16 = 0x04;
pub const USAGE_TOUCH_PAD: u16 = 0x05;
pub const USAGE_CONFIGURATION: u16 = 0x0E;
pub const USAGE_FINGER: u16 = 0x22;
pub const USAGE_TIP_SWITCH: u16 = 0x42;
/// A pen's side button.
pub const USAGE_BARREL_SWITCH: u16 = 0x44;
pub const USAGE_CONFIDENCE: u16 = 0x47;
pub const USAGE_CONTACT_ID: u16 = 0x51;
pub const USAGE_INPUT_MODE: u16 = 0x52;
pub const USAGE_CONTACT_COUNT: u16 = 0x54;
pub const USAGE_CONTACT_MAX: u16 = 0x55;
pub const USAGE_SCAN_TIME: u16 = 0x56;
pub const USAGE_SURFACE_SWITCH: u16 = 0x57;
pub const USAGE_BUTTON_SWITCH: u16 = 0x58;

/// Desktop usages of application collections.
pub const USAGE_MOUSE: u16 = 0x02;
pub const USAGE_KEYBOARD: u16 = 0x06;

/// What kind of report a field belongs to.
pub const INPUT: u8 = 0;
pub const OUTPUT: u8 = 1;
pub const FEATURE: u8 = 2;

pub const USAGE_X: u16 = 0x30;
pub const USAGE_Y: u16 = 0x31;
pub const USAGE_WHEEL: u16 = 0x38;

/// One `Input` main item: `count` values of `size` bits each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Field {
    /// 0 when the device uses no report ids.
    pub report_id: u8,
    /// Bit offset in the report (after the id byte, if any).
    pub offset: u32,
    pub size: u8,
    pub count: u16,
    pub page: u16,
    /// Explicit usages (low 16 bits; a page in the high bits overrides
    /// `page`), or empty with `usage_min..=usage_max`.
    pub usages: Vec<u32>,
    pub usage_min: u32,
    pub usage_max: u32,
    pub logical_min: i32,
    pub logical_max: i32,
    /// Variable (one usage per value) rather than array (values are
    /// indices into the usages).
    pub variable: bool,
    pub relative: bool,
    pub constant: bool,
    /// [`INPUT`], [`OUTPUT`] or [`FEATURE`].
    pub kind: u8,
    /// The application collection the field is in: page << 16 | usage
    /// (0x000D_0005 for a touchpad, 0x0001_0002 for a mouse).
    pub app: u32,
    /// The innermost collection the field is in, numbered in the order
    /// the collections begin (0: none): the fields of one finger share it.
    pub collection: u16,
    /// Physical range and unit (a touchpad's size), when the device
    /// gives them: the unit as HID codes it (0x11 centimetres, 0x13
    /// inches), the exponent of ten from -8 to 7.
    pub physical_min: i32,
    pub physical_max: i32,
    pub unit: u32,
    pub unit_exponent: i8,
}

impl Field {
    /// The (page, usage) of the `i`-th value of a variable field, or of the
    /// array index `i` of an array field.
    pub fn usage(&self, i: u32) -> (u16, u16) {
        let raw = if !self.usages.is_empty() {
            *self.usages.get(i as usize).or(self.usages.last()).unwrap()
        } else {
            self.usage_min.saturating_add(i).min(self.usage_max.max(self.usage_min))
        };
        let page = if raw > 0xFFFF { (raw >> 16) as u16 } else { self.page };
        (page, raw as u16)
    }

    /// Reads value `i` from a report (without the id byte). Signed when
    /// the logical minimum is negative.
    pub fn value(&self, report: &[u8], i: u32) -> Option<i32> {
        let bit = self.offset + i * self.size as u32;
        let raw = bits(report, bit, self.size as u32)?;
        if self.logical_min < 0 && self.size < 32 && raw & (1 << (self.size - 1)) != 0 {
            Some((raw | !((1u32 << self.size) - 1)) as i32)
        } else {
            Some(raw as i32)
        }
    }
}

impl Field {
    /// Writes value `i` into a report (without the id byte), for output and
    /// feature reports. False if the report is too short.
    pub fn set_value(&self, report: &mut [u8], i: u32, value: i32) -> bool {
        let start = self.offset + i * self.size as u32;
        let len = self.size as u32;
        if len == 0 || len > 32 || (start + len).div_ceil(8) as usize > report.len() {
            return false;
        }
        for b in 0..len {
            let bit = start + b;
            let byte = &mut report[(bit / 8) as usize];
            if (value as u32 >> b) & 1 != 0 {
                *byte |= 1 << (bit % 8);
            } else {
                *byte &= !(1 << (bit % 8));
            }
        }
        true
    }

    /// Whether value `i` of the field is (page, usage).
    pub fn is(&self, page: u16, usage: u16) -> bool {
        self.variable && self.usage(0) == (page, usage)
    }
}

/// The length in bytes of report `id` of `kind` (without the id byte).
pub fn report_len(fields: &[Field], kind: u8, id: u8) -> usize {
    fields
        .iter()
        .filter(|f| f.kind == kind && f.report_id == id)
        .map(|f| (f.offset + f.size as u32 * f.count as u32).div_ceil(8) as usize)
        .max()
        .unwrap_or(0)
}

fn bits(data: &[u8], start: u32, len: u32) -> Option<u32> {
    if len == 0 || len > 32 || (start + len).div_ceil(8) as usize > data.len() {
        return None;
    }
    let mut v: u64 = 0;
    let first = (start / 8) as usize;
    let last = ((start + len - 1) / 8) as usize;
    for (n, i) in (first..=last).enumerate() {
        v |= (data[i] as u64) << (8 * n);
    }
    v >>= start % 8;
    Some((v & ((1u64 << len) - 1)) as u32)
}

#[derive(Clone, Copy, Default)]
struct Globals {
    page: u16,
    logical_min: i32,
    logical_max: i32,
    physical_min: i32,
    physical_max: i32,
    unit: u32,
    unit_exponent: i8,
    size: u8,
    count: u16,
    report_id: u8,
}

/// The input fields of a report descriptor.
pub fn parse(desc: &[u8]) -> Vec<Field> {
    parse_kinds(desc, false)
}

/// The input, output and feature fields of a report descriptor (see
/// [`Field::kind`]); constant fields (padding) are left out of all.
pub fn parse_all(desc: &[u8]) -> Vec<Field> {
    parse_kinds(desc, true)
}

fn parse_kinds(desc: &[u8], all: bool) -> Vec<Field> {
    let mut fields = Vec::new();
    let mut g = Globals::default();
    let mut stack: Vec<Globals> = Vec::new();
    let mut usages: Vec<u32> = Vec::new();
    let (mut umin, mut umax) = (0u32, 0u32);
    // Bit offset reached in every report (kind, id).
    let mut offsets: Vec<(u8, u8, u32)> = Vec::new();
    // Open collections: (number, usage); the first is the application.
    let mut open: Vec<(u16, u32)> = Vec::new();
    let mut collections = 0u16;
    let mut i = 0;
    while i < desc.len() {
        let b = desc[i];
        if b == 0xFE {
            // Long item: size in the next byte.
            let len = desc.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + len;
            continue;
        }
        let size = match b & 3 {
            3 => 4,
            n => n as usize,
        };
        if i + 1 + size > desc.len() {
            break;
        }
        let data = &desc[i + 1..i + 1 + size];
        let unsigned = data.iter().rev().fold(0u32, |a, &x| a << 8 | x as u32);
        let signed = match size {
            1 => data[0] as i8 as i32,
            2 => i16::from_le_bytes([data[0], data[1]]) as i32,
            4 => unsigned as i32,
            _ => 0,
        };
        let kind = (b >> 2) & 3;
        let tag = b >> 4;
        match (kind, tag) {
            // Main items: Input (8), Output (9), Feature (11)
            (0, 8 | 9 | 11) => {
                let report = match tag {
                    8 => INPUT,
                    9 => OUTPUT,
                    _ => FEATURE,
                };
                let at = match offsets.iter_mut().find(|(k, id, _)| *k == report && *id == g.report_id) {
                    Some((_, _, off)) => off,
                    None => {
                        offsets.push((report, g.report_id, 0));
                        &mut offsets.last_mut().unwrap().2
                    }
                };
                let field = Field {
                    report_id: g.report_id,
                    offset: *at,
                    size: g.size,
                    count: g.count,
                    page: g.page,
                    usages: core::mem::take(&mut usages),
                    usage_min: umin,
                    usage_max: umax,
                    logical_min: g.logical_min,
                    logical_max: g.logical_max,
                    variable: unsigned & 2 != 0,
                    relative: unsigned & 4 != 0,
                    constant: unsigned & 1 != 0,
                    kind: report,
                    app: open.first().map_or(0, |c| c.1),
                    collection: open.last().map_or(0, |c| c.0),
                    physical_min: g.physical_min,
                    physical_max: g.physical_max,
                    unit: g.unit,
                    unit_exponent: g.unit_exponent,
                };
                *at += g.size as u32 * g.count as u32;
                if !field.constant && g.size > 0 && g.size <= 32 && (all || report == INPUT) {
                    fields.push(field);
                }
                umin = 0;
                umax = 0;
            }
            (0, 10) => {
                // Collection: its usage is the first local one.
                let raw = usages.first().copied().unwrap_or(umin);
                let usage = if raw > 0xFFFF { raw } else { (g.page as u32) << 16 | raw };
                collections = collections.wrapping_add(1);
                open.push((collections, usage));
                usages.clear();
                umin = 0;
                umax = 0;
            }
            (0, _) => {
                // End collection: local state ends here, too.
                if tag == 12 {
                    open.pop();
                }
                usages.clear();
                umin = 0;
                umax = 0;
            }
            // Global items
            (1, 0) => g.page = unsigned as u16,
            (1, 1) => g.logical_min = signed,
            (1, 3) => g.physical_min = signed,
            (1, 4) => g.physical_max = if signed < g.physical_min { unsigned as i32 } else { signed },
            (1, 5) => {
                // A 4-bit signed exponent.
                let e = (unsigned & 0xF) as i8;
                g.unit_exponent = if e > 7 { e - 16 } else { e };
            }
            (1, 6) => g.unit = unsigned,
            (1, 2) => {
                // A maximum that only fits unsigned (0..255 in one byte).
                g.logical_max = if signed < g.logical_min { unsigned as i32 } else { signed }
            }
            (1, 7) => g.size = unsigned.min(255) as u8,
            (1, 8) => g.report_id = unsigned as u8,
            (1, 9) => g.count = unsigned.min(4096) as u16,
            (1, 10) => stack.push(g),
            (1, 11) => g = stack.pop().unwrap_or(g),
            // Local items
            (2, 0) => usages.push(if size == 4 { unsigned } else { unsigned & 0xFFFF }),
            (2, 1) => umin = unsigned,
            (2, 2) => umax = unsigned,
            _ => {}
        }
        i += 1 + size;
    }
    fields
}

/// Whether the reports start with a report id byte.
pub fn uses_report_ids(fields: &[Field]) -> bool {
    fields.iter().any(|f| f.report_id != 0)
}

/// What one report says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Keyboard usages held down (page 7), modifiers included.
    pub keys: Vec<u8>,
    pub has_keys: bool,
    /// Relative motion.
    pub dx: i32,
    pub dy: i32,
    pub wheel: i32,
    /// The horizontal wheel (AC Pan): positive is right.
    pub hwheel: i32,
    /// Absolute position scaled to 0..=`scale`, if the device reports one.
    pub abs_x: Option<i32>,
    pub abs_y: Option<i32>,
    /// Buttons 1..=8 as bits 0..=7.
    pub buttons: u8,
    pub has_pointer: bool,
    /// A touch screen or a pen (a digitizer's tip switch): whether the
    /// first finger, or the pen, touches. It is the left button too.
    pub touch: Option<bool>,
}

/// Whether a field is a touch screen's or a pen's (not a touchpad's: its
/// fingers move the pointer, they do not place it).
fn screen(f: &Field) -> bool {
    f.app >> 16 == PAGE_DIGITIZER as u32 && matches!(f.app as u16, 0x01 | 0x02 | USAGE_TOUCH_SCREEN)
}

/// Decodes a report (with its id byte, if the device uses ids).
/// Absolute axes are scaled to `0..=scale`.
pub fn decode(fields: &[Field], report: &[u8], scale: i32) -> Report {
    let mut out = Report::default();
    let (id, data) = if uses_report_ids(fields) {
        match report.split_first() {
            Some((&id, rest)) => (id, rest),
            None => return out,
        }
    } else {
        (0, report)
    };
    for f in fields.iter().filter(|f| f.report_id == id) {
        for i in 0..f.count as u32 {
            let Some(v) = f.value(data, i) else { break };
            if f.variable {
                let (page, usage) = f.usage(i);
                match (page, usage) {
                    (PAGE_KEYBOARD, u) => {
                        out.has_keys = true;
                        if v != 0 && u > 3 && u <= 0xFF {
                            out.keys.push(u as u8);
                        }
                    }
                    (PAGE_BUTTON, u) if (1..=8).contains(&u) => {
                        out.has_pointer = true;
                        if v != 0 {
                            out.buttons |= 1 << (u - 1);
                        }
                    }
                    // A touch screen or a pen: the first finger is the
                    // pointer, its tip the left button; a pen's side button
                    // the right one.
                    (PAGE_DIGITIZER, USAGE_TIP_SWITCH) if out.touch.is_none() && screen(f) => {
                        out.has_pointer = true;
                        out.touch = Some(v != 0);
                        if v != 0 {
                            out.buttons |= 1;
                        }
                    }
                    (PAGE_DIGITIZER, USAGE_BARREL_SWITCH) if v != 0 => out.buttons |= 2,
                    // In the reports of a touch screen that sends one
                    // finger at a time, the count is in the first only: a
                    // report counting none goes on with fingers already
                    // seen, not with the pointer's.
                    (PAGE_DIGITIZER, USAGE_CONTACT_COUNT) if v == 0 && out.touch.is_some() => return Report::default(),
                    (PAGE_DESKTOP, USAGE_X | USAGE_Y) if !f.relative && out.touch.is_some() && (if usage == USAGE_X { out.abs_x.is_some() } else { out.abs_y.is_some() }) => {
                        // Another finger's position: the first one's stays.
                    }
                    (PAGE_CONSUMER, USAGE_AC_PAN) => {
                        out.has_pointer = true;
                        out.hwheel += v;
                    }
                    (PAGE_DESKTOP, USAGE_X | USAGE_Y | USAGE_WHEEL) => {
                        out.has_pointer = true;
                        if f.relative {
                            match usage {
                                USAGE_X => out.dx += v,
                                USAGE_Y => out.dy += v,
                                _ => out.wheel += v,
                            }
                        } else {
                            let range = (f.logical_max as i64 - f.logical_min as i64).max(1);
                            let scaled = ((v as i64 - f.logical_min as i64).clamp(0, range) * scale as i64 / range) as i32;
                            match usage {
                                USAGE_X => out.abs_x = Some(scaled),
                                USAGE_Y => out.abs_y = Some(scaled),
                                _ => out.wheel += v,
                            }
                        }
                    }
                    _ => {}
                }
            } else {
                // Array: each value selects a usage.
                if v < f.logical_min || v > f.logical_max {
                    continue;
                }
                let (page, usage) = f.usage((v - f.logical_min) as u32);
                if page == PAGE_KEYBOARD {
                    out.has_keys = true;
                    // 1-3: error codes (too many keys held).
                    if usage > 3 && usage <= 0xFF {
                        out.keys.push(usage as u8);
                    }
                }
            }
        }
    }
    out
}

/// Scan code set 1 (make codes 0x00..0x58) to HID usage.
const SCANCODES: [u8; 0x59] = [
    0x00, 0x29, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2D, 0x2E, 0x2A, 0x2B, // 00
    0x14, 0x1A, 0x08, 0x15, 0x17, 0x1C, 0x18, 0x0C, 0x12, 0x13, 0x2F, 0x30, 0x28, 0xE0, 0x04, 0x16, // 10
    0x07, 0x09, 0x0A, 0x0B, 0x0D, 0x0E, 0x0F, 0x33, 0x34, 0x35, 0xE1, 0x31, 0x1D, 0x1B, 0x06, 0x19, // 20
    0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xE5, 0x55, 0xE2, 0x2C, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, // 30
    0x3F, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5F, 0x60, 0x61, 0x56, 0x5C, 0x5D, 0x5E, 0x57, 0x59, // 40
    0x5A, 0x5B, 0x62, 0x63, 0x00, 0x00, 0x64, 0x44, 0x45, // 50
];

/// The usage of a key given by its make code in scan code set 1, or 0.
/// `extended`: the code came after the 0xE0 prefix.
pub fn from_scancode(code: u8, extended: bool) -> u8 {
    if !extended {
        return SCANCODES.get(code as usize).copied().unwrap_or(0);
    }
    match code {
        0x1C => 0x58, // keypad Enter
        0x1D => 0xE4, // right Ctrl
        0x20 => 0x7F, // mute
        0x2E => 0x81, // volume down
        0x30 => 0x80, // volume up
        0x35 => 0x54, // keypad /
        0x37 => 0x46, // Print Screen (after the fake shift E0 2A)
        0x38 => 0xE6, // right Alt (AltGr)
        0x47 => 0x4A, // Home
        0x48 => 0x52, // Up
        0x49 => 0x4B, // Page Up
        0x4B => 0x50, // Left
        0x4D => 0x4F, // Right
        0x4F => 0x4D, // End
        0x50 => 0x51, // Down
        0x51 => 0x4E, // Page Down
        0x52 => 0x49, // Insert
        0x53 => 0x4C, // Delete
        0x5B => 0xE3, // left GUI
        0x5C => 0xE7, // right GUI
        0x5D => 0x65, // menu
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The descriptors QEMU's usb-kbd, usb-mouse and usb-tablet report.
    const KEYBOARD: &[u8] = &[
        0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x75, 0x01, 0x95, 0x08, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, 0x81, 0x02,
        0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03,
        0x91, 0x01, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x25, 0xff, 0x05, 0x07, 0x19, 0x00, 0x29, 0xff, 0x81, 0x00, 0xc0,
    ];
    const MOUSE: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03,
        0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f,
        0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xc0, 0xc0,
    ];
    const TABLET: &[u8] = &[
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03,
        0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xff, 0x7f, 0x35,
        0x00, 0x46, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x35, 0x00, 0x45, 0x00,
        0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xc0, 0xc0,
    ];

    #[test]
    fn keyboard() {
        let f = parse(KEYBOARD);
        // Shift held, 'a' and 'b' pressed.
        let r = decode(&f, &[0x02, 0, 0x04, 0x05, 0, 0, 0, 0], 0x7FFF);
        assert!(r.has_keys);
        assert_eq!(r.keys, alloc::vec![0xE1, 0x04, 0x05]);
        let r = decode(&f, &[0, 0, 0, 0, 0, 0, 0, 0], 0x7FFF);
        assert!(r.keys.is_empty());
        // Too many keys: ErrorRollOver everywhere is ignored.
        let r = decode(&f, &[0, 0, 1, 1, 1, 1, 1, 1], 0x7FFF);
        assert!(r.keys.is_empty());
    }

    #[test]
    fn mouse() {
        let f = parse(MOUSE);
        let r = decode(&f, &[0x05, 0xFE, 0x03, 0x01], 0x7FFF);
        assert!(r.has_pointer && !r.has_keys);
        assert_eq!((r.buttons, r.dx, r.dy, r.wheel), (0x05, -2, 3, 1));
    }

    #[test]
    fn horizontal_wheel() {
        // A mouse with a tilting wheel: AC Pan on the consumer page after
        // X, Y and the wheel (as QEMU's USB mouse and tablet have it).
        let d = [
            0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, // mouse, pointer
            0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, // buttons
            0x95, 0x01, 0x75, 0x05, 0x81, 0x01, // padding
            0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, // x, y, wheel
            0x05, 0x0C, 0x0A, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, // AC Pan
            0xC0, 0xC0,
        ];
        let f = parse(&d);
        let r = decode(&f, &[0x00, 0x00, 0x00, 0x00, 0xFF], 0x7FFF);
        assert!(r.has_pointer);
        assert_eq!((r.wheel, r.hwheel), (0, -1));
        let r = decode(&f, &[0x00, 0x01, 0x00, 0xFF, 0x02], 0x7FFF);
        assert_eq!((r.dx, r.wheel, r.hwheel), (1, -1, 2));
    }

    /// A touch screen reporting two fingers at a time, and a count.
    const TOUCH_SCREEN: &[u8] = &[
        0x05, 0x0d, 0x09, 0x04, 0xa1, 0x01, // touch screen
        0x09, 0x22, 0xa1, 0x02, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, // tip
        0x95, 0x07, 0x81, 0x03, // padding
        0x05, 0x01, 0x26, 0xff, 0x0f, 0x75, 0x10, 0x95, 0x01, 0x09, 0x30, 0x81, 0x02, 0x09, 0x31, 0x81, 0x02, // x, y: 0..4095
        0xc0, //
        0x05, 0x0d, 0x09, 0x22, 0xa1, 0x02, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, //
        0x95, 0x07, 0x81, 0x03, //
        0x05, 0x01, 0x26, 0xff, 0x0f, 0x75, 0x10, 0x95, 0x01, 0x09, 0x30, 0x81, 0x02, 0x09, 0x31, 0x81, 0x02, //
        0xc0, //
        0x05, 0x0d, 0x09, 0x54, 0x25, 0x0a, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, // contact count
        0xc0,
    ];

    #[test]
    fn touch_screen() {
        let f = parse(TOUCH_SCREEN);
        // First finger down in the middle, second in a corner: the first
        // is the pointer and the left button.
        let r = decode(&f, &[1, 0xff, 0x07, 0xff, 0x07, 1, 0, 0, 0, 0, 2], 0x7FFF);
        assert_eq!(r.touch, Some(true));
        assert_eq!(r.buttons, 1);
        assert_eq!((r.abs_x, r.abs_y), (Some(0x7FFF * 0x7ff / 0xfff), Some(0x7FFF * 0x7ff / 0xfff)));
        // Lifted.
        let r = decode(&f, &[0, 0xff, 0x07, 0xff, 0x07, 0, 0, 0, 0, 0, 1], 0x7FFF);
        assert_eq!((r.touch, r.buttons), (Some(false), 0));
        // The rest of an earlier frame (count 0): nothing for the pointer.
        let r = decode(&f, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 0x7FFF);
        assert!(!r.has_pointer && r.touch.is_none());
        // A touchpad's tip is no touch screen's.
        let ptp = parse(PTP);
        let r = decode(&ptp, &[4, 3, 1, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0], 0x7FFF);
        assert_eq!(r.touch, None);
    }

    #[test]
    fn tablet() {
        let f = parse(TABLET);
        let r = decode(&f, &[0x01, 0xFF, 0x3F, 0xFF, 0x7F, 0x00], 0x7FFF);
        assert_eq!(r.buttons, 1);
        assert_eq!(r.abs_x, Some(0x3FFF));
        assert_eq!(r.abs_y, Some(0x7FFF));
    }

    /// A Windows Precision Touchpad (as an ELAN one describes itself,
    /// shortened to two fingers): a touchpad collection with fingers, a
    /// mouse collection for mouse mode and a configuration collection with
    /// the input mode.
    pub const PTP: &[u8] = &[
        0x05, 0x0d, 0x09, 0x05, 0xa1, 0x01, 0x85, 0x04, // touch pad, report 4
        0x09, 0x22, 0xa1, 0x02, // finger
        0x09, 0x47, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, // confidence, tip
        0x95, 0x06, 0x81, 0x03, // padding
        0x09, 0x51, 0x25, 0x0f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, // contact id
        0x05, 0x01, 0x15, 0x00, 0x26, 0x00, 0x0c, 0x75, 0x10, 0x55, 0x0e, 0x65, 0x11, // x: 0..3072, cm, 10^-2
        0x09, 0x30, 0x35, 0x00, 0x46, 0x2c, 0x01, 0x95, 0x01, 0x81, 0x02, // 3.00 cm... 0x12c = 300
        0x26, 0x00, 0x08, 0x46, 0xc8, 0x00, 0x09, 0x31, 0x81, 0x02, // y: 0..2048, 200
        0xc0, //
        0x05, 0x0d, 0x09, 0x22, 0xa1, 0x02, // second finger
        0x09, 0x47, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, //
        0x95, 0x06, 0x81, 0x03, //
        0x09, 0x51, 0x25, 0x0f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x02, //
        0x05, 0x01, 0x15, 0x00, 0x26, 0x00, 0x0c, 0x75, 0x10, 0x55, 0x0e, 0x65, 0x11, //
        0x09, 0x30, 0x35, 0x00, 0x46, 0x2c, 0x01, 0x95, 0x01, 0x81, 0x02, //
        0x26, 0x00, 0x08, 0x46, 0xc8, 0x00, 0x09, 0x31, 0x81, 0x02, //
        0xc0, //
        0x05, 0x0d, 0x55, 0x0c, 0x66, 0x01, 0x10, 0x47, 0xff, 0xff, 0x00, 0x00, 0x27, 0xff, 0xff, 0x00, 0x00, // scan time
        0x75, 0x10, 0x95, 0x01, 0x09, 0x56, 0x81, 0x02, //
        0x09, 0x54, 0x25, 0x7f, 0x95, 0x01, 0x75, 0x08, 0x81, 0x02, // contact count
        0x05, 0x09, 0x09, 0x01, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, // button 1
        0x95, 0x07, 0x81, 0x03, //
        0x05, 0x0d, 0x85, 0x02, 0x09, 0x55, 0x09, 0x59, 0x75, 0x04, 0x95, 0x02, 0x25, 0x0f, 0xb1, 0x02, // contact max, pad type
        0xc0, //
        0x05, 0x0d, 0x09, 0x0e, 0xa1, 0x01, 0x85, 0x03, 0x09, 0x22, 0xa1, 0x02, // configuration, report 3
        0x09, 0x52, 0x15, 0x00, 0x25, 0x0a, 0x75, 0x08, 0x95, 0x01, 0xb1, 0x02, // input mode
        0xc0, 0xc0, //
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xa1, 0x00, // mouse, report 1
        0x05, 0x09, 0x19, 0x01, 0x29, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, //
        0x95, 0x06, 0x81, 0x03, //
        0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x02, 0x81, 0x06, //
        0xc0, 0xc0,
    ];

    #[test]
    fn touchpad() {
        let all = parse_all(PTP);
        let tp = (PAGE_DIGITIZER as u32) << 16 | USAGE_TOUCH_PAD as u32;
        let fingers: Vec<&Field> = all.iter().filter(|f| f.app == tp && f.is(PAGE_DIGITIZER, USAGE_CONTACT_ID)).collect();
        assert_eq!(fingers.len(), 2);
        assert_ne!(fingers[0].collection, fingers[1].collection);
        let x = all.iter().find(|f| f.app == tp && f.is(PAGE_DESKTOP, USAGE_X)).unwrap();
        assert_eq!((x.report_id, x.offset, x.logical_max, x.physical_max, x.unit, x.unit_exponent), (4, 16, 3072, 300, 0x11, -2));
        let y = all.iter().find(|f| f.app == tp && f.is(PAGE_DESKTOP, USAGE_Y)).unwrap();
        assert_eq!((y.offset, y.physical_max), (32, 200));
        let count = all.iter().find(|f| f.is(PAGE_DIGITIZER, USAGE_CONTACT_COUNT)).unwrap();
        assert_eq!(count.offset, 2 * 48 + 16);
        assert_eq!(report_len(&all, INPUT, 4), 2 * 6 + 2 + 1 + 1);
        let mode = all.iter().find(|f| f.is(PAGE_DIGITIZER, USAGE_INPUT_MODE)).unwrap();
        assert_eq!((mode.kind, mode.report_id, mode.offset), (FEATURE, 3, 0));
        assert_eq!(mode.app, (PAGE_DIGITIZER as u32) << 16 | USAGE_CONFIGURATION as u32);
        let mut r = [0u8; 1];
        assert!(mode.set_value(&mut r, 0, 3));
        assert_eq!(r, [3]);
        let max = all.iter().find(|f| f.is(PAGE_DIGITIZER, USAGE_CONTACT_MAX)).unwrap();
        assert_eq!((max.kind, max.report_id, max.size), (FEATURE, 2, 4));
        // The input fields alone, as before: the mouse mode still decodes.
        let inputs = parse(PTP);
        assert!(inputs.iter().all(|f| f.kind == INPUT));
        let r = decode(&inputs, &[1, 1, 5, 0xFD], 100);
        assert_eq!((r.buttons, r.dx, r.dy), (1, 5, -3));
    }

    #[test]
    fn report_ids() {
        // Two reports: id 1 a button, id 2 an X axis.
        let d = [
            0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x01, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95,
            0x01, 0x81, 0x02, 0x85, 0x02, 0x05, 0x01, 0x09, 0x30, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xc0,
        ];
        let f = parse(&d);
        assert!(uses_report_ids(&f));
        assert_eq!(decode(&f, &[1, 1], 100).buttons, 1);
        assert_eq!(decode(&f, &[2, 0xFB], 100).dx, -5);
        assert_eq!(decode(&f, &[2, 0xFB], 100).buttons, 0);
    }
}
