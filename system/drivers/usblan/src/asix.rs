//! ASIX AX88179, AX88179A, AX88178A and AX88772D. The registers and the
//! start-up sequence are those of OpenBSD's axen driver (BSD licence).
//!
//! Received transfers hold the packets first, each after two bytes 0xEE and
//! aligned to 8, then a 32-bit header per packet, then a trailer with the
//! number of headers and where they start.

use crate::*;
use alloc::vec::Vec;
use core::ops::Range;

const MAC: u8 = 0x01;
const PHY: u8 = 0x02;
const EEPROM: u8 = 0x04;
const PHY_ADDRESS: u16 = 3;

const USB_UPLINK: u16 = 0x02;
const RX_CONTROL: u16 = 0x0B;
const NODE_ID: u16 = 0x10;
const MULTICAST: u16 = 0x16;
const MEDIUM: u16 = 0x22;
const MONITOR: u16 = 0x24;
const PHY_POWER: u16 = 0x26;
const UNKNOWN_28: u16 = 0x28;
const BULK_IN: u16 = 0x2E;
const PHY_CLOCK: u16 = 0x33;
const RX_CHECKSUM: u16 = 0x34;
const TX_CHECKSUM: u16 = 0x35;
const PAUSE_HIGH: u16 = 0x54;
const PAUSE_LOW: u16 = 0x55;
const EEPROM_AUTODETACH: u16 = 0x43;

const PHY_POWER_IPRL: u16 = 0x0020;
const PHY_POWER_AUTODETACH: u16 = 0x1000;

/// All multicast, 8-byte alignment, broadcast, start, drop bad CRCs, align
/// the IP header.
const RX_ON: u16 = 0x0002 | 0x0008 | 0x0010 | 0x0020 | 0x0080 | 0x0100 | 0x0200;

const MEDIUM_GIGA: u16 = 0x0001;
const MEDIUM_FULL: u16 = 0x0002;
const MEDIUM_ALWAYS: u16 = 0x0004;
const MEDIUM_125MHZ: u16 = 0x0008;
const MEDIUM_FLOW: u16 = 0x0030;
const MEDIUM_RECEIVE: u16 = 0x0100;
const MEDIUM_100: u16 = 0x0200;

/// The chip gathers up to this many bytes in a transfer (USB 3).
pub const RX_SIZE: usize = 24 * 1024;

pub struct Asix<B: Bus> {
    pub bus: B,
}

impl<B: Bus> Asix<B> {
    fn read8(&self, reg: u16) -> Result<u8, Error> {
        let mut b = [0];
        self.bus.read(MAC, reg, 1, &mut b)?;
        Ok(b[0])
    }

    fn write8(&self, reg: u16, v: u8) -> Result<(), Error> {
        self.bus.write(MAC, reg, 1, &[v])
    }

    fn read16(&self, reg: u16) -> Result<u16, Error> {
        let mut b = [0; 2];
        self.bus.read(MAC, reg, 2, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn write16(&self, reg: u16, v: u16) -> Result<(), Error> {
        self.bus.write(MAC, reg, 2, &v.to_le_bytes())
    }

    fn phy_read(&self, reg: u8) -> Result<u16, Error> {
        let mut b = [0; 2];
        self.bus.read(PHY, PHY_ADDRESS, reg as u16, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn phy_write(&self, reg: u8, v: u16) -> Result<(), Error> {
        self.bus.write(PHY, PHY_ADDRESS, reg as u16, &v.to_le_bytes())
    }

    pub fn mac(&self) -> Result<[u8; 6], Error> {
        let mut m = [0; 6];
        self.bus.read(MAC, NODE_ID, 6, &mut m)?;
        Ok(m)
    }

    pub fn start(&self, mac: &[u8; 6]) -> Result<(), Error> {
        self.write16(PHY_POWER, 0)?;
        self.write16(PHY_POWER, PHY_POWER_IPRL)?;
        self.bus.sleep_ms(200);
        self.write8(PHY_CLOCK, 0x03)?;
        self.bus.sleep_ms(100);
        self.write8(MONITOR, 0)?;

        let mut b = [0; 2];
        self.bus.read(EEPROM, EEPROM_AUTODETACH, 2, &mut b)?;
        let detach = u16::from_le_bytes(b);
        if detach != 0xFFFF && detach & 0x0100 == 0 {
            self.write8(PHY_CLOCK, 0)?;
            self.write8(PHY_CLOCK, 0x08)?;
            self.bus.sleep_ms(100);
            let v = self.read16(PHY_POWER)?;
            self.write16(PHY_POWER, v | PHY_POWER_AUTODETACH)?;
            self.bus.sleep_ms(200);
        }

        // Gathering: control, timer, size in KB less one, gap.
        let gather: [u8; 5] = match self.read8(USB_UPLINK)? {
            1 => [0x07, 0xCC, 0x4C, 8 - 1, 0x08],
            2 => [0x07, 0x02, 0xA0, 16 - 1, 0xFF],
            4 => [0x07, 0x4F, 0x00, 24 - 1, 0xFF],
            _ => return Err(Error::Unsupported("unknown USB speed")),
        };
        self.bus.write(MAC, BULK_IN, 5, &gather)?;
        self.bus.write(MAC, NODE_ID, 6, mac)?;
        self.write8(PAUSE_LOW, 0x34)?;
        self.write8(PAUSE_HIGH, 0x52)?;
        // The network stack makes and checks the checksums.
        self.write8(RX_CHECKSUM, 0)?;
        self.write8(TX_CHECKSUM, 0)?;
        self.bus.write(MAC, MULTICAST, 8, &[0xFF; 8])?;
        self.write16(RX_CONTROL, RX_ON)?;
        self.write8(MONITOR, 0x40 | 0x20 | 0x04)?;
        self.medium(Link { mbps: 1000, full_duplex: true })?;
        self.bus.sleep_ms(100);
        self.write8(UNKNOWN_28, 1)?;

        self.phy_write(MII_ADVERTISE, ADVERTISE_ALL)?;
        self.phy_write(MII_GIGA_CONTROL, GIGA_FULL)?;
        self.phy_write(MII_BMCR, BMCR_NEGOTIATE)
    }

    /// Tells the MAC what the PHY negotiated.
    pub fn medium(&self, l: Link) -> Result<(), Error> {
        let mut m = MEDIUM_ALWAYS | MEDIUM_FLOW | MEDIUM_RECEIVE;
        if l.full_duplex {
            m |= MEDIUM_FULL;
        }
        match l.mbps {
            1000 => m |= MEDIUM_GIGA | MEDIUM_125MHZ,
            100 => m |= MEDIUM_100,
            _ => {}
        }
        self.write16(MEDIUM, m)
    }

    pub fn link(&self) -> Result<Option<Link>, Error> {
        // The first read may still show a link lost in the meantime.
        self.phy_read(MII_BMSR)?;
        let status = self.phy_read(MII_BMSR)?;
        if status & 0x0004 == 0 || status & 0x0020 == 0 {
            return Ok(None);
        }
        let giga = self.phy_read(MII_GIGA_CONTROL)? & (self.phy_read(MII_GIGA_STATUS)? >> 2);
        let common = self.phy_read(MII_ADVERTISE)? & self.phy_read(MII_PARTNER)?;
        let (mbps, full_duplex) = match () {
            _ if giga & GIGA_FULL != 0 => (1000, true),
            _ if giga & GIGA_HALF != 0 => (1000, false),
            _ if common & 0x0100 != 0 => (100, true),
            _ if common & 0x0080 != 0 => (100, false),
            _ if common & 0x0040 != 0 => (10, true),
            _ => (10, false),
        };
        Ok(Some(Link { mbps, full_duplex }))
    }

    pub fn stop(&self) -> Result<(), Error> {
        self.write16(RX_CONTROL, 0)
    }
}

pub fn wrap_frame(frame: &[u8], max_packet: u16) -> Vec<u8> {
    wrap(frame, max_packet, |len| (len as u64).to_le_bytes())
}

/// Where the good frames of a received transfer are. Those of the AX88179
/// have a few more bytes at the end, which the IP length leaves out.
pub fn frames(b: &[u8]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let Some(trailer) = b.len().checked_sub(4).and_then(|at| le32(b, at)) else { return out };
    let (count, headers) = (trailer as usize & 0xFFFF, trailer as usize >> 16);
    let mut at = 0;
    for i in 0..count {
        let Some(h) = le32(&b[..b.len() - 4], headers + 4 * i) else { break };
        let len = h as usize >> 16 & 0x1FFF;
        // Length 0: the AX88179A puts an empty header after each.
        if len == 0 {
            continue;
        }
        if at + len > headers || b[at..].get(..2) != Some(&[0xEE, 0xEE]) {
            break;
        }
        // Not dropped, no CRC error.
        if h & (1 << 31 | 1 << 29) == 0 && len >= 2 + 14 {
            out.push(at + 2..at + len);
        }
        at += (len + 7) & !7;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::RefCell;

    /// Packets as the chip sends them; `dummy` as the AX88179A does.
    fn transfer(packets: &[(&[u8], u32)], dummy: bool) -> Vec<u8> {
        let (mut b, mut h) = (Vec::new(), Vec::new());
        for (p, flags) in packets {
            b.extend_from_slice(&[0xEE, 0xEE]);
            b.extend_from_slice(p);
            h.push((p.len() as u32 + 2) << 16 | flags);
            if dummy {
                h.push(0);
            }
            while b.len() % 8 != 0 {
                b.push(0);
            }
        }
        let t = (b.len() as u32) << 16 | h.len() as u32;
        h.push(t);
        h.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
        b
    }

    #[test]
    fn splits_transfers() {
        let (a, c) = ([1u8; 60], [2u8; 1514]);
        for dummy in [false, true] {
            let t = transfer(&[(&a, 0), (&a, 1 << 29), (&c, 0)], dummy);
            let f = frames(&t);
            assert_eq!(f.len(), 2);
            assert_eq!((&t[f[0].clone()], &t[f[1].clone()]), (&a[..], &c[..]));
            // Whatever is cut or wrong, nothing outside the buffer.
            for n in 0..t.len() {
                frames(&t[..n]);
            }
        }
        assert!(frames(&[0xFF; 64]).is_empty());
    }

    struct Fake(RefCell<([u8; 256], [u16; 32])>);
    impl Bus for Fake {
        fn read(&self, r: u8, v: u16, i: u16, d: &mut [u8]) -> Result<(), Error> {
            let s = self.0.borrow();
            match r {
                PHY => d.copy_from_slice(&s.1[i as usize].to_le_bytes()),
                EEPROM => d.fill(0xFF),
                _ => {
                    assert_eq!(i as usize, d.len());
                    d.copy_from_slice(&s.0[v as usize..][..d.len()]);
                }
            }
            Ok(())
        }
        fn write(&self, r: u8, v: u16, i: u16, d: &[u8]) -> Result<(), Error> {
            let mut s = self.0.borrow_mut();
            match r {
                PHY => s.1[i as usize] = u16::from_le_bytes([d[0], d[1]]),
                _ => {
                    assert_eq!((r, i as usize), (MAC, d.len()));
                    s.0[v as usize..][..d.len()].copy_from_slice(d);
                }
            }
            Ok(())
        }
        fn sleep_ms(&self, _: u32) {}
    }

    #[test]
    fn starts_and_follows_the_link() {
        let a = Asix { bus: Fake(RefCell::new(([0; 256], [0; 32]))) };
        assert!(a.start(&[2; 6]).is_err());
        a.bus.0.borrow_mut().0[USB_UPLINK as usize] = 4;
        a.start(&[2; 6]).unwrap();
        assert_eq!(a.mac().unwrap(), [2; 6]);
        assert_eq!(a.read16(RX_CONTROL).unwrap(), 0x03BA);
        assert_eq!(a.link().unwrap(), None);
        for (partner, giga, link) in [(0x01E1, 0x0800, (1000, true)), (0x01E1, 0, (100, true)), (0x00A1, 0, (100, false)), (0x0061, 0, (10, true))] {
            {
                let mut s = a.bus.0.borrow_mut();
                (s.1[MII_BMSR as usize], s.1[MII_PARTNER as usize], s.1[MII_GIGA_STATUS as usize]) = (0x0024, partner, giga);
            }
            assert_eq!(a.link().unwrap(), Some(Link { mbps: link.0, full_duplex: link.1 }));
        }
    }
}
