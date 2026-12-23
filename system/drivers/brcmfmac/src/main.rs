//! justOS driver for Broadcom (now Infineon) FullMAC Wi-Fi cards on PCI
//! Express: BCM43602, BCM4350, BCM4356, BCM4358, BCM43570, BCM4366, BCM4371.
//!
//! The firmware on the card is the station: it scans, joins and encrypts.
//! pcie.rs starts it, rings.rs talks to it, radio.rs translates between it
//! and justOS's own station, which keeps the password and the key exchange.
//! Each stage says in the log how it went, so that a report from a real
//! computer tells where it stopped.
//!
//! The sequences follow the Linux brcmfmac driver (Broadcom Corporation,
//! ISC licence); written again in Rust, no code copied.
#![no_std]
#![no_main]

extern crate alloc;

mod pcie;
mod radio;
mod rings;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};
use justdrv::{DeviceInfo, Event, Mmio, Pci, Status, E_IO, RES_MEMORY};
use pcie::{Card, Fail};

justdrv::driver! { name: "brcmfmac", version: "0.2.0", probe: probe, }

/// What the interrupt handler touches: nothing of the card, whose window
/// belongs to the threads.
pub(crate) struct Irq {
    pub(crate) wake: Event,
    pub(crate) attached: AtomicBool,
}

unsafe extern "C" fn c_irq(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Irq.
    unsafe { &*(ctx as *const Irq) }.wake.signal();
}

pub(crate) fn mac_text(m: &[u8; 6]) -> String {
    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

fn probe(dev: &DeviceInfo) -> Status {
    match start(dev) {
        Ok(s) => s,
        Err(Fail(w, v)) => {
            justdrv::warn!("{:04x}:{:04x}: {w} ({v:#x})", dev.vendor, dev.device);
            E_IO
        }
    }
}

fn start(dev: &DeviceInfo) -> Result<Status, Fail> {
    // Two regions: the window on the chip's bus, and its memory.
    let mut bars = dev.resources.iter().filter(|r| r.kind == RES_MEMORY);
    let (Some(regs), Some(tcm)) = (bars.next(), bars.next()) else { return Err(Fail("two memory regions expected", 0)) };
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    let map = |base: u64, size: u64| Mmio::map(base, size as usize).ok_or(Fail("cannot map the card", size as u32));
    if regs.size < 0x1000 {
        return Err(Fail("the first region is too small", regs.size as u32));
    }
    let size = tcm.size.min(16 << 20);
    let mut card = Card::new(pci, map(regs.base, regs.size)?, map(tcm.base, size)?, size)?;
    let (chip, rev) = (card.chip, card.rev);
    let chip_name = if chip > 0x9999 || chip < 0x4000 { format!("BCM{chip}") } else { format!("BCM{chip:x}") };
    justdrv::info!("stage 1: {chip_name} revision {rev}, {} cores", card.core_count());

    let name = brcm_fw::chip::firmware_name(chip, rev).ok_or(Fail("no firmware may be distributed for this chip", chip))?;
    let file = |ext: &str| justdrv::firmware(&format!("brcm/brcmfmac{name}-pcie.{ext}"));
    let Some(fw) = file("bin") else {
        justdrv::warn!("{chip_name}: no firmware file brcm/brcmfmac{name}-pcie.bin");
        return Ok(E_IO);
    };
    // Most cards carry their own settings; the file is for the others.
    let nvram = file("txt").map(|t| brcm_fw::chip::nvram(&t)).unwrap_or_default();
    let clm = file("clm_blob");

    let irq: &'static Irq = Box::leak(Box::new(Irq { wake: Event::new(), attached: AtomicBool::new(false) }));
    let shared = card.boot(&fw, &nvram)?;
    drop(fw);
    justdrv::info!("stage 2: firmware started, {} KiB of memory, {} bytes of settings", card.ram_size() >> 10, nvram.len());
    // The line of the interrupt would need its handler to touch the card:
    // messages, or the timer.
    if justdrv::irq_attach_msi(dev.id, c_irq, irq as *const Irq as *mut c_void) >= 0 {
        irq.attached.store(true, Ordering::Relaxed);
    }
    let r = rings::Rings::new(card, shared)?;
    justdrv::info!("stage 3: rings up, protocol {}, pointers in {}", r.version, if r.host_index { "our memory" } else { "the card's" });
    Ok(radio::start(dev, irq, r, clm.as_deref()))
}
