//! The chips of USB Ethernet adapters that speak their own protocol, on top
//! of a [`Bus`] of vendor requests.

#![no_std]

extern crate alloc;

pub mod asix;
pub mod realtek;

use alloc::vec::Vec;

/// An error of the bus (a justOS status) or of the chip.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Bus(i32),
    /// Waited in vain for this.
    Timeout(&'static str),
    Unsupported(&'static str),
}

/// Vendor requests to the device.
pub trait Bus {
    fn read(&self, request: u8, value: u16, index: u16, data: &mut [u8]) -> Result<(), Error>;
    fn write(&self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), Error>;
    fn sleep_ms(&self, ms: u32);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speed {
    Full,
    High,
    Super,
}

/// A link that is up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Link {
    pub mbps: u32,
    pub full_duplex: bool,
}

// Registers of every Ethernet PHY (IEEE 802.3 clause 22).
pub const MII_BMCR: u8 = 0;
pub const MII_BMSR: u8 = 1;
pub const MII_ADVERTISE: u8 = 4;
pub const MII_PARTNER: u8 = 5;
pub const MII_GIGA_CONTROL: u8 = 9;
pub const MII_GIGA_STATUS: u8 = 10;
/// Negotiate, starting now.
pub const BMCR_NEGOTIATE: u16 = 0x1000 | 0x0200;
/// 10 and 100 Mbit/s, half and full duplex, pause both ways.
pub const ADVERTISE_ALL: u16 = 0x0001 | 0x01E0 | 0x0C00;
pub const GIGA_FULL: u16 = 0x0200;
pub const GIGA_HALF: u16 = 0x0100;

/// Puts `header` (whose length field `set` fills) before a frame. Frames
/// shorter than Ethernet's 60 bytes are padded, and so are those whose
/// transfer would end with a full packet: the device could not tell where
/// it ends.
fn wrap(frame: &[u8], max_packet: u16, header: impl Fn(u32) -> [u8; 8]) -> Vec<u8> {
    let mut len = frame.len().max(60);
    if max_packet > 0 && (len + 8) % max_packet as usize == 0 {
        len += 4;
    }
    let mut b = Vec::with_capacity(len + 8);
    b.extend_from_slice(&header(len as u32));
    b.extend_from_slice(frame);
    b.resize(len + 8, 0);
    b
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_never_end_on_a_packet() {
        for max in [64u16, 512, 1024] {
            for n in 14..=1514usize {
                let b = wrap(&alloc::vec![7; n], max, |l| (l as u64).to_le_bytes());
                assert_ne!(b.len() % max as usize, 0);
                assert_eq!(le32(&b, 0).unwrap() as usize, b.len() - 8);
                assert!(b.len() >= 68 && b.len() - 8 <= 1518);
                assert!(b[8..8 + n].iter().all(|x| *x == 7) && b[8 + n..].iter().all(|x| *x == 0));
            }
        }
    }
}
