//! MediaTek controllers: loading the firmware with WMT commands (the file
//! logic is in `mtk.rs`, in the `bt_intel` library).

use crate::Bt;
use alloc::string::String;
use alloc::vec::Vec;
use bt_intel::mtk;
use justdrv::usb::*;
use justdrv::{Status, E_IO, E_TIMEOUT, HCI_COMMAND, OK};

impl Bt {
    /// A register through the vendor request 0x63.
    fn mtk_reg_read(&self, reg: u32) -> Result<u32, Status> {
        let mut buf = [0u8; 4];
        let setup = Setup::new(TYPE_VENDOR | DIR_IN | RECIP_DEVICE, 0x63, (reg >> 16) as u16, reg as u16, 4);
        // SAFETY: the interface of a present device; `buf` holds 4 bytes.
        let r = unsafe { (self.iface.control)(self.iface.ctx, &setup, buf.as_mut_ptr(), 1000) };
        if r < 0 {
            return Err(r);
        }
        Ok(u32::from_le_bytes(buf))
    }

    /// A register of the USB side (vendor request 2, as btmtk sends it).
    fn mtk_uhw_write(&self, reg: u32, val: u32) -> Result<(), Status> {
        let mut buf = val.to_le_bytes();
        let setup = Setup::new(0x5E, 0x02, (reg >> 16) as u16, reg as u16, 4);
        // SAFETY: as above.
        let r = unsafe { (self.iface.control)(self.iface.ctx, &setup, buf.as_mut_ptr(), 1000) };
        if r < 0 {
            Err(r)
        } else {
            Ok(())
        }
    }

    /// Sends a WMT command and polls the control endpoint for its event:
    /// the event's flag.
    fn wmt(&self, cmd: &[u8]) -> Result<u8, Status> {
        let mut pkt = Vec::with_capacity(3 + cmd.len());
        pkt.extend_from_slice(&mtk::OP_WMT.to_le_bytes());
        pkt.push(cmd.len() as u8);
        pkt.extend_from_slice(cmd);
        let st = self.send(HCI_COMMAND, &pkt);
        if st != OK {
            return Err(st);
        }
        let until = justdrv::time_ms() + 3000;
        let mut buf = [0u8; 64];
        loop {
            let setup = Setup::new(TYPE_VENDOR | DIR_IN | RECIP_DEVICE, 0x01, 48, 0, 64);
            // SAFETY: the interface of a present device; `buf` holds 64
            // bytes.
            let n = unsafe { (self.iface.control)(self.iface.ctx, &setup, buf.as_mut_ptr(), 1000) };
            if n > 0 {
                return match mtk::parse_event(&buf[..n as usize]) {
                    Some((op, flag)) if op == cmd[1] => Ok(flag),
                    _ => Err(E_IO),
                };
            }
            if justdrv::time_ms() >= until || self.dead.load(core::sync::atomic::Ordering::Acquire) {
                return Err(E_TIMEOUT);
            }
            justdrv::sleep_ms(1);
        }
    }

    fn mtk_download(&self, fw: &[u8]) -> Result<(), String> {
        let secs = mtk::sections(fw).ok_or_else(|| String::from("the file is not laid out as it says"))?;
        'sections: for s in &secs {
            let mut tries = 20;
            loop {
                match self.wmt(&mtk::section_start(s)) {
                    Ok(mtk::PATCH_DONE) => continue 'sections,
                    Ok(mtk::PATCH_PROGRESS) if tries > 0 => {
                        tries -= 1;
                        justdrv::sleep_ms(100);
                    }
                    Ok(0) => break,
                    Ok(f) => return Err(alloc::format!("download refused ({f})")),
                    Err(e) => return Err(alloc::format!("no answer ({})", justdrv::status_name(e))),
                }
            }
            for (flag, r) in mtk::pieces(s) {
                match self.wmt(&mtk::wmt(mtk::WMT_PATCH_DWNLD, flag, &fw[r])) {
                    Ok(mtk::PATCH_PROGRESS) => return Err("the chip is busy".into()),
                    Ok(_) => {}
                    Err(e) => return Err(alloc::format!("piece lost ({})", justdrv::status_name(e))),
                }
            }
        }
        justdrv::sleep_ms(110);
        Ok(())
    }

    /// Loads the firmware and turns Bluetooth on: the chip's name, empty if
    /// this is not a chip of this driver.
    pub(crate) fn mtk_setup(&self) -> &'static str {
        let Ok(id) = self.mtk_reg_read(mtk::REG_DEV_ID) else { return "" };
        let Some(name) = mtk::chip_name(id) else {
            if id != 0 {
                justdrv::warn!("MediaTek Bluetooth {id:08x}: chip not known");
            }
            return "";
        };
        let ver = self.mtk_reg_read(mtk::REG_FW_VERSION).unwrap_or(0);
        let flavor = self.mtk_reg_read(mtk::REG_FW_FLAVOR).unwrap_or(0) & 0x80 != 0;
        let file = mtk::fw_name(id, ver, flavor);
        let Some(fw) = justdrv::firmware(&file) else {
            justdrv::warn!("MediaTek {name}: no {file}");
            return name;
        };
        justdrv::info!("MediaTek Bluetooth: loading {file} ({} bytes, built {})", fw.len(), mtk::build_time(&fw).unwrap_or("?"));
        if let Err(e) = self.mtk_download(&fw) {
            justdrv::warn!("MediaTek {name}: firmware not loaded: {e}");
            return name;
        }
        if self.mtk_uhw_write(mtk::REG_EP_RST_OPT, mtk::EP_RST_IN_OUT_OPT).is_err() {
            justdrv::warn!("MediaTek {name}: endpoint reset option not written");
        }
        match self.wmt(&mtk::wmt(mtk::WMT_FUNC_CTRL, 0, &[1])) {
            Ok(_) => justdrv::info!("MediaTek {name}: firmware running, Bluetooth on"),
            Err(e) => justdrv::warn!("MediaTek {name}: Bluetooth not turned on ({})", justdrv::status_name(e)),
        }
        name
    }
}
