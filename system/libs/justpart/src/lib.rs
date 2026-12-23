//! The partition tables of a disk, read from its sectors: MBR (with the
//! logical partitions of an extended one) and GPT (its checksums checked,
//! from the backup at the end of the disk when the first copy is damaged).
//!
//! Nothing here writes, and nothing trusts what the disk says: numbers out
//! of the disk, chains that loop and tables too large are left out.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// What a partition holds, as its table names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The type byte of an MBR.
    Mbr(u8),
    /// The type GUID of a GPT, as on the disk.
    Gpt([u8; 16]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// The number the partition is known by: 1 to 4 in an MBR, from 5 for
    /// its logical ones, the entry's place in a GPT.
    pub index: usize,
    pub start: u64,
    pub sectors: u64,
    pub kind: Kind,
}

/// Which copy of a GPT was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copy {
    Primary,
    /// The first copy is damaged: the one at the end of the disk.
    Backup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Table {
    Mbr(Vec<Part>),
    Gpt {
        parts: Vec<Part>,
        copy: Copy,
        /// The first and last sectors partitions may use.
        usable: (u64, u64),
    },
    /// The disk says it has a GPT, but no copy of it is sound.
    BadGpt,
}

impl Table {
    pub fn parts(&self) -> &[Part] {
        match self {
            Table::Mbr(parts) | Table::Gpt { parts, .. } => parts,
            Table::BadGpt => &[],
        }
    }

    pub fn is_gpt(&self) -> bool {
        !matches!(self, Table::Mbr(_))
    }

    /// The largest free run of a sound GPT, on 1 MiB bounds: (first sector,
    /// sectors). None: not GPT, its first copy is damaged (it must not be
    /// written), or no free run of at least 1 MiB.
    pub fn free(&self, sector: usize) -> Option<(u64, u64)> {
        let Table::Gpt { parts, copy: Copy::Primary, usable: (first, last) } = self else { return None };
        let end = last.checked_add(1)?;
        let align = ((1usize << 20) / sector).max(1) as u64;
        let mut used: Vec<(u64, u64)> = parts.iter().map(|p| (p.start, p.start + p.sectors)).collect();
        used.sort_unstable();
        used.push((end, end));
        let mut best: Option<(u64, u64)> = None;
        let mut at = *first;
        for (a, b) in used {
            let start = at.div_ceil(align).checked_mul(align)?;
            let len = a.min(end).saturating_sub(start) / align * align;
            if len >= align && best.is_none_or(|(_, l)| len > l) {
                best = Some((start, len));
            }
            at = at.max(b);
        }
        best
    }
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn le64(b: &[u8], o: usize) -> u64 {
    le32(b, o) as u64 | (le32(b, o + 4) as u64) << 32
}

/// The types of an extended partition: DOS's, Windows's (LBA), Linux's.
fn extended(t: u8) -> bool {
    matches!(t, 0x05 | 0x0F | 0x85)
}

/// Logical partitions followed at most in one disk.
const LOGICAL_MAX: usize = 124;
/// The largest GPT entry table read.
const TABLE_MAX: usize = 1 << 20;

/// The four entries of an MBR or EBR: (type, first sector, sectors). None
/// without the signature, or when it is not a table (a FAT or NTFS volume
/// without partitions has code there: its flags are not 0 or 0x80).
fn entries(s: &[u8]) -> Option<[(u8, u64, u64); 4]> {
    if s[510] != 0x55 || s[511] != 0xAA {
        return None;
    }
    let mut out = [(0, 0, 0); 4];
    for (i, o) in out.iter_mut().enumerate() {
        let e = &s[0x1BE + i * 16..0x1CE + i * 16];
        if e[0] & 0x7F != 0 {
            return None;
        }
        *o = (e[4], le32(e, 8) as u64, le32(e, 12) as u64);
    }
    Some(out)
}

/// Reads the partition table of a disk of `sectors` sectors of `sector`
/// bytes; `read(lba, buf)` reads whole sectors. None: no table (an empty
/// disk, or a volume on the whole of it), or the disk does not answer.
pub fn read(sector: usize, sectors: u64, mut read: impl FnMut(u64, &mut [u8]) -> bool) -> Option<Table> {
    if sector < 512 {
        return None;
    }
    let mut s = vec![0u8; sector];
    if !read(0, &mut s) {
        return None;
    }
    let mbr = entries(&s)?;
    if mbr.iter().any(|e| e.0 == 0xEE) {
        return Some(gpt(sector, sectors, &mut read));
    }
    let fits = |start: u64, len: u64| start != 0 && len != 0 && start.checked_add(len).is_some_and(|e| e <= sectors);
    let mut parts = Vec::new();
    for (i, &(t, start, len)) in mbr.iter().enumerate() {
        if t != 0 && !extended(t) && fits(start, len) {
            parts.push(Part { index: i + 1, start, sectors: len, kind: Kind::Mbr(t) });
        }
    }
    // The logical partitions: a chain of sectors like the MBR, each with a
    // partition (from that sector) and the next link (from the extended
    // partition's start).
    let mut index = 5;
    for &(_, base, len) in mbr.iter().filter(|e| extended(e.0) && e.1 != 0) {
        let end = base.saturating_add(len).min(sectors);
        let mut at = base;
        let mut links = 0;
        while at < end && links < LOGICAL_MAX && index < 5 + LOGICAL_MAX {
            if !read(at, &mut s) {
                break;
            }
            let Some(e) = entries(&s) else { break };
            links += 1;
            for &(t, start, len) in e.iter().filter(|e| e.0 != 0 && !extended(e.0) && e.2 != 0) {
                let start = at + start;
                if fits(start, len) && start > at && start + len <= end {
                    parts.push(Part { index, start, sectors: len, kind: Kind::Mbr(t) });
                }
                // Counted even when left out: the others keep their number.
                index += 1;
            }
            match e.iter().find(|e| extended(e.0) && e.1 != 0) {
                // Forward only: a chain that goes back would never end.
                Some(&(_, next, _)) if base + next > at => at = base + next,
                _ => break,
            }
        }
    }
    Some(Table::Mbr(parts))
}

/// The GPT: the copy after the MBR, else the one at the end of the disk (or
/// where the first says, on a disk copied from a smaller one).
fn gpt(sector: usize, sectors: u64, read: &mut impl FnMut(u64, &mut [u8]) -> bool) -> Table {
    if let Some((parts, usable)) = gpt_at(1, sector, sectors, read) {
        return Table::Gpt { parts, copy: Copy::Primary, usable };
    }
    let mut h = vec![0u8; sector];
    let named = (read(1, &mut h) && h.starts_with(b"EFI PART")).then(|| le64(&h, 32));
    for lba in [Some(sectors.saturating_sub(1)), named].into_iter().flatten() {
        if let Some((parts, usable)) = gpt_at(lba, sector, sectors, read) {
            return Table::Gpt { parts, copy: Copy::Backup, usable };
        }
    }
    Table::BadGpt
}

/// The copy whose header is at `lba`, if its checksums are right: its
/// partitions and the sectors they may use.
fn gpt_at(lba: u64, sector: usize, sectors: u64, read: &mut impl FnMut(u64, &mut [u8]) -> bool) -> Option<(Vec<Part>, (u64, u64))> {
    if lba == 0 || lba >= sectors {
        return None;
    }
    let mut h = vec![0u8; sector];
    if !read(lba, &mut h) || !h.starts_with(b"EFI PART") {
        return None;
    }
    let size = le32(&h, 12) as usize;
    if !(92..=sector).contains(&size) || le64(&h, 24) != lba {
        return None;
    }
    let crc = le32(&h, 16);
    h[16..20].fill(0);
    if justzip::crc32(&h[..size]) != crc {
        return None;
    }
    let usable = (le64(&h, 40), le64(&h, 48));
    let (at, count, esize) = (le64(&h, 72), le32(&h, 80) as usize, le32(&h, 84) as usize);
    if !(128..=4096).contains(&esize) || usable.1 < usable.0 || usable.1 >= sectors {
        return None;
    }
    let bytes = count.checked_mul(esize).filter(|&b| b <= TABLE_MAX)?;
    let mut table = vec![0u8; bytes.div_ceil(sector) * sector];
    if at == 0 || at.checked_add((table.len() / sector) as u64)? > sectors || !table.is_empty() && !read(at, &mut table) {
        return None;
    }
    if justzip::crc32(&table[..bytes]) != le32(&h, 88) {
        return None;
    }
    let mut parts = Vec::new();
    for (i, e) in table[..bytes].chunks_exact(esize).enumerate() {
        let mut kind = [0u8; 16];
        kind.copy_from_slice(&e[..16]);
        let (first, last) = (le64(e, 32), le64(e, 40));
        if kind != [0; 16] && first != 0 && last >= first && last < sectors {
            parts.push(Part { index: i + 1, start: first, sectors: last - first + 1, kind: Kind::Gpt(kind) });
        }
    }
    Some((parts, usable))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct D(Vec<u8>, usize);

    impl D {
        fn new(sectors: usize, ss: usize) -> D {
            D(vec![0; sectors * ss], ss)
        }

        fn table(&self) -> Option<Table> {
            super::read(self.1, (self.0.len() / self.1) as u64, |lba, b| {
                let at = lba as usize * self.1;
                self.0.get(at..at + b.len()).map(|s| b.copy_from_slice(s)).is_some()
            })
        }

        fn entry(&mut self, lba: usize, slot: usize, t: u8, start: u32, len: u32) {
            let s = lba * self.1;
            self.0[s + 510..s + 512].copy_from_slice(&[0x55, 0xAA]);
            let e = s + 0x1BE + slot * 16;
            self.0[e + 4] = t;
            self.0[e + 8..e + 12].copy_from_slice(&start.to_le_bytes());
            self.0[e + 12..e + 16].copy_from_slice(&len.to_le_bytes());
        }

        /// Both copies of a GPT with `parts` (first, last).
        fn gpt(&mut self, parts: &[(u64, u64)]) {
            let (ss, n) = (self.1, self.0.len() / self.1);
            self.entry(0, 0, 0xEE, 1, n as u32 - 1);
            let mut t = vec![0u8; 128 * 128];
            for (i, &(a, b)) in parts.iter().enumerate() {
                t[i * 128..i * 128 + 16].fill(i as u8 + 1);
                t[i * 128 + 32..i * 128 + 40].copy_from_slice(&a.to_le_bytes());
                t[i * 128 + 40..i * 128 + 48].copy_from_slice(&b.to_le_bytes());
            }
            let ts = t.len() / ss;
            for (at, other, table) in [(1, n - 1, 2), (n - 1, 1, n - 1 - ts)] {
                let mut h = vec![0u8; 92];
                h[..8].copy_from_slice(b"EFI PART");
                h[8..16].copy_from_slice(&[0, 0, 1, 0, 92, 0, 0, 0]);
                for (o, v) in [(24, at), (32, other), (40, 2 + ts), (48, n - 2 - ts), (72, table)] {
                    h[o..o + 8].copy_from_slice(&(v as u64).to_le_bytes());
                }
                h[80..84].copy_from_slice(&128u32.to_le_bytes());
                h[84..88].copy_from_slice(&128u32.to_le_bytes());
                h[88..92].copy_from_slice(&justzip::crc32(&t).to_le_bytes());
                let c = justzip::crc32(&h);
                h[16..20].copy_from_slice(&c.to_le_bytes());
                self.0[at * ss..at * ss + 92].copy_from_slice(&h);
                self.0[table * ss..table * ss + t.len()].copy_from_slice(&t);
            }
        }
    }

    fn short(t: &Table) -> Vec<(usize, u64, u64)> {
        t.parts().iter().map(|p| (p.index, p.start, p.sectors)).collect()
    }

    #[test]
    fn primaries_and_logicals() {
        let mut d = D::new(4000, 512);
        d.entry(0, 0, 0x83, 100, 200);
        d.entry(0, 1, 0x05, 1000, 2000);
        d.entry(1000, 0, 0x07, 10, 90);
        d.entry(1000, 1, 0x05, 500, 300);
        d.entry(1500, 0, 0x83, 10, 290);
        d.entry(1500, 1, 0x05, 900, 200);
        d.entry(1900, 0, 0x82, 1, 50);
        let t = d.table().unwrap();
        assert_eq!(short(&t), [(1, 100, 200), (5, 1010, 90), (6, 1510, 290), (7, 1901, 50)]);
        assert_eq!(t.parts()[3].kind, Kind::Mbr(0x82));
        assert!(!t.is_gpt() && t.free(512).is_none());
    }

    #[test]
    fn a_chain_that_loops_ends() {
        let mut d = D::new(4000, 512);
        d.entry(0, 0, 0x0F, 1000, 2000);
        d.entry(1000, 0, 0x07, 10, 90);
        d.entry(1000, 1, 0x05, 500, 300);
        d.entry(1500, 0, 0x07, 10, 90);
        d.entry(1500, 1, 0x05, 500, 300);
        assert_eq!(short(&d.table().unwrap()), [(5, 1010, 90), (6, 1510, 90)]);
        // Out of the extended partition, and out of the disk.
        d.entry(1500, 0, 0x07, 10, 1600);
        d.entry(0, 1, 0x83, 3900, 200);
        assert_eq!(short(&d.table().unwrap()), [(5, 1010, 90)]);
    }

    #[test]
    fn no_table() {
        let mut d = D::new(100, 512);
        assert_eq!(d.table(), None);
        // A volume on the whole disk: the signature, but code in the table.
        d.entry(0, 0, 0x83, 10, 20);
        d.0[0x1BE] = 0x65;
        assert_eq!(d.table(), None);
        assert_eq!(D::new(0, 512).table(), None);
    }

    #[test]
    fn gpt_and_its_backup() {
        for ss in [512, 4096] {
            let mut d = D::new(8192, ss);
            d.gpt(&[(2048, 4095), (0, 0), (5000, 5999)]);
            let good = d.table().unwrap();
            assert_eq!(short(&good), [(1, 2048, 2048), (3, 5000, 1000)]);
            assert!(matches!(good, Table::Gpt { copy: Copy::Primary, .. }));
            // A byte of the first table, then of its header.
            for at in [2 * ss + 33, ss + 40] {
                let mut bad = D(d.0.clone(), ss);
                bad.0[at] ^= 1;
                let t = bad.table().unwrap();
                assert!(matches!(t, Table::Gpt { copy: Copy::Backup, .. }));
                assert_eq!(short(&t), short(&good));
                assert_eq!(t.free(ss), None);
            }
            // Copied to a larger disk with the first table damaged.
            let mut big = D(d.0.clone(), ss);
            big.0.resize(9000 * ss, 0);
            big.0[2 * ss + 33] ^= 1;
            assert_eq!(short(&big.table().unwrap()), short(&good));
            // Both damaged.
            d.0[ss + 40] ^= 1;
            let end = d.0.len() - ss + 40;
            d.0[end] ^= 1;
            assert_eq!(d.table(), Some(Table::BadGpt));
        }
    }

    #[test]
    fn free_space() {
        let mut d = D::new(20000, 512);
        d.gpt(&[(2048, 4095), (10000, 11999)]);
        // 12000 -> 12288, the last usable is 20000 - 2 - 32.
        assert_eq!(d.table().unwrap().free(512), Some((12288, 6144)));
        d.gpt(&[(34, 19966)]);
        assert_eq!(d.table().unwrap().free(512), None);
        d.gpt(&[]);
        assert_eq!(d.table().unwrap().free(512), Some((2048, 16384)));
    }

    #[test]
    fn noise_does_not_panic() {
        let mut x = 0x1234_5678u32;
        for round in 0..400 {
            let mut d = D::new(300, 512);
            if round % 2 == 0 {
                d.gpt(&[(100, 200)]);
            }
            for _ in 0..40 {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let at = if round % 4 < 2 { 0x1BE + x as usize % 66 } else { x as usize % 2048 };
                d.0[at] = (x >> 24) as u8;
            }
            d.0[510..512].copy_from_slice(&[0x55, 0xAA]);
            if let Some(t) = d.table() {
                let _ = t.free(512);
            }
        }
    }
}
