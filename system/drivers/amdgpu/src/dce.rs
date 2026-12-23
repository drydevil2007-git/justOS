//! AMD's display engine before DCN, called DCE: Vega's 12.0, Polaris' 11.2,
//! and 11.0, 10.0 and 8 before them, whose clocks are in `dce_pll.rs`.
//!
//! A pipe is whole here: its controller (CRTC) makes the timing and reads the
//! picture through its own memory interface (DMIF), plane (DCP), scaler,
//! line buffer and blender. This file has those; the outputs are DCN's, in
//! `dcn_out.rs`, and `dcn.rs` calls one or the other. The timing and the
//! controllers' start and stop are programs of the video BIOS, as in Linux's
//! `dce120_timing_generator.c` and `dce112_hwseq.c`, which this follows with
//! `dce_mem_input.c`, `dce_transform.c`, `dce_opp.c` and `dce110_hwseq.c` (all
//! MIT licensed).
//! Never run on a real card.

use crate::atom::Card;
use crate::dcn::{get, put, set, wait, wr, Dcn, Surface};
use crate::monitor::Timing;
use alloc::format;
use alloc::string::String;

/// The video BIOS's programs.
const POWER_GATING: u8 = 13;
const ENABLE_CRTC: u8 = 35;
const SET_TIMING: u8 = 49;

/// The line buffer's entries, and those before Polaris.
const LINE_BUFFER: u32 = 0x1404;
const SMALL_LINE_BUFFER: u32 = 0x6b0;

/// The parameters of the video BIOS's timing program.
pub(crate) fn timing_words(p: usize, t: &Timing) -> [u32; 6] {
    let pair = |a: u32, b: u32| a | b << 16;
    let flags = (!t.hsync_positive as u32) << 1 | (!t.vsync_positive as u32) << 2;
    [
        pair(t.h[0], t.h[3] - t.h[0]),
        pair(t.v[0], t.v[3] - t.v[0]),
        pair(t.h[1] - t.h[0], t.h[2] - t.h[1]),
        pair(t.v[1] - t.v[0], t.v[2] - t.v[1]),
        flags,
        p as u32,
    ]
}

impl<C: Card> Dcn<C> {
    /// The engine is a DCE.
    pub(crate) fn old(&self) -> bool {
        self.v.name.starts_with("DCE")
    }

    /// Before Vega: the video BIOS is of the older kind.
    pub(crate) fn older(&self) -> bool {
        self.old() && self.v.name != "DCE 12.0"
    }

    /// Whether this is DCE 6, which has no blender.
    pub(crate) fn oldest(&self) -> bool {
        self.v.name == "DCE 6.0"
    }

    /// Tells the video BIOS what to do with pipe `p`'s power: 0 on, 7 get
    /// ready.
    pub(crate) fn dce_gate(&mut self, p: usize, what: u32) {
        if let Err(e) = self.crtc_program(POWER_GATING, &mut [p as u32 | what << 8, 0, 0, 0, 0]) {
            self.note(e);
        }
        if get!(self, DVMM_PTE_REQ[0], HFLIP_PTEREQ_PER_CHUNK_INT) != 4 || get!(self, DVMM_PTE_REQ[0], HFLIP_PTEREQ_PER_CHUNK_MULTIPLIER) != 4 {
            set!(self, DVMM_PTE_REQ[0], MAX_PTEREQ_TO_ISSUE: 255, HFLIP_PTEREQ_PER_CHUNK_INT: 4, HFLIP_PTEREQ_PER_CHUNK_MULTIPLIER: 4);
        }
    }

    fn crtc_program(&mut self, index: u8, args: &mut [u32]) -> Result<(), String> {
        self.atom.run(&mut self.c, index, args).map_err(|e| format!("the video BIOS's program {index}: {e:?}"))
    }

    pub(crate) fn dce_power(&mut self, p: usize) {
        if self.older() {
            self.dce_gate(p, 0);
        }
        // The firmware's text mode must not come back.
        wr!(self, D1VGA_CONTROL[p], 0);
        set!(self, DCFE0_DCFE_CLOCK_CONTROL[p], DCFE_CLOCK_ENABLE: 1);
        put!(self, CRTC0_CRTC_MASTER_UPDATE_MODE[p], MASTER_UPDATE_MODE: 0);
        // Black before anything else, or the controller hangs.
        put!(self, CRTC0_CRTC_BLACK_COLOR[p], CRTC_BLACK_COLOR_B_CB: 0, CRTC_BLACK_COLOR_G_Y: 0, CRTC_BLACK_COLOR_R_CR: 0);
        put!(self, CRTC0_CRTC_BLANK_DATA_COLOR[p], CRTC_BLANK_DATA_COLOR_BLUE_CB: 0, CRTC_BLANK_DATA_COLOR_GREEN_Y: 0, CRTC_BLANK_DATA_COLOR_RED_CR: 0);
        put!(self, CRTC0_CRTC_OVERSCAN_COLOR[p], CRTC_OVERSCAN_COLOR_BLUE: 0, CRTC_OVERSCAN_COLOR_GREEN: 0, CRTC_OVERSCAN_COLOR_RED: 0);
        self.dce_black(p, true);
    }

    /// The plane off, and its part of the memory's buffer given back: once
    /// the controller stands, so [`Dcn::dce_stop`] comes back here.
    pub(crate) fn dce_stop_pipe(&mut self, p: usize) {
        if get!(self, CRTC0_CRTC_CONTROL[p], CRTC_MASTER_EN) == 1 {
            return;
        }
        set!(self, DCP0_GRPH_ENABLE[p], GRPH_ENABLE: 0);
        self.dce_buffers(p, 0);
    }

    fn dce_buffers(&mut self, p: usize, n: u32) {
        if get!(self, PIPE0_DMIF_BUFFER_CONTROL[p], DMIF_BUFFERS_ALLOCATED) == n {
            return;
        }
        set!(self, PIPE0_DMIF_BUFFER_CONTROL[p], DMIF_BUFFERS_ALLOCATED: n);
        if !wait!(self, PIPE0_DMIF_BUFFER_CONTROL[p], DMIF_BUFFERS_ALLOCATION_COMPLETED == 1, 35_000) {
            self.note(format!("pipe {p} does not get its buffer"));
        }
    }

    /// Pipes do not wait for each other's memory: each always asks at once.
    fn dce_urgent(&mut self, p: usize) {
        for set in 0..4 {
            set!(
                self,
                DMIF_PG0_DPG_WATERMARK_MASK_CONTROL[p],
                URGENCY_WATERMARK_MASK: set,
                URGENT_LEVEL_WATERMARK_MASK: set,
                PSTATE_CHANGE_WATERMARK_MASK: set,
                STUTTER_EXIT_SELF_REFRESH_WATERMARK_MASK: set,
                STUTTER_ENTER_SELF_REFRESH_WATERMARK_MASK: set,
                NB_PSTATE_CHANGE_WATERMARK_MASK: set,
            );
            if self.oldest() {
                // Each register has its own choice of the set.
                set!(self, DMIF_PG0_DPG_PIPE_ARBITRATION_CONTROL3[p], URGENCY_WATERMARK_MASK: set);
                set!(self, DMIF_PG0_DPG_PIPE_STUTTER_CONTROL[p], STUTTER_EXIT_SELF_REFRESH_WATERMARK_MASK: set);
                set!(self, DMIF_PG0_DPG_PIPE_NB_PSTATE_CHANGE_CONTROL[p], NB_PSTATE_CHANGE_WATERMARK_MASK: set);
            }
            put!(self, DMIF_PG0_DPG_PIPE_URGENCY_CONTROL[p], URGENCY_LOW_WATERMARK: 0xffff, URGENCY_HIGH_WATERMARK: 0xffff);
            put!(self, DMIF_PG0_DPG_PIPE_URGENT_LEVEL_CONTROL[p], URGENT_LEVEL_LOW_WATERMARK: 0xffff, URGENT_LEVEL_HIGH_WATERMARK: 0xffff);
            // No self refresh and no change of the memory's clock.
            set!(self, DMIF_PG0_DPG_PIPE_STUTTER_CONTROL[p], STUTTER_ENABLE: 0, STUTTER_EXIT_SELF_REFRESH_WATERMARK: 0xffff);
            set!(self, DMIF_PG0_DPG_PIPE_STUTTER_CONTROL2[p], STUTTER_EXIT_SELF_REFRESH_WATERMARK: 0xffff, STUTTER_ENTER_SELF_REFRESH_WATERMARK: 0xffff);
            set!(self, DMIF_PG0_DPG_PIPE_LOW_POWER_CONTROL[p], PSTATE_CHANGE_ENABLE: 0);
            set!(self, DMIF_PG0_DPG_PIPE_NB_PSTATE_CHANGE_CONTROL[p], NB_PSTATE_CHANGE_ENABLE: 0);
        }
    }

    pub(crate) fn dce_plane(&mut self, p: usize, t: &Timing, fb: &Surface, (x, y, w, h): (u32, u32, u32, u32)) {
        // Memory: linear, 8 bits a colour, no page tables.
        set!(self, DCP0_GRPH_ENABLE[p], GRPH_ENABLE: 1);
        set!(
            self,
            DCP0_GRPH_CONTROL[p],
            GRPH_DEPTH: 2,
            GRPH_FORMAT: 0,
            GRPH_SW_MODE: 0,
            GRPH_ARRAY_MODE: 1,
            GRPH_SE_ENABLE: 0,
            GRPH_COLOR_EXPANSION_MODE: 1,
            GRPH_ADDRESS_TRANSLATION_ENABLE: 0,
        );
        wr!(self, DCP0_GRPH_SWAP_CNTL[p], 0);
        wr!(self, DCP0_GRPH_SURFACE_OFFSET_X[p], 0);
        wr!(self, DCP0_GRPH_SURFACE_OFFSET_Y[p], 0);
        wr!(self, DCP0_GRPH_X_START[p], 0);
        wr!(self, DCP0_GRPH_Y_START[p], 0);
        wr!(self, DCP0_GRPH_X_END[p], x + w);
        wr!(self, DCP0_GRPH_Y_END[p], fb.height);
        wr!(self, DCP0_GRPH_PITCH[p], fb.pitch);
        wr!(self, DCP0_HW_ROTATION[p], 0);
        wr!(self, DCP0_GRPH_PIPE_OUTSTANDING_REQUEST_LIMIT[p], 0x7f);
        set!(self, DCP0_GRPH_FLIP_CONTROL[p], GRPH_SURFACE_UPDATE_H_RETRACE_EN: 0);
        set!(self, DCP0_CUR_CONTROL[p], CURSOR_EN: 0);
        set!(self, DCP0_GRPH_UPDATE[p], GRPH_UPDATE_LOCK: 1);
        wr!(self, DCP0_GRPH_PRIMARY_SURFACE_ADDRESS_HIGH[p], (fb.address >> 32) as u32);
        wr!(self, DCP0_GRPH_PRIMARY_SURFACE_ADDRESS[p], fb.address as u32);
        set!(self, DCP0_GRPH_UPDATE[p], GRPH_UPDATE_LOCK: 0);

        // Colours as they are: only 255 becomes 1.0.
        set!(self, DCP0_PRESCALE_GRPH_CONTROL[p], GRPH_PRESCALE_SELECT: 0, GRPH_PRESCALE_R_SIGN: 0, GRPH_PRESCALE_G_SIGN: 0, GRPH_PRESCALE_B_SIGN: 0, GRPH_PRESCALE_BYPASS: 0);
        put!(self, DCP0_PRESCALE_VALUES_GRPH_R[p], GRPH_PRESCALE_BIAS_R: 0, GRPH_PRESCALE_SCALE_R: 0x2020);
        put!(self, DCP0_PRESCALE_VALUES_GRPH_G[p], GRPH_PRESCALE_BIAS_G: 0, GRPH_PRESCALE_SCALE_G: 0x2020);
        put!(self, DCP0_PRESCALE_VALUES_GRPH_B[p], GRPH_PRESCALE_BIAS_B: 0, GRPH_PRESCALE_SCALE_B: 0x2020);
        set!(self, DCP0_INPUT_GAMMA_CONTROL[p], GRPH_INPUT_GAMMA_MODE: 1);
        set!(self, DCP0_INPUT_CSC_CONTROL[p], INPUT_CSC_GRPH_MODE: 0);
        put!(self, DCP0_DEGAMMA_CONTROL[p], GRPH_DEGAMMA_MODE: 0, CURSOR_DEGAMMA_MODE: 0, CURSOR2_DEGAMMA_MODE: 0);
        set!(self, DCP0_GAMUT_REMAP_CONTROL[p], GRPH_GAMUT_REMAP_MODE: 0);
        set!(self, DCP0_OUTPUT_CSC_CONTROL[p], OUTPUT_CSC_GRPH_MODE: 0);
        set!(self, DCP0_REGAMMA_CONTROL[p], GRPH_REGAMMA_MODE: 0);

        // Not scaled, in the middle of the monitor's picture.
        let (left, top) = ((t.h[0] - w) / 2, (t.v[0] - h) / 2);
        let entries = if self.shared_plls() { SMALL_LINE_BUFFER } else { LINE_BUFFER };
        set!(self, LB0_LB_MEMORY_CTRL[p], LB_MEMORY_CONFIG: 0, LB_MEMORY_SIZE: entries);
        if self.oldest() {
            put!(self, LB0_DC_LB_MEMORY_SPLIT[p], DC_LB_MEMORY_CONFIG: 0);
            put!(self, LB0_DC_LB_MEM_SIZE[p], DC_LB_MEM_SIZE: entries);
            // Held until the viewport is in.
            wr!(self, SCL0_SCL_UPDATE[p], 1 << 16);
            wr!(self, SCL0_SCL_SCALER_ENABLE[p], 0);
            wr!(self, SCL0_SCL_TAP_CONTROL[p], 0);
            wr!(self, SCL0_SCL_AUTOMATIC_MODE_CONTROL[p], 0);
        }
        wr!(self, SCL0_SCL_F_SHARP_CONTROL[p], 0);
        put!(self, SCL0_EXT_OVERSCAN_LEFT_RIGHT[p], EXT_OVERSCAN_LEFT: left, EXT_OVERSCAN_RIGHT: t.h[0] - w - left);
        put!(self, SCL0_EXT_OVERSCAN_TOP_BOTTOM[p], EXT_OVERSCAN_TOP: top, EXT_OVERSCAN_BOTTOM: t.v[0] - h - top);
        put!(self, SCL0_SCL_BYPASS_CONTROL[p], SCL_BYPASS_MODE: 0);
        set!(self, SCL0_SCL_MODE[p], SCL_MODE: 0, SCL_PSCL_EN: 0);
        put!(self, SCL0_VIEWPORT_START[p], VIEWPORT_X_START: x, VIEWPORT_Y_START: y);
        put!(self, SCL0_VIEWPORT_SIZE[p], VIEWPORT_WIDTH: w, VIEWPORT_HEIGHT: h);
        if self.oldest() {
            wr!(self, SCL0_SCL_UPDATE[p], 0);
        }

        // Ten bits a colour until the output cuts them to eight.
        set!(self, LB0_LB_DATA_FORMAT[p], ALPHA_EN: 0, PIXEL_DEPTH: 0, PIXEL_EXPAN_MODE: 1);
        set!(self, DCP0_DENORM_CONTROL[p], DENORM_MODE: 3);
        put!(self, DCP0_OUT_CLAMP_CONTROL_R_CR[p], OUT_CLAMP_MIN_R_CR: 0, OUT_CLAMP_MAX_R_CR: 0x3ff0);
        put!(self, DCP0_OUT_CLAMP_CONTROL_G_Y[p], OUT_CLAMP_MIN_G_Y: 0, OUT_CLAMP_MAX_G_Y: 0x3ff0);
        put!(self, DCP0_OUT_CLAMP_CONTROL_B_CB[p], OUT_CLAMP_MIN_B_CB: 0, OUT_CLAMP_MAX_B_CB: 0x3ff0);
        set!(self, DCP0_OUT_ROUND_CONTROL[p], OUT_ROUND_TRUNC_MODE: 0);
        wr!(self, DCP0_DCP_SPATIAL_DITHER_CNTL[p], 0);
        set!(self, BLND0_BLND_CONTROL[p], BLND_MODE: 0, BLND_FEEDTHROUGH_EN: p != 0, BLND_ALPHA_MODE: 2, BLND_MULTIPLIED_MODE: 0);
    }

    /// While the controller sends black there is nothing to hold back, and it
    /// must not be locked.
    pub(crate) fn dce_lock(&mut self, p: usize, on: bool) {
        if on && get!(self, CRTC0_CRTC_BLANK_CONTROL[p], CRTC_BLANK_DATA_EN) == 1 {
            return;
        }
        set!(
            self,
            BLND0_BLND_V_UPDATE_LOCK[p],
            BLND_DCP_GRPH_V_UPDATE_LOCK: on,
            BLND_SCL_V_UPDATE_LOCK: on,
            BLND_BLND_V_UPDATE_LOCK: on,
            BLND_V_UPDATE_LOCK_MODE: on,
        );
    }

    pub(crate) fn dce_black(&mut self, p: usize, on: bool) {
        set!(self, CRTC0_CRTC_DOUBLE_BUFFER_CONTROL[p], CRTC_BLANK_DATA_DOUBLE_BUFFER_EN: 1);
        put!(self, CRTC0_CRTC_BLANK_CONTROL[p], CRTC_BLANK_DATA_EN: on);
    }

    pub(crate) fn dce_timing(&mut self, p: usize, t: &Timing) -> Result<(), String> {
        self.crtc_program(SET_TIMING, &mut timing_words(p, t))?;
        // The refresh rate is one.
        put!(self, CRTC0_CRTC_V_TOTAL_MIN[p], CRTC_V_TOTAL_MIN: t.v[3] - 1);
        put!(self, CRTC0_CRTC_V_TOTAL_MAX[p], CRTC_V_TOTAL_MAX: t.v[3] - 1);
        set!(self, CRTC0_CRTC_V_TOTAL_CONTROL[p], CRTC_V_TOTAL_MIN_SEL: 0, CRTC_V_TOTAL_MAX_SEL: 0, CRTC_FORCE_LOCK_ON_EVENT: 0);
        // The first lines are read ahead, if there is time.
        let ahead = t.v[2] - t.v[0] > 3;
        set!(
            self,
            CRTC0_CRTC_START_LINE_CONTROL[p],
            CRTC_LEGACY_REQUESTOR_EN: 0,
            CRTC_PROGRESSIVE_START_LINE_EARLY: 1,
            CRTC_INTERLACE_START_LINE_EARLY: 1,
            CRTC_ADVANCED_START_LINE_POSITION: if ahead { 4 } else { 3 },
            CRTC_PREFETCH_EN: ahead,
        );
        if self.oldest() {
            set!(self, CRTC0_CRTC_CONTROL[p], CRTC_PREFETCH_EN: ahead);
        }
        self.dce_urgent(p);
        self.dce_buffers(p, 2);
        // In picoseconds.
        set!(self, DMIF_PG0_DPG_PIPE_ARBITRATION_CONTROL1[p], PIXEL_DURATION: 1_000_000_000 / t.clock_khz.max(1));
        Ok(())
    }

    pub(crate) fn dce_start(&mut self, p: usize) -> Result<(), String> {
        put!(self, CRTC0_CRTC_MASTER_UPDATE_MODE[p], MASTER_UPDATE_MODE: 0);
        put!(self, CRTC0_CRTC_MASTER_UPDATE_LOCK[p], MASTER_UPDATE_LOCK: 0);
        self.crtc_program(ENABLE_CRTC, &mut [p as u32 | 1 << 8])
    }

    pub(crate) fn dce_stop(&mut self, p: usize) {
        if let Err(e) = self.crtc_program(ENABLE_CRTC, &mut [p as u32]) {
            self.note(e);
        }
        if !wait!(self, CRTC0_CRTC_CONTROL[p], CRTC_CURRENT_MASTER_EN_STATE == 0, 100_000) {
            self.note(format!("controller {p} does not stop"));
        }
        self.dce_stop_pipe(p);
    }

    /// Which clock the controller counts: DisplayPort's divider, or the PLL
    /// of transmitter `phy`.
    pub(crate) fn dce_clock_source(&mut self, p: usize, phy: Option<usize>) {
        if let Some(phy) = phy {
            set!(self, CRTC0_PHYPLL_PIXEL_RATE_CNTL[p], CRTC0_PHYPLL_PIXEL_RATE_SOURCE: phy, CRTC0_PIXEL_RATE_PLL_SOURCE: 0);
        }
        set!(self, OTG0_PIXEL_RATE_CNTL[p], DP_DTO0_ENABLE: phy.is_none());
    }

    /// How early a line's end is told to a DisplayPort link of so many lanes.
    pub(crate) fn dce_early(&mut self, p: usize, t: &Timing, lanes: u32) {
        let rest = t.h[0] % lanes;
        set!(self, CRTC0_CRTC_CONTROL[p], CRTC_HBLANK_EARLY_CONTROL: if rest == 0 { lanes } else { rest });
    }
}
