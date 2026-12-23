//! Files put into a FAT32 volume that is not justOS's: the EFI system
//! partition Windows made, for installing next to it. Only what that needs:
//! folders and files with short names (8.3, upper case), each file in
//! clusters one after the other (the system slots are written in place by
//! updates, by sector), and taking away what an earlier installation left.
//!
//! Nothing reaches the disk before [`Fat32::flush`]: the table and the
//! folders changed stay in memory, so a plan that does not fit (too little
//! room) changes nothing. Then the tables go first, the folders after, so
//! that no folder ever names clusters the table calls free.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// The unit everything here counts in, also on a volume whose sectors are
/// bigger: `open` turns its numbers into these.
const SECTOR: usize = 512;
const EOC: u32 = 0x0FFF_FFFF;
const MASK: u32 = 0x0FFF_FFFF;
const ATTR_LABEL: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LONG_NAME: u8 = 0x0F;
/// The most FAT read into memory.
const FAT_MAX: u64 = 64 << 20;

/// The volume in units of 512 bytes, from its first.
pub trait Io {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), String>;
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), String>;
}

/// A name as a folder entry holds it: "BOOT    CTL".
pub fn short_name(name: &str) -> Result<[u8; 11], String> {
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    let ok = |s: &str, max: usize| !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok(base, 8) || !(ext.is_empty() || ok(ext, 3)) {
        return Err(format!("{name}: non è un nome breve FAT"));
    }
    let mut out = [b' '; 11];
    for (i, b) in base.bytes().enumerate() {
        out[i] = b.to_ascii_uppercase();
    }
    for (i, b) in ext.bytes().enumerate() {
        out[8 + i] = b.to_ascii_uppercase();
    }
    Ok(out)
}

/// An entry found in a folder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub dir: bool,
    pub cluster: u32,
    pub size: u32,
    /// Its place in the folder, in bytes.
    at: usize,
}

pub struct Fat32<I: Io> {
    io: I,
    /// Sectors per cluster.
    spc: u64,
    fat_lba: u64,
    fat_sectors: u64,
    fats: u64,
    data_lba: u64,
    /// Data clusters: they are numbered from 2 to `clusters + 1`.
    clusters: u32,
    pub root: u32,
    fsinfo: u64,
    fat: Vec<u32>,
    /// Sectors of the table changed.
    dirty: Vec<bool>,
    /// Folder sectors changed, not yet written.
    sectors: BTreeMap<u64, Vec<u8>>,
    /// Date and time for new entries, FAT packed.
    stamp: (u16, u16),
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl<I: Io> Fat32<I> {
    /// Reads the boot sector and the whole first FAT. `stamp`: (date, time)
    /// of the entries made.
    pub fn open(mut io: I, sectors: u64, stamp: (u16, u16)) -> Result<Self, String> {
        let mut b = vec![0u8; SECTOR];
        io.read(0, &mut b)?;
        let bps = le16(&b, 11) as usize;
        // Units in a sector of the volume.
        let per = (bps / SECTOR) as u64;
        let spc = b[13] as u64 * per;
        let reserved = le16(&b, 14) as u64 * per;
        let fats = b[16] as u64;
        let root_entries = le16(&b, 17);
        let total = if le16(&b, 19) != 0 { le16(&b, 19) as u64 } else { le32(&b, 32) as u64 } * per;
        let fat16 = le16(&b, 22);
        let fat_sectors = le32(&b, 36) as u64 * per;
        let root = le32(&b, 44);
        let fsinfo = le16(&b, 48) as u64 * per;
        if b[510] != 0x55 || b[511] != 0xAA || root_entries != 0 || fat16 != 0 || fat_sectors == 0 {
            return Err(String::from("la partizione EFI non è FAT32"));
        }
        if !(SECTOR..=4096).contains(&bps) || !bps.is_power_of_two() {
            return Err(format!("la partizione EFI ha settori da {bps} byte"));
        }
        if spc == 0 || !spc.is_power_of_two() || reserved == 0 || !(1..=2).contains(&fats) || total > sectors {
            return Err(String::from("la partizione EFI ha un settore di avvio non valido"));
        }
        let data_lba = reserved + fats * fat_sectors;
        if data_lba >= total || fat_sectors * SECTOR as u64 > FAT_MAX {
            return Err(String::from("la partizione EFI ha un settore di avvio non valido"));
        }
        let clusters = ((total - data_lba) / spc).min(fat_sectors * (SECTOR as u64 / 4) - 2) as u32;
        if root < 2 || root >= clusters + 2 {
            return Err(String::from("la partizione EFI ha un settore di avvio non valido"));
        }
        let mut raw = vec![0u8; (fat_sectors as usize) * SECTOR];
        for (i, chunk) in raw.chunks_mut(256 * SECTOR).enumerate() {
            io.read(reserved + i as u64 * 256, chunk)?;
        }
        let fat: Vec<u32> = raw.chunks_exact(4).map(|c| le32(c, 0) & MASK).collect();
        Ok(Fat32 {
            io,
            spc,
            fat_lba: reserved,
            fat_sectors,
            fats,
            data_lba,
            clusters,
            root,
            fsinfo: if fsinfo != 0 && fsinfo != 0xFFFF * per && fsinfo < reserved { fsinfo } else { 0 },
            fat,
            dirty: vec![false; fat_sectors as usize],
            sectors: BTreeMap::new(),
            stamp,
        })
    }

    pub fn cluster_bytes(&self) -> u64 {
        self.spc * SECTOR as u64
    }

    /// The first sector of a cluster.
    pub fn lba(&self, cluster: u32) -> u64 {
        self.data_lba + (cluster as u64 - 2) * self.spc
    }

    fn valid(&self, c: u32) -> bool {
        c >= 2 && c < self.clusters + 2
    }

    fn set(&mut self, c: u32, v: u32) {
        self.fat[c as usize] = v;
        self.dirty[c as usize * 4 / SECTOR] = true;
    }

    pub fn free_clusters(&self) -> u32 {
        (2..self.clusters + 2).filter(|&c| self.fat[c as usize] == 0).count() as u32
    }

    /// The clusters of a chain (bounded: a loop ends it).
    fn chain(&self, first: u32) -> Result<Vec<u32>, String> {
        let mut out = Vec::new();
        let mut c = first;
        while self.valid(c) {
            out.push(c);
            if out.len() > self.clusters as usize {
                return Err(String::from("la partizione EFI ha una catena di cluster che gira in tondo"));
            }
            c = self.fat[c as usize];
        }
        Ok(out)
    }

    fn read_sector(&mut self, lba: u64) -> Result<Vec<u8>, String> {
        if let Some(s) = self.sectors.get(&lba) {
            return Ok(s.clone());
        }
        let mut b = vec![0u8; SECTOR];
        self.io.read(lba, &mut b)?;
        Ok(b)
    }

    /// The sectors of a folder, in order.
    fn dir_sectors(&self, cluster: u32) -> Result<Vec<u64>, String> {
        Ok(self.chain(cluster)?.into_iter().flat_map(|c| (0..self.spc).map(move |i| (c, i))).map(|(c, i)| self.lba(c) + i).collect())
    }

    fn read_dir(&mut self, cluster: u32) -> Result<(Vec<u64>, Vec<u8>), String> {
        let lbas = self.dir_sectors(cluster)?;
        let mut bytes = Vec::with_capacity(lbas.len() * SECTOR);
        for &l in &lbas {
            bytes.extend_from_slice(&self.read_sector(l)?);
        }
        Ok((lbas, bytes))
    }

    /// Writes bytes of a folder (in memory, until [`flush`](Self::flush)).
    fn put_dir(&mut self, lbas: &[u64], _bytes: &[u8], at: usize, data: &[u8]) -> Result<(), String> {
        let mut off = at;
        while off < at + data.len() {
            let s = off / SECTOR;
            let mut sector = self.read_sector(lbas[s])?;
            let from = off - s * SECTOR;
            let n = (SECTOR - from).min(at + data.len() - off);
            sector[from..from + n].copy_from_slice(&data[off - at..off - at + n]);
            self.sectors.insert(lbas[s], sector);
            off += n;
        }
        Ok(())
    }

    /// The entry called `name` (a short name) in a folder.
    pub fn find(&mut self, dir: u32, name: &str) -> Result<Option<Entry>, String> {
        let want = short_name(name)?;
        let (_, bytes) = self.read_dir(dir)?;
        for (i, e) in bytes.chunks_exact(32).enumerate() {
            if e[0] == 0 {
                break;
            }
            if e[0] == 0xE5 || e[11] == ATTR_LONG_NAME || e[11] & ATTR_LABEL != 0 {
                continue;
            }
            if e[..11].eq_ignore_ascii_case(&want) {
                let cluster = ((le16(e, 20) as u32) << 16 | le16(e, 26) as u32) & MASK;
                return Ok(Some(Entry { dir: e[11] & ATTR_DIR != 0, cluster, size: le32(e, 28), at: i * 32 }));
            }
        }
        Ok(None)
    }

    /// Follows a path of short names from the root ("EFI/BOOT/BOOTX64.EFI").
    pub fn lookup(&mut self, path: &str) -> Result<Option<Entry>, String> {
        let mut dir = self.root;
        let names: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        for (i, n) in names.iter().enumerate() {
            match self.find(dir, n)? {
                Some(e) if i + 1 == names.len() => return Ok(Some(e)),
                Some(e) if e.dir => dir = e.cluster,
                _ => return Ok(None),
            }
        }
        Ok(None)
    }

    /// The longest run of free clusters (first, length).
    #[allow(dead_code)]
    pub fn largest_run(&self) -> (u32, u32) {
        let mut best = (0, 0);
        let mut c = 2;
        while c < self.clusters + 2 {
            if self.fat[c as usize] != 0 {
                c += 1;
                continue;
            }
            let start = c;
            while c < self.clusters + 2 && self.fat[c as usize] == 0 {
                c += 1;
            }
            if c - start > best.1 {
                best = (start, c - start);
            }
        }
        best
    }

    /// `n` free clusters one after the other, chained: the first.
    fn alloc_run(&mut self, n: u32) -> Option<u32> {
        let mut c = 2;
        while c < self.clusters + 2 {
            if self.fat[c as usize] != 0 {
                c += 1;
                continue;
            }
            let start = c;
            while c < self.clusters + 2 && self.fat[c as usize] == 0 && c - start < n {
                c += 1;
            }
            if c - start == n {
                for k in start..start + n {
                    self.set(k, if k + 1 == start + n { EOC } else { k + 1 });
                }
                return Some(start);
            }
        }
        None
    }

    fn no_room() -> String {
        String::from("nella partizione EFI non c'è abbastanza spazio libero di seguito")
    }

    /// A new entry in a folder: in a free place, or in a cluster added to it.
    fn add_entry(&mut self, dir: u32, entry: &[u8; 32]) -> Result<(), String> {
        let (lbas, bytes) = self.read_dir(dir)?;
        let n = bytes.len() / 32;
        for i in 0..n {
            let first = bytes[i * 32];
            if first == 0xE5 {
                return self.put_dir(&lbas, &bytes, i * 32, entry);
            }
            if first == 0 {
                self.put_dir(&lbas, &bytes, i * 32, entry)?;
                // What follows the end mark need not be zero: the end moves on.
                if i + 1 < n && bytes[(i + 1) * 32] != 0 {
                    self.put_dir(&lbas, &bytes, (i + 1) * 32, &[0])?;
                }
                return Ok(());
            }
        }
        let last = *self.chain(dir)?.last().ok_or_else(Self::no_room)?;
        let c = self.alloc_run(1).ok_or_else(Self::no_room)?;
        self.set(last, c);
        let start = self.lba(c);
        for i in 0..self.spc {
            self.sectors.insert(start + i, vec![0u8; SECTOR]);
        }
        let mut s = vec![0u8; SECTOR];
        s[..32].copy_from_slice(entry);
        self.sectors.insert(start, s);
        Ok(())
    }

    fn entry(&self, name: [u8; 11], attr: u8, cluster: u32, size: u32) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[..11].copy_from_slice(&name);
        e[11] = attr;
        let (date, time) = self.stamp;
        for at in [14, 22] {
            e[at..at + 2].copy_from_slice(&time.to_le_bytes());
        }
        for at in [16, 18, 24] {
            e[at..at + 2].copy_from_slice(&date.to_le_bytes());
        }
        e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        e
    }

    /// A new folder (or the one there): its cluster.
    pub fn mkdir(&mut self, parent: u32, name: &str) -> Result<u32, String> {
        if let Some(e) = self.find(parent, name)? {
            return if e.dir { Ok(e.cluster) } else { Err(format!("{name} c'è già nella partizione EFI, ma non è una cartella")) };
        }
        let c = self.alloc_run(1).ok_or_else(Self::no_room)?;
        let start = self.lba(c);
        for i in 0..self.spc {
            self.sectors.insert(start + i, vec![0u8; SECTOR]);
        }
        let mut s = vec![0u8; SECTOR];
        s[..32].copy_from_slice(&self.entry(*b".          ", ATTR_DIR, c, 0));
        s[32..64].copy_from_slice(&self.entry(*b"..         ", ATTR_DIR, if parent == self.root { 0 } else { parent }, 0));
        self.sectors.insert(start, s);
        self.add_entry(parent, &self.entry(short_name(name)?, ATTR_DIR, c, 0))?;
        Ok(c)
    }

    /// A new file of `size` bytes in clusters one after the other: the
    /// sector its data starts at (the caller writes it there).
    pub fn create(&mut self, parent: u32, name: &str, size: u32) -> Result<u64, String> {
        if self.find(parent, name)?.is_some() {
            return Err(format!("{name} c'è già nella partizione EFI"));
        }
        let n = (size as u64).div_ceil(self.cluster_bytes()).max(1) as u32;
        let c = self.alloc_run(n).ok_or_else(Self::no_room)?;
        self.add_entry(parent, &self.entry(short_name(name)?, ATTR_ARCHIVE, c, size))?;
        Ok(self.lba(c))
    }

    /// Takes away a file or a folder with all it holds (none: nothing).
    pub fn remove(&mut self, parent: u32, name: &str) -> Result<(), String> {
        let Some(e) = self.find(parent, name)? else { return Ok(()) };
        self.remove_entry(parent, e, 0)
    }

    fn remove_entry(&mut self, parent: u32, e: Entry, depth: u32) -> Result<(), String> {
        if depth > 16 {
            return Err(String::from("la partizione EFI ha cartelle troppo annidate"));
        }
        if e.dir && self.valid(e.cluster) {
            let (_, bytes) = self.read_dir(e.cluster)?;
            let mut inner = Vec::new();
            for (i, x) in bytes.chunks_exact(32).enumerate() {
                if x[0] == 0 {
                    break;
                }
                if x[0] == 0xE5 || x[0] == b'.' || x[11] == ATTR_LONG_NAME || x[11] & ATTR_LABEL != 0 {
                    continue;
                }
                let cluster = ((le16(x, 20) as u32) << 16 | le16(x, 26) as u32) & MASK;
                inner.push(Entry { dir: x[11] & ATTR_DIR != 0, cluster, size: le32(x, 28), at: i * 32 });
            }
            for x in inner {
                self.remove_entry(e.cluster, x, depth + 1)?;
            }
        }
        if self.valid(e.cluster) {
            for c in self.chain(e.cluster)? {
                self.set(c, 0);
                // A folder sector changed in memory must not land later on
                // a cluster given to something else.
                let start = self.lba(c);
                let end = start + self.spc;
                self.sectors.retain(|&l, _| l < start || l >= end);
            }
        }
        // The entry, and the long-name entries just before it.
        let (lbas, bytes) = self.read_dir(parent)?;
        let mut at = e.at;
        self.put_dir(&lbas, &bytes, at, &[0xE5])?;
        while at >= 32 && bytes[at - 32 + 11] == ATTR_LONG_NAME && bytes[at - 32] != 0xE5 {
            at -= 32;
            self.put_dir(&lbas, &bytes, at, &[0xE5])?;
        }
        Ok(())
    }

    /// Writes the tables (each copy), the free count, then the folders.
    pub fn flush(&mut self) -> Result<(), String> {
        for s in 0..self.fat_sectors as usize {
            if !self.dirty[s] {
                continue;
            }
            let mut b = vec![0u8; SECTOR];
            self.io.read(self.fat_lba + s as u64, &mut b)?;
            for (k, c) in b.chunks_exact_mut(4).enumerate() {
                let i = s * SECTOR / 4 + k;
                // The top four bits of an entry are kept as they were.
                let v = (le32(c, 0) & !MASK) | (self.fat[i] & MASK);
                c.copy_from_slice(&v.to_le_bytes());
            }
            for f in 0..self.fats {
                self.io.write(self.fat_lba + f * self.fat_sectors + s as u64, &b)?;
            }
            self.dirty[s] = false;
        }
        if self.fsinfo != 0 {
            let mut b = vec![0u8; SECTOR];
            self.io.read(self.fsinfo, &mut b)?;
            if le32(&b, 0) == 0x4161_5252 && le32(&b, 484) == 0x6141_7272 {
                let free = self.free_clusters();
                b[488..492].copy_from_slice(&free.to_le_bytes());
                b[492..496].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
                self.io.write(self.fsinfo, &b)?;
            }
        }
        for (lba, s) in core::mem::take(&mut self.sectors) {
            self.io.write(lba, &s)?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn io(&mut self) -> &mut I {
        &mut self.io
    }
}
