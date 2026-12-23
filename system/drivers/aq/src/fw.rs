//! The firmware on the card: restarting it, the address it keeps, and the
//! link, which is wholly its business.

use crate::regs::*;
use justdrv::{sleep_ms, wait_until, warn, Mmio, Status, E_IO, E_TIMEOUT, E_UNSUPPORTED, OK};

pub const MBPS_100: u32 = 1 << 0;
pub const MBPS_1000: u32 = 1 << 1;
pub const MBPS_2500: u32 = 1 << 2;
pub const MBPS_5000: u32 = 1 << 3;
pub const MBPS_10000: u32 = 1 << 4;

/// Firmware of the first generation before 1.5.6 has another interface.
const OLDEST: u32 = 0x0105_0006;

pub fn set(r: &Mmio, reg: usize, clear: u32, set: u32) {
    r.write32(reg, r.read32(reg) & !clear | set);
}

fn us(n: u32) {
    for _ in 0..n {
        justdrv::port::io_wait();
    }
}

/// Up to `n` looks, some microseconds apart.
fn soon(n: u32, mut done: impl FnMut() -> bool) -> bool {
    (0..n).any(|_| {
        let ok = done();
        if !ok {
            us(2);
        }
        ok
    })
}

/// As `wait_until`, for the seconds a restart takes: sleeps in between.
fn wait_long(ms: u64, mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..ms / 2 {
        if done() {
            return true;
        }
        sleep_ms(2);
    }
    done()
}

/// What the driver has to know of the firmware that runs.
#[derive(Clone, Copy, Default)]
pub struct Firmware {
    /// Major, minor, build in 8, 8 and 16 bits.
    pub version: u32,
    /// First entry of the action table this function may write (second
    /// generation).
    pub art_base: usize,
}

/// Restarts the firmware, and with it the whole chip.
pub fn reboot(r: &Mmio, v2: bool) -> Result<Firmware, Status> {
    let fw = if v2 { reboot2(r)? } else { reboot1(r)? };
    set(r, INTR_CTRL, INTR_CTRL_RESET_DIS, 0);
    set(r, INTR_CTRL, 0, INTR_CTRL_RESET_IRQ);
    if !wait_until(10, || r.read32(INTR_CTRL) & INTR_CTRL_RESET_IRQ == 0) {
        warn!("aq: the interrupts do not reset");
        return Err(E_TIMEOUT);
    }
    if v2 {
        set(r, V2_IN_LINK_CONTROL, 0xF, V2_LINK_ACTIVE);
        r.write32(V2_IN_MTU, 2048 + 14);
        // Everything it lets through goes to queue 0, traffic class 0.
        set(
            r,
            V2_IN_REQUEST_POLICY,
            0x7C | 0x7C00 | 0x7C_0000,
            0x80 | 0x100 | 0x8000 | 0x1_0000 | 0x80_0000,
        );
        shared_ack(r)?;
    }
    Ok(fw)
}

fn global_reset(r: &Mmio) {
    set(r, RX_SYS_CONTROL, RESET_DIS, 0);
    set(r, TX_SYS_CONTROL, RESET_DIS, 0);
    set(r, MPI_RESET_CTRL, RESET_DIS, 0);
    set(r, SOFT_RESET, SOFT_RESET_DIS, SOFT_RESET_GO);
}

fn reboot1(r: &Mmio) -> Result<Firmware, Status> {
    // One of two boot loaders started it: the ROM's leaves an exit code,
    // the one in the flash a state of its own.
    if !soon(1000, || r.read32(DAISY_CHAIN_STATUS) != 0x0600_0000 || r.read32(BOOT_EXIT_CODE) != 0) {
        warn!("aq: the card's boot loader does not run");
        return Err(E_TIMEOUT);
    }
    if r.read32(BOOT_EXIT_CODE) != 0 {
        rom_restart(r)?;
    } else {
        flash_restart(r)?;
    }
    let mut version = 0;
    if !wait_long(10_000, || {
        version = r.read32(FW_VERSION);
        version != 0
    }) {
        warn!("aq: the firmware does not start");
        return Err(E_TIMEOUT);
    }
    if !(OLDEST..0x0400_0000).contains(&version) {
        warn!("aq: firmware {} is not supported", Version(version));
        return Err(E_UNSUPPORTED);
    }
    if version >> 24 == 1 {
        if r.read32(FW1_INIT2) == 0 {
            // Any number does, as long as no byte is 0.
            r.write32(FW1_INIT2, justdrv::time_ms() as u32 & 0xFEFE_FEFE | 0x0202_0202);
        }
        r.write32(FW1_INIT1, 0);
    }
    if !wait_long(10_000, || r.read32(MPI_MBOX_ADDR) != 0) {
        warn!("aq: the firmware gives no mailbox");
        return Err(E_TIMEOUT);
    }
    if version >> 24 == 1 {
        // It runs once the counter at the start of its statistics moves.
        let at = r.read32(MPI_MBOX_ADDR) + 4;
        let first = read_ram(r, at)?;
        for _ in 0..1000 {
            if read_ram(r, at)? != first {
                return Ok(Firmware { version, art_base: 0 });
            }
            us(10);
        }
        warn!("aq: the firmware hangs");
        return Err(E_TIMEOUT);
    }
    Ok(Firmware { version, art_base: 0 })
}

fn rom_restart(r: &Mmio) -> Result<(), Status> {
    r.write32(GLB_CTL2, 0x40E1);
    r.write32(CPU_SEM_MAC, 1);
    r.write32(POWER_GATING, 0);
    r.write32(BOOT_EXIT_CODE, 0xDEAD);
    global_reset(r);
    r.write32(GLB_CTL2, 0x40E0);
    let mut code = 0;
    wait_long(10_000, || {
        code = r.read32(BOOT_EXIT_CODE) & 0xFFFF;
        code != 0 && code != 0xDEAD
    });
    match code {
        0xABBA => Ok(()),
        0xF1A7 => {
            warn!("aq: no firmware in the card's flash, and it cannot be given one");
            Err(E_UNSUPPORTED)
        }
        _ => {
            warn!("aq: the card does not restart ({code:x})");
            Err(E_TIMEOUT)
        }
    }
}

fn flash_restart(r: &Mmio) -> Result<(), Status> {
    r.write32(GLB_CTL2, 0x40E1);
    sleep_ms(50);
    // Ends a transfer from the flash the reset may have cut short.
    r.write32(NVR_PROVISIONING2, 0xA0);
    r.write32(NVR_INTERFACE1, 0x9F);
    r.write32(NVR_INTERFACE1, 0x809F);
    sleep_ms(50);
    set(r, SOFT_RESET, SOFT_RESET_DIS, SOFT_RESET_GO);
    r.write32(GLB_CTL2, 0x80E0);
    r.write32(POWER_GATING, 0);
    r.write32(GENERAL_PROVISIONING9, 1);
    sleep_ms(50);
    r.write32(GLB_CTL2, 0x180E0);
    if !wait_long(1000, || r.read32(DAISY_CHAIN_STATUS) & 0x10 != 0) {
        warn!("aq: the card's boot loader does not answer");
        return Err(E_TIMEOUT);
    }
    r.write32(GLB_CTL2, 0x80E0);
    sleep_ms(50);
    r.write32(CPU_SEM_MAC, 1);
    global_reset(r);
    Ok(())
}

fn reboot2(r: &Mmio) -> Result<Firmware, Status> {
    r.write32(V2_HOST_REQ_INT_CLR, 1);
    r.write32(V2_BOOT, 1);
    if !wait_long(2000, || {
        let v = r.read32(V2_BOOT);
        v != u32::MAX && v & V2_BOOT_STARTED != 0
    }) {
        warn!("aq: the card does not restart");
        return Err(E_TIMEOUT);
    }
    let wants_firmware = || r.read32(V2_HOST_REQ_INT) & 1 != 0;
    let done = wait_long(20_000, || r.read32(V2_BOOT) & (V2_BOOT_FAILED | V2_BOOT_SUCCESS) != 0 || wants_firmware());
    if wants_firmware() {
        warn!("aq: no firmware in the card's flash, and it cannot be given one");
        return Err(E_UNSUPPORTED);
    }
    if !done || r.read32(V2_BOOT) & V2_BOOT_FAILED != 0 {
        warn!("aq: the firmware does not start");
        return Err(E_TIMEOUT);
    }
    let v = stable(r, V2_OUT_VERSION)?;
    let caps = stable(r, V2_OUT_FILTER_CAPS3)?;
    Ok(Firmware {
        version: (v & 0xFF) << 24 | (v >> 8 & 0xFF) << 16 | v >> 16,
        art_base: (caps >> 16 & 0xFF) as usize * 8,
    })
}

/// A word the firmware of the second generation may be changing: read
/// between two equal looks at its counter.
fn stable(r: &Mmio, reg: usize) -> Result<u32, Status> {
    for _ in 0..10_000 {
        let before = r.read32(V2_OUT_TRANSACTION_ID);
        if before >> 16 == before & 0xFFFF {
            let v = r.read32(reg);
            if r.read32(V2_OUT_TRANSACTION_ID) == before {
                return Ok(v);
            }
        }
        us(5);
    }
    Err(E_TIMEOUT)
}

/// Hands the firmware of the second generation what was written for it.
fn shared_ack(r: &Mmio) -> Result<(), Status> {
    r.write32(V2_HOST_FINISHED_WRITE, 1);
    if wait_long(1000, || r.read32(V2_HOST_FINISHED_READ) & 1 == 0) {
        Ok(())
    } else {
        warn!("aq: the firmware does not take its orders");
        Err(E_TIMEOUT)
    }
}

/// A word of the memory of the first generation's firmware.
fn read_ram(r: &Mmio, at: u32) -> Result<u32, Status> {
    if !soon(10_000, || r.read32(CPU_SEM_RAM) == 1) {
        // Whoever had it is gone.
        r.write32(CPU_SEM_RAM, 1);
        if r.read32(CPU_SEM_RAM) == 0 {
            return Err(E_TIMEOUT);
        }
    }
    r.write32(MBOX_ADDR, at);
    set(r, MBOX_CMD, 0, MBOX_CMD_EXECUTE);
    let b1 = r.read32(HW_REVISION) & 0xF == 0xA;
    let done =
        soon(1000, || if b1 { r.read32(MBOX_ADDR) != at } else { r.read32(MBOX_CMD) & MBOX_CMD_BUSY == 0 });
    let v = r.read32(MBOX_VALUE);
    r.write32(CPU_SEM_RAM, 1);
    if done {
        Ok(v)
    } else {
        Err(E_TIMEOUT)
    }
}

pub fn mac_address(r: &Mmio, v2: bool, fw: &Firmware) -> Result<[u8; 6], Status> {
    if v2 {
        let (a, b) = (r.read32(V2_IN_MAC).to_le_bytes(), r.read32(V2_IN_MAC + 4).to_le_bytes());
        return Ok([a[0], a[1], a[2], a[3], b[0], b[1]]);
    }
    let fuses = r.read32(if fw.version >> 24 >= 2 { FW2_EFUSE_ADDR } else { FW1_EFUSE_ADDR });
    if fuses == 0 {
        return Err(E_IO);
    }
    let a = read_ram(r, fuses + 160)?.to_be_bytes();
    let b = read_ram(r, fuses + 164)?.to_be_bytes();
    Ok([a[0], a[1], a[2], a[3], b[0], b[1]])
}

/// The speeds to offer the other side; none takes the link down.
pub fn offer(r: &Mmio, v2: bool, fw: &Firmware, speeds: u32) -> Status {
    let pick = |table: &[(u32, u32)]| table.iter().filter(|t| speeds & t.0 != 0).fold(0, |v, t| v | t.1);
    if v2 {
        set(r, V2_IN_LINK_CONTROL, 0xF, if speeds != 0 { V2_LINK_ACTIVE } else { V2_LINK_SHUTDOWN });
        let rates = pick(&[
            (MBPS_100, 1 << 9),
            (MBPS_1000, 1 << 10),
            (MBPS_2500, 3 << 11),
            (MBPS_5000, 3 << 13),
            (MBPS_10000, 1 << 15),
        ]);
        // No half duplex (5 to 7), no energy saving (16 to 20), no pauses
        // (24, 25).
        set(r, V2_IN_LINK_OPTIONS, 0x031F_FFE1, rates | (speeds != 0) as u32);
        return shared_ack(r).err().unwrap_or(OK);
    }
    if fw.version >> 24 == 1 {
        let rates = pick(&[(MBPS_100, 1 << 5), (MBPS_1000, 1 << 4), (MBPS_2500, 1 << 3), (MBPS_5000, 3 << 1), (MBPS_10000, 1)]);
        // 2: run; 0: stop.
        r.write32(FW1_CONTROL, rates << 16 | if speeds != 0 { 2 } else { 0 });
        return OK;
    }
    let rates =
        pick(&[(MBPS_100, 1 << 5), (MBPS_1000, 1 << 8), (MBPS_2500, 1 << 9), (MBPS_5000, 1 << 10), (MBPS_10000, 1 << 11)]);
    set(r, FW2_CONTROL, 0xF20, rates);
    // Energy saving, pauses and "drop the link" (bits 33 to 54) off.
    set(r, FW2_CONTROL + 4, 1 << 1 | 1 << 3 | 1 << 4 | 1 << 5 | 0xF << 8 | 1 << 22, 0);
    OK
}

/// The speed of the link in Mbit/s; it is always full duplex.
pub fn speed(r: &Mmio, v2: bool, fw: &Firmware) -> Option<u16> {
    if v2 {
        return match r.read32(V2_OUT_LINK_STATUS) >> 4 & 0xF {
            1 => Some(10),
            2 => Some(100),
            3 => Some(1000),
            4 => Some(2500),
            5 => Some(5000),
            6 => Some(10000),
            _ => None,
        };
    }
    let (state, table) = if fw.version >> 24 == 1 {
        (r.read32(FW1_STATE) >> 16, [(1, 10000), (3 << 1, 5000), (1 << 3, 2500), (1 << 4, 1000), (1 << 5, 100)])
    } else {
        (r.read32(FW2_STATE), [(1 << 11, 10000), (1 << 10, 5000), (1 << 9, 2500), (1 << 8, 1000), (1 << 5, 100)])
    };
    if state == u32::MAX {
        return None;
    }
    table.iter().find(|t| state & t.0 != 0).map(|t| t.1)
}

pub struct Version(pub u32);

impl core::fmt::Display for Version {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}.{}", self.0 >> 24, self.0 >> 16 & 0xFF, self.0 & 0xFFFF)
    }
}
