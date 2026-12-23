//! The system journal on the disk, so that what happened before a crash can
//! still be read after it.
//!
//! The journal lives in memory (see [`crate::console::journal`]); a thread
//! adds what is new to `sys:/system/log/current.log` within two seconds.
//! At start-up the file of the last session becomes `previous.log`. A
//! session leaves the file `running` behind when it does not end by turning
//! off or restarting (the power went, the system stopped): then its log is
//! kept as `crash.log` too, until another crash, and the user is told.
//!
//! A kernel panic writes nothing by itself: what it holds may be broken. It
//! puts its message in the journal and leaves the thread here a moment to
//! save it ([`last_words`]), if the rest of the system still runs.

use crate::fs::{self, Path};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const DIR: &str = "sys:/system/log";
/// A session's file starts over from the journal in memory past this size.
const MAX: u64 = 1 << 20;
const EVERY_MS: u64 = 2000;

/// The thread writes the log of this session.
static KEPT: AtomicBool = AtomicBool::new(false);
/// Bytes of the journal on the disk.
static SAVED: AtomicU64 = AtomicU64::new(0);

fn file(name: &str) -> fs::Result<Path> {
    fs::abs(&format!("{DIR}/{name}"))
}

/// How the last session ended, when it was not by turning off.
struct Crash {
    /// The system stopped by itself (it left its message).
    panicked: bool,
}

/// Moves the last session's log away and starts this one's. None: the log
/// cannot be kept.
fn begin() -> fs::Result<Option<Crash>> {
    let dir = fs::abs(DIR)?;
    if !fs::exists(&dir) {
        fs::make_dir(&dir)?;
    }
    let (current, previous, running) = (file("current.log")?, file("previous.log")?, file("running")?);
    let mut crash = None;
    if fs::exists(&current) {
        if fs::exists(&previous) {
            fs::remove(&previous)?;
        }
        fs::rename(&current, &previous)?;
        if fs::exists(&running) {
            let log = fs::read_file(&previous)?;
            crash = Some(Crash { panicked: log.windows(PANIC_MARK.len()).any(|w| w == PANIC_MARK.as_bytes()) });
            fs::write_file(&file("crash.log")?, &log)?;
        }
    }
    fs::write_file(&running, b"")?;
    Ok(crash)
}

/// Text without the terminal's colours.
#[derive(Default)]
struct Plain {
    escape: bool,
}

impl Plain {
    fn take(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &b in bytes {
            match (self.escape, b) {
                (false, 0x1B) => self.escape = true,
                (false, _) => out.push(b),
                (true, b'@'..=b'Z' | b'a'..=b'z') => self.escape = false,
                (true, _) => {}
            }
        }
        out
    }
}

/// Starts keeping the journal, if the system is on a disk that can be
/// written (not on a live CD).
pub fn start() {
    if !fs::volume("sys").is_some_and(|v| v.on_disk() && !v.read_only()) {
        return;
    }
    let crash = match begin() {
        Ok(c) => c,
        Err(e) => {
            crate::warn!("log", "the log is not kept on the disk: {}", e.as_str());
            return;
        }
    };
    if let Some(c) = &crash {
        crate::warn!(
            "log",
            "the last session {}: its log is {DIR}/crash.log",
            if c.panicked { "crashed" } else { "did not end by turning off" }
        );
    }
    KEPT.store(true, Ordering::Release);
    crate::task::spawn("syslog", move || keep(crash));
}

fn keep(mut crash: Option<Crash>) {
    let mut plain = Plain::default();
    let mut size = 0;
    let mut failed = 0;
    while KEPT.load(Ordering::Acquire) {
        match save(&mut plain, &mut size) {
            Ok(()) => failed = 0,
            // The disk is full or gone: no use going on for ever (and what
            // the attempts log would be logged again).
            Err(_) if failed == 5 => return,
            Err(_) => failed += 1,
        }
        // Once the desktop has been there for a while: a notification during
        // the start-up is not seen.
        if crate::gui::active() && crate::gui::settings::get().setup_done && crate::time::uptime_ms() > 10_000 {
            if let Some(c) = crash.take() {
                let title = if c.panicked { "justOS si era bloccato" } else { "justOS non è stato spento" };
                crate::gui::notify(title, "Il giornale dell'ultima volta è in sys:/system/log/crash.log", "info");
            }
        }
        let mut waited = 0;
        while waited < EVERY_MS && !crate::console::panicked() {
            crate::task::sleep_ms(200);
            waited += 200;
        }
    }
}

/// Adds to the file what the journal has that it does not.
fn save(plain: &mut Plain, size: &mut u64) -> fs::Result<()> {
    let from = SAVED.load(Ordering::Relaxed);
    if crate::console::journal_end() == from {
        return Ok(());
    }
    let (new, to) = crate::console::journal_since(from);
    if to != from {
        let current = file("current.log")?;
        let mut text = plain.take(&new);
        if *size + text.len() as u64 > MAX {
            text = Plain::default().take(&crate::console::journal());
            *size = 0;
            fs::write_file(&current, &text)?;
        } else {
            fs::append_file(&current, &text)?;
        }
        *size += text.len() as u64;
        if crate::console::panicked() {
            fs::flush(&current);
        }
        SAVED.store(to, Ordering::Release);
    }
    Ok(())
}

/// The computer is about to turn off or restart: this session ended well.
/// (The volumes are flushed after this.)
pub fn stop() {
    if KEPT.swap(false, Ordering::AcqRel) {
        let _ = save(&mut Plain::default(), &mut 0);
        if let Ok(running) = file("running") {
            let _ = fs::remove(&running);
        }
    }
}

/// How a panic's line in the journal starts.
pub const PANIC_MARK: &str = "justOS stopped: ";

/// After a panic's message went to the journal: leaves the others a few
/// seconds to save it. `irq`: interrupts were on when it happened, so in a
/// thread that had no scheduler's or driver's lock, and it can wait like
/// any thread (the clock and the disks' interrupts are the first
/// processor's work, which may be this one). If not, only the other
/// processors can do something. Interrupts are off again at the end.
pub fn last_words(irq: bool) {
    if !KEPT.load(Ordering::Acquire) || !irq && crate::arch::smp::count() < 2 {
        return;
    }
    let end = crate::console::journal_end();
    // (A little in any case, for the desktop to stop drawing.)
    let done = |ms: u64| ms > 300 && SAVED.load(Ordering::Acquire) >= end;
    if irq {
        crate::arch::cpu::enable_irq();
        let start = crate::time::uptime_ms();
        loop {
            crate::task::sleep_ms(20);
            let ms = crate::time::uptime_ms() - start;
            if ms > 3000 || done(ms) {
                break;
            }
        }
        crate::arch::cpu::disable_irq();
        return;
    }
    for ms in 0..3000 {
        if done(ms) {
            break;
        }
        // Whoever unmaps memory waits for this processor too.
        crate::arch::smp::service();
        crate::time::spin_us(1000);
    }
}

/// A session's log: "previous" or "crash".
pub fn old(which: &str) -> Option<String> {
    let data = file(&format!("{which}.log")).and_then(|p| fs::read_file(&p)).ok()?;
    Some(String::from_utf8_lossy(&data).into_owned())
}
