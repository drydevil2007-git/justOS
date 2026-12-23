//! What makes the system tick: the PIT, or the first processor's local APIC
//! timer where the PIT gives no interrupts. That is so on Hyper-V's virtual
//! machines of generation 2, which have neither a PIT nor a PIC, and on PCs
//! whose firmware stops the PIT's clock to save power (many with Intel's
//! chipsets of 2018 and later).

use super::cpu::{self, cpuid, inb, outb};
use super::{apic, pic, pit};
use core::sync::atomic::{AtomicU32, Ordering};

/// The APIC timer's counts per millisecond when it makes the tick; 0 while
/// the PIT does.
static PER_MS: AtomicU32 = AtomicU32::new(0);

/// Starts the tick and turns interrupts on. Needs the memory manager.
pub fn start() {
    pic::unmask(0);
    cpu::enable_irq();
    // A port takes about a microsecond: the PIT gets some 50 ms, at least.
    for _ in 0..50_000 {
        if crate::time::ticks() != 0 {
            return;
        }
        inb(0x61);
    }
    pic::mask(0);
    let Some((per_ms, from)) = apic::enable().and_then(|_| rate()) else {
        crate::console::early("no timer: neither the PIT nor the local APIC's works\n");
        return;
    };
    crate::info!("time", "the PIT is off: the local APIC's timer ticks instead ({} kHz, from {from})", per_ms);
    PER_MS.store(per_ms, Ordering::Relaxed);
    apic::timer_start(super::smp::VEC_TIMER, (per_ms / 16).max(1));
}

/// The first processor's APIC timer, for the other processors' (with the
/// divider at 16), when it cannot be measured because it is the tick.
pub fn apic_per_ms() -> Option<u32> {
    match PER_MS.load(Ordering::Relaxed) {
        0 => None,
        k => Some((k / 16).max(1)),
    }
}

/// Stops the APIC's tick (the PIT's is held back at the PIC).
pub fn pause() {
    if apic_per_ms().is_some() {
        apic::timer_stop();
    }
}

/// After [`pause`], or after sleep reset everything.
pub fn resume() {
    match apic_per_ms() {
        Some(n) => apic::timer_start(super::smp::VEC_TIMER, n),
        None => pit::init(),
    }
}

/// How fast the APIC timer counts before the divider, in kHz, and who says.
fn rate() -> Option<(u32, &'static str)> {
    if let Some(hz) = super::hyperv::apic_hz() {
        return Some(((hz / 1000) as u32, "Hyper-V"));
    }
    let khz = crystal_khz();
    if khz != 0 {
        return Some((khz, "CPUID"));
    }
    rtc_khz().map(|k| (k, "the clock"))
}

/// Intel from Skylake on: the timer runs on the crystal CPUID describes.
fn crystal_khz() -> u32 {
    let max = cpuid(0, 0).eax;
    if max < 0x15 {
        return 0;
    }
    let r = cpuid(0x15, 0);
    if r.eax == 0 || r.ebx == 0 {
        return 0;
    }
    if r.ecx != 0 {
        return r.ecx / 1000;
    }
    // Skylake and Kaby Lake leave the crystal out, but tell the processor's
    // base frequency, which is the time stamp counter's.
    if max < 0x16 {
        return 0;
    }
    let base_mhz = (cpuid(0x16, 0).eax & 0xFFFF) as u64;
    (base_mhz * 1000 * r.eax as u64 / r.ebx as u64) as u32
}

/// Measured over a second of the CMOS clock.
fn rtc_khz() -> Option<u32> {
    let second = || {
        outb(0x70, 0);
        inb(0x71)
    };
    let next = || {
        let was = second();
        // No clock reads as all ones. The limit is for one that stands
        // still: two port accesses take 2 us, on an emulator far less.
        was != 0xFF && (0..20_000_000).any(|_| second() != was)
    };
    if !next() {
        return None;
    }
    let used = apic::timer_measure(next)?;
    Some((used as u64 * 16 / 1000) as u32).filter(|&k| k >= 16)
}
