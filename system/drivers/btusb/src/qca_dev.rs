//! Qualcomm Atheros controllers: loading the rampatch and the settings
//! (the file logic is in `qca.rs`, in the `bt_intel` library).

use crate::Bt;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use bt_intel::qca::{self, Plan, Version};
use justdrv::usb::*;
use justdrv::{Status, E_IO};

/// A firmware file, following linux-firmware's links.
fn load(name: &str) -> Option<(String, Vec<u8>)> {
    if let Some(f) = justdrv::firmware(name) {
        return Some((name.into(), f));
    }
    let links = justdrv::firmware("qca/LINKS")?;
    let links = core::str::from_utf8(&links).ok()?;
    let target = format!("qca/{}", qca::resolve_link(links, name)?);
    justdrv::firmware(&target).map(|f| (target, f))
}

impl Bt {
    /// A vendor IN request without parameters: what the chip answers.
    fn qca_request(&self, req: u8, len: usize) -> Result<Vec<u8>, Status> {
        let mut buf = alloc::vec![0u8; len];
        let setup = Setup::new(TYPE_VENDOR | DIR_IN | RECIP_DEVICE, req, 0, 0, len as u16);
        // SAFETY: the interface of a present device; `buf` holds `len` bytes.
        let r = unsafe { (self.iface.control)(self.iface.ctx, &setup, buf.as_mut_ptr(), 1000) };
        if r < 0 {
            return Err(r);
        }
        buf.truncate(r as usize);
        Ok(buf)
    }

    fn qca_version(&self) -> Result<Version, Status> {
        let b = self.qca_request(qca::REQ_GET_TARGET_VERSION, qca::VERSION_LEN)?;
        Version::parse(&b).ok_or(E_IO)
    }

    /// Sends a file: its header as a control request, the rest in pieces on
    /// the bulk endpoint.
    fn qca_download(&self, fw: &[u8], hdr: usize) -> Result<(), String> {
        let hdr = hdr.min(fw.len());
        let mut head = fw[..hdr].to_vec();
        let setup = Setup::new(TYPE_VENDOR | RECIP_DEVICE, qca::REQ_DFU_DOWNLOAD, 0, 0, hdr as u16);
        // SAFETY: as above; `head` holds `hdr` bytes.
        let r = unsafe { (self.iface.control)(self.iface.ctx, &setup, head.as_mut_ptr(), 1000) };
        if r < 0 {
            return Err(format!("header refused ({})", justdrv::status_name(r)));
        }
        // The bulk endpoint needs time to switch from ACL to download.
        justdrv::sleep_ms(20);
        let mut sent = hdr;
        for piece in fw[hdr..].chunks(qca::DFU_PACKET_LEN) {
            let mut buf = piece.to_vec();
            // SAFETY: as above; `buf` holds the piece.
            let n = unsafe { (self.iface.transfer)(self.iface.ctx, self.ep_out, buf.as_mut_ptr(), buf.len() as u32, 3000) };
            if n < 0 {
                return Err(format!("body lost at {sent} of {} ({})", fw.len(), justdrv::status_name(n)));
            }
            if n as usize != piece.len() {
                return Err(format!("short write at {sent} of {}", fw.len()));
            }
            sent += piece.len();
        }
        Ok(())
    }

    /// Loads what the chip still needs: its name, empty if it does not
    /// answer as a Qualcomm chip.
    pub(crate) fn qca_setup(&self) -> String {
        let v = match self.qca_version() {
            Ok(v) => v,
            Err(e) => {
                justdrv::warn!("Qualcomm Bluetooth: no version ({})", justdrv::status_name(e));
                return String::new();
            }
        };
        let chip = match qca::plan(v.rom) {
            Plan::Load(c) => c,
            Plan::Ready => {
                justdrv::info!("Qualcomm Bluetooth ROM {:#x}: no files needed", v.rom);
                return format!("Qualcomm {:x}", v.rom);
            }
            Plan::Unknown => {
                justdrv::warn!("Qualcomm Bluetooth ROM {:#x}: chip not known", v.rom);
                return String::new();
            }
        };
        let name = chip.name;
        let status = match self.qca_request(qca::REQ_CHECK_STATUS, 1) {
            Ok(s) if !s.is_empty() => s[0],
            _ => {
                justdrv::warn!("{name}: no status");
                return name.into();
            }
        };
        justdrv::info!("{name}: ROM {:#x}, patch {:#x}, status {status:#04x}", v.rom, v.patch);
        if status & qca::PATCH_UPDATED == 0 {
            let file = qca::rampatch_name(v.rom);
            let Some((file, fw)) = load(&file) else {
                justdrv::warn!("{name}: no {file}");
                return name.into();
            };
            if let Err(e) = qca::rampatch_fits(&fw, chip, &v) {
                justdrv::warn!("{name}: {file} does not fit: {e}");
                return name.into();
            }
            justdrv::info!("{name}: loading {file} ({} bytes)", fw.len());
            if let Err(e) = self.qca_download(&fw, chip.rampatch_hdr) {
                justdrv::warn!("{name}: rampatch not loaded: {e}");
                return name.into();
            }
        }
        // The patch changes the version the chip reports.
        let v = self.qca_version().unwrap_or(v);
        if status & qca::SYSCFG_UPDATED == 0 {
            let file = qca::nvm_name(&v);
            let Some((file, fw)) = load(&file) else {
                justdrv::warn!("{name}: no {file}");
                return name.into();
            };
            justdrv::info!("{name}: loading {file} ({} bytes)", fw.len());
            if let Err(e) = self.qca_download(&fw, chip.nvm_hdr) {
                justdrv::warn!("{name}: settings not loaded: {e}");
                return name.into();
            }
            // WCN6855 2.1 and later reset to apply them.
            if chip.rom >= 0x0013_0201 {
                justdrv::sleep_ms(100);
            }
        }
        justdrv::info!("{name}: patch {:#x} running", v.patch);
        name.into()
    }
}
