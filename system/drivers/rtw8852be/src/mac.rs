//! Stage 13: the MAC after the download (rtw89_mac_init from
//! enable_bb_rf on): the baseband and radio clocks, every DMAC and CMAC
//! function, the packet buffers in their normal ("SCC") share, the host
//! flow control of every channel, the station scheduler, the MPDU and
//! security engines, the CMAC blocks of MAC 0, the release reports, the
//! PCIe channels opened; and port 0 with its MAC id tables for a station.
//!
//! Registers and values from the Linux rtw89 driver (mac.c, mac.h, reg.h,
//! rtw8852b_common.c), Copyright(c) 2019-2022 Realtek Corporation, used
//! under BSD-3-Clause; written again in Rust, no code copied.

use crate::{
    bit, Chip, Fail, AFC_AFEDIG, CMAC_FUNC_EN, DMAC_FUNC_EN, FEN_BBRSTB, FEN_BB_GLB_RSTN, SPS_DIG_ON_CTRL0, SYS_FUNC_EN, WLRF_CTRL,
    XTAL_SI_WL_RFC_S0, XTAL_SI_WL_RFC_S1,
};
use rtw8852b_fw::quota::{
    hfc_ch_reg, hfc_ch_unused, hfc_ctrl_mix, Dle, HFC_CH, HFC_CH_A, HFC_CH_C, HFC_PREC, HFC_PUB, HFC_PUB_A, HFC_PUB_C, SCC, SCC_A,
    SCC_C,
};

const DMAC_CLK_EN: usize = 0x8404;
const PHYREG_SET: usize = 0x8040;
const CK_EN: usize = 0xC004;
const FILTER_MODEL_ADDR: usize = 0x0C04;
const INDIR_ACCESS_ENTRY: usize = 0x40000;
const DMAC_TBL_BASE: u32 = 0x1880_0000;
const CMAC_TBL_BASE: u32 = 0x1884_0000;

/// Flow control registers, as offsets from HCI_FC_CTRL (0x8A00 on the
/// 8852B, 0x1700 on the 8852C).
const HCI_FC_CTRL: usize = 0x00;
const CH_PAGE_CTRL: usize = 0x04;
const ACH0_PAGE_CTRL: usize = 0x10;
const ACH0_PAGE_INFO: usize = 0x50;
const PUB_PAGE_CTRL1: usize = 0x90;
const PUB_PAGE_CTRL2: usize = 0x94;
const PUB_PAGE_INFO1: usize = 0x98;
const WP_PAGE_CTRL1: usize = 0xA0;
const WP_PAGE_CTRL2: usize = 0xA4;
const SEC_DEBUG2: usize = 0x9D1C;
const AFE_CTRL1: usize = 0x0444;
const HCI_FC_EN: u32 = bit(0);
const HCI_FC_CH12_EN: u32 = bit(3);

const SS_CTRL: usize = 0x9E10;
const MPDU_PROC: usize = 0x9C00;
const ACTION_FWD0: usize = 0x9C04;
const TF_FWD: usize = 0x9C14;
const CUT_AMSDU_CTRL: usize = 0x9C40;
const SEC_ENG_CTRL: usize = 0x9D00;
const SEC_MPDU_PROC: usize = 0x9D04;
const WDRLS_CFG: usize = 0x9408;
const RLSRPT0_CFG0: usize = 0x9410;
const RLSRPT0_CFG1: usize = 0x9414;

const TX_SUB_CARRIER_VALUE: usize = 0xC088;
const PTCL_RRSR1: usize = 0xC090;
const WMAC_RFMOD: usize = 0xC010;
const PREBKF_CFG_0: usize = 0xC338;
const PREBKF_CFG_1: usize = 0xC33C;
const CCA_CFG_0: usize = 0xC340;
const CCA_CONTROL: usize = 0xC390;
const SCH_EXT_CTRL: usize = 0xC3FC;
const PORT_CFG_P0: usize = 0xC400;
const PTCL_COMMON_SETTING_0: usize = 0xC600;
const AGG_LEN_VHT_0: usize = 0xC618;
const SIFS_SETTING: usize = 0xC624;
const TXRATE_CHK: usize = 0xC628;
const PTCLRPT_FULL_HDL: usize = 0xC660;
const PTCL_FSM_MON: usize = 0xC6E8;
const RXDMA_CTRL_0: usize = 0xC804;
const TCR0: usize = 0xCA00;
const TXD_FIFO_CTRL: usize = 0xCA1C;
const RSP_CHK_SIG: usize = 0xCC00;
const TRXPTCL_RESP_0: usize = 0xCC04;
const TRXPTCL_RRSR_CTL_0: usize = 0xCC08;
const MAC_LOOPBACK: usize = 0xCC20;
const WMAC_NAV_CTL: usize = 0xCC80;
const RXTRIG_TEST_USER_2: usize = 0xCCB0;
const RCR: usize = 0xCE00;
const DLK_PROTECT_CTL: usize = 0xCE02;
const PLCP_HDR_FLTR: usize = 0xCE04;
const RX_FLTR_OPT: usize = 0xCE20;
const CTRL_FLTR: usize = 0xCE24;
const MGNT_FLTR: usize = 0xCE28;
const DATA_FLTR: usize = 0xCE2C;
const ADDR_CAM_CTRL: usize = 0xCE34;
const RESPBA_CAM_CTRL: usize = 0xCE3C;
const RX_SR_CTRL: usize = 0xCE4A;
const BSSID_SRC_CTRL: usize = 0xCE4B;

/// Every frame of every subtype goes to the host (2 bits per subtype).
const RX_FLTR_FRAME_TO_HOST: u32 = 0x5555_5555;
const A_A1_MATCH: u32 = bit(1);
const A_BCN_CHK_EN: u32 = bit(7);
/// DEFAULT_AX_RX_FLTR: to us, broadcast, multicast, CAM matches, power
/// management, FTM requests, the UID filter, the beacon check.
const DEFAULT_RX_FLTR: u32 = bit(1) | bit(2) | bit(3) | bit(4) | bit(5) | bit(10) | bit(14) | 3 << 24 | A_BCN_CHK_EN;

impl Chip {
    /// The buffer share in normal operation.
    fn scc(&self) -> &'static Dle {
        if self.a {
            &SCC_A
        } else if self.c {
            &SCC_C
        } else {
            &SCC
        }
    }

    /// __rtw8852bx_mac_enable_bb_rf; rtw89_mac_enable_bb_rf on the 8852A.
    fn enable_bb_rf(&self) -> Result<(), Fail> {
        if self.a {
            self.set8(SYS_FUNC_EN, FEN_BBRSTB | FEN_BB_GLB_RSTN);
            self.set32(WLRF_CTRL, bit(15) | bit(9) | bit(7) | bit(1));
            self.set8(PHYREG_SET, 0x8);
            return Ok(());
        }
        if self.c {
            return self.enable_bb_rf_c();
        }
        self.set8(SYS_FUNC_EN, FEN_BBRSTB | FEN_BB_GLB_RSTN);
        self.mask32(SPS_DIG_ON_CTRL0, 0x3 << 17, 1);
        self.set32(WLRF_CTRL, AFC_AFEDIG);
        self.clr32(WLRF_CTRL, AFC_AFEDIG);
        self.set32(WLRF_CTRL, AFC_AFEDIG);
        self.xtal_write(XTAL_SI_WL_RFC_S0, 0xC7, 0xFF)?;
        self.xtal_write(XTAL_SI_WL_RFC_S1, 0xC7, 0xFF)?;
        self.r.write8(PHYREG_SET, 0xE);
        Ok(())
    }

    /// rtw8852c_mac_enable_bb_rf.
    fn enable_bb_rf_c(&self) -> Result<(), Fail> {
        self.set8(SYS_FUNC_EN, FEN_BBRSTB | FEN_BB_GLB_RSTN);
        self.set32(WLRF_CTRL, AFC_AFEDIG);
        self.clr32(WLRF_CTRL, AFC_AFEDIG);
        self.set32(WLRF_CTRL, AFC_AFEDIG);
        self.mask32(AFE_CTRL1, 0x3 << 21, 1);
        self.mask32(AFE_CTRL1, 0x3 << 24, 1);
        for (off, v) in [(0x00, 0x7), (0x90, 0x6C), (XTAL_SI_WL_RFC_S0, 0xC7), (XTAL_SI_WL_RFC_S1, 0xC7), (0x03, 0xD)] {
            self.xtal_write(off, v, 0xFF)?;
        }
        Ok(())
    }

    /// rtw89_mac_sys_init: every DMAC and CMAC function and clock.
    fn sys_init(&self) {
        let crprt = if self.c { bit(14) } else { 0 };
        let dmac = [30, 29, 16, 18, 19, 20, 21, 22, 24, 25, 27, 28, 31].iter().fold(crprt, |a, &b| a | bit(b));
        let dclk = [16, 18, 19, 20, 24, 25, 27, 17].iter().fold(0, |a, &b| a | bit(b));
        self.w32(DMAC_FUNC_EN, dmac);
        self.w32(DMAC_CLK_EN, dclk);
        self.set32(CK_EN, bit(30) | 0x3F);
        self.set32(CMAC_FUNC_EN, bit(31) | bit(30) | bit(29) | bit(28) | 0x3F);
        if !self.c {
            self.mask32(SPS_DIG_ON_CTRL0, 0x7 << 13, 0x7);
        }
    }

    /// rtw89_mac_hfc_init(reset, en, h2c_en): every channel's pages, the
    /// public pages, the precedences, flow control on.
    fn hfc_init(&self) -> (u32, u32) {
        let b = if self.c { 0x1700 } else { 0x8A00 };
        let r = |o: usize| b + o;
        self.clr32(r(HCI_FC_CTRL), HCI_FC_EN | HCI_FC_CH12_EN);
        let (chs, publ) = if self.a {
            (&HFC_CH_A, HFC_PUB_A)
        } else if self.c {
            (&HFC_CH_C, HFC_PUB_C)
        } else {
            (&HFC_CH, HFC_PUB)
        };
        for (ch, c) in chs.iter().enumerate() {
            if self.c || self.a || !hfc_ch_unused(ch) {
                self.w32(r(ACH0_PAGE_CTRL + 4 * ch), hfc_ch_reg(*c));
            }
        }
        let (grp0, grp1, pub_max, wp_thrd) = publ;
        self.w32(r(PUB_PAGE_CTRL1), (grp0 & 0x1FFF) | (grp1 & 0x1FFF) << 16);
        self.w32(r(WP_PAGE_CTRL2), wp_thrd & 0x1FFF);
        let p = &HFC_PREC;
        self.w32(r(CH_PAGE_CTRL), (p.ch011 & 0x1FF) | (p.h2c & 0x1FF) << 16);
        self.w32(r(PUB_PAGE_CTRL2), pub_max & 0x1FFF);
        self.w32(r(WP_PAGE_CTRL1), (p.wp07 & 0x1FFF) | (p.wp811 & 0x1FFF) << 16);
        self.w32(r(HCI_FC_CTRL), hfc_ctrl_mix(self.r32(r(HCI_FC_CTRL)), p));
        self.set32(r(HCI_FC_CTRL), HCI_FC_EN | HCI_FC_CH12_EN);
        justdrv::sleep_ms(1);
        (self.r32(r(ACH0_PAGE_INFO)), self.r32(r(PUB_PAGE_INFO1)))
    }

    /// rtw89_mac_dmac_init (dle, hfc, sta_sch, mpdu_proc, sec_eng).
    fn dmac_init(&self) -> Result<(u32, u32), Fail> {
        self.dle_init(self.scc(), None)?;
        let pages = self.hfc_init();
        // sta_sch_init.
        self.set8(SS_CTRL, 1);
        self.poll("the station scheduler to start", SS_CTRL, 10, |v| v & bit(31) != 0)?;
        self.set32(SS_CTRL, bit(29));
        self.clr32(SS_CTRL, bit(28));
        // mpdu_proc_init: forward action and trigger frames, append the FCS
        // and the ICV error flag to what the host gets.
        self.w32(ACTION_FWD0, 0x02A9_5A95);
        self.w32(TF_FWD, 0x0000_AA55);
        self.set32(MPDU_PROC, bit(0) | bit(1));
        self.w32(CUT_AMSDU_CTRL, 0x010E_05F0);
        // sec_eng_init.
        let v = self.r32(SEC_ENG_CTRL) | bit(10) | bit(9) | bit(8) | bit(3) | bit(2) | bit(1) | bit(0);
        if self.c {
            self.w32(SEC_ENG_CTRL, v | bit(4));
        } else {
            self.w32(SEC_ENG_CTRL, v & !bit(11));
        }
        self.set32(SEC_MPDU_PROC, bit(1) | bit(0));
        if self.c {
            self.mask32(SEC_DEBUG2, 0x3 << 30, 2);
        }
        Ok(pages)
    }

    /// rtw89_mac_cmac_init for MAC 0.
    fn cmac_init(&self) -> Result<(), Fail> {
        // scheduler_init.
        self.mask32(PREBKF_CFG_1, 0x7F, if self.c { 0x41 } else { 0x47 });
        if !self.c && !self.a {
            self.set32(SCH_EXT_CTRL, bit(1));
        }
        self.clr32(CCA_CFG_0, bit(5));
        if self.r32(SEC_ENG_CTRL) & bit(11) == 0 {
            self.mask32(PREBKF_CFG_0, 0x1F, 0x18);
        }
        // addr_cam_init: clear the whole CAM.
        self.set32(ADDR_CAM_CTRL, 0x7F << 16 | bit(8) | bit(0));
        let start = justdrv::time_ms();
        while self.r.read16(ADDR_CAM_CTRL) & (1 << 8) != 0 {
            if justdrv::time_ms() - start > 50 {
                return Err(Fail("the address CAM to clear", self.r32(ADDR_CAM_CTRL)));
            }
            core::hint::spin_loop();
        }
        // rx_fltr_init.
        self.w32(MGNT_FLTR, RX_FLTR_FRAME_TO_HOST);
        self.w32(CTRL_FLTR, RX_FLTR_FRAME_TO_HOST);
        self.w32(DATA_FLTR, RX_FLTR_FRAME_TO_HOST);
        self.w32(RX_FLTR_OPT, DEFAULT_RX_FLTR);
        self.r.write16(PLCP_HDR_FLTR, 0x7F);
        // cca_ctrl_init, with _patch_dis_resp_chk (the 8852C sets the bits
        // the 8852B clears).
        let resp = bit(28) | bit(27) | bit(26) | bit(25) | bit(24) | bit(23);
        if self.c {
            self.set32(RSP_CHK_SIG, bit(19) | bit(20) | bit(21));
            self.set32(TRXPTCL_RESP_0, resp);
        } else {
            self.clr32(RSP_CHK_SIG, bit(19) | bit(20) | bit(21));
            self.clr32(TRXPTCL_RESP_0, resp);
        }
        let set = [30, 29, 28, 24, 21, 16, 7, 6, 5, 4, 3, 2, 1, 0].iter().fold(0, |a, &b| a | bit(b));
        let clr = [31, 27, 26, 25, 19, 18, 17, 8, 20].iter().fold(0, |a, &b| a | bit(b));
        self.w32(CCA_CONTROL, (self.r32(CCA_CONTROL) | set) & !clr);
        // nav_ctrl_init.
        self.set32(WMAC_NAV_CTL, bit(17) | bit(16) | bit(26));
        self.mask32(WMAC_NAV_CTL, 0xFF << 8, 0xC4);
        // spatial_reuse_init.
        self.clr8(RX_SR_CTRL, 1);
        self.set8(BSSID_SRC_CTRL, 1);
        // tmac_init.
        self.clr32(MAC_LOOPBACK, bit(0));
        self.mask32(TCR0, 0x7F << 16, 6);
        self.mask32(TXD_FIFO_CTRL, 0xF << 12, 7);
        self.mask32(TXD_FIFO_CTRL, 0xF << 8, 7);
        // trxptcl_init.
        self.mask32(TRXPTCL_RESP_0, 0xFF, 0xA);
        // The OFDM SIFS: 0x15 on the 8852A, 0x11 on the 8852B.
        self.mask32(TRXPTCL_RESP_0, 0xFF << 8, if self.a { 0x15 } else { 0x11 });
        self.set32(RXTRIG_TEST_USER_2, bit(20));
        self.clr32(TRXPTCL_RRSR_CTL_0, bit(9));
        self.mask32(TRXPTCL_RRSR_CTL_0, 0x3 << 10, 2);
        // rmac_init: BA CAM reset, deadlock protection, receive length.
        self.mask32(RESPBA_CAM_CTRL, 0x3, 2);
        self.poll("the BA CAM to reset", RESPBA_CAM_CTRL, 50, |v| v & 0x3 == 0)?;
        self.set8(RESPBA_CAM_CTRL, 1 << 2);
        let d = self.r.read16(DLK_PROTECT_CTL) & !(0xF << 4 | 0xFF << 8);
        self.r.write16(DLK_PROTECT_CTL, d | 15 << 4 | 32 << 8);
        let r = self.r.read8(RCR) & !0xF;
        self.r.write8(RCR, r | 1);
        if self.a && self.cv == 2 {
            // The 8852A's cut C: no deadlock CCA time, RCR bit 12.
            let d = self.r.read16(DLK_PROTECT_CTL) & !(0xFF << 8);
            self.r.write16(DLK_PROTECT_CTL, d);
            self.set16(RCR, 1 << 12);
        }
        let units = self.scc().rx_mpdu_max_units();
        self.mask32(RX_FLTR_OPT, 0x3F << 16, units);
        self.clr8(PLCP_HDR_FLTR, 1 << 4);
        // cmac_com_init.
        self.clr32(TX_SUB_CARRIER_VALUE, 0xFFF);
        if !self.c {
            self.mask32(PTCL_RRSR1, 0xF << 8, 3);
        }
        // ptcl_init.
        self.mask32(SIFS_SETTING, 0xFF << 24, 4);
        self.mask32(SIFS_SETTING, 0x3F << 18, 1);
        self.set32(SIFS_SETTING, bit(16));
        self.mask32(PTCL_FSM_MON, 0x3F, 0x3F);
        self.clr32(PTCL_FSM_MON, bit(6));
        self.set8(PTCL_COMMON_SETTING_0, 0x3);
        self.clr8(PTCL_COMMON_SETTING_0, 0x1C);
        let f = self.r.read8(PTCLRPT_FULL_HDL) & !(0x3 << 4);
        self.r.write8(PTCLRPT_FULL_HDL, f | 1 << 4);
        if !self.c {
            self.mask32(AGG_LEN_VHT_0, 0xFFFFF, 0x3FF80);
        }
        // cmac_dma_init, on the 8852B only.
        if !self.c && !self.a {
            self.clr8(RXDMA_CTRL_0, 0x3F);
        }
        Ok(())
    }

    /// Stage 13, all of rtw89_mac_init after the download and the PCIe
    /// post-init. Returns the ACH0 and public page counters for the log.
    pub(crate) fn mac_init(&self) -> Result<(u32, u32), Fail> {
        self.enable_bb_rf()?;
        self.sys_init();
        let pages = self.dmac_init()?;
        self.cmac_init()?;
        // host_rpr (POH): release reports of sent frames to the host,
        // every kind, 30 per report at most, 255 us aggregation.
        self.mask32(WDRLS_CFG, 0x3, 0);
        self.mask32(RLSRPT0_CFG0, 0xF << 24, 0xF);
        self.mask32(RLSRPT0_CFG1, 0xFF, 30);
        self.mask32(RLSRPT0_CFG1, 0xFF << 16, 255);
        if self.c {
            // rtw8852c's B_AX_RSP_CHK_BASIC_NAV off.
            self.clr32(RSP_CHK_SIG, bit(30));
        }
        self.pci_post_init();
        Ok(pages)
    }

    /// Lets every frame the radio hears reach the host: neither "to us"
    /// nor the beacon BSSID check (what mac80211's FIF_OTHER_BSS and
    /// FIF_BCN_PRBRESP_PROMISC do in rtw89_ops_configure_filter). The
    /// kernel's station filters for itself.
    pub(crate) fn rx_promisc(&self) {
        self.clr32(RX_FLTR_OPT, A_A1_MATCH | A_BCN_CHK_EN);
    }

    /// Port 0 as a station (rtw89_mac_port_update, the parts that matter
    /// before beacons): net type, BSSID fit and TSF sync once linked, the
    /// port on.
    pub(crate) fn port0(&self, linked: bool) {
        self.mask32(PORT_CFG_P0, 0x3 << 10, if linked { 2 } else { 0 });
        self.clr32(PORT_CFG_P0, bit(12));
        if linked {
            self.set32(PORT_CFG_P0, bit(4) | bit(3));
        } else {
            self.clr32(PORT_CFG_P0, bit(4) | bit(3));
        }
        self.set32(PORT_CFG_P0, bit(2));
    }

    /// rtw89_mac_dmac_tbl_init and rtw89_mac_cmac_tbl_init for a MAC id,
    /// through the indirect window (needs the mapping to reach 0x40000).
    pub(crate) fn tbl_init(&self, mac_id: u32) {
        for i in 0..4 {
            self.w32(FILTER_MODEL_ADDR, DMAC_TBL_BASE + (mac_id << 4) + (i << 2));
            self.w32(INDIR_ACCESS_ENTRY, 0);
        }
        self.w32(FILTER_MODEL_ADDR, CMAC_TBL_BASE + mac_id * 32);
        let v = [4, 0x400A_0004, 0, 0, 0, 0x0E43_000B, 0, 0x000B_8109];
        for (i, x) in v.iter().enumerate() {
            self.w32(INDIR_ACCESS_ENTRY + i * 4, *x);
        }
    }

    /// The MAC side of a channel (__rtw8852bx_set_channel_mac, 20 MHz).
    pub(crate) fn set_channel_mac(&self, ch: u8) {
        let m = self.r.read8(WMAC_RFMOD) & !0x3;
        self.r.write8(WMAC_RFMOD, m);
        self.w32(TX_SUB_CARRIER_VALUE, 0);
        let v = self.r.read8(TXRATE_CHK);
        let bits = (1u8 << 0) | (1 << 1);
        if ch > 14 {
            self.r.write8(TXRATE_CHK, (v & !(1 << 4)) | bits);
        } else {
            self.r.write8(TXRATE_CHK, (v | (1 << 4)) & !bits);
        }
    }
}
