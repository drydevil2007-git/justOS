//! What the kernel itself asks Microsoft's hypervisor. The rest (VMBus and
//! its devices) is the `hyperv` driver's.

use super::cpu::{cpuid, hypervisor, rdmsr};

const MSR_APIC_FREQUENCY: u32 = 0x4000_0023;

/// What this machine may use (CPUID 0x40000003: EAX, EBX, EDX), if the
/// hypervisor is Hyper-V or speaks its interface.
fn features() -> Option<(u32, u32, u32)> {
    let mut sig = [0u8; 12];
    if hypervisor(&mut sig) != Some("Microsoft Hv") || cpuid(0x4000_0001, 0).eax != u32::from_le_bytes(*b"Hv#1") {
        return None;
    }
    let r = cpuid(0x4000_0003, 0);
    Some((r.eax, r.ebx, r.edx))
}

/// The local APIC timer's frequency.
pub fn apic_hz() -> Option<u64> {
    let (access, _, has) = features()?;
    // The frequency registers are there, and this machine may read them.
    if access & 1 << 11 == 0 || has & 1 << 8 == 0 {
        return None;
    }
    Some(rdmsr(MSR_APIC_FREQUENCY)).filter(|&hz| hz >= 1_000_000)
}

/// Whether there can be a VMBus: hypercalls and the synthetic interrupt
/// controller, messages and events.
pub fn vmbus() -> bool {
    features().is_some_and(|(access, may, _)| access & 0x24 == 0x24 && may & 0x30 == 0x30)
}
