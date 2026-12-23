//! The registers every Ethernet PHY has (IEEE 802.3 clause 22): how two
//! sides agree on the speed, and what they agreed on.

pub const BMCR: u8 = 0;
pub const BMSR: u8 = 1;
pub const ANAR: u8 = 4;
pub const ANLPAR: u8 = 5;
/// 1000BASE-T control and status.
pub const GTCR: u8 = 9;
pub const GTSR: u8 = 10;

pub const BMCR_RESET: u16 = 0x8000;
pub const BMCR_ANEG: u16 = 0x1000;
pub const BMCR_PDOWN: u16 = 0x0800;
pub const BMCR_ISOLATE: u16 = 0x0400;
const BMCR_RESTART: u16 = 0x0200;
const BMSR_ANEG_DONE: u16 = 0x0020;
const BMSR_LINK: u16 = 0x0004;

const PAUSE: u16 = 0x0400;
const PAUSE_ASYM: u16 = 0x0800;
/// 10 and 100 Mbit/s, half and full duplex, IEEE 802.3.
const TEN_HUNDRED: u16 = 0x01E1;

/// A PHY's registers, however the chip reaches them.
pub trait Mdio {
    fn read(&self, reg: u8) -> u16;
    fn write(&self, reg: u8, v: u16);
}

/// What the two sides agreed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub mbps: u16,
    pub full_duplex: bool,
    /// Whether we may send pause frames, and obey those we receive.
    pub tx_pause: bool,
    pub rx_pause: bool,
}

/// Starts autonegotiation, offering every speed the chip has. `pause`:
/// whether the driver sets up flow control as [`link`] says.
pub fn negotiate(phy: &impl Mdio, gigabit: bool, pause: bool) {
    phy.write(ANAR, TEN_HUNDRED | if pause { PAUSE | PAUSE_ASYM } else { 0 });
    if gigabit {
        // Full and half duplex.
        phy.write(GTCR, phy.read(GTCR) | 0x0300);
    }
    phy.write(BMCR, BMCR_ANEG | BMCR_RESTART);
}

/// The link, if there is one and its speed is settled.
pub fn link(phy: &impl Mdio, gigabit: bool) -> Option<Link> {
    // The link bit remembers a loss until it is read.
    phy.read(BMSR);
    let status = phy.read(BMSR);
    if status == 0xFFFF || status & BMSR_LINK == 0 {
        return None;
    }
    let fixed = |mbps, full_duplex| Link { mbps, full_duplex, tx_pause: false, rx_pause: false };
    let control = phy.read(BMCR);
    if control & BMCR_ANEG == 0 {
        let mbps = match control & 0x2040 {
            0x0040 => 1000,
            0x2000 => 100,
            _ => 10,
        };
        return Some(fixed(mbps, control & 0x0100 != 0));
    }
    if status & BMSR_ANEG_DONE == 0 {
        return None;
    }
    let (ours, theirs) = (phy.read(ANAR), phy.read(ANLPAR));
    let both = ours & theirs;
    let giga = if gigabit { phy.read(GTCR) & phy.read(GTSR) >> 2 } else { 0 };
    let mut l = match () {
        _ if giga & 0x0200 != 0 => fixed(1000, true),
        _ if giga & 0x0100 != 0 => fixed(1000, false),
        _ if both & 0x0100 != 0 => fixed(100, true),
        _ if both & 0x0080 != 0 => fixed(100, false),
        _ if both & 0x0040 != 0 => fixed(10, true),
        // Also the least a partner that does not negotiate can do.
        _ => fixed(10, false),
    };
    if l.full_duplex {
        if both & PAUSE != 0 {
            (l.tx_pause, l.rx_pause) = (true, true);
        } else if both & PAUSE_ASYM != 0 {
            l.rx_pause = ours & PAUSE != 0;
            l.tx_pause = theirs & PAUSE != 0;
        }
    }
    Some(l)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    struct Phy(RefCell<[u16; 32]>);

    impl Mdio for Phy {
        fn read(&self, reg: u8) -> u16 {
            self.0.borrow()[reg as usize]
        }
        fn write(&self, reg: u8, v: u16) {
            self.0.borrow_mut()[reg as usize] = v;
        }
    }

    fn partner(anlpar: u16, gtsr: u16) -> Phy {
        let p = Phy(RefCell::new([0; 32]));
        negotiate(&p, true, true);
        assert_eq!(p.read(BMCR), 0x1200);
        p.write(BMSR, 0x7969 | BMSR_ANEG_DONE | BMSR_LINK);
        p.write(ANLPAR, anlpar);
        p.write(GTSR, gtsr);
        p
    }

    #[test]
    fn the_best_common_mode_wins() {
        let l = |p: &Phy, g| link(p, g).map(|l| (l.mbps, l.full_duplex));
        let p = partner(0xC5E1, 0x3C00);
        assert_eq!(l(&p, true), Some((1000, true)));
        // The same partner, and a chip without gigabit.
        assert_eq!(l(&p, false), Some((100, true)));
        assert_eq!(l(&partner(0x0081, 0), true), Some((100, false)));
        assert_eq!(l(&partner(0x0061, 0), true), Some((10, true)));
        assert_eq!(l(&partner(0x0021, 0), true), Some((10, false)));
        assert_eq!(l(&partner(0x01E1, 0x0400), true), Some((1000, false)));
    }

    #[test]
    fn no_link_until_negotiation_ends() {
        let p = partner(0xC5E1, 0x3C00);
        p.write(BMSR, 0x7949 | BMSR_LINK);
        assert_eq!(link(&p, true), None);
        p.write(BMSR, 0x7949 | BMSR_ANEG_DONE);
        assert_eq!(link(&p, true), None);
        // The device is gone: every register reads all ones.
        assert_eq!(link(&Phy(RefCell::new([0xFFFF; 32])), true), None);
        // Fixed by hand: 100 full.
        p.write(BMSR, BMSR_LINK);
        p.write(BMCR, 0x2100);
        assert_eq!(link(&p, true).map(|l| (l.mbps, l.full_duplex)), Some((100, true)));
    }

    #[test]
    fn pause_as_in_802_3_annex_28b() {
        let p = |anlpar| link(&partner(anlpar | 0x0101, 0), true).map(|l| (l.tx_pause, l.rx_pause));
        assert_eq!(p(0), Some((false, false)));
        assert_eq!(p(PAUSE), Some((true, true)));
        assert_eq!(p(PAUSE | PAUSE_ASYM), Some((true, true)));
        // The partner only sends pauses: we obey them.
        assert_eq!(p(PAUSE_ASYM), Some((false, true)));
        // Half duplex has none.
        assert_eq!(link(&partner(0x0081 | PAUSE, 0), true).map(|l| l.rx_pause), Some(false));
    }
}
