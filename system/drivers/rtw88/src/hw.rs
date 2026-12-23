//! The card itself: its registers (memory-mapped on PCIe, vendor control
//! requests on USB), the power sequences, the eFuse, the DMA rings or the
//! USB bulk endpoints, the firmware download, the MAC and baseband settings, channels
//! and transmit power, the H2C packets to the firmware.
//!
//! The sequences follow the Linux rtw88 driver (mac.c, pci.c, usb.c, fw.c, phy.c,
//! efuse.c, rtw8821c.c, rtw8822c.c, rtw8723x.c, rtw8723d.c), Copyright(c)
//! 2018-2019 Realtek Corporation,
//! dual GPL-2.0/BSD-3-Clause licence; written again in Rust, no code copied.

use alloc::vec::Vec;
use justdrv::usb::{Setup, UsbInterface, DIR_IN, SPEED_HIGH, SPEED_SUPER, TYPE_VENDOR};
use justdrv::{Dma, Mmio, Status};
use rtw88_hw::{self as hw, reg, Chip, Efuse, Fifo, Op, Pwr, Rx};

/// What went wrong, and a number that says more.
#[derive(Debug, Clone, Copy)]
pub struct Fail(pub &'static str, pub u32);

pub type Res<T> = Result<T, Fail>;

// Rings not in the library's register list.
const VOQ_DESA: u16 = 0x0318;
const VIQ_DESA: u16 = 0x0320;
const BKQ_DESA: u16 = 0x0330;
const HI0Q_DESA: u16 = 0x0340;
const VOQ_NUM: u16 = 0x0384;
const VIQ_NUM: u16 = 0x0386;
const BKQ_NUM: u16 = 0x038A;
const HI0Q_NUM: u16 = 0x038C;

// Registers of the USB set-up (reg.h).
const SYS_STATUS1: u16 = 0x00F4;
const TXDMA_OFFSET_CHK: u16 = 0x020C;
const RXDMA_AGG_PG_TH: u16 = 0x0280;
const RXDMA_MODE: u16 = 0x0290;

const RCR_AAP: u32 = 1 << 0;
const RCR_ADF: u32 = 1 << 11;
const RCR_APP_PHYSTS: u32 = 1 << 28;
/// What mac_init writes to RCR.
pub(crate) const RCR_INIT: u32 = 0xE400_220E;
/// The same for the RTL8723D (WLAN_RCR_CFG of rtw8723x.h).
pub(crate) const RCR_INIT_11N: u32 = 0x7000_60CE;

const TX_BUF: usize = 2560;
const RX_BUF: usize = 11478;
const RX_SLOTS: usize = 64;
const DATA_SLOTS: usize = 64;

/// A transmit ring: one 16-byte buffer descriptor per slot, each slot with
/// its own buffer.
struct Ring {
    desc: Dma,
    bufs: Vec<Dma>,
    len: u16,
    wp: u16,
    rp: u16,
    num: u16,
    desa: u16,
    idx: u16,
}

impl Ring {
    fn new(len: usize, buf: usize, num: u16, desa: u16, idx: u16) -> Option<Ring> {
        let desc = Dma::new(len * 16)?;
        let mut bufs = Vec::with_capacity(len);
        for _ in 0..len {
            bufs.push(Dma::new(buf)?);
        }
        Some(Ring { desc, bufs, len: len as u16, wp: 0, rp: 0, num, desa, idx })
    }

    fn free(&self) -> u16 {
        // One slot stays empty, so that wp == rp means empty.
        if self.wp >= self.rp {
            self.len - 1 - (self.wp - self.rp)
        } else {
            self.rp - self.wp - 1
        }
    }
}

struct RxRing {
    desc: Dma,
    bufs: Vec<Dma>,
    rp: u16,
}

fn rx_refill(rx: &RxRing, i: usize) {
    let o = i * 8;
    rx.desc.write::<u16>(o, RX_BUF as u16);
    rx.desc.write::<u16>(o + 2, 0);
    rx.desc.write::<u32>(o + 4, rx.bufs[i].phys() as u32);
}

/// The DMA rings of a PCIe card.
struct PciRings {
    bcn: Ring,
    h2c: Ring,
    mgmt: Ring,
    be: Ring,
    dummy: Vec<Ring>,
    rx: RxRing,
}

/// A USB dongle: its interface and bulk endpoints (usb.c).
pub struct Usb {
    iface: &'static UsbInterface,
    /// The bulk IN endpoint (address), the receive path.
    pub ep_in: u8,
    /// The bulk OUT endpoints (addresses), in descriptor order.
    ep_out: [u8; 4],
    pub n_out: usize,
    out_packet: u16,
    /// The RTL8821C, RTL8822B and RTL8822C mirror every access to an
    /// always-on register (0x00-0xFF, 0x1000-0x10FF) into 0x4E0
    /// (rtw_usb_reg_sec).
    reg_sec: bool,
}

/// The vendor request of register reads and writes (RTW_USB_CMD_REQ).
const USB_REG_REQ: u8 = 0x05;

impl Usb {
    pub fn new(iface: &'static UsbInterface, ep_in: u8, outs: &[(u8, u16)], chip: Chip) -> Usb {
        let mut ep_out = [0u8; 4];
        for (i, o) in outs.iter().take(4).enumerate() {
            ep_out[i] = o.0;
        }
        let out_packet = outs.first().map(|o| o.1).unwrap_or(512);
        Usb { iface, ep_in, ep_out, n_out: outs.len().min(4), out_packet, reg_sec: !chip.wcpu_11n() }
    }

    pub fn speed(&self) -> u8 {
        self.iface.speed
    }

    fn control(&self, read: bool, addr: u16, data: &mut [u8]) -> bool {
        let rt = if read { DIR_IN | TYPE_VENDOR } else { TYPE_VENDOR };
        let s = Setup::new(rt, USB_REG_REQ, addr, 0, data.len() as u16);
        // SAFETY: the host controller keeps the interface while the device
        // exists (afterwards the call fails); `data` holds `length` bytes.
        let r = unsafe { (self.iface.control)(self.iface.ctx, &s, data.as_mut_ptr(), 500) };
        r >= 0 && r as usize == data.len()
    }

    fn sec(&self, addr: u16, first: u8) {
        if self.reg_sec && (addr <= 0xff || (0x1000..=0x10ff).contains(&addr)) {
            self.control(false, 0x04E0, &mut [first]);
        }
    }

    fn read(&self, addr: u16, len: usize) -> u32 {
        let mut b = [0u8; 4];
        if !self.control(true, addr, &mut b[..len]) {
            return u32::MAX;
        }
        self.sec(addr, b[0]);
        u32::from_le_bytes(b)
    }

    fn write(&self, addr: u16, v: u32, len: usize) {
        let mut b = v.to_le_bytes();
        self.control(false, addr, &mut b[..len]);
        self.sec(addr, b[0]);
    }

    /// One bulk OUT transfer on the `index`th endpoint; a zero-length packet
    /// after it when it ends on a packet boundary (URB_ZERO_PACKET).
    fn send(&self, index: usize, buf: &mut [u8]) -> Result<(), &'static str> {
        let ep = self.ep_out[index.min(self.n_out.max(1) - 1)];
        // SAFETY: as in `control`; `buf` holds `len` bytes.
        let r = unsafe { (self.iface.transfer)(self.iface.ctx, ep, buf.as_mut_ptr(), buf.len() as u32, 1000) };
        if r < 0 || r as usize != buf.len() {
            return Err("USB transfer failed");
        }
        if self.out_packet > 0 && buf.len().is_multiple_of(self.out_packet as usize) {
            let mut z = [0u8; 1];
            // SAFETY: as above, no bytes.
            unsafe { (self.iface.transfer)(self.iface.ctx, ep, z.as_mut_ptr(), 0, 100) };
        }
        Ok(())
    }

    /// The receive endpoint, for the receive thread.
    pub fn receiver(&self) -> UsbRx {
        UsbRx { iface: self.iface, ep: self.ep_in }
    }
}

/// The bulk IN endpoint of a dongle, read without holding the device.
#[derive(Clone, Copy)]
pub struct UsbRx {
    iface: &'static UsbInterface,
    ep: u8,
}

impl UsbRx {
    /// One bulk IN transfer into `buf`: the bytes received, or an error
    /// (E_TIMEOUT when nothing came).
    pub fn receive(&self, buf: &mut [u8], timeout_ms: u32) -> Status {
        // SAFETY: the interface lives while the device does (afterwards
        // the call fails with E_GONE); `buf` holds `len` bytes.
        unsafe { (self.iface.transfer)(self.iface.ctx, self.ep, buf.as_mut_ptr(), buf.len() as u32, timeout_ms) }
    }

    /// Clears a stalled endpoint.
    pub fn clear(&self) {
        // SAFETY: as above.
        unsafe { (self.iface.clear_halt)(self.iface.ctx, self.ep) };
    }
}

/// How the registers and the packets get to the chip.
pub(crate) enum Io {
    Pci(Mmio),
    Usb(Usb),
}

pub struct Dev {
    pub(crate) io: Io,
    pub chip: Chip,
    /// Radio paths: 1, or 2 on a 2T2R RTL8822B/C.
    pub paths: u8,
    pub fifo: Fifo,
    pub cut: u8,
    pub efuse: Efuse,
    pub fw_version: (u16, u8),
    pci: Option<PciRings>,
    /// TXDMA_PQ_MAP: the DMA queue of each traffic queue.
    pq_map: u16,
    h2c_seq: u16,
    ch_param: [u32; 3],
    /// RTL8822C: the CCK gain range (low, high) for the signal strength.
    pub(crate) cck_bnd: (u8, u8),
    /// The physical eFuse, for the RTL8822C trim values.
    pub(crate) efuse_phys: Vec<u8>,
    pub channel: u8,
    pub tx_done: u32,
    pub rx_bad: u32,
}

/// One received frame.
pub struct Frame {
    pub data: Vec<u8>,
    pub rssi: i8,
}

impl Dev {
    // -- Registers ----------------------------------------------------------

    pub fn r8(&self, a: u16) -> u8 {
        match &self.io {
            Io::Pci(m) => m.read8(a as usize),
            Io::Usb(u) => u.read(a, 1) as u8,
        }
    }
    pub fn r16(&self, a: u16) -> u16 {
        match &self.io {
            Io::Pci(m) => m.read16(a as usize),
            Io::Usb(u) => u.read(a, 2) as u16,
        }
    }
    pub fn r32(&self, a: u16) -> u32 {
        match &self.io {
            Io::Pci(m) => m.read32(a as usize),
            Io::Usb(u) => u.read(a, 4),
        }
    }
    pub fn w8(&self, a: u16, v: u8) {
        match &self.io {
            Io::Pci(m) => m.write8(a as usize, v),
            Io::Usb(u) => u.write(a, v as u32, 1),
        }
    }
    pub fn w16(&self, a: u16, v: u16) {
        match &self.io {
            Io::Pci(m) => m.write16(a as usize, v),
            Io::Usb(u) => u.write(a, v as u32, 2),
        }
    }
    pub fn w32(&self, a: u16, v: u32) {
        match &self.io {
            Io::Pci(m) => m.write32(a as usize, v),
            Io::Usb(u) => u.write(a, v, 4),
        }
    }
    /// A USB dongle rather than a PCIe card.
    pub fn usb(&self) -> bool {
        matches!(self.io, Io::Usb(_))
    }
    /// The register window of a PCIe card.
    pub fn mmio(&self) -> Option<Mmio> {
        match self.io {
            Io::Pci(m) => Some(m),
            Io::Usb(_) => None,
        }
    }
    /// The USB interface of a dongle.
    pub fn usb_io(&self) -> Option<&Usb> {
        match &self.io {
            Io::Usb(u) => Some(u),
            Io::Pci(_) => None,
        }
    }
    pub(crate) fn set8(&self, a: u16, b: u8) {
        self.w8(a, self.r8(a) | b)
    }
    pub(crate) fn clr8(&self, a: u16, b: u8) {
        self.w8(a, self.r8(a) & !b)
    }
    pub(crate) fn set32(&self, a: u16, b: u32) {
        self.w32(a, self.r32(a) | b)
    }
    pub(crate) fn clr32(&self, a: u16, b: u32) {
        self.w32(a, self.r32(a) & !b)
    }
    /// Writes `v` into the bits of `mask`.
    pub(crate) fn mask32(&self, a: u16, mask: u32, v: u32) {
        let shift = mask.trailing_zeros();
        self.w32(a, (self.r32(a) & !mask) | ((v << shift) & mask))
    }

    /// Waits about `us` microseconds: register reads below a millisecond
    /// (port 0x80 reads on USB, where a register read takes longer), a
    /// sleep above.
    pub(crate) fn udelay(&self, us: u32) {
        if us >= 1000 {
            justdrv::sleep_ms(us.div_ceil(1000) as u64);
        } else if self.usb() {
            for _ in 0..us {
                let _ = justdrv::port::inb(0x80);
            }
        } else {
            for _ in 0..us * 2 {
                let _ = self.r32(reg::SYS_CFG1);
            }
        }
    }

    pub(crate) fn poll8(&self, a: u16, mask: u8, val: u8, tries: u32, step_us: u32) -> bool {
        for _ in 0..tries {
            if self.r8(a) & mask == val {
                return true;
            }
            self.udelay(step_us);
        }
        false
    }

    pub(crate) fn poll32(&self, a: u16, mask: u32, val: u32, tries: u32, step_us: u32) -> bool {
        for _ in 0..tries {
            if self.r32(a) & mask == val {
                return true;
            }
            self.udelay(step_us);
        }
        false
    }

    // -- Radio registers ----------------------------------------------------

    /// A radio register of `path` (0 A, 1 B), 20 bits.
    pub fn rf_read(&self, path: u8, addr: u8) -> u32 {
        if self.chip.wcpu_11n() {
            return self.rf_read_sipi(path, addr);
        }
        let base = self.chip.rf_regs(path).1;
        self.r32(base + ((addr as u16) << 2)) & 0xfffff
    }

    /// RTL8723D: the address into HSSI 2 of the path, a read edge on path
    /// A, then the data from the LSSI read-back register
    /// (rtw_phy_read_rf_sipi).
    fn rf_read_sipi(&self, path: u8, addr: u8) -> u32 {
        let (hssi_1, hssi_2, lssi, lssi_pi) = hw::RF_SIPI_READ_8723D[(path & 1) as usize];
        let edge = hw::RF_SIPI_READ_8723D[0].1;
        let v = self.r32(hssi_2);
        self.w32(hssi_2, (v & !0x7f80_0000) | ((addr as u32) << 23));
        let v = self.r32(edge);
        self.w32(edge, v & !0x8000_0000);
        self.w32(edge, v | 0x8000_0000);
        self.udelay(120);
        let r = if self.r32(hssi_1) & (1 << 8) != 0 { lssi_pi } else { lssi };
        self.r32(r) & 0xfffff
    }

    /// RTL8821C and RTL8822B through the serial interface; RTL8822C
    /// directly, address 0 through the serial interface
    /// (rtw_phy_write_rf_reg_mix).
    pub fn rf_write(&self, path: u8, addr: u8, data: u32) {
        let (sipi, direct) = self.chip.rf_regs(path);
        if self.chip == Chip::Rtl8822c && addr != 0 {
            self.mask32(direct + ((addr as u16) << 2), 0xfffff, data);
            self.udelay(1);
            return;
        }
        self.w32(sipi, (((addr as u32) << 20) | (data & 0xfffff)) & 0x0fff_ffff);
        self.udelay(13);
    }

    pub(crate) fn rf_mask(&self, path: u8, addr: u8, mask: u32, v: u32) {
        let shift = mask.trailing_zeros();
        let old = if mask == 0xfffff { 0 } else { self.rf_read(path, addr) };
        self.rf_write(path, addr, (old & !mask) | ((v << shift) & mask));
    }

    // -- Power ----------------------------------------------------------------

    fn run_power(&self, seq: &[Pwr]) -> Res<()> {
        for s in seq {
            match *s {
                Pwr::W(a, mask, v) => {
                    let old = self.r8(a);
                    self.w8(a, (old & !mask) | (v & mask));
                }
                Pwr::Delay(us) => self.udelay(us as u32),
                Pwr::Poll(a, mask, v) => {
                    if !self.poll8(a, mask, v & mask, 20000, 50) {
                        // Linux toggles SYS_PW_CTRL bit 3 and tries once
                        // more; the RTL8723D starts and ends with it low
                        // and high.
                        let p = self.r8(reg::SYS_PW_CTRL);
                        let d = self.chip == Chip::Rtl8723d;
                        if d {
                            self.w8(reg::SYS_PW_CTRL, p & !0x08);
                        }
                        self.w8(reg::SYS_PW_CTRL, p | 0x08);
                        self.w8(reg::SYS_PW_CTRL, p & !0x08);
                        if d {
                            self.w8(reg::SYS_PW_CTRL, p | 0x08);
                        }
                        if !self.poll8(a, mask, v & mask, 20000, 50) {
                            return Err(Fail("power sequence: poll timed out", a as u32));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn pre_system_cfg(&self) {
        self.w8(reg::RSV_CTRL, 0);
        if self.chip.wcpu_11n() {
            // The regulator: LDO when SYS_CFG1 bit 24 says so, else the
            // switching one.
            let ldo = self.r32(reg::SYS_CFG1) & (1 << 24) != 0;
            self.w8(0x007C, if ldo { 0xC3 } else { 0x83 });
            return;
        }
        // USB_SUS_DIS on PCIe only.
        if !self.usb() {
            self.set32(reg::HCI_OPT_CTRL, 1 << 8);
        }
        self.set32(reg::PAD_CTRL1, (1 << 29) | (1 << 28));
        self.clr32(reg::LED_CFG, (1 << 25) | (1 << 26));
        self.set32(reg::GPIO_MUXCFG, 1 << 2);
        self.clr8(reg::SYS_FUNC_EN, 0x03);
        self.clr8(reg::RF_CTRL, 0x07);
        self.clr32(reg::WLRF1, (1 << 24) | (1 << 25) | (1 << 26));
    }

    fn power_switch(&self, on: bool) -> Res<bool> {
        let usb = self.usb();
        if !self.chip.wcpu_11n() && self.r16(reg::MCUFW_CTRL) == 0xC078 {
            let a = if usb { 0xFE58 } else { 0x3D9 };
            let rpwm = (self.r8(a) ^ 0x80) & 0x80;
            self.w8(a, rpwm);
        }
        // A USB dongle also says off in SYS_STATUS1 bit 8.
        let is_on = self.r8(reg::CR) != 0xEA && !(usb && self.r8(SYS_STATUS1 + 1) & 1 != 0);
        if is_on == on {
            return Ok(false);
        }
        let seq = if usb {
            self.chip.power_usb(on)
        } else if on {
            self.chip.power_on()
        } else {
            self.chip.power_off()
        };
        self.run_power(seq)?;
        if on && self.chip == Chip::Rtl8822b && self.cut == 2 {
            self.run_power(&hw::CUT_C_8822B)?;
        }
        if on && usb && !self.chip.wcpu_11n() {
            self.clr8(SYS_STATUS1 + 1, 1 << 0);
        }
        Ok(true)
    }

    fn init_system_cfg(&self) {
        if self.chip.wcpu_11n() {
            // __rtw_mac_init_system_cfg_legacy.
            self.w8(reg::CR, 0xff);
            self.udelay(2000);
            self.w8(0x0423, 0x7f);
            self.udelay(2000);
            self.set8(0x0008, 1 << 3);
            self.w16(0x0040, self.r16(0x0040) & !(1 << 12));
            self.w16(reg::CR, 0x2ff);
            return;
        }
        self.set32(reg::CPU_DMEM_CON, (1 << 16) | (1 << 8));
        self.set8(reg::SYS_FUNC_EN + 1, self.chip.sys_func_en());
        let v = self.r8(reg::CR_EXT + 3);
        self.w8(reg::CR_EXT + 3, (v & 0xF0) | 0x0C);
        let f = self.r32(reg::MCUFW_CTRL);
        if f & (1 << 20) != 0 {
            self.w32(reg::MCUFW_CTRL, f & !(1 << 20));
            self.clr32(reg::GPIO_MUXCFG, 1 << 19);
        }
    }

    fn power_on(&self) -> Res<()> {
        self.pre_system_cfg();
        if !self.power_switch(true)? {
            // It was on already: off and on again, as Linux does.
            self.power_switch(false)?;
            self.pre_system_cfg();
            self.power_switch(true)?;
        }
        self.init_system_cfg();
        Ok(())
    }

    // -- eFuse ----------------------------------------------------------------

    /// The physical eFuse bytes.
    fn read_efuse(&self) -> Res<Vec<u8>> {
        if self.chip.wcpu_11n() {
            // The eFuse granted to the driver (rtw8723x_efuse_grant): the
            // access key, the loader and its clocks on.
            self.w8(0x00CF, 0x69);
            self.w16(reg::SYS_FUNC_EN, self.r16(reg::SYS_FUNC_EN) | (1 << 12));
            self.w16(0x0008, self.r16(0x0008) | (1 << 5) | (1 << 1));
        }
        self.mask32(reg::LDO_EFUSE_CTRL, (1 << 8) | (1 << 9), 0);
        // The 2.5 V LDO off.
        match self.chip {
            Chip::Rtl8723d | Chip::Rtl8821c | Chip::Rtl8822b => self.clr8(reg::LDO_EFUSE_CTRL + 3, 0x80),
            Chip::Rtl8822c => self.clr8(0x0029, 1),
        }
        let r = self.read_efuse_bytes();
        if self.chip.wcpu_11n() {
            self.w8(0x00CF, 0);
        }
        r
    }

    fn read_efuse_bytes(&self) -> Res<Vec<u8>> {
        let size = self.chip.efuse_sizes().0;
        let mut ctl = self.r32(reg::EFUSE_CTRL);
        let mut phy = Vec::with_capacity(size);
        for addr in 0..size as u32 {
            ctl &= !(0xff | (0x3ff << 8));
            ctl |= (addr & 0x3ff) << 8;
            self.w32(reg::EFUSE_CTRL, ctl & !(1 << 31));
            let mut n = 0;
            loop {
                self.udelay(1);
                ctl = self.r32(reg::EFUSE_CTRL);
                if ctl & (1 << 31) != 0 {
                    break;
                }
                n += 1;
                if n > 100_000 {
                    return Err(Fail("eFuse read timed out", addr));
                }
            }
            phy.push(ctl as u8);
        }
        Ok(phy)
    }

    // -- Bring-up -------------------------------------------------------------

    /// Stage 2: rings allocated, the card powered, the eFuse read.
    /// A PCIe card behind `bar`.
    pub fn new(bar: Mmio, chip: Chip) -> Res<Dev> {
        let nomem = Fail("out of DMA memory", 0);
        let bcn = Ring::new(1, 8192, 0, reg::BCNQ_DESA, 0).ok_or(nomem)?;
        let h2c = Ring::new(8, 256, reg::H2CQ_NUM, reg::H2CQ_DESA, reg::H2CQ_IDX).ok_or(nomem)?;
        let mgmt = Ring::new(DATA_SLOTS, TX_BUF, reg::MGMTQ_NUM, reg::MGMTQ_DESA, reg::MGMTQ_IDX).ok_or(nomem)?;
        let be = Ring::new(DATA_SLOTS, TX_BUF, reg::BEQ_NUM, reg::BEQ_DESA, reg::BEQ_IDX).ok_or(nomem)?;
        let mut dummy = Vec::new();
        for (num, desa) in [(VOQ_NUM, VOQ_DESA), (VIQ_NUM, VIQ_DESA), (BKQ_NUM, BKQ_DESA), (HI0Q_NUM, HI0Q_DESA)] {
            dummy.push(Ring::new(2, 64, num, desa, 0).ok_or(nomem)?);
        }
        let rx_desc = Dma::new(RX_SLOTS * 8).ok_or(nomem)?;
        let mut rx_bufs = Vec::with_capacity(RX_SLOTS);
        for _ in 0..RX_SLOTS {
            rx_bufs.push(Dma::new(RX_BUF).ok_or(nomem)?);
        }
        let rings = PciRings { bcn, h2c, mgmt, be, dummy, rx: RxRing { desc: rx_desc, bufs: rx_bufs, rp: 0 } };
        Dev::start(Io::Pci(bar), chip, Some(rings), chip.fifo(), hw::PQ_MAP)
    }

    /// A USB dongle: the page table and the queue mapping follow its bulk
    /// OUT endpoints.
    pub fn new_usb(usb: Usb, chip: Chip) -> Res<Dev> {
        let n = usb.n_out;
        if !(1..=4).contains(&n) {
            return Err(Fail("bulk OUT endpoints: 1 to 4 wanted", n as u32));
        }
        Dev::start(Io::Usb(usb), chip, None, chip.fifo_usb(n), hw::pq_map(n))
    }

    fn start(io: Io, chip: Chip, pci: Option<PciRings>, fifo: Fifo, pq_map: u16) -> Res<Dev> {
        let mut d = Dev {
            io,
            chip,
            paths: 1,
            fifo,
            cut: 0,
            efuse: Efuse::default(),
            fw_version: (0, 0),
            pci,
            pq_map,
            h2c_seq: 0,
            ch_param: [0; 3],
            cck_bnd: (0, 0),
            efuse_phys: Vec::new(),
            channel: 0,
            tx_done: 0,
            rx_bad: 0,
        };
        let id = d.r32(reg::SYS_CFG1);
        if id == u32::MAX {
            return Err(Fail("the card does not answer", id));
        }
        d.cut = ((id >> 12) & 0xf) as u8;
        // RTL8822B/C: bit 27 says two transmit and receive paths.
        if matches!(chip, Chip::Rtl8822b | Chip::Rtl8822c) && id & (1 << 27) != 0 {
            d.paths = 2;
        }
        d.power_on()?;
        let phy = d.read_efuse()?;
        let log = hw::efuse_logical(&phy, chip).ok_or(Fail("eFuse map is corrupt", 0))?;
        d.efuse = hw::efuse_parse(&log, chip).ok_or(Fail("eFuse map too short", log.len() as u32))?;
        // A USB dongle keeps its address elsewhere.
        let o = chip.usb_mac_offset();
        if d.usb() && log.len() >= o + 6 {
            d.efuse.mac.copy_from_slice(&log[o..o + 6]);
        }
        d.efuse_phys = phy;
        if chip == Chip::Rtl8822b && !crate::r8822b::rfe_supported(d.efuse.rfe) {
            return Err(Fail("RFE type not supported (Linux knows 2, 3, 5)", d.efuse.rfe as u32));
        }
        if chip == Chip::Rtl8822c && !d.usb() {
            d.pci_tweaks_8822c();
        }
        Ok(d)
    }

    /// The rings told to the card (Linux rtw_pci_setup); nothing on USB.
    pub fn hci_setup(&mut self) {
        let Some(mut p) = self.pci.take() else { return };
        let v = self.r8(reg::PCI_CTRL3);
        self.w8(reg::PCI_CTRL3, v | 0xf7);
        self.w32(reg::BCNQ_DESA, p.bcn.desc.phys() as u32);
        // The RTL8723D has no H2C ring: its commands go through mailbox
        // registers.
        let h2c = !self.chip.wcpu_11n();
        let PciRings { h2c: h2c_ring, mgmt, be, dummy, rx, .. } = &mut p;
        let h2c_ring = if h2c { Some(h2c_ring) } else { None };
        for r in h2c_ring.into_iter().chain([mgmt, be]).chain(dummy.iter_mut()) {
            r.wp = 0;
            r.rp = 0;
            self.w16(r.num, r.len & 0xfff);
            self.w32(r.desa, r.desc.phys() as u32);
        }
        for i in 0..RX_SLOTS {
            rx_refill(rx, i);
        }
        rx.rp = 0;
        self.w16(reg::RXQ_NUM, RX_SLOTS as u16);
        self.w32(reg::RXQ_DESA, rx.desc.phys() as u32);
        self.w32(reg::RWPTR_CLR, 0xffff_ffff);
        if h2c {
            self.set32(reg::H2CQ_CSR, (1 << 16) | (1 << 8));
        }
        // DMA and RX tag reset.
        self.set32(reg::PCI_CTRL, (1 << 20) | (1 << 15));
        self.pci = Some(p);
    }

    /// One packet out on a USB dongle: the descriptor (its checksum with
    /// `agg` packets in the transfer) and the payload, to the endpoint of
    /// the descriptor's queue.
    fn usb_send(&self, desc: &[u8], payload: &[u8], agg: u8) -> Result<(), &'static str> {
        let Io::Usb(u) = &self.io else { return Err("not a USB dongle") };
        let dsz = self.chip.tx_desc_size();
        let mut buf = Vec::with_capacity(dsz + payload.len());
        buf.extend_from_slice(&desc[..dsz]);
        buf.extend_from_slice(payload);
        hw::usb_checksum(&mut buf, self.chip.checksum_words(), agg);
        let q = desc[5] & 0x1f;
        u.send(hw::usb_out_index(u.n_out, q), &mut buf)
    }

    /// The reserved-page packet through the beacon queue.
    fn send_beacon(&mut self, data: &[u8]) -> Result<(), &'static str> {
        let mut t = hw::TxInfo::frame(data.len() as u16, hw::qsel::BEACON, 1, false, false);
        t.bmc = data.len() >= 10 && data[4] & 1 != 0;
        if self.usb() {
            // A transfer of a multiple of 512 bytes gets one byte more
            // (send_firmware_pkt).
            let mut padded = data.to_vec();
            if (padded.len() + hw::TX_DESC).is_multiple_of(512) {
                padded.push(0);
            }
            t.size = padded.len() as u16;
            t.offset = self.chip.tx_desc_size() as u8;
            return self.usb_send(&hw::tx_desc(&t), &padded, 0);
        }
        let desc = hw::tx_desc(&t);
        let p = self.pci.as_mut().ok_or("no DMA rings")?;
        Self::ring_put(&mut p.bcn, &desc[..hw::TX_DESC], data, true)?;
        self.set8(reg::BCN_WORK, 1 << 4);
        Ok(())
    }

    // -- Transmit paths ------------------------------------------------------

    /// Puts descriptor + payload into the next slot of a ring; `desc` is
    /// as long as the chip's descriptor (48 bytes, 40 on the RTL8723D).
    fn ring_put(r: &mut Ring, desc: &[u8], payload: &[u8], beacon: bool) -> Result<u16, &'static str> {
        let dsz = desc.len();
        let total = dsz + payload.len();
        let slot = if beacon { 0 } else { r.wp as usize };
        let buf = &r.bufs[slot];
        if total > buf.len() {
            return Err("frame too long");
        }
        if !beacon && r.free() == 0 {
            return Err("queue full");
        }
        let b = buf.as_mut_slice();
        b[..dsz].copy_from_slice(desc);
        b[dsz..total].copy_from_slice(payload);
        let bd = hw::tx_buf_desc(total, dsz, buf.phys() as u32, beacon);
        r.desc.as_mut_slice()[slot * 16..slot * 16 + 16].copy_from_slice(&bd);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        if !beacon {
            r.wp = (r.wp + 1) % r.len;
        }
        Ok(r.wp)
    }

    /// A page of the card's buffer memory written from `data` (through the
    /// beacon queue).
    fn write_rsvd_page(&mut self, page: u16, data: &[u8], boundary: u16) -> Res<()> {
        self.w16(reg::FIFOPAGE_CTRL_2, (page & 0xfff) | (1 << 15));
        let cr1 = self.r8(reg::CR + 1);
        self.w8(reg::CR + 1, cr1 | 1);
        // The beacon queue download toggle is PCIe only.
        let pci = !self.usb();
        let txq = self.r8(reg::FWHW_TXQ_CTRL + 2);
        if pci {
            self.w8(reg::FWHW_TXQ_CTRL + 2, txq & !(1 << 6));
        }
        let r = self.send_beacon(data);
        let ok = r.is_ok() && self.poll8(reg::FIFOPAGE_CTRL_2 + 1, 0x80, 0x80, 1000, 10);
        self.w16(reg::FIFOPAGE_CTRL_2, boundary | (1 << 15));
        if pci {
            self.w8(reg::FWHW_TXQ_CTRL + 2, txq);
        }
        self.w8(reg::CR + 1, cr1);
        if let Err(e) = r {
            return Err(Fail(e, data.len() as u32));
        }
        if ok {
            Ok(())
        } else {
            Err(Fail("reserved page write timed out", page as u32))
        }
    }

    /// An H2C packet to the firmware.
    pub fn h2c_packet(&mut self, sub: u8, payload: &[u8]) -> Res<()> {
        if self.chip.wcpu_11n() {
            return Err(Fail("no H2C ring on an 802.11n chip", sub as u32));
        }
        let p = hw::h2c_packet(sub, payload, self.h2c_seq);
        self.h2c_seq = self.h2c_seq.wrapping_add(1);
        let t = hw::TxInfo { size: hw::H2C_PKT as u16, offset: 0, qsel: hw::qsel::H2C, ..Default::default() };
        let desc = hw::tx_desc(&t);
        if self.usb() {
            return self.usb_send(&desc, &p, 0).map_err(|e| Fail(e, sub as u32));
        }
        // Reclaim what the card has read.
        let rp = ((self.r32(reg::H2CQ_IDX) >> 16) & 0xfff) as u16;
        let ring = &mut self.pci.as_mut().ok_or(Fail("no DMA rings", 0))?.h2c;
        ring.rp = rp;
        let wp = Self::ring_put(ring, &desc[..hw::TX_DESC], &p, false).map_err(|e| Fail(e, sub as u32))?;
        self.w16(reg::H2CQ_IDX, wp);
        Ok(())
    }

    // -- Firmware -------------------------------------------------------------

    /// The LTE coexistence window: control, write data, read data
    /// (0x7C0 on the RTL8723D, 0x1700 on the others).
    pub(crate) fn lte_regs(&self) -> (u16, u16, u16) {
        if self.chip.wcpu_11n() {
            (0x07C0, 0x07C4, 0x07C8)
        } else {
            (reg::LTECOEX_CTRL, reg::LTECOEX_WDATA, reg::LTECOEX_RDATA)
        }
    }

    pub(crate) fn lte_read(&self, addr: u32) -> u32 {
        let (ctrl, _, rdata) = self.lte_regs();
        self.poll32(ctrl, 1 << 29, 1 << 29, 100, 10);
        self.w32(ctrl, 0x800F_0000 | addr);
        self.r32(rdata)
    }

    pub(crate) fn lte_write(&self, addr: u32, v: u32) {
        let (ctrl, wdata, _) = self.lte_regs();
        self.poll32(ctrl, 1 << 29, 1 << 29, 100, 10);
        self.w32(wdata, v);
        self.w32(ctrl, 0xC00F_0000 | addr);
    }

    fn ddma(&self, src: u32, dst: u32, len: u32, first: bool) -> Res<()> {
        if !self.poll32(reg::DDMA_CH0CTRL, 1 << 31, 0, 20000, 10) {
            return Err(Fail("DDMA busy", dst));
        }
        self.w32(reg::DDMA_CH0SA, src);
        self.w32(reg::DDMA_CH0DA, dst);
        let mut ctrl = (1 << 29) | (1 << 31) | (len & 0x3ffff);
        if !first {
            ctrl |= 1 << 24;
        }
        self.w32(reg::DDMA_CH0CTRL, ctrl);
        if !self.poll32(reg::DDMA_CH0CTRL, 1 << 31, 0, 20000, 10) {
            return Err(Fail("DDMA copy timed out", dst));
        }
        Ok(())
    }

    fn download_section(&mut self, data: &[u8], dst: u32) -> Res<()> {
        self.set32(reg::DDMA_CH0CTRL, 1 << 25);
        let mut off = 0usize;
        while off < data.len() {
            let n = (data.len() - off).min(0x1000);
            self.write_rsvd_page(0, &data[off..off + n], 0)?;
            self.ddma(0x1878_0000 + hw::TX_DESC as u32, dst + off as u32, n as u32, off == 0)?;
            off += n;
        }
        if self.r32(reg::DDMA_CH0CTRL) & (1 << 27) != 0 {
            return Err(Fail("firmware section checksum", dst));
        }
        let bits = if dst < 0x20_0000 { 0x18 } else { 0x60 };
        self.set8(reg::MCUFW_CTRL, bits);
        Ok(())
    }

    /// The WLAN CPU off or on (wlan_cpu_enable).
    fn wlan_cpu(&self, on: bool) {
        if on {
            self.set8(reg::RSV_CTRL + 1, 1 << 0);
            self.set8(reg::SYS_FUNC_EN + 1, 1 << 2);
        } else {
            self.clr8(reg::SYS_FUNC_EN + 1, 1 << 2);
            self.clr8(reg::RSV_CTRL + 1, 1 << 0);
        }
    }

    /// One page of the 802.11n firmware into the 4 KiB window at 0x1000,
    /// a 32-bit word at a time (write_firmware_page).
    fn write_fw_page_11n(&self, page: u32, data: &[u8]) {
        let v = self.r32(reg::MCUFW_CTRL);
        self.w32(reg::MCUFW_CTRL, (v & !(7 << 16)) | ((page & 7) << 16));
        for (i, c) in data.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            self.w32(0x1000 + 4 * i as u16, u32::from_le_bytes(w));
        }
    }

    /// Stage 4 of an 802.11n chip: the image written page by page through
    /// MCUFW_CTRL, then checked (Linux __rtw_download_firmware_legacy).
    fn download_firmware_11n(&mut self, fw: &[u8]) -> Res<()> {
        let info = hw::fw_parse_11n(fw).map_err(|e| Fail(e, fw.len() as u32))?;
        self.fw_version = (info.version, info.sub);
        let (off, len, _) = info.sections[0];
        let data = &fw[off..off + len];
        // Download on.
        self.wlan_cpu(false);
        self.wlan_cpu(true);
        self.set8(reg::MCUFW_CTRL, 1 << 0);
        for _ in 0..10 {
            if self.r8(reg::MCUFW_CTRL) & 1 != 0 {
                break;
            }
            self.set8(reg::MCUFW_CTRL, 1 << 0);
            justdrv::sleep_ms(20);
        }
        self.clr32(reg::MCUFW_CTRL, 1 << 19);
        // The pages, then the report bit.
        self.set8(reg::MCUFW_CTRL, 1 << 2);
        for (page, chunk) in data.chunks(4096).enumerate() {
            self.write_fw_page_11n(page as u32, chunk);
        }
        let reported = self.poll32(reg::MCUFW_CTRL, 1 << 2, 1 << 2, 1000, 50);
        // Download off, in any case.
        self.clr8(reg::MCUFW_CTRL, 1 << 0);
        if !reported {
            return Err(Fail("firmware download not reported (MCUFW_CTRL)", self.r32(reg::MCUFW_CTRL)));
        }
        // Ready bit up, init-ready bit down, then the CPU restarted.
        let v = self.r32(reg::MCUFW_CTRL);
        self.w32(reg::MCUFW_CTRL, (v | (1 << 1)) & !(1 << 6));
        self.wlan_cpu(false);
        self.wlan_cpu(true);
        // FW_READY_LEGACY: download ready, report, init ready, RAM selected.
        let mut ok = false;
        for _ in 0..10 {
            if self.r32(reg::MCUFW_CTRL) & 0xC6 == 0xC6 {
                ok = true;
                break;
            }
            justdrv::sleep_ms(20);
        }
        if !ok {
            return Err(Fail("firmware did not start (MCUFW_CTRL)", self.r32(reg::MCUFW_CTRL)));
        }
        self.hci_setup();
        self.h2c_seq = 0;
        Ok(())
    }

    /// Stage 4: the firmware loaded and running (Linux __rtw_download_firmware).
    pub fn download_firmware(&mut self, fw: &[u8]) -> Res<()> {
        if self.chip.wcpu_11n() {
            return self.download_firmware_11n(fw);
        }
        let info = hw::fw_parse(fw).map_err(|e| Fail(e, fw.len() as u32))?;
        self.fw_version = (info.version, info.sub);
        let lte = self.lte_read(0x38);
        self.wlan_cpu(false);
        // Back up what the download changes.
        let b_10d = self.r8(reg::TXDMA_PQ_MAP + 1);
        let b_cr = self.r8(reg::CR);
        let b_h2cq = self.r32(reg::H2CQ_CSR);
        let b_fifo1 = self.r16(reg::FIFOPAGE_INFO_1);
        let b_rqpn = self.r32(reg::RQPN_CTRL_2) | (1 << 31);
        let b_bcn = self.r8(reg::BCN_CTRL);
        self.w8(reg::TXDMA_PQ_MAP + 1, 3 << 6);
        self.w8(reg::CR, 0x05);
        self.w32(reg::H2CQ_CSR, 1 << 31);
        self.w16(reg::FIFOPAGE_INFO_1, 0x200);
        self.w32(reg::RQPN_CTRL_2, b_rqpn);
        self.w8(reg::BCN_CTRL, (b_bcn & !(1 << 3)) | (1 << 4));
        // Platform reset.
        self.clr8(reg::CPU_DMEM_CON + 2, 1 << 0);
        self.clr8(reg::SYS_CLK_CTRL + 1, 1 << 6);
        self.set8(reg::CPU_DMEM_CON + 2, 1 << 0);
        self.set8(reg::SYS_CLK_CTRL + 1, 1 << 6);
        let v = self.r16(reg::MCUFW_CTRL);
        self.w16(reg::MCUFW_CTRL, (v & 0x3800) | 1);

        let mut res = Ok(());
        for &(off, len, dst) in &info.sections[..info.count] {
            res = self.download_section(&fw[off..off + len], dst);
            if res.is_err() {
                break;
            }
        }

        self.w8(reg::TXDMA_PQ_MAP + 1, b_10d);
        self.w8(reg::CR, b_cr);
        self.w32(reg::H2CQ_CSR, b_h2cq);
        self.w16(reg::FIFOPAGE_INFO_1, b_fifo1);
        self.w32(reg::RQPN_CTRL_2, b_rqpn);
        self.w8(reg::BCN_CTRL, b_bcn);

        if let Err(f) = res {
            self.clr8(reg::MCUFW_CTRL, 1 << 0);
            self.set8(reg::SYS_FUNC_EN + 1, 1 << 2);
            return Err(f);
        }
        // End of the download.
        self.w32(reg::TXDMA_STATUS, 1 << 2);
        let v = self.r16(reg::MCUFW_CTRL);
        if v & 0x50 == 0x50 {
            self.w16(reg::MCUFW_CTRL, (v | (1 << 14)) & !1);
        }
        self.wlan_cpu(true);
        self.lte_write(0x38, lte);
        // The firmware says it is ready: 0xC078 in MCUFW_CTRL (both parts loaded, checksums good, running).
        let ok = justdrv::wait_until(1000, || self.r16(reg::MCUFW_CTRL) == 0xC078);
        if !ok {
            let dbg = self.r32(reg::FW_DBG7);
            self.clr8(reg::MCUFW_CTRL, 1 << 0);
            self.set8(reg::SYS_FUNC_EN + 1, 1 << 2);
            return Err(Fail("firmware did not start (MCUFW_CTRL, FW_DBG7)", ((self.r16(reg::MCUFW_CTRL) as u32) << 16) | (dbg & 0xffff)));
        }
        self.hci_setup();
        self.h2c_seq = 0;
        Ok(())
    }

    // -- MAC --------------------------------------------------------------------

    /// Stage 5: queues, buffer pages, H2C queue, the chip's MAC settings, the
    /// receive driver info (Linux rtw_mac_init).
    pub fn mac_init(&mut self) -> Res<()> {
        // TX DMA queue mapping.
        self.w16(reg::TXDMA_PQ_MAP, self.pq_map);
        self.w8(reg::CR, 0);
        self.w8(reg::CR, 0xff);
        if !self.chip.wcpu_11n() {
            self.w32(reg::H2CQ_CSR, 1 << 31);
        }
        if self.usb() {
            // RXDMA_ARBBW_EN.
            self.set8(reg::TXDMA_PQ_MAP, 1 << 0);
        }
        if self.chip.wcpu_11n() {
            self.mac_init_11n()?;
        } else {
            self.mac_init_11ac()?;
        }
        self.usb_interface_cfg();
        Ok(())
    }

    /// The USB transfer settings (rtw_usb_interface_cfg, the receive
    /// aggregation of rtw_usb_dynamic_rx_agg off): DMA bursts of the
    /// bus's packet size, data with a bad descriptor dropped.
    fn usb_interface_cfg(&self) {
        let Io::Usb(u) = &self.io else { return };
        let burst = match u.speed() {
            SPEED_SUPER => 0,
            SPEED_HIGH => 1,
            _ => 2,
        };
        self.w8(RXDMA_MODE, (3 << 2) | (1 << 1) | (burst << 4));
        let v = self.r16(TXDMA_OFFSET_CHK);
        self.w16(TXDMA_OFFSET_CHK, v | (1 << 9));
        // The RTL8723D does not like aggregation and is left alone.
        if !self.chip.wcpu_11n() {
            self.set8(reg::TXDMA_PQ_MAP, 1 << 2);
            self.clr8(RXDMA_AGG_PG_TH + 3, 1 << 7);
            // Size 0, timeout 1: off.
            self.w16(RXDMA_AGG_PG_TH, 1 << 8);
        }
    }

    /// The rest of stage 5 on an 802.11ac chip.
    fn mac_init_11ac(&mut self) -> Res<()> {
        // Priority queues.
        let f = self.fifo;
        let q = f.queues;
        self.w16(reg::FIFOPAGE_INFO_1, q[0] as u16);
        self.w16(reg::FIFOPAGE_INFO_2, q[1] as u16);
        self.w16(reg::FIFOPAGE_INFO_3, q[2] as u16);
        self.w16(reg::FIFOPAGE_INFO_4, q[3] as u16);
        self.w16(reg::FIFOPAGE_INFO_5, f.pub_pages as u16);
        self.set32(reg::RQPN_CTRL_2, 1 << 31);
        let b = f.boundary as u16;
        self.w16(reg::FIFOPAGE_CTRL_2, b);
        self.set8(reg::FWHW_TXQ_CTRL + 2, 1 << 4);
        self.w16(reg::BCNQ_BDNY_V1, b);
        self.w16(reg::FIFOPAGE_CTRL_2 + 2, b);
        self.w16(reg::BCNQ1_BDNY_V1, b);
        self.w32(reg::RXFF_BNDY, f.rxff_size - 256 - 1);
        if self.usb() {
            // Descriptors per USB transfer.
            let n = self.chip.usb_agg_desc();
            let v = self.r8(reg::AUTO_LLT_V1);
            self.w8(reg::AUTO_LLT_V1, (v & 0x0f) | (n << 4));
            self.w8(reg::AUTO_LLT_V1 + 3, n);
            self.set8(TXDMA_OFFSET_CHK + 1, 1 << 1);
        }
        self.set8(reg::AUTO_LLT_V1, 1);
        if !self.poll8(reg::AUTO_LLT_V1, 1, 0, 1000, 10) {
            return Err(Fail("LLT init timed out", 0));
        }
        self.w8(reg::CR + 3, 0);
        // H2C queue in the buffer.
        let addr = f.h2cq * hw::PAGE;
        let size = 8 * hw::PAGE;
        let v = self.r32(reg::H2C_HEAD);
        self.w32(reg::H2C_HEAD, (v & 0xFFFC_0000) | addr);
        let v = self.r32(reg::H2C_READ_ADDR);
        self.w32(reg::H2C_READ_ADDR, (v & 0xFFFC_0000) | addr);
        let v = self.r32(reg::H2C_TAIL);
        self.w32(reg::H2C_TAIL, (v & 0xFFFC_0000) | (addr + size));
        let v = self.r8(reg::H2C_INFO);
        self.w8(reg::H2C_INFO, (v & 0xFC) | 0x01);
        let v = self.r8(reg::H2C_INFO);
        self.w8(reg::H2C_INFO, (v & 0xFB) | 0x04);
        let v = self.r8(0x020C + 1);
        self.w8(0x020C + 1, (v & 0x7f) | 0x80);
        let wp = self.r32(reg::H2C_PKT_WRITEADDR) & 0x3FFFF;
        let rp = self.r32(reg::H2C_PKT_READADDR) & 0x3FFFF;
        let free = if wp >= rp { size - (wp - rp) } else { rp - wp };
        if free != size {
            return Err(Fail("H2C queue mismatch", free));
        }
        match self.chip {
            Chip::Rtl8821c => self.chip_mac_init(),
            Chip::Rtl8822b => self.mac_init_8822b(),
            Chip::Rtl8822c => self.mac_init_8822c(),
            Chip::Rtl8723d => {}
        }
        // Driver info (the PHY status) in front of each received frame.
        self.w8(0x060F, 4);
        let v = self.r8(0x0114 + 1);
        self.w8(0x0114 + 1, (v & 0xF0) | 0xF);
        self.set32(reg::RCR, RCR_APP_PHYSTS);
        self.clr32(0x07D0 + 4, (1 << 8) | (1 << 9));
        Ok(())
    }

    /// The rest of stage 5 on an 802.11n chip: the page counts in RQPN,
    /// the boundaries, the LLT, the chip's MAC settings, the driver info
    /// (__priority_queue_cfg_legacy, rtw8723x_mac_init, rtw_drv_info_cfg).
    fn mac_init_11n(&mut self) -> Res<()> {
        let f = self.fifo;
        let q = f.queues;
        // Normal and extra pages; high, low and public pages, loaded.
        self.w32(0x0214, q[2] | (q[3] << 16));
        self.w32(0x0200, (1 << 31) | q[0] | (q[1] << 8) | (f.pub_pages << 16));
        let b = f.boundary as u8;
        self.w8(0x0114, b);
        self.w16(0x0116, (f.rxff_size - hw::REPORT_BUF - 1) as u16);
        self.w8(0x0209, b);
        self.w8(0x0424, b);
        self.w8(0x0425, b);
        self.w8(0x045D, b);
        self.set32(0x0224, 1 << 16);
        if !self.poll32(0x0224, 1 << 16, 0, 1000, 10) {
            return Err(Fail("LLT init timed out", 0));
        }
        // rtw8723x_mac_init.
        self.w8(reg::FWHW_TXQ_CTRL + 1, 0x1F);
        self.w32(0x0604, 0x3200);
        self.w16(reg::RXFLTMAP0, 0xFFFF);
        self.w16(reg::RXFLTMAP0 + 2, 0x400);
        self.w16(reg::RXFLTMAP2, 0xFFFF);
        self.w32(reg::RCR, RCR_INIT_11N);
        self.w32(0x0304, 0);
        self.w32(0x01C0, 0);
        self.w8(0x0577, 3);
        self.w8(0x0976, 0);
        // Driver info: no fix for zero-length descriptors here.
        self.w8(0x060F, 4);
        self.set32(reg::RCR, RCR_APP_PHYSTS);
        self.clr32(0x07D0 + 4, (1 << 8) | (1 << 9));
        Ok(())
    }

    /// The RTL8821C part of the MAC settings (Linux rtw8821c_mac_init).
    fn chip_mac_init(&self) {
        self.w8(0x0455, 0x70);
        self.set8(0x045E, 1 << 2);
        let pre = (0x1E4u16 | (1 << 11)).to_le_bytes();
        self.w8(0x04E5, pre[0]);
        self.w8(0x04E6, pre[1]);
        self.w32(0x04C8, 0xFF | (8 << 8) | (0x20 << 16) | (0x20 << 24));
        self.w16(0x04CE, 1 | (8 << 8));
        for a in [0x1448, 0x144A, 0x144C, 0x144E] {
            self.w16(a, 6);
        }
        self.set8(0x0480, 1 << 5);
        self.clr8(0x05B4, (1 << 4) | (1 << 5) | (1 << 6));
        self.w16(reg::TXPAUSE, 0);
        self.w8(0x051B, 9);
        self.w8(0x0512, 0x19);
        self.w32(0x0514, 0x0A | (0x0E << 8) | (0x10 << 16) | (0x10 << 24));
        self.w16(0x0502, 0x186);
        self.w16(0x0506, 0x3BC);
        self.w32(0x0544, 5 | (0x1B << 16));
        self.w16(0x055E, 0x30 | (0x30 << 8));
        self.set8(reg::BCN_CTRL, 1 << 3);
        self.w32(0x0540, 4 | (0x64 << 8));
        self.w8(0x0558, 4);
        self.w8(0x0559, 2);
        self.clr8(0x0521, 1 << 4);
        self.w32(reg::RXFLTMAP0, 0x0FFF_FFFF);
        self.w16(reg::RXFLTMAP2, 0xFFFF);
        self.w32(reg::RCR, RCR_INIT);
        self.w8(0x060C, 24);
        self.w8(0x0606, 0x30);
        self.w8(0x0605, 0x30);
        self.w8(0x0639, 0x40);
        self.set8(0x066C, 1 << 1);
        self.set8(0x0718, 1 << 6);
        self.w32(0x07D8, 0xb081_0041);
        self.w8(0x07D4, 0x98);
    }

    /// Our address, every frame received (the kernel's station filters).
    pub fn set_addresses(&self, mac: &[u8; 6], bssid: Option<&[u8; 6]>) {
        for (i, b) in mac.iter().enumerate() {
            self.w8(reg::MACID + i as u16, *b);
        }
        let z = [0u8; 6];
        for (i, b) in bssid.unwrap_or(&z).iter().enumerate() {
            self.w8(reg::BSSID + i as u16, *b);
        }
        // Network type in CR bits 17:16: 2 linked station, 0 no link.
        let t = if bssid.is_some() { 2 } else { 0 };
        let v = self.r8(reg::CR + 2);
        self.w8(reg::CR + 2, (v & !0x03) | t);
        let rcr = self.r32(reg::RCR);
        self.w32(reg::RCR, rcr | RCR_AAP | RCR_ADF | RCR_APP_PHYSTS);
    }

    // -- Baseband and radio ------------------------------------------------

    pub(crate) fn run_ops(&self, ops: &[Op]) {
        for op in ops {
            match *op {
                Op::Delay(us) => self.udelay(us),
                Op::W8(a, v) => self.w8(a, v),
                Op::W32(a, v) => self.w32(a, v),
                Op::Mask(a, m, v) => self.w32(a, (self.r32(a) & !m) | (v & m)),
                Op::Rf(p, a, v) => self.rf_write(p, a, v),
            }
        }
    }

    /// Stage 6: the baseband and radio tables (Linux rtw8821c_phy_set_param).
    pub fn phy_set_param(&mut self) -> usize {
        match self.chip {
            Chip::Rtl8822c => return self.phy_set_param_8822c(),
            Chip::Rtl8822b => return self.phy_set_param_8822b(),
            Chip::Rtl8723d => return self.phy_set_param_8723d(),
            Chip::Rtl8821c => {}
        }
        self.set8(reg::SYS_FUNC_EN, 1 << 6);
        self.set8(reg::SYS_FUNC_EN, 0x03);
        self.clr8(reg::SYS_FUNC_EN, 0x03);
        self.set8(reg::SYS_FUNC_EN, 0x03);
        self.w8(reg::RF_CTRL, 7);
        self.udelay(10);
        self.w8(reg::WLRF1 + 3, 7);
        self.udelay(10);
        self.clr32(0x0808, (1 << 28) | (1 << 29));
        let c = hw::Cond::new(self.cut, self.efuse.pkg, self.efuse.rfe).bus(self.usb());
        let ops = hw::tables(self.chip, c);
        self.run_ops(&ops);
        let xtal = (self.efuse.xtal & 0x3f) as u32;
        self.mask32(reg::AFE_CTRL1, 0x7e00_0000, xtal);
        self.mask32(reg::AFE_CTRL2, 0x7e, xtal);
        self.clr32(0x0a2c, (1 << 18) | (1 << 22));
        self.set32(0x0808, (1 << 28) | (1 << 29));
        self.ch_param = [self.r32(0x0a24), self.r32(0x0a28), self.r32(0x0aac)];
        ops.len()
    }

    fn switch_rf(&self, mode: u8) {
        self.set32(reg::CPU_DMEM_CON, 1 << 16);
        self.set32(0x0000, 1 << 26);
        let mut v = self.r32(reg::RFECTL);
        match mode {
            // BTG: the antenna shared with Bluetooth.
            0 => {
                v |= 1 << 16;
                v &= !((1 << 18) | (1 << 20) | (1 << 22) | (1 << 21) | (1 << 23));
                self.w8(0x0a84 + 2, 0x0e);
                self.w16(0x0a80, 0xfc84);
            }
            // WLG.
            1 => {
                v |= (1 << 20) | (1 << 22) | (1 << 21);
                v &= !((1 << 16) | (1 << 18) | (1 << 23));
                self.w8(0x0a84 + 2, 0x12);
                self.w16(0x0a80, 0x7532);
            }
            // WLA.
            _ => {
                v |= (1 << 20) | (1 << 22) | (1 << 23);
                v &= !((1 << 16) | (1 << 18) | (1 << 21));
            }
        }
        self.w32(reg::RFECTL, v);
    }

    /// Tunes to `ch`, 20 MHz (Linux rtw8821c_set_channel).
    pub fn set_channel(&mut self, ch: u8) {
        match self.chip {
            Chip::Rtl8822c => {
                self.set_channel_8822c(ch);
                self.channel = ch;
                return;
            }
            Chip::Rtl8822b => return self.set_channel_8822b(ch),
            Chip::Rtl8723d => {
                self.set_channel_8723d(ch);
                self.channel = ch;
                return;
            }
            Chip::Rtl8821c => {}
        }
        let five = ch > 14;
        // Baseband.
        if !five {
            self.set32(0x0808, 1 << 28);
            self.clr32(0x0454, 1 << 7);
            self.clr32(0x0a80, 1 << 18);
            self.mask32(0x0814, 0xFC00, 15);
            self.mask32(0x0c1c, 0xf00, 0);
            self.mask32(0x0860, 0x1ffe_0000, 0x96a);
            if ch == 14 {
                self.w32(0x0a24, 0xb81c);
                self.mask32(0x0a28, 0xffff, 0);
                self.w32(0x0aac, 0x3667);
            } else {
                self.w32(0x0a24, self.ch_param[0]);
                self.mask32(0x0a28, 0xffff, self.ch_param[1] & 0xffff);
                self.w32(0x0aac, self.ch_param[2]);
            }
        } else {
            self.set32(0x0a80, 1 << 18);
            self.set32(0x0454, 1 << 7);
            self.clr32(0x0808, 1 << 28);
            self.mask32(0x0814, 0xFC00, 15);
            let sub = if ch <= 64 {
                1
            } else if ch <= 144 {
                2
            } else {
                3
            };
            self.mask32(0x0c1c, 0xf00, sub);
            let f = if ch <= 48 {
                0x494
            } else if ch <= 64 {
                0x453
            } else if ch <= 116 {
                0x452
            } else {
                0x412
            };
            self.mask32(0x0860, 0x1ffe_0000, f);
        }
        let v = self.r32(0x08ac);
        self.w32(0x08ac, (v & 0xffcf_fc00) | 0x1001_0000);
        self.set32(0x08c4, 1 << 30);
        // Baseband swing.
        let s = hw::swing(if five { self.efuse.swing_5g } else { self.efuse.swing_2g });
        self.mask32(0x0c1c, 0xffe0_0000, s);
        self.channel_mac(five);
        // Radio.
        let mut rf = self.rf_read(0, 0x18);
        rf &= !((1 << 16) | (1 << 9) | (1 << 8) | 0xff | (1 << 18) | (1 << 17) | (1 << 11) | (1 << 10));
        if five {
            rf |= (1 << 16) | (1 << 8);
        }
        rf |= ch as u32;
        if (100..=140).contains(&ch) {
            rf |= 1 << 17;
        } else if ch > 140 {
            rf |= 1 << 18;
        }
        rf |= (1 << 11) | (1 << 10);
        if !five {
            self.switch_rf(if self.efuse.rfe_btg { 0 } else { 1 });
            self.rf_mask(0, 0xdf, 1 << 6, 1);
            self.rf_mask(0, 0x64, 0xf, 0xf);
        } else {
            self.switch_rf(2);
            self.rf_mask(0, 0xdf, 1 << 6, 0);
        }
        self.rf_write(0, 0x18, rf);
        self.rf_mask(0, 0xb8, 1 << 19, 0);
        self.rf_mask(0, 0xb8, 1 << 19, 1);
        // Receive filters, 20 MHz.
        self.mask32(0x0948, 0x3000_0000, 2);
        self.mask32(0x094c, 0x3000_0000, 2);
        self.set32(0x0c20, 1 << 31);
        self.clr32(0x08f0, 1 << 31);
        // Transmit power.
        let idx = hw::power_indexes(&self.efuse.power, ch, self.chip);
        for (i, w) in idx.chunks(4).enumerate() {
            self.w32(reg::TXPWR_BASE + (i as u16) * 4, u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        }
        self.channel = ch;
    }

    /// The MAC side of a 20 MHz channel (rtw_set_channel_mac).
    pub(crate) fn channel_mac(&self, five: bool) {
        self.w8(reg::DATA_SC, 0);
        self.clr32(0x0668, (1 << 7) | (1 << 8));
        // An 802.11n chip stops here: its AFE_CTRL1 holds the PLL.
        if self.chip.wcpu_11n() {
            return;
        }
        self.mask32(reg::AFE_CTRL1, 0x0030_0000, 0);
        self.w8(reg::USTIME_TSF, 80);
        self.w8(reg::USTIME_EDCA, 80);
        if five {
            self.set8(reg::CCK_CHECK, 1 << 7);
        } else {
            self.clr8(reg::CCK_CHECK, 1 << 7);
        }
    }

    /// The I/Q calibration, by the firmware (by the driver on the
    /// RTL8723D); true when it reported done.
    pub fn iqk(&mut self) -> bool {
        if self.chip == Chip::Rtl8723d {
            return self.iqk_8723d();
        }
        if self.chip == Chip::Rtl8822c {
            // rtw8822c_do_iqk: payload 1 clears the old results.
            if self.h2c_packet(hw::H2C_IQK, &[1]).is_err() {
                return false;
            }
            let ok = justdrv::wait_until(6000, || self.r8(0x2d9c) == 0xaa);
            self.w8(0x1b10, 0);
            return ok;
        }
        if self.h2c_packet(hw::H2C_IQK, &[0]).is_err() {
            return false;
        }
        let ok = justdrv::wait_until(6000, || self.rf_read(0, 0x08) == 0xabcde);
        self.rf_write(0, 0x08, 0);
        ok
    }

    // -- Running -------------------------------------------------------------

    /// One 802.11 frame out, on the management or best-effort ring.
    pub fn tx(&mut self, frame: &[u8], data: bool) -> Result<(), &'static str> {
        self.reclaim();
        let group = frame[4] & 1 != 0;
        let q = if data { hw::qsel::BE } else { hw::qsel::MGMT };
        let dsz = self.chip.tx_desc_size();
        let mut t = hw::TxInfo::frame(frame.len() as u16, q, self.channel, group, data);
        t.offset = dsz as u8;
        let desc = hw::tx_desc(&t);
        if self.usb() {
            self.usb_send(&desc, frame, 1)?;
            self.tx_done += 1;
            return Ok(());
        }
        let ring = {
            let p = self.pci.as_mut().ok_or("no DMA rings")?;
            if data {
                &mut p.be
            } else {
                &mut p.mgmt
            }
        };
        let wp = Self::ring_put(ring, &desc[..dsz], frame, false)?;
        let idx = ring.idx;
        self.w16(idx, wp);
        Ok(())
    }

    /// Takes back the slots the card has sent.
    pub fn reclaim(&mut self) {
        let Some(mut p) = self.pci.take() else { return };
        for r in [&mut p.mgmt, &mut p.be] {
            let hw_rp = ((self.r32(r.idx) >> 16) & 0xfff) as u16;
            if hw_rp < r.len && hw_rp != r.rp {
                let n = (hw_rp + r.len - r.rp) % r.len;
                self.tx_done += n as u32;
                r.rp = hw_rp;
            }
        }
        self.pci = Some(p);
    }

    /// The signal of a frame from its PHY status.
    fn rssi(&self, ps: &[u8]) -> i8 {
        match self.chip {
            Chip::Rtl8821c => hw::rx_rssi(ps, self.efuse.rfe),
            Chip::Rtl8822b => hw::rx_rssi_8822b(ps, self.paths),
            Chip::Rtl8822c => hw::rx_rssi_8822c(ps, self.paths, self.cck_bnd),
            Chip::Rtl8723d => hw::rx_rssi_8723d(ps),
        }
    }

    /// The 802.11 frame of a received packet `b` that `rx` describes,
    /// unless it is a firmware report or damaged.
    fn frame(&mut self, b: &[u8], rx: &Rx) -> Option<Frame> {
        if rx.c2h {
            return None;
        }
        if rx.crc_err || rx.icv_err || rx.len < 4 + 10 || rx.start + rx.len > b.len() {
            self.rx_bad += 1;
            return None;
        }
        let rssi = rx.phy.map(|p| self.rssi(&b[p..(p + 32).min(b.len())])).unwrap_or(-100);
        // The card leaves the FCS on.
        Some(Frame { data: b[rx.start..rx.start + rx.len - 4].to_vec(), rssi })
    }

    /// The frames the card has received since the last call (PCIe).
    pub fn poll_rx(&mut self) -> Vec<Frame> {
        let mut out = Vec::new();
        let Some(mut p) = self.pci.take() else { return out };
        let hw_wp = ((self.r32(reg::RXQ_IDX) >> 16) & 0xfff) as usize;
        if hw_wp < RX_SLOTS {
            let mut rp = p.rx.rp as usize;
            while rp != hw_wp {
                let b = p.rx.bufs[rp].as_slice();
                if let Some(rx) = hw::rx_desc(b) {
                    if let Some(f) = self.frame(b, &rx) {
                        out.push(f);
                    }
                }
                rx_refill(&p.rx, rp);
                rp = (rp + 1) % RX_SLOTS;
            }
            p.rx.rp = rp as u16;
            self.w16(reg::RXQ_IDX, rp as u16);
        }
        self.pci = Some(p);
        out
    }

    /// The frames in one USB receive transfer: packets one after the
    /// other, each on an 8-byte boundary (rtw_usb_rx_handler).
    pub fn parse_usb(&mut self, buf: &[u8]) -> Vec<Frame> {
        let mut out = Vec::new();
        let mut at = 0;
        while at + hw::RX_DESC <= buf.len() {
            let b = &buf[at..];
            let Some(rx) = hw::rx_desc(b) else { break };
            if rx.start + rx.len > b.len() {
                self.rx_bad += 1;
                break;
            }
            if let Some(f) = self.frame(b, &rx) {
                out.push(f);
            }
            at += hw::usb_rx_next(&rx);
        }
        out
    }

    pub fn irq_enable(&self) {
        if self.usb() {
            return;
        }
        self.w32(reg::HIMR0, hw::irq::HIMR0);
        self.w32(reg::HIMR1, hw::irq::HIMR1);
        // No third interrupt register on an 802.11n chip.
        if !self.chip.wcpu_11n() {
            self.w32(reg::HIMR3, hw::irq::HIMR3);
        }
    }

    pub fn irq_ack(&self) {
        if self.usb() {
            return;
        }
        let n = if self.chip.wcpu_11n() { 2 } else { 3 };
        for a in [reg::HISR0, reg::HISR1, reg::HISR3].into_iter().take(n) {
            let v = self.r32(a);
            if v != 0 && v != u32::MAX {
                self.w32(a, v);
            }
        }
    }
}
