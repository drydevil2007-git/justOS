//! justOS driver for Qualcomm Wi-Fi 6 cards on PCI Express (QCA6390,
//! WCN6855).
//!
//! The card is a computer of its own: MHI loads its firmware (mhi.rs), QMI
//! gives that memory, board data and the word to start (qmi.rs), rings and
//! copy engines carry what follows (hif.rs, dp.rs), and WMI makes a
//! station of it (radio.rs). Each stage says in the log how it went, so
//! that a report from a real computer tells where it stopped.
//!
//! The sequences follow the Linux ath11k driver (The Linux Foundation,
//! Qualcomm Innovation Center, BSD-3-Clause-Clear licence); written again
//! in Rust, no code copied.
#![no_std]
#![no_main]

extern crate alloc;

mod dev;
mod dp;
mod hif;
mod mhi;
mod qmi;
mod radio;

use alloc::boxed::Box;
use alloc::string::String;
use ath11k_fw::hal::Chip;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, Ordering};
use dev::{Dev, Fail};
use justdrv::{DeviceInfo, Event, Mmio, Pci, Status, E_IO, E_NODEV, RES_MEMORY};

justdrv::driver! { name: "ath11k", version: "0.2.0", probe: probe, }

/// What the interrupt handler touches: nothing of the card.
pub(crate) struct Irq {
    pub(crate) wake: Event,
    pub(crate) attached: AtomicBool,
}

unsafe extern "C" fn c_irq(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Irq.
    unsafe { &*(ctx as *const Irq) }.wake.signal();
}

pub(crate) fn mac_text(m: &[u8; 6]) -> String {
    alloc::format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// The address and data of the card's message interrupt, as the kernel set
/// them: the rings are given the same.
fn msi(pci: &Pci) -> Option<(u64, u32)> {
    let c = pci.find_capability(5, 0)?;
    let wide = pci.read16(c + 2) & 0x80 != 0;
    let hi = if wide { pci.read32(c + 8) } else { 0 };
    let data = pci.read16(c + if wide { 12 } else { 8 });
    Some((u64::from(pci.read32(c + 4)) | u64::from(hi) << 32, u32::from(data)))
}

/// The link's low power states off: the card's loader does not stand them.
fn no_aspm(pci: &Pci) {
    if let Some(c) = pci.find_capability(0x10, 0) {
        let v = pci.read16(c + 0x10);
        pci.write16(c + 0x10, v & !3);
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    let (chip, name) = match (dev.vendor, dev.device) {
        (0x17cb, 0x1101) => (Chip::Qca6390, "QCA6390"),
        (0x17cb, 0x1103) => (Chip::Wcn6855, "WCN6855"),
        (0x17cb, 0x1104) => {
            justdrv::warn!("QCN9074: its rings and pipes are others, not written");
            return E_NODEV;
        }
        _ => return E_NODEV,
    };
    match start(dev, chip, name) {
        Ok(s) => s,
        Err(Fail(w, v)) => {
            justdrv::warn!("{name}: {w} ({v:#010x})");
            E_IO
        }
    }
}

fn start(dev: &DeviceInfo, chip: Chip, name: &str) -> Result<Status, Fail> {
    let file = |f: &str| justdrv::firmware(&alloc::format!("ath11k/{name}/hw2.0/{f}"));
    let bar = dev.resources.iter().find(|r| r.kind == RES_MEMORY && r.size >= 0x10_0000).ok_or(Fail("no memory BAR", 0))?;
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    let m = Mmio::map(bar.base, bar.size as usize).ok_or(Fail("cannot map BAR 0", bar.size as u32))?;
    let mut d = Dev { m, pci, chip, msi: None };
    let (major, minor) = d.hw_version();
    justdrv::info!("stage 1: {name}, hardware {major}.{minor:#x}");
    if chip == Chip::Wcn6855 && (major != 2 || !matches!(minor, 0 | 1 | 0x10 | 0x11)) {
        return Err(Fail("this revision has other firmware", major << 8 | minor));
    }
    let image = file("amss.bin").ok_or(Fail("no firmware file amss.bin", 0))?;
    let files = qmi::Files {
        board: file("board-2.bin").ok_or(Fail("no firmware file board-2.bin", 0))?,
        m3: file("m3.bin").ok_or(Fail("no firmware file m3.bin", 0))?,
        regdb: if chip == Chip::Wcn6855 { file("regdb.bin") } else { None },
    };

    d.sw_reset();
    no_aspm(&pci);
    let irq: &'static Irq = Box::leak(Box::new(Irq { wake: Event::new(), attached: AtomicBool::new(false) }));
    if justdrv::irq_attach_msi(dev.id, c_irq, irq as *const Irq as *mut c_void) >= 0 {
        irq.attached.store(true, Ordering::Relaxed);
        d.msi = msi(&pci);
    }

    // A step that fails stops the card before its memory is freed.
    let stop = |f: Fail| {
        d.stop();
        f
    };
    let mut boot = mhi::Mhi::new(d)?;
    boot.boot(&image).map_err(stop)?;
    drop(image);
    let mut fw = qmi::Wlfw::new(boot);
    let ids = [dev.vendor, dev.device, pci.read16(0x2c), pci.read16(0x2e)];
    fw.bring_up(chip, ids, &files).map_err(stop)?;
    drop(files);
    fw.wlan_on().map_err(stop)?;
    justdrv::info!("stage 4: Wi-Fi firmware started");
    let mut hif = hif::Hal::new(d).and_then(hif::Hif::new).map_err(stop)?;
    let dp = dp::Dp::new(&hif.h).map_err(stop)?;
    dp.tid_map(&hif.h);
    hif.connect_all().map_err(stop)?;
    justdrv::info!("stage 5: message pipes up, WMI on endpoint {}, HTT on {}", hif.wmi_eid, hif.htt_eid);
    Ok(radio::start(dev, irq, hif, dp, fw))
}
