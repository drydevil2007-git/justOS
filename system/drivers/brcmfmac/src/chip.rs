//! What is inside a chip: its cores, its memory, its firmware, its NVRAM.

use crate::le32;
use alloc::vec::Vec;

pub const CHIPCOMMON: u16 = 0x800;
pub const INTERNAL_MEM: u16 = 0x80E;
pub const D11: u16 = 0x812;
const PMU: u16 = 0x827;
pub const PCIE2: u16 = 0x83C;
pub const ARM_CR4: u16 = 0x83E;
const GCI: u16 = 0x840;
pub const ARM_CA7: u16 = 0x847;
pub const SYS_MEM: u16 = 0x849;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Core {
    pub id: u16,
    pub rev: u8,
    /// Its registers.
    pub base: u32,
    /// The registers of its wrapper: clock and reset.
    pub wrap: u32,
}

const COMPONENT: u32 = 1;
const MASTER_PORT: u32 = 3;
const ADDRESS: u32 = 5;
const END: u32 = 0xF;

/// The walk through the enumeration ROM, a list of 32-bit descriptors.
struct Erom<F: FnMut(u32) -> u32> {
    read: F,
    at: u32,
    left: u32,
}

impl<F: FnMut(u32) -> u32> Erom<F> {
    /// The next descriptor and its type; the end when the list is too long.
    fn next(&mut self) -> (u32, u32) {
        if self.left == 0 {
            return (END, END);
        }
        self.left -= 1;
        let v = (self.read)(self.at);
        self.at = self.at.wrapping_add(4);
        let t = v & 0xF;
        // An address descriptor's bit 3 says that it is 64 bits wide.
        (v, if t & !8 == ADDRESS { ADDRESS } else { t })
    }

    fn back(&mut self) {
        self.at = self.at.wrapping_sub(4);
    }

    fn skip(&mut self) {
        self.at = self.at.wrapping_add(4);
    }

    /// The registers and the wrapper of the component just read.
    fn addresses(&mut self) -> Option<(u32, u32)> {
        let (_, t) = self.next();
        let wrap_type = match t {
            MASTER_PORT => 3,
            ADDRESS => {
                self.back();
                2
            }
            _ => {
                self.back();
                return None;
            }
        };
        let (mut base, mut wrap) = (0, 0);
        while base == 0 || wrap == 0 {
            let v = loop {
                let (v, t) = self.next();
                match t {
                    ADDRESS => break v,
                    COMPONENT => {
                        self.back();
                        return Some((base, wrap));
                    }
                    END => {
                        self.back();
                        return None;
                    }
                    _ => {}
                }
            };
            if v & 8 != 0 {
                self.skip(); // the high half of the address
            }
            let size = v >> 4 & 3;
            if size == 3 {
                let (s, _) = self.next();
                if s & 8 != 0 {
                    self.skip();
                }
            }
            if size > 1 {
                continue; // only regions of 4 and 8 KiB are registers
            }
            match v >> 6 & 3 {
                0 if base == 0 => base = v & 0xFFFF_F000,
                t if t == wrap_type && wrap == 0 => wrap = v & 0xFFFF_F000,
                _ => {}
            }
        }
        Some((base, wrap))
    }
}

/// The cores the ROM at `at` lists.
pub fn scan_cores(at: u32, read: impl FnMut(u32) -> u32) -> Vec<Core> {
    let mut e = Erom { read, at, left: 1024 };
    let mut out = Vec::new();
    loop {
        let (v, t) = e.next();
        if t == END {
            return out;
        }
        if t != COMPONENT {
            continue;
        }
        let id = (v >> 8 & 0xFFF) as u16;
        let (v, t) = e.next();
        if t == END {
            return out;
        }
        if t != COMPONENT {
            continue;
        }
        let wrappers = (v >> 14 & 0x1F) + (v >> 19 & 0x1F);
        if wrappers == 0 && id != PMU && id != GCI {
            continue;
        }
        if let Some((base, wrap)) = e.addresses() {
            out.push(Core { id, rev: (v >> 24) as u8, base, wrap });
        }
    }
}

/// Where the processor's memory starts, as the card's bus sees it.
pub fn ram_base(chip: u32, rev: u32) -> Option<u32> {
    Some(match chip {
        0x4350 | 0x4354 | 0x4356 | 0x4358 | 0x4371 | 43567 | 43569 | 43570 | 43602 => 0x18_0000,
        0x4365 | 0x4366 | 43465 | 43525 | 43664 | 43666 => 0x20_0000,
        0x4355 | 0x4359 if rev < 9 => 0x18_0000,
        0x4355 | 0x4359 | 0x4364 => 0x16_0000,
        _ => return None,
    })
}

/// The firmware file of a chip, without "brcmfmac" and "-pcie.bin".
pub fn firmware_name(chip: u32, rev: u32) -> Option<&'static str> {
    Some(match chip {
        43602 => "43602",
        43465 | 43664 | 43666 if rev >= 4 => "4366c",
        0x4350 if rev < 8 => "4350c2",
        0x4350 => "4350",
        0x4356 => "4356",
        43567 | 43569 | 43570 => "43570",
        0x4358 => "4358",
        0x4359 => "4359",
        0x4366 if rev >= 4 => "4366c",
        0x4366 => "4366b",
        0x4371 => "4371",
        _ => return None,
    })
}

/// The size of the memory, when the firmware file says it wants another one.
pub fn wanted_ram(fw: &[u8]) -> Option<u32> {
    (fw.len() > 0x74 && le32(fw, 0x6C) == 0x534D_4152).then(|| le32(fw, 0x70))
}

/// The settings file as the firmware wants it at the end of its memory:
/// `key=value` strings, zeros to a multiple of 4, and their length.
pub fn nvram(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut board_rev = false;
    for l in text.split(|&c| c == b'\n' || c == b'\r' || c == 0) {
        let l = l.trim_ascii();
        let Some(eq) = l.iter().position(|&c| c == b'=') else { continue };
        if l[0] == b'#' || eq == 0 || l.starts_with(b"RAW1") {
            continue;
        }
        // A comment may follow the value.
        let end = l.iter().position(|&c| c == b'#').unwrap_or(l.len());
        if end <= eq || l[..eq].iter().any(|c| !c.is_ascii_graphic()) {
            continue;
        }
        let l = l[..end].trim_ascii_end();
        if out.len() + l.len() > 64_000 {
            break;
        }
        board_rev |= l.starts_with(b"boardrev=");
        out.extend_from_slice(l);
        out.push(0);
    }
    if out.is_empty() {
        return out;
    }
    if !board_rev {
        out.extend_from_slice(b"boardrev=0xff\0");
    }
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    let n = (out.len() / 4) as u32;
    out.extend_from_slice(&(!n << 16 | n & 0xFFFF).to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cores_of_a_rom() {
        // Two cores with registers and slave wrapper, one of them with a
        // master wrapper and a large region with a size descriptor, and a
        // component without wrappers in between.
        let rom: [u32; 18] = [
            0x4BF_800_01, // component, chipcommon
            0x2B08_0001,  // rev 43, one slave wrapper
            0x1800_0005,  // slave, 4 KiB
            0x1810_0085,  // slave wrapper
            0x4BF_135_01, // no wrappers: skipped
            0x0000_0001,
            0x4BF_83E_01, // ARM CR4
            0x0500_4001,  // rev 5, one master wrapper
            0x0000_0003,  // master port
            0x0018_0035,  // slave, size in the next word
            0x0008_0001 & !1, // that size
            0x1800_2005,
            0x1810_20C5, // master wrapper
            0x4BF_83C_01, // PCIe
            0x0D08_0001,
            0x1800_3005,
            0x1810_3085,
            0xF,
        ];
        let v = scan_cores(0x1000, |a| rom[((a - 0x1000) / 4) as usize]);
        let c = |id, rev, base, wrap| Core { id, rev, base, wrap };
        assert_eq!(
            v,
            [
                c(CHIPCOMMON, 43, 0x1800_0000, 0x1810_0000),
                c(ARM_CR4, 5, 0x1800_2000, 0x1810_2000),
                c(PCIE2, 13, 0x1800_3000, 0x1810_3000)
            ]
        );
        // A dead card reads all ones, or zeros: the walk ends.
        assert!(scan_cores(0, |_| u32::MAX).is_empty());
        assert!(scan_cores(0, |_| 0).is_empty());
    }

    #[test]
    fn nvram_text() {
        assert!(nvram(b"# nothing\n").is_empty());
        let n = nvram(b"# x\r\nccode=IT\r\nregrev=0 # c\n\nbad line\n=3\n");
        let text = b"ccode=IT\0regrev=0\0boardrev=0xff\0";
        assert_eq!(&n[..text.len()], text);
        assert_eq!(n.len() % 4, 0);
        let words = (n.len() / 4 - 1) as u32;
        assert_eq!(le32(&n, n.len() - 4), !words << 16 | words);
        assert!(n[text.len()..n.len() - 4].iter().all(|&c| c == 0) && n.len() > text.len() + 4);
        assert!(!nvram(b"boardrev=0x1\n").windows(4).any(|w| w == b"0xff"));
    }

    #[test]
    fn memory_and_files() {
        assert_eq!(ram_base(43602, 1), Some(0x18_0000));
        assert_eq!(ram_base(0x4359, 9), Some(0x16_0000));
        assert_eq!(ram_base(0x4352, 1), None);
        assert_eq!(firmware_name(0x4350, 7), Some("4350c2"));
        assert_eq!(firmware_name(0x4366, 4), Some("4366c"));
        let mut fw = alloc::vec![0u8; 0x80];
        assert_eq!(wanted_ram(&fw), None);
        fw[0x6C..0x74].copy_from_slice(&[0x52, 0x41, 0x4D, 0x53, 0, 0, 0x0E, 0]);
        assert_eq!(wanted_ram(&fw), Some(0xE_0000));
    }
}
