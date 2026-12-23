//! x86-64 support: CPU control, descriptor tables, interrupts and timers.

pub mod apic;
pub mod cpu;
pub mod gdt;
pub mod hyperv;
pub mod idt;
pub mod pic;
pub mod pit;
pub mod smp;
pub mod syscall;
pub mod tick;
