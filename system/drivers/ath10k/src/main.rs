//! Qualcomm Atheros Wi-Fi 5 (QCA6174, QCA6164, QCA9377) PCIe driver, not
//! yet tried on a card.
//!
//! What it does, each stage logged so that a run on the real card tells
//! how far it got:
//!
//!   1. maps the card's registers (BAR 0);
//!   2. resets the chip (cold, then warm), wakes it, reads the chip id and
//!      picks the firmware directory;
//!   3. reads `firmware-6.bin` and `board-2.bin` from
//!      `system/firmware/ath10k` and takes them apart;
//!   4. tells the target its copy engine pipes (diagnostic window), asks
//!      the OTP for the board id, picks the board data;
//!   5. resets again and boots through BMI: the host interest settings,
//!      the board data, the OTP run, the firmware image, BMI done;
//!   6. the copy engines' receive rings and the interrupt; HTC up (the
//!      HTT and WMI services connected);
//!   7. WMI: service ready, init (the host memory the firmware asks for),
//!      ready (the MAC address); HTT: version, receive ring; the channel
//!      list; our station vdev;
//!   8. the worker thread (the interrupt and a 10 ms poll);
//!   9. the radio registered with the kernel (`wifi_register`), whose
//!      station does the rest.
//!
//! Left out: hardware encryption (CCMP is done in software by the
//! kernel), HT/VHT rates (legacy rates only), power saving, DFS channels,
//! the regulatory tables, the QCA988x/QCA99x0/QCA4019 families (other
//! firmware interfaces).
//!
//! The registers, structures and sequences come from the Linux ath10k
//! driver (pci.c, ce.c, bmi.c, core.c, htc.c, htt_*.c, wmi-tlv.c, mac.c),
//! Copyright (c) 2005-2011 Atheros Communications Inc., (c) 2011-2017
//! Qualcomm Atheros, Inc., (c) 2018-2019 The Linux Foundation, ISC
//! licence; the code is written anew. See README.md.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use ath10k_fw::{self as fw, bmi, hi, Chip};
use dev::{Dev, Fail};
use justdrv::{DeviceInfo, Mmio, Pci, Status, E_IO, E_NODEV, E_NOMEM, RES_MEMORY};

mod dev;
mod radio;

justdrv::driver! {
    name: "ath10k",
    version: "0.1.0",
    probe: probe,
}

pub(crate) fn mac_text(m: &[u8]) -> String {
    let mut s = String::new();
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

/// What the target is told before it boots: its pipes and the services
/// on them, no L1 power state, the IRAM banks, the PCIe configuration in
/// use; then its CPU woken.
fn init_config(d: &mut Dev) -> Result<(), Fail> {
    let pcie_state = d.diag_read32(hi::addr(hi::INTERCONNECT_STATE))?;
    if pcie_state == 0 {
        return Err(Fail("no PCIe state in the host interest area", 0));
    }
    let pipe_cfg = d.diag_read32(pcie_state + hi::PCIE_PIPE_CFG)?;
    if pipe_cfg == 0 {
        return Err(Fail("no pipe configuration address", pcie_state));
    }
    d.diag_write(pipe_cfg, &fw::target_pipe_config())?;
    let svc_map = d.diag_read32(pcie_state + hi::PCIE_SVC_TO_PIPE)?;
    if svc_map == 0 {
        return Err(Fail("no service map address", pcie_state));
    }
    d.diag_write(svc_map, &fw::service_to_pipe_map())?;
    let flags = d.diag_read32(pcie_state + hi::PCIE_CONFIG_FLAGS)?;
    d.diag_write32(pcie_state + hi::PCIE_CONFIG_FLAGS, flags & !hi::PCIE_CONFIG_FLAG_ENABLE_L1)?;
    let ea = d.diag_read32(hi::addr(hi::EARLY_ALLOC))?;
    d.diag_write32(hi::addr(hi::EARLY_ALLOC), ea | (hi::EARLY_ALLOC_MAGIC << 16) | hi::IRAM_BANKS)?;
    let f2 = d.diag_read32(hi::addr(hi::OPTION_FLAG2))?;
    d.diag_write32(hi::addr(hi::OPTION_FLAG2), f2 | hi::OPTION_FLAG2_USE_PCIE_CONFIG)?;
    let cc = d.r(fw::reg::CORE_CTRL);
    d.w(fw::reg::CORE_CTRL, cc | fw::reg::CORE_CTRL_CPU_INTR);
    Ok(())
}

/// A reset and the configuration: the target waits in its boot loader.
fn power_up(d: &mut Dev) -> Result<(), Fail> {
    d.reset()?;
    init_config(d)
}

/// The boot loader's version and type.
fn target_info(d: &mut Dev) -> Result<(u32, u32), Fail> {
    let r = d.bmi(&bmi::get_target_info(), true)?;
    Ok((fw::le32(&r, 0), fw::le32(&r, 4)))
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.vendor != 0x168c {
        return E_NODEV;
    }
    let Some(chip) = Chip::from_device(dev.device) else { return E_NODEV };
    justdrv::info!(
        "stage 1: card {:04x}:{:04x} ({}), subsystem {:04x}:{:04x}, revision {:#x}",
        dev.vendor,
        dev.device,
        chip.name(),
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
    let size = (bar.size as usize).min(0x200000);
    let Some(bar_map) = Mmio::map(bar.base, size) else { return E_NOMEM };
    justdrv::info!("stage 1: BAR {n} at {:#x} ({} KiB, {} KiB mapped)", bar.base, bar.size >> 10, size >> 10);

    // 2. Reset, chip id.
    let mut d = match Dev::new(bar_map) {
        Ok(d) => d,
        Err(f) => return failed(2, f),
    };
    if let Err(f) = d.wake() {
        return failed(2, f);
    }
    if let Err(f) = power_up(&mut d) {
        return failed(2, f);
    }
    let chip_id = d.chip_id();
    let rev = fw::chip_rev(chip_id);
    let dir = match chip.dir(rev) {
        Ok(p) => p,
        Err(w) => {
            justdrv::warn!("stage 2 failed: {w} (chip id {chip_id:#010x}): no firmware for it");
            return E_NODEV;
        }
    };
    justdrv::info!("stage 2: chip id {chip_id:#010x} (revision {rev}), reset, firmware from {dir}");

    // 3. The files.
    let fw_name = alloc::format!("{dir}/firmware-6.bin");
    let board_name = alloc::format!("{dir}/board-2.bin");
    let Some(fw_file) = justdrv::firmware(&fw_name) else {
        justdrv::warn!("stage 3 failed: {fw_name} is not in system/firmware");
        return E_NODEV;
    };
    let Some(board_file) = justdrv::firmware(&board_name) else {
        justdrv::warn!("stage 3 failed: {board_name} is not in system/firmware");
        return E_NODEV;
    };
    let image = match fw::parse_firmware(&fw_file) {
        Ok(f) => f,
        Err(w) => return failed(3, Fail(w, fw_file.len() as u32)),
    };
    if image.wmi_op != fw::WMI_OP_TLV || image.htt_op != fw::HTT_OP_TLV {
        justdrv::warn!("stage 3 failed: firmware speaks WMI {} / HTT {}, only TLV (4 / 3) is known", image.wmi_op, image.htt_op);
        return E_NODEV;
    }
    let board_list = match fw::boards(&board_file) {
        Ok(b) => b,
        Err(w) => return failed(3, Fail(w, board_file.len() as u32)),
    };
    justdrv::info!(
        "stage 3: firmware {} (image {} KiB, OTP {} KiB, features {:#x}), {} boards",
        image.version,
        image.image.len() >> 10,
        image.otp.len() >> 10,
        image.features,
        board_list.len()
    );

    // 4. The board: the OTP may know its id.
    let (bmi_version, bmi_type) = match target_info(&mut d) {
        Ok(v) => v,
        Err(f) => return failed(4, f),
    };
    let mut otp_ids = None;
    if !image.otp.is_empty() {
        let r = d.bmi_download(hi::APP_LOAD_ADDR, image.otp).and_then(|_| d.bmi_execute(hi::APP_LOAD_ADDR, bmi::PARAM_GET_BOARD_ID));
        match r {
            Ok(res) => otp_ids = bmi::otp_board_id(res),
            Err(Fail(w, v)) => justdrv::warn!("stage 4: OTP board id: {w} ({v:#010x})"),
        }
    }
    let names = fw::board_names(chip, dev.subsystem_vendor, dev.subsystem, otp_ids);
    let Some((board, exact)) = fw::pick_board(&board_list, &names, chip) else {
        justdrv::warn!("stage 4 failed: no board data for {}", names.last().map_or("", |s| s.as_str()));
        return E_NODEV;
    };
    if !exact {
        justdrv::warn!("stage 4: no board data named {}; using the first one of the chip", names.last().map_or("", |s| s.as_str()));
    }
    let board: Vec<u8> = board[..board.len().min(fw::BOARD_DATA_MAX)].to_vec();
    justdrv::info!("stage 4: boot loader {bmi_version:#010x} type {bmi_type}, OTP ids {otp_ids:?}, board data {} bytes", board.len());

    // 5. Boot.
    if let Err(f) = power_up(&mut d) {
        return failed(5, f);
    }
    if let Err(f) = boot(&mut d, &image, &board, dev.device) {
        return failed(5, f);
    }
    let decap_pad = !image.has(fw::FEATURE_NO_NWIFI_DECAP_4ADDR_PADDING);
    drop(board_list);
    drop(fw_file);
    drop(board_file);
    justdrv::info!("stage 5: firmware loaded and started");

    // 6. Copy engines and HTC.
    d.rx_start();
    d.irq_enable();
    if let Err(f) = d.htc_start() {
        if d.fw_crashed() {
            justdrv::warn!("stage 6: the firmware crashed");
        }
        return failed(6, f);
    }
    justdrv::info!(
        "stage 6: HTC up, {} credits of {} bytes, WMI endpoint {}, HTT endpoint {}",
        d.htc.credits,
        d.htc.credit_size,
        d.htc.wmi_eid,
        d.htc.htt_eid
    );

    radio::start(dev, d, decap_pad)
}

/// BMI: the settings, the board data, the OTP, the firmware, done.
fn boot(d: &mut Dev, image: &fw::Firmware<'_>, board: &[u8], device: u16) -> Result<(), Fail> {
    d.bmi_write32(hi::addr(hi::APP_HOST_INTEREST), hi::HTC_PROTOCOL_VERSION)?;
    let opt = d.bmi_read32(hi::addr(hi::OPTION_FLAG))?;
    d.bmi_write32(hi::addr(hi::OPTION_FLAG), opt | hi::OPTION_FLAG_SET)?;
    d.bmi_write32(hi::addr(hi::BE), 0)?;
    d.bmi_write32(hi::addr(hi::FW_SWAP), 0)?;
    // Some cards (the QCA6164) check that the PCI device id is here.
    d.bmi_write32(hi::addr(hi::HCI_UART_PWR_MGMT_PARAMS_EXT), device as u32)?;

    let board_addr = d.bmi_read32(hi::addr(hi::BOARD_DATA))?;
    if board_addr == 0 {
        return Err(Fail("no board data address", 0));
    }
    d.bmi_write(board_addr, board)?;
    d.bmi_write32(hi::addr(hi::BOARD_DATA_INITIALIZED), 1)?;

    if !image.otp.is_empty() {
        d.bmi_download(hi::APP_LOAD_ADDR, image.otp)?;
        let r = d.bmi_execute(hi::APP_LOAD_ADDR, 0)?;
        if r != 0 && !image.has(fw::FEATURE_IGNORE_OTP_RESULT) {
            return Err(Fail("the OTP failed", r));
        }
    }
    d.bmi_download(hi::APP_LOAD_ADDR, image.image)?;
    d.bmi_write32(hi::addr(hi::SERIAL_ENABLE), 0)?;
    d.bmi_write32(hi::addr(hi::DBG_UART_TXPIN), hi::UART_PIN)?;
    d.bmi(&bmi::done(), false)?;
    Ok(())
}
