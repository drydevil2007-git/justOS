//! The RTL8822C parts of the bring-up: MAC timings, the baseband and
//! radio set-up with the DAC calibration and the eFuse trims, channels on
//! both radio paths, transmit power.
//!
//! The sequences follow the Linux rtw88 driver (rtw8822c.c, pci.c),
//! Copyright(c) 2018-2019 Realtek Corporation, dual GPL-2.0/BSD-3-Clause
//! licence; written again in Rust, no code copied.

use crate::hw::Dev;
use rtw88_hw::{self as hw, Chip};
use rtw88_hw::dack::{delta, mag, minmax, offset, sort, SN};

/// Where the DAC calibration writes and reads, per path.
const DACK_W: [u16; 2] = [0x1800, 0x4100];
const DACK_R: [u16; 2] = [0x2800, 0x4500];

impl Dev {
    /// The bits of `mask` in a register.
    fn get32(&self, a: u16, mask: u32) -> u32 {
        (self.r32(a) & mask) >> mask.trailing_zeros()
    }

    /// Polls `mask` of a register for `val`, about 10 ms at most
    /// (check_hw_ready).
    fn ready(&self, a: u16, mask: u32, val: u32) -> bool {
        for _ in 0..1000 {
            if self.get32(a, mask) == val {
                return true;
            }
            self.udelay(10);
        }
        false
    }

    /// The PCIe interface settings for this chip (rtw_pci_interface_cfg,
    /// rtw_pci_probe).
    pub(crate) fn pci_tweaks_8822c(&self) {
        if self.cut >= 3 {
            self.set32(0x03FC, 1 << 26);
        }
        if self.efuse.rfe == 5 {
            self.mask32(0x1010, 0x3000_0000, 1);
        }
    }

    /// rtw8822c_mac_init.
    pub(crate) fn mac_init_8822c(&self) {
        // Queue reports.
        self.w8(0x0420, self.r8(0x0420) | 0x80);
        self.w8(0x0421, 0x1F);
        // SIFS.
        self.w16(0x0428, 0x0A | (0x10 << 8));
        self.w32(0x0514, 0x0A | (0x0E << 8) | (0x0A << 16) | (0x10 << 24));
        self.w16(0x063C, 0x0A | (0x0A << 8));
        self.w16(0x063E, 0x0E | (0x0E << 8));
        // Rate fallback.
        for (a, v) in [
            (0x0430, 0x0100_0000),
            (0x0434, 0x0807_0504),
            (0x043C, 0x0807_0504),
            (0x0444, 0xFE01_F010),
            (0x0448, 0x4000_0000),
            (0x044C, 0x003F_F010),
            (0x0450, 0x4000_0000),
            (0x049C, 0x0600_F010),
            (0x04A0, 0x4000_03E0),
            (0x04A4, 0x0600_F015),
            (0x04A8, 0x0000_00E0),
        ] {
            self.w32(a, v);
        }
        // Protocol.
        self.w8(0x0455, 0x70);
        self.set8(0x045E, 1 << 2);
        let pre = (0x1E0u16 | (1 << 11)).to_le_bytes();
        self.w8(0x04E5, pre[0]);
        self.w8(0x04E6, pre[1]);
        self.w32(0x04C8, 0xFF | (0x08 << 8) | (0x3f << 16) | (0x3f << 24));
        self.w16(0x04CE, 0x01 | (0x08 << 8));
        for a in [0x1448, 0x144A, 0x144C, 0x144E] {
            self.w8(a, 6);
        }
        self.clr8(0x0426, 1 << 5);
        self.clr32(0x0440, 0x0060_0000);
        // EDCA.
        self.w32(0x0500, 0x002F_A226);
        self.w32(0x0504, 0x005E_A328);
        self.w32(0x0508, 0x005E_A42B);
        self.w32(0x050C, 0x0000_A44F);
        self.w8(0x0512, 0x1C);
        self.clr8(0x0521, 1 << 4);
        self.set8(0x0525, 0x07);
        // MAC clock.
        self.clr32(hw::reg::AFE_CTRL1, (1 << 20) | (1 << 21));
        self.w8(hw::reg::USTIME_TSF, 80);
        self.w8(hw::reg::USTIME_EDCA, 80);
        self.set8(0x0577, 0x0B);
        self.clr8(0x05B4, 0x70);
        self.w16(hw::reg::TXPAUSE, 0);
        self.w8(0x051B, 9);
        self.w32(0x0544, 0x05 | (0x1B << 16));
        self.w16(0x055E, 0x30 | (0x30 << 8));
        // Beacon.
        self.set8(hw::reg::BCN_CTRL, 1 << 3);
        self.w32(0x0540, 0x04 | (0x64 << 8));
        self.w8(0x0558, 4);
        self.w8(0x0551, 0x10);
        self.w8(0x0559, 2);
        self.w8(0x055D, 0xFF);
        // WMAC.
        self.w32(0x0620, 0xFFFF_FFFF);
        self.w32(0x0624, 0xFFFF_FFFF);
        self.w8(0x06DE, 0x84);
        self.w8(0x0640, 0x21);
        self.w8(0x0639, 0x6A);
        self.w16(0x0642, 0x40);
        self.w8(0x0652, 0xC8);
        self.w8(0x066E, 0x05);
        self.w32(hw::reg::RXFLTMAP0, 0xFFFF_FFFF);
        self.w16(hw::reg::RXFLTMAP2, 0xFFFF);
        self.w32(hw::reg::RCR, 0xE400_220E);
        self.w8(0x060C, 24);
        self.w8(0x0606, 0x30);
        self.w8(0x0605, 0x30);
        self.set32(0x1664, 1 << 9);
        self.w32(0x07D8, 0xb081_0041);
        self.w8(0x07D4, 0x98);
        // Low power.
        let v = (self.r16(0x1612) & 0xF00F) | 0x0550;
        self.w16(0x1612, v);
        self.w16(0x1610, (1 << 13) | 0x1F80);
        self.w32(0x1614, 0xFFFF_FFFF);
        let v = (self.r16(0x1610) & !0x70 & !7) | 7;
        self.w16(0x1610, v);
        self.set8(0x0718, 1 << 6);
        self.w32(0x0304, 0x3333_0000);
    }

    /// The 3-wire interface and the CCK/OFDM block (header_file_init).
    fn header_init(&self, pre: bool) {
        for a in [0x180c, 0x410c] {
            self.set32(a, 3);
            self.set32(a, 1 << 28);
        }
        if pre {
            self.clr32(0x1c3c, 3);
        } else {
            self.set32(0x1c3c, 3);
        }
    }

    fn bb_reset(&self) {
        self.w16(0x0002, self.r16(0x0002) | 1);
        self.w16(0x0002, self.r16(0x0002) & !1);
        self.w16(0x0002, self.r16(0x0002) | 1);
    }

    fn toggle_igi(&self) {
        let igi = self.get32(0x1d70, 0x7f);
        for v in [igi.wrapping_sub(2) & 0x7f, igi] {
            self.mask32(0x1d70, 0x7f, v);
            self.mask32(0x1d70, 0x7f00, v);
        }
    }

    /// Paths in and out (rtw8822c_config_trx_mode), bit 0 A, bit 1 B;
    /// one transmit stream on path A.
    fn trx_mode(&self, tx: u8, rx: u8) {
        let both = tx | rx;
        self.mask32(0x1800, 0xfffff, if both & 1 != 0 { 0x33312 } else { 0x11111 });
        self.mask32(0x4100, 0xfffff, if both & 2 != 0 { 0x33312 } else { 0x11111 });
        // CCK receive.
        let ab = (rx == 3) as u32;
        self.mask32(0x1a2c, 0x60000, ab);
        self.mask32(0x1a2c, 0x600000, ab);
        self.mask32(0x1a04, 0x0f00_0000, match rx {
            2 => 5,
            3 => 1,
            _ => 0,
        });
        // OFDM receive.
        self.mask32(0x1d30, 0x300, ab);
        self.mask32(0x1d30, 0x600000, ab);
        self.mask32(0x0c44, 1 << 17, ab);
        self.mask32(0x0c54, 1 << 20, ab);
        self.mask32(0x0c38, 1 << 24, ab);
        self.mask32(0x0824, 0x0f00_0000, rx as u32);
        self.mask32(0x0824, 0x000f_0000, rx as u32);
        // CCK transmit on path A.
        self.mask32(0x1a04, 0xf000_0000, 8);
        self.bb_reset();
        // OFDM transmit.
        match tx {
            2 => {
                self.mask32(0x0820, 0xff, 0x12);
                self.mask32(0x1e2c, 0xff, 0);
            }
            3 => {
                self.mask32(0x0820, 0xff, 0x31);
                self.mask32(0x1e2c, 0xffff, 0x0400);
            }
            _ => {
                self.mask32(0x0820, 0xff, 0x11);
                self.mask32(0x1e2c, 0xff, 0);
            }
        }
        self.bb_reset();
        self.bb_reset();
        self.toggle_igi();
    }

    /// Stage 6 for the RTL8822C (rtw8822c_phy_set_param, rf_init).
    pub(crate) fn phy_set_param_8822c(&mut self) -> usize {
        self.set8(hw::reg::SYS_FUNC_EN, 0x03);
        self.set8(hw::reg::RF_CTRL, 0x07);
        self.set32(hw::reg::WLRF1, 0x0700_0000);
        // Low rate DPD off.
        self.mask32(0x0a70, 0x3ff, 0x3ff);
        self.header_init(true);
        let c = hw::Cond::new(self.cut, self.efuse.pkg, self.efuse.rfe).bus(self.usb());
        let ops = hw::tables(Chip::Rtl8822c, c);
        self.run_ops(&ops);
        let x = (self.efuse.xtal & 0x7f) as u32;
        self.mask32(0x1040, 0x00ff_fc00, x | (x << 7));
        self.header_init(false);
        let m = if self.paths >= 2 { 3 } else { 1 };
        self.trx_mode(m, m);
        let u = (self.get32(0x1a98, 0xc000) << 4) | self.get32(0x1aa8, 0xf0000);
        let l = (self.get32(0x1a98, 0xc0) << 4) | self.get32(0x1a70, 0x0f00_0000);
        self.cck_bnd = (l as u8, u as u8);
        self.dac_cal();
        self.x2_check();
        self.thermal_trim();
        self.power_trim();
        self.pa_bias();
        ops.len()
    }

    // -- DAC calibration (rtw8822c_rf_dac_cal) ----------------------------

    /// I and Q samples of the ADC (dac_cal_iq_sample).
    fn iq_sample(&self, iv: &mut [u32; SN], qv: &mut [u32; SN]) {
        let ok = |v: u32| if v >= 0x200 { 0x400 - v <= 0x64 } else { v <= 0x64 };
        let mut i = 0;
        let mut cnt = 0;
        while i < SN && cnt < 10000 {
            cnt += 1;
            let t = self.get32(0x2dbc, 0x3fffff);
            iv[i] = (t & 0x3ff000) >> 12;
            qv[i] = t & 0x3ff;
            if ok(iv[i]) && ok(qv[i]) {
                i += 1;
            }
        }
    }

    /// The DC offset of the samples, in 10-bit two's complement
    /// (dac_cal_iq_search and dac_iq_offset).
    fn rf_mode(&self) -> (u32, u32) {
        let mut iv = [0u32; SN];
        let mut qv = [0u32; SN];
        self.iq_sample(&mut iv, &mut qv);
        for _ in 0..=100 {
            let (imin, imax) = minmax(&iv);
            let (qmin, qmax) = minmax(&qv);
            sort(&mut iv);
            sort(&mut qv);
            if delta(imin, imax) > 5 || delta(qmin, qmax) > 5 {
                let t = self.get32(0x2dbc, 0x3fffff);
                iv[0] = (t & 0x3ff000) >> 12;
                qv[0] = t & 0x3ff;
                let t = self.get32(0x2dbc, 0x3fffff);
                iv[SN - 1] = (t & 0x3ff000) >> 12;
                qv[SN - 1] = t & 0x3ff;
            } else {
                break;
            }
        }
        (offset(&iv), offset(&qv))
    }

    /// The ADC offset of a path (dac_cal_adc); returns its compensation.
    fn cal_adc(&self, path: usize) -> (u32, u32, u32) {
        let w = DACK_W[path];
        let sel: u32 = if path == 0 { 0xa0000 } else { 0x80000 };
        self.mask32(w + 0x30, 1 << 30, 0);
        if path == 1 {
            self.w32(w + 0x30, 0x30db_8041);
        }
        self.w32(w + 0x60, 0xf004_0ff0);
        self.w32(w + 0x0c, 0xdff0_0220);
        self.w32(w + 0x10, 0x02dd_08c4);
        self.w32(w + 0x0c, 0x1000_0260);
        self.rf_write(0, 0, 0x10000);
        self.rf_write(1, 0, 0x10000);
        let (mut adc_ic, mut adc_qc, mut word) = (0, 0, 0);
        for _ in 0..10 {
            self.w32(0x1c3c, sel + 0x8003);
            self.w32(0x1c24, 0x0001_0002);
            let (mut ic, mut qc) = self.rf_mode();
            if ic != 0 {
                ic = 0x400 - ic;
                adc_ic = ic;
            }
            if qc != 0 {
                qc = 0x400 - qc;
                adc_qc = qc;
            }
            word = (ic & 0x3ff) | ((qc & 0x3ff) << 10);
            self.w32(w + 0x68, word);
            self.w32(0x1c3c, sel + 0x8103);
            let (ic, qc) = self.rf_mode();
            if mag(ic) < 5 && mag(qc) < 5 {
                break;
            }
        }
        self.w32(0x1c3c, 3);
        self.w32(w + 0x0c, 0x1000_0260);
        self.w32(w + 0x10, 0x02d5_08c4);
        self.rf_mask(path as u8, 0x8f, 1 << 13, 1);
        (adc_ic, adc_qc, word)
    }

    fn dack_step1(&self, path: usize, adck: u32) {
        let (w, r) = (DACK_W[path], DACK_R[path]);
        self.w32(w + 0x68, adck);
        self.w32(w + 0x0c, 0xdff0_0220);
        if path == 0 {
            self.w32(w + 0x60, 0xf004_0ff0);
            self.w32(0x1c38, 0xffff_ffff);
        }
        self.w32(w + 0x10, 0x02d5_08c5);
        self.w32(0x09b4, 0xdb66_db00);
        self.w32(w + 0xb0, 0x0a11_fb88);
        self.w32(w + 0xbc, 0x0008_ff81);
        self.w32(w + 0xc0, 0x0003_d208);
        self.w32(w + 0xcc, 0x0a11_fb88);
        self.w32(w + 0xd8, 0x0008_ff81);
        self.w32(w + 0xdc, 0x0003_d208);
        self.w32(w + 0xb8, 0x6000_0000);
        self.udelay(2000);
        self.w32(w + 0xbc, 0x000a_ff8d);
        self.udelay(2000);
        self.w32(w + 0xb0, 0x0a11_fb89);
        self.w32(w + 0xcc, 0x0a11_fb89);
        self.udelay(1000);
        self.w32(w + 0xb8, 0x6200_0000);
        self.w32(w + 0xd4, 0x6200_0000);
        self.udelay(20_000);
        if !self.ready(r + 0x08, 0x7fff80, 0xffff) || !self.ready(r + 0x34, 0x7fff80, 0xffff) {
            justdrv::warn!("DAC calibration: path {path} not ready");
        }
        self.w32(w + 0xb8, 0x0200_0000);
        self.udelay(1000);
        self.w32(w + 0xbc, 0x0008_ff87);
        self.w32(0x09b4, 0xdb6d_b600);
        self.w32(w + 0x10, 0x02d5_08c5);
        self.w32(w + 0xbc, 0x0008_ff87);
        self.w32(w + 0x60, 0xf000_0000);
    }

    fn dack_step2(&self, path: usize) -> (u32, u32) {
        let w = DACK_W[path];
        self.mask32(w + 0xbc, 0xf000_0000, 0);
        self.mask32(w + 0xc0, 0xf, 8);
        self.mask32(w + 0xd8, 0xf000_0000, 0);
        self.mask32(w + 0xdc, 0xf, 8);
        self.w32(0x1b00, 8);
        self.w8(0x1bcc, 0x3f);
        self.w32(w + 0x0c, 0xdff0_0220);
        self.w32(w + 0x10, 0x02d5_08c5);
        self.w32(0x1c3c, 0x0008_8103);
        let (ic, qc) = self.rf_mode();
        let comp = |v: u32| {
            let v = if v != 0 { 0x400 - v } else { v };
            if v < 0x300 {
                v * 2 * 6 / 5 + 0x80
            } else {
                0x7f - (0x400 - v) * 2 * 6 / 5
            }
        };
        (comp(ic), comp(qc))
    }

    /// Writes the I/Q vector and measures what is left; returns its size.
    fn dack_step3(&self, path: usize, adc: (u32, u32), ic: u32, qc: u32) -> (u32, u32) {
        let (w, r) = (DACK_W[path], DACK_R[path]);
        self.w32(w + 0x0c, 0xdff0_0220);
        self.w32(w + 0x10, 0x02d5_08c5);
        self.w32(0x09b4, 0xdb66_db00);
        self.w32(w + 0xb0, 0x0a11_fb88);
        self.w32(w + 0xbc, 0xc008_ff81);
        self.w32(w + 0xc0, 0x0003_d208);
        self.mask32(w + 0xbc, 0xf000_0000, ic & 0xf);
        self.mask32(w + 0xc0, 0xf, (ic & 0xf0) >> 4);
        self.w32(w + 0xcc, 0x0a11_fb88);
        self.w32(w + 0xd8, 0xe008_ff81);
        self.w32(w + 0xdc, 0x0003_d208);
        self.mask32(w + 0xd8, 0xf000_0000, qc & 0xf);
        self.mask32(w + 0xdc, 0xf, (qc & 0xf0) >> 4);
        self.w32(w + 0xb8, 0x6000_0000);
        self.udelay(2000);
        self.mask32(w + 0xbc, 0xe, 6);
        self.udelay(2000);
        self.w32(w + 0xb0, 0x0a11_fb89);
        self.w32(w + 0xcc, 0x0a11_fb89);
        self.udelay(1000);
        self.w32(w + 0xb8, 0x6200_0000);
        self.w32(w + 0xd4, 0x6200_0000);
        self.udelay(20_000);
        if !self.ready(r + 0x24, 0x07f8_0000, ic) || !self.ready(r + 0x50, 0x07f8_0000, qc) {
            justdrv::warn!("DAC calibration: path {path} vector not taken");
        }
        self.w32(w + 0xb8, 0x0200_0000);
        self.udelay(1000);
        self.mask32(w + 0xbc, 0xe, 3);
        self.w32(0x09b4, 0xdb6d_b600);
        let t = ((adc.0 + 0x10) & 0x3ff) | (((adc.1 + 0x10) & 0x3ff) << 10);
        self.w32(w + 0x68, t);
        self.w32(w + 0x10, 0x02d5_08c5);
        self.w32(w + 0x60, 0xf000_0000);
        let (i, q) = self.rf_mode();
        let sub = |v: u32| if v >= 0x10 { v - 0x10 } else { 0x400 - (0x10 - v) };
        (mag(sub(i)), mag(sub(q)))
    }

    fn dack_step4(&self, path: usize) {
        let w = DACK_W[path];
        self.w32(w + 0x68, 0);
        self.w32(w + 0x10, 0x02d5_08c4);
        self.mask32(w + 0xbc, 1, 0);
        self.mask32(w + 0x30, 1 << 30, 1);
    }

    fn dac_cal(&self) {
        const REGS: [u16; 16] = [
            0x180c, 0x1810, 0x410c, 0x4110, 0x1c3c, 0x1c24, 0x1d70, 0x09b4, 0x1a00, 0x1a14, 0x1d58, 0x1c38, 0x1e24,
            0x1e28, 0x1860, 0x4160,
        ];
        let saved = REGS.map(|a| self.r32(a));
        let rf8f = [self.rf_read(0, 0x8f), self.rf_read(1, 0x8f)];
        // dac_bb_setting.
        self.mask32(0x1d58, 0xff8, 0x1ff);
        self.mask32(0x1a00, 3, 2);
        self.mask32(0x1a14, 0x300, 3);
        self.w32(0x1d70, 0x7e7e_7e7e);
        self.mask32(0x180c, 3, 0);
        self.mask32(0x410c, 3, 0);
        self.w32(0x1b00, 8);
        self.w8(0x1bcc, 0x3f);
        self.w32(0x1b00, 0xa);
        self.w8(0x1bcc, 0x3f);
        self.mask32(0x1e24, 1 << 31, 0);
        self.mask32(0x1e28, 0xf, 3);
        for path in 0..2 {
            let (ai, aq, adck) = self.cal_adc(path);
            for _ in 0..10 {
                self.dack_step1(path, adck);
                let (ic, qc) = self.dack_step2(path);
                let (i, q) = self.dack_step3(path, (ai, aq), ic, qc);
                if i < 5 && q < 5 {
                    break;
                }
            }
            self.dack_step4(path);
        }
        self.w32(0x1b00, 8);
        self.mask32(0x4130, 1 << 30, 1);
        self.w8(0x1bcc, 0);
        self.w32(0x1b00, 0xa);
        self.w8(0x1bcc, 0);
        for (a, v) in REGS.iter().zip(saved) {
            self.w32(*a, v);
        }
        self.rf_write(0, 0x8f, rf8f[0]);
        self.rf_write(1, 0x8f, rf8f[1]);
    }

    // -- The rest of rf_init -------------------------------------------------

    fn x2_check(&self) {
        self.udelay(1000);
        if self.rf_read(0, 0xb8) & (1 << 15) != 0 {
            self.rf_write(0, 0xb8, 0xC4440);
            self.rf_write(0, 0xba, 0x6840D);
            self.rf_write(0, 0xb8, 0x80440);
            self.udelay(1000);
        }
    }

    fn phys(&self, a: usize) -> u8 {
        self.efuse_phys.get(a).copied().unwrap_or(0xff)
    }

    fn thermal_trim(&self) {
        for (path, a) in [(0u8, 0x1ef), (1, 0x1b0)] {
            let b = self.phys(a);
            if b == 0xff {
                continue;
            }
            let t = ((b >> 1) & 7) | ((b & 1) << 3);
            self.rf_mask(path, 0x43, 0xf_0000, t as u32);
        }
    }

    fn power_trim(&self) {
        let mut gain = [[0u8; 8]; 2];
        let mut any = false;
        for (i, a) in [0x1d4, 0x1ee, 0x1d2].into_iter().enumerate() {
            let b = self.phys(a);
            if b != 0xff {
                any = true;
                gain[0][i] = b & 0xf;
                gain[1][i] = b >> 4;
            }
        }
        for (i, (a, bb)) in [(0x1ec, 0x1eb), (0x1e8, 0x1e7), (0x1e4, 0x1e3), (0x1e0, 0x1df), (0x1dc, 0x1db)]
            .into_iter()
            .enumerate()
        {
            for (p, addr) in [(0, a), (1, bb)] {
                let b = self.phys(addr);
                if b != 0xff {
                    any = true;
                    gain[p][3 + i] = b & 0x1f;
                }
            }
        }
        if !any {
            return;
        }
        const SEQ: [(u32, usize); 15] = [
            (0, 0),
            (1, 1),
            (2, 2),
            (3, 2),
            (4, 3),
            (5, 4),
            (6, 5),
            (7, 6),
            (8, 7),
            (9, 3),
            (0xa, 4),
            (0xb, 5),
            (0xc, 6),
            (0xd, 7),
            (0xe, 7),
        ];
        for (path, g) in gain.iter().enumerate() {
            let p = path as u8;
            self.rf_mask(p, 0xee, 1 << 19, 1);
            for &(seq, idx) in &SEQ {
                self.rf_write(p, 0x33, seq);
                self.rf_write(p, 0x3f, g[idx] as u32);
            }
            self.rf_mask(p, 0xee, 1 << 19, 0);
        }
        self.mask32(0x0a70, 0x3ff, 0x3ff);
    }

    fn pa_bias(&self) {
        for (path, two, five) in [(0u8, 0x1d6, 0x1d8), (1, 0x1d5, 0x1d7)] {
            let b = self.phys(two);
            if b != 0xff {
                self.rf_mask(path, 0x60, 0xf000, (b & 0xf) as u32);
            }
            let b = self.phys(five);
            if b != 0xff {
                self.rf_mask(path, 0x60, 0xf_0000, (b & 0xf) as u32);
            }
        }
    }

    // -- Channels ----------------------------------------------------------

    /// Tunes both paths to `ch`, 20 MHz (rtw8822c_set_channel).
    pub(crate) fn set_channel_8822c(&mut self, ch: u8) {
        let five = ch > 14;
        // Baseband.
        if !five {
            self.clr32(0x1a14, 0x300);
            self.set32(0x1a9c, 1 << 20);
            self.clr32(0x0454, 1 << 7);
            self.clr32(0x1a80, 1 << 18);
            self.mask32(0x1c80, 0x3F00_0000, 0xF);
            for a in [0x18ac, 0x41ac] {
                self.mask32(a, 0xf000, 5);
                self.mask32(a, 0x1f0, 6);
            }
            let f = match ch {
                13 | 14 => 0x969,
                11 | 12 => 0x96a,
                _ => 0x9aa,
            };
            self.mask32(0x0c30, 0xfff, f);
            let t: [u32; 8] = if ch == 14 {
                [0x3da0, 0x4962_c931, 0x6aa3, 0xaa7b, 0xf3d7, 0, 0xff01_2455, 0xffff]
            } else {
                [0x5284, 0x3e18_fec8, 0x0a88, 0xacc4, 0xc8b2, 0x00fa_f0de, 0x0012_2344, 0x0fff_ffff]
            };
            self.mask32(0x1a20, 0xffff_0000, t[0]);
            self.w32(0x1a24, t[1]);
            self.mask32(0x1a28, 0xffff, t[2]);
            self.mask32(0x1a98, 0xffff_0000, t[3]);
            self.mask32(0x1a9c, 0xffff, t[4]);
            self.w32(0x1aa0, t[5]);
            self.w32(0x1aac, t[6]);
            self.w32(0x1ab0, t[7]);
            self.mask32(0x0808, 0x70, if ch == 13 { 3 } else { 1 });
        } else {
            self.set32(0x1a80, 1 << 18);
            self.set32(0x0454, 1 << 7);
            self.set32(0x1a14, 0x300);
            self.clr32(0x1a9c, 1 << 20);
            self.mask32(0x1c80, 0x3F00_0000, 0x22);
            self.mask32(0x0808, 0x70, 3);
            let sub = if ch <= 64 {
                1
            } else if ch <= 144 {
                2
            } else {
                3
            };
            self.mask32(0x18ac, 0x1f0, sub);
            self.mask32(0x41ac, 0x1f0, sub);
            let f = match ch {
                36..=51 => 0x494,
                52..=55 => 0x493,
                56..=111 => 0x453,
                112..=119 => 0x452,
                120..=172 => 0x412,
                _ => 0x411,
            };
            self.mask32(0x0c30, 0xfff, f);
        }
        // 20 MHz.
        self.mask32(0x0810, 0x3FF0, 0x19B);
        self.mask32(0x09b0, 0xf, 0);
        self.mask32(0x09b0, 0xffc0, 0);
        self.mask32(0x09b4, 0x700, 7);
        self.mask32(0x09b4, 0x70_0000, 6);
        self.mask32(0x1abc, 1 << 30, 0);
        self.mask32(0x088c, 0xf000, 1);
        self.mask32(0x0cbc, 1 << 21, 0);
        // MAC.
        self.w8(hw::reg::DATA_SC, 0);
        self.clr32(0x0668, (1 << 7) | (1 << 8));
        self.mask32(hw::reg::AFE_CTRL1, 0x0030_0000, 0);
        self.w8(hw::reg::USTIME_TSF, 80);
        self.w8(hw::reg::USTIME_EDCA, 80);
        if five {
            self.set8(hw::reg::CCK_CHECK, 1 << 7);
        } else {
            self.clr8(hw::reg::CCK_CHECK, 1 << 7);
        }
        // Radio.
        let mut rf = self.rf_read(0, 0x18);
        rf &= !((1 << 16) | (1 << 9) | (1 << 8) | 0xff | (1 << 18) | (1 << 17) | (1 << 13) | (1 << 12));
        if five {
            rf |= (1 << 16) | (1 << 8);
        }
        rf |= ch as u32;
        if ch >= 149 {
            rf |= 1 << 18;
        } else if (100..=144).contains(&ch) {
            rf |= 1 << 17;
        }
        rf |= (1 << 13) | (1 << 12);
        self.mask32(0x1c90, 1 << 8, 0);
        for p in 0..2 {
            self.rf_mask(p, 0xee, 0x04, 1);
            self.rf_mask(p, 0x33, 0x1f, 0x12);
            self.rf_write(p, 0x3f, 0x18);
            self.rf_mask(p, 0xee, 0x04, 0);
        }
        self.rf_write(0, 0x18, rf);
        self.rf_write(1, 0x18, rf);
        self.mask32(0x1c90, 1 << 8, 1);
        self.mask32(0x1830, 1 << 29, 1);
        self.mask32(0x4130, 1 << 29, 1);
        self.toggle_igi();
        // Transmit power.
        let a = hw::power_indexes(&self.efuse.power, ch, Chip::Rtl8822c);
        let b = hw::power_indexes(&self.efuse.power_b, ch, Chip::Rtl8822c);
        let all = [a, b];
        let p = hw::power_8822c(&all[..self.paths.clamp(1, 2) as usize]);
        for (path, (cck, ofdm)) in [(0x18a0u16, 0x18e8u16), (0x41a0, 0x41e8)].into_iter().enumerate() {
            self.mask32(0x1c90, 1 << 15, 0);
            self.mask32(cck, 0x7f_0000, p.cck_ref[path] as u32);
            self.mask32(0x1c90, 1 << 15, 0);
            self.mask32(ofdm, 0x1_fc00, p.ofdm_ref[path] as u32);
        }
        self.mask32(0x1c90, 1 << 15, 0);
        for (i, w) in p.diffs.iter().enumerate() {
            self.w32(0x3a00 + 4 * i as u16, *w);
        }
    }
}
