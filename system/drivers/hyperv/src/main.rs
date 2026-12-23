//! Virtual machines of Microsoft's Hyper-V: the bus between the machine and
//! its host (VMBus), and the disks, network adapters, keyboard and mouse on
//! it. Written after the hypervisor's public interface (Hyper-V TLFS) and
//! OpenBSD's hyperv, hvs and hvn drivers.
//!
//! Every device has a channel: two rings in memory, and a signal in each
//! direction. The host's messages and signals arrive at one processor, in
//! pages only the interrupt handler looks at.
//!
//! Disks on virtual IDE controllers are left to the `ata` driver, which
//! sees the same disks; one more channel per device (for speed) is never
//! asked for.

#![no_std]
#![no_main]

extern crate alloc;

mod bus;
mod disk;
mod input;
mod net;

justdrv::driver! {
    name: "hyperv",
    version: "1.0.0",
    probe: bus::probe,
}
