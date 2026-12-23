//! The graphics engine: its start (GC 10.3, after the firmware is running),
//! and the jobs programs give it through the kernel's amdgpu interface.
//!
//! One ring, the command processor's `gfx` ring 0, runs everything. The
//! kernel's calls only queue work; the driver's thread does it in order:
//!
//! * a change of an address space writes the page tables, in video memory
//!   the processor reaches. Taking a mapping away first waits for the jobs
//!   of that address space, so the kernel can give the memory back as soon
//!   as it is told;
//! * a job gets a VMID (1 to 15, the least recently used one when its
//!   address space has none), a flush of the translations when they changed,
//!   its command buffers and a fence, which writes a number to video memory.
//!
//! The thread watches that number: there are no interrupts yet. A job that
//! does not finish in [`HANG_MS`] stops the engine for good: resetting the
//! chip is not done yet.
//!
//! The order of the register writes follows `gfx_v10_0.c` and
//! `gfxhub_v2_1.c` of Linux (MIT).

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{fence, AtomicBool, AtomicU32, Ordering};

use amd_gpu::gc090;
use amd_gpu::gc101;
use amd_gpu::gc103::{d, f, r, Golden, Reg};
use amd_gpu::gc110;
use amd_gpu::gfx::{self, bits, cus_of_wgps, field, get, GcInfo, HubRegs, Ib, Pm4, Ranges, Space, Tables, Target, PAGE};
use amd_gpu::{hwid, reg, Chip};
use justdrv::{
    AmdgpuDesc, AmdgpuIb, AmdgpuMap, Event, GpuDone, Mutex, Status, AMDGPU_MAP_NONE, AMDGPU_MAP_SPARSE, AMDGPU_MAP_SYSTEM,
    AMDGPU_MAP_VIDEO, E_INVAL, E_IO, E_NOMEM, OK,
};

use crate::{Regs, Vram, RING, SCRATCH, SDMA_RING, SDMA_WB};

const GFX_RING: u64 = RING + 0x1_0000;
const GFX_RING_DWORDS: u64 = 0x4000;
const CSB: u64 = RING + 0x2_0000;
/// The ring's read pointer, then the fence.
const GFX_WB: u64 = RING + 0x2_4000;
const GFX_FENCE: u64 = GFX_WB + 0x40;
/// The command buffer and the target of the test in an address space.
const TEST_IB: u64 = RING + 0x2_5000;
const TEST_OUT: u64 = RING + 0x2_6000;

/// A job that runs longer than this is taken as hung.
const HANG_MS: u64 = 10_000;
/// Video memory at the end that is left alone: the firmware keeps the
/// discovery table and its own data there.
const TOP_RESERVED: u64 = 32 << 20;
/// The invalidation engine the processor uses; the ring has engine 0.
const CPU_ENGINE: u32 = 17;

impl Regs {
    fn gr(&self, (seg, off): Reg) -> u32 {
        let (seg, off) = self.place((seg, off));
        self.r(hwid::GC, seg, off)
    }

    fn gw(&self, (seg, off): Reg, v: u32) {
        let (seg, off) = self.place((seg, off));
        self.w(hwid::GC, seg, off, v)
    }

    /// The absolute dword of a register, for packets.
    fn at(&self, reg: Reg) -> u32 {
        let (seg, off) = self.place(reg);
        self.base(hwid::GC, seg) + off
    }

    /// Writes golden settings, whose registers are at the chip's own places.
    pub fn golden(&self, table: &[Golden]) {
        self.golden_of(hwid::GC, table);
    }

    /// The same for those of block `hw`.
    pub fn golden_of(&self, hw: u16, table: &[Golden]) {
        for &((seg, off), mask, value) in table {
            let old = if mask == u32::MAX { 0 } else { self.r(hw, seg, off) };
            self.w(hw, seg, off, gfx::golden_value(old, mask, value));
        }
    }

    /// Aims the next accesses at one shader array, or at all of them.
    fn select(&self, array: Option<(u32, u32)>) {
        let v = f::GRBM_GFX_INDEX_INSTANCE_BROADCAST_WRITES
            | match array {
                Some((se, sa)) => field(field(0, f::GRBM_GFX_INDEX_SE_INDEX, se), f::GRBM_GFX_INDEX_SA_INDEX, sa),
                None => f::GRBM_GFX_INDEX_SE_BROADCAST_WRITES | f::GRBM_GFX_INDEX_SA_BROADCAST_WRITES,
            };
        self.gw(r::GRBM_GFX_INDEX, v);
    }
}

/// The register `n` places after `reg`.
fn nth((seg, off): Reg, n: u32) -> Reg {
    (seg, off + n)
}

/// The parts of the graphics engine that work.
#[derive(Default, Clone, Copy)]
struct Topology {
    /// Working compute units: engine * 4 + array; the engines after the
    /// fourth have arrays 2 and 3 of the first ones (as Linux tells them).
    units: [u32; 16],
    backends: u32,
    tcc_disabled: u32,
    gb_addr_config: u32,
    /// `PA_SC_TILE_STEERING_OVERRIDE`.
    steering: u32,
}

// ----------------------------------------------------------------------------
// Start

/// What the firmware wants moved: Mesa writes these registers at their new
/// place, the chip wants them at the old one.
fn cam_remap(r: &Regs) -> bool {
    const PATTERN: u32 = 0xdead_beef;
    let old = r.gr(r::VGT_ESGS_RING_SIZE);
    r.gw(r::VGT_ESGS_RING_SIZE, 0);
    r.gw(r::VGT_ESGS_RING_SIZE_UMD, PATTERN);
    if r.gr(r::VGT_ESGS_RING_SIZE) == PATTERN {
        r.gw(r::VGT_ESGS_RING_SIZE_UMD, old);
        return false;
    }
    r.gw(r::VGT_ESGS_RING_SIZE, old);
    r.gw(r::GRBM_CAM_INDEX, 0);
    for (from, to) in [
        (r::VGT_TF_RING_SIZE_UMD, r::VGT_TF_RING_SIZE),
        (r::VGT_TF_MEMORY_BASE_UMD, r::VGT_TF_MEMORY_BASE),
        (r::VGT_TF_MEMORY_BASE_HI_UMD, r::VGT_TF_MEMORY_BASE_HI),
        (r::VGT_HS_OFFCHIP_PARAM_UMD, r::VGT_HS_OFFCHIP_PARAM),
        (r::VGT_ESGS_RING_SIZE_UMD, r::VGT_ESGS_RING_SIZE),
        (r::VGT_GSVS_RING_SIZE_UMD, r::VGT_GSVS_RING_SIZE),
        (r::SPI_CONFIG_CNTL_REMAP, r::SPI_CONFIG_CNTL),
    ] {
        r.gw(r::GRBM_CAM_DATA_UPPER, 0);
        r.gw(r::GRBM_CAM_DATA, field(field(0, f::GRBM_CAM_DATA_CAM_ADDR, r.at(from)), f::GRBM_CAM_DATA_CAM_REMAPADDR, r.at(to)));
    }
    true
}

/// The shader arrays the chip was made or sold without, a bit each.
fn disabled_arrays(r: &Regs, gc: &GcInfo) -> u32 {
    if r.first() || r.ninth() {
        return 0;
    }
    (r.gr(r::CC_GC_SA_UNIT_DISABLE) >> 8 | r.gr(r::GC_USER_SA_UNIT_DISABLE) >> 8) & bits(gc.se * gc.sa_per_se)
}

/// GC 11: which backends work, from the masks of the whole chip.
fn backends(r: &Regs, gc: &GcInfo, disabled: u32) -> u32 {
    let off =
        get(r.gr(r::CC_RB_BACKEND_DISABLE), gc110::BACKEND_DISABLE) | get(r.gr(r::GC_USER_RB_BACKEND_DISABLE), gc110::BACKEND_DISABLE);
    gfx::backends(gc, off, disabled)
}

fn topology(r: &Regs, gc: &GcInfo) -> Topology {
    let mut t = Topology::default();
    let rbs = gc.rb_per_se / gc.sa_per_se;
    let disabled = disabled_arrays(r, gc);
    for se in 0..gc.se {
        for sa in 0..gc.sa_per_se {
            let n = se * gc.sa_per_se + sa;
            if disabled & 1 << n != 0 {
                continue;
            }
            r.select(Some((se, sa)));
            let off = get(r.gr(r::CC_RB_BACKEND_DISABLE), f::CC_RB_BACKEND_DISABLE_BACKEND_DISABLE)
                | get(r.gr(r::GC_USER_RB_BACKEND_DISABLE), f::GC_USER_RB_BACKEND_DISABLE_BACKEND_DISABLE);
            t.backends |= (!off & bits(rbs)) << (n * rbs);
            let off = get(r.gr(r::CC_GC_SHADER_ARRAY_CONFIG), f::CC_GC_SHADER_ARRAY_CONFIG_INACTIVE_WGPS)
                | get(r.gr(r::GC_USER_SHADER_ARRAY_CONFIG), f::GC_USER_SHADER_ARRAY_CONFIG_INACTIVE_WGPS);
            t.units[(se % 4 * 4 + sa + se / 4 * 2) as usize] =
                if r.ninth() { !off & bits(gc.cu_per_sa) } else { cus_of_wgps(!off & bits(gc.cu_per_sa / 2)) };
        }
    }
    r.select(None);
    if r.third() {
        t.backends = backends(r, gc, disabled);
    }
    t.gb_addr_config = r.gr(r::GB_ADDR_CONFIG);
    if let Some(chip) = r.chip.filter(|c| c.ninth()) {
        t.gb_addr_config = gfx::addr_config9(chip, t.gb_addr_config);
        return t;
    }
    let tcc = r.gr(r::CGTS_TCC_DISABLE) | r.gr(r::CGTS_USER_TCC_DISABLE);
    t.tcc_disabled = get(tcc, f::CGTS_TCC_DISABLE_TCC_DISABLE) | get(tcc, f::CGTS_TCC_DISABLE_HI_TCC_DISABLE) << 16;
    if r.first() {
        t.steering = gfx::tile_steering(gc, (t.backends & bits(rbs)).count_ones());
    }
    t
}

fn constants(r: &Regs) {
    r.gw(r::GRBM_CNTL, field(r.gr(r::GRBM_CNTL), f::GRBM_CNTL_READ_TIMEOUT, 0xff));
    if !r.third() && !r.ninth() {
        r.gw(r::DB_RING_CONTROL, field(r.gr(r::DB_RING_CONTROL), f::DB_RING_CONTROL_COUNTER_CONTROL, 1));
    }
    for vmid in 0..16 {
        r.gw(r::GRBM_GFX_CNTL, field(0, f::GRBM_GFX_CNTL_VMID, vmid));
        // 64-bit addresses, unaligned accesses allowed.
        let v = field(0, f::SH_MEM_CONFIG_ALIGNMENT_MODE, 3);
        let v = if r.ninth() { gc090::SH_MEM_CONFIG } else { field(v, f::SH_MEM_CONFIG_INITIAL_INST_PREFETCH, 3) };
        r.gw(r::SH_MEM_CONFIG, v);
        if vmid != 0 {
            let v = field(0, f::SH_MEM_BASES_PRIVATE_BASE, 0x1000);
            r.gw(r::SH_MEM_BASES, field(v, f::SH_MEM_BASES_SHARED_BASE, 0x2000));
        }
    }
    r.gw(r::GRBM_GFX_CNTL, 0);
    // Programs get no GDS, GWS or OA.
    for vmid in 1..16 {
        r.gw(nth(r::GDS_VMID0_BASE, 2 * vmid), 0);
        r.gw(nth(r::GDS_VMID0_SIZE, 2 * vmid), 0);
        r.gw(nth(r::GDS_GWS_VMID0, vmid), 0);
        r.gw(nth(r::GDS_OA_VMID0, vmid), 0);
    }
}

/// The hub's caches and the 15 address spaces of programs. VMID 0 only
/// reaches video memory, through the system aperture (its table is empty).
fn hub(r: &Regs, vm: &Vram) {
    let split = |lo: Reg, hi: Reg, v: u64| {
        r.gw(lo, v as u32);
        r.gw(hi, (v >> 32) as u32);
    };
    let page = vm.pa(SCRATCH) >> 12;
    split(r::GCVM_L2_PROTECTION_FAULT_DEFAULT_ADDR_LO32, r::GCVM_L2_PROTECTION_FAULT_DEFAULT_ADDR_HI32, page);
    let v = r.gr(r::GCVM_L2_PROTECTION_FAULT_CNTL2);
    r.gw(
        r::GCVM_L2_PROTECTION_FAULT_CNTL2,
        v | f::GCVM_L2_PROTECTION_FAULT_CNTL2_ACTIVE_PAGE_MIGRATION_PTE_READ_RETRY
            | if r.first() || r.third() || r.ninth() { 0 } else { f::GCVM_L2_PROTECTION_FAULT_CNTL2_ENABLE_RETRY_FAULT_INTERRUPT },
    );
    let mut v = r.gr(r::GCVM_L2_CNTL);
    let page_out = if r.ninth() { v & f::GCVM_L2_CNTL_ENABLE_DEFAULT_PAGE_OUT_TO_SYSTEM_MEMORY != 0 } else { true };
    for (mask, x) in [
        (f::GCVM_L2_CNTL_ENABLE_L2_CACHE, 1),
        (f::GCVM_L2_CNTL_ENABLE_L2_FRAGMENT_PROCESSING, r.ninth() as u32),
        (f::GCVM_L2_CNTL_ENABLE_DEFAULT_PAGE_OUT_TO_SYSTEM_MEMORY, page_out as u32),
        (f::GCVM_L2_CNTL_L2_PDE0_CACHE_TAG_GENERATION_MODE, 0),
        (f::GCVM_L2_CNTL_PDE_FAULT_CLASSIFICATION, 0),
        (f::GCVM_L2_CNTL_CONTEXT1_IDENTITY_ACCESS_MODE, 1),
        (f::GCVM_L2_CNTL_IDENTITY_MODE_FRAGMENT_SIZE, 0),
    ] {
        v = field(v, mask, x);
    }
    r.gw(r::GCVM_L2_CNTL, v);
    r.gw(
        r::GCVM_L2_CNTL2,
        r.gr(r::GCVM_L2_CNTL2) | f::GCVM_L2_CNTL2_INVALIDATE_ALL_L1_TLBS | f::GCVM_L2_CNTL2_INVALIDATE_L2_CACHE,
    );
    let v = field(d::GCVM_L2_CNTL3, f::GCVM_L2_CNTL3_BANK_SELECT, 9);
    r.gw(r::GCVM_L2_CNTL3, field(v, f::GCVM_L2_CNTL3_L2_CACHE_BIGK_FRAGMENT_SIZE, 6));
    let v = field(d::GCVM_L2_CNTL4, f::GCVM_L2_CNTL4_VMC_TAP_PDE_REQUEST_PHYSICAL, 0);
    r.gw(r::GCVM_L2_CNTL4, field(v, f::GCVM_L2_CNTL4_VMC_TAP_PTE_REQUEST_PHYSICAL, 0));
    if !r.ninth() {
        r.gw(r::GCVM_L2_CNTL5, field(d::GCVM_L2_CNTL5, f::GCVM_L2_CNTL5_L2_CACHE_SMALLK_FRAGMENT_SIZE, 0));
    }

    // VMID 0: an empty range.
    split(r::GCVM_CONTEXT0_PAGE_TABLE_START_ADDR_LO32, r::GCVM_CONTEXT0_PAGE_TABLE_START_ADDR_HI32, 1);
    split(r::GCVM_CONTEXT0_PAGE_TABLE_END_ADDR_LO32, r::GCVM_CONTEXT0_PAGE_TABLE_END_ADDR_HI32, 0);
    let mut v = field(r.gr(r::GCVM_CONTEXT0_CNTL), f::GCVM_CONTEXT0_CNTL_ENABLE_CONTEXT, 1);
    v = field(v, f::GCVM_CONTEXT0_CNTL_PAGE_TABLE_DEPTH, 0);
    r.gw(r::GCVM_CONTEXT0_CNTL, field(v, f::GCVM_CONTEXT0_CNTL_RETRY_PERMISSION_OR_INVALID_PAGE_FAULT, 0));

    // No identity aperture.
    split(
        r::GCVM_L2_CONTEXT1_IDENTITY_APERTURE_LOW_ADDR_LO32,
        r::GCVM_L2_CONTEXT1_IDENTITY_APERTURE_LOW_ADDR_HI32,
        0xf_ffff_ffff,
    );
    split(r::GCVM_L2_CONTEXT1_IDENTITY_APERTURE_HIGH_ADDR_LO32, r::GCVM_L2_CONTEXT1_IDENTITY_APERTURE_HIGH_ADDR_HI32, 0);
    split(r::GCVM_L2_CONTEXT_IDENTITY_PHYSICAL_OFFSET_LO32, r::GCVM_L2_CONTEXT_IDENTITY_PHYSICAL_OFFSET_HI32, 0);

    for n in 1..16 {
        let pair = |lo: Reg, hi: Reg, v| split(nth(lo, 2 * n), nth(hi, 2 * n), v);
        pair(r::GCVM_CONTEXT0_PAGE_TABLE_START_ADDR_LO32, r::GCVM_CONTEXT0_PAGE_TABLE_START_ADDR_HI32, 0);
        pair(r::GCVM_CONTEXT0_PAGE_TABLE_END_ADDR_LO32, r::GCVM_CONTEXT0_PAGE_TABLE_END_ADDR_HI32, gfx::VA_END / PAGE - 1);
        let c = nth(r::GCVM_CONTEXT0_CNTL, n);
        r.gw(c, gfx::context_cntl(r.gr(c)));
    }
    for n in 0..18 {
        r.gw(nth(r::GCVM_INVALIDATE_ENG0_ADDR_RANGE_LO32, 2 * n), u32::MAX);
        r.gw(nth(r::GCVM_INVALIDATE_ENG0_ADDR_RANGE_HI32, 2 * n), 0x1f);
    }
    for vmid in 0..16 {
        if !invalidate(r, vmid) {
            justdrv::warn!("amdgpu stage 9: the hub did not invalidate VMID {vmid}");
            break;
        }
    }
}

/// Drops the translations of a VMID, from the processor.
fn invalidate(r: &Regs, vmid: u32) -> bool {
    r.gw(nth(r::GCVM_INVALIDATE_ENG0_REQ, CPU_ENGINE), gfx::invalidate_req(vmid, r.ninth()));
    if r.first() || r.third() {
        // Time for the last answer to go.
        let _ = r.gr(nth(r::GCVM_INVALIDATE_ENG0_REQ, CPU_ENGINE));
    }
    justdrv::wait_until(100, || r.gr(nth(r::GCVM_INVALIDATE_ENG0_ACK, CPU_ENGINE)) & 1 << vmid != 0)
}

/// GC 10.1: nobody asks anything of the missing compute units.
fn harvest(r: &Regs, gc: &GcInfo, t: &Topology) {
    for se in 0..gc.se {
        for sa in 0..gc.sa_per_se {
            r.select(Some((se, sa)));
            let old = (r.gr(gc101::UTCL1_UTCL0_INVREQ_DISABLE), r.gr(gc101::GCRD_SA_TARGETS_DISABLE));
            let new = gfx::harvest(t.units[(se * 4 + sa) as usize], gc.cu_per_sa, old);
            r.gw(gc101::UTCL1_UTCL0_INVREQ_DISABLE, new.0);
            r.gw(gc101::GCRD_SA_TARGETS_DISABLE, new.1);
        }
    }
    r.select(None);
}

/// Navi 21: scan conversion with a whole shader engine missing, and what
/// slows the shaders when the board asks for less power.
fn navi21(r: &Regs, gc: &GcInfo) {
    let off = r.gr(r::CC_GC_SA_UNIT_DISABLE) >> 8 | r.gr(r::GC_USER_SA_UNIT_DISABLE) >> 8;
    let whole = bits(gc.sa_per_se);
    if (0..gc.se).any(|se| off >> (se * gc.sa_per_se) & whole == whole) {
        r.gw(r::PA_SC_ENHANCE_3, r.gr(r::PA_SC_ENHANCE_3) | 1 << 3);
    }
}

fn status(r: &Regs) -> String {
    format!(
        "CP_STAT {:#x}, busy {:#x}, stalled {:#x}, GRBM {:#x}, read pointer {:#x}, fault {:#x} at {:#x}",
        r.gr(r::CP_STAT),
        r.gr(r::CP_BUSY_STAT),
        r.gr(r::CP_STALLED_STAT1),
        r.gr(r::GRBM_STATUS),
        r.gr(r::CP_RB0_RPTR),
        r.gr(r::GCVM_L2_PROTECTION_FAULT_STATUS),
        (r.gr(r::GCVM_L2_PROTECTION_FAULT_ADDR_HI32) as u64) << 44 | (r.gr(r::GCVM_L2_PROTECTION_FAULT_ADDR_LO32) as u64) << 12
    )
}

/// The register for scan conversion that the clear state ends with, and its
/// value; GC 9 has none.
fn steering(chip: Chip, r: &Regs, t: &Topology) -> Option<(u32, u32)> {
    (!chip.ninth()).then(|| (r.at(r::PA_SC_TILE_STEERING_OVERRIDE), t.steering))
}

/// GC 11: tells the command processors of the RS64 kind where their programs
/// start, in each of their pipes, and starts them again from there.
fn start_rs64(r: &Regs, [pfp, me, mec]: [u64; 3]) {
    let reset = |cntl: Reg, bits: u32| {
        let old = r.gr(cntl);
        r.gw(cntl, old | bits);
        r.gw(cntl, old & !bits);
    };
    for (start, lo, hi, unit, pipes, cntl, bits) in [
        (pfp, gc110::CP_PFP_PRGRM_CNTR_START, gc110::CP_PFP_PRGRM_CNTR_START_HI, 0, 2, r::CP_ME_CNTL, gc110::PFP_PIPES_RESET),
        (me, gc110::CP_ME_PRGRM_CNTR_START, gc110::CP_ME_PRGRM_CNTR_START_HI, 0, 2, r::CP_ME_CNTL, gc110::ME_PIPES_RESET),
        (
            mec,
            gc110::CP_MEC_RS64_PRGRM_CNTR_START,
            gc110::CP_MEC_RS64_PRGRM_CNTR_START_HI,
            1,
            4,
            gc110::CP_MEC_RS64_CNTL,
            gc110::MEC_PIPES_RESET,
        ),
    ] {
        for pipe in 0..pipes {
            r.gw(r::GRBM_GFX_CNTL, unit << 2 | pipe);
            r.gw(lo, (start >> 2) as u32);
            r.gw(hi, (start >> 34) as u32);
        }
        r.gw(r::GRBM_GFX_CNTL, 0);
        reset(cntl, bits);
    }
}

/// GC 9: stops the RLC, whose program the PSP started, and waits for what it
/// asked of the others.
fn stop_rlc(r: &Regs, gc: &GcInfo) {
    r.gw(r::RLC_CNTL, r.gr(r::RLC_CNTL) & !gc090::RLC_ENABLE_F32);
    let mut idle = true;
    for se in 0..gc.se {
        for sa in 0..gc.sa_per_se {
            r.select(Some((se, sa)));
            idle &= justdrv::wait_until(100, || r.gr(gc090::RLC_SERDES_CU_MASTER_BUSY) == 0);
        }
    }
    r.select(None);
    idle &= justdrv::wait_until(100, || r.gr(gc090::RLC_SERDES_NONCU_MASTER_BUSY) & gc090::NONCU_BUSY == 0);
    if !idle {
        justdrv::warn!("amdgpu stage 9: the RLC's requests do not end");
    }
    // No clock gating, and no load balancing between compute units.
    r.gw(gc090::RLC_CGCG_CGLS_CTRL, 0);
    r.gw(gc090::RLC_LB_CNTL, r.gr(gc090::RLC_LB_CNTL) & !1);
}

/// Stage 9: the registers, the RLC's clear state and the command processor.
fn start_engine(chip: Chip, r: &Regs, vm: &Vram, gc: &GcInfo, rs64: Option<[u64; 3]>) -> Result<Topology, String> {
    let ready = || {
        r.gr(r::RLC_RLCS_BOOTLOAD_STATUS) & f::RLC_RLCS_BOOTLOAD_STATUS_BOOTLOAD_COMPLETE != 0 && r.gr(r::CP_STAT) == 0
    };
    // Before GC 10 the PSP does not start the engine.
    if !chip.ninth() && !justdrv::wait_until(1000, ready) {
        return Err(format!("stage 9 failed: the graphics firmware is not ready ({})", status(r)));
    }
    if let Some(starts) = rs64 {
        start_rs64(r, starts);
    }
    hub(r, vm);
    if chip.third() {
        // A bad address does not stop the command processor.
        r.gw(gc110::CP_DEBUG, r.gr(gc110::CP_DEBUG) | gc110::CPG_UTCL1_ERROR_HALT_DISABLE);
    }
    r.golden(gfx::golden(chip));
    for table in gfx::golden9(chip) {
        r.golden(table);
    }
    if chip.bypasses() {
        let missing = disabled_arrays(r, gc);
        r.gw(r::GCUTCL2_HARVEST_BYPASS_GROUPS, gfx::bypass_groups(missing));
    }
    // Inside a processor, the chip's own firmware remaps them; GC 11 and 9 have
    // them where Mesa writes.
    let remapped = !chip.inside() && !chip.third() && !chip.ninth() && cam_remap(r);
    constants(r);
    let t = topology(r, gc);

    // The RLC.
    if chip.ninth() {
        stop_rlc(r, gc);
    }
    let mut csb = Pm4::new();
    csb.clear_state(chip, steering(chip, r, &t));
    vm.put32s(CSB, &csb.0);
    r.hdp_flush();
    let at = vm.mc(CSB);
    r.gw(r::RLC_CSIB_ADDR_HI, (at >> 32) as u32);
    r.gw(r::RLC_CSIB_ADDR_LO, at as u32 & !3);
    r.gw(r::RLC_CSIB_LENGTH, csb.0.len() as u32);
    r.gw(r::RLC_SPM_MC_CNTL, field(r.gr(r::RLC_SPM_MC_CNTL), f::RLC_SPM_MC_CNTL_RLC_SPM_VMID, 0xf));
    if chip.ninth() {
        // What the RLC saves and restores only serves to turn the engine off,
        // which is not done.
        r.gw(r::RLC_CNTL, r.gr(r::RLC_CNTL) | gc090::RLC_ENABLE_F32);
        justdrv::sleep_ms(1);
    } else {
        r.gw(r::RLC_SRM_CNTL, r.gr(r::RLC_SRM_CNTL) | f::RLC_SRM_CNTL_AUTO_INCR_ADDR | f::RLC_SRM_CNTL_SRM_ENABLE);
    }
    if chip.first() {
        harvest(r, gc, &t);
    }

    // The ring.
    let (ring, wb) = (vm.mc(GFX_RING), vm.mc(GFX_WB));
    for i in 0..GFX_RING_DWORDS {
        vm.put32s(GFX_RING + i * 4, &[gfx::PAD]);
    }
    r.gw(r::CP_RB_WPTR_DELAY, 0);
    r.gw(r::CP_RB_VMID, 0);
    r.gw(r::GRBM_GFX_CNTL, 0);
    let size = (GFX_RING_DWORDS * 4 / 8).ilog2();
    let cntl = field(field(0, f::CP_RB0_CNTL_RB_BUFSZ, size), f::CP_RB0_CNTL_RB_BLKSZ, size - 2);
    r.gw(r::CP_RB0_CNTL, cntl);
    r.gw(r::CP_RB0_WPTR, 0);
    r.gw(r::CP_RB0_WPTR_HI, 0);
    r.gw(r::CP_RB0_RPTR_ADDR, wb as u32);
    r.gw(r::CP_RB0_RPTR_ADDR_HI, (wb >> 32) as u32 & 0xffff);
    r.gw(r::CP_RB_WPTR_POLL_ADDR_LO, (wb + 8) as u32);
    r.gw(r::CP_RB_WPTR_POLL_ADDR_HI, ((wb + 8) >> 32) as u32);
    justdrv::sleep_ms(1);
    r.gw(r::CP_RB0_CNTL, cntl);
    r.gw(r::CP_RB0_BASE, (ring >> 8) as u32);
    r.gw(r::CP_RB0_BASE_HI, (ring >> 40) as u32);
    if !chip.ninth() {
        r.gw(r::CP_RB_ACTIVE, 1);
    }
    r.gw(r::CP_RB_DOORBELL_CONTROL, r.gr(r::CP_RB_DOORBELL_CONTROL) & !f::CP_RB_DOORBELL_CONTROL_DOORBELL_EN);

    r.gw(r::CP_MAX_CONTEXT, 7);
    r.gw(r::CP_DEVICE_ID, 1);
    let halt = f::CP_ME_CNTL_PFP_HALT | f::CP_ME_CNTL_ME_HALT | f::CP_ME_CNTL_CE_HALT;
    r.gw(r::CP_ME_CNTL, r.gr(r::CP_ME_CNTL) & !halt);
    if !justdrv::wait_until(1000, || r.gr(r::CP_STAT) == 0) {
        return Err(format!("stage 9 failed: the command processor stays busy ({})", status(r)));
    }
    if chip == Chip::SiennaCichlid {
        navi21(r, gc);
    }
    justdrv::info!(
        "amdgpu stage 9: {} engines x {} arrays, {} compute units, backends {:#x}, GB_ADDR_CONFIG {:#x}, register remap {}",
        gc.se,
        gc.sa_per_se,
        t.units.iter().map(|u| u.count_ones()).sum::<u32>(),
        t.backends,
        t.gb_addr_config,
        if remapped { "written" } else { "already there" }
    );
    Ok(t)
}

// ----------------------------------------------------------------------------
// Video memory

/// The page tables' pages: a part of video memory the processor writes.
struct Pool {
    base: *mut u8,
    pa: u64,
    free: Ranges,
}

impl Tables for Pool {
    fn alloc(&mut self) -> Option<u64> {
        let n = self.free.alloc(1, 1, u64::MAX, false)?;
        let page = self.pa + n * PAGE;
        self.write(page, 0, &[0; 512]);
        Some(page)
    }

    fn free(&mut self, page: u64) {
        self.free.free((page - self.pa) / PAGE, 1);
    }

    fn write(&mut self, page: u64, index: usize, entries: &[u64]) {
        // SAFETY: the page is one of the pool's, mapped at `base`, and the
        // entries are inside it.
        unsafe {
            let p = self.base.add((page - self.pa) as usize).cast::<u64>().add(index);
            for (i, e) in entries.iter().enumerate() {
                p.add(i).write_volatile(*e);
            }
        }
    }
}

struct Sdma {
    /// In dwords, ever increasing.
    wptr: u64,
    seq: u32,
}

/// Work for the driver's thread.
enum Work {
    Map { map: AmdgpuMap, pages: Vec<u64>, done: Done },
    Run { vm: u32, client: u64, ibs: Vec<Ib>, done: Done },
    Destroy(u32),
}

struct Done(GpuDone, usize);

// SAFETY: the pages pointer of a queued map is not used (its list is copied).
unsafe impl Send for Work {}

impl Done {
    fn call(self, answer: u32) {
        // SAFETY: the kernel's callback with its cookie, called once.
        unsafe { (self.0)(self.1 as *mut c_void, answer) }
    }
}

struct Queue {
    work: VecDeque<Work>,
    vms: BTreeSet<u32>,
    next_vm: u32,
}

pub struct Engine {
    r: Regs,
    vm: Vram,
    hub: HubRegs,
    /// The registers of the clock timestamps count.
    chip: Chip,
    /// Held while the RLC's clock is asked for and read.
    clock: Mutex<()>,
    queue: Mutex<Queue>,
    wake: Event,
    /// Free video memory, in pages.
    memory: Mutex<Ranges>,
    visible: u64,
    sdma: Mutex<Sdma>,
    lost: AtomicBool,
    faults: AtomicU32,
}

// SAFETY: the registers and video memory are reached with volatile accesses;
// what needs an order is behind the locks or only used by the thread.
unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

impl Engine {
    /// Fills video memory with zeros, with SDMA engine 0.
    fn clear(&self, offset: u64, bytes: u64) -> bool {
        const FENCE: u64 = SDMA_WB + 24;
        const DWORDS: u64 = 0x1000 / 4;
        let mut s = self.sdma.lock();
        let (mut at, end) = (self.vm.mc_base + offset, self.vm.mc_base + offset + bytes);
        while at < end {
            let mut p: Vec<u32> = Vec::new();
            while at < end && p.len() < 320 {
                let n = (end - at).min(gfx::SDMA_FILL_MAX);
                p.extend_from_slice(&gfx::sdma_zero(at, n as u32));
                at += n;
            }
            s.seq = s.seq.wrapping_add(1);
            p.resize(p.len().next_multiple_of(8), 0);
            p.extend_from_slice(&amd_gpu::sdma_write(self.vm.mc(FENCE), s.seq));
            for v in p {
                self.vm.put32s(SDMA_RING + s.wptr % DWORDS * 4, &[v]);
                s.wptr += 1;
            }
            if self.r.third() {
                // Its engine may also read the write pointer here.
                self.vm.put32s(SDMA_WB + 8, &[(s.wptr << 2) as u32, (s.wptr >> 30) as u32]);
            }
            self.r.hdp_flush();
            let hw = self.r.sdma();
            self.r.w(hw, 0, reg::SDMA0_GFX_RB_WPTR, (s.wptr << 2) as u32);
            self.r.w(hw, 0, reg::SDMA0_GFX_RB_WPTR_HI, (s.wptr >> 30) as u32);
            let seq = s.seq;
            let ok = justdrv::wait_until(2000, || {
                self.r.hdp_invalidate();
                self.vm.get32(FENCE) == seq
            });
            if !ok {
                justdrv::warn!("amdgpu: SDMA engine 0 did not clear {bytes:#x} bytes at {offset:#x}");
                return false;
            }
        }
        true
    }

    fn fence(&self) -> u32 {
        self.r.hdp_invalidate();
        self.vm.get32(GFX_FENCE)
    }

    /// Tells about a page fault (the first ones) and arms the next.
    fn check_faults(&self) {
        let s = self.r.gr(r::GCVM_L2_PROTECTION_FAULT_STATUS);
        if s == 0 {
            return;
        }
        if self.faults.fetch_add(1, Ordering::Relaxed) < 16 {
            justdrv::warn!(
                "amdgpu: page fault: VMID {}, {}, client {:#x} ({})",
                get(s, f::GCVM_L2_PROTECTION_FAULT_STATUS_VMID),
                if s & f::GCVM_L2_PROTECTION_FAULT_STATUS_RW != 0 { "write" } else { "read" },
                get(s, f::GCVM_L2_PROTECTION_FAULT_STATUS_CID),
                status(&self.r)
            );
        }
        let v = self.r.gr(r::GCVM_L2_PROTECTION_FAULT_CNTL);
        self.r.gw(r::GCVM_L2_PROTECTION_FAULT_CNTL, v | f::GCVM_L2_PROTECTION_FAULT_CNTL_CLEAR_PROTECTION_FAULT_STATUS_ADDR);
    }
}

// ----------------------------------------------------------------------------
// The thread

struct Vm {
    space: Space,
    vmid: Option<usize>,
    /// The tables changed since the last flush.
    dirty: bool,
    /// Its last job.
    last: u32,
}

struct Running {
    seq: u32,
    /// Where the ring is free again once it is done.
    end: u64,
    since: u64,
    done: Done,
}

/// What only the thread touches.
struct Core {
    e: &'static Engine,
    pool: Pool,
    vms: BTreeMap<u32, Vm>,
    /// Which address space has each VMID, and its last job.
    vmids: [(u32, u32); 16],
    running: VecDeque<Running>,
    wptr: u64,
    seq: u32,
    client: u64,
}

// SAFETY: the pool's pointer is to memory only this thread writes.
unsafe impl Send for Core {}

impl Core {
    /// Writes packets to the ring and lets the command processor go.
    fn commit(&mut self, mut p: Pm4) {
        p.pad();
        for v in &p.0 {
            self.e.vm.put32s(GFX_RING + self.wptr % GFX_RING_DWORDS * 4, &[*v]);
            self.wptr += 1;
        }
        // The page tables are written through a write-combining window.
        fence(Ordering::SeqCst);
        self.e.r.hdp_flush();
        self.e.r.gw(r::CP_RB0_WPTR, self.wptr as u32);
        self.e.r.gw(r::CP_RB0_WPTR_HI, (self.wptr >> 32) as u32);
    }

    /// Ends the jobs the GPU is done with; stops everything on a hang.
    fn poll(&mut self) {
        if self.running.is_empty() {
            return;
        }
        let at = self.e.fence();
        let mut any = false;
        while self.running.front().is_some_and(|j| at.wrapping_sub(j.seq) as i32 >= 0) {
            if let Some(j) = self.running.pop_front() {
                j.done.call(0);
            }
            any = true;
        }
        let now = justdrv::time_ms();
        if any {
            self.e.check_faults();
            if let Some(j) = self.running.front_mut() {
                j.since = now;
            }
        } else if self.running.front().is_some_and(|j| now.saturating_sub(j.since) > HANG_MS) {
            self.stop();
        }
    }

    /// The GPU hangs: keeps it away from memory and gives up its jobs.
    fn stop(&mut self) {
        let r = &self.e.r;
        justdrv::warn!(
            "amdgpu: job {} hangs ({}); the graphics engine is stopped until the next start",
            self.running.front().map_or(0, |j| j.seq),
            status(r)
        );
        self.e.lost.store(true, Ordering::Release);
        let halt = f::CP_ME_CNTL_PFP_HALT | f::CP_ME_CNTL_ME_HALT | f::CP_ME_CNTL_CE_HALT;
        r.gw(r::CP_ME_CNTL, r.gr(r::CP_ME_CNTL) | halt);
        // Empty address ranges: every access goes to the default page.
        for n in 1..16 {
            r.gw(nth(r::GCVM_CONTEXT0_PAGE_TABLE_BASE_ADDR_LO32, 2 * n), 0);
            r.gw(nth(r::GCVM_CONTEXT0_PAGE_TABLE_BASE_ADDR_HI32, 2 * n), 0);
            r.gw(nth(r::GCVM_CONTEXT0_PAGE_TABLE_START_ADDR_LO32, 2 * n), 1);
            r.gw(nth(r::GCVM_CONTEXT0_PAGE_TABLE_END_ADDR_LO32, 2 * n), 0);
            r.gw(nth(r::GCVM_CONTEXT0_PAGE_TABLE_END_ADDR_HI32, 2 * n), 0);
            invalidate(r, n);
        }
        for j in core::mem::take(&mut self.running) {
            j.done.call(1);
        }
    }

    /// Waits for a job (and those before it).
    fn finish(&mut self, seq: u32) {
        let mut turns = 0u32;
        while self.running.iter().any(|j| j.seq == seq) {
            self.poll();
            turns += 1;
            if turns > 1000 {
                justdrv::sleep_ms(1);
            }
        }
    }

    fn vm(&mut self, id: u32) -> Option<&mut Vm> {
        if !self.vms.contains_key(&id) {
            let space = Space::new(&mut self.pool, self.e.r.ninth())?;
            self.vms.insert(id, Vm { space, vmid: None, dirty: true, last: 0 });
        }
        self.vms.get_mut(&id)
    }

    fn map(&mut self, m: &AmdgpuMap, pages: &[u64]) -> bool {
        let Some(v) = self.vm(m.vm) else { return false };
        let last = v.last;
        if m.kind == AMDGPU_MAP_NONE {
            self.finish(last);
        }
        let pa = self.e.vm.pa_base;
        let to = match m.kind {
            AMDGPU_MAP_SYSTEM => Target::System(pages),
            AMDGPU_MAP_VIDEO => Target::Video(pa + m.video),
            AMDGPU_MAP_SPARSE => Target::Sparse,
            _ => Target::Nothing,
        };
        let Some(v) = self.vms.get_mut(&m.vm) else { return false };
        v.dirty = true;
        let ok = v.space.map(&mut self.pool, m.addr, m.count, &to, m.flags).is_ok();
        if !ok {
            justdrv::warn!("amdgpu: no video memory left for page tables");
            let _ = v.space.map(&mut self.pool, m.addr, m.count, &Target::Nothing, 0);
        }
        ok
    }

    fn run(&mut self, vm: u32, client: u64, ibs: &[Ib], done: Done) {
        if self.e.lost.load(Ordering::Acquire) || self.vm(vm).is_none() {
            return done.call(1);
        }
        // Room for the packets: everything but the buffers fits in 256.
        let need = (256 + ibs.len() as u64 * 4).next_multiple_of(gfx::RING_ALIGN as u64);
        while let Some(j) = self.running.front() {
            let start = self.running.back().map_or(self.wptr, |b| b.end);
            let oldest = j.end.saturating_sub(need);
            if start + need - oldest.min(start) < GFX_RING_DWORDS - 512 {
                break;
            }
            let seq = j.seq;
            self.finish(seq);
        }
        if self.e.lost.load(Ordering::Acquire) {
            return done.call(1);
        }
        let mc = self.e.vm.mc(GFX_FENCE);
        let previous = self.seq;
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let oldest = (1..16).min_by_key(|i| (self.vmids[*i].0 != 0, self.vmids[*i].1.wrapping_sub(previous) as i32)).unwrap_or(1);
        let Some(v) = self.vms.get_mut(&vm) else { return done.call(1) };
        let mut p = Pm4::new();
        let had = v.vmid;
        let id = had.unwrap_or(oldest);
        if had.is_none() || v.dirty {
            p.wait_mem(mc, previous);
            p.vm_flush(&self.e.hub, id as u32, v.space.root | 1);
        }
        v.vmid = Some(id);
        v.dirty = false;
        v.last = seq;
        let evicted = core::mem::replace(&mut self.vmids[id], (vm, seq)).0;
        if evicted != 0 && evicted != vm {
            if let Some(o) = self.vms.get_mut(&evicted) {
                o.vmid = None;
            }
        }
        let switch = self.client != client;
        self.client = client;
        p.mem_sync(self.e.chip);
        p.context_control(switch, ibs.iter().any(|i| i.preamble));
        p.frame(true);
        for ib in ibs.iter().filter(|i| switch || !i.preamble) {
            p.ib(ib, id as u32);
        }
        p.frame(false);
        p.fence(mc, seq as u64, false, self.e.chip);
        if !self.e.chip.third() {
            p.switch_buffer();
        }
        self.commit(p);
        self.running.push_back(Running { seq, end: self.wptr, since: justdrv::time_ms(), done });
    }

    fn act(&mut self, w: Work) {
        match w {
            Work::Map { map, pages, done } => {
                let ok = self.map(&map, &pages);
                done.call(!ok as u32);
            }
            Work::Run { vm, client, ibs, done } => self.run(vm, client, &ibs, done),
            Work::Destroy(id) => {
                let Some(v) = self.vms.get(&id) else { return };
                let last = v.last;
                self.finish(last);
                if let Some(v) = self.vms.remove(&id) {
                    if let Some(n) = v.vmid {
                        self.vmids[n].0 = 0;
                        // Nothing may walk the tables once they are reused.
                        invalidate(&self.e.r, n as u32);
                    }
                    v.space.destroy(&mut self.pool);
                }
            }
        }
    }

    fn work(&mut self) {
        let mut idle = 0u32;
        loop {
            self.poll();
            let next = self.e.queue.lock().work.pop_front();
            if let Some(w) = next {
                self.act(w);
                idle = 0;
            } else if self.running.is_empty() {
                self.e.wake.wait(1000);
                idle = 0;
            } else {
                // Short jobs end while it looks; long ones are not worth it.
                idle += 1;
                if idle > 200 {
                    self.e.wake.wait(1);
                }
            }
        }
    }
}

unsafe extern "C" fn thread(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Core, given to this thread only.
    unsafe { &mut *(ctx as *mut Core) }.work();
}

// ----------------------------------------------------------------------------
// The kernel's calls

unsafe fn engine<'a>(ctx: *mut c_void) -> &'a Engine {
    // SAFETY: ctx is the leaked Engine.
    unsafe { &*(ctx as *const Engine) }
}

unsafe extern "C" fn vm_create(ctx: *mut c_void) -> Status {
    // SAFETY: the kernel passes the descriptor's context.
    let e = unsafe { engine(ctx) };
    if e.lost.load(Ordering::Acquire) {
        return E_IO;
    }
    let mut q = e.queue.lock();
    let id = q.next_vm;
    q.next_vm += 1;
    q.vms.insert(id);
    id as Status
}

unsafe extern "C" fn vm_destroy(ctx: *mut c_void, vm: u32) {
    // SAFETY: as above.
    let e = unsafe { engine(ctx) };
    let mut q = e.queue.lock();
    if q.vms.remove(&vm) {
        q.work.push_back(Work::Destroy(vm));
    }
    drop(q);
    e.wake.signal();
}

unsafe extern "C" fn mem_alloc(ctx: *mut c_void, bytes: u64, align: u64, visible: bool, offset: *mut u64) -> Status {
    // SAFETY: as above.
    let e = unsafe { engine(ctx) };
    if bytes == 0 || (bytes | align) % PAGE != 0 {
        return E_INVAL;
    }
    // Large pages where they help.
    let align = (align / PAGE).max(if bytes >= 2 << 20 { 512 } else { 1 });
    let end = if visible { e.visible / PAGE } else { u64::MAX };
    let Some(at) = e.memory.lock().alloc(bytes / PAGE, align, end, !visible) else { return E_NOMEM };
    if !e.clear(at * PAGE, bytes) {
        // The engine may still write there: the memory is not given back.
        return E_IO;
    }
    // SAFETY: the kernel passes a valid pointer.
    unsafe { *offset = at * PAGE };
    OK
}

unsafe extern "C" fn mem_free(ctx: *mut c_void, offset: u64, bytes: u64) {
    // SAFETY: as above.
    unsafe { engine(ctx) }.memory.lock().free(offset / PAGE, bytes / PAGE);
}

unsafe extern "C" fn vm_map(ctx: *mut c_void, map: *const AmdgpuMap, done: GpuDone, cookie: *mut c_void) -> Status {
    // SAFETY: as above; the map is valid for the call.
    let (e, map) = unsafe { (engine(ctx), *map) };
    let end = map.count.checked_mul(PAGE).and_then(|n| map.addr.checked_add(n));
    if map.addr % PAGE != 0 || end.is_none_or(|v| v > gfx::VA_END) || map.kind > AMDGPU_MAP_NONE {
        return E_INVAL;
    }
    let pages = if map.kind == AMDGPU_MAP_SYSTEM {
        // SAFETY: the kernel passes `count` page addresses for the call.
        unsafe { core::slice::from_raw_parts(map.pages, map.count as usize) }.to_vec()
    } else {
        Vec::new()
    };
    push(e, map.vm, Work::Map { map, pages, done: Done(done, cookie as usize) })
}

unsafe extern "C" fn submit(
    ctx: *mut c_void,
    vm: u32,
    client: u64,
    ibs: *const AmdgpuIb,
    count: usize,
    done: GpuDone,
    cookie: *mut c_void,
) -> Status {
    // SAFETY: as above; the list is valid for the call.
    let (e, ibs) = unsafe { (engine(ctx), core::slice::from_raw_parts(ibs, count)) };
    if count > 256 {
        return E_INVAL;
    }
    if e.lost.load(Ordering::Acquire) {
        return E_IO;
    }
    let ibs = ibs.iter().map(|i| Ib { va: i.addr, dwords: i.dwords, ce: i.flags & 1 != 0, preamble: i.flags & 2 != 0 }).collect();
    push(e, vm, Work::Run { vm, client, ibs, done: Done(done, cookie as usize) })
}

fn push(e: &Engine, vm: u32, w: Work) -> Status {
    let mut q = e.queue.lock();
    if !q.vms.contains(&vm) {
        return E_INVAL;
    }
    q.work.push_back(w);
    drop(q);
    e.wake.signal();
    OK
}

unsafe extern "C" fn clock(ctx: *mut c_void) -> u64 {
    // SAFETY: as above.
    let r = &unsafe { engine(ctx) }.r;
    let e = unsafe { engine(ctx) };
    let Some((upper, lower)) = e.chip.clock(amd_gpu::find_ip(&r.ips, hwid::SMUIO).map(|i| i.version).unwrap_or_default()) else {
        // Asked for, then read: one at a time.
        let _one = e.clock.lock();
        r.gw(gc090::RLC_CAPTURE_GPU_CLOCK_COUNT, 1);
        return r.gr(gc090::RLC_GPU_CLOCK_COUNT_LSB) as u64 | (r.gr(gc090::RLC_GPU_CLOCK_COUNT_MSB) as u64) << 32;
    };
    let read = |off| r.r(hwid::SMUIO, 1, off) as u64;
    let hi = read(upper);
    let lo = read(lower);
    let again = read(upper);
    if again == hi { hi << 32 | lo } else { again << 32 | read(lower) }
}

// ----------------------------------------------------------------------------

/// The card, as the rest of the driver found it.
pub struct Card {
    /// Where the programs of PFP, ME and MEC start, when they are RS64 ones.
    pub rs64: Option<[u64; 3]>,
    pub device: u32,
    pub pci_device: u32,
    pub pci_revision: u32,
    pub chip: Chip,
    /// The physical address and size of the video memory window.
    pub window: (u64, u64),
    pub vram: u64,
    /// Where the driver's own area ends.
    pub used: u64,
    pub info: GcInfo,
    /// What the timestamps count.
    pub clock_khz: u32,
    pub firmware: [u32; 6],
}

static ANSWERS: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" fn count_answer(_: *mut c_void, answer: u32) {
    ANSWERS.fetch_add(if answer == 0 { 1 } else { 0x100 }, Ordering::Release);
}

/// Stage 10: a command buffer in an address space writes to video memory and
/// to the computer's memory, the way programs' will.
fn test(c: &mut Core) -> Result<(), String> {
    let out = justdrv::Dma::new(4096).ok_or("stage 10 failed: no memory")?;
    let (ib_va, vram_va, ram_va) = (0x10_0000_0000u64, 0x10_0000_1000u64, 0x7fff_0000_0000u64);
    let e = c.e;
    let mut ib: Vec<u32> = Vec::new();
    for (va, v) in [(vram_va, 0x600d_0001u32), (ram_va, 0x600d_0002)] {
        // WRITE_DATA to memory, by the micro engine, confirmed.
        ib.extend_from_slice(&[gfx::pkt3(0x37, 3), 5 << 8 | 1 << 20, va as u32, (va >> 32) as u32, v]);
    }
    ib.resize(16, gfx::PAD);
    e.vm.put32s(TEST_IB, &ib);
    e.vm.put32s(TEST_OUT, &[0]);
    out.write::<u32>(0, 0);
    let video = |at| e.vm.off + at;
    let flags = gfx::va::READ | gfx::va::WRITE | gfx::va::EXEC;
    let map = |kind, addr, video| AmdgpuMap { vm: 1, kind, addr, count: 1, pages: core::ptr::null(), video, flags, _pad: 0 };
    let ok = c.map(&map(AMDGPU_MAP_VIDEO, ib_va, video(TEST_IB)), &[])
        && c.map(&map(AMDGPU_MAP_VIDEO, vram_va, video(TEST_OUT)), &[])
        && c.map(&map(AMDGPU_MAP_SYSTEM, ram_va, 0), &[out.phys()]);
    if !ok {
        return Err(String::from("stage 10 failed: no room for page tables"));
    }
    c.run(1, 1, &[Ib { va: ib_va, dwords: 16, ce: false, preamble: false }], Done(count_answer, 0));
    let done = justdrv::wait_until(2000, || {
        c.poll();
        ANSWERS.load(Ordering::Acquire) != 0
    });
    e.r.hdp_invalidate();
    let got = (e.vm.get32(TEST_OUT), out.read::<u32>(0));
    if !done || got != (0x600d_0001, 0x600d_0002) {
        // The page stays the GPU's.
        core::mem::forget(out);
        return Err(format!(
            "stage 10 failed: the job {} (video memory {:#x}, memory {:#x}; {})",
            if done { "wrote something else" } else { "did not end" },
            got.0,
            got.1,
            status(&e.r)
        ));
    }
    c.act(Work::Destroy(1));
    Ok(())
}

/// Stages 9 to 11: starts the graphics engine and offers it to programs.
pub fn start(card: Card, r: Regs, vm: Vram) -> Result<(), String> {
    let gc = card.info;
    let topo = start_engine(card.chip, &r, &vm, &gc, card.rs64)?;

    // Page tables: 32 MiB (64 on a card with a large window).
    let tables = card.used.next_multiple_of(2 << 20);
    let size: u64 = if card.window.1 > 256 << 20 { 64 << 20 } else { 32 << 20 };
    let from = tables + size;
    let end = card.vram.saturating_sub(TOP_RESERVED);
    let visible = card.window.1.min(end);
    if from >= visible {
        return Err(String::from("stage 9 failed: no video memory left for programs"));
    }
    let base = justdrv::map_framebuffer(card.window.0 + tables, size as usize).ok_or("stage 9 failed: cannot map the page tables")?;
    let mut free = Ranges::new();
    free.free(0, size / PAGE);
    let pool = Pool { base, pa: vm.pa_base + tables, free };
    let mut memory = Ranges::new();
    memory.free(from / PAGE, (end - from) / PAGE);

    let hub = HubRegs {
        ctx0_base_lo: r.at(r::GCVM_CONTEXT0_PAGE_TABLE_BASE_ADDR_LO32),
        inv_req: r.at(r::GCVM_INVALIDATE_ENG0_REQ),
        inv_ack: r.at(r::GCVM_INVALIDATE_ENG0_ACK),
        ninth: r.ninth(),
    };
    let nbif = amd_gpu::find_ip(&r.ips, hwid::NBIF).map(|i| i.version).unwrap_or_default();
    let chip_revision = r.r(hwid::NBIF, 2, amd_gpu::revision_place(nbif)) >> 24 & 0xf;
    let e: &'static Engine = Box::leak(Box::new(Engine {
        r,
        vm,
        hub,
        chip: card.chip,
        clock: Mutex::new(()),
        queue: Mutex::new(Queue { work: VecDeque::new(), vms: BTreeSet::new(), next_vm: 2 }),
        wake: Event::new(),
        memory: Mutex::new(memory),
        visible,
        // The first test left one packet of 8 dwords.
        sdma: Mutex::new(Sdma { wptr: 8, seq: 0 }),
        lost: AtomicBool::new(false),
        faults: AtomicU32::new(0),
    }));
    let c: &'static mut Core = Box::leak(Box::new(Core {
        e,
        pool,
        vms: BTreeMap::new(),
        vmids: [(0, 0); 16],
        running: VecDeque::new(),
        wptr: 0,
        seq: 0,
        client: 0,
    }));

    // The ring: the clear state, then a register and a fence.
    let mut p = Pm4::new();
    let third = card.chip.third();
    p.clear_state(card.chip, steering(card.chip, &e.r, &topo));
    if !third {
        p.ce_partition();
    }
    if card.chip.ninth() {
        p.index_type(e.r.at(gc090::VGT_INDEX_TYPE));
    }
    e.r.gw(r::SCRATCH_REG0, 0xcafe_dead);
    p.set_uconfig(e.r.at(r::SCRATCH_REG0), 0xdead_beef);
    c.seq = 1;
    p.fence(e.vm.mc(GFX_FENCE), 1, false, card.chip);
    c.commit(p);
    if !justdrv::wait_until(1000, || e.r.gr(r::SCRATCH_REG0) == 0xdead_beef) {
        return Err(format!("stage 9 failed: the graphics ring does not run ({})", status(&e.r)));
    }
    if !justdrv::wait_until(1000, || e.fence() == 1) {
        return Err(format!("stage 9 failed: no fence from the graphics ring ({})", status(&e.r)));
    }
    justdrv::info!("amdgpu stage 9: the graphics ring runs commands and writes its fence");

    test(c)?;
    justdrv::info!("amdgpu stage 10: a command buffer in its own address space wrote to video memory and to memory");

    // Nominal clocks, for programs that show or weigh them: the power
    // manager is not asked for others.
    let (bits, shader_khz, memory_khz) = match card.chip {
        Chip::SiennaCichlid => (256, 2_250_000, 1_000_000),
        Chip::NavyFlounder => (192, 2_581_000, 1_000_000),
        Chip::DimgreyCavefish => (128, 2_491_000, 1_000_000),
        Chip::BeigeGoby => (64, 2_815_000, 1_124_000),
        Chip::VanGogh => (128, 1_600_000, 2_750_000),
        Chip::Rembrandt => (128, 2_400_000, 2_400_000),
        Chip::Raphael => (128, 2_200_000, 2_600_000),
        Chip::Mendocino => (64, 1_900_000, 2_750_000),
        Chip::Navi10 => (256, 1_905_000, 875_000),
        Chip::Navi12 => (2048, 1_030_000, 770_000),
        Chip::Navi14 => (128, 1_845_000, 875_000),
        Chip::Navi31 => (384, 2_500_000, 1_250_000),
        Chip::Navi32 => (256, 2_430_000, 1_219_000),
        Chip::Navi33 => (128, 2_655_000, 1_125_000),
        Chip::Phoenix => (128, 2_700_000, 2_800_000),
        Chip::Phoenix2 => (128, 2_500_000, 2_800_000),
        Chip::Strix => (128, 2_900_000, 3_750_000),
        Chip::Vega10 => (2048, 1_546_000, 945_000),
        Chip::Vega12 => (1024, 1_300_000, 750_000),
        Chip::Vega20 => (4096, 1_750_000, 1_000_000),
        Chip::Raven => (128, 1_250_000, 1_200_000),
        Chip::Raven2 => (128, 1_200_000, 1_200_000),
        Chip::Picasso => (128, 1_400_000, 1_200_000),
        Chip::Renoir => (128, 2_100_000, 1_600_000),
        Chip::Cezanne => (128, 2_000_000, 1_600_000),
    };
    let ctx = e as *const Engine as *mut c_void;
    let version = amd_gpu::find_ip(&e.r.ips, hwid::GC).map(|i| i.version).unwrap_or_default();
    let desc: &'static AmdgpuDesc = Box::leak(Box::new(AmdgpuDesc {
        ctx,
        pci_device: card.pci_device,
        pci_revision: card.pci_revision,
        family: card.chip.family(),
        chip_revision,
        external_revision: card.chip.external_revision(card.pci_device, chip_revision),
        gc_major: match card.chip {
            c if c.ninth() => 9,
            _ if third => 11,
            _ => 10,
        },
        gc_minor: if card.chip.ninth() {
            version.1 as u32
        } else if card.chip.first() {
            1 | topo.steering
        } else if third {
            if card.chip == Chip::Strix { 5 } else { 0 }
        } else {
            3
        },
        clock_khz: card.clock_khz,
        shader_engines: gc.se,
        arrays_per_engine: gc.sa_per_se,
        units_per_array: gc.cu_per_sa,
        units: topo.units,
        backends_per_engine: gc.rb_per_se,
        backends_mask: topo.backends,
        gb_addr_config: topo.gb_addr_config,
        tcc_blocks: gc.gl2c,
        tcc_disabled: topo.tcc_disabled,
        wave_size: gc.wave_size,
        gprs: gc.gprs,
        gs_threads: gc.gs_threads,
        gs_table_depth: gc.gs_table_depth,
        gs_prim_depth: gc.gs_prim_depth,
        double_offchip_lds: gc.double_offchip_lds,
        vram_bits: bits,
        firmware: card.firmware,
        shader_khz,
        memory_khz,
        vram_size: end - from,
        visible_size: visible - from,
        visible_phys: card.window.0,
        vm_create,
        vm_destroy,
        mem_alloc,
        mem_free,
        vm_map,
        submit,
        clock,
    }));
    if justdrv::spawn("amdgpu-run", thread, c as *mut Core as *mut c_void) < 0 {
        return Err(String::from("stage 11 failed: cannot start the submission thread"));
    }
    if justdrv::amdgpu_register(card.device, desc) < 0 {
        return Err(String::from("stage 11 failed: the kernel did not take the GPU"));
    }
    justdrv::info!(
        "amdgpu stage 11: {} offered to programs (Mesa radeonsi / radv): {} MiB of video memory, {} MiB seen by the processor",
        card.chip.cards(),
        (end - from) >> 20,
        (visible - from) >> 20
    );
    Ok(())
}
