//! The RTL8822B parts of the bring-up: MAC timings, the baseband and radio
//! set-up, the transmit and receive paths, channels with the CCA and
//! front-end settings of the card's RFE type, transmit power.
//!
//! The sequences follow the Linux rtw88 driver (rtw8822b.c), Copyright(c)
//! 2018-2019 Realtek Corporation, dual GPL-2.0/BSD-3-Clause licence;
//! written again in Rust, no code copied.

use crate::hw::{Dev, RCR_INIT};
use rtw88_hw::{self as hw, reg};

/// The CCA registers 0x82c, 0x830, 0x838 per column: one path 2.4 GHz, two
/// paths 2.4 GHz, one path 5 GHz, two paths 5 GHz.
type Cca = [[u32; 4]; 3];

const CCA_IFEM: Cca = [
    [0x75C97010, 0x75C97010, 0x75C97010, 0x75C97010],
    [0x79a0eaaa, 0x79A0EAAC, 0x79a0eaaa, 0x79a0eaaa],
    [0x87765541, 0x87746341, 0x87765541, 0x87746341],
];
const CCA_EFEM: Cca = [
    [0x75B86010, 0x75B76010, 0x75B86010, 0x75B76010],
    [0x79A0EAA8, 0x79A0EAAC, 0x79A0EAA8, 0x79a0eaaa],
    [0x87766451, 0x87766431, 0x87766451, 0x87766431],
];
const CCA_IFEM_EXT: Cca = [
    [0x75da8010, 0x75da8010, 0x75da8010, 0x75da8010],
    [0x79a0eaaa, 0x97A0EAAC, 0x79a0eaaa, 0x79a0eaaa],
    [0x87765541, 0x86666341, 0x87765561, 0x86666361],
];

/// Radio 0xbe bits 17:15 by 5 GHz channel, two channels a step.
const LOW_BAND: [u8; 15] = [0x7, 0x6, 0x6, 0x5, 0x0, 0x0, 0x7, 0xff, 0x6, 0x5, 0x0, 0x0, 0x7, 0x6, 0x6];
const MIDDLE_BAND: [u8; 23] =
    [0x6, 0x5, 0x0, 0x0, 0x7, 0x6, 0x6, 0xff, 0x0, 0x0, 0x7, 0x6, 0x6, 0x5, 0x0, 0xff, 0x7, 0x6, 0x6, 0x5, 0x0, 0x0, 0x7];
const HIGH_BAND: [u8; 15] = [0x5, 0x5, 0x0, 0x7, 0x7, 0x6, 0x5, 0xff, 0x0, 0x7, 0x7, 0x6, 0x5, 0x5, 0x0];

/// The RFE types Linux knows (rtw8822b_rfe_defs).
pub fn rfe_supported(rfe: u8) -> bool {
    matches!(rfe, 2 | 3 | 5)
}

const PATH_A: u8 = 1;
const PATH_AB: u8 = 3;

impl Dev {
    /// Both paths' copy of a register in 0xc00-0xcff (and 0xe00-0xeff).
    fn mask32s(&self, a: u16, mask: u32, v: u32) {
        self.mask32(a, mask, v);
        self.mask32(a + 0x200, mask, v);
    }

    fn rx_paths(&self) -> u8 {
        if self.paths == 2 {
            PATH_AB
        } else {
            PATH_A
        }
    }

    /// Linux rtw8822b_mac_init.
    pub(crate) fn mac_init_8822b(&self) {
        self.clr8(0x04BC, 1 << 6);
        self.w8(0x0455, 0x70);
        self.set8(0x045E, 1 << 2);
        self.w32(0x04C8, 0xFF | (8 << 8) | (0x20 << 16) | (0x20 << 24));
        self.w16(0x04CE, 1 | (8 << 8));
        for a in [0x1448, 0x144A, 0x144C, 0x144E] {
            self.w8(a, 6);
        }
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
        self.w32(0x07D8, 0xb081_0041);
        self.w8(0x07D4, 0x98);
        self.set8(0x0718, 1 << 6);
    }

    /// Stage 6: the baseband and radio tables (rtw8822b_phy_set_param).
    pub(crate) fn phy_set_param_8822b(&mut self) -> usize {
        self.set8(reg::SYS_FUNC_EN, 0x03);
        self.set8(reg::RF_CTRL, 0x07);
        self.set32(reg::WLRF1, 0x0700_0000);
        self.clr32(0x0808, (1 << 28) | (1 << 29));
        let c = hw::Cond::new(self.cut, 0, self.efuse.rfe).bus(self.usb());
        let mut ops = hw::tables(self.chip, c);
        if self.paths == 2 {
            ops.extend(hw::rf_b_8822b(c));
        }
        self.run_ops(&ops);
        let xtal = (self.efuse.xtal & 0x3f) as u32;
        self.mask32(reg::AFE_CTRL1, 0x7e00_0000, xtal);
        self.mask32(reg::AFE_CTRL2, 0x7e, xtal);
        self.set32(0x0808, (1 << 28) | (1 << 29));
        self.trx_mode_8822b(PATH_A, self.rx_paths());
        // Front-end pins (rtw8822b_phy_rfe_init).
        self.mask32(reg::PAD_CTRL1, (1 << 29) | (1 << 28), 3);
        self.mask32(reg::LED_CFG, (1 << 26) | (1 << 25), 0);
        self.mask32(reg::GPIO_MUXCFG, 1 << 2, 1);
        self.mask32(0x1990, 0x3f, 0x30);
        self.mask32(0x1990, (1 << 11) | (1 << 10), 3);
        self.mask32(0x0974, 0x3f, 0x3f);
        self.mask32(0x0974, (1 << 11) | (1 << 10), 3);
        // Beamforming grouping bitmap.
        self.w32(0x1C94, 0xAFFF_AFFF);
        ops.len()
    }

    fn toggle_igi_8822b(&self) {
        let igi = self.r32(0x0c50) & 0x7f;
        for a in [0x0c50, 0x0e50] {
            self.mask32(a, 0x7f, igi.wrapping_sub(2) & 0x7f);
            self.mask32(a, 0x7f, igi);
        }
        let rx = self.rx_paths() as u32;
        self.mask32(0x0808, 0xff, 0);
        self.mask32(0x0808, 0xff, rx | (rx << 4));
    }

    /// The CCA thresholds for the band and the receive paths, 20 MHz.
    fn cca_8822b(&self, ch: u8) {
        let rfe = self.efuse.rfe;
        let two_g = ch <= 14;
        let one = self.rx_paths() != PATH_AB;
        let col = match (two_g, one) {
            (true, true) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (false, false) => 3,
        };
        // RFE 2: internal front end on 2.4 GHz, external on 5 GHz; 3 and 5:
        // internal, the "ext" tables.
        let (table, ifem) = if rfe == 2 {
            if two_g {
                (&CCA_IFEM, true)
            } else {
                (&CCA_EFEM, false)
            }
        } else {
            (&CCA_IFEM_EXT, true)
        };
        let mut r830 = table[1][col];
        if ifem && rfe == 5 && col == 3 {
            r830 = 0x79a0_ea28;
        }
        self.w32(0x082c, table[0][col]);
        self.w32(0x0830, r830);
        self.w32(0x0838, table[2][col]);
        if !ifem && self.cut != 1 {
            self.w32(0x083c, 0x9194_b2b9);
        }
        if (52..=64).contains(&ch) || (100..=144).contains(&ch) {
            self.mask32(0x0838, 0xf0, 4);
        }
    }

    /// The front-end switches (set_channel_rfe_efem / _ifem).
    fn rfe_8822b(&self, ch: u8) {
        let two_g = ch <= 14;
        let efem = self.efuse.rfe == 2;
        if two_g {
            self.mask32s(0x0cb0, 0xff_ffff, if efem { 0x70_5770 } else { 0x74_5774 });
            self.mask32s(0x0cb4, 0xff00, 0x57);
            if efem {
                self.mask32s(0x0cb8, 1 << 4, 0);
            }
        } else {
            self.mask32s(0x0cb0, 0xff_ffff, if efem { 0x17_7517 } else { 0x47_7547 });
            self.mask32s(0x0cb4, 0xff00, 0x75);
            if efem {
                self.mask32s(0x0cb8, 1 << 5, 0);
            }
        }
        self.mask32s(0x0cbc, (1 << 11) | (1 << 10) | 0x3f, 0);
        let rx = self.rx_paths();
        let trsw = if !efem && !two_g {
            0xa5a5
        } else if rx == PATH_AB {
            0xa501
        } else {
            // Transmit and receive both on path A.
            0xa500
        };
        self.mask32s(0x0ca0, 0xffff, trsw);
    }

    /// rtw8822b_config_trx_mode, one transmit path.
    fn trx_mode_8822b(&self, tx: u8, rx: u8) {
        let both = |p: u8| (tx | rx) & p != 0;
        self.mask32(0x0c08, 0xffff, if both(1) { 0x3231 } else { 0x1111 });
        self.mask32(0x0e08, 0xffff, if both(2) { 0x3231 } else { 0x1111 });
        self.mask32(0x093c, (1 << 19) | (1 << 18), 3);
        self.mask32(0x080c, (1 << 29) | (1 << 28), 1);
        self.mask32(0x080c, 1 << 30, 1);
        if tx & 1 != 0 {
            self.mask32(0x093c, 0xfff0_0000, 0x001);
            self.mask32(0x0a04, 0xf000_0000, 0x8);
        } else {
            self.mask32(0x093c, 0xfff0_0000, 0x002);
            self.mask32(0x0a04, 0xf000_0000, 0x4);
        }
        self.mask32(0x0940, 0xfff0, if tx == 1 || tx == 2 { 0x01 } else { 0x43 });
        self.mask32(0x080c, 0xff, ((tx << 4) | tx) as u32);
        self.mask32(0x0a2c, 1 << 22, 0);
        self.mask32(0x0a2c, 1 << 18, 0);
        self.mask32(0x0a04, 0x0f00_0000, if rx & 1 != 0 { 0 } else { 5 });
        self.mask32(0x0808, 0xff, ((rx << 4) | rx) as u32);
        let mrc = (rx == PATH_AB) as u32;
        self.mask32(0x1904, 1 << 16, mrc);
        self.mask32(0x0800, 1 << 28, mrc);
        self.mask32(0x0850, 1 << 23, mrc);
        // The radio mode table.
        let mut ok = false;
        for _ in 0..100 {
            self.rf_write(0, 0xef, 0x80000);
            self.rf_write(0, 0x33, 0x00001);
            self.udelay(2);
            if self.rf_read(0, 0x33) == 1 {
                ok = true;
                break;
            }
        }
        if ok {
            self.rf_write(0, 0xef, 0x80000);
            self.rf_write(0, 0x33, 0x00001);
            self.rf_write(0, 0x3e, 0x00034);
            self.rf_write(0, 0x3f, 0x4080c);
            self.rf_write(0, 0xef, 0);
            self.rf_write(0, 0xef, 0);
        } else {
            justdrv::warn!("rtw88: RTL8822BE radio mode table not written");
            return;
        }
        self.toggle_igi_8822b();
        self.cca_8822b(1);
        self.rfe_8822b(self.channel);
    }

    /// Tunes to `ch`, 20 MHz (rtw8822b_set_channel), then the power.
    pub(crate) fn set_channel_8822b(&mut self, ch: u8) {
        let five = ch > 14;
        // Baseband.
        if !five {
            self.mask32(0x0808, 1 << 28, 1);
            self.mask32(0x0454, 1 << 7, 0);
            self.mask32(0x0a80, 1 << 18, 0);
            self.mask32(0x0814, 0xFC00, 15);
            self.mask32(0x0958, 0x1f, 0);
            self.mask32(0x0860, 0x1ffe_0000, 0x96a);
            if ch == 14 {
                self.w32(0x0a24, 0x0000_6577);
                self.mask32(0x0a28, 0xffff, 0);
            } else {
                self.w32(0x0a24, 0x384f_6577);
                self.mask32(0x0a28, 0xffff, 0x1525);
            }
            self.mask32(0x0cbc, 0x300, 2);
        } else {
            self.mask32(0x0a80, 1 << 18, 1);
            self.mask32(0x0454, 1 << 7, 1);
            self.mask32(0x0808, 1 << 28, 0);
            self.mask32(0x0814, 0xFC00, 34);
            let sub = match ch {
                36..=64 => 1,
                100..=144 => 2,
                _ => 3,
            };
            self.mask32(0x0958, 0x1f, sub);
            let f = match ch {
                36..=48 => 0x494,
                52..=64 => 0x453,
                100..=116 => 0x452,
                _ => 0x412,
            };
            self.mask32(0x0860, 0x1ffe_0000, f);
            self.mask32(0x0cbc, 0x300, 1);
        }
        let v = self.r32(0x08ac);
        self.w32(0x08ac, v & 0xFFCF_FC00);
        self.mask32(0x08c4, 1 << 30, 1);
        self.channel_mac(five);
        // Radio.
        let mut rf = self.rf_read(0, 0x18);
        rf &= !((1 << 16) | (1 << 9) | (1 << 8) | 0xff | (1 << 18) | (1 << 17) | (1 << 11) | (1 << 10));
        if five {
            rf |= (1 << 16) | (1 << 8);
        }
        rf |= ch as u32;
        if ch > 144 {
            rf |= 1 << 18;
        } else if ch >= 80 {
            rf |= 1 << 17;
        }
        rf |= (1 << 11) | (1 << 10);
        let be = match ch {
            1..=14 => 0,
            36..=64 => LOW_BAND[((ch - 36) >> 1) as usize],
            100..=144 => MIDDLE_BAND[((ch - 100) >> 1) as usize],
            149..=177 => HIGH_BAND[((ch - 149) >> 1) as usize],
            _ => 0,
        };
        self.rf_mask(0, 0xbe, 0x38000, (be & 7) as u32);
        self.rf_mask(0, 0xdf, 1 << 18, (ch == 144) as u32);
        self.rf_write(0, 0x18, rf);
        if self.paths == 2 {
            self.rf_write(1, 0x18, rf);
        }
        self.rf_mask(0, 0xb8, 1 << 19, 0);
        self.rf_mask(0, 0xb8, 1 << 19, 1);
        // Receive filters, 20 MHz.
        self.mask32(0x0948, 0x3000_0000, 2);
        self.mask32(0x094c, 0x3000_0000, 2);
        self.mask32s(0x0c20, 1 << 31, 1);
        self.toggle_igi_8822b();
        self.cca_8822b(ch);
        self.channel = ch;
        self.rfe_8822b(ch);
        // Transmit power, per path, four rates a word.
        for (path, base) in [(0u8, 0x1d00u16), (1, 0x1d80)] {
            if path >= self.paths {
                break;
            }
            let p = if path == 0 { &self.efuse.power } else { &self.efuse.power_b };
            let idx = hw::power_indexes(p, ch, self.chip);
            for (i, w) in idx.chunks(4).enumerate() {
                self.w32(base + (i as u16) * 4, u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
            }
        }
    }
}
