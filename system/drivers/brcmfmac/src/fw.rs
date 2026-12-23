//! The parts of the Broadcom FullMAC driver that touch no hardware: the
//! chip's list of cores, its settings file (NVRAM), the messages of the
//! rings, the firmware's commands and events, and the translation between
//! 802.11 frames (what justOS's station speaks) and Ethernet ones (what the
//! firmware speaks).
//!
//! The formats follow the Linux brcmfmac driver (Broadcom Corporation, ISC
//! licence); written again in Rust.
#![no_std]

extern crate alloc;

pub mod chip;
pub mod cmd;
pub mod conv;
pub mod msg;

pub fn le16(b: &[u8], o: usize) -> u16 {
    match b.get(o..o + 2) {
        Some(b) => u16::from_le_bytes([b[0], b[1]]),
        None => 0,
    }
}

pub fn le32(b: &[u8], o: usize) -> u32 {
    u32::from(le16(b, o)) | u32::from(le16(b, o + 2)) << 16
}

pub fn be16(b: &[u8], o: usize) -> u16 {
    le16(b, o).swap_bytes()
}

pub fn be32(b: &[u8], o: usize) -> u32 {
    le32(b, o).swap_bytes()
}

pub(crate) fn put(b: &mut [u8], o: usize, d: &[u8]) {
    b[o..o + d.len()].copy_from_slice(d);
}
