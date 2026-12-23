//! Timers that send a signal: alarm, setitimer (ITIMER_REAL, SIGALRM) and
//! the POSIX timers (timer_create, timer_settime...). coreutils' `timeout`
//! ends its program with one; scripts use `alarm` as a watchdog.
//!
//! One kernel thread ("itimers") runs while some timer is armed: it sleeps
//! until the nearest expiry (at most 10 ms at a time, so a timer armed
//! meanwhile is not late by more than that), sends the signals due and
//! goes on with the periodic ones. A timer whose process has ended goes.
//! ITIMER_VIRTUAL and ITIMER_PROF (processor time) are accepted and never
//! fire.

use alloc::vec::Vec;

use super::{err, user_bytes, user_bytes_mut};
use crate::sync::Mutex;
use crate::task::{self, Tid};

const SIGALRM: u32 = 14;
const SI_TIMER: i32 = -2;
const SI_KERNEL: i32 = 0x80;
const SIGEV_SIGNAL: u32 = 0;
const SIGEV_NONE: u32 = 1;
const SIGEV_THREAD_ID: u32 = 4;
const TIMER_ABSTIME: u64 = 1;
/// The id of a process's ITIMER_REAL (alarm and setitimer) in the list.
const REAL: u32 = u32::MAX;

struct Timer {
    pid: u32,
    id: u32,
    clock: u64,
    /// The thread the signal goes to (SIGEV_THREAD_ID), else the process.
    tid: Option<Tid>,
    sig: u32,
    /// SIGEV_NONE: it runs, timer_gettime reads it, no signal.
    quiet: bool,
    value: u64,
    /// When it next fires (uptime_ns), if armed.
    next: Option<u64>,
    interval: u64,
    overrun: u32,
}

struct State {
    timers: Vec<Timer>,
    running: bool,
    next_id: u32,
}

static STATE: Mutex<State> = Mutex::new(State { timers: Vec::new(), running: false, next_id: 0 });

fn now() -> u64 {
    crate::time::uptime_ns()
}

/// Starts the thread if it does not run (with `st` held).
fn wake(st: &mut State) {
    if !st.running && st.timers.iter().any(|t| t.next.is_some()) {
        st.running = true;
        if task::spawn("itimers", run).is_none() {
            st.running = false;
        }
    }
}

fn run() {
    loop {
        let wait;
        {
            let mut st = STATE.lock();
            let t = now();
            let mut fired = Vec::new();
            st.timers.retain_mut(|tm| {
                if !crate::user::is_running(tm.pid) {
                    return false;
                }
                if let Some(at) = tm.next {
                    if at <= t {
                        if tm.interval > 0 {
                            let missed = (t - at) / tm.interval;
                            tm.overrun = missed.min(i32::MAX as u64) as u32;
                            tm.next = Some(at + (missed + 1) * tm.interval);
                        } else {
                            tm.next = None;
                        }
                        if !tm.quiet {
                            fired.push((tm.pid, tm.tid, tm.sig, tm.id, tm.value, tm.overrun));
                        }
                    }
                }
                true
            });
            let next = st.timers.iter().filter_map(|tm| tm.next).min();
            match next {
                None => {
                    st.running = false;
                    drop(st);
                    send_all(fired);
                    return;
                }
                Some(at) => wait = (at.saturating_sub(t) / 1_000_000).clamp(1, 10),
            }
            drop(st);
            send_all(fired);
        }
        task::sleep_ms(wait);
    }
}

fn send_all(fired: Vec<(u32, Option<Tid>, u32, u32, u64, u32)>) {
    for (pid, tid, sig, id, value, overrun) in fired {
        let mut info = [0u8; 32];
        info[0..4].copy_from_slice(&sig.to_le_bytes());
        if id == REAL {
            info[8..12].copy_from_slice(&SI_KERNEL.to_le_bytes());
        } else {
            info[8..12].copy_from_slice(&SI_TIMER.to_le_bytes());
            info[16..20].copy_from_slice(&id.to_le_bytes());
            info[20..24].copy_from_slice(&overrun.to_le_bytes());
            info[24..32].copy_from_slice(&value.to_le_bytes());
        }
        super::signal::send_info(pid, tid, sig, info);
    }
}

fn find(st: &mut State, pid: u32, id: u32) -> Option<&mut Timer> {
    st.timers.iter_mut().find(|t| t.pid == pid && t.id == id)
}

/// (time left, interval) of a timer, in nanoseconds.
fn left(tm: &Timer) -> (u64, u64) {
    (tm.next.map_or(0, |at| at.saturating_sub(now()).max(1)), tm.interval)
}

/// Arms (or, with `value` 0, stops) a timer; the old (left, interval).
fn arm(st: &mut State, pid: u32, id: u32, value: u64, interval: u64) -> (u64, u64) {
    let Some(tm) = find(st, pid, id) else { return (0, 0) };
    let old = left(tm);
    tm.next = (value > 0).then(|| now() + value);
    tm.interval = interval;
    tm.overrun = 0;
    wake(st);
    old
}

fn real_timer(st: &mut State, pid: u32) {
    if find(st, pid, REAL).is_none() {
        st.timers.push(Timer { pid, id: REAL, clock: 0, tid: None, sig: SIGALRM, quiet: false, value: 0, next: None, interval: 0, overrun: 0 });
    }
}

pub fn sys_alarm(secs: u64) -> i64 {
    let pid = task::current_pid();
    let mut st = STATE.lock();
    real_timer(&mut st, pid);
    let (old, _) = arm(&mut st, pid, REAL, secs.min(u32::MAX as u64) * 1_000_000_000, 0);
    // Rounded to the nearest second, but never 0 for a timer still armed.
    (if old == 0 { 0 } else { ((old + 500_000_000) / 1_000_000_000).max(1) }) as i64
}

fn read_timeval(b: &[u8]) -> u64 {
    let s = i64::from_le_bytes(b[0..8].try_into().unwrap()).max(0) as u64;
    let us = i64::from_le_bytes(b[8..16].try_into().unwrap()).max(0) as u64;
    s.saturating_mul(1_000_000_000).saturating_add(us.min(999_999) * 1000)
}

fn write_pair(ptr: u64, (left, interval): (u64, u64), unit: u64) -> i64 {
    if ptr == 0 {
        return 0;
    }
    match user_bytes_mut(ptr, 32) {
        Ok(b) => {
            for (at, v) in [(0, interval), (16, left)] {
                b[at..at + 8].copy_from_slice(&(v / 1_000_000_000).to_le_bytes());
                b[at + 8..at + 16].copy_from_slice(&((v % 1_000_000_000) / unit).to_le_bytes());
            }
            0
        }
        Err(e) => e,
    }
}

pub fn sys_getitimer(which: u64, old: u64) -> i64 {
    if which > 2 {
        return -err::EINVAL;
    }
    let pid = task::current_pid();
    let mut st = STATE.lock();
    let v = if which == 0 { find(&mut st, pid, REAL).map_or((0, 0), |t| left(t)) } else { (0, 0) };
    drop(st);
    write_pair(old, v, 1000)
}

pub fn sys_setitimer(which: u64, new: u64, old: u64) -> i64 {
    if which > 2 {
        return -err::EINVAL;
    }
    let (interval, value) = if new == 0 {
        (0, 0)
    } else {
        match user_bytes(new, 32) {
            Ok(b) => (read_timeval(&b[0..16]), read_timeval(&b[16..32])),
            Err(e) => return e,
        }
    };
    if which != 0 {
        return write_pair(old, (0, 0), 1000);
    }
    let pid = task::current_pid();
    let mut st = STATE.lock();
    real_timer(&mut st, pid);
    let prev = arm(&mut st, pid, REAL, value, interval);
    drop(st);
    write_pair(old, prev, 1000)
}

pub fn sys_timer_create(clock: u64, sev: u64, out: u64) -> i64 {
    if clock > 11 {
        return -err::EINVAL;
    }
    let (mut sig, mut value, mut quiet, mut tid) = (SIGALRM, 0u64, false, None);
    if sev != 0 {
        let b = match user_bytes(sev, 24) {
            Ok(b) => b,
            Err(e) => return e,
        };
        value = u64::from_le_bytes(b[0..8].try_into().unwrap());
        sig = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let notify = u32::from_le_bytes(b[12..16].try_into().unwrap());
        let ltid = u32::from_le_bytes(b[16..20].try_into().unwrap());
        match notify {
            SIGEV_NONE => quiet = true,
            SIGEV_SIGNAL => {}
            SIGEV_THREAD_ID => match super::ns::global(ltid).and_then(super::signal::thread_of) {
                Some((p, t)) if p == task::current_pid() => tid = Some(t),
                _ => return -err::EINVAL,
            },
            _ => return -err::EINVAL,
        }
        if !quiet && (sig == 0 || sig > 64) {
            return -err::EINVAL;
        }
    }
    let pid = task::current_pid();
    let mut st = STATE.lock();
    if st.timers.iter().filter(|t| t.pid == pid).count() >= 4096 {
        return -err::EAGAIN;
    }
    let mut id = st.next_id;
    while st.timers.iter().any(|t| t.pid == pid && t.id == id) || id == REAL {
        id = id.wrapping_add(1);
    }
    st.next_id = id.wrapping_add(1) % 0x7fff_ffff;
    if sev == 0 {
        value = id as u64;
    }
    match user_bytes_mut(out, 4) {
        Ok(b) => b.copy_from_slice(&id.to_le_bytes()),
        Err(e) => return e,
    }
    st.timers.push(Timer { pid, id, clock, tid, sig, quiet, value, next: None, interval: 0, overrun: 0 });
    0
}

fn read_timespec_pair(ptr: u64) -> Result<(u64, u64), i64> {
    let b = user_bytes(ptr, 32)?;
    let ts = |b: &[u8]| {
        let s = i64::from_le_bytes(b[0..8].try_into().unwrap()).max(0) as u64;
        let ns = i64::from_le_bytes(b[8..16].try_into().unwrap()).max(0) as u64;
        s.saturating_mul(1_000_000_000).saturating_add(ns.min(999_999_999))
    };
    Ok((ts(&b[0..16]), ts(&b[16..32])))
}

pub fn sys_timer_settime(id: u64, flags: u64, new: u64, old: u64) -> i64 {
    let (interval, mut value) = match read_timespec_pair(new) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let pid = task::current_pid();
    let mut st = STATE.lock();
    let Some(tm) = find(&mut st, pid, id as u32) else { return -err::EINVAL };
    if flags & TIMER_ABSTIME != 0 && value > 0 {
        let (s, ns) = super::clock_now(tm.clock);
        let clock = s * 1_000_000_000 + ns;
        // Already past: due at once.
        value = value.saturating_sub(clock).max(1);
    }
    let prev = arm(&mut st, pid, id as u32, value, interval);
    drop(st);
    write_pair(old, prev, 1)
}

pub fn sys_timer_gettime(id: u64, out: u64) -> i64 {
    let pid = task::current_pid();
    let mut st = STATE.lock();
    let Some(tm) = find(&mut st, pid, id as u32) else { return -err::EINVAL };
    let v = left(tm);
    drop(st);
    write_pair(out, v, 1)
}

pub fn sys_timer_getoverrun(id: u64) -> i64 {
    let pid = task::current_pid();
    let mut st = STATE.lock();
    find(&mut st, pid, id as u32).map_or(-err::EINVAL, |t| t.overrun as i64)
}

pub fn sys_timer_delete(id: u64) -> i64 {
    let pid = task::current_pid();
    let mut st = STATE.lock();
    let before = st.timers.len();
    st.timers.retain(|t| !(t.pid == pid && t.id == id as u32));
    if st.timers.len() == before { -err::EINVAL } else { 0 }
}
