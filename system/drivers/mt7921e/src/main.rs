//! MediaTek Wi-Fi 6, 6E and 7 (MT7921, MT7922, MT7920, MT7925) driver for
//! the PCIe cards and the USB dongles (MT7921U, MT7925U), not yet tried on
//! hardware.
//!
//! What it does, each stage logged so that a run on the real card tells
//! how far it got:
//!
//!   1. maps the card's registers (the first memory BAR), or finds the
//!      dongle's bulk endpoints;
//!   2. takes the card from its firmware (power ownership), reads the chip
//!      id, resets the Wi-Fi subsystem, sets up and starts the DMA rings
//!      (on USB: power on through a vendor request, the USB DMA set up);
//!   3. picks the ROM patch and RAM code out of `system/firmware/mediatek`
//!      and takes them apart;
//!   4. loads the patch and the RAM code and waits for the firmware to run;
//!   5. reads the card's MAC address (NIC capability);
//!   6. the eFuse calibration and the MAC's settings;
//!   7. the MAC and the radio on, the channels, our device (`radio`);
//!   8. the receive worker and the interrupt;
//!   9. the radio registered with the kernel (`wifi_register`), whose
//!      station does the rest.
//!
//! Left out: hardware scanning (the kernel's station tunes and listens
//! itself), hardware encryption (CCMP is done in software), rate control
//! (fixed legacy rates on the MT7921 family; the MT7925's firmware picks
//! the data rate among the legacy ones), HT/VHT/HE/EHT, multi-link, power
//! saving, DFS channels, 6 GHz, the regulatory CLC tables.
//!
//! The MT7925 speaks connac3 (its own register map, unified commands,
//! other descriptors): see `mt76_fw::c3`; which one is decided from the
//! PCI id, before the chip id can be read.
//!
//! The registers, structures and sequences come from the Linux mt76 driver
//! (mt7921/, mt7925/, mt792x_*, mt76_connac*), Copyright (C) 2016-2024
//! MediaTek Inc. and others, ISC licence; the code is written anew. See
//! README.md.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use dev::{Dev, Fail, UsbIo};
use justdrv::usb::{endpoints, speed_name, UsbInterface, EP_BULK};
use justdrv::{DeviceInfo, Mmio, Pci, Status, BUS_USB, E_IO, E_NODEV, E_NOMEM, RES_MEMORY};
use mt76_fw::{self as fw, cmd, reg};

mod dev;
mod radio;

justdrv::driver! {
    name: "mt7921e",
    version: "0.1.0",
    probe: probe,
}

pub(crate) fn mac_text(m: &[u8]) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    for (i, b) in m.iter().enumerate() {
        if i > 0 {
            s.push(':');
        }
        s.push_str(&alloc::format!("{b:02x}"));
    }
    s
}

fn failed(stage: u32, f: Fail) -> Status {
    justdrv::warn!("stage {stage} failed: {} ({:#010x})", f.0, f.1);
    E_IO
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.bus == BUS_USB {
        return probe_usb(dev);
    }
    if dev.vendor != 0x14c3 {
        return E_NODEV;
    }
    justdrv::info!(
        "stage 1: card {:04x}:{:04x}, subsystem {:04x}:{:04x}, revision {:#x}",
        dev.vendor,
        dev.device,
        dev.subsystem_vendor,
        dev.subsystem,
        dev.revision
    );
    let Some((n, bar)) = dev.resources.iter().enumerate().find(|(_, r)| r.kind == RES_MEMORY && r.size >= 0x100000) else {
        for (i, r) in dev.resources.iter().enumerate() {
            justdrv::warn!("  BAR {i}: kind {} base {:#x} size {:#x}", r.kind, r.base, r.size);
        }
        justdrv::warn!("stage 1 failed: no memory BAR of 1 MiB");
        return E_IO;
    };
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    // The MT7925's L1 window and its remap register lie past 1 MiB.
    let c3 = fw::Chip::connac3_device(dev.device);
    let size = (bar.size as usize).min(if c3 { 0x200000 } else { 0x100000 });
    let Some(bar_map) = Mmio::map(bar.base, size) else { return E_NOMEM };
    justdrv::info!("stage 1: BAR {n} at {:#x} ({} KiB, {} KiB mapped)", bar.base, bar.size >> 10, size >> 10);

    // 2. Ownership, chip, reset, DMA.
    match Dev::new(bar_map, size, c3) {
        Ok(d) => bring_up(dev, d),
        Err(f) => failed(2, f),
    }
}

/// Stages 1 and 2 on a USB dongle: two bulk IN and (up to) six bulk OUT
/// endpoints, as Linux wants them.
fn probe_usb(dev: &DeviceInfo) -> Status {
    let Some(c3) = fw::usb::from_usb(dev.vendor, dev.device) else { return E_NODEV };
    if dev.interface == 0 || dev.class != 0xff {
        return E_NODEV;
    }
    // SAFETY: the host controller driver keeps the interface alive while
    // the device exists.
    let iface: &'static UsbInterface = unsafe { &*(dev.interface as *const UsbInterface) };
    // SAFETY: as above.
    let config = unsafe { iface.config() };
    let eps: Vec<_> = endpoints(config, iface.number, 0).filter(|e| e.kind() == EP_BULK).collect();
    let ins: Vec<u8> = eps.iter().filter(|e| e.is_in()).map(|e| e.address).collect();
    let outs: Vec<u8> = eps.iter().filter(|e| !e.is_in()).map(|e| e.address).collect();
    justdrv::info!(
        "stage 1: USB dongle {:04x}:{:04x} ({}), {}, {} bulk IN, {} bulk OUT endpoint(s)",
        dev.vendor,
        dev.device,
        if c3 { "MT7925U" } else { "MT7921U" },
        speed_name(iface.speed),
        ins.len(),
        outs.len()
    );
    if ins.is_empty() || outs.len() < 2 {
        justdrv::warn!("stage 1 failed: one bulk IN and two bulk OUT endpoints at least wanted");
        return E_NODEV;
    }
    match Dev::new_usb(UsbIo::new(iface, &ins, &outs), c3) {
        Ok(d) => bring_up(dev, d),
        Err(f) => failed(2, f),
    }
}

/// Stages 2 (the log) to 9, the same on both buses.
fn bring_up(dev: &DeviceInfo, mut d: Dev) -> Status {
    let c3 = d.c3();
    let usb = d.is_usb();
    justdrv::info!(
        "stage 2: {} (id and revision {:#010x}), {}",
        d.chip.name(),
        d.rev,
        if usb { "powered on, USB DMA running" } else { "DMA rings running" }
    );

    // 3. The firmware files.
    let (patch_name, ram_name) = d.chip.firmware();
    let Some(patch) = justdrv::firmware(patch_name) else {
        justdrv::warn!("stage 3 failed: {patch_name} is not in system/firmware");
        return E_NODEV;
    };
    let Some(ram) = justdrv::firmware(ram_name) else {
        justdrv::warn!("stage 3 failed: {ram_name} is not in system/firmware");
        return E_NODEV;
    };
    justdrv::info!("stage 3: {patch_name} ({} KiB), {ram_name} ({} KiB)", patch.len() >> 10, ram.len() >> 10);

    // 4. The firmware runs. A dongle takes it with the download bit of
    // its USB DMA set.
    if usb {
        d.r.set(fw::usb::UDMA_TX_QSEL, fw::usb::FW_DL_EN);
    } else {
        if !c3 {
            d.r.wr(reg::SWDEF_MODE, 0);
        }
        if let Err(f) = d.driver_own() {
            return failed(4, f);
        }
    }
    let version = match d.load_firmware(&patch, &ram) {
        Ok(v) => v,
        Err(f) => return failed(4, f),
    };
    if usb {
        d.r.clear(fw::usb::UDMA_TX_QSEL, fw::usb::FW_DL_EN);
    }
    drop(patch);
    drop(ram);
    justdrv::info!("stage 4: firmware {version} running");

    // 5. The MAC address.
    let caps = if c3 { d.mcu(fw::c3::CHIP_CONFIG, &fw::c3::nic_capab(), true) } else { d.mcu(cmd::GET_NIC_CAPAB, &[], true) };
    let caps = match caps {
        Ok(c) => c,
        Err(f) => return failed(5, f),
    };
    let mac = if c3 { fw::c3::nic_mac(&caps) } else { fw::nic_mac(&caps) };
    let Some(mac) = mac else {
        justdrv::warn!("stage 5 failed: no MAC address in the NIC capability ({} bytes)", caps.len());
        return E_IO;
    };
    justdrv::info!("stage 5: MAC address {}", mac_text(&mac));

    // 6. Calibration from the eFuse, the MAC's settings.
    let efuse = if c3 { d.mcu(fw::c3::EFUSE_CTRL, &fw::c3::eeprom(), false) } else { d.mcu(cmd::EFUSE_BUFFER_MODE, &[0, 1, 0, 0], true) };
    if let Err(f) = efuse {
        return failed(6, f);
    }
    d.mac_init();
    justdrv::info!("stage 6: eFuse calibration and MAC settings");

    radio::start(dev, d, mac)
}
