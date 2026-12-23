//! Realtek 802.11ac/n Wi-Fi driver, PCIe cards (RTL8821CE, RTL8822BE,
//! RTL8822CE, RTL8723DE) and USB dongles (RTL8821CU/RTL8811CU,
//! RTL8822BU, RTL8822CU, RTL8723DU), not yet tried on hardware.
//!
//! What it does, each stage logged so that a run on the real card tells
//! how far it got:
//!
//!   1. maps the card's registers (the memory BAR), or finds the dongle's
//!      bulk endpoints (its registers are reached with vendor control
//!      requests, its packets go through the bulk endpoints);
//!   2. powers the card on (the chip's power sequence) and reads its eFuse:
//!      MAC address, RF type, calibration, transmit power;
//!   3. takes the firmware file from `system/firmware/rtw88` apart;
//!   4. loads the firmware through the reserved pages and the card's DMA
//!      (RTL8723DE: page by page through a register window), waits for it
//!      to run;
//!   5. the MAC: queues, buffer pages, H2C queue, timings, receive filter;
//!   6. the baseband and radio tables, the firmware told about the chip,
//!      the I/Q calibration (RTL8822CE: also the DAC calibration and the
//!      eFuse trims, on both radio paths; RTL8723DE: the radio's LC
//!      calibration, the calibration done by the driver, the antenna given
//!      to Wi-Fi);
//!   7. channel 1, our address;
//!   8. the receive worker and the interrupt (on USB a thread reading the
//!      bulk IN endpoint);
//!   9. the radio registered with the kernel (`wifi_register`), whose
//!      station does the rest.
//!
//! Left out: 40/80 MHz, rate control (fixed legacy rates), hardware
//! encryption (CCMP is done in software), Bluetooth coexistence (the
//! RTL8723DE keeps the shared antenna for Wi-Fi), power
//! tracking, the regulatory power limit tables, power saving, the RTL8822C
//! DPK, 5 GHz on the RTL8723DE (it has none); the RTL8822BE and RTL8822CE
//! send one stream on path A and receive on both.
//!
//! The registers, tables and sequences come from the Linux rtw88 driver,
//! Copyright(c) 2018-2019 Realtek Corporation, dual GPL-2.0/BSD-3-Clause
//! licence, used under BSD-3-Clause; the code is written anew. See
//! README.md.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use hw::{Dev, Fail, Usb};
use justdrv::usb::{endpoints, speed_name, EndpointDescriptor, UsbInterface, EP_BULK};
use justdrv::{DeviceInfo, Mmio, Pci, Status, BUS_USB, E_IO, E_NODEV, E_NOMEM, RES_MEMORY};
use rtw88_hw::{self as lib, Chip};

mod hw;
mod r8723d;
mod r8822b;
mod r8822c;
mod radio;

justdrv::driver! {
    name: "rtw88",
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
    let Some(chip) = Chip::from_pci(dev.vendor, dev.device) else { return E_NODEV };
    justdrv::info!(
        "stage 1: {} {:04x}:{:04x}, subsystem {:04x}:{:04x}, revision {:#x}",
        chip.name(),
        dev.vendor,
        dev.device,
        dev.subsystem_vendor,
        dev.subsystem,
        dev.revision
    );
    // The registers are in the second memory BAR (BAR 2), 64 KiB.
    let Some((n, bar)) = dev.resources.iter().enumerate().find(|(_, r)| r.kind == RES_MEMORY && r.size >= 0x10000) else {
        for (i, r) in dev.resources.iter().enumerate() {
            justdrv::warn!("  BAR {i}: kind {} base {:#x} size {:#x}", r.kind, r.base, r.size);
        }
        justdrv::warn!("stage 1 failed: no memory BAR of 64 KiB");
        return E_IO;
    };
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    let Some(bar_map) = Mmio::map(bar.base, (bar.size as usize).min(0x10000)) else { return E_NOMEM };
    justdrv::info!("stage 1: BAR {n} at {:#x} ({} KiB)", bar.base, bar.size >> 10);

    // 2. Power, eFuse.
    match Dev::new(bar_map, chip) {
        Ok(d) => bring_up(dev, d),
        Err(f) => failed(2, f),
    }
}

/// A USB dongle: the vendor interface with one bulk IN and one to four
/// bulk OUT endpoints (usb.c, rtw_usb_parse).
fn probe_usb(dev: &DeviceInfo) -> Status {
    let Some(chip) = Chip::from_usb(dev.vendor, dev.device) else { return E_NODEV };
    if dev.interface == 0 || dev.class != 0xff {
        return E_NODEV;
    }
    // SAFETY: the host controller driver keeps the interface alive while
    // the device exists.
    let iface: &'static UsbInterface = unsafe { &*(dev.interface as *const UsbInterface) };
    // SAFETY: as above.
    let config = unsafe { iface.config() };
    let eps: Vec<EndpointDescriptor> = endpoints(config, iface.number, 0).collect();
    let bulk_in: Vec<&EndpointDescriptor> = eps.iter().filter(|e| e.is_in() && e.kind() == EP_BULK).collect();
    let outs: Vec<(u8, u16)> = eps.iter().filter(|e| !e.is_in() && e.kind() == EP_BULK).map(|e| (e.address, e.packet_size())).collect();
    justdrv::info!(
        "stage 1: {} {:04x}:{:04x}, {}, {} bulk IN, {} bulk OUT endpoint(s)",
        chip.usb_name(),
        dev.vendor,
        dev.device,
        speed_name(iface.speed),
        bulk_in.len(),
        outs.len()
    );
    if bulk_in.len() != 1 || outs.is_empty() || outs.len() > 4 {
        justdrv::warn!("stage 1 failed: one bulk IN and one to four bulk OUT endpoints wanted");
        return E_NODEV;
    }
    match Dev::new_usb(Usb::new(iface, bulk_in[0].address, &outs, chip), chip) {
        Ok(d) => bring_up(dev, d),
        Err(f) => failed(2, f),
    }
}

/// Stages 2 (the log) to 9, the same on both buses.
fn bring_up(dev: &DeviceInfo, mut d: Dev) -> Status {
    let chip = d.chip;
    let e = d.efuse;
    if !lib::mac_valid(&e.mac) {
        justdrv::warn!("stage 2 failed: no MAC address in the eFuse ({})", mac_text(&e.mac));
        return E_IO;
    }
    justdrv::info!(
        "stage 2: powered on, cut {}, {} radio path(s), MAC {}, RFE type {}{}, package {}, crystal {:#x}",
        d.cut,
        d.paths,
        mac_text(&e.mac),
        e.rfe,
        if e.rfe_btg { " (antenna shared with Bluetooth)" } else { "" },
        e.pkg,
        e.xtal
    );

    // 3. The firmware file.
    let name = chip.firmware();
    let Some(fw) = justdrv::firmware(name) else {
        justdrv::warn!("stage 3 failed: {name} is not in system/firmware");
        return E_NODEV;
    };
    let parsed = if chip.wcpu_11n() { lib::fw_parse_11n(&fw) } else { lib::fw_parse(&fw) };
    let info = match parsed {
        Ok(i) => i,
        Err(e) => return failed(3, Fail(e, fw.len() as u32)),
    };
    justdrv::info!("stage 3: {name} ({} KiB), version {}.{}, {} sections", fw.len() >> 10, info.version, info.sub, info.count);

    // 4. The firmware runs.
    d.hci_setup();
    if let Err(f) = d.download_firmware(&fw) {
        return failed(4, f);
    }
    drop(fw);
    justdrv::info!("stage 4: firmware {}.{} running", d.fw_version.0, d.fw_version.1);

    // 5. The MAC.
    if let Err(f) = d.mac_init() {
        return failed(5, f);
    }
    justdrv::info!("stage 5: MAC set up ({} buffer pages for the queues)", d.fifo.pub_pages);

    // 6. Baseband, radio, the firmware told, calibration.
    let ops = d.phy_set_param();
    let mut told = true;
    // An 802.11n firmware is told nothing here (Linux skips both packets).
    if !chip.wcpu_11n() {
        for (what, sub, p) in [
            ("general info", lib::H2C_GENERAL_INFO, &lib::general_info(&d.fifo)[..]),
            ("PHY info", lib::H2C_PHYDM_INFO, &lib::phydm_info(e.rfe, d.cut, d.paths)[..]),
        ] {
            if let Err(f) = d.h2c_packet(sub, p) {
                justdrv::warn!("{what}: {} ({:#x})", f.0, f.1);
                told = false;
            }
        }
    }
    d.set_channel(1);
    let iqk = d.iqk();
    justdrv::info!(
        "stage 6: {ops} table steps, firmware told: {told}, I/Q calibration: {}",
        if iqk { "done" } else { "no answer (going on)" }
    );

    radio::start(dev, d, e.mac)
}
