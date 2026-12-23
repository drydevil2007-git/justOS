//! Intel controllers: loading the firmware through the bootloader (the
//! file logic is in `intel.rs`, the `bt_intel` library).

use crate::Bt;
use alloc::string::String;
use alloc::vec::Vec;
use bt_intel as ibt;
use core::ffi::c_void;
use core::sync::atomic::{AtomicU32, Ordering};
use justdrv::{Status, E_GONE, E_IO, E_TIMEOUT, HCI_COMMAND, HCI_EVENT};

/// Resets after a failed download, and how many there may be.
static RESETS: AtomicU32 = AtomicU32::new(0);
const MAX_RESETS: u32 = 3;

/// Reads the bulk endpoint while the bootloader runs: it sends events there
/// too.
unsafe extern "C" fn bulk_events(ctx: *mut c_void) {
    // SAFETY: the leaked Bt.
    let bt = unsafe { &*(ctx as *const Bt) };
    let mut buf = alloc::vec![0u8; 1024];
    let mut pending: Vec<u8> = Vec::new();
    while bt.bootloader.load(Ordering::Acquire) && !bt.dead.load(Ordering::Acquire) {
        // SAFETY: the interface of a present device; afterwards E_GONE.
        let n = unsafe { (bt.iface.transfer)(bt.iface.ctx, bt.ep_in, buf.as_mut_ptr(), buf.len() as u32, 200) };
        if n > 0 {
            pending.extend_from_slice(&buf[..n as usize]);
            while pending.len() >= 2 && pending.len() >= 2 + pending[1] as usize {
                let ev: Vec<u8> = pending.drain(..2 + pending[1] as usize).collect();
                bt.deliver(HCI_EVENT, ev);
            }
        } else if n == E_GONE {
            break;
        } else if n != 0 && n != E_TIMEOUT {
            // SAFETY: as above.
            unsafe { (bt.iface.clear_halt)(bt.iface.ctx, bt.ep_in) };
            justdrv::sleep_ms(20);
        }
    }
    bt.bl_reader.store(false, Ordering::Release);
}

/// A firmware file, following linux-firmware's links.
fn load(name: &str) -> Option<(String, Vec<u8>)> {
    if let Some(f) = justdrv::firmware(name) {
        return Some((name.into(), f));
    }
    let links = justdrv::firmware("intel/LINKS")?;
    let links = core::str::from_utf8(&links).ok()?;
    let target = alloc::format!("intel/{}", ibt::resolve_link(links, name)?);
    justdrv::firmware(&target).map(|f| (target, f))
}

impl Bt {
    /// Waits for vendor event `code`; its parameters after the code.
    fn wait_vendor(&self, code: u8, ms: u64) -> Option<Vec<u8>> {
        let until = justdrv::time_ms() + ms;
        loop {
            while let Some(ev) = self.vendor_events.lock().pop_front() {
                if ev.len() >= 3 && ev[2] == code {
                    return Some(ev[3..].to_vec());
                }
            }
            let now = justdrv::time_ms();
            if now >= until || self.dead.load(Ordering::Acquire) {
                return None;
            }
            self.setup_wake.wait((until - now).min(50));
        }
    }

    fn secure_send(&self, kind: u8, data: &[u8]) -> Result<(), Status> {
        for piece in data.chunks(252) {
            let mut p = Vec::with_capacity(1 + piece.len());
            p.push(kind);
            p.extend_from_slice(piece);
            let r = self.command(ibt::OP_SECURE_SEND, &p)?;
            if r.first().is_some_and(|&s| s != 0) {
                return Err(E_IO);
            }
        }
        Ok(())
    }

    /// Intel Reset. In the bootloader it never completes as a command:
    /// what follows it (the bootup event, or the device coming back) counts.
    fn intel_reset(&self, params: &[u8; 8]) {
        let mut cmd = ibt::OP_RESET.to_le_bytes().to_vec();
        cmd.push(params.len() as u8);
        cmd.extend_from_slice(params);
        let _ = self.send(HCI_COMMAND, &cmd);
    }

    /// Sends a firmware file and boots it. `version` is what the chip
    /// reports wanting or having: an equal file is not sent again.
    fn intel_download(&self, name: &str, variant: u8, sbe: u8, version: (u8, u8, u8)) -> Result<(), String> {
        let file = load(name).ok_or_else(|| alloc::format!("firmware {name} missing in sys:/system/firmware"))?;
        let r = self.intel_boot(file, variant, sbe, version);
        // As Linux does, a reset takes the chip back to its bootloader: it
        // comes back as a new device, and is set up again. Not for ever.
        if r.is_err() && !self.dead.load(Ordering::Acquire) && RESETS.fetch_add(1, Ordering::AcqRel) < MAX_RESETS {
            justdrv::warn!("Intel Bluetooth: resetting the chip to load the firmware again");
            self.intel_reset(&[1, 1, 1, 0, 0, 0, 0, 0]);
            justdrv::sleep_ms(150);
        }
        r
    }

    fn intel_boot(&self, (path, fw): (String, Vec<u8>), variant: u8, sbe: u8, version: (u8, u8, u8)) -> Result<(), String> {
        let (boot_addr, file_ver) = ibt::file_version(&fw).unwrap_or((0, (0, 0, 0)));
        self.vendor_events.lock().clear();
        if file_ver == version && version != (0, 0, 0) {
            // As in Linux: the chip has this version loaded; only boot it.
            justdrv::info!("Intel Bluetooth: {path} already loaded");
        } else {
            let plan = ibt::download_plan(&fw, variant, sbe).map_err(|e| alloc::format!("{path}: {e}"))?;
            justdrv::info!("Intel Bluetooth: loading {path} ({} bytes, version {}-{}.{})", fw.len(), file_ver.0, file_ver.1, file_ver.2);
            for (kind, range) in plan {
                self.secure_send(kind, &fw[range]).map_err(|e| alloc::format!("secure send failed ({})", justdrv::status_name(e)))?;
            }
            match self.wait_vendor(ibt::EV_SECURE_SEND_RESULT, 5000) {
                Some(r) if r.first() == Some(&0) => {}
                Some(r) => return Err(alloc::format!("the bootloader refused {path} (result {:#x})", r.first().copied().unwrap_or(0))),
                None => return Err(String::from("no answer after the download")),
            }
        }
        self.intel_reset(&ibt::reset_params(boot_addr));
        if self.wait_vendor(ibt::EV_BOOTUP, 5000).is_none() {
            return Err(String::from("the firmware did not start"));
        }
        Ok(())
    }

    fn intel_ddc(&self, name: &str) {
        let Some((path, ddc)) = load(name) else { return };
        let Some(records) = ibt::ddc_records(&ddc) else {
            justdrv::warn!("Intel Bluetooth: {path} is malformed");
            return;
        };
        for r in records {
            if self.command(ibt::OP_WRITE_DDC, r).is_err() {
                justdrv::warn!("Intel Bluetooth: Write DDC failed");
                return;
            }
        }
        justdrv::info!("Intel Bluetooth: {path} applied");
    }

    /// Starts the firmware if the chip is in its bootloader. Returns the
    /// chip's name.
    pub(crate) fn intel_setup(&'static self) -> &'static str {
        // The bootloader may answer on the bulk endpoint: read it first.
        self.bootloader.store(true, Ordering::Release);
        self.bl_reader.store(true, Ordering::Release);
        if justdrv::spawn("btusb-intel", bulk_events, self as *const Bt as *mut c_void) < 0 {
            self.bl_reader.store(false, Ordering::Release);
        }
        let name = match self.command(ibt::OP_READ_VERSION, &[0xFF]) {
            Err(_) => {
                justdrv::warn!("Intel Bluetooth: no answer to Read Version");
                "Bluetooth"
            }
            Ok(ret) => self.intel_name(&ret),
        };
        self.bootloader.store(false, Ordering::Release);
        let until = justdrv::time_ms() + 1000;
        while self.bl_reader.load(Ordering::Acquire) && justdrv::time_ms() < until {
            justdrv::sleep_ms(10);
        }
        name
    }

    fn intel_name(&self, ret: &[u8]) -> &'static str {
        match self.intel_start(ret) {
            Ok(n) => n,
            Err((n, e)) => {
                justdrv::warn!("Intel Bluetooth: {e}; the controller may not work");
                n
            }
        }
    }

    fn intel_start(&self, ret: &[u8]) -> Result<&'static str, (&'static str, String)> {
        // Legacy bootloader chips answer the old way, or are read that way.
        let legacy = match ibt::parse_legacy(ret) {
            Some(l) => Some(l),
            None => {
                let v = ibt::parse_tlv(ret).ok_or(("Bluetooth", String::from("unreadable version")))?;
                if ibt::hw_platform(v.cnvi_bt) != 0x37 {
                    return Err(("Bluetooth", alloc::format!("unknown platform {:#x}", ibt::hw_platform(v.cnvi_bt))));
                }
                match ibt::hw_variant(v.cnvi_bt) {
                    0x11..=0x14 => {
                        let r = self.command(ibt::OP_READ_VERSION, &[]).map_err(|_| ("Bluetooth", String::from("no legacy version")))?;
                        Some(ibt::parse_legacy(&r).ok_or(("Bluetooth", String::from("unreadable legacy version")))?)
                    }
                    _ => return self.intel_tlv(v),
                }
            }
        };
        let l = legacy.unwrap_or(ibt::Legacy { hw_variant: 0, hw_revision: 0, fw_variant: 0, fw_revision: 0, build: (0, 0, 0) });
        let chip = match l.hw_variant {
            0x07 | 0x08 => "Wireless 7260/7265",
            0x0b => "Wireless 8260",
            0x0c => "Wireless 8265",
            0x11 => "Wireless-AC 9560",
            0x12 => "Wireless-AC 9260",
            0x13 => "Wi-Fi 6 AX201",
            0x14 => "Wi-Fi 6 AX200",
            _ => "Bluetooth",
        };
        if matches!(l.hw_variant, 0x07 | 0x08) {
            // ROM chips: they run without a patch.
            return Ok(chip);
        }
        if l.fw_variant == 0x23 {
            justdrv::info!("Intel {chip}: firmware already running");
            return Ok(chip);
        }
        let params = self.command(ibt::OP_READ_BOOT_PARAMS, &[]).ok().and_then(|r| ibt::boot_params(&r));
        let Some((revid, limited)) = params else {
            return Err((chip, String::from("no boot parameters")));
        };
        if limited {
            return Err((chip, String::from("limited CCE loading is not supported")));
        }
        let fw = ibt::fw_name_legacy(&l, revid, "sfi").ok_or((chip, String::from("unknown variant")))?;
        self.intel_download(&fw, l.hw_variant, 0, l.build).map_err(|e| (chip, e))?;
        if let Some(ddc) = ibt::fw_name_legacy(&l, revid, "ddc") {
            self.intel_ddc(&ddc);
        }
        justdrv::info!("Intel {chip}: firmware running");
        Ok(chip)
    }

    fn intel_tlv(&self, mut v: ibt::Tlv) -> Result<&'static str, (&'static str, String)> {
        let variant = ibt::hw_variant(v.cnvi_bt);
        let chip = match variant {
            0x17 => "Wi-Fi 6E AX210/AX211",
            0x18 | 0x19 | 0x1b => "Wi-Fi 6E",
            0x1c..=0x1e => "Wi-Fi 7 BE200/BE201",
            0x1f..=0x23 => "Wi-Fi 7",
            _ => return Err(("Bluetooth", alloc::format!("unknown variant {variant:#x}"))),
        };
        // Up to two steps: the intermediate loader (IML), then the firmware.
        for _ in 0..2 {
            if v.img_type == ibt::IMG_OPERATIONAL {
                break;
            }
            let fw = ibt::fw_name_tlv(&v, "sfi");
            self.intel_download(&fw, variant, v.sbe_type, v.min_fw).map_err(|e| (chip, e))?;
            let r = self.command(ibt::OP_READ_VERSION, &[0xFF]).map_err(|_| (chip, String::from("no version after boot")))?;
            v = ibt::parse_tlv(&r).ok_or((chip, String::from("unreadable version after boot")))?;
        }
        if v.img_type != ibt::IMG_OPERATIONAL {
            return Err((chip, String::from("the firmware did not reach operational mode")));
        }
        self.intel_ddc(&ibt::fw_name_tlv(&v, "ddc"));
        justdrv::info!("Intel {chip}: firmware running, build {}-{}.{}", v.min_fw.0, v.min_fw.1, v.min_fw.2);
        Ok(chip)
    }
}
