//! Time: the 1 kHz system tick and the battery-backed real-time clock.
//!
//! Wall-clock time is kept in UTC, as seconds since 2000-01-01 00:00 (the
//! "justOS epoch"), read from the CMOS clock at boot (or from the network,
//! [`set_utc`]) and advanced by the tick. [`now`] is the local time of the
//! zone in the settings ([`set_zone`]), what the interface shows; files,
//! Linux programs and certificates use UTC.
//!
//! The CMOS clock keeps local time unless the settings say UTC: Windows
//! keeps it so, and a computer that also starts Windows then shows the
//! same hour in both.

use crate::arch::cpu::{inb, outb};
use crate::arch::pit::{BASE_HZ, DIVISOR, HZ};
use crate::sync::IrqLock;
use crate::tz::Zone;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static TICKS: AtomicU64 = AtomicU64::new(0);
/// UTC at the start (uptime 0), in seconds since 2000.
static BOOT_TIME: AtomicU64 = AtomicU64::new(0);
/// The zone, None until [`init`].
static ZONE: IrqLock<Option<Zone>> = IrqLock::new(None);
/// The CMOS clock keeps UTC (not local time).
static RTC_UTC: AtomicBool = AtomicBool::new(false);
/// The time came from the network: the CMOS clock is not read again
/// when the zone changes.
static SYNCED: AtomicBool = AtomicBool::new(false);
const UNIX_2000: i64 = 946_684_800;

/// The time stamp counter at the last tick, and how far it moves in one
/// tick (measured against the tick every [`CALIBRATE`] ticks; 0 until
/// then): what [`uptime_ns`] adds between ticks.
static TICK_TSC: AtomicU64 = AtomicU64::new(0);
static TSC_PER_TICK: AtomicU64 = AtomicU64::new(0);
static CAL_TSC: AtomicU64 = AtomicU64::new(0);
static CAL_TICKS: AtomicU64 = AtomicU64::new(0);
const CALIBRATE: u64 = 256;
/// The largest [`uptime_ns`] handed out, so that it never goes back (from
/// one processor to another, or right across a tick).
static LAST_NS: AtomicU64 = AtomicU64::new(0);

fn rdtsc() -> u64 {
    // SAFETY: reading the time stamp counter has no side effects.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// What the timer's ticks fall short of whole milliseconds, in its own
/// cycles per second (see [`tick`]).
static SHORT: AtomicU64 = AtomicU64::new(0);

/// The system timer interrupt, on the first processor.
///
/// The timer divides 1,193,182 Hz by a whole number, 1193: a tick is
/// 0.99985 ms, 13 seconds a day too many. One tick in some 6556 does not
/// count, so the clock keeps the time. The local APIC's timer, where it
/// ticks instead, is counted in whole milliseconds.
pub fn tick() {
    let off = if crate::arch::tick::apic_per_ms().is_none() { BASE_HZ - DIVISOR * HZ } else { 0 };
    let short = SHORT.load(Ordering::Relaxed) + off;
    if short >= BASE_HZ {
        SHORT.store(short - BASE_HZ, Ordering::Relaxed);
        return;
    }
    SHORT.store(short, Ordering::Relaxed);
    let n = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    let tsc = rdtsc();
    TICK_TSC.store(tsc, Ordering::Release);
    let (cal_tsc, cal_ticks) = (CAL_TSC.load(Ordering::Relaxed), CAL_TICKS.load(Ordering::Relaxed));
    if cal_ticks == 0 || tsc < cal_tsc {
        // First tick, or the counter started again (after sleep).
        CAL_TSC.store(tsc, Ordering::Relaxed);
        CAL_TICKS.store(n, Ordering::Relaxed);
    } else if n - cal_ticks >= CALIBRATE {
        TSC_PER_TICK.store((tsc - cal_tsc) / (n - cal_ticks), Ordering::Relaxed);
        CAL_TSC.store(tsc, Ordering::Relaxed);
        CAL_TICKS.store(n, Ordering::Relaxed);
    }
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub fn uptime_ms() -> u64 {
    ticks() * 1000 / HZ
}

/// Nanoseconds since start: the tick, refined between ticks by the time
/// stamp counter. Never smaller than a value returned before (Linux
/// programs measure with it and take a step back for a broken clock).
pub fn uptime_ns() -> u64 {
    const NS_PER_TICK: u64 = 1_000_000_000 / HZ;
    let n = ticks();
    let since = rdtsc().saturating_sub(TICK_TSC.load(Ordering::Acquire));
    let per = TSC_PER_TICK.load(Ordering::Relaxed);
    let sub = if per == 0 { 0 } else { (since as u128 * NS_PER_TICK as u128 / per as u128).min(NS_PER_TICK as u128 - 1) as u64 };
    let ns = n * NS_PER_TICK + sub;
    LAST_NS.fetch_max(ns, Ordering::AcqRel).max(ns)
}

/// Seconds since 2000-01-01 00:00 in UTC.
pub fn utc() -> u64 {
    BOOT_TIME.load(Ordering::Relaxed) + uptime_ms() / 1000
}

/// Seconds since 2000-01-01 00:00 in local time: what the clock on the
/// screen shows.
pub fn now() -> u64 {
    local(utc())
}

/// A UTC time (seconds since 2000, as files keep it) in local time.
pub fn local(utc: u64) -> u64 {
    let off = offset_at(utc);
    (utc as i64 + off).max(0) as u64
}

/// A local time (seconds since 2000) in UTC.
pub fn to_utc(local: u64) -> u64 {
    match ZONE.lock().as_ref() {
        Some(z) => (z.to_utc(local as i64 + UNIX_2000) - UNIX_2000).max(0) as u64,
        None => local,
    }
}

/// Seconds east of UTC at the UTC time `utc` (seconds since 2000).
pub fn offset_at(utc: u64) -> i64 {
    ZONE.lock().as_ref().map_or(0, |z| z.offset_at(utc as i64 + UNIX_2000).0)
}

/// Seconds since 1970-01-01 (Unix time, UTC).
pub fn unix_now() -> u64 {
    utc() + UNIX_2000 as u64
}

/// The Unix time of the start (uptime 0).
pub fn boot_unix() -> u64 {
    BOOT_TIME.load(Ordering::Relaxed) + UNIX_2000 as u64
}

/// The zone (an IANA name of [`crate::tz::ZONES`]) and whether the CMOS
/// clock keeps UTC, from the settings.
///
/// The first time (the settings read at the start) the CMOS clock was
/// written in that zone, not in the default one [`init`] read it in: it is
/// read again. Later (the user picks another zone) the time stays what it
/// is and the CMOS clock is written in the new zone.
pub fn set_zone(name: &str, rtc_utc: bool) {
    let Some(rule) = crate::tz::rule_of(name) else { return };
    let Some(z) = Zone::parse(rule) else { return };
    let first = !CONFIGURED.swap(true, Ordering::Relaxed);
    if !first && ZONE_NAME.lock().as_deref() == Some(name) && RTC_UTC.load(Ordering::Relaxed) == rtc_utc {
        return;
    }
    let now = utc();
    *ZONE.lock() = Some(z);
    *TZ_RULE.lock() = Some(alloc::string::String::from(rule));
    *ZONE_NAME.lock() = Some(alloc::string::String::from(name));
    RTC_UTC.store(rtc_utc, Ordering::Relaxed);
    if first && !SYNCED.load(Ordering::Relaxed) {
        BOOT_TIME.store(rtc_utc_now().saturating_sub(uptime_ms() / 1000), Ordering::Relaxed);
    } else {
        write_rtc(now);
    }
}

static CONFIGURED: AtomicBool = AtomicBool::new(false);
static TZ_RULE: IrqLock<Option<alloc::string::String>> = IrqLock::new(None);
static ZONE_NAME: IrqLock<Option<alloc::string::String>> = IrqLock::new(None);

/// The zone's IANA name ("Europe/Rome").
pub fn zone_name() -> alloc::string::String {
    ZONE_NAME.lock().clone().unwrap_or_else(|| alloc::string::String::from(crate::tz::DEFAULT))
}

/// The zone's rule as the TZ variable of Linux programs ("UTC0" before one).
pub fn tz_rule() -> alloc::string::String {
    TZ_RULE.lock().clone().unwrap_or_else(|| alloc::string::String::from("UTC0"))
}

/// The time from the network (Unix time, UTC): the system's time and the
/// CMOS clock.
pub fn set_utc(unix: u64) {
    let secs = unix.saturating_sub(UNIX_2000 as u64);
    BOOT_TIME.store(secs.saturating_sub(uptime_ms() / 1000), Ordering::Relaxed);
    SYNCED.store(true, Ordering::Relaxed);
    write_rtc(secs);
}

/// The CMOS clock as UTC (seconds since 2000).
fn rtc_utc_now() -> u64 {
    let rtc = read_rtc();
    if RTC_UTC.load(Ordering::Relaxed) { rtc } else { to_utc(rtc) }
}

fn cmos(reg: u8) -> u8 {
    outb(0x70, reg);
    inb(0x71)
}

fn read_rtc_raw() -> [u8; 7] {
    // An update takes 2 ms at most; without a clock the bit never clears.
    let _ = (0..100_000).any(|_| cmos(0x0A) & 0x80 == 0);
    [cmos(0x00), cmos(0x02), cmos(0x04), cmos(0x07), cmos(0x08), cmos(0x09), cmos(0x32)]
}

/// At the start: the default zone (the settings set theirs later) and the
/// CMOS clock read in it.
pub fn init() {
    let rule = crate::tz::rule_of(crate::tz::DEFAULT).unwrap_or("UTC0");
    *ZONE.lock() = Zone::parse(rule);
    *TZ_RULE.lock() = Some(alloc::string::String::from(rule));
    *ZONE_NAME.lock() = Some(alloc::string::String::from(crate::tz::DEFAULT));
    BOOT_TIME.store(rtc_utc_now(), Ordering::Relaxed);
}

/// After sleep (the tick stopped): wall-clock time from the CMOS clock
/// again. Returns the seconds the clock moved on.
pub fn resync() -> u64 {
    let before = utc();
    let rtc = rtc_utc_now();
    BOOT_TIME.store(rtc.saturating_sub(uptime_ms() / 1000), Ordering::Relaxed);
    rtc.saturating_sub(before)
}

/// After s2idle: the tick stood still while the time stamp counter went
/// on, so measuring one against the other starts again.
pub fn recalibrate() {
    CAL_TICKS.store(0, Ordering::Relaxed);
    TICK_TSC.store(rdtsc(), Ordering::Release);
}

fn bcd_mode() -> bool {
    cmos(0x0B) & 4 == 0
}

/// Sets the CMOS clock's alarm `secs` (less than a day) from now and lets
/// it interrupt: with the chipset's RTC wake enabled, it wakes the computer.
pub fn set_alarm(secs: u64) {
    let at = read_rtc() + secs.clamp(1, 86_399);
    let (h, m, s) = (at / 3600 % 24, at / 60 % 60, at % 60);
    let enc = |x: u64| if bcd_mode() { (((x / 10) << 4) | (x % 10)) as u8 } else { x as u8 };
    let pm_flag = |h: u64| {
        // 12-hour mode: 12 AM is 12, PM sets the top bit.
        if cmos(0x0B) & 2 != 0 {
            enc(h)
        } else {
            let h12 = if h % 12 == 0 { 12 } else { h % 12 };
            enc(h12) | if h >= 12 { 0x80 } else { 0 }
        }
    };
    let hour = pm_flag(h);
    write_cmos(0x01, enc(s));
    write_cmos(0x03, enc(m));
    write_cmos(0x05, hour);
    let _ = cmos(0x0C); // clears pending flags
    write_cmos(0x0B, cmos(0x0B) | 0x20);
}

/// Turns the alarm off again.
pub fn clear_alarm() {
    write_cmos(0x0B, cmos(0x0B) & !0x20);
    let _ = cmos(0x0C);
}

fn write_cmos(reg: u8, v: u8) {
    outb(0x70, reg);
    outb(0x71, v);
}

/// Sets the system's time, and the CMOS clock with it, to `secs` since the
/// justOS epoch in local time: the first-start setup corrects a clock that
/// is wrong.
pub fn set_clock(secs: u64) {
    let utc = to_utc(secs);
    write_rtc(utc);
    BOOT_TIME.store(utc.saturating_sub(uptime_ms() / 1000), Ordering::Relaxed);
}

/// Writes the CMOS clock: `utc` (seconds since 2000) as UTC or as local
/// time, as the settings keep it.
fn write_rtc(utc: u64) {
    let secs = if RTC_UTC.load(Ordering::Relaxed) { utc } else { local(utc) };
    let t = from_epoch(secs);
    let status_b = cmos(0x0B);
    let bcd = status_b & 4 == 0;
    let enc = |x: u64| if bcd { (((x / 10) << 4) | (x % 10)) as u8 } else { x as u8 };
    let dec = |x: u8| if bcd { (x & 0x0F) + (x >> 4) * 10 } else { x };
    let hour = if status_b & 2 != 0 {
        enc(t.hour)
    } else {
        // 12-hour mode: 12 AM is 12, PM sets the top bit.
        let h12 = if t.hour % 12 == 0 { 12 } else { t.hour % 12 };
        enc(h12) | if t.hour >= 12 { 0x80 } else { 0 }
    };
    // The century register, only where it holds one.
    let century = (19..=21).contains(&dec(cmos(0x32)));
    // Updates stop while the registers are written (the SET bit).
    write_cmos(0x0B, status_b | 0x80);
    write_cmos(0x00, enc(t.sec));
    write_cmos(0x02, enc(t.min));
    write_cmos(0x04, hour);
    // Day of the week: 1 is Sunday.
    write_cmos(0x06, enc((t.weekday + 1) % 7 + 1));
    write_cmos(0x07, enc(t.day));
    write_cmos(0x08, enc(t.month));
    write_cmos(0x09, enc(t.year % 100));
    if century {
        write_cmos(0x32, enc(t.year / 100));
    }
    write_cmos(0x0B, status_b & !0x80);
}

/// The CMOS clock, in seconds since the justOS epoch.
fn read_rtc() -> u64 {
    // Read twice until stable: the clock may tick between register reads.
    let mut v = read_rtc_raw();
    loop {
        let w = read_rtc_raw();
        if w == v {
            break;
        }
        v = w;
    }
    let status_b = cmos(0x0B);
    let bcd = |x: u8| if status_b & 4 == 0 { (x & 0x0F) + (x >> 4) * 10 } else { x };
    let sec = bcd(v[0]) as u64;
    let hour_raw = v[2];
    let mut hour = bcd(hour_raw & 0x7F) as u64;
    if status_b & 2 == 0 && hour_raw & 0x80 != 0 {
        hour = (hour % 12) + 12; // 12-hour clock, PM
    }
    let min = bcd(v[1]) as u64;
    let day = bcd(v[3]) as u64;
    let month = bcd(v[4]) as u64;
    let mut year = bcd(v[5]) as u64;
    let century = bcd(v[6]) as u64;
    year += if (19..=21).contains(&century) { century * 100 } else { 2000 };
    to_epoch(year, month, day, hour, min, sec)
}

fn is_leap(y: u64) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

pub fn days_in_month(y: u64, m: u64) -> u64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
    }
}

pub fn to_epoch(year: u64, month: u64, day: u64, hour: u64, min: u64, sec: u64) -> u64 {
    let year = year.max(2000);
    let mut days = 0;
    for y in 2000..year {
        days += if is_leap(y) { 366 } else { 365 };
    }
    for m in 1..month.clamp(1, 12) {
        days += days_in_month(year, m);
    }
    days += day.max(1) - 1;
    ((days * 24 + hour) * 60 + min) * 60 + sec
}

#[derive(Clone, Copy, Debug)]
pub struct DateTime {
    pub year: u64,
    pub month: u64,
    pub day: u64,
    pub hour: u64,
    pub min: u64,
    pub sec: u64,
    /// 0 = Monday
    pub weekday: u64,
}

pub fn from_epoch(secs: u64) -> DateTime {
    let mut days = secs / 86400;
    let rem = secs % 86400;
    let weekday = (days + 5) % 7; // 2000-01-01 was a Saturday
    let mut year = 2000;
    loop {
        let len = if is_leap(year) { 366 } else { 365 };
        if days < len {
            break;
        }
        days -= len;
        year += 1;
    }
    let mut month = 1;
    while days >= days_in_month(year, month) {
        days -= days_in_month(year, month);
        month += 1;
    }
    DateTime { year, month, day: days + 1, hour: rem / 3600, min: rem / 60 % 60, sec: rem % 60, weekday }
}

pub const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// Busy-waits for about `us` microseconds (before the scheduler runs).
pub fn spin_us(us: u64) {
    for _ in 0..us {
        crate::arch::cpu::io_wait();
    }
}
