//! The RTL8723D parts of the bring-up: the baseband and radio set-up with
//! the MAC timings, the radio's LC calibration, channels (with the spur
//! notch of channels 13 and 14), transmit power, the antenna given to
//! Wi-Fi (Bluetooth coexistence in its Wi-Fi-only mode), and the I/Q
//! calibration, which on this chip the driver does itself.
//!
//! The sequences follow the Linux rtw88 driver (rtw8723d.c, rtw8723x.c,
//! coex.c), Copyright(c) 2018-2019 Realtek Corporation, dual
//! GPL-2.0/BSD-3-Clause licence; written again in Rust, no code copied.

use crate::hw::Dev;
use rtw88_hw::{self as hw, reg};

/// The register and bits of each rate's transmit power index: CCK 1-11M,
/// OFDM 6-54M, MCS0-7 (rtw8723x_txagc).
const TXAGC: [(u16, u32); 20] = [
    (0x0e08, 0x0000_ff00),
    (0x086c, 0x0000_ff00),
    (0x086c, 0x00ff_0000),
    (0x086c, 0xff00_0000),
    (0x0e00, 0x0000_00ff),
    (0x0e00, 0x0000_ff00),
    (0x0e00, 0x00ff_0000),
    (0x0e00, 0xff00_0000),
    (0x0e04, 0x0000_00ff),
    (0x0e04, 0x0000_ff00),
    (0x0e04, 0x00ff_0000),
    (0x0e04, 0xff00_0000),
    (0x0e10, 0x0000_00ff),
    (0x0e10, 0x0000_ff00),
    (0x0e10, 0x00ff_0000),
    (0x0e10, 0xff00_0000),
    (0x0e14, 0x0000_00ff),
    (0x0e14, 0x0000_ff00),
    (0x0e14, 0x00ff_0000),
    (0x0e14, 0xff00_0000),
];

// I/Q calibration registers (rtw8723x.h).
const IQK_MODE: u16 = 0x0e28;
const IQK_MODE_MASK: u32 = 0xffff_ff00;
const IQK_ON: u32 = 0x80_8000;
const TXIQK_TONE_A: u16 = 0x0e30;
const RXIQK_TONE_A: u16 = 0x0e34;
const TXIQK_PI_A: u16 = 0x0e38;
const RXIQK_PI_A: u16 = 0x0e3c;
const TXIQK: u16 = 0x0e40;
const RXIQK: u16 = 0x0e44;
const IQK_AGC_PTS: u16 = 0x0e48;
const IQK_AGC_RSP: u16 = 0x0e4c;
const TX_IQK_TONE_B: u16 = 0x0e50;
const RX_IQK_TONE_B: u16 = 0x0e54;
const RES_TX: u16 = 0x0e94;
const RES_TY: u16 = 0x0e9c;
const RES_RX: u16 = 0x0ea4;
const RES_RY: u16 = 0x0eac;
const RES_MASK: u32 = 0x03ff_0000;
const BB_SEL_BTG: u16 = 0x0948;

/// What the calibration changes and puts back (rtw8723x_iqk_backup_regs).
const ADDA_REGS: [u16; 16] =
    [0x85c, 0xe6c, 0xe70, 0xe74, 0xe78, 0xe7c, 0xe80, 0xe84, 0xe88, 0xe8c, 0xed0, 0xed4, 0xed8, 0xedc, 0xee0, 0xeec];
const MAC8_REGS: [u16; 3] = [0x522, 0x550, 0x551];
const BB_REGS: [u16; 9] = [0xc04, 0xc08, 0x874, 0xb68, 0xb6c, 0x870, 0x860, 0x864, 0xa04];
const ADDA_ON: u32 = 0x03c0_0016;
/// The value given to the LTE window's grant register during the
/// calibration.
const IQK_LTE_GNT: u32 = 0x0000_ff00;

/// One calibration side: S1 (path A) and S0 (path B) of the one radio
/// (rtw_8723d_iqk_cfg).
struct IqkCfg {
    bb_sel_btg: u32,
    lutwe: u8,
    txiqk_pi: u32,
    padlut: u8,
    gaintx: u8,
    bspad: u8,
    wlint: u32,
    wlsel: u32,
    iqkpts: u32,
}

const IQK_S1: IqkCfg = IqkCfg {
    bb_sel_btg: 0x9900_0000,
    lutwe: 0xef,
    txiqk_pi: 0x8214_019f,
    padlut: 0xdf,
    gaintx: 0x56,
    bspad: 0x54,
    wlint: 0xe0d,
    wlsel: 0x60d,
    iqkpts: 0xfa00_0000,
};

const IQK_S0: IqkCfg = IqkCfg {
    bb_sel_btg: 0x9900_0280,
    lutwe: 0xee,
    txiqk_pi: 0x8214_018a,
    padlut: 0xde,
    gaintx: 0x66,
    bspad: 0x64,
    wlint: 0xe6d,
    wlsel: 0x66d,
    iqkpts: 0xf900_0000,
};

const TX_OK: u8 = 1;
const RX_OK: u8 = 2;

struct IqkBackup {
    adda: [u32; 16],
    mac8: [u8; 3],
    mac32: u32,
    bb: [u32; 9],
    igia: u32,
    igib: u32,
    bb_sel_btg: u32,
    btg_sel: u8,
    lte_path: u32,
    lte_gnt: u32,
}

impl Dev {
    /// Stage 6 on the RTL8723D: the domains on, the tables, the MAC
    /// timings, the LC calibration, the antenna (rtw8723d_phy_set_param).
    pub(crate) fn phy_set_param_8723d(&mut self) -> usize {
        // Baseband and radio on.
        self.w16(reg::SYS_FUNC_EN, self.r16(reg::SYS_FUNC_EN) | (1 << 13) | (1 << 1) | (1 << 0));
        self.set8(reg::RF_CTRL, 0x07);
        self.w8(0x0025, 0x80);
        let c = hw::Cond::new(self.cut, self.efuse.pkg, self.efuse.rfe).bus(self.usb());
        let ops = hw::tables(self.chip, c);
        self.run_ops(&ops);
        // After the tables.
        self.clr32(reg::RCR, 1 << 11);
        self.set8(0x05A7, 1 << 0);
        self.w16(0x0078, self.r16(0x0078) | (1 << 4) | (1 << 15));
        let x = (self.efuse.xtal & 0x3f) as u32;
        self.mask32(0x002C, 0x00ff_f000, x | (x << 6));
        self.set32(0x0800, (1 << 24) | (1 << 25));
        if self.efuse.afe >> 4 == 14 {
            self.set32(0x002C, 1 << 28);
            self.clr32(0x0024, 0xf0);
            self.set32(0x007C, 1 << 29);
            self.clr32(0x007C, 1 << 28);
        }
        // MAC timings (the WLAN_* values of rtw8723x.h).
        self.w8(0x051B, 9);
        self.w8(reg::FWHW_TXQ_CTRL + 1, 0x1F);
        self.w16(0x042A, 0x3030);
        self.w32(0x04CC, 0x0201_ffff);
        self.w8(0x055A, 0x2);
        self.w8(reg::BCN_CTRL, (1 << 4) | (1 << 3) | (1 << 2));
        let v = (self.r32(0x0540) & !0xfffff) | 4 | (0x64 << 8);
        self.w8(0x0540, v as u8);
        self.w8(0x0512, 0);
        self.w8(0x051A, 0x16);
        self.w16(0x0546, 0x40);
        self.w16(0x063A, 0x100a);
        self.w16(0x0514, 0x100a);
        self.w16(0x0516, 0x100a);
        self.w8(0x04C7, 0x80);
        self.w8(0x060C, 0x17);
        self.w8(0x04CA, 0x0A);
        self.w8(0x0456, 0x1C);
        self.w8(0x004E, 0x82);
        // PCIe latency tolerance.
        self.w32(0x0798, 0x9003_9003);
        self.w32(0x079C, 0x883c_883c);
        self.w32(0x07A4, 0xCB00_4010);
        self.w32(0x07A8, 0x0123_3425);
        // Data dropped when its descriptor offset is wrong.
        self.w16(0x020C, self.r16(0x020C) | (1 << 9));
        self.lck_8723d();
        self.mask32(0x0c50, 0xff, 0x50);
        self.mask32(0x0c50, 0xff, 0x20);
        self.coex_wifi_only_8723d();
        ops.len()
    }

    /// The radio's LC tank calibration: transmit paused, RF 0x18 bit 15
    /// up until the radio drops it (rtw8723x_lck).
    fn lck_8723d(&self) {
        let ctx = self.r8(0x0d03);
        let cont = ctx & 0x70 != 0;
        if cont {
            self.w8(0x0d03, ctx & !0x70);
        } else {
            self.w8(reg::TXPAUSE, 0xFF);
        }
        let lc = self.rf_read(0, 0x18);
        self.rf_write(0, 0x18, lc | (1 << 15));
        let mut done = false;
        for _ in 0..100 {
            if self.rf_read(0, 0x18) & (1 << 15) == 0 {
                done = true;
                break;
            }
            justdrv::sleep_ms(10);
        }
        if !done {
            justdrv::warn!("LC calibration: no answer from the radio");
        }
        self.rf_write(0, 0x18, lc);
        if cont {
            self.w8(0x0d03, ctx);
        } else {
            self.w8(reg::TXPAUSE, 0);
        }
    }

    /// A field of an LTE-window register (rtw_coex_write_indirect_reg).
    fn lte_mask(&self, addr: u32, mask: u32, v: u32) {
        let shift = mask.trailing_zeros();
        let old = self.lte_read(addr);
        self.lte_write(addr, (old & !mask) | ((v << shift) & mask));
    }

    /// Bluetooth coexistence in its Wi-Fi-only mode: the antenna on the
    /// Wi-Fi side, the grants fixed in software, Bluetooth told that Wi-Fi
    /// is on (rtw_coex_power_on_setting, rtw_coex_init_hw_config with
    /// wifi_only, the rtw8723d_coex_cfg_* functions). Nothing is shared in
    /// time with Bluetooth.
    fn coex_wifi_only_8723d(&self) {
        let share = self.efuse.bt_setting & 1 != 0;
        let aux = self.efuse.bt_setting & (1 << 6) != 0;
        // The debug outputs off (rtw8723d_coex_cfg_gnt_debug).
        self.clr8(0x004E, 1 << 6);
        self.clr8(0x0067, 1 << 0);
        self.clr8(0x004A, 1 << 4);
        self.clr8(0x0042, 1 << 1);
        self.clr8(0x0067, 1 << 1);
        self.clr8(0x0066, 1 << 7);
        self.clr8(0x0009, 1 << 1);
        self.clr8(0x0073, 1 << 3);
        // The beacon function on (TBTT interrupt).
        self.set8(reg::BCN_CTRL, 1 << 3);
        // The antenna, main or auxiliary (rtw8723d_coex_cfg_rfe_type).
        let sel = match (share, aux) {
            (true, true) => 0x80,
            (true, false) => 0x200,
            (false, true) => 0x280,
            (false, false) => 0,
        };
        self.w16(BB_SEL_BTG, sel);
        // LTE coexistence off on the Wi-Fi side.
        self.lte_mask(0x38, 1 << 7, 0);
        self.lte_mask(0xa0, 0xffff, 0xffff);
        self.lte_mask(0xa4, 0xffff, 0xffff);
        // rtw8723x_coex_cfg_init: BT report every 5 slots, BT counters, PTA.
        self.set8(reg::BCN_CTRL, 1 << 3);
        let v = self.r8(0x0790);
        self.w8(0x0790, (v & !0x3f) | 0x5);
        self.w8(0x0778, 0x1);
        self.set32(0x0040, (1 << 5) | (1 << 9));
        self.set8(0x04C6, 1 << 4);
        // Our responses, beacons and beacon queue at high priority.
        self.set8(0x06CC, (1 << 3) | (1 << 4));
        self.set8(0x06CF, 1 << 3);
        // Wi-Fi only: GNT_BT low and GNT_WL high in software, the path
        // owned by Wi-Fi (LTE mux and the BTG switch).
        self.lte_mask(0x38, 0xc000, 1);
        self.lte_mask(0x38, 0x0c00, 1);
        self.lte_mask(0x38, 0x3000, 3);
        self.lte_mask(0x38, 0x0300, 3);
        self.set8(0x0073, 1 << 2);
        self.set8(0x0067, 1 << 7);
        // Score board: Wi-Fi active and on.
        self.w16(0x00AA, 0x8000 | 0x3);
        // Coexistence table 1 when the antenna is shared.
        if share {
            self.w32(0x06C0, 0x5555_5555);
            self.w32(0x06C4, 0x5555_5555);
            self.w32(0x06C8, 0xf0ff_ffff);
        }
    }

    /// Tunes to `ch` (1-13, 14), 20 MHz (rtw8723d_set_channel), with the
    /// transmit power of the channel.
    pub(crate) fn set_channel_8723d(&mut self, ch: u8) {
        // Radio: the channel on both paths, 20 MHz on path A.
        let mut a = self.rf_read(0, 0x18);
        let mut b = self.rf_read(1, 0x18);
        a = (a & !0xff) | ch as u32;
        b = (b & !0xff) | ch as u32;
        a = (a & !(3 << 10)) | (3 << 10);
        self.rf_write(0, 0x18, a);
        self.rf_write(1, 0x18, b);
        self.spur_cal_8723d(ch);
        self.channel_mac(false);
        // Baseband: the CCK filter, 20 MHz.
        let (f0, f1, f2) = if ch <= 13 { (0x64B8_0C1C, 0x0000_8810, 0x0123_5667) } else { (0x0000_B81C, 0, 0x0000_3667) };
        self.w32(0x0a24, f0);
        self.w32(0x0a28, f1);
        self.w32(0x0aac, f2);
        self.clr32(0x0800, 1);
        self.clr32(0x0900, 1);
        self.set32(0x0954, 1 << 19);
        self.mask32(0x0954, 0x0f00_0000, 0xa);
        // Transmit power (rtw8723x_set_tx_power_index).
        let idx = hw::power_indexes(&self.efuse.power, ch, self.chip);
        for (i, &(a, m)) in TXAGC.iter().enumerate() {
            self.mask32(a, m, idx[i] as u32);
        }
    }

    /// Channels 13 and 14: a notch filter when the receiver sees the spur
    /// (rtw8723d_spur_cal).
    fn spur_cal_8723d(&self, ch: u8) {
        let notch = match ch {
            13 | 14 => {
                let f = if ch == 13 { 0xfccd } else { 0xff9a };
                self.w32(0x088c, 0xccf0_00c0);
                self.w32(0x0808, f);
                self.w32(0x0808, 0x40_0000 | f);
                justdrv::sleep_ms(30);
                let over = self.r32(0x08b4) >= 0x16;
                self.w32(0x0808, f);
                self.w32(0x088c, 0xccc0_00c0);
                over
            }
            _ => false,
        };
        let csi = |c: [u32; 4]| {
            for (i, v) in c.iter().enumerate() {
                self.w32(0x0d40 + 4 * i as u16, *v);
            }
        };
        if notch {
            self.mask32(0x0c40, 0x1f00_0000, if ch == 13 { 0xb } else { 0x5 });
            self.set32(0x0c40, 1 << 9);
            csi(if ch == 13 { [0x0400_0000, 0, 0, 0] } else { [0, 0, 0, 0x0008_0000] });
            self.set32(0x0d2c, 1 << 28);
        } else {
            self.mask32(0x0c40, 0x1f00_0000, 0x1f);
            self.clr32(0x0c40, 1 << 9);
            csi([0; 4]);
            self.clr32(0x0d2c, 1 << 28);
        }
    }

    // -- I/Q calibration --------------------------------------------------

    fn iqk_mode(&self, on: bool) {
        self.mask32(IQK_MODE, IQK_MODE_MASK, if on { IQK_ON } else { 0 });
    }

    fn iqk_lte_gnt(&self, data: u32) {
        self.w32(0x07C4, data);
        self.w32(0x07C0, 0xc002_0038);
        self.set32(0x0070, 1 << 26);
    }

    fn iqk_backup(&self) -> IqkBackup {
        let btg_sel = self.r8(0x0067);
        let lte_path = self.r32(0x0070);
        self.w32(0x07C0, 0x800f_0038);
        self.udelay(1000);
        let lte_gnt = self.r32(0x07C8);
        let mut b = IqkBackup {
            adda: [0; 16],
            mac8: [0; 3],
            mac32: self.r32(0x0040),
            bb: [0; 9],
            igia: self.r32(0x0c50) & 0xff,
            igib: self.r32(0x0c58) & 0xff,
            bb_sel_btg: self.r32(BB_SEL_BTG),
            btg_sel,
            lte_path,
            lte_gnt,
        };
        for (v, &a) in b.adda.iter_mut().zip(ADDA_REGS.iter()) {
            *v = self.r32(a);
        }
        for (v, &a) in b.mac8.iter_mut().zip(MAC8_REGS.iter()) {
            *v = self.r8(a);
        }
        for (v, &a) in b.bb.iter_mut().zip(BB_REGS.iter()) {
            *v = self.r32(a);
        }
        b
    }

    fn iqk_restore_regs(&self, b: &IqkBackup) {
        for (&v, &a) in b.adda.iter().zip(ADDA_REGS.iter()) {
            self.w32(a, v);
        }
        for (&v, &a) in b.mac8.iter().zip(MAC8_REGS.iter()) {
            self.w8(a, v);
        }
        self.w32(0x0040, b.mac32);
        for (&v, &a) in b.bb.iter().zip(BB_REGS.iter()) {
            self.w32(a, v);
        }
        self.mask32(0x0c50, 0xff, 0x50);
        self.mask32(0x0c50, 0xff, b.igia);
        self.mask32(0x0c58, 0xff, 0x50);
        self.mask32(0x0c58, 0xff, b.igib);
        self.w32(TXIQK_TONE_A, 0x0100_8c00);
        self.w32(RXIQK_TONE_A, 0x0100_8c00);
    }

    fn iqk_restore_lte(&self, b: &IqkBackup) {
        self.w32(0x07C4, b.lte_gnt);
        self.w32(0x07C0, 0xc00f_0038);
        self.w32(0x0070, b.lte_path);
    }

    fn iqk_adda_on(&self) {
        for &a in &ADDA_REGS {
            self.w32(a, ADDA_ON);
        }
    }

    fn iqk_tx_failed(&self) -> bool {
        let fail = self.r32(RES_RY) & (1 << 28) != 0;
        let x = (self.r32(RES_TX) & RES_MASK) >> 16;
        let y = (self.r32(RES_TY) & RES_MASK) >> 16;
        fail || x == 0x142 || y == 0x42
    }

    fn iqk_rx_failed(&self) -> bool {
        let ry = self.r32(RES_RY);
        let fail = ry & (1 << 27) != 0;
        let x = (self.r32(RES_RX) & RES_MASK) >> 16;
        let y = hw::iqkxy_to_s32(((ry & RES_MASK) >> 16) as i32).unsigned_abs();
        fail || !(x > 0xe6 && x < 0x11a) || y >= 0x1a
    }

    fn iqk_one_shot(&self, tx: bool, cfg: &IqkCfg) {
        let pts = if tx { cfg.iqkpts } else { 0xf900_0000 };
        self.iqk_mode(true);
        self.iqk_lte_gnt(IQK_LTE_GNT);
        self.w32(0x07C0, 0x800f_0054);
        self.udelay(1000);
        self.w32(IQK_AGC_PTS, pts);
        self.w32(IQK_AGC_PTS, 0xf800_0000);
        if !self.poll32(RES_RY, 1 << 26, 1 << 26, 1000, 50) {
            justdrv::warn!("I/Q calibration: one shot not done");
        }
    }

    fn iqk_path_post(&self, cfg: &IqkCfg, b: &IqkBackup) {
        self.iqk_restore_lte(b);
        self.w32(BB_SEL_BTG, b.bb_sel_btg);
        self.iqk_mode(false);
        self.udelay(1000);
        self.rf_mask(0, cfg.padlut, 0x800, 0);
        self.rf_mask(0, 0x01, 1, 0);
        self.rf_mask(0, 0x02, 1, 0);
    }

    /// The radio's look-up table entry for the calibration tone.
    fn iqk_lut(&self, cfg: &IqkCfg, wa: u32, wd1: u32, wd0: u32, first_mask: u32) {
        if first_mask == 0xfffff {
            self.rf_write(0, cfg.lutwe, 0x80000);
        } else {
            self.rf_mask(0, cfg.lutwe, first_mask, 1);
        }
        self.rf_write(0, 0x33, wa);
        self.rf_write(0, 0x3e, wd1);
        self.rf_write(0, 0x3f, wd0);
        self.rf_write(0, cfg.lutwe, 0);
    }

    fn iqk_tx_path(&self, cfg: &IqkCfg, b: &IqkBackup) -> u8 {
        self.w32(BB_SEL_BTG, cfg.bb_sel_btg);
        self.iqk_mode(false);
        self.udelay(1000);
        self.iqk_lut(cfg, 0x00004, 0x0005d, 0xBFFE0, 0xfffff);
        self.w32(TXIQK_TONE_A, 0x0800_8c0c);
        self.w32(RXIQK_TONE_A, 0x3800_8c1c);
        self.w32(TXIQK_PI_A, cfg.txiqk_pi);
        self.w32(RXIQK_PI_A, 0x2816_0200);
        self.w32(TXIQK, 0x0100_7c00);
        self.w32(RXIQK, 0x0100_4800);
        self.w32(IQK_AGC_RSP, 0x0046_2911);
        // PA and PAD.
        self.rf_mask(0, cfg.padlut, 0x800, 1);
        self.rf_mask(0, cfg.gaintx, 0x600, 0);
        self.rf_mask(0, cfg.gaintx, 0x1e0, 3);
        self.rf_mask(0, 0x8d, 0x1f, 0xf);
        // LO leakage.
        self.rf_mask(0, cfg.lutwe, 0x10, 1);
        self.rf_mask(0, cfg.bspad, 1, 1);
        self.rf_write(0, 0x01, cfg.wlint);
        self.rf_write(0, 0x02, cfg.wlsel);
        self.iqk_one_shot(true, cfg);
        let st = if self.iqk_tx_failed() { 0 } else { TX_OK };
        self.iqk_path_post(cfg, b);
        st
    }

    fn iqk_rx_path(&self, cfg: &IqkCfg, b: &IqkBackup) -> u8 {
        self.w32(BB_SEL_BTG, cfg.bb_sel_btg);
        self.iqk_mode(false);
        self.w32(TXIQK, 0x0100_7c00);
        self.w32(RXIQK, 0x0100_4800);
        self.w32(TXIQK_TONE_A, 0x1800_8c1c);
        self.w32(RXIQK_TONE_A, 0x3800_8c1c);
        self.w32(TX_IQK_TONE_B, 0x3800_8c1c);
        self.w32(RX_IQK_TONE_B, 0x3800_8c1c);
        self.w32(TXIQK_PI_A, 0x8216_0000);
        self.w32(RXIQK_PI_A, 0x2816_0000);
        self.w32(IQK_AGC_RSP, 0x0046_a911);
        self.iqk_lut(cfg, 0x00006, 0x0005f, 0xa7ffb, 0xfffff);
        self.rf_mask(0, cfg.padlut, 0x800, 1);
        self.rf_mask(0, cfg.gaintx, 0x600, 0);
        self.rf_write(0, 0x01, cfg.wlint);
        self.rf_write(0, 0x02, cfg.wlsel);
        self.iqk_one_shot(false, cfg);
        let mut st = if self.iqk_tx_failed() { 0 } else { TX_OK };
        if st != 0 {
            // Second round, with the first round's transmit result.
            let x = (self.r32(RES_TX) & RES_MASK) >> 16;
            let y = (self.r32(RES_TY) & RES_MASK) >> 16;
            self.w32(TXIQK, 0x8000_7C00 | (x << 16) | y);
            self.w32(RXIQK, 0x0100_4800);
            self.w32(TXIQK_TONE_A, 0x3800_8c1c);
            self.w32(RXIQK_TONE_A, 0x1800_8c1c);
            self.w32(TX_IQK_TONE_B, 0x3800_8c1c);
            self.w32(RX_IQK_TONE_B, 0x3800_8c1c);
            self.w32(TXIQK_PI_A, 0x8217_0000);
            self.w32(RXIQK_PI_A, 0x2817_1400);
            self.w32(IQK_AGC_RSP, 0x0046_a8d1);
            self.iqk_mode(false);
            self.udelay(1000);
            self.iqk_lut(cfg, 0x00007, 0x0005f, 0xb3fdb, 0x80000);
            self.iqk_one_shot(false, cfg);
            if !self.iqk_rx_failed() {
                st |= RX_OK;
            }
        }
        self.iqk_path_post(cfg, b);
        st
    }

    fn iqk_rf_standby(&self, path: u8) {
        self.iqk_mode(false);
        self.udelay(1000);
        self.rf_write(path, 0x00, 0x10000);
        self.iqk_mode(true);
    }

    fn iqk_precfg(&self, s0: bool) {
        if s0 {
            self.iqk_rf_standby(0);
            self.iqk_adda_on();
        }
        self.iqk_mode(true);
        self.w32(TXIQK, 0x0100_7c00);
        self.w32(RXIQK, 0x0100_4800);
        if !s0 {
            self.iqk_rf_standby(1);
            self.iqk_adda_on();
        }
    }

    /// The four results of one side: transmit X, Y, receive X, Y; 0x100
    /// and 0 for what failed twice.
    fn iqk_side(&self, cfg: &IqkCfg, b: &IqkBackup, out: &mut [i32]) {
        let res = |a: u16| ((self.r32(a) & RES_MASK) >> 16) as i32;
        out[0] = 0x100;
        out[1] = 0;
        for _ in 0..2 {
            if self.iqk_tx_path(cfg, b) == TX_OK {
                out[0] = res(RES_TX);
                out[1] = res(RES_TY);
                break;
            }
        }
        out[2] = 0x100;
        out[3] = 0;
        for _ in 0..2 {
            if self.iqk_rx_path(cfg, b) == TX_OK | RX_OK {
                out[2] = res(RES_RX);
                out[3] = res(RES_RY);
                break;
            }
        }
    }

    fn iqk_one_round(&self, r: &mut [i32; 8], b: &IqkBackup) {
        self.iqk_adda_on();
        self.w8(reg::TXPAUSE, 0xff);
        self.mask32(0x0a04, 0x0f00_0000, 0xf);
        self.w32(0x0c04, 0x03a0_5611);
        self.w32(0x0c08, 0x0008_00e4);
        self.w32(0x0874, 0x2520_4200);
        self.iqk_precfg(false);
        self.iqk_side(&IQK_S1, b, &mut r[0..4]);
        self.iqk_precfg(true);
        self.iqk_side(&IQK_S0, b, &mut r[4..8]);
        self.iqk_mode(false);
        self.udelay(1000);
    }

    /// The S1 matrix: the transmit X and Y scaled by the old element D,
    /// the receive X and Y as measured (rtw8723d_iqk_fill_s1_matrix).
    fn iqk_fill_s1(&self, r: &[i32; 8]) {
        if r[0] == 0 {
            return;
        }
        let d = ((self.r32(0x0c80) >> 22) & 0x3ff) as i32;
        let (a, a_ext) = hw::iqk_mult(hw::iqkxy_to_s32(r[0]), d);
        self.mask32(0x0c80, 0x3ff, a as u32);
        self.mask32(0x0c4c, 1 << 31, a_ext as u32);
        let (c, c_ext) = hw::iqk_mult(hw::iqkxy_to_s32(r[1]), d);
        self.mask32(0x0c94, 0xf000_0000, ((c as u32) & 0x3c0) >> 6);
        self.mask32(0x0c80, 0x003f_0000, (c as u32) & 0x3f);
        self.mask32(0x0c4c, 1 << 29, c_ext as u32);
        if r[2] == 0 {
            return;
        }
        self.mask32(0x0c14, 0x3ff, r[2] as u32);
        self.mask32(0x0c14, 0xfc00, (r[3] as u32) & 0x3f);
        self.mask32(0x0ca0, 0xf000_0000, ((r[3] as u32) >> 6) & 0xf);
    }

    /// The S0 matrix (rtw8723d_iqk_fill_s0_matrix).
    fn iqk_fill_s0(&self, r: &[i32; 8]) {
        if r[4] == 0 {
            return;
        }
        let d = ((self.r32(0x0cd4) >> 13) & 0x3ff) as i32;
        let (a, a_ext) = hw::iqk_mult(hw::iqkxy_to_s32(r[4]), d);
        self.mask32(0x0cd0, 0x7fe, a as u32);
        self.mask32(0x0cd0, 1, a_ext as u32);
        let (c, c_ext) = hw::iqk_mult(hw::iqkxy_to_s32(r[5]), d);
        self.mask32(0x0cd4, 0x7fe, c as u32);
        self.mask32(0x0cd4, 1, c_ext as u32);
        if r[6] == 0 {
            return;
        }
        self.mask32(0x0cd8, 0x3ff, r[6] as u32);
        self.mask32(0x0cd8, 0x003f_f000, r[7] as u32);
    }

    /// The I/Q calibration done by the driver: up to three rounds until two
    /// agree, then the result written into the I/Q matrices
    /// (rtw8723d_phy_calibration). True when a result was found.
    pub(crate) fn iqk_8723d(&mut self) -> bool {
        let mut res = [[0i32; 8]; 4];
        let b = self.iqk_backup();
        let mut fin = None;
        'rounds: for i in 0..3 {
            // Path control to Wi-Fi, the LTE grants for the calibration.
            self.set32(0x0064, 1 << 31);
            self.iqk_lte_gnt(IQK_LTE_GNT);
            self.iqk_one_round(&mut res[i], &b);
            if i > 0 {
                self.iqk_restore_regs(&b);
            }
            self.iqk_restore_lte(&b);
            self.w8(0x0067, b.btg_sel);
            for j in 0..i {
                if hw::iqk_similar(&mut res, j, i) {
                    fin = Some(j);
                    break 'rounds;
                }
            }
        }
        if fin.is_none() && res[3].iter().sum::<i32>() != 0 {
            fin = Some(3);
        }
        if let Some(f) = fin {
            let r = res[f];
            self.iqk_fill_s1(&r);
            self.iqk_fill_s0(&r);
        }
        self.w32(BB_SEL_BTG, b.bb_sel_btg);
        fin.is_some()
    }
}
