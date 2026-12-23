//! Stages 15 and 17: the baseband and the radio. The baseband's registers
//! sit at 0x10000 in the card's window; the radio's are reached through
//! the baseband, directly (addresses with bit 16) or over its serial
//! interface (SWSI). The tables come from the firmware file's elements
//! ([`rtw8852b_fw::phytbl`]); channel switching writes the few registers
//! rtw89 changes for a 20 MHz channel.
//!
//! Registers and sequences from the Linux rtw89 driver (phy.c, phy.h,
//! reg.h, rtw8852b_common.c, rtw8852b_rfk.c), Copyright(c) 2019-2022
//! Realtek Corporation, used under BSD-3-Clause; written again in Rust,
//! no code copied.

use crate::{bit, Chip, Fail};
use alloc::vec::Vec;
use rtw8852b_fw::phytbl::{self, BbOp};

/// The baseband's base in the window (cr_base of 802.11ax chips).
const BB: usize = 0x10000;
/// Direct radio register windows of path A and B (rf_base_addr).
const RF_BASE: [usize; 2] = [0xE000, 0xF000];
/// The 8852A's (rtw8852a rf_base_addr), its only way to the radio.
const RF_BASE_A: [usize; 2] = [0xC000, 0xD000];
const RF_ADSEL: u32 = 1 << 16;
pub const RFREG_MASK: u32 = 0xFFFFF;

// SWSI (rtw89 R_SWSI_*_V1).
const SWSI_DATA: usize = 0x0370;
const SWSI_BIT_MASK: usize = 0x0374;
const SWSI_READ_ADDR: usize = 0x0378;
const SWSI_STATUS: usize = 0x174C;
const SWSI_W_BUSY: u32 = bit(24);
const SWSI_R_BUSY: u32 = bit(25);
const SWSI_RDONE: u32 = bit(26);

// Radio registers used by the channel switch.
const RR_CFGCH: u32 = 0x18;
const RR_CFGCH_V1: u32 = 0x10018;
const RR_LDO: u32 = 0xB1;
const RR_LPF: u32 = 0xB7;
const RR_LCKST: u32 = 0xCF;
const RR_LUTWA: u32 = 0x33;
const RR_LUTWD0: u32 = 0x3F;
const RR_LUTWE2: u32 = 0xEE;

fn shift(mask: u32) -> u32 {
    mask.trailing_zeros()
}

/// Microsecond pauses: the kernel's clock counts milliseconds, so short
/// pauses spin on the bus (a register read takes about a microsecond).
/// A channel's centre frequency in MHz (rtw89_get_freq for 20 MHz).
fn chan_freq(ch: u8) -> u32 {
    match ch {
        14 => 2484,
        1..=13 => 2407 + 5 * ch as u32,
        _ => 5000 + 5 * ch as u32,
    }
}

fn udelay(chip: &Chip, us: u32) {
    if us >= 1000 {
        justdrv::sleep_ms(us.div_ceil(1000) as u64);
    } else {
        for _ in 0..us.max(1) {
            let _ = chip.r32(0);
        }
    }
}

impl Chip {
    pub(crate) fn bb_r(&self, a: usize) -> u32 {
        self.r32(BB + a)
    }
    pub(crate) fn bb_w(&self, a: usize, v: u32) {
        self.w32(BB + a, v)
    }
    pub(crate) fn bb_mask(&self, a: usize, mask: u32, v: u32) {
        self.mask32(BB + a, mask, v)
    }
    fn bb_set(&self, a: usize, b: u32) {
        self.set32(BB + a, b)
    }

    fn swsi_wait(&self, busy: u32) -> bool {
        // 30 us in rtw89; a few hundred reads here.
        for _ in 0..300 {
            if self.bb_r(SWSI_STATUS) & busy == 0 {
                return true;
            }
        }
        false
    }

    /// rtw89_phy_read_rf_v1. u32::MAX when the serial interface is stuck.
    pub(crate) fn rf_r(&self, path: usize, addr: u32, mask: u32) -> u32 {
        if self.a {
            // rtw89_phy_read_rf: always direct.
            let a = RF_BASE_A[path] + ((addr as usize & 0xFF) << 2);
            let mask = mask & RFREG_MASK;
            return (self.bb_r(a) & mask) >> shift(mask);
        }
        if addr & RF_ADSEL != 0 {
            let a = RF_BASE[path] + ((addr as usize & 0xFF) << 2);
            return (self.bb_r(a) & mask) >> shift(mask);
        }
        if !self.swsi_wait(SWSI_W_BUSY | SWSI_R_BUSY) {
            return u32::MAX;
        }
        self.bb_mask(SWSI_READ_ADDR, 0x7FF, (path as u32) << 8 | (addr & 0xFF));
        udelay(self, 2);
        let mut done = false;
        for _ in 0..300 {
            if self.bb_r(SWSI_STATUS) & SWSI_RDONE != 0 {
                done = true;
                break;
            }
        }
        if !done {
            return u32::MAX;
        }
        (self.bb_r(SWSI_STATUS) & RFREG_MASK & mask) >> shift(mask)
    }

    /// rtw89_phy_write_rf_v1. False when the serial interface is stuck.
    pub(crate) fn rf_w(&self, path: usize, addr: u32, mask: u32, data: u32) -> bool {
        if self.a {
            // rtw89_phy_write_rf.
            let a = RF_BASE_A[path] + ((addr as usize & 0xFF) << 2);
            self.bb_mask(a, mask & RFREG_MASK, data);
            udelay(self, 1);
            return true;
        }
        if addr & RF_ADSEL != 0 {
            let a = RF_BASE[path] + ((addr as usize & 0xFF) << 2);
            self.bb_mask(a, mask, data);
            udelay(self, 1);
            return true;
        }
        if !self.swsi_wait(SWSI_W_BUSY) {
            return false;
        }
        let mask_en = mask != RFREG_MASK;
        if mask_en {
            self.bb_mask(SWSI_BIT_MASK, RFREG_MASK, mask);
        }
        let v = ((data << shift(mask)) & RFREG_MASK) | (addr & 0xFF) << 20 | (path as u32 & 0x7) << 28 | (mask_en as u32) << 31;
        self.bb_w(SWSI_DATA, v);
        true
    }

    /// A baseband table: delays, skips and writes (rtw89_phy_config_bb_reg).
    fn bb_table(&self, regs: &[(u32, u32)]) -> usize {
        let mut n = 0;
        for &(a, d) in regs {
            match phytbl::bb_op(a, d) {
                BbOp::Delay(us) => udelay(self, us),
                BbOp::Skip => {}
                BbOp::Write(a, d) => {
                    self.bb_w(a as usize, d);
                    n += 1;
                }
            }
        }
        n
    }

    /// __rtw8852bx_bb_reset_all; rtw8852a_bb_reset_all on the 8852A.
    pub(crate) fn bb_reset_all(&self) {
        if self.a {
            for v in [1, 0, 1] {
                self.bb_mask(0x0704, bit(1), v);
            }
            return;
        }
        self.bb_mask(0x1200, 0x7 << 28, 7);
        self.bb_mask(0x3200, 0x7 << 28, 7);
        udelay(self, 1);
        self.bb_mask(0x0704, bit(1), 1);
        self.bb_mask(0x0704, bit(1), 0);
        self.bb_mask(0x1200, 0x7 << 28, 0);
        self.bb_mask(0x3200, 0x7 << 28, 0);
        self.bb_mask(0x0704, bit(1), 1);
    }

    /// rtw89_phy_preinit_rf_nctl_ax: the IQK/DPK block's clock and reset,
    /// then wait until the NCTL block answers.
    fn nctl_preinit(&self) -> Result<(), Fail> {
        self.bb_set(0x0C60, 0x3);
        self.bb_set(0x0C6C, 0x1);
        self.bb_set(0x58AC, 0x0800_0000);
        self.bb_set(0x78AC, 0x0800_0000);
        // Only the 8852B family (and later) has the extra clock bit.
        if !self.a {
            self.bb_set(0x0C60, 0x2);
        }
        self.bb_w(0x8000, 0x8);
        let start = justdrv::time_ms();
        loop {
            self.bb_w(0x8080, 0x4);
            udelay(self, 1);
            let v = self.bb_r(0x8080);
            if v == 0x4 {
                return Ok(());
            }
            if justdrv::time_ms() - start > 2 {
                return Err(Fail("the NCTL block to answer", v));
            }
        }
    }
}

/// What stage 15 loaded, for the log.
pub(crate) struct PhyInit {
    pub bb: usize,
    pub rf: [usize; 2],
    pub rf_h2c: [Vec<(u32, u32)>; 2],
    pub nctl: usize,
    pub rf_stuck: usize,
}

/// The tables in a firmware file's elements, with their element ids.
pub(crate) fn file_tables(file: &[u8]) -> Vec<(u32, phytbl::Table)> {
    rtw8852b_fw::elements(file).iter().filter_map(|e| Some((e.id, phytbl::table(file, e.offset, e.size)?))).collect()
}

/// Stage 15: the baseband, radio A/B and NCTL tables of the board
/// (rfe, cv), in rtw89's order (rtw89_phy_init_bb_reg,
/// rtw89_phy_init_rf_reg, rtw89_phy_init_rf_nctl). The gain table, the
/// calibrations (DACK, RX DCK, IQK, DPK, TSSI) and the transmit power
/// tables are left out.
pub(crate) fn init(chip: &Chip, tables: &[(u32, phytbl::Table)], rfe: u8, cv: u8) -> Result<PhyInit, &'static str> {
    let mut bb = None;
    let mut rf: [Option<Vec<(u32, u32)>>; 2] = [None, None];
    let mut nctl = None;
    for (id, t) in tables {
        if t.aid != 0 {
            continue;
        }
        let slot = match *id {
            phytbl::ELM_BB_REG => &mut bb,
            phytbl::ELM_RADIO_A | phytbl::ELM_RADIO_B if (t.path as usize) < 2 => &mut rf[t.path as usize],
            phytbl::ELM_RF_NCTL => &mut nctl,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(phytbl::select(&t.regs, rfe, cv)?);
        }
    }
    let bb = bb.ok_or("no baseband table in the firmware file")?;
    let nctl = nctl.ok_or("no NCTL table in the firmware file")?;
    let [Some(rf_a), Some(rf_b)] = rf else { return Err("no radio table in the firmware file") };

    let mut out = PhyInit { bb: chip.bb_table(&bb), rf: [0; 2], rf_h2c: [Vec::new(), Vec::new()], nctl: 0, rf_stuck: 0 };
    chip.bb_reset_all();
    for (path, t) in [rf_a, rf_b].iter().enumerate() {
        for &(a, d) in t {
            if chip.a {
                // rtw89_phy_config_rf_reg (v0): the delay codes, then
                // every write kept for the firmware.
                if let BbOp::Delay(us) = phytbl::bb_op(a, 0) {
                    udelay(chip, us);
                    continue;
                }
            }
            if !chip.rf_w(path, a, RFREG_MASK, d) {
                out.rf_stuck += 1;
            }
            out.rf[path] += 1;
            if chip.a || a >= 0x100 {
                out.rf_h2c[path].push((a, d));
            }
        }
    }
    if let Err(Fail(w, v)) = chip.nctl_preinit() {
        justdrv::warn!("stage 15: {w} timed out ({v:#010x}); the NCTL table is written anyway");
    }
    out.nctl = chip.bb_table(&nctl);
    // __rtw8852bx_bb_sethw: no sounding without an NDP.
    chip.bb_mask(0x0D7C, bit(1), 0);
    chip.bb_mask(0x2D7C, bit(1), 0);
    if chip.a {
        chip.bb_sethw_a(cv);
    }
    Ok(out)
}

impl Chip {
    /// The rest of rtw8852a_bb_sethw (the per-MAC-id limits left out).
    fn bb_sethw_a(&self, cv: u8) {
        if cv <= 2 {
            self.bb_set(0x000C, bit(0));
            self.bb_w(0x0DC0, 0x864F_A000);
            self.bb_w(0x0DC4, 0x43F);
            self.bb_w(0x0DC8, 0x7FFF);
            self.bb_set(0x0D84, bit(15));
            self.bb_set(0x58DC, bit(30));
            self.bb_set(0x78DC, bit(30));
            self.bb_set(0x0738, 0xF << 16);
        }
        self.bb_mask(0x4404, 0x1F << 10, 0x1F);
        self.bb_mask(0x440C, 0x1F << 10, 0x0C);
        self.bb_mask(0x09A4, 0x7 << 2, 0);
        self.bb_mask(0x0DA0, bit(0), 0);
        self.bb_set(0x0DA4, bit(0));
    }

    /// RF 0x18 of one path for a channel (rtw8852a_ch_setting), then the
    /// 20 MHz bandwidth (rtw8852a_bw_setting).
    fn rf18_a(&self, path: usize, ch: u8) {
        let v = self.rf_r(path, RR_CFGCH, RFREG_MASK) & !0x303FF;
        let band5 = if ch > 14 { bit(16) | bit(8) } else { 0 };
        self.rf_w(path, RR_CFGCH, RFREG_MASK, v | ch as u32 | band5);
    }

    /// rtw8852a_set_channel_bb for a 20 MHz channel on PHY 0; the 8852A
    /// tunes the radio from here too (it has no set_channel_rf).
    fn set_channel_bb_a(&self, ch: u8) {
        let is_2g = ch <= 14;
        let g = is_2g as u32;
        if is_2g {
            let i = (ch.clamp(1, 14) - 1) as usize;
            self.bb_mask(0x23B0, 0x7FFFF, phytbl::SCO_BARKER[i]);
            self.bb_mask(0x23B4, 0x7FFFF, phytbl::SCO_CCK[i]);
        }
        // ctrl_ch.
        self.rf18_a(0, ch);
        self.bb_mask(0x4644, 0x3 << 30, g);
        self.rf18_a(1, ch);
        self.bb_mask(0x4718, 0x3 << 30, g);
        self.bb_mask(0x4974, 0x7F, phytbl::sco_mapping(ch));
        self.bb_mask(0x4498, bit(30), g);
        let fir: [u32; 8] = if ch == 14 {
            [0x3b13ff, 0x1c42de, 0xfdb0ad, 0xf60f6e, 0xfd8f92, 0x2d011, 0x1c02c, 0xfff00a]
        } else {
            [0x3d23ff, 0x29b354, 0xfc1c8, 0xfdb053, 0xf86f9a, 0xfaef92, 0xfe5fcc, 0xffdff5]
        };
        for (i, v) in fir.iter().enumerate() {
            self.bb_mask(0x2300 + i * 4, 0xFF_FFFF, *v);
        }
        // ctrl_bw, 20 MHz, and each path's ADC and RF bandwidth.
        self.bb_mask(0x4974, 0x3 << 30, 0);
        self.bb_mask(0x4978, 0x3 << 12, 0);
        self.bb_mask(0x4978, 0xF << 8, 0);
        for (path, (adc, wbadc)) in [(0x12D0, 0x12EC), (0x32D0, 0x32EC)].into_iter().enumerate() {
            let v = self.rf_r(path, RR_CFGCH, RFREG_MASK);
            self.bb_mask(adc, 0x6000, 0);
            self.bb_mask(wbadc, 0x30, 2);
            self.rf_w(path, RR_CFGCH, RFREG_MASK, v | bit(11) | bit(10));
        }
        // CCA of CCK; at 5 GHz the reset with TSSI tracking held.
        self.bb_mask(0x2344, bit(31), 1 - g);
        if !is_2g {
            self.bb_set(0x5818, bit(30));
            self.bb_set(0x7818, bit(30));
            self.bb_reset_all();
            self.bb_mask(0x5818, bit(30), 0);
            self.bb_mask(0x7818, bit(30), 0);
            udelay(self, 1);
        }
        // rtw8852a_spur_elimination.
        let spur = match ch {
            153 => Some((0x210, 0x7C0)),
            151 => Some((0x210, 0x40)),
            155 => Some((0x2D0, 0x740)),
            _ => None,
        };
        if let Some((nbi, csi)) = spur {
            self.bb_mask(0x469C, 0xFFF, nbi);
            self.bb_mask(0x4770, 0xFFF, nbi);
            self.bb_mask(0x42AC, 0x7FF, csi);
        }
        let on = spur.is_some() as u32;
        self.bb_mask(0x469C, bit(12), on);
        self.bb_mask(0x4770, bit(12), on);
        self.bb_mask(0x42C4, bit(23), on);
        self.bb_mask(0x0734, 0xFF << 16, ch as u32);
        self.bb_reset_all();
    }

    /// __rtw8852bx_set_channel_bb for a 20 MHz channel on PHY 0 (the gain
    /// error and offset corrections from the efuse are left out).
    fn set_channel_bb(&self, ch: u8) {
        let is_2g = ch <= 14;
        if is_2g {
            let i = (ch.max(1) - 1) as usize;
            self.bb_mask(0x23B0, 0x7FFFF, phytbl::SCO_BARKER[i]);
            self.bb_mask(0x23B4, 0x7FFFF, phytbl::SCO_CCK[i]);
        }
        // ctrl_ch: band select of both paths, the SCO compensation, the
        // CCK transmit filter.
        self.bb_mask(0x4738, bit(17), is_2g as u32);
        self.bb_mask(0x4AA4, bit(17), is_2g as u32);
        self.bb_mask(0x49C0, 0x7F, phytbl::sco_mapping(ch));
        let fir: [u32; 8] = if ch == 14 {
            [0x3b13ff, 0x1c42de, 0xfdb0ad, 0xf60f6e, 0xfd8f92, 0x2d011, 0x1c02c, 0xfff00a]
        } else {
            [0x3d23ff, 0x29b354, 0xfc1c8, 0xfdb053, 0xf86f9a, 0xfaef92, 0xfe5fcc, 0xffdff5]
        };
        for (i, v) in fir.iter().enumerate() {
            self.bb_mask(0x2300 + i * 4, 0xFF_FFFF, *v);
        }
        // ctrl_bw, 20 MHz: no sub-band, primary channel 0, RF mode 3, the
        // ADC at 20 MHz on both paths.
        let rx_path = self.bb_r(0x49C4) & 0xF;
        self.bb_mask(0x49C0, 0x3 << 30, 0);
        self.bb_mask(0x49C4, 0x3 << 12, 0);
        self.bb_mask(0x49C4, 0xF << 8, 0);
        self.bb_mask(0x12AC, 0xFFF << 12, 0x333);
        self.bb_mask(0x32AC, 0xFFF << 12, 0x333);
        for (adc, wbadc) in [(0xC0EC, 0xC0E4), (0xC1EC, 0xC1E4)] {
            self.bb_mask(adc, 0x6000, 0);
            self.bb_mask(wbadc, 0x30, 2);
        }
        if rx_path == 1 {
            self.bb_mask(0x32AC, 0xFFF << 12, 0x111);
        } else if rx_path == 2 {
            self.bb_mask(0x12AC, 0xFFF << 12, 0x111);
        }
        // ctrl_cck_en.
        self.bb_mask(0x0700, bit(5), is_2g as u32);
        self.bb_mask(0x2344, bit(31), !is_2g as u32);
        if !is_2g {
            // No Bluetooth sharing at 5 GHz (8852B).
            for r in [0x4738, 0x4AA4] {
                self.bb_mask(r, bit(19), 0);
                self.bb_mask(r, bit(22), 0);
            }
            self.bb_mask(0x49C4, bit(14), 0);
            self.bb_mask(0x49C0, 0xF << 22, 0);
            self.bb_mask(0x4420, bit(31), 0);
            self.bb_mask(0x0C6C, bit(21), 0);
        }
        self.bb_mask(0x0734, 0xFF << 16, phytbl::chan_idx(ch));
        // 5m_mask off at 20 MHz.
        self.bb_mask(0x46F8, bit(12), 0);
        self.bb_mask(0x47B8, bit(12), 0);
        self.bb_mask(0x4440, bit(31), 0);
        self.bb_reset_all();
    }

    /// rtw8852c_set_channel_bb for a 20 MHz channel on PHY 0 without DBCC
    /// (gain error and offset corrections, CSI and NBI spur masks left out).
    fn set_channel_bb_c(&self, ch: u8) {
        const BARKER: [u32; 14] = [
            0x1fe4f, 0x1ff5e, 0x2006c, 0x2017b, 0x2028a, 0x20399, 0x204a8, 0x205b6, 0x206c5, 0x207d4, 0x208e3, 0x209f2,
            0x20b00, 0x20d8a,
        ];
        const CCK: [u32; 14] = [
            0x2bdac, 0x2bf21, 0x2c095, 0x2c209, 0x2c37e, 0x2c4f2, 0x2c666, 0x2c7db, 0x2c94f, 0x2cac3, 0x2cc38, 0x2cdac,
            0x2cf21, 0x2d29e,
        ];
        let is_2g = ch <= 14;
        let g = is_2g as u32;
        if is_2g {
            let i = (ch.clamp(1, 14) - 1) as usize;
            self.bb_mask(0x4A1C, 0x7FFFF, BARKER[i]);
            self.bb_mask(0x4A20, 0x7FFFF, CCK[i]);
        }
        // ctrl_ch: band of both paths, the centre frequency and its
        // inverse, the CCK filter, the channel index.
        self.bb_mask(0x4738, bit(17), g);
        self.bb_mask(0x4AA4, bit(17), g);
        self.bb_mask(0x4970, bit(1), 0);
        let freq = chan_freq(ch);
        self.bb_mask(0x4E30, 0x1FFF, freq);
        self.bb_mask(0x4974, 0x7F, ((1 << 18) + freq / 2) / freq);
        if is_2g {
            let fir: [u32; 8] = if ch == 14 {
                [0x3b13ff, 0x1c42de, 0xfdb0ad, 0xf60f6e, 0xfd8f92, 0x2d011, 0x1c02c, 0xfff00a]
            } else {
                [0x3d23ff, 0x29b354, 0xfc1c8, 0xfdb053, 0xf86f9a, 0xfaef92, 0xfe5fcc, 0xffdff5]
            };
            for (a, v) in [0x45BC, 0x45CC, 0x45D0, 0x45D4, 0x45D8, 0x45C0, 0x45C4, 0x45C8].into_iter().zip(fir) {
                self.bb_mask(a, 0xFF_FFFF, v);
            }
        }
        self.bb_mask(0x0734, 0xFF << 16, ch as u32);
        // ctrl_bw: 20 MHz.
        self.bb_mask(0x4974, 0x3 << 30, 0);
        self.bb_mask(0x4978, 0x3 << 12, 0);
        self.bb_mask(0x4978, 0xF << 8, 0);
        for p in [0, 0x100] {
            self.bb_mask(0xC0D4 + p, 0x3 << 26, 3);
            self.bb_mask(0xC0D8 + p, 0xF << 5, 0xF);
        }
        self.bb_mask(0x4E30, bit(26), 0);
        self.bb_mask(0x4424, bit(2), 0);
        for p in [0, 0x100] {
            self.bb_mask(0xC0EC + p, 0x6000, 0);
            self.bb_mask(0xC0E4 + p, 0x30, 2);
        }
        // CCK on 2.4 GHz only.
        self.bb_mask(0x0700, bit(5), g);
        self.bb_mask(0x2320, bit(0), 1 - g);
        self.bb_mask(0x0C80, bit(31), 1 - g);
        self.bb_mask(0x49E8, bit(7), 1);
        // btg_bt_rx: the shared Bluetooth receive path on 2.4 GHz.
        if is_2g {
            self.bb_mask(0x4738, bit(19), 1);
            self.bb_mask(0x4738, bit(22), 0);
            self.bb_mask(0x476C, 0xFF << 24, 0x20);
            self.bb_mask(0x4778, 0xFF, 0x30);
            self.bb_mask(0x4AA4, bit(19), 1);
            self.bb_mask(0x4AA4, bit(22), 1);
            self.bb_mask(0x0980, 0xF << 17, 0);
            self.bb_mask(0x4978, bit(14), 1);
            self.bb_mask(0x4974, 0xF << 22, 2);
            self.bb_mask(0x441C, bit(31), 1);
            self.bb_mask(0x0C6C, bit(21), 1);
        } else {
            self.bb_mask(0x4738, bit(19), 0);
            self.bb_mask(0x4738, bit(22), 0);
            self.bb_mask(0x476C, 0xFF << 24, 0x1A);
            self.bb_mask(0x4778, 0xFF, 0x2A);
            self.bb_mask(0x4AA4, bit(19), 0);
            self.bb_mask(0x4AA4, bit(22), 0);
            self.bb_mask(0x0980, 0xF << 17, 0xF);
            self.bb_mask(0x0980, 0xF << 26, 4);
            self.bb_mask(0x4978, bit(14), 0);
            self.bb_mask(0x4974, 0xF << 22, 0);
            self.bb_mask(0x441C, bit(31), 0);
            self.bb_mask(0x0C6C, bit(21), 0);
        }
        // 5 MHz mask off, the PD hit, the ADC FIFO reset, then the reset.
        self.bb_mask(0x4C4C, bit(12), 0);
        self.bb_mask(0x4D10, bit(12), 0);
        self.bb_mask(0x4450, bit(24), 0);
        self.bb_mask(0x46C0, bit(0), 1);
        for v in [1, 3] {
            self.bb_mask(0x58DC, 0x3 << 30, v);
            self.bb_mask(0x78DC, 0x3 << 30, v);
        }
        self.bb_mask(0x40F8, bit(0), 0);
        self.bb_reset_all();
    }

    /// rtw8852c_set_channel_rf for a 20 MHz channel: RF 0x18 of both
    /// paths, the bandwidth, the receive baseband filter (the 8852C has no
    /// LDO lock sequence; cut A's path-B copy is left out).
    fn set_channel_rf_c(&self, ch: u8) -> bool {
        let band5 = (ch > 14) as u32;
        for path in 0..2 {
            for reg in [RR_CFGCH, RR_CFGCH_V1] {
                let old = self.rf_r(path, reg, RFREG_MASK);
                if old == u32::MAX {
                    continue;
                }
                let v = old & !(0x3 << 16 | 0x3 << 8 | 0xFF) | ch as u32 | band5 << 16 | band5 << 8;
                self.rf_w(path, reg, RFREG_MASK, v);
                udelay(self, 100);
            }
        }
        for path in 0..2 {
            for reg in [RR_CFGCH, RR_CFGCH_V1] {
                self.rf_w(path, reg, 0x3 << 10, 3);
            }
            self.bb_mask(0xC0D4 | (path << 8), 0x3 << 26, 3);
            self.bb_mask(0xC0D8 | (path << 8), 0xF << 5, 0xF);
        }
        for path in 0..2 {
            self.rf_w(path, RR_LUTWE2, bit(2), 1);
            self.rf_w(path, RR_LUTWA, 0x1F, 0xA);
            self.rf_w(path, RR_LUTWD0, 0x3F, 0x1B);
            self.rf_w(path, RR_LUTWE2, bit(2), 0);
        }
        true
    }

    /// rtw8852b_set_channel_rf for a 20 MHz channel: RF 0x18 of both paths
    /// (path A through the LDO-held lock sequence), the lock state, the
    /// receive baseband filter. Returns false if path A's synthesizer did
    /// not report lock in time.
    fn set_channel_rf(&self, ch: u8) -> bool {
        let mut locked = true;
        for (path, dav) in [(0, true), (1, true), (0, false), (1, false)] {
            let reg = if dav { RR_CFGCH } else { RR_CFGCH_V1 };
            let old = self.rf_r(path, reg, RFREG_MASK);
            if old == u32::MAX {
                continue;
            }
            let v = phytbl::rf18(old, ch);
            if path == 0 && dav {
                let bak = self.rf_r(0, RR_LDO, RFREG_MASK);
                self.rf_w(0, RR_LDO, 0x7 << 6, 1);
                self.rf_w(0, RR_CFGCH, RFREG_MASK, v);
                let start = justdrv::time_ms();
                while self.rf_r(0, RR_LPF, bit(8)) != 0 {
                    if justdrv::time_ms() - start > 2 {
                        locked = false;
                        break;
                    }
                }
                self.rf_w(0, RR_LDO, RFREG_MASK, bak);
            } else {
                self.rf_w(path, reg, RFREG_MASK, v);
            }
            self.rf_w(path, RR_LCKST, bit(0), 0);
            self.rf_w(path, RR_LCKST, bit(0), 1);
        }
        for path in 0..2 {
            self.rf_w(path, RR_LUTWE2, bit(2), 1);
            self.rf_w(path, RR_LUTWA, 0x1F, 0x12);
            self.rf_w(path, RR_LUTWD0, 0x3F, 0x1B);
            self.rf_w(path, RR_LUTWE2, bit(2), 0);
        }
        locked
    }

    /// Stage 17 and every later tune: the MAC, the baseband and the radio
    /// for channel `ch`, with the scheduler's transmissions held meanwhile
    /// (rtw8852b_set_channel inside set_channel_help). Returns the radio's
    /// RF 0x18 of path A afterwards and whether its synthesizer locked.
    pub(crate) fn set_channel(&self, ch: u8) -> (u32, bool) {
        const CTN_TXEN: usize = 0xC348;
        let txen = self.r.read16(CTN_TXEN);
        self.r.write16(CTN_TXEN, 0);
        self.set_channel_mac(ch);
        let locked = if self.a {
            self.set_channel_bb_a(ch);
            true
        } else if self.c {
            self.set_channel_bb_c(ch);
            self.set_channel_rf_c(ch)
        } else {
            self.set_channel_bb(ch);
            self.set_channel_rf(ch)
        };
        self.r.write16(CTN_TXEN, txen);
        (self.rf_r(0, RR_CFGCH, RFREG_MASK), locked)
    }
}
