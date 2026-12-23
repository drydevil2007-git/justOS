//! Where GC 10.1 (RDNA1) differs from the registers of `gc103.rs`, and its start-up
//! values: generated from AMD's register headers and the golden register tables
//! of `gfx_v10_0.c` and `sdma_v5_0.c`, which carry this notice:
//!
//! Copyright 2019 Advanced Micro Devices, Inc.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the "Software"),
//! to deal in the Software without restriction, including without limitation
//! the rights to use, copy, modify, merge, publish, distribute, sublicense,
//! and/or sell copies of the Software, and to permit persons to whom the
//! Software is furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in
//! all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
//! THE COPYRIGHT HOLDER(S) OR AUTHOR(S) BE LIABLE FOR ANY CLAIM, DAMAGES OR
//! OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE,
//! ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
//! OTHER DEALINGS IN THE SOFTWARE.

use crate::gc103::{Golden, Reg};

/// Translation requests and coherency requests to the parts of a shader array:
/// a bit for each that must get none.
pub const UTCL1_UTCL0_INVREQ_DISABLE: Reg = (0, 0x158a);
pub const GCRD_SA_TARGETS_DISABLE: Reg = (0, 0x158b);
pub const SDMA0_UTCL1_PAGE: Reg = (0, 0x48);

/// Where a register of `gc103.rs` is in GC 10.1.
pub fn place((seg, off): Reg) -> Reg {
    let off = match (seg, off) {
        // The memory hub.
        (0, 0x15dc..=0x15e1) => off + 0x25,
        (0, 0x15bc..=0x1703) => off + 0x24,
        (0, 0x0fc1) => 0x0fd2, // VGT_ESGS_RING_SIZE
        (0, 0x0fc2) => 0x0fd3, // VGT_GSVS_RING_SIZE
        (0, 0x0fc3) => 0x1002, // VGT_TF_RING_SIZE
        (0, 0x0fc4) => 0x100c, // VGT_HS_OFFCHIP_PARAM
        (0, 0x0fc5) => 0x100e, // VGT_TF_MEMORY_BASE
        (0, 0x0fc6) => 0x1018, // VGT_TF_MEMORY_BASE_HI
        (0, 0x11ec) => 0x11e0, // SPI_CONFIG_CNTL
        (1, 0x5006 | 0x5007) => off + 4, // CGTS_TCC_DISABLE, CGTS_USER_TCC_DISABLE
        _ => off,
    };
    (seg, off)
}

/// AMD's golden settings for Navi 10.
#[rustfmt::skip]
pub const GOLDEN_NAVI10: &[Golden] = &[
    ((0, 0x1422), 0xffffffff, 0x00400014), // CB_HW_CONTROL_4
    ((1, 0x50b1), 0xfcff8fff, 0xf8000100), // CGTT_CPF_CLK_CTRL
    ((1, 0x5080), 0xcd000000, 0x0d000100), // CGTT_SPI_CLK_CTRL
    ((1, 0x508c), 0x60000ff0, 0x60000100), // CGTT_SQ_CLK_CTRL
    ((1, 0x508d), 0x40000000, 0x40000100), // CGTT_SQG_CLK_CTRL
    ((1, 0x5084), 0xffff8fff, 0xffff8100), // CGTT_VGT_CLK_CTRL
    ((1, 0x5086), 0xfeff8fff, 0xfeff8100), // CGTT_WD_CLK_CTRL
    ((1, 0x2d90), 0xffffffff, 0xe4e4e4e4), // CH_PIPE_STEER
    ((1, 0x2d94), 0x00000002, 0x00000000), // CH_VC5_ENABLE
    ((0, 0x1f57), 0x000007ff, 0x000005ff), // CP_SD_CNTL
    ((0, 0x13ac), 0x20000000, 0x20000000), // DB_DEBUG
    ((0, 0x13ad), 0xffffffff, 0x00000420), // DB_DEBUG2
    ((0, 0x13ae), 0x00000200, 0x00000200), // DB_DEBUG3
    ((0, 0x13af), 0x07900000, 0x04900000), // DB_DEBUG4
    ((0, 0x13d2), 0x0000ffff, 0x0000003f), // DB_DFSM_TILES_IN_FLIGHT
    ((0, 0x13ba), 0xffffffff, 0x03860204), // DB_LAST_OF_BURST_CONFIG
    ((0, 0x1583), 0x1ff0ffff, 0x00000500), // GCR_GENERAL_CNTL
    ((0, 0x1004), 0x000007ff, 0x000001fe), // GE_PRIV_CONTROL
    ((1, 0x2d10), 0xffffffff, 0xe4e4e4e4), // GL1_PIPE_STEER
    ((1, 0x2e25), 0x77777777, 0x10321032), // GL2_PIPE_STEER_0
    ((1, 0x2e26), 0x77777777, 0x02310231), // GL2_PIPE_STEER_1
    ((1, 0x2e21), 0xffffffff, 0xffffffcf), // GL2A_ADDR_MATCH_MASK
    ((1, 0x2e03), 0xffffffff, 0xffffffcf), // GL2C_ADDR_MATCH_MASK
    ((1, 0x50ac), 0x10000000, 0x10000100), // GL2C_CGTT_SCLK_CTRL
    ((1, 0x2e01), 0xffffffff, 0x1402002f), // GL2C_CTRL2
    ((1, 0x2e0c), 0xffff9fff, 0x00001188), // GL2C_CTRL3
    ((0, 0x1070), 0xffffffff, 0x00000800), // PA_SC_BINNER_TIMEOUT_COUNTER
    ((0, 0x109c), 0x3fffffff, 0x08000009), // PA_SC_ENHANCE
    ((0, 0x109d), 0x00400000, 0x04440000), // PA_SC_ENHANCE_1
    ((0, 0x107c), 0x00000800, 0x00000820), // PA_SC_ENHANCE_2
    ((1, 0x2281), 0x0000ff0f, 0x00000000), // PA_SC_LINE_STIPPLE_STATE
    ((0, 0x153f), 0xffffffff, 0xffff3101), // RMI_SPARE
    ((0, 0x11ef), 0x001f0000, 0x00070104), // SPI_CONFIG_CNTL_1
    ((1, 0x508e), 0xffffffff, 0xffffffff), // SQ_ALU_CLK_CTRL
    ((0, 0x10ac), 0x00000100, 0x00000130), // SQ_ARB_CONFIG
    ((1, 0x5090), 0xffffffff, 0xffffffff), // SQ_LDS_CLK_CTRL
    ((0, 0x12e2), 0xfff7ffff, 0x01030000), // TA_CNTL_AUX
    ((0, 0x18a2), 0x60000010, 0x479c0010), // TCP_CNTL
    ((1, 0x50c3), 0xfeff0fff, 0x40000100), // UTCL1_CGTT_CLK_CTRL
    ((0, 0x1588), 0x00c00000, 0x00c00000), // UTCL1_CTRL
];

/// AMD's golden settings for Navi 14.
#[rustfmt::skip]
pub const GOLDEN_NAVI14: &[Golden] = &[
    ((0, 0x1422), 0xffffffff, 0x003c0014), // CB_HW_CONTROL_4
    ((1, 0x5087), 0xffff8fff, 0xffff8100), // CGTT_GS_NGG_CLK_CTRL
    ((1, 0x5085), 0xffff0fff, 0xffff0100), // CGTT_IA_CLK_CTRL
    ((1, 0x5080), 0xcd000000, 0x0d000100), // CGTT_SPI_CLK_CTRL
    ((1, 0x508c), 0xf8ff0fff, 0x60000100), // CGTT_SQ_CLK_CTRL
    ((1, 0x508d), 0x40000ff0, 0x40000100), // CGTT_SQG_CLK_CTRL
    ((1, 0x5084), 0xffff8fff, 0xffff8100), // CGTT_VGT_CLK_CTRL
    ((1, 0x5086), 0xffff8fff, 0xffff8100), // CGTT_WD_CLK_CTRL
    ((1, 0x2d90), 0xffffffff, 0xe4e4e4e4), // CH_PIPE_STEER
    ((1, 0x2d94), 0x00000002, 0x00000000), // CH_VC5_ENABLE
    ((0, 0x1f57), 0x800007ff, 0x000005ff), // CP_SD_CNTL
    ((0, 0x13ac), 0xffffffff, 0x20000000), // DB_DEBUG
    ((0, 0x13ad), 0xffffffff, 0x00000420), // DB_DEBUG2
    ((0, 0x13ae), 0x00000200, 0x00000200), // DB_DEBUG3
    ((0, 0x13af), 0xffffffff, 0x04900000), // DB_DEBUG4
    ((0, 0x13d2), 0x0000ffff, 0x0000003f), // DB_DFSM_TILES_IN_FLIGHT
    ((0, 0x13ba), 0xffffffff, 0x03860204), // DB_LAST_OF_BURST_CONFIG
    ((0, 0x1583), 0x1ff0ffff, 0x00000500), // GCR_GENERAL_CNTL
    ((0, 0x1004), 0x000007ff, 0x000001fe), // GE_PRIV_CONTROL
    ((1, 0x2d10), 0xffffffff, 0xe4e4e4e4), // GL1_PIPE_STEER
    ((1, 0x2e21), 0xffffffff, 0xffffffe7), // GL2A_ADDR_MATCH_MASK
    ((1, 0x2e03), 0xffffffff, 0xffffffe7), // GL2C_ADDR_MATCH_MASK
    ((1, 0x50ac), 0xffff0fff, 0x10000100), // GL2C_CGTT_SCLK_CTRL
    ((1, 0x2e01), 0xffffffff, 0x1402002f), // GL2C_CTRL2
    ((1, 0x2e0c), 0xffffbfff, 0x00000188), // GL2C_CTRL3
    ((0, 0x1070), 0xffffffff, 0x00000800), // PA_SC_BINNER_TIMEOUT_COUNTER
    ((0, 0x109c), 0x3fffffff, 0x08000009), // PA_SC_ENHANCE
    ((0, 0x109d), 0x00400000, 0x04440000), // PA_SC_ENHANCE_1
    ((0, 0x107c), 0x00000800, 0x00000820), // PA_SC_ENHANCE_2
    ((1, 0x2281), 0x0000ff0f, 0x00000000), // PA_SC_LINE_STIPPLE_STATE
    ((0, 0x153f), 0xffffffff, 0xffff3101), // RMI_SPARE
    ((0, 0x11ef), 0x001f0000, 0x00070105), // SPI_CONFIG_CNTL_1
    ((1, 0x508e), 0xffffffff, 0xffffffff), // SQ_ALU_CLK_CTRL
    ((0, 0x10ac), 0x00000133, 0x00000130), // SQ_ARB_CONFIG
    ((1, 0x5090), 0xffffffff, 0xffffffff), // SQ_LDS_CLK_CTRL
    ((0, 0x12e2), 0xfff7ffff, 0x01030000), // TA_CNTL_AUX
    ((0, 0x18a2), 0x60000010, 0x479c0010), // TCP_CNTL
    ((0, 0x1588), 0x00c00000, 0x00c00000), // UTCL1_CTRL
];

/// AMD's golden settings for Navi 12.
#[rustfmt::skip]
pub const GOLDEN_NAVI12: &[Golden] = &[
    ((0, 0x1422), 0x003e001f, 0x003c0014), // CB_HW_CONTROL_4
    ((1, 0x5087), 0xffff8fff, 0xffff8100), // CGTT_GS_NGG_CLK_CTRL
    ((1, 0x5085), 0xffff0fff, 0xffff0100), // CGTT_IA_CLK_CTRL
    ((1, 0x5080), 0xff7f0fff, 0x0d000100), // CGTT_SPI_CLK_CTRL
    ((1, 0x508c), 0xffffcfff, 0x60000100), // CGTT_SQ_CLK_CTRL
    ((1, 0x508d), 0xffff0fff, 0x40000100), // CGTT_SQG_CLK_CTRL
    ((1, 0x5084), 0xffff8fff, 0xffff8100), // CGTT_VGT_CLK_CTRL
    ((1, 0x5086), 0xffff8fff, 0xffff8100), // CGTT_WD_CLK_CTRL
    ((1, 0x2d90), 0xffffffff, 0xe4e4e4e4), // CH_PIPE_STEER
    ((1, 0x2d94), 0x00000003, 0x00000000), // CH_VC5_ENABLE
    ((0, 0x1f57), 0x800007ff, 0x000005ff), // CP_SD_CNTL
    ((0, 0x13ac), 0xffffffff, 0x20000000), // DB_DEBUG
    ((0, 0x13ad), 0xffffffff, 0x00000420), // DB_DEBUG2
    ((0, 0x13ae), 0xffffffff, 0x00000200), // DB_DEBUG3
    ((0, 0x13af), 0xffffffff, 0x04900000), // DB_DEBUG4
    ((0, 0x13d2), 0x0000ffff, 0x0000003f), // DB_DFSM_TILES_IN_FLIGHT
    ((0, 0x13ba), 0xffffffff, 0x03860204), // DB_LAST_OF_BURST_CONFIG
    ((0, 0x13de), 0x0c1800ff, 0x00000044), // GB_ADDR_CONFIG
    ((0, 0x1583), 0x1ff0ffff, 0x00000500), // GCR_GENERAL_CNTL
    ((0, 0x1004), 0x00007fff, 0x000001fe), // GE_PRIV_CONTROL
    ((1, 0x2d10), 0xffffffff, 0xe4e4e4e4), // GL1_PIPE_STEER
    ((1, 0x2e25), 0x77777777, 0x10321032), // GL2_PIPE_STEER_0
    ((1, 0x2e26), 0x77777777, 0x02310231), // GL2_PIPE_STEER_1
    ((1, 0x2e21), 0xffffffff, 0xffffffcf), // GL2A_ADDR_MATCH_MASK
    ((1, 0x2e03), 0xffffffff, 0xffffffcf), // GL2C_ADDR_MATCH_MASK
    ((1, 0x50ac), 0xffff0fff, 0x10000100), // GL2C_CGTT_SCLK_CTRL
    ((1, 0x2e01), 0xffffffff, 0x1402002f), // GL2C_CTRL2
    ((1, 0x2e0c), 0xffffbfff, 0x00000188), // GL2C_CTRL3
    ((0, 0x106c), 0xffffffff, 0x842a4c02), // PA_SC_BINNER_EVENT_CNTL_0
    ((0, 0x1070), 0xffffffff, 0x00000800), // PA_SC_BINNER_TIMEOUT_COUNTER
    ((0, 0x109c), 0x3fffffff, 0x08000009), // PA_SC_ENHANCE
    ((0, 0x109d), 0xffffffff, 0x04440000), // PA_SC_ENHANCE_1
    ((0, 0x107c), 0x00000820, 0x00000820), // PA_SC_ENHANCE_2
    ((1, 0x2281), 0x0000ff0f, 0x00000000), // PA_SC_LINE_STIPPLE_STATE
    ((0, 0x153f), 0xffffffff, 0xffff3101), // RMI_SPARE
    ((0, 0x11ef), 0x001f0000, 0x00070104), // SPI_CONFIG_CNTL_1
    ((1, 0x508e), 0xffffffff, 0xffffffff), // SQ_ALU_CLK_CTRL
    ((0, 0x10ac), 0x00000133, 0x00000130), // SQ_ARB_CONFIG
    ((1, 0x5090), 0xffffffff, 0xffffffff), // SQ_LDS_CLK_CTRL
    ((0, 0x12e2), 0xfff7ffff, 0x01030000), // TA_CNTL_AUX
    ((0, 0x18a2), 0xffdf80ff, 0x479c0010), // TCP_CNTL
    ((0, 0x1588), 0xffffffff, 0x00c00000), // UTCL1_CTRL
];

/// AMD's golden settings for the SDMA engines.
#[rustfmt::skip]
pub const GOLDEN_SDMA: &[Golden] = &[
    ((0, 0x001d), 0xffbf1f0f, 0x03ab0107), // SDMA0_CHICKEN_BITS
    ((0, 0x0087), 0xfffffff7, 0x00403000), // SDMA0_GFX_RB_WPTR_POLL_CNTL
    ((0, 0x00e7), 0xfffffff7, 0x00403000), // SDMA0_PAGE_RB_WPTR_POLL_CNTL
    ((0, 0x0147), 0xfffffff7, 0x00403000), // SDMA0_RLC0_RB_WPTR_POLL_CNTL
    ((0, 0x01a7), 0xfffffff7, 0x00403000), // SDMA0_RLC1_RB_WPTR_POLL_CNTL
    ((0, 0x0207), 0xfffffff7, 0x00403000), // SDMA0_RLC2_RB_WPTR_POLL_CNTL
    ((0, 0x0267), 0xfffffff7, 0x00403000), // SDMA0_RLC3_RB_WPTR_POLL_CNTL
    ((0, 0x02c7), 0xfffffff7, 0x00403000), // SDMA0_RLC4_RB_WPTR_POLL_CNTL
    ((0, 0x0327), 0xfffffff7, 0x00403000), // SDMA0_RLC5_RB_WPTR_POLL_CNTL
    ((0, 0x0387), 0xfffffff7, 0x00403000), // SDMA0_RLC6_RB_WPTR_POLL_CNTL
    ((0, 0x03e7), 0xfffffff7, 0x00403000), // SDMA0_RLC7_RB_WPTR_POLL_CNTL
    ((0, 0x0048), 0x00ffffff, 0x000c5c00), // SDMA0_UTCL1_PAGE
    ((0, 0x061d), 0xffbf1f0f, 0x03ab0107), // SDMA1_CHICKEN_BITS
    ((0, 0x0687), 0xfffffff7, 0x00403000), // SDMA1_GFX_RB_WPTR_POLL_CNTL
    ((0, 0x06e7), 0xfffffff7, 0x00403000), // SDMA1_PAGE_RB_WPTR_POLL_CNTL
    ((0, 0x0747), 0xfffffff7, 0x00403000), // SDMA1_RLC0_RB_WPTR_POLL_CNTL
    ((0, 0x07a7), 0xfffffff7, 0x00403000), // SDMA1_RLC1_RB_WPTR_POLL_CNTL
    ((0, 0x0807), 0xfffffff7, 0x00403000), // SDMA1_RLC2_RB_WPTR_POLL_CNTL
    ((0, 0x0867), 0xfffffff7, 0x00403000), // SDMA1_RLC3_RB_WPTR_POLL_CNTL
    ((0, 0x08c7), 0xfffffff7, 0x00403000), // SDMA1_RLC4_RB_WPTR_POLL_CNTL
    ((0, 0x0927), 0xfffffff7, 0x00403000), // SDMA1_RLC5_RB_WPTR_POLL_CNTL
    ((0, 0x0987), 0xfffffff7, 0x00403000), // SDMA1_RLC6_RB_WPTR_POLL_CNTL
    ((0, 0x09e7), 0xfffffff7, 0x00403000), // SDMA1_RLC7_RB_WPTR_POLL_CNTL
    ((0, 0x0648), 0x00ffffff, 0x000c5c00), // SDMA1_UTCL1_PAGE
];

/// AMD's golden settings for those of Navi 12, besides [`GOLDEN_SDMA`].
#[rustfmt::skip]
pub const GOLDEN_SDMA_NAVI12: &[Golden] = &[
    ((0, 0x001e), 0x001877ff, 0x00000044), // SDMA0_GB_ADDR_CONFIG
    ((0, 0x001f), 0x001877ff, 0x00000044), // SDMA0_GB_ADDR_CONFIG_READ
    ((0, 0x061e), 0x001877ff, 0x00000044), // SDMA1_GB_ADDR_CONFIG
    ((0, 0x061f), 0x001877ff, 0x00000044), // SDMA1_GB_ADDR_CONFIG_READ
];
