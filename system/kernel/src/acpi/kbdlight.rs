//! The keyboard's backlight, where the firmware lets the system set it.
//!
//! There is no standard for it: each maker has its own ACPI methods, the
//! same ones Linux's laptop drivers call. Found at start (the first that
//! answers wins):
//!
//! - ThinkPad (`thinkpad_acpi`): the hotkey device (LEN0068, LEN0268,
//!   IBM0068), `MLCG` reads (bit 9: there is a backlight; bits 0-1: the
//!   level, 0-2), `MLCS` sets.
//! - ASUS with WMI (`asus-wmi`): the ATK device's `WMNB`, `DSTS`/`DSTS2`
//!   read device 0x00050021 (bit 16: present; bits 0-6: level 0-3), `DEVS`
//!   sets it (0x80 | level). Fn+F3/F4 arrive as Notify on that device:
//!   `_WED` gives the code (0xC4 up, 0xC5 down, 0xC7 on/off) and the
//!   level changes here, since nothing else would do it.
//! - Older ASUS (`asus-laptop`, ATK0100): `GLKB` and `SLKB`, the keys
//!   come as Notify 0xC4/0xC5 directly.
//! - Lenovo IdeaPad (`ideapad-laptop`, VPC2004): `HALS` (bit 4: there is
//!   one, bit 5: on), `SALS` 8 turns it on and 9 off.
//!
//! On most other laptops the firmware works the Fn key by itself, and there
//! is nothing for the system to do.

use super::aml::{self, Aml};
use crate::sync::IrqLock;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use justaml::{NodeId, Value};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    ThinkPad,
    AsusWmi { dsts: u64 },
    AsusOld,
    Ideapad,
}

#[derive(Clone, Copy)]
struct Found {
    kind: Kind,
    node: NodeId,
    max: u8,
}

static FOUND: IrqLock<Option<Found>> = IrqLock::new(None);
static LEVEL: AtomicU8 = AtomicU8::new(0);
/// The level changed by a key: the desktop shows it.
static CHANGED: AtomicBool = AtomicBool::new(false);

const ASUS_KBD: u64 = 0x0005_0021;
const DSTS: u64 = 0x5354_4344;
const DSTS2: u64 = 0x5354_5344;
const DEVS: u64 = 0x5356_4544;
const ASUS_UNSUPPORTED: u64 = 0xFFFF_FFFE;

fn int(v: Result<Option<Value>, justaml::Error>) -> Option<u64> {
    v.ok().flatten().and_then(|v| v.as_integer())
}

fn asus_call(aml: &mut Aml, node: NodeId, method: u64, dev: u64, arg: u64) -> Option<u64> {
    let mut b = alloc::vec::Vec::with_capacity(8);
    b.extend_from_slice(&(dev as u32).to_le_bytes());
    b.extend_from_slice(&(arg as u32).to_le_bytes());
    int(aml.evaluate_child(node, "WMNB", &[Value::Integer(0), Value::Integer(method), Value::Buffer(b)]))
}

/// The level the firmware has now, or None if it does not answer.
fn read(aml: &mut Aml, f: &Found) -> Option<u8> {
    match f.kind {
        Kind::ThinkPad => int(aml.evaluate_child(f.node, "MLCG", &[Value::Integer(0)])).map(|s| (s & 0x3) as u8),
        Kind::AsusWmi { dsts } => asus_call(aml, f.node, dsts, ASUS_KBD, 0).map(|s| if s == 0x8000 { 0 } else { (s & 0x7F) as u8 }),
        Kind::AsusOld => int(aml.evaluate_child(f.node, "GLKB", &[Value::Integer(2)])).map(|s| (s & 0x7F) as u8),
        Kind::Ideapad => int(aml.evaluate_child(f.node, "HALS", &[])).map(|s| (s >> 5 & 1) as u8),
    }
    .map(|l| l.min(f.max))
}

fn write(aml: &mut Aml, f: &Found, level: u8) -> bool {
    let level = level.min(f.max) as u64;
    let r = match f.kind {
        Kind::ThinkPad => {
            let status = int(aml.evaluate_child(f.node, "MLCG", &[Value::Integer(0)])).unwrap_or(0);
            aml.evaluate_child(f.node, "MLCS", &[Value::Integer((status & 0xFF00) | level)]).is_ok()
        }
        Kind::AsusWmi { .. } => asus_call(aml, f.node, DEVS, ASUS_KBD, 0x80 | level).is_some(),
        Kind::AsusOld => aml.evaluate_child(f.node, "SLKB", &[Value::Integer(if level > 0 { 0x80 | level } else { 0 })]).is_ok(),
        Kind::Ideapad => aml.evaluate_child(f.node, "SALS", &[Value::Integer(if level > 0 { 8 } else { 9 })]).is_ok(),
    };
    if r {
        LEVEL.store(level as u8, Ordering::Relaxed);
    }
    r
}

fn thinkpad(aml: &mut Aml) -> Option<Found> {
    let node = aml.find_devices(&["LEN0068", "LEN0268", "IBM0068"]).into_iter().find(|&n| aml.child(n, "MLCG").is_some())?;
    let s = int(aml.evaluate_child(node, "MLCG", &[Value::Integer(0)]))?;
    (s & 0x200 != 0).then_some(Found { kind: Kind::ThinkPad, node, max: 2 })
}

fn asus_wmi(aml: &mut Aml) -> Option<Found> {
    let nodes: alloc::vec::Vec<NodeId> = aml.find_devices(&["PNP0C14", "ATK0100"]).into_iter().filter(|&n| aml.child(n, "WMNB").is_some()).collect();
    for node in nodes {
        for dsts in [DSTS, DSTS2] {
            if let Some(s) = asus_call(aml, node, dsts, ASUS_KBD, 0) {
                if s != ASUS_UNSUPPORTED && s & 0x1_0000 != 0 {
                    return Some(Found { kind: Kind::AsusWmi { dsts }, node, max: 3 });
                }
            }
        }
    }
    None
}

fn asus_old(aml: &mut Aml) -> Option<Found> {
    let node = aml.find_devices(&["ATK0100", "ATK0101"]).into_iter().find(|&n| aml.child(n, "SLKB").is_some() && aml.child(n, "GLKB").is_some())?;
    Some(Found { kind: Kind::AsusOld, node, max: 3 })
}

fn ideapad(aml: &mut Aml) -> Option<Found> {
    let node = aml.find_devices(&["VPC2004"]).into_iter().find(|&n| aml.child(n, "HALS").is_some() && aml.child(n, "SALS").is_some())?;
    let s = int(aml.evaluate_child(node, "HALS", &[]))?;
    (s & 0x10 != 0).then_some(Found { kind: Kind::Ideapad, node, max: 1 })
}

/// Looks for a backlight the firmware lets us set (on the AML task, at start).
pub(super) fn discover(aml: &mut Aml) {
    let Some(f) = thinkpad(aml).or_else(|| asus_wmi(aml)).or_else(|| asus_old(aml)).or_else(|| ideapad(aml)) else {
        return;
    };
    let level = read(aml, &f).unwrap_or(0);
    LEVEL.store(level, Ordering::Relaxed);
    crate::info!("acpi", "keyboard backlight: {:?} at {}, level {level} of {}", f.kind, aml.path(f.node), f.max);
    *FOUND.lock() = Some(f);
}

/// A Notify from the firmware: true if it was a backlight key (handled).
pub(super) fn notified(aml: &mut Aml, node: NodeId, value: u64) -> bool {
    let Some(f) = *FOUND.lock() else { return false };
    if !matches!(f.kind, Kind::AsusWmi { .. } | Kind::AsusOld) || node != f.node {
        return false;
    }
    let code = if matches!(value, 0xC4 | 0xC5 | 0xC7) {
        value
    } else {
        match int(aml.evaluate_child(node, "_WED", &[Value::Integer(value)])) {
            Some(c) => c,
            None => return false,
        }
    };
    let now = read(aml, &f).unwrap_or(LEVEL.load(Ordering::Relaxed));
    let next = match code {
        0xC4 => (now + 1).min(f.max),
        0xC5 => now.saturating_sub(1),
        0xC7 => {
            if now > 0 {
                0
            } else {
                f.max
            }
        }
        _ => return false,
    };
    write(aml, &f, next);
    CHANGED.store(true, Ordering::Release);
    true
}

/// The highest level, if this computer has a backlight justOS can set.
pub fn max() -> Option<u8> {
    FOUND.lock().map(|f| f.max)
}

/// The level now (0: off).
pub fn level() -> u8 {
    LEVEL.load(Ordering::Relaxed)
}

/// Sets the level (clamped to [`max`]); false if there is no backlight or
/// the firmware did not take it.
pub fn set(level: u8) -> bool {
    let Some(f) = *FOUND.lock() else { return false };
    LEVEL.store(level.min(f.max), Ordering::Relaxed);
    aml::with(5_000, move |aml| write(aml, &f, level)).unwrap_or(false)
}

/// [`level`] as a percentage of [`max`], for a slider.
pub fn percent() -> u32 {
    max().map_or(0, |m| level() as u32 * 100 / m.max(1) as u32)
}

/// Sets the level nearest to `pct` percent, without waiting for the
/// firmware (from the desktop).
pub fn set_percent(pct: u32) {
    let Some(m) = max() else { return };
    let level = ((pct.min(100) * m as u32 + 50) / 100) as u8;
    if level != self::level() {
        LEVEL.store(level, Ordering::Relaxed);
        crate::task::spawn("kbdlight", move || {
            set(level);
        });
    }
}

/// Whether a key changed the level since the last call (for the desktop's
/// indicator).
pub fn take_changed() -> bool {
    CHANGED.swap(false, Ordering::AcqRel)
}
