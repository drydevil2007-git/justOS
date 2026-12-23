//! What every PCI Ethernet driver does the same way. A driver implements
//! [`Chip`] (its registers and rings) and calls [`register`], which adds
//! the interrupt, a poller for boards that route it wrong, a thread that
//! watches the link once a second and starts the chip again when it
//! hangs, and sleep.

#![no_std]

#[cfg(target_os = "none")]
extern crate alloc;

pub mod mii;
#[cfg(target_os = "none")]
mod run;

pub use mii::Link;
#[cfg(target_os = "none")]
pub use run::*;
