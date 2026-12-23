//! The PCIe transport: the card's registers (CSR) and its peripheral
//! registers (PRPH), power and reset, the receive ring, the command queue
//! and the data queues, the firmware's sections in memory, the context
//! information that starts the card's CPUs, and the interrupt causes.
//!
//! The bring-up runs by polling: the interrupt is attached only once the
//! firmware runs (see `radio`). Every host command gets a response, and
//! `send_cmd` waits for it by reading the receive ring itself; the other
//! packets it meets wait in `pending` for the worker.
//!
//! Registers and sequences come from the Linux iwlwifi driver (iwl-csr.h,
//! iwl-prph.h, iwl-fh.h, pcie/trans.c, pcie/trans-gen2.c, pcie/rx.c,
//! pcie/tx-gen2.c, pcie/ctxt-info*.c), Copyright(C) 2003-2024 Intel
//! Corporation, licensed "GPL-2.0 OR BSD-3-Clause" and used here under
//! BSD-3-Clause; written again in Rust, no code copied.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use iwl_fw::{ctxt, rx, tx, Family, Old, TransCfg, Ucode};
use justdrv::{Dma, Mmio};

// CSR registers.
pub(crate) const HW_IF_CONFIG: usize = 0x000;
// The 7000 family's APMG block and oscillator (iwl-prph.h).
const APMG_CLK_EN: u32 = 0x3004;
const APMG_CLK_DMA_RQT: u32 = 0x200;
pub(crate) const APMG_PS_CTRL: u32 = 0x300C;
pub(crate) const APMG_PCIDEV_STT: u32 = 0x3010;
pub(crate) const APMG_L1_ACT_DIS: u32 = 0x800;
const APMG_RTC_INT_STT: u32 = 0x301C;
const APMG_RTC_RFKILL: u32 = 0x1000_0000;
const OSC_CLK: u32 = 0xA04068;
const OSC_CLK_FORCE_CONTROL: u32 = 0x8;
pub(crate) const INT_COALESCING: usize = 0x004;
pub(crate) const INT: usize = 0x008;
pub(crate) const INT_MASK: usize = 0x00C;
pub(crate) const FH_INT_STATUS: usize = 0x010;
pub(crate) const RESET: usize = 0x020;
pub(crate) const GP_CNTRL: usize = 0x024;
pub const HW_REV: usize = 0x028;
pub(crate) const FUNC_SCRATCH: usize = 0x02C;
pub(crate) const GIO_REG: usize = 0x03C;
pub(crate) const CTXT_INFO_BA: usize = 0x040;
pub(crate) const UCODE_DRV_GP1_CLR: usize = 0x05C;
pub(crate) const MBOX_SET: usize = 0x088;
pub const HW_RF_ID: usize = 0x09C;
pub(crate) const MAC_SHADOW_REG_CTRL: usize = 0x0A8;
pub(crate) const LTR_LONG_VAL_AD: usize = 0x0D4;
pub(crate) const LTR_LAST_MSG: usize = 0x0DC;
pub(crate) const GIO_CHICKEN_BITS: usize = 0x100;
pub(crate) const DBG_HPET_MEM: usize = 0x240;
pub(crate) const DBG_LINK_PWR_MGMT: usize = 0x250;
pub(crate) const MAC_ADDR_OTP: usize = 0x380;
pub(crate) const MAC_ADDR_STRAP: usize = 0x388;
// The AX210 boot (context information gen3).
pub(crate) const CTXT_INFO_BOOT_CTRL: usize = 0x000;
pub(crate) const CTXT_INFO_ADDR: usize = 0x118;
pub(crate) const IML_DATA_ADDR: usize = 0x120;
pub(crate) const IML_SIZE_ADDR: usize = 0x128;
// Indirect access to the peripheral registers, the TX write pointers.
pub(crate) const PRPH_WADDR: usize = 0x444;
pub(crate) const PRPH_RADDR: usize = 0x448;
pub(crate) const PRPH_WDAT: usize = 0x44C;
pub(crate) const PRPH_RDAT: usize = 0x450;
pub(crate) const TARG_WRPTR: usize = 0x460;
/// The receive queue's write pointer through TARG_WRPTR (Bz).
pub(crate) const TARG_WRPTR_RX_Q0: u32 = 512 << 16;
// The receive queue 0's free-buffer write index.
pub(crate) const RFH_Q0_FRBDCB_WIDX_TRG: usize = 0x1C80;
// MSI-X.
pub(crate) const MSIX_FH_CAUSES: usize = 0x2800;
pub(crate) const MSIX_FH_MASK: usize = 0x2804;
pub(crate) const MSIX_HW_CAUSES: usize = 0x2808;
pub(crate) const MSIX_HW_MASK: usize = 0x280C;
pub(crate) const MSIX_AUTOMASK_ST: usize = 0x2810;
pub(crate) const MSIX_RX_IVAR: usize = 0x2880;
pub(crate) const MSIX_IVAR: usize = 0x2890;

// HW_IF_CONFIG
pub(crate) const HAP_WAKE_L1A: u32 = 1 << 19;
pub(crate) const NIC_READY: u32 = 1 << 22;
pub(crate) const PREPARE: u32 = 1 << 27;
// GP_CNTRL
pub(crate) const MAC_CLOCK_READY: u32 = 1 << 0;
pub(crate) const INIT_DONE: u32 = 1 << 2;
pub(crate) const MAC_ACCESS_REQ: u32 = 1 << 3;
pub(crate) const GOING_TO_SLEEP: u32 = 1 << 4;
// GP_CNTRL on the Bz family.
pub(crate) const BZ_MAC_INIT: u32 = 1 << 6;
pub(crate) const BZ_ROM_START: u32 = 1 << 7;
pub(crate) const BZ_MAC_STATUS: u32 = 1 << 20;
pub(crate) const BZ_MAC_ACCESS_REQ: u32 = 1 << 21;
pub(crate) const BZ_SW_RESET: u32 = 1 << 31;
const BZ_STOP_MASTER: u32 = 1 << 29;
const BZ_MASTER_DISABLED: u32 = 1 << 28;
const STOP_MASTER: u32 = 1 << 9;
const MASTER_DISABLED: u32 = 1 << 8;
pub(crate) const FUNC_SCRATCH_INIT: u32 = 0x0101_0101;
pub(crate) const HW_RF_KILL_SW: u32 = 1 << 27;
// Others
pub(crate) const SW_RESET: u32 = 1 << 7;
pub(crate) const L0S_DISABLED: u32 = 1 << 1;
pub(crate) const L1A_NO_L0S_RX: u32 = 1 << 23;
pub(crate) const DIS_L0S_EXIT_TIMER: u32 = 1 << 29;
pub(crate) const HPET_MEM_VAL: u32 = 0xFFFF_0000;
pub(crate) const RESET_LINK_PWR_MGMT_DISABLED: u32 = 1 << 31;
pub(crate) const OS_ALIVE: u32 = 1 << 5;
pub(crate) const SW_BIT_RFKILL: u32 = 1 << 1;
pub(crate) const CMD_BLOCKED: u32 = 1 << 2;
pub(crate) const AUTO_FUNC_BOOT_ENA: u32 = 1 << 1;
/// The boot latency (250 µs, snoop and no snoop) Linux gives discrete cards.
pub(crate) const LTR_VAL: u32 = 1 << 31 | 2 << 26 | 250 << 16 | 1 << 15 | 2 << 10 | 250;

// CSR_INT bits.
pub const INT_ALIVE: u32 = 1 << 0;
pub const INT_RF_KILL: u32 = 1 << 7;
pub const INT_SW_ERR: u32 = 1 << 25;
pub const INT_HW_ERR: u32 = 1 << 29;
pub(crate) const INT_FH_RX: u32 = 1 << 31;
pub(crate) const INT_INI_SET: u32 = INT_FH_RX | INT_HW_ERR | 1 << 27 | INT_SW_ERR | INT_RF_KILL | 1 << 3 | 1 << 1 | INT_ALIVE | 1 << 28;
// MSI-X causes: (bit, IVAR byte).
pub(crate) const MSIX_FH: [(u32, usize); 4] = [(16, 0), (17, 1), (19, 3), (21, 5)];
pub(crate) const MSIX_HW: [(u32, usize); 12] =
    [(0, 16), (1, 17), (2, 18), (3, 19), (6, 22), (7, 23), (8, 24), (25, 41), (26, 42), (27, 43), (29, 45), (30, 46)];
pub const HW_ALIVE: u32 = 1 << 0;
pub(crate) const HW_IML: u32 = 1 << 1;
pub const HW_TOP_FATAL: u32 = 1 << 3;
pub const HW_SW_ERR: u32 = 1 << 25;
/// The firmware's error cause moved on the Bz family.
pub const HW_SW_ERR_BZ: u32 = 1 << 5;
pub const HW_HW_ERR: u32 = 1 << 29;
/// Vector 0, not cleared by the read (the handler writes the causes back).
pub(crate) const IVAR_VECTOR0: u8 = 0x80;

// Peripheral registers.
pub(crate) const PREG_PRPH_WPROT_9000: u32 = 0xA04CE0;
pub(crate) const UREG_CHICK: u32 = 0xA05C00;
pub(crate) const CHICK_MSI_ENABLE: u32 = 1 << 24;
pub(crate) const CHICK_MSIX_ENABLE: u32 = 1 << 25;
pub(crate) const UREG_DOORBELL_TO_ISR6: u32 = 0xA05C04;
pub(crate) const DOORBELL_PNVM: u32 = 1 << 20;
pub(crate) const UREG_CPU_INIT_RUN: u32 = 0xA05C44;
pub(crate) const HPM_MAC_LTR_CSR: u32 = 0xA0348C;
pub(crate) const HPM_UMAC_LTR: u32 = 0xA03480;
pub(crate) const HPM_DEBUG: u32 = 0xA03440;
pub(crate) const PERSISTENCE: u32 = 1 << 12;
pub(crate) const PREG_PRPH_WPROT_22000: u32 = 0xA04D00;
pub(crate) const HPM_HIPM_GEN_CFG: u32 = 0xA03458;
pub(crate) const HIPM_PG_EN: u32 = 1 << 0;
pub(crate) const HIPM_SLP_EN: u32 = 1 << 1;
pub(crate) const HIPM_FORCE_ACTIVE: u32 = 1 << 10;

/// Receive descriptors and buffers (one buffer fewer than descriptors: a
/// full ring is never all given to the card).
pub(crate) const RX_COUNT: usize = 256;
/// Data queues' TFDs.
pub const DATA_QUEUE_SIZE: u32 = 128;
/// How long a host command may take.
pub(crate) const CMD_TIMEOUT_MS: u64 = 2000;

/// Why a step stopped: what it waited for, and a register's value then.
pub struct Fail(pub &'static str, pub u32);

/// The card's registers.
#[derive(Clone, Copy)]
pub struct Csr {
    r: Mmio,
    /// AX210 or later: the gen3 context information, UMAC registers moved.
    ax210: bool,
    /// Bz (BE200): other GP_CNTRL bits, ROM start, receive kick.
    bz: bool,
}

impl Csr {
    pub fn new(r: Mmio, family: Family) -> Csr {
        Csr { r, ax210: matches!(family, Family::Ax210 | Family::Bz), bz: family == Family::Bz }
    }
    pub fn r32(&self, off: usize) -> u32 {
        self.r.read32(off)
    }
    pub fn w32(&self, off: usize, v: u32) {
        self.r.write32(off, v)
    }
    pub(crate) fn w8(&self, off: usize, v: u8) {
        self.r.write8(off, v)
    }
    pub(crate) fn w64(&self, off: usize, v: u64) {
        // Two halves, low first (some hosts split 64-bit MMIO anyway).
        self.w32(off, v as u32);
        self.w32(off + 4, (v >> 32) as u32);
    }
    pub(crate) fn set(&self, off: usize, bits: u32) {
        self.w32(off, self.r32(off) | bits)
    }
    pub(crate) fn clear(&self, off: usize, bits: u32) {
        self.w32(off, self.r32(off) & !bits)
    }
    pub(crate) fn poll(&self, off: usize, mask: u32, val: u32, ms: u64) -> bool {
        justdrv::wait_until(ms, || self.r32(off) & mask == val)
    }

    pub(crate) fn prph_mask(&self) -> u32 {
        if self.ax210 { 0x00FF_FFFF } else { 0x000F_FFFF }
    }
    /// The UMAC's peripheral registers are 0x300000 higher on the AX210.
    pub(crate) fn umac(&self, addr: u32) -> u32 {
        if self.ax210 { addr + 0x30_0000 } else { addr }
    }
    pub(crate) fn prph_read_nograb(&self, addr: u32) -> u32 {
        self.w32(PRPH_RADDR, (addr & self.prph_mask()) | 3 << 24);
        self.r32(PRPH_RDAT)
    }
    pub(crate) fn prph_write_nograb(&self, addr: u32, v: u32) {
        self.w32(PRPH_WADDR, (addr & self.prph_mask()) | 3 << 24);
        self.w32(PRPH_WDAT, v)
    }
    /// Wakes the card's MAC for an access to its inside.
    pub fn grab(&self) -> bool {
        if self.bz {
            self.set(GP_CNTRL, BZ_MAC_ACCESS_REQ);
            return self.poll(GP_CNTRL, BZ_MAC_STATUS, BZ_MAC_STATUS, 15);
        }
        self.set(GP_CNTRL, MAC_ACCESS_REQ);
        self.poll(GP_CNTRL, MAC_CLOCK_READY | GOING_TO_SLEEP, MAC_CLOCK_READY, 15)
    }
    pub fn release(&self) {
        self.clear(GP_CNTRL, if self.bz { BZ_MAC_ACCESS_REQ } else { MAC_ACCESS_REQ })
    }
    pub(crate) fn prph_read(&self, addr: u32) -> Result<u32, Fail> {
        if !self.grab() {
            self.release();
            return Err(Fail("MAC access (GP_CNTRL)", self.r32(GP_CNTRL)));
        }
        let v = self.prph_read_nograb(addr);
        self.release();
        Ok(v)
    }
    pub(crate) fn prph_write(&self, addr: u32, v: u32) -> Result<(), Fail> {
        if !self.grab() {
            self.release();
            return Err(Fail("MAC access (GP_CNTRL)", self.r32(GP_CNTRL)));
        }
        self.prph_write_nograb(addr, v);
        self.release();
        Ok(())
    }
    pub(crate) fn prph_set(&self, addr: u32, bits: u32) -> Result<(), Fail> {
        let v = self.prph_read(addr)?;
        self.prph_write(addr, v | bits)
    }
    pub(crate) fn prph_clear(&self, addr: u32, bits: u32) -> Result<(), Fail> {
        let v = self.prph_read(addr)?;
        self.prph_write(addr, v & !bits)
    }

    /// Tells the card the driver is there; waits until it says it is ready.
    pub(crate) fn set_hw_ready(&self) -> bool {
        self.set(HW_IF_CONFIG, NIC_READY);
        let ok = self.poll(HW_IF_CONFIG, NIC_READY, NIC_READY, 1);
        if ok {
            self.set(MBOX_SET, OS_ALIVE);
        }
        ok
    }

    pub fn prepare_card_hw(&self) -> Result<(), Fail> {
        if self.set_hw_ready() {
            return Ok(());
        }
        self.set(DBG_LINK_PWR_MGMT, RESET_LINK_PWR_MGMT_DISABLED);
        justdrv::sleep_ms(1);
        for _ in 0..10 {
            self.set(HW_IF_CONFIG, PREPARE);
            let start = justdrv::time_ms();
            while justdrv::time_ms() - start < 150 {
                if self.set_hw_ready() {
                    return Ok(());
                }
                justdrv::sleep_ms(1);
            }
            justdrv::sleep_ms(25);
        }
        Err(Fail("NIC_READY (HW_IF_CONFIG)", self.r32(HW_IF_CONFIG)))
    }

    /// Moves the card to the powered-up active state; its inside can be
    /// reached once the MAC clock runs.
    pub fn finish_nic_init(&self) -> Result<(), Fail> {
        // Lets a reset of the TOP state machine end first (BISR).
        justdrv::sleep_ms(2);
        let ready = if self.bz {
            self.set(GP_CNTRL, BZ_MAC_ACCESS_REQ | BZ_MAC_INIT);
            BZ_MAC_STATUS
        } else {
            self.set(GP_CNTRL, INIT_DONE);
            MAC_CLOCK_READY
        };
        if !self.poll(GP_CNTRL, ready, ready, 25) {
            return Err(Fail("MAC clock ready (GP_CNTRL)", self.r32(GP_CNTRL)));
        }
        Ok(())
    }

    pub(crate) fn sw_reset(&self) {
        if self.bz {
            self.set(GP_CNTRL, BZ_SW_RESET);
            justdrv::sleep_ms(10);
        } else {
            self.set(RESET, SW_RESET);
            justdrv::sleep_ms(6);
        }
    }

    /// No more DMA from the card (apm_stop_master).
    pub(crate) fn stop_master(&self) {
        if self.bz {
            self.set(GP_CNTRL, BZ_STOP_MASTER);
            self.poll(GP_CNTRL, BZ_MASTER_DISABLED, BZ_MASTER_DISABLED, 2);
            justdrv::sleep_ms(10);
        } else {
            self.set(RESET, STOP_MASTER);
            self.poll(RESET, MASTER_DISABLED, MASTER_DISABLED, 2);
        }
    }

    /// The power-management set-up (apm_init of the 22000 and later).
    pub(crate) fn apm_init(&self) -> Result<(), Fail> {
        self.set(GIO_CHICKEN_BITS, DIS_L0S_EXIT_TIMER);
        self.set(GIO_CHICKEN_BITS, L1A_NO_L0S_RX);
        self.set(DBG_HPET_MEM, HPET_MEM_VAL);
        self.set(HW_IF_CONFIG, HAP_WAKE_L1A);
        // L0s is never used; L1 is the platform's choice.
        self.set(GIO_REG, L0S_DISABLED);
        self.finish_nic_init()
    }

    /// apm_init of the 7000 and 8000 families: the same, but the L0s exit
    /// timer only on the 7000 and, there, the APMG block (its DMA clock, L1
    /// held off until the scheduler runs, the RF-kill interrupt cleared).
    pub(crate) fn apm_init_old(&self, old: Old) -> Result<(), Fail> {
        let Old::F7000 { hiom } = old else {
            self.set(GIO_CHICKEN_BITS, L1A_NO_L0S_RX);
            self.set(DBG_HPET_MEM, HPET_MEM_VAL);
            self.set(HW_IF_CONFIG, HAP_WAKE_L1A);
            self.set(GIO_REG, L0S_DISABLED);
            return self.finish_nic_init();
        };
        self.apm_init()?;
        if hiom {
            // The oscillator forced on (the 7260 and 3160 lose interrupts
            // otherwise); the reads are the workaround's.
            for _ in 0..2 {
                self.prph_read(OSC_CLK)?;
            }
            self.prph_set(OSC_CLK, OSC_CLK_FORCE_CONTROL)?;
            for _ in 0..2 {
                self.prph_read(OSC_CLK)?;
            }
        }
        self.prph_write(APMG_CLK_EN, APMG_CLK_DMA_RQT)?;
        justdrv::sleep_ms(1);
        self.prph_set(APMG_PCIDEV_STT, APMG_L1_ACT_DIS)?;
        self.prph_write(APMG_RTC_INT_STT, APMG_RTC_RFKILL)
    }

    /// The 22000 persistence bit, left by an earlier driver, keeps a
    /// reset from reaching some blocks.
    pub(crate) fn clear_persistence(&self, wprot_reg: u32) -> Result<(), Fail> {
        let hpm = self.prph_read_nograb(HPM_DEBUG);
        if hpm != 0xA5A5_A5A0 && hpm & PERSISTENCE != 0 {
            let wprot = self.prph_read_nograb(wprot_reg);
            if wprot & (1 << 12) != 0 {
                return Err(Fail("persistence bit is write-protected (WPROT)", wprot));
            }
            self.prph_write_nograb(HPM_DEBUG, hpm & !PERSISTENCE);
        }
        Ok(())
    }

    /// Where the card's interrupts go: MSI-X vector 0 for every cause, or
    /// plain MSI.
    pub(crate) fn conf_interrupts(&self, msix: bool) -> Result<(), Fail> {
        if !msix {
            return self.prph_write(self.umac(UREG_CHICK), CHICK_MSI_ENABLE);
        }
        self.prph_write(self.umac(UREG_CHICK), CHICK_MSIX_ENABLE)?;
        self.r.write8(MSIX_RX_IVAR, IVAR_VECTOR0);
        for &(_, at) in MSIX_FH.iter().chain(self.msix_hw().iter()) {
            self.r.write8(MSIX_IVAR + at, IVAR_VECTOR0);
        }
        Ok(())
    }

    /// The hardware causes handled with MSI-X: the firmware error is bit
    /// 25 before the Bz family, bit 5 from it on.
    pub(crate) fn msix_hw(&self) -> [(u32, usize); 12] {
        let mut l = MSIX_HW;
        if self.bz {
            l[7] = (5, 21);
        }
        l
    }
    pub(crate) fn msix_hw_mask(&self) -> u32 {
        self.msix_hw().iter().fold(0u32, |m, &(b, _)| m | 1 << b)
    }

    /// The MAC address the factory wrote: the OEM's strap if valid, else
    /// the OTP's.
    pub fn mac_address(&self) -> [u8; 6] {
        let read = |at: usize| {
            let w0 = self.r32(at).to_le_bytes();
            let w1 = self.r32(at + 4).to_le_bytes();
            [w0[3], w0[2], w0[1], w0[0], w1[1], w1[0]]
        };
        let grabbed = self.grab();
        let strap = read(MAC_ADDR_STRAP);
        let mac = if valid_mac(&strap) { strap } else { read(MAC_ADDR_OTP) };
        if grabbed {
            self.release();
        }
        mac
    }
}

pub fn valid_mac(m: &[u8; 6]) -> bool {
    m[0] & 1 == 0 && m.iter().any(|&b| b != 0)
}

/// Powers the card up and resets it (start_hw): returns with the MAC
/// clock running and the interrupts routed.
pub fn start_hw(csr: &Csr, family: Family, cfg: &TransCfg, msix: bool) -> Result<(), Fail> {
    csr.prepare_card_hw()?;
    match family {
        Family::Gen2 => csr.clear_persistence(PREG_PRPH_WPROT_22000)?,
        Family::Gen1 if cfg.old == Old::No => csr.clear_persistence(PREG_PRPH_WPROT_9000)?,
        _ => {}
    }
    csr.sw_reset();
    csr.prepare_card_hw()?;
    if family == Family::Gen2 && cfg.integrated {
        // Power gating forced on once (a ROM bug of the integrated 22000).
        csr.finish_nic_init()?;
        csr.prph_set(HPM_HIPM_GEN_CFG, HIPM_FORCE_ACTIVE)?;
        justdrv::sleep_ms(1);
        csr.prph_set(HPM_HIPM_GEN_CFG, HIPM_PG_EN | HIPM_SLP_EN)?;
        justdrv::sleep_ms(1);
        csr.prph_clear(HPM_HIPM_GEN_CFG, HIPM_FORCE_ACTIVE)?;
        csr.sw_reset();
    }
    if cfg.old != Old::No {
        // No UMAC there, and no MSI-X: nothing to route.
        return csr.apm_init_old(cfg.old);
    }
    csr.apm_init()?;
    csr.conf_interrupts(msix)
}

/// The interrupt registers: copied out of `Trans` so that the interrupt
/// handler reaches them without its lock.
#[derive(Clone, Copy)]
pub struct Irq {
    csr: Csr,
    msix: bool,
}

impl Irq {
    pub(crate) fn new(csr: Csr, msix: bool) -> Irq {
        Irq { csr, msix }
    }

    /// Every cause the driver handles.
    pub fn enable_interrupts(&self) {
        if self.msix {
            let fh = MSIX_FH.iter().fold(1u32, |m, &(b, _)| m | 1 << b);
            let hw = self.csr.msix_hw_mask();
            self.csr.w32(MSIX_FH_MASK, !fh);
            self.csr.w32(MSIX_HW_MASK, !hw);
        } else {
            self.csr.w32(INT_MASK, INT_INI_SET);
        }
    }

    /// In the interrupt handler: MSI-X masks itself; MSI is masked here.
    pub fn irq_mask(&self) {
        if !self.msix {
            self.csr.w32(INT_MASK, 0);
        }
    }

    /// Reads and acknowledges the causes: the hardware ones (CSR_INT bits
    /// with MSI, the HW causes with MSI-X), and the receive/transmit ones.
    pub fn irq_ack(&self) -> u32 {
        if self.msix {
            let fh = self.csr.r32(MSIX_FH_CAUSES);
            let hw = self.csr.r32(MSIX_HW_CAUSES);
            self.csr.w32(MSIX_FH_CAUSES, fh);
            self.csr.w32(MSIX_HW_CAUSES, hw);
            hw
        } else {
            let i = self.csr.r32(INT);
            let f = self.csr.r32(FH_INT_STATUS);
            if i != 0 && i != !0 {
                self.csr.w32(INT, i);
            }
            self.csr.w32(FH_INT_STATUS, f);
            if i == !0 { 0 } else { i }
        }
    }

    /// Whether the causes `irq_ack` returned say the firmware failed.
    pub fn fatal(&self, causes: u32) -> bool {
        let sw = if self.csr.bz { HW_SW_ERR_BZ } else { HW_SW_ERR };
        if self.msix { causes & (sw | HW_HW_ERR | HW_TOP_FATAL) != 0 } else { causes & (INT_SW_ERR | INT_HW_ERR) != 0 }
    }

    /// After the worker handled the causes.
    pub fn irq_unmask(&self) {
        if self.msix {
            self.csr.w32(MSIX_AUTOMASK_ST, 1);
        } else {
            self.csr.w32(INT_MASK, INT_INI_SET);
        }
    }
}

/// A packet out of the receive ring.
pub struct Pkt {
    pub group: u8,
    pub cmd: u8,
    pub seq: u16,
    pub data: Vec<u8>,
}

impl Pkt {
    /// (group, command), the long group 1 read as the legacy group 0.
    pub fn id(&self) -> (u8, u8) {
        (if self.group == 1 { 0 } else { self.group }, self.cmd)
    }
}

struct RxRing {
    free: Dma,
    used: Dma,
    status: Dma,
    bufs: Vec<Dma>,
    /// Next used descriptor to read.
    read: usize,
    /// Next free descriptor to write.
    write: usize,
}

/// A transmit queue: TFDs, the byte-count table, a 4 KiB buffer per TFD.
pub struct TxQueue {
    pub id: u16,
    tfds: Dma,
    bc: Dma,
    bufs: Vec<Dma>,
    size: u32,
    wrap: u32,
    wp: u32,
    rd: u32,
}

impl TxQueue {
    /// `bc_len`: the byte-count table's size (the Bz family reads 4096
    /// entries, the earlier ones 1024).
    fn new(size: u32, wrap: u32, bc_len: usize) -> Option<TxQueue> {
        let tfds = Dma::new(size as usize * tx::TFD_LEN)?;
        let bc = Dma::new(bc_len)?;
        let mut bufs = Vec::with_capacity(size as usize);
        for _ in 0..size {
            bufs.push(Dma::new(4096)?);
        }
        Some(TxQueue { id: 0, tfds, bc, bufs, size, wrap, wp: 0, rd: 0 })
    }
    fn used(&self) -> u32 {
        self.wp.wrapping_sub(self.rd) & (self.wrap - 1)
    }
    pub fn tfds_phys(&self) -> u64 {
        self.tfds.phys()
    }
    pub fn bc_phys(&self) -> u64 {
        self.bc.phys()
    }
    pub fn size(&self) -> u32 {
        self.size
    }
    pub fn free(&self) -> u32 {
        (self.size - 1).saturating_sub(self.used())
    }
    fn slot(&self, i: u32) -> usize {
        (i & (self.size - 1)) as usize
    }
}

pub struct Trans {
    pub csr: Csr,
    pub family: Family,
    pub cfg: TransCfg,
    pub msix: bool,
    pub hw_rev: u32,
    pub rf_id: u32,
    rx: RxRing,
    cmd: TxQueue,
    pub data: Vec<TxQueue>,
    /// Firmware sections, paging, context information, IML, PNVM: kept as
    /// long as the card runs.
    keep: Vec<Dma>,
    prph_scratch: Option<Dma>,
    pub pending: VecDeque<Pkt>,
    pub fw_errors: u32,
    /// The firmware or the card failed: commands are not even tried (each
    /// would wait for its time to run out).
    pub dead: bool,
}

impl Drop for Trans {
    /// Before its memory goes back: the card would go on writing there.
    fn drop(&mut self) {
        self.disable_interrupts();
        self.csr.stop_master();
        self.csr.sw_reset();
    }
}

pub(crate) fn dma_from(bytes: &[u8]) -> Result<Dma, Fail> {
    let d = Dma::new(bytes.len().max(1)).ok_or(Fail("DMA memory", bytes.len() as u32))?;
    d.as_mut_slice()[..bytes.len()].copy_from_slice(bytes);
    Ok(d)
}

impl Trans {
    pub fn new(csr: Csr, family: Family, cfg: TransCfg, msix: bool, hw_rev: u32, rf_id: u32) -> Result<Trans, Fail> {
        let ax = matches!(family, Family::Ax210 | Family::Bz);
        let bz = family == Family::Bz;
        let bc_len = if bz { 8192 } else { 4096 };
        let nomem = Fail("DMA memory for the rings", 0);
        let free = Dma::new(RX_COUNT * if ax { 16 } else { 8 }).ok_or(Fail("DMA memory for the rings", 1))?;
        let used = Dma::new(RX_COUNT * if ax && !bz { 32 } else { 4 }).ok_or(Fail("DMA memory for the rings", 2))?;
        let status = Dma::new(4096).ok_or(Fail("DMA memory for the rings", 3))?;
        let mut bufs = Vec::with_capacity(RX_COUNT - 1);
        for _ in 0..RX_COUNT - 1 {
            bufs.push(Dma::new(rx::RB_SIZE).ok_or(Fail("DMA memory for the receive buffers", bufs.len() as u32))?);
        }
        let cmd = if ax { TxQueue::new(128, 65536, bc_len) } else { TxQueue::new(32, 256, bc_len) }.ok_or(nomem)?;
        Ok(Trans {
            csr,
            family,
            cfg,
            msix,
            hw_rev,
            rf_id,
            rx: RxRing { free, used, status, bufs, read: 0, write: 0 },
            cmd,
            data: Vec::new(),
            keep: Vec::new(),
            prph_scratch: None,
            pending: VecDeque::new(),
            fw_errors: 0,
            dead: false,
        })
    }

    /// AX210 or later (the gen3 layouts, which the Bz family keeps).
    pub fn ax210(&self) -> bool {
        matches!(self.family, Family::Ax210 | Family::Bz)
    }
    pub fn bz(&self) -> bool {
        self.family == Family::Bz
    }

    /// Puts receive buffer `vid` (1-based) into the free ring's next slot.
    fn restock_one(&mut self, vid: usize) {
        let addr = self.rx.bufs[vid - 1].phys();
        let w = self.rx.write;
        if self.ax210() {
            self.rx.free.write::<u16>(w * 16, vid as u16);
            self.rx.free.write::<u64>(w * 16 + 8, addr);
        } else {
            self.rx.free.write::<u64>(w * 8, addr | vid as u64);
        }
        self.rx.write = (w + 1) & (RX_COUNT - 1);
    }

    /// Tells the card how far the free ring is filled (in eights).
    fn rx_kick(&self) {
        let w = (self.rx.write & !7) as u32;
        if self.bz() {
            self.csr.w32(TARG_WRPTR, w | TARG_WRPTR_RX_Q0);
        } else {
            self.csr.w32(RFH_Q0_FRBDCB_WIDX_TRG, w);
        }
    }

    fn rx_reset(&mut self) {
        self.rx.free.as_mut_slice().fill(0);
        self.rx.used.as_mut_slice().fill(0);
        self.rx.status.as_mut_slice().fill(0);
        self.rx.read = 0;
        self.rx.write = 0;
        for vid in 1..RX_COUNT {
            self.restock_one(vid);
        }
    }

    fn disable_interrupts(&self) {
        if self.msix {
            self.csr.w32(MSIX_FH_MASK, !0);
            self.csr.w32(MSIX_HW_MASK, !0);
        } else {
            self.csr.w32(INT_MASK, 0);
            self.csr.w32(INT, !0);
            self.csr.w32(FH_INT_STATUS, !0);
        }
    }

    /// The interrupt registers, for the handler and the worker (no lock).
    pub fn irq(&self) -> Irq {
        Irq { csr: self.csr, msix: self.msix }
    }

    /// The ALIVE cause, acknowledged if set.
    fn alive_cause(&self) -> bool {
        let (reg, bit) = if self.msix { (MSIX_HW_CAUSES, HW_ALIVE) } else { (INT, INT_ALIVE) };
        let v = self.csr.r32(reg);
        if v != !0 && v & bit != 0 {
            self.csr.w32(reg, bit);
            return true;
        }
        false
    }

    fn set_ltr(&self) -> Result<(), Fail> {
        // The Bz family sets its LTR itself.
        if self.bz() {
            return Ok(());
        }
        if !self.cfg.integrated {
            self.csr.w32(LTR_LONG_VAL_AD, LTR_VAL);
        } else if self.family == Family::Gen2 {
            self.csr.prph_write(HPM_MAC_LTR_CSR, 0xF)?;
            self.csr.prph_write(HPM_UMAC_LTR, LTR_VAL)?;
        }
        if self.ax210() && self.msix {
            self.csr.w32(MSIX_HW_CAUSES, HW_IML);
        }
        Ok(())
    }

    /// Copies the firmware into memory, starts the card's CPUs on it and
    /// waits for the ALIVE notification.
    pub fn start_fw(&mut self, uc: &Ucode<'_>) -> Result<rx::Alive, Fail> {
        let csr = self.csr;
        csr.prepare_card_hw()?;
        csr.w32(INT, !0);
        self.disable_interrupts();
        if csr.r32(GP_CNTRL) & HW_RF_KILL_SW == 0 {
            return Err(Fail("the radio is switched off (hardware RF kill)", csr.r32(GP_CNTRL)));
        }
        csr.w32(UCODE_DRV_GP1_CLR, SW_BIT_RFKILL);
        csr.w32(UCODE_DRV_GP1_CLR, CMD_BLOCKED);
        csr.w32(INT, !0);

        // nic_init
        csr.apm_init()?;
        csr.conf_interrupts(self.msix)?;
        if self.family == Family::Gen2 {
            let p = uc.phy_config;
            let v = (self.hw_rev & 0xF) | (p & 3) << 10 | ((p >> 2) & 3) << 14 | ((p >> 4) & 3) << 12;
            let mask = 0xF | 0xC00 | 0xC000 | 0x3000 | 0x100 | 0x200 | 0x80;
            csr.w32(HW_IF_CONFIG, (csr.r32(HW_IF_CONFIG) & !mask) | v);
        }
        self.r8_coalescing();
        self.rx_reset();
        self.cmd.tfds.as_mut_slice().fill(0);
        self.cmd.wp = 0;
        self.cmd.rd = 0;
        csr.set(MAC_SHADOW_REG_CTRL, 0x800F_FFFF);

        // The sections.
        self.keep.clear();
        let [lmac, umac, paging] = uc.split().map_err(|e| Fail(e, 0))?;
        let mut dram = ctxt::Dram::default();
        for (list, out) in [(&lmac, &mut dram.lmac), (&umac, &mut dram.umac), (&paging, &mut dram.paging)] {
            for s in list.iter() {
                let d = dma_from(s)?;
                out.push(d.phys());
                self.keep.push(d);
            }
        }
        let rings = ctxt::Rings {
            rx_free: self.rx.free.phys(),
            rx_used: self.rx.used.phys(),
            rx_status: self.rx.status.phys(),
            rx_count: RX_COUNT as u32,
            cmd_queue: self.cmd.tfds.phys(),
            cmd_count: self.cmd.size,
        };
        if self.ax210() {
            let iml = uc.iml.ok_or(Fail("the firmware has no image loader (IML)", 0))?;
            let prph_info = Dma::new(4096).ok_or(Fail("DMA memory", 4096))?;
            let scratch = dma_from(&ctxt::prph_scratch(self.hw_rev, rings.rx_free, &dram))?;
            let info = dma_from(&ctxt::gen3(&rings, prph_info.phys(), scratch.phys()))?;
            let iml_d = dma_from(iml)?;
            self.enable_fw_load_int();
            csr.w64(CTXT_INFO_ADDR, info.phys());
            csr.w64(IML_DATA_ADDR, iml_d.phys());
            csr.w32(IML_SIZE_ADDR, iml.len() as u32);
            csr.set(CTXT_INFO_BOOT_CTRL, AUTO_FUNC_BOOT_ENA);
            self.keep.push(prph_info);
            self.keep.push(info);
            self.keep.push(iml_d);
            self.prph_scratch = Some(scratch);
        } else {
            let info = dma_from(&ctxt::gen2(self.hw_rev, &rings, &dram))?;
            self.enable_fw_load_int();
            csr.w64(CTXT_INFO_BA, info.phys());
            self.keep.push(info);
        }
        self.set_ltr()?;
        if self.bz() {
            csr.w32(FUNC_SCRATCH, FUNC_SCRATCH_INIT);
            csr.set(GP_CNTRL, BZ_ROM_START);
        } else {
            csr.prph_write(csr.umac(UREG_CPU_INIT_RUN), 1)?;
        }
        if self.ax210() && !self.bz() && self.msix {
            // Keeps the card busy while the image loader runs (the boot
            // ROM does not set the LTR right on these).
            let start = justdrv::time_ms();
            while justdrv::time_ms() - start < 100 && csr.r32(MSIX_HW_CAUSES) & HW_IML == 0 {
                let _ = csr.r32(LTR_LAST_MSG);
            }
        }

        // ALIVE: first the cause, then the notification in the ring, which
        // only arrives once the free ring is given (the firmware sets the
        // receive DMA up itself).
        let cause = justdrv::wait_until(1000, || self.alive_cause());
        self.rx_kick();
        let Some(p) = self.wait_for(rx::ALIVE, 1000) else {
            let gp = csr.r32(GP_CNTRL);
            return Err(Fail(if cause { "ALIVE notification (the cause came)" } else { "ALIVE (no cause, no notification)" }, gp));
        };
        let alive = rx::alive(&p.data).ok_or(Fail("ALIVE notification too short", p.data.len() as u32))?;
        if !alive.ok {
            return Err(Fail("ALIVE says the firmware failed (status)", u16::from_le_bytes([p.data[0], p.data[1]]) as u32));
        }
        Ok(alive)
    }

    fn r8_coalescing(&self) {
        self.csr.r.write8(INT_COALESCING, 0x40);
    }

    fn enable_fw_load_int(&self) {
        if self.msix {
            self.csr.w32(MSIX_HW_MASK, !HW_ALIVE);
            self.csr.w32(MSIX_FH_MASK, !MSIX_FH.iter().fold(1u32, |m, &(b, _)| m | 1 << b));
        } else {
            self.csr.w32(INT_MASK, INT_ALIVE | INT_FH_RX);
        }
    }

    /// Reads what the card wrote into the receive ring since the last
    /// time, into `pending`; gives the buffers back. Returns the number of
    /// packets.
    pub fn rx_poll(&mut self) -> usize {
        let ax = self.ax210();
        let bz = self.bz();
        let closed = self.rx.status.read::<u16>(0) as usize;
        let closed = if ax { closed } else { closed & 0xFFF } & (RX_COUNT - 1);
        let mut n = 0;
        let mut restocked = false;
        while self.rx.read != closed {
            let i = self.rx.read;
            let vid = if bz {
                self.rx.used.read::<u16>(i * 4) as usize
            } else if ax {
                self.rx.used.read::<u16>(i * 32 + 4) as usize
            } else { (self.rx.used.read::<u32>(i * 4) & 0xFFF) as usize };
            self.rx.read = (i + 1) & (RX_COUNT - 1);
            if vid == 0 || vid >= RX_COUNT {
                justdrv::warn!("receive: bad buffer id {vid} at {i}");
                continue;
            }
            for p in rx::packets(self.rx.bufs[vid - 1].as_slice(), ax) {
                self.pending.push_back(Pkt { group: p.group, cmd: p.cmd, seq: p.seq, data: p.data.to_vec() });
                n += 1;
            }
            self.rx.bufs[vid - 1].as_mut_slice()[..8].fill(0);
            self.restock_one(vid);
            restocked = true;
        }
        if restocked {
            self.rx_kick();
        }
        n
    }

    /// Takes the next packet: those already read first.
    pub fn next(&mut self) -> Option<Pkt> {
        if self.pending.is_empty() {
            self.rx_poll();
        }
        self.pending.pop_front()
    }

    /// Waits for a notification; the packets read meanwhile stay pending.
    pub fn wait_for(&mut self, id: (u8, u8), ms: u64) -> Option<Pkt> {
        let start = justdrv::time_ms();
        loop {
            if let Some(i) = self.pending.iter().position(|p| p.id() == id) {
                return self.pending.remove(i);
            }
            if justdrv::time_ms() - start >= ms {
                return None;
            }
            if self.rx_poll() == 0 {
                justdrv::yield_now();
            }
        }
    }

    /// Sends a host command and returns its response's payload.
    pub fn send_cmd(&mut self, group: u8, cmd: u8, version: u8, payload: &[u8]) -> Result<Vec<u8>, Fail> {
        if self.dead {
            return Err(Fail("the firmware stopped working (restart the computer)", 0));
        }
        let csr = self.csr;
        let q = &mut self.cmd;
        let idx = q.wp;
        let slot = q.slot(idx);
        let len = 8 + payload.len();
        if len > 4096 {
            return Err(Fail("command too long", len as u32));
        }
        let group = if group == 0 { 1 } else { group };
        let buf = &q.bufs[slot];
        let b = buf.as_mut_slice();
        b[..8].copy_from_slice(&tx::cmd_header(group, cmd, idx as u16, payload.len(), version));
        b[8..len].copy_from_slice(payload);
        let p = buf.phys();
        let first = len.min(tx::FIRST_TB);
        let mut tbs = alloc::vec![(p, first as u16)];
        if len > first {
            tbs.push((p + first as u64, (len - first) as u16));
        }
        tx::tfd(&mut q.tfds.as_mut_slice()[slot * tx::TFD_LEN..], &tbs);
        q.wp = (idx + 1) & (q.wrap - 1);
        csr.w32(TARG_WRPTR, q.wp);

        let start = justdrv::time_ms();
        let want = (idx & 0xFF) as u16;
        loop {
            let hit = self.pending.iter().position(|p| p.cmd == cmd && p.seq & 0x8000 == 0 && (p.seq >> 8) & 0x1F == 0 && p.seq & 0xFF == want);
            if let Some(i) = hit {
                self.cmd.rd = self.cmd.wp;
                let p = self.pending.remove(i).unwrap();
                return Ok(p.data);
            }
            if let Some(i) = self.pending.iter().position(|p| p.id() == rx::FW_ERROR) {
                let p = self.pending.remove(i).unwrap();
                self.fw_errors += 1;
                let code = p.data.get(..4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).unwrap_or(0);
                self.cmd.rd = self.cmd.wp;
                return Err(Fail("the firmware reported an error", code));
            }
            if justdrv::time_ms() - start >= CMD_TIMEOUT_MS {
                self.cmd.rd = self.cmd.wp;
                self.dead = true;
                return Err(Fail("no response (GP_CNTRL)", csr.r32(GP_CNTRL)));
            }
            if self.rx_poll() == 0 {
                justdrv::yield_now();
            }
        }
    }

    /// Gives the PNVM to the firmware (after ALIVE) and waits until it has
    /// read it.
    pub fn load_pnvm(&mut self, chunks: &[&[u8]], fragmented: bool) -> Result<(), Fail> {
        let Some(scratch) = &self.prph_scratch else { return Err(Fail("no peripheral scratch (not an AX210)", 0)) };
        let total: usize = chunks.iter().map(|c| c.len()).sum();
        let base = if fragmented {
            let table = Dma::new(chunks.len() * 8).ok_or(Fail("DMA memory", 0))?;
            for (i, c) in chunks.iter().enumerate() {
                let d = dma_from(c)?;
                table.write::<u64>(i * 8, d.phys());
                self.keep.push(d);
            }
            let p = table.phys();
            self.keep.push(table);
            p
        } else {
            let d = Dma::new(total).ok_or(Fail("DMA memory", total as u32))?;
            let mut at = 0;
            for c in chunks {
                d.as_mut_slice()[at..at + c.len()].copy_from_slice(c);
                at += c.len();
            }
            let p = d.phys();
            self.keep.push(d);
            p
        };
        scratch.write::<u64>(ctxt::PRPH_SCRATCH_PNVM_BASE, base);
        scratch.write::<u32>(ctxt::PRPH_SCRATCH_PNVM_SIZE, total as u32);
        let csr = self.csr;
        csr.prph_write(csr.umac(UREG_DOORBELL_TO_ISR6), DOORBELL_PNVM)?;
        if self.wait_for(rx::PNVM_INIT_COMPLETE, 2000).is_none() {
            return Err(Fail("PNVM_INIT_COMPLETE", total as u32));
        }
        Ok(())
    }

    /// A data queue's memory, before the firmware is asked for it.
    pub fn alloc_queue(&self) -> Option<TxQueue> {
        TxQueue::new(DATA_QUEUE_SIZE, if self.ax210() { 65536 } else { 256 }, if self.bz() { 8192 } else { 4096 })
    }

    /// Puts a queue the firmware accepted (its number and write pointer)
    /// among the data queues; returns its index in `data`.
    pub fn add_queue(&mut self, mut q: TxQueue, id: u16, wp: u16) -> usize {
        q.id = id;
        q.wp = wp as u32 & (q.wrap - 1);
        q.rd = q.wp;
        self.data.push(q);
        self.data.len() - 1
    }

    /// Forgets every data queue (the firmware was told to remove them).
    pub fn drop_queues(&mut self, keep: usize) {
        self.data.truncate(keep);
    }

    /// Sends an 802.11 frame on data queue `q` (index in `data`).
    pub fn tx(&mut self, qi: usize, frame: &[u8], rate: u32, flags: u32) -> Result<(), &'static str> {
        let ax = self.ax210();
        let csr = self.csr;
        let q = self.data.get_mut(qi).ok_or("no such queue")?;
        if q.free() == 0 {
            return Err("queue full");
        }
        let hdr = tx::hdr_len(frame);
        if hdr == 0 || hdr > frame.len() {
            return Err("frame too short");
        }
        let idx = q.wp;
        let slot = q.slot(idx);
        let cmd = tx::tx_cmd(ax, frame.len(), &frame[..hdr], rate, flags);
        let clen = 4 + cmd.len();
        let payload_at = clen.next_multiple_of(64);
        let plen = frame.len() - hdr;
        let buf = &q.bufs[slot];
        if payload_at + plen > buf.len() {
            return Err("frame too long");
        }
        let b = buf.as_mut_slice();
        b[..4].copy_from_slice(&tx::tx_header(q.id, idx as u16));
        b[4..clen].copy_from_slice(&cmd);
        b[payload_at..payload_at + plen].copy_from_slice(&frame[hdr..]);
        let p = buf.phys();
        let mut tbs = alloc::vec![(p, tx::FIRST_TB as u16), (p + tx::FIRST_TB as u64, (clen - tx::FIRST_TB) as u16)];
        if plen > 0 {
            tbs.push((p + payload_at as u64, plen as u16));
        }
        tx::tfd(&mut q.tfds.as_mut_slice()[slot * tx::TFD_LEN..], &tbs);
        q.bc.write::<u16>(slot * 2, tx::byte_count(ax, frame.len(), tbs.len()));
        q.wp = (idx + 1) & (q.wrap - 1);
        csr.w32(TARG_WRPTR, q.wp | (q.id as u32) << 16);
        Ok(())
    }

    /// A TX response: the firmware is done with the queue's TFDs before
    /// `ssn`.
    pub fn reclaim(&mut self, queue: u16, ssn: u16) {
        if ssn == u16::MAX {
            return;
        }
        if let Some(q) = self.data.iter_mut().find(|q| q.id == queue) {
            let to = ssn as u32 & (q.wrap - 1);
            // Only forward, and never past what was sent.
            if to.wrapping_sub(q.rd) & (q.wrap - 1) <= q.used() {
                q.rd = to;
            }
        }
    }
}
