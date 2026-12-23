//! The graphics engine of GC 10.3 and 10.1: the packets its command processor reads,
//! the page tables of its memory hub and the chip's configuration. Free of
//! hardware access, like the rest of this library.
//!
//! Packets follow AMD's `nvd.h` and the ring functions of `gfx_v10_0.c`; page
//! table entries follow `amdgpu_vm.h` and `gmc_v10_0.c`.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::atom::Atom;
use crate::gc090;
use crate::gc101;
use crate::gc103::{self, Golden};
use crate::gc110;
use crate::{hi, lo, Chip};

// ----------------------------------------------------------------------------
// Fields and golden settings

/// `old` with the field `mask` set to `v`.
pub fn field(old: u32, mask: u32, v: u32) -> u32 {
    (old & !mask) | ((v << mask.trailing_zeros()) & mask)
}

/// The value of the field `mask` in `v`.
pub fn get(v: u32, mask: u32) -> u32 {
    (v & mask) >> mask.trailing_zeros()
}

/// AMD's golden settings for a chip.
pub fn golden(chip: Chip) -> &'static [Golden] {
    match chip {
        Chip::SiennaCichlid => gc103::GOLDEN_NAVI21,
        Chip::NavyFlounder => gc103::GOLDEN_NAVI22,
        Chip::DimgreyCavefish => gc103::GOLDEN_NAVI23,
        Chip::BeigeGoby => gc103::GOLDEN_NAVI24,
        Chip::VanGogh => gc103::GOLDEN_VAN_GOGH,
        Chip::Rembrandt => gc103::GOLDEN_REMBRANDT,
        Chip::Raphael => gc103::GOLDEN_RAPHAEL,
        Chip::Mendocino => gc103::GOLDEN_MENDOCINO,
        Chip::Navi10 => gc101::GOLDEN_NAVI10,
        Chip::Navi12 => gc101::GOLDEN_NAVI12,
        Chip::Navi14 => gc101::GOLDEN_NAVI14,
        Chip::Navi31 | Chip::Navi32 | Chip::Navi33 | Chip::Strix => gc110::GOLDEN,
        Chip::Phoenix | Chip::Phoenix2 => gc110::GOLDEN_INSIDE,
        // In several parts: `golden9`.
        _ => &[],
    }
}

/// The same for GC 9, in the order they are written.
pub fn golden9(chip: Chip) -> [&'static [Golden]; 3] {
    use gc090::*;
    match chip {
        Chip::Vega10 => [GOLDEN_90, GOLDEN_VEGA10, GOLDEN_COMMON],
        Chip::Vega12 => [GOLDEN_VEGA12, GOLDEN_VEGA12_OWN, GOLDEN_COMMON],
        Chip::Vega20 => [GOLDEN_90, GOLDEN_VEGA20, GOLDEN_COMMON],
        Chip::Raven | Chip::Picasso => [GOLDEN_91, GOLDEN_RAVEN, GOLDEN_COMMON],
        Chip::Raven2 => [GOLDEN_91, GOLDEN_RAVEN2, GOLDEN_COMMON],
        Chip::Renoir | Chip::Cezanne => [GOLDEN_RENOIR, &[], &[]],
        _ => [&[]; 3],
    }
}

/// GC 9: how memory is spread over the chip, as programs are told, from what
/// the register holds (`gfx_v9_0_gpu_early_init`).
pub fn addr_config9(chip: Chip, register: u32) -> u32 {
    let kept = register & !0xf3e7_77ff;
    match chip {
        Chip::Vega10 => 0x2a11_4042,
        Chip::Vega12 => 0x2410_4041,
        Chip::Vega20 => kept | 0x2201_4042,
        Chip::Raven | Chip::Picasso => 0x2400_0042,
        Chip::Raven2 => 0x2601_3041,
        _ => kept | 0x2201_0042,
    }
}

/// The same for its SDMA engines (GC 10.1, and GC 9, whose registers count from
/// the engine's own base).
pub fn golden_sdma(chip: Chip) -> [&'static [Golden]; 2] {
    let own = if chip == Chip::Navi12 { gc101::GOLDEN_SDMA_NAVI12 } else { &[] };
    match chip {
        _ if chip.first() => [gc101::GOLDEN_SDMA, own],
        Chip::Vega10 => [gc090::SDMA_VEGA, gc090::SDMA_VEGA10],
        Chip::Vega12 => [gc090::SDMA_VEGA, gc090::SDMA_VEGA12],
        Chip::Vega20 => [&[((0, 0x147), 0xffff_fff0, 0x0040_3000)], gc090::SDMA0_VEGA20],
        Chip::Raven | Chip::Picasso => [gc090::SDMA_RAVEN, gc090::SDMA_RAVEN1],
        Chip::Raven2 => [gc090::SDMA_RAVEN, gc090::SDMA_RAVEN2],
        Chip::Renoir | Chip::Cezanne => [gc090::SDMA_RENOIR, &[]],
        _ => [&[]; 2],
    }
}

/// GC 11: the backends that work, when the chip's masks say which ones (`off`)
/// and which shader arrays (`arrays`) do not.
pub fn backends(gc: &GcInfo, off: u32, arrays: u32) -> u32 {
    let per_array = gc.rb_per_se / gc.sa_per_se;
    let whole = (0..gc.se * gc.sa_per_se).filter(|n| arrays >> n & 1 == 0).fold(0u64, |m, n| m | 3 << (n * per_array));
    whole as u32 & !off & ((1u64 << (gc.rb_per_se * gc.se).min(32)) - 1) as u32
}

/// How the scan converters share the screen (`PA_SC_TILE_STEERING_OVERRIDE`)
/// in GC 10.1, where a shader array has `backends` that work.
pub fn tile_steering(gc: &GcInfo, backends: u32) -> u32 {
    let sc = (gc.sc_per_se / gc.sa_per_se).max(1);
    let log2 = |v: u32| v.max(1).next_power_of_two().ilog2();
    (log2(gc.se * gc.sa_per_se * sc) & 3) << 12 | (log2(backends / sc) & 3) << 16 | (log2(gc.packer_per_sc) & 1) << 20
}

/// GC 10.1: what `UTCL1_UTCL0_INVREQ_DISABLE` and `GCRD_SA_TARGETS_DISABLE`
/// must be in a shader array with these compute units out of `units`, so that
/// nobody waits for the missing ones.
pub fn harvest(working: u32, units: u32, (requests, targets): (u32, u32)) -> (u32, u32) {
    let max = units / 2;
    let (mut r, mut t) = (requests & !bits(4 * max), targets & !bits(3 * max));
    for k in (0..max).filter(|k| working & 3 << (2 * k) == 0) {
        r |= 3 << (2 * k) | 3 << (2 * (max + k));
        t |= 3 << (2 * k) | 1 << (2 * max + k);
    }
    (r, t)
}

/// The groups of the L2 translation cache that serve only the shader arrays in
/// `disabled`: two for each.
pub fn bypass_groups(disabled: u32) -> u32 {
    (0..16).filter(|i| disabled & 1 << i != 0).fold(0, |m, i| m | 3 << (2 * i))
}

/// What a golden setting leaves in its register.
pub fn golden_value(old: u32, mask: u32, value: u32) -> u32 {
    if mask == u32::MAX { value } else { (old & !mask) | (value & mask) }
}

// ----------------------------------------------------------------------------
// The chip's configuration

/// The GC table of the discovery binary.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct GcInfo {
    pub se: u32,
    pub sa_per_se: u32,
    /// Compute units in a shader array, disabled ones included.
    pub cu_per_sa: u32,
    pub rb_per_se: u32,
    pub gl2c: u32,
    pub gprs: u32,
    pub gs_threads: u32,
    pub gs_table_depth: u32,
    pub gs_prim_depth: u32,
    pub param_cache_depth: u32,
    pub double_offchip_lds: u32,
    pub wave_size: u32,
    pub waves_per_simd: u32,
    pub scratch_slots: u32,
    pub lds_size: u32,
    pub sc_per_se: u32,
    pub packer_per_sc: u32,
}

/// Reads the GC table (`table_list[GC]`, right after the IP discovery one).
pub fn gc_info(bin: &[u8]) -> Option<GcInfo> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(bin.get(o..o + 2)?.try_into().ok()?));
    let table = if u16_at(4)? == 2 { 16 } else { 12 };
    let at = u16_at(table + 8)? as usize;
    match u16_at(at + 4)? {
        _ if at == 0 => return None,
        1 => {}
        2 => return gpu_info(bin.get(at + 12..)?),
        _ => return None,
    }
    let n = |i: usize| Some(u32::from_le_bytes(bin.get(at + 12 + i * 4..at + 16 + i * 4)?.try_into().ok()?));
    let g = GcInfo {
        se: n(0)?,
        cu_per_sa: 2 * n(1)?.checked_add(n(2)?).filter(|v| *v <= 32)?,
        rb_per_se: n(3)?,
        gl2c: n(4)?,
        gprs: n(5)?,
        gs_threads: n(6)?,
        gs_table_depth: n(7)?,
        gs_prim_depth: n(8)?,
        param_cache_depth: n(9)?,
        double_offchip_lds: n(10)?,
        wave_size: n(11)?,
        waves_per_simd: n(12)?,
        scratch_slots: n(13)?,
        lds_size: n(14)?,
        sc_per_se: n(15)?,
        sa_per_se: n(16)?,
        packer_per_sc: n(17)?,
    };
    let sane = (1..=8).contains(&g.se) && (1..=2).contains(&g.sa_per_se) && g.cu_per_sa != 0 && (1..=8).contains(&g.rb_per_se);
    sane.then_some(g)
}

/// The same for GC 9: 15 numbers, in its discovery table (Ryzen 4000 and
/// later) or in the `gpu_info` firmware file.
pub fn gpu_info(b: &[u8]) -> Option<GcInfo> {
    let n = |i: usize| Some(u32::from_le_bytes(b.get(i * 4..i * 4 + 4)?.try_into().ok()?));
    sane9(GcInfo {
        se: n(0)?,
        cu_per_sa: n(1)?,
        sa_per_se: n(2)?,
        rb_per_se: n(3)?,
        gl2c: n(4)?,
        gprs: n(5)?,
        gs_threads: n(6)?,
        gs_table_depth: n(7)?,
        gs_prim_depth: n(8)?,
        param_cache_depth: n(9)?,
        double_offchip_lds: n(10)?,
        wave_size: n(11)?,
        waves_per_simd: n(12)?,
        scratch_slots: n(13)?,
        lds_size: n(14)?,
        ..Default::default()
    })
}

/// The same for the Vega 20, from its video BIOS: `atom_gfx_info_v2_4`.
pub fn gfx_info(a: &Atom) -> Option<GcInfo> {
    let (at, 2, 4) = a.table(14)? else { return None };
    let b = |i: usize| a.u8(at + i).map(u32::from);
    let h = |i: usize| a.u16(at + i).map(u32::from);
    sane9(GcInfo {
        se: b(6)?,
        cu_per_sa: b(8)?,
        sa_per_se: b(9)?,
        rb_per_se: b(10)?,
        gl2c: b(11)?,
        gprs: h(48)?,
        gs_prim_depth: h(50)?,
        param_cache_depth: h(52)?,
        wave_size: h(54)?,
        waves_per_simd: h(56)?,
        lds_size: h(58)?,
        gs_threads: b(60)?,
        gs_table_depth: b(61)?,
        double_offchip_lds: b(62)?,
        scratch_slots: b(63)?,
        ..Default::default()
    })
}

/// The clock GC 9's timestamps count, in kHz, from its video BIOS
/// (`atom_smu_info`, `soc15_get_xclk`); `inside` a Ryzen, a quarter of it.
pub fn reference_clock(a: &Atom, inside: bool) -> Option<u32> {
    let (at, 3 | 4, _) = a.table(8)? else { return None };
    let khz = a.u32(at + 16)?.checked_mul(10)? / if inside { 4 } else { 1 };
    (10_000..=200_000).contains(&khz).then_some(khz)
}

fn sane9(g: GcInfo) -> Option<GcInfo> {
    let sane = (1..=4).contains(&g.se) && (1..=2).contains(&g.sa_per_se) && (1..=16).contains(&g.cu_per_sa);
    (sane && (1..=8).contains(&g.rb_per_se) && g.rb_per_se >= g.sa_per_se && g.wave_size == 64).then_some(g)
}

/// A mask of the `n` low bits.
pub fn bits(n: u32) -> u32 {
    if n >= 32 { u32::MAX } else { (1 << n) - 1 }
}

/// Two compute units for each work group processor of `wgps`.
pub fn cus_of_wgps(wgps: u32) -> u32 {
    (0..16).filter(|i| wgps & (1 << i) != 0).fold(0, |m, i| m | 3 << (2 * i))
}

// ----------------------------------------------------------------------------
// PM4 packets

const NOP: u32 = 0x10;
const SET_BASE: u32 = 0x11;
const CLEAR_STATE: u32 = 0x12;
const CONTEXT_CONTROL: u32 = 0x28;
const INDIRECT_BUFFER_CNST: u32 = 0x33;
const WRITE_DATA: u32 = 0x37;
const WAIT_REG_MEM: u32 = 0x3c;
const INDIRECT_BUFFER: u32 = 0x3f;
const PFP_SYNC_ME: u32 = 0x42;
const RELEASE_MEM: u32 = 0x49;
const PREAMBLE_CNTL: u32 = 0x4a;
const ACQUIRE_MEM: u32 = 0x58;
const SET_CONTEXT_REG: u32 = 0x69;
const SET_UCONFIG_REG: u32 = 0x79;
const SWITCH_BUFFER: u32 = 0x8b;
const FRAME_CONTROL: u32 = 0x90;

const CONTEXT_REG_START: u32 = 0xa000;
const UCONFIG_REG_START: u32 = 0xc000;

/// The one-dword NOP the ring is padded with.
pub const PAD: u32 = pkt3(NOP, 0x3fff);
/// The command processor fetches the ring in blocks of this many dwords.
pub const RING_ALIGN: usize = 256;

/// A type 3 header; `n` is the number of dwords after it, minus one.
pub const fn pkt3(op: u32, n: u32) -> u32 {
    3 << 30 | (op & 0xff) << 8 | (n & 0x3fff) << 16
}

/// One indirect buffer of a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ib {
    pub va: u64,
    pub dwords: u32,
    /// For the constant engine.
    pub ce: bool,
    /// Skipped when the context did not change since the previous job.
    pub preamble: bool,
}

/// A run of packets for the graphics ring.
#[derive(Default)]
pub struct Pm4(pub Vec<u32>);

impl Pm4 {
    pub fn new() -> Pm4 {
        Pm4(Vec::new())
    }

    fn pkt(&mut self, op: u32, body: &[u32]) {
        self.0.push(pkt3(op, body.len() as u32 - 1));
        self.0.extend_from_slice(body);
    }

    /// The clear state the RLC and the command processor reload contexts from.
    pub fn clear_state(&mut self, chip: Chip, tile_steering: Option<(u32, u32)>) {
        let table = match chip {
            _ if chip.third() => gc110::CLEAR_STATE,
            _ if chip.ninth() => gc090::CLEAR_STATE,
            _ => gc103::CLEAR_STATE,
        };
        self.pkt(PREAMBLE_CNTL, &[2 << 28]);
        self.pkt(CONTEXT_CONTROL, &[0x8000_0000, 0x8000_0000]);
        for (reg, values) in table {
            self.0.push(pkt3(SET_CONTEXT_REG, values.len() as u32));
            self.0.push(reg - CONTEXT_REG_START);
            self.0.extend_from_slice(values);
        }
        if let Some((reg, v)) = tile_steering {
            self.pkt(SET_CONTEXT_REG, &[reg - CONTEXT_REG_START, v]);
        }
        self.pkt(PREAMBLE_CNTL, &[3 << 28]);
        self.pkt(CLEAR_STATE, &[0]);
    }

    /// Where the constant engine's partition ends.
    pub fn ce_partition(&mut self) {
        self.pkt(SET_BASE, &[3, 0x8000, 0x8000]);
    }

    /// Writes a register of the UCONFIG space (absolute dword).
    pub fn set_uconfig(&mut self, reg: u32, v: u32) {
        self.pkt(SET_UCONFIG_REG, &[reg - UCONFIG_REG_START, v]);
    }

    /// GC 9: tells the command processor too that indices have 16 bits.
    /// `reg`: `VGT_INDEX_TYPE`.
    pub fn index_type(&mut self, reg: u32) {
        self.pkt(SET_UCONFIG_REG, &[2 << 28 | (reg - UCONFIG_REG_START), 0]);
    }

    /// Writes any register, from the prefetch parser.
    pub fn write_reg(&mut self, reg: u32, v: u32) {
        self.pkt(WRITE_DATA, &[1 << 30 | 1 << 20, reg, 0, v]);
    }

    /// Writes `v` to a register and waits for `mask` in another.
    fn write_wait_reg(&mut self, write: u32, wait: u32, v: u32, mask: u32) {
        self.pkt(WAIT_REG_MEM, &[1 << 8 | 1 << 6 | 3, write, wait, v, mask, 0x20]);
    }

    /// The prefetch parser waits for the dword at `mc` to be `v`.
    pub fn wait_mem(&mut self, mc: u64, v: u32) {
        self.pkt(WAIT_REG_MEM, &[1 << 8 | 1 << 4 | 3, lo(mc), hi(mc), v, u32::MAX, 4]);
    }

    /// Gives a VMID its page directory and drops its translations.
    pub fn vm_flush(&mut self, hub: &HubRegs, vmid: u32, pd: u64) {
        self.write_reg(hub.ctx0_base_lo + 2 * vmid, lo(pd));
        self.write_reg(hub.ctx0_base_lo + 2 * vmid + 1, hi(pd));
        self.write_wait_reg(hub.inv_req, hub.inv_ack, invalidate_req(vmid, hub.ninth), 1 << vmid);
        self.pkt(PFP_SYNC_ME, &[0]);
    }

    /// Drops the shader caches before a job reads what others wrote.
    pub fn mem_sync(&mut self, chip: Chip) {
        if chip.ninth() {
            // The shaders' instructions and constants, their L1, and the L2,
            // written back as well.
            let what = 1 << 29 | 1 << 27 | 1 << 23 | 1 << 22 | 1 << 18;
            return self.pkt(ACQUIRE_MEM, &[what, 0xffff_ffff, 0xff_ffff, 0, 0, 0xa]);
        }
        let gcr = 1 << 14 | 1 << 15 | 1 << 5 | 1 << 4 | 1 << 9 | 1 << 8 | 1 << 7 | 1;
        self.pkt(ACQUIRE_MEM, &[0, 0xffff_ffff, 0xff_ffff, 0, 0, 0xa, gcr]);
    }

    /// Starts a job: `switch` when it comes from another context.
    pub fn context_control(&mut self, switch: bool, preamble: bool) {
        let mut v = 0x8000_0000u32;
        if switch {
            v |= 0x8001 | 0x0100_0000 | 0x1_0002;
        }
        if preamble {
            v |= 0x1000_0000;
        }
        self.pkt(CONTEXT_CONTROL, &[v, 0]);
    }

    pub fn frame(&mut self, start: bool) {
        self.pkt(FRAME_CONTROL, &[if start { 0 } else { 1 << 28 }]);
    }

    pub fn ib(&mut self, ib: &Ib, vmid: u32) {
        let op = if ib.ce { INDIRECT_BUFFER_CNST } else { INDIRECT_BUFFER };
        self.pkt(op, &[lo(ib.va) & !3, hi(ib.va), (ib.dwords & 0xf_ffff) | vmid << 24]);
    }

    /// Flushes the caches and writes `v` (`wide`: 64 bits) once everything
    /// before it is done. GC 11 also drops the shader caches here.
    pub fn fence(&mut self, addr: u64, v: u64, wide: bool, chip: Chip) {
        let caches = match chip {
            // The L1, and the L2 with what it knows of compression, written back.
            _ if chip.ninth() => 1 << 21 | 1 << 17 | 1 << 16 | 1 << 15,
            _ if chip.third() => 1 << 20 | 1 << 16 | 1 << 15 | 1 << 14 | 1 << 22 | 1 << 21 | 1 << 13 | 1 << 12 | 3 << 25,
            _ => 1 << 22 | 1 << 21 | 1 << 13 | 1 << 12 | 3 << 25,
        };
        let what = caches | 0x14 | 5 << 8;
        let sel = if wide { 2 } else { 1 } << 29;
        self.pkt(RELEASE_MEM, &[what, sel, lo(addr), hi(addr), lo(v), hi(v), 0]);
    }

    pub fn switch_buffer(&mut self) {
        self.pkt(SWITCH_BUFFER, &[0]);
    }

    /// Fills up to the fetch block, the packets starting at block boundary.
    pub fn pad(&mut self) {
        self.0.resize(self.0.len().next_multiple_of(RING_ALIGN), PAD);
    }
}

/// The hub registers a flush in the ring touches (absolute dwords).
#[derive(Clone, Copy, Debug)]
pub struct HubRegs {
    /// `GCVM_CONTEXT0_PAGE_TABLE_BASE_ADDR_LO32`; each context is 2 further.
    pub ctx0_base_lo: u32,
    pub inv_req: u32,
    pub inv_ack: u32,
    pub ninth: bool,
}

/// An invalidation of every cached translation of a VMID.
pub fn invalidate_req(vmid: u32, ninth: bool) -> u32 {
    use gc103::f::*;
    let what = GCVM_INVALIDATE_ENG0_REQ_INVALIDATE_L2_PTES
        | GCVM_INVALIDATE_ENG0_REQ_INVALIDATE_L2_PDE0
        | GCVM_INVALIDATE_ENG0_REQ_INVALIDATE_L2_PDE1
        | GCVM_INVALIDATE_ENG0_REQ_INVALIDATE_L2_PDE2
        | GCVM_INVALIDATE_ENG0_REQ_INVALIDATE_L1_PTES;
    // One bit lower in GC 9.
    1 << vmid | what >> ninth as u32
}

/// The control value of contexts 1 to 15: four levels, 2 MiB per last
/// directory entry, faults go to the default page.
pub fn context_cntl(old: u32) -> u32 {
    use gc103::f::*;
    let mut v = field(old, GCVM_CONTEXT0_CNTL_ENABLE_CONTEXT, 1);
    v = field(v, GCVM_CONTEXT0_CNTL_PAGE_TABLE_DEPTH, 3);
    v = field(v, GCVM_CONTEXT1_CNTL_PAGE_TABLE_BLOCK_SIZE, 0);
    v = field(v, GCVM_CONTEXT0_CNTL_RETRY_PERMISSION_OR_INVALID_PAGE_FAULT, 0);
    v | GCVM_CONTEXT1_CNTL_RANGE_PROTECTION_FAULT_ENABLE_DEFAULT
        | GCVM_CONTEXT1_CNTL_DUMMY_PAGE_PROTECTION_FAULT_ENABLE_DEFAULT
        | GCVM_CONTEXT1_CNTL_PDE0_PROTECTION_FAULT_ENABLE_DEFAULT
        | GCVM_CONTEXT1_CNTL_VALID_PROTECTION_FAULT_ENABLE_DEFAULT
        | GCVM_CONTEXT1_CNTL_READ_PROTECTION_FAULT_ENABLE_DEFAULT
        | GCVM_CONTEXT1_CNTL_WRITE_PROTECTION_FAULT_ENABLE_DEFAULT
        | GCVM_CONTEXT1_CNTL_EXECUTE_PROTECTION_FAULT_ENABLE_DEFAULT
}

/// SDMA: fills `bytes` (a multiple of 4) at `addr` with zeros.
pub fn sdma_zero(addr: u64, bytes: u32) -> [u32; 5] {
    [0xb, lo(addr), hi(addr), 0, bytes - 1]
}

/// The most [`sdma_zero`] is given at once (what AMD's own library uses).
pub const SDMA_FILL_MAX: u64 = 1 << 22;

// ----------------------------------------------------------------------------
// Page tables

pub const PAGE: u64 = 4096;
/// GPU addresses have 48 bits.
pub const VA_END: u64 = 1 << 48;

const VALID: u64 = 1;
const SYSTEM: u64 = 1 << 1;
const SNOOPED: u64 = 1 << 2;
const EXECUTABLE: u64 = 1 << 4;
const READABLE: u64 = 1 << 5;
const WRITEABLE: u64 = 1 << 6;
const PRT: u64 = 1 << 51;
const LOG: u64 = 1 << 55;
const NOALLOC: u64 = 1 << 58;

/// `AMDGPU_VM_PAGE_*` and `AMDGPU_VM_MTYPE_*` of the DRM interface.
pub mod va {
    pub const READ: u32 = 1 << 1;
    pub const WRITE: u32 = 1 << 2;
    pub const EXEC: u32 = 1 << 3;
    pub const PRT: u32 = 1 << 4;
    pub const MTYPE: u32 = 0xf << 5;
    pub const MTYPE_WC: u32 = 2 << 5;
    pub const MTYPE_CC: u32 = 3 << 5;
    pub const MTYPE_UC: u32 = 4 << 5;
    pub const NOALLOC: u32 = 1 << 9;
}

/// The bits of a page table entry for the interface's mapping flags; those of
/// GC 9 (`ninth`) have the memory type elsewhere and no way around the last cache.
pub fn pte_bits(flags: u32, ninth: bool) -> u64 {
    let mut p = 0;
    for (f, b) in [(va::READ, READABLE), (va::WRITE, WRITEABLE), (va::EXEC, EXECUTABLE), (va::NOALLOC, NOALLOC)] {
        if flags & f != 0 {
            p |= b;
        }
    }
    let mtype: u64 = match flags & va::MTYPE {
        va::MTYPE_WC => 1,
        va::MTYPE_CC => 2,
        va::MTYPE_UC => 3,
        _ => 0,
    };
    if ninth {
        p & !NOALLOC | mtype << 57
    } else {
        p | mtype << 48
    }
}

/// What a range of addresses maps to.
pub enum Target<'a> {
    /// Physical pages of the computer's memory.
    System(&'a [u64]),
    /// Video memory, as the hub addresses it.
    Video(u64),
    /// Reads give zeros and writes are lost (sparse resources).
    Sparse,
    Nothing,
}

/// Video memory for the tables.
pub trait Tables {
    /// A zeroed page, as the hub addresses it.
    fn alloc(&mut self) -> Option<u64>;
    fn free(&mut self, page: u64);
    /// Writes consecutive entries of a table.
    fn write(&mut self, page: u64, index: usize, entries: &[u64]);
}

/// One address space: a four-level table of 512 entries a level.
pub struct Space {
    pub root: u64,
    /// Tables below the root: (level 2 to 0, address >> its reach) → page.
    tables: BTreeMap<(u8, u64), u64>,
    ninth: bool,
}

/// Address bits below an entry of the tables of `level` (0: the last).
fn shift(level: u8) -> u32 {
    12 + 9 * level as u32
}

impl Space {
    pub fn new(m: &mut dyn Tables, ninth: bool) -> Option<Space> {
        Some(Space { root: m.alloc()?, tables: BTreeMap::new(), ninth })
    }

    /// The last-level table for `va`, made if `make`.
    fn leaf(&mut self, m: &mut dyn Tables, va: u64, make: bool) -> Result<Option<u64>, NoMemory> {
        let mut page = self.root;
        for level in (0..3u8).rev() {
            let up = shift(level + 1);
            let key = (level, va >> up);
            page = match self.tables.get(&key) {
                Some(p) => *p,
                None if !make => return Ok(None),
                None => {
                    let p = m.alloc().ok_or(NoMemory)?;
                    m.write(page, (va >> up & 511) as usize, &[p | VALID]);
                    self.tables.insert(key, p);
                    p
                }
            };
        }
        Ok(Some(page))
    }

    /// Points `count` pages from `va` at `to`. On failure part of the range
    /// may be mapped; the caller unmaps it.
    pub fn map(&mut self, m: &mut dyn Tables, va: u64, count: u64, to: &Target<'_>, flags: u32) -> Result<(), NoMemory> {
        let make = !matches!(to, Target::Nothing);
        let base = pte_bits(flags, self.ninth);
        let mut buf = [0u64; 512];
        let mut i = 0;
        while i < count {
            let at = va + i * PAGE;
            let first = (at / PAGE & 511) as usize;
            let n = (512 - first as u64).min(count - i) as usize;
            if let Some(leaf) = self.leaf(m, at, make)? {
                for (k, e) in buf[..n].iter_mut().enumerate() {
                    let j = i + k as u64;
                    *e = match to {
                        Target::System(p) => p[j as usize] | base | VALID | SYSTEM | SNOOPED,
                        Target::Video(a) => (a + j * PAGE) | base | VALID,
                        Target::Sparse => base | PRT | SNOOPED | LOG | SYSTEM,
                        Target::Nothing => 0,
                    };
                }
                if make {
                    fragments(at / PAGE, &mut buf[..n]);
                }
                m.write(leaf, first, &buf[..n]);
            }
            i += n as u64;
        }
        Ok(())
    }

    /// Gives every table back.
    pub fn destroy(self, m: &mut dyn Tables) {
        for p in self.tables.into_values() {
            m.free(p);
        }
        m.free(self.root);
    }
}

/// The tables did not fit in video memory.
#[derive(Debug, PartialEq, Eq)]
pub struct NoMemory;

/// Marks the aligned blocks of contiguous pages, so that the GPU caches one
/// translation for each block. `vpn` is the page number of the first entry.
fn fragments(vpn: u64, e: &mut [u64]) {
    let mut i = 0;
    while i < e.len() {
        let mut run = 1;
        while i + run < e.len() && e[i + run] == e[i] + run as u64 * PAGE {
            run += 1;
        }
        let end = i + run;
        while i < end {
            let ppn = (e[i] & 0xffff_ffff_f000) >> 12;
            let f = (vpn + i as u64).trailing_zeros().min(ppn.trailing_zeros()).min((end - i).ilog2()).min(9);
            for x in &mut e[i..i + (1 << f)] {
                *x |= (f as u64) << 7;
            }
            i += 1 << f;
        }
    }
}

// ----------------------------------------------------------------------------
// Video memory

/// A first-fit allocator of ranges, in pages.
pub struct Ranges {
    free: BTreeMap<u64, u64>,
}

impl Ranges {
    pub fn new() -> Ranges {
        Ranges { free: BTreeMap::new() }
    }

    /// Gives `[at, at + n)` to the allocator, joining its neighbours.
    pub fn free(&mut self, at: u64, n: u64) {
        let (mut at, mut n) = (at, n);
        let before = self.free.range(..at).next_back().map(|(&p, &len)| (p, len));
        if let Some((p, len)) = before.filter(|(p, len)| p + len == at) {
            self.free.remove(&p);
            at = p;
            n += len;
        }
        if let Some(len) = self.free.remove(&(at + n)) {
            n += len;
        }
        self.free.insert(at, n);
    }

    /// `n` pages at a multiple of `align`, ending at or below `end`; from the
    /// top of memory when `high`.
    pub fn alloc(&mut self, n: u64, align: u64, end: u64, high: bool) -> Option<u64> {
        let fit = |(&p, &len): (&u64, &u64)| {
            let stop = (p + len).min(end);
            let at = if high { stop.checked_sub(n)? / align * align } else { p.next_multiple_of(align) };
            (at >= p && at + n <= stop).then_some((p, len, at))
        };
        let (p, len, at) =
            if high { self.free.iter().rev().find_map(fit) } else { self.free.iter().find_map(fit) }?;
        self.free.remove(&p);
        if at > p {
            self.free.insert(p, at - p);
        }
        if at + n < p + len {
            self.free.insert(at + n, p + len - at - n);
        }
        Some(at)
    }

    pub fn available(&self) -> u64 {
        self.free.values().sum()
    }
}

impl Default for Ranges {
    fn default() -> Ranges {
        Ranges::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn fields_and_golden() {
        assert_eq!(field(0xffff, 0xf0, 3), 0xff3f);
        assert_eq!(get(0x1230, 0xff0), 0x23);
        assert_eq!(golden_value(0x1234, u32::MAX, 5), 5);
        assert_eq!(golden_value(0x1234, 0xff, 0x155), 0x1255);
        assert_eq!(golden(Chip::SiennaCichlid).len(), 43);
        assert_eq!(cus_of_wgps(0b101), 0b11_0011);
        // One value a register, and all in the segments GC has.
        for c in [Chip::SiennaCichlid, Chip::NavyFlounder, Chip::DimgreyCavefish, Chip::BeigeGoby] {
            for ((seg, off), _, _) in golden(c) {
                assert!(*seg < 2 && *off < 0x1_0000);
            }
        }
    }

    #[test]
    fn first_generation() {
        use gc101::place;
        assert_eq!([Chip::Navi10, Chip::Navi12, Chip::Navi14].map(|c| golden(c).len()), [40, 42, 38]);
        assert_eq!(golden_sdma(Chip::Navi10).map(|t| t.len()), [24, 0]);
        assert_eq!(golden_sdma(Chip::Navi12).map(|t| t.len()), [24, 4]);
        assert_eq!(golden_sdma(Chip::SiennaCichlid).map(|t| t.len()), [0, 0]);
        // The memory hub is elsewhere, but for what surrounds it.
        assert_eq!([0x15bb, 0x15bc, 0x15db, 0x15dc, 0x15e1, 0x15e2, 0x1703, 0x1704].map(|o| place((0, o)).1),
            [0x15bb, 0x15e0, 0x15ff, 0x1601, 0x1606, 0x1606, 0x1727, 0x1704]);
        assert_eq!(place(gc103::r::VGT_TF_MEMORY_BASE), (0, 0x100e));
        assert_eq!(place((1, 0x5007)), (1, 0x500b));
        assert_eq!(place((1, 0x15dc)), (1, 0x15dc));

        // Navi 10, with 16 render backends; Navi 14, with 8.
        let gc = |se, sc_per_se| GcInfo { se, sa_per_se: 2, sc_per_se, packer_per_sc: 2, ..Default::default() };
        assert_eq!(tile_steering(&gc(2, 2), 16), 2 << 12 | 0 << 16 | 1 << 20);
        assert_eq!(tile_steering(&gc(1, 2), 2), 1 << 12 | 1 << 16 | 1 << 20);
        assert_eq!(tile_steering(&gc(1, 4), 4), 2 << 12 | 1 << 16 | 1 << 20);

        // Five pairs of units, all there; then without the second and the last.
        assert_eq!(harvest(0x3ff, 10, (0xfff0_1234, 0xffff_1234)), (0xfff0_0000, 0xffff_0000 & !bits(15)));
        assert_eq!(harvest(0b00_1101_0011, 10, (0, 0)), (0x300 | 0xc | 0xc_0000 & 0 | 3 << 12 | 3 << 18, 0x300 | 0xc | 1 << 11 | 1 << 14));
    }

    #[test]
    fn third_generation() {
        // RX 7900: six engines of two arrays, two backends each.
        let gc = GcInfo { se: 6, sa_per_se: 2, rb_per_se: 4, ..Default::default() };
        assert_eq!(backends(&gc, 0, 0), 0xff_ffff);
        assert_eq!(backends(&gc, 0, 1 << 11 | 1), 0x3f_fffc);
        assert_eq!(backends(&gc, 0xf0_0000, 0), 0x0f_ffff);
        // Its clear state is its own.
        let words = |chip| {
            let mut p = Pm4::new();
            p.clear_state(chip, None);
            p.0
        };
        assert_ne!(words(Chip::Navi31), words(Chip::SiennaCichlid));
        assert_eq!(words(Chip::Phoenix), words(Chip::Navi31));
        assert_eq!(golden(Chip::Navi32), golden(Chip::Navi31));
        assert_ne!(golden(Chip::Phoenix), golden(Chip::Navi31));
        assert_eq!(golden(Chip::Strix), golden(Chip::Navi31));
    }

    #[test]
    fn gc_table() {
        let mut b = std::vec![0u8; 256];
        b[4] = 1;
        b[20..22].copy_from_slice(&64u16.to_le_bytes());
        b[68] = 1;
        for (i, v) in [2u32, 5, 0, 8, 8, 1024, 32, 32, 512, 1024, 0, 32, 16, 32, 64, 4, 2, 4, 4].iter().enumerate() {
            b[76 + i * 4..80 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        let g = gc_info(&b).unwrap();
        assert_eq!((g.se, g.sa_per_se, g.cu_per_sa, g.rb_per_se, g.packer_per_sc), (2, 2, 10, 8, 4));
        assert_eq!(g.sc_per_se, 4);
        b[76] = 9;
        assert!(gc_info(&b).is_none());
        assert!(gc_info(&b[..40]).is_none());
    }

    /// Walks a stream and checks that every packet ends where the next starts.
    fn ops(p: &[u32]) -> Vec<u32> {
        let (mut i, mut v) = (0, Vec::new());
        while i < p.len() {
            assert_eq!(p[i] >> 30, 3, "dword {i}");
            if p[i] == PAD {
                i += 1;
                continue;
            }
            v.push(p[i] >> 8 & 0xff);
            i += 2 + (p[i] >> 16 & 0x3fff) as usize;
        }
        assert_eq!(i, p.len());
        v
    }

    #[test]
    fn packets() {
        let mut p = Pm4::new();
        p.clear_state(Chip::SiennaCichlid, Some((0xa0d7, 0)));
        p.ce_partition();
        let v = ops(&p.0);
        assert_eq!(v.len(), 2 + 8 + 1 + 2 + 1);
        assert_eq!(&p.0[..5], &[0xc000_4a00, 2 << 28, 0xc001_2800, 0x8000_0000, 0x8000_0000]);
        assert_eq!(&p.0[5..7], &[0xc000_6900 | 215 << 16, 0]);

        let hub = HubRegs { ctx0_base_lo: 100, inv_req: 200, inv_ack: 300, ninth: false };
        let mut p = Pm4::new();
        p.wait_mem(0x1_0000_0010, 7);
        p.vm_flush(&hub, 3, 0x2_0000_1001);
        p.mem_sync(Chip::Navi10);
        p.context_control(true, false);
        p.frame(true);
        p.ib(&Ib { va: 0x8000_1000_0000, dwords: 16, ce: false, preamble: false }, 3);
        p.frame(false);
        let mut third = Pm4::new();
        third.fence(0x1_0000_0010, 8, false, Chip::Navi31);
        assert_eq!(third.0[1], 0x0671_f514 | 1 << 13 | 1 << 12);
        p.fence(0x1_0000_0010, 8, false, Chip::Navi10);
        p.switch_buffer();
        p.pad();
        assert_eq!(p.0.len(), RING_ALIGN);
        assert_eq!(ops(&p.0), [0x3c, 0x37, 0x37, 0x3c, 0x42, 0x58, 0x28, 0x90, 0x3f, 0x90, 0x49, 0x8b]);
        let ib = p.0.iter().position(|d| *d == pkt3(INDIRECT_BUFFER, 2)).unwrap();
        assert_eq!(&p.0[ib + 1..ib + 4], &[0x1000_0000, 0x8000, 16 | 3 << 24]);
        assert_eq!(p.0[8], 1 << 30 | 1 << 20);
        assert_eq!(p.0[9], 106);
    }

    #[derive(Default)]
    struct Memory {
        pages: HashMap<u64, [u64; 512]>,
        next: u64,
        limit: usize,
    }

    impl Tables for Memory {
        fn alloc(&mut self) -> Option<u64> {
            if self.pages.len() >= self.limit {
                return None;
            }
            self.next += PAGE;
            self.pages.insert(self.next, [0; 512]);
            Some(self.next)
        }
        fn free(&mut self, page: u64) {
            assert!(self.pages.remove(&page).is_some());
        }
        fn write(&mut self, page: u64, index: usize, entries: &[u64]) {
            self.pages.get_mut(&page).unwrap()[index..index + entries.len()].copy_from_slice(entries);
        }
    }

    impl Memory {
        /// Walks the tables as the hub does.
        fn entry(&self, root: u64, va: u64) -> u64 {
            let mut t = root;
            for level in (1..4).rev() {
                let e = self.pages[&t][(va >> shift(level) & 511) as usize];
                if e & VALID == 0 {
                    return 0;
                }
                t = e & 0xffff_ffff_f000;
            }
            self.pages[&t][(va >> 12 & 511) as usize]
        }
    }

    const NINTH: [Chip; 8] =
        [Chip::Vega10, Chip::Vega12, Chip::Vega20, Chip::Raven, Chip::Raven2, Chip::Picasso, Chip::Renoir, Chip::Cezanne];

    #[test]
    fn ninth_generation() {
        // The settings, in order and for the right chip.
        assert!(NINTH.iter().all(|c| golden(*c).is_empty() && !golden9(*c)[0].is_empty() && !golden_sdma(*c)[0].is_empty()));
        let copy = |c| golden_sdma(c)[1].iter().find(|g| g.0 == (0, 0x1e)).map(|g| g.2);
        assert_ne!(copy(Chip::Raven), copy(Chip::Raven2));
        assert_eq!(copy(Chip::Vega10), Some(0x0010_4002));
        assert!(golden9(Chip::Navi10).iter().all(|t| t.is_empty()));
        let last = |c| {
            golden9(c)
                .concat()
                .iter()
                .rev()
                .find(|g| g.0 == gc103::r::GB_ADDR_CONFIG || g.0 == gc090::place(gc103::r::GB_ADDR_CONFIG))
                .map(|g| g.2)
        };
        assert_eq!(
            NINTH.map(last),
            [0x2a114042, 0x24104041, 0x22014042, 0x24000042, 0x26013041, 0x24000042, 0x24000042, 0x24000042].map(Some)
        );
        assert_eq!(addr_config9(Chip::Vega20, 0x0418_8800), 0x2201_4042 | 0x0418_8800);
        assert_eq!(addr_config9(Chip::Cezanne, 0xffff_ffff), 0x2e19_8842);
        assert_eq!(addr_config9(Chip::Raven2, 0xffff_ffff), 0x2601_3041);

        // The packets.
        let mut p = Pm4::new();
        p.clear_state(Chip::Vega10, None);
        p.index_type(0xc243);
        let n = p.0.len();
        assert_eq!(p.0[n - 3..], [0xc001_7900, 2 << 28 | 0x243, 0]);
        assert_eq!(ops(&p.0).iter().filter(|o| **o == 0x69).count(), gc090::CLEAR_STATE.len());
        // The first section is as long as GC 9's.
        let (reg, values) = gc090::CLEAR_STATE[0];
        assert_eq!(p.0[5..7], [0xc000_6900 | (values.len() as u32) << 16, reg - 0xa000]);
        assert_eq!(p.0[7..7 + values.len()], *values);
        let mut p = Pm4::new();
        p.mem_sync(Chip::Raven);
        assert_eq!(p.0, [0xc005_5800, 0x28c4_0000, 0xffff_ffff, 0xff_ffff, 0, 0, 0xa]);
        let mut p = Pm4::new();
        p.fence(0x1_0000_0010, 8, false, Chip::Renoir);
        assert_eq!(p.0[1], 0x0023_8514);
        assert_eq!(p.0.len(), 8);

        // The hub: every level and the L1 one bit lower, the VMID in place.
        let old = invalidate_req(0, false) & !1;
        assert_eq!(invalidate_req(3, true), 1 << 3 | old >> 1);
        assert_eq!(invalidate_req(3, true) & 0xffff, 1 << 3);
        let hub = HubRegs { ctx0_base_lo: 100, inv_req: 200, inv_ack: 300, ninth: true };
        let mut p = Pm4::new();
        p.vm_flush(&hub, 3, 0x2_0000_1001);
        assert!(p.0.contains(&invalidate_req(3, true)));

        // The entries: the memory type is elsewhere, and one flag means less.
        let all = va::READ | va::WRITE | va::EXEC;
        for flags in [all, all | va::NOALLOC] {
            assert_eq!(pte_bits(flags, true) & (0x1ff << 48 | 1 << 58), 0);
        }
        assert_eq!(pte_bits(all | va::MTYPE_UC, true) >> 57, 3);
        assert_eq!(pte_bits(all | va::MTYPE_UC, false) >> 48 & 7, 3);
        assert_eq!(pte_bits(all, true) & 0xfff, pte_bits(all, false) & 0xfff);
    }

    /// Without a discovery table: the file, or the video BIOS.
    #[test]
    fn sizes_of_the_ninth() {
        let words = |w: &[u32]| w.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
        let raven = [1, 11, 1, 2, 4, 256, 32, 32, 1792, 1024, 1, 64, 10, 32, 64];
        let g = gpu_info(&words(&raven)).unwrap();
        assert_eq!((g.se, g.cu_per_sa, g.sa_per_se, g.rb_per_se, g.gl2c), (1, 11, 1, 2, 4));
        assert_eq!((g.gs_prim_depth, g.param_cache_depth, g.double_offchip_lds, g.waves_per_simd), (1792, 1024, 1, 10));
        assert!(gpu_info(&words(&raven[..14])).is_none());
        for (i, v) in [(0, 0), (0, 5), (1, 17), (2, 3), (3, 0), (11, 32)] {
            let mut bad = raven;
            bad[i] = v;
            assert!(gpu_info(&words(&bad)).is_none(), "{i}");
        }
        let mut bad = raven;
        (bad[2], bad[3]) = (2, 1);
        assert!(gpu_info(&words(&bad)).is_none());
        // The same in a discovery table.
        let mut b = std::vec![0u8; 64 + 12];
        b[4] = 1;
        b[20..22].copy_from_slice(&64u16.to_le_bytes());
        b[68] = 2;
        b.extend(words(&raven));
        assert_eq!(gc_info(&b).map(|g| (g.cu_per_sa, g.lds_size)), Some((11, 64)));

        let bios = |smu: u8, khz10: u32, gfx: (u8, u8)| {
            let mut b = std::vec![0u8; 0x400];
            b[..2].copy_from_slice(&[0x55, 0xaa]);
            b[0x48] = 0x50;
            b[0x54..0x58].copy_from_slice(b"ATOM");
            b[0x70..0x72].copy_from_slice(&0x100u16.to_le_bytes());
            b[0x104 + 16..0x104 + 18].copy_from_slice(&0x200u16.to_le_bytes());
            b[0x104 + 28..0x104 + 30].copy_from_slice(&0x300u16.to_le_bytes());
            b[0x202] = smu;
            b[0x210..0x214].copy_from_slice(&khz10.to_le_bytes());
            (b[0x302], b[0x303]) = gfx;
            for (i, v) in [(6, 4), (8, 16), (9, 1), (10, 4), (11, 16), (54, 64), (56, 10), (58, 128), (60, 32), (61, 32), (62, 1), (63, 32)]
            {
                b[0x300 + i] = v;
            }
            for (i, v) in [(48, 256u16), (50, 1792), (52, 2048)] {
                b[0x300 + i..0x302 + i].copy_from_slice(&v.to_le_bytes());
            }
            Atom::new(b).unwrap()
        };
        let g = gfx_info(&bios(3, 0, (2, 4))).unwrap();
        assert_eq!((g.se, g.cu_per_sa, g.sa_per_se, g.rb_per_se, g.gl2c, g.gprs), (4, 16, 1, 4, 16, 256));
        assert_eq!((g.gs_prim_depth, g.param_cache_depth, g.wave_size, g.waves_per_simd, g.lds_size), (1792, 2048, 64, 10, 128));
        assert_eq!((g.gs_threads, g.gs_table_depth, g.double_offchip_lds, g.scratch_slots), (32, 32, 1, 32));
        assert!(gfx_info(&bios(3, 0, (2, 7))).is_none());
        assert_eq!(reference_clock(&bios(3, 2700, (2, 4)), false), Some(27_000));
        assert_eq!(reference_clock(&bios(4, 10_000, (2, 4)), true), Some(25_000));
        for (smu, v) in [(2, 2700), (3, 0), (3, u32::MAX)] {
            assert_eq!(reference_clock(&bios(smu, v, (2, 4)), false), None);
        }
    }

    #[test]
    fn page_tables() {
        let mut m = Memory { limit: 64, ..Default::default() };
        let mut s = Space::new(&mut m, false).unwrap();
        let rw = va::READ | va::WRITE;
        // Across a 2 MiB boundary, high in the address space.
        let va = 0x8000_001f_e000;
        s.map(&mut m, va, 4, &Target::System(&[0x5000, 0x6000, 0x9000, 0x20_3000]), rw).unwrap();
        assert_eq!(m.entry(s.root, va), 0x5000 | READABLE | WRITEABLE | VALID | SYSTEM | SNOOPED);
        assert_eq!(m.entry(s.root, va + 0x3000) & !0xfff, 0x20_3000);
        assert_eq!(m.entry(s.root, va + 0x4000), 0);
        assert_eq!(m.pages.len(), 1 + 1 + 1 + 2);
        // Video memory in 64 KiB blocks becomes 64 KiB fragments.
        s.map(&mut m, 0x1_0000, 48, &Target::Video(0x40_0000), rw | va::EXEC).unwrap();
        let e = m.entry(s.root, 0x1_0000);
        assert_eq!((e >> 7 & 31, e & SYSTEM, e & EXECUTABLE), (4, 0, EXECUTABLE));
        assert_eq!(m.entry(s.root, 0x3_f000), 0x42_f000 | (e & 0xfff & !(31 << 7)) | 4 << 7);
        // Taking it away leaves nothing behind.
        s.map(&mut m, 0x1_0000, 48, &Target::Nothing, 0).unwrap();
        assert_eq!(m.entry(s.root, 0x2_0000), 0);
        s.map(&mut m, 1 << 40, 1, &Target::Sparse, va::READ).unwrap();
        assert_eq!(m.entry(s.root, 1 << 40) & (VALID | PRT), PRT);
        let before = m.pages.len();
        s.map(&mut m, 1 << 45, 1, &Target::Nothing, 0).unwrap();
        assert_eq!(m.pages.len(), before);
        m.limit = before;
        assert_eq!(s.map(&mut m, 1 << 45, 1, &Target::Sparse, 0), Err(NoMemory));
        s.destroy(&mut m);
        assert!(m.pages.is_empty());
    }

    #[test]
    fn ranges() {
        let mut r = Ranges::new();
        r.free(16, 1000);
        assert_eq!(r.alloc(10, 1, u64::MAX, false), Some(16));
        assert_eq!(r.alloc(64, 64, u64::MAX, false), Some(64));
        assert_eq!(r.alloc(100, 64, u64::MAX, true), Some(896));
        assert_eq!(r.alloc(100, 1, 128, false), None);
        assert_eq!(r.alloc(100, 1, 300, true), Some(200));
        assert_eq!(r.available(), 1000 - 10 - 64 - 100 - 100);
        r.free(16, 10);
        r.free(200, 100);
        r.free(64, 64);
        r.free(896, 100);
        assert_eq!(r.available(), 1000);
        assert_eq!(r.alloc(1000, 16, u64::MAX, false), Some(16));
        assert_eq!(r.alloc(1, 1, u64::MAX, false), None);
    }
}
