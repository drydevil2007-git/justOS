//! FAT12, FAT16, FAT32 and exFAT: the file systems of USB sticks, SD cards,
//! cameras and of disks formatted by Windows or macOS. Reading and writing,
//! with long names.
//!
//! ```text
//! FAT      boot sector · reserved · FAT ×2 · [root folder] · clusters
//! exFAT    boot region ×2 · FAT · clusters (bitmap, upcase table, root...)
//! ```
//!
//! A volume is a [`FatFs`] over a [`BlockDevice`] (4 KiB blocks, as for
//! JustFS); it is a [`justfs::FileSystem`], so the kernel mounts it like
//! any other volume. Nodes have numbers only while the volume is mounted:
//! FAT has no node table, so a node is the place of its entry in its
//! folder, given a number the first time it is met.
//!
//! Times on FAT are the local time of whoever wrote them: they are read and
//! written as UTC. exFAT has a time zone in each entry; justOS writes UTC.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod names;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use justfs::{
    read_bytes, write_bytes, BlockDevice, Clock, DirEntry, Error, Extent, FileSystem, Kind, Node, NodeId, Result, BLOCK_SIZE,
    DIRECT_EXTENTS, ROOT,
};

pub use names::{short_name_for, valid_fat_name};

/// Which FAT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavor {
    Fat12,
    Fat16,
    Fat32,
    ExFat,
}

impl Flavor {
    pub fn name(self) -> &'static str {
        match self {
            Flavor::Fat12 => "FAT12",
            Flavor::Fat16 => "FAT16",
            Flavor::Fat32 => "FAT32",
            Flavor::ExFat => "exFAT",
        }
    }

    /// The FAT value from which a cluster is the last of its chain.
    fn end(self) -> u32 {
        match self {
            Flavor::Fat12 => 0xFF8,
            Flavor::Fat16 => 0xFFF8,
            Flavor::Fat32 => 0x0FFF_FFF8,
            Flavor::ExFat => 0xFFFF_FFF8,
        }
    }

    /// The value written to end a chain.
    fn eoc(self) -> u32 {
        match self {
            Flavor::Fat12 => 0xFFF,
            Flavor::Fat16 => 0xFFFF,
            Flavor::Fat32 => 0x0FFF_FFFF,
            Flavor::ExFat => 0xFFFF_FFFF,
        }
    }
}

/// What a boot sector holds, if it is FAT's or exFAT's.
pub fn probe(sector0: &[u8]) -> Option<Flavor> {
    Geo::parse(sector0).ok().map(|g| g.flavor)
}

const ATTR_READONLY: u8 = 0x01;
const ATTR_HIDDEN: u8 = 0x02;
const ATTR_SYSTEM: u8 = 0x04;
const ATTR_LABEL: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LFN: u8 = 0x0F;

const ENTRY: usize = 32;

/// Where things are, in bytes from the start of the volume.
#[derive(Clone, Debug)]
struct Geo {
    flavor: Flavor,
    cluster: u32,
    /// The first FAT, its size, how many there are.
    fat: u64,
    fat_size: u64,
    fats: u32,
    /// FAT12/16: the root folder's fixed area and its size.
    root_area: u64,
    root_size: u64,
    /// FAT32 and exFAT: the root folder's first cluster.
    root_cluster: u32,
    /// Cluster 2.
    heap: u64,
    /// Clusters 2..2+clusters exist.
    clusters: u32,
    /// FAT32: the FSInfo sector (0: none).
    fsinfo: u64,
    /// The label in the boot sector (FAT).
    boot_label: String,
}

impl Geo {
    fn parse(b: &[u8]) -> Result<Geo> {
        if b.len() < 512 || b[510] != 0x55 || b[511] != 0xAA {
            return Err(Error::Corrupt);
        }
        if &b[3..11] == b"EXFAT   " {
            return Geo::parse_exfat(b);
        }
        let sector = le16(b, 11) as u32;
        let per_cluster = b[13] as u32;
        if !matches!(sector, 512 | 1024 | 2048 | 4096) || !per_cluster.is_power_of_two() || b[0] != 0xEB && b[0] != 0xE9 {
            return Err(Error::Corrupt);
        }
        let reserved = le16(b, 14) as u64;
        let fats = b[16] as u32;
        let root_entries = le16(b, 17) as u64;
        let total = match le16(b, 19) {
            0 => le32(b, 32) as u64,
            n => n as u64,
        };
        let fat_sectors = match le16(b, 22) {
            0 => le32(b, 36) as u64,
            n => n as u64,
        };
        if reserved == 0 || fats == 0 || fats > 4 || fat_sectors == 0 || total == 0 {
            return Err(Error::Corrupt);
        }
        let s = sector as u64;
        let root_sectors = (root_entries * 32).div_ceil(s);
        let first_data = reserved + fats as u64 * fat_sectors + root_sectors;
        if first_data >= total {
            return Err(Error::Corrupt);
        }
        let clusters = ((total - first_data) / per_cluster as u64) as u32;
        let flavor = if clusters < 4085 {
            Flavor::Fat12
        } else if clusters < 65525 {
            Flavor::Fat16
        } else {
            Flavor::Fat32
        };
        if (flavor == Flavor::Fat32) != (root_entries == 0) {
            return Err(Error::Corrupt);
        }
        let ext = if flavor == Flavor::Fat32 { 64 } else { 36 };
        let label = if b[ext + 2] == 0x29 { trim_label(&b[ext + 7..ext + 18]) } else { String::new() };
        let fsinfo = if flavor == Flavor::Fat32 { le16(b, 48) as u64 } else { 0 };
        // The FAT must have room for every cluster.
        let need = match flavor {
            Flavor::Fat12 => (clusters as u64 + 2) * 3 / 2,
            Flavor::Fat16 => (clusters as u64 + 2) * 2,
            _ => (clusters as u64 + 2) * 4,
        };
        if need > fat_sectors * s {
            return Err(Error::Corrupt);
        }
        Ok(Geo {
            flavor,
            cluster: sector * per_cluster,
            fat: reserved * s,
            fat_size: fat_sectors * s,
            fats,
            root_area: (reserved + fats as u64 * fat_sectors) * s,
            root_size: root_entries * 32,
            root_cluster: if flavor == Flavor::Fat32 { le32(b, 44) } else { 0 },
            heap: first_data * s,
            clusters,
            fsinfo: if fsinfo != 0 && fsinfo != 0xFFFF { fsinfo * s } else { 0 },
            boot_label: label,
        })
    }

    fn parse_exfat(b: &[u8]) -> Result<Geo> {
        let sector_shift = b[108] as u32;
        let cluster_shift = b[109] as u32;
        if !(9..=12).contains(&sector_shift) || sector_shift + cluster_shift > 25 || b[110] == 0 || b[110] > 2 {
            return Err(Error::Corrupt);
        }
        let sector = 1u32 << sector_shift;
        let s = sector as u64;
        let fat_offset = le32(b, 80) as u64;
        let fat_length = le32(b, 84) as u64;
        let heap = le32(b, 88) as u64;
        let clusters = le32(b, 92);
        let root = le32(b, 96);
        if fat_offset == 0 || heap == 0 || clusters == 0 || root < 2 || fat_length * s < (clusters as u64 + 2) * 4 {
            return Err(Error::Corrupt);
        }
        Ok(Geo {
            flavor: Flavor::ExFat,
            cluster: sector << cluster_shift,
            fat: fat_offset * s,
            fat_size: fat_length * s,
            // The second FAT of TexFAT is not kept in step: only the first.
            fats: 1,
            root_area: 0,
            root_size: 0,
            root_cluster: root,
            heap: heap * s,
            clusters,
            fsinfo: 0,
            boot_label: String::new(),
        })
    }

    fn offset(&self, cluster: u32) -> u64 {
        self.heap + (cluster as u64 - 2) * self.cluster as u64
    }

    fn valid(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster - 2 < self.clusters
    }
}

fn trim_label(b: &[u8]) -> String {
    let s: String = b.iter().map(|&c| names::cp437(c)).collect();
    let s = s.trim_end();
    if s == "NO NAME" {
        String::new()
    } else {
        String::from(s)
    }
}

/// A node: where its entry is and what it says.
#[derive(Clone, Debug)]
struct Info {
    parent: NodeId,
    /// Byte offset of the first entry of its set in the parent's contents
    /// (`u64::MAX` for the root).
    at: u64,
    /// Entries in the set (FAT: long-name entries and the short one;
    /// exFAT: the file entry and its secondaries).
    slots: u32,
    first: u32,
    /// exFAT: clusters one after the other, not in the FAT.
    contiguous: bool,
    size: u64,
    /// exFAT: the bytes written; beyond, zeros.
    valid: u64,
    attr: u8,
    created: u64,
    modified: u64,
}

impl Info {
    fn is_dir(&self) -> bool {
        self.attr & ATTR_DIR != 0
    }
}

/// An entry set found in a folder.
#[derive(Clone, Debug)]
struct Found {
    name: String,
    /// FAT: the 8.3 name as stored.
    short: [u8; 11],
    info: Info,
}

pub struct FatFs<D: BlockDevice> {
    dev: D,
    geo: Geo,
    label: String,
    /// One bit per cluster (bit 0 is cluster 2): in use.
    used: Vec<u8>,
    free: u32,
    /// Where to look for a free cluster first.
    hint: u32,
    /// exFAT: the clusters of the allocation bitmap, and the upcase table.
    bitmap_clusters: Vec<u32>,
    upcase: Vec<u16>,
    nodes: Vec<Option<Info>>,
    by_place: BTreeMap<(NodeId, u64), NodeId>,
    /// The last folder read, as entries.
    listing: Option<(NodeId, Vec<Found>)>,
    /// The cluster reached last when walking a node's chain: (node, index,
    /// cluster).
    pos: (NodeId, u32, u32),
    /// The FAT block read last.
    fat_block: Option<(u64, alloc::boxed::Box<[u8; BLOCK_SIZE]>)>,
    clock: &'static dyn Clock,
    read_only: bool,
}

impl<D: BlockDevice> FatFs<D> {
    pub fn mount(mut dev: D, clock: &'static dyn Clock) -> Result<FatFs<D>> {
        let mut boot = [0u8; 512];
        read_bytes(&mut dev, 0, &mut boot)?;
        let geo = Geo::parse(&boot)?;
        let end = geo.heap + geo.clusters as u64 * geo.cluster as u64;
        if end > dev.block_count() * BLOCK_SIZE as u64 + BLOCK_SIZE as u64 {
            return Err(Error::Corrupt);
        }
        let read_only = dev.read_only();
        let root = Info {
            parent: ROOT,
            at: u64::MAX,
            slots: 0,
            first: geo.root_cluster,
            contiguous: false,
            size: 0,
            valid: 0,
            attr: ATTR_DIR,
            created: 0,
            modified: 0,
        };
        let mut fs = FatFs {
            dev,
            label: geo.boot_label.clone(),
            used: vec![0; (geo.clusters as usize).div_ceil(8)],
            free: 0,
            hint: 2,
            bitmap_clusters: Vec::new(),
            upcase: Vec::new(),
            nodes: vec![None, Some(root)],
            by_place: BTreeMap::new(),
            listing: None,
            pos: (0, 0, 0),
            fat_block: None,
            clock,
            read_only,
            geo,
        };
        if fs.geo.flavor == Flavor::ExFat {
            fs.load_exfat()?;
        } else {
            fs.load_fat()?;
        }
        Ok(fs)
    }

    pub fn flavor(&self) -> Flavor {
        self.geo.flavor
    }

    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }

    /// FAT: which clusters are used comes from the FAT; the label from the
    /// root folder.
    fn load_fat(&mut self) -> Result<()> {
        let n = self.geo.clusters;
        let bytes = match self.geo.flavor {
            Flavor::Fat12 => (n as u64 + 2) * 3 / 2 + 1,
            Flavor::Fat16 => (n as u64 + 2) * 2,
            _ => (n as u64 + 2) * 4,
        };
        let mut fat = vec![0u8; 64 * 1024];
        let mut free = 0;
        let mut c = 2u32;
        // Read the FAT in pieces, keeping a 12-bit entry that straddles two.
        let mut base = 0u64;
        while c < n + 2 {
            let len = (bytes - base).min(fat.len() as u64) as usize;
            read_bytes(&mut self.dev, self.geo.fat + base, &mut fat[..len])?;
            loop {
                if c >= n + 2 {
                    break;
                }
                let (at, width) = match self.geo.flavor {
                    Flavor::Fat12 => (c as u64 * 3 / 2, 2),
                    Flavor::Fat16 => (c as u64 * 2, 2),
                    _ => (c as u64 * 4, 4),
                };
                if at + width > base + len as u64 {
                    break;
                }
                let i = (at - base) as usize;
                let v = match self.geo.flavor {
                    Flavor::Fat12 => {
                        let w = le16(&fat, i) as u32;
                        if c & 1 == 0 {
                            w & 0xFFF
                        } else {
                            w >> 4
                        }
                    }
                    Flavor::Fat16 => le16(&fat, i) as u32,
                    _ => le32(&fat, i) & 0x0FFF_FFFF,
                };
                if v == 0 {
                    free += 1;
                } else {
                    set_bit(&mut self.used, (c - 2) as usize, true);
                }
                c += 1;
            }
            // Go on from the entry that did not fit.
            base = match self.geo.flavor {
                Flavor::Fat12 => c as u64 * 3 / 2,
                Flavor::Fat16 => c as u64 * 2,
                _ => c as u64 * 4,
            };
        }
        self.free = free;
        if let Some(label) = self.root_label()? {
            self.label = label;
        }
        Ok(())
    }

    /// The label entry of a FAT root folder.
    fn root_label(&mut self) -> Result<Option<String>> {
        let data = self.dir_bytes(ROOT)?;
        for e in data.chunks_exact(ENTRY) {
            if e[0] == 0 {
                break;
            }
            if e[0] != 0xE5 && e[11] & 0x3F != ATTR_LFN && e[11] & ATTR_LABEL != 0 {
                return Ok(Some(trim_label(&e[..11])));
            }
        }
        Ok(None)
    }

    /// exFAT: the allocation bitmap, the upcase table and the label are
    /// entries of the root folder.
    fn load_exfat(&mut self) -> Result<()> {
        let data = self.dir_bytes(ROOT)?;
        let mut bitmap = None;
        let mut upcase = None;
        for e in data.chunks_exact(ENTRY) {
            match e[0] {
                0 => break,
                0x81 if e[1] & 1 == 0 => bitmap = Some((le32(e, 20), le64(e, 24))),
                0x82 => upcase = Some((le32(e, 20), le64(e, 24))),
                0x83 => {
                    let n = (e[1] as usize).min(11);
                    let units: Vec<u16> = (0..n).map(|i| le16(e, 2 + i * 2)).collect();
                    self.label = String::from_utf16_lossy(&units);
                }
                _ => {}
            }
        }
        let (first, len) = bitmap.ok_or(Error::Corrupt)?;
        if len < (self.geo.clusters as u64).div_ceil(8) {
            return Err(Error::Corrupt);
        }
        self.bitmap_clusters = self.chain(first, false, len)?;
        let mut bits = vec![0u8; self.used.len()];
        let cs = self.geo.cluster as usize;
        if self.bitmap_clusters.len() < bits.len().div_ceil(cs) {
            return Err(Error::Corrupt);
        }
        for (i, piece) in bits.chunks_mut(cs).enumerate() {
            let at = self.geo.offset(self.bitmap_clusters[i]);
            read_bytes(&mut self.dev, at, piece)?;
        }
        // Bits past the last cluster are not clusters.
        let tail = self.geo.clusters as usize % 8;
        if tail != 0 {
            if let Some(last) = bits.last_mut() {
                *last &= (1u8 << tail) - 1;
            }
        }
        self.free = self.geo.clusters - bits.iter().map(|b| b.count_ones()).sum::<u32>();
        self.used = bits;
        if let Some((first, len)) = upcase {
            if len > 256 * 1024 {
                return Err(Error::Corrupt);
            }
            let clusters = self.chain(first, false, len)?;
            let mut raw = vec![0u8; len as usize];
            if clusters.len() < raw.len().div_ceil(cs) {
                return Err(Error::Corrupt);
            }
            for (i, piece) in raw.chunks_mut(cs).enumerate() {
                let at = self.geo.offset(clusters[i]);
                read_bytes(&mut self.dev, at, piece)?;
            }
            self.upcase = names::expand_upcase(&raw);
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // The FAT

    fn fat_entry(&mut self, c: u32) -> Result<u32> {
        let (at, width) = self.fat_place(c);
        let mut b = [0u8; 4];
        self.fat_read(at, &mut b[..width])?;
        Ok(match self.geo.flavor {
            Flavor::Fat12 => {
                let w = u16::from_le_bytes([b[0], b[1]]) as u32;
                if c & 1 == 0 {
                    w & 0xFFF
                } else {
                    w >> 4
                }
            }
            Flavor::Fat16 => u16::from_le_bytes([b[0], b[1]]) as u32,
            Flavor::Fat32 => u32::from_le_bytes(b) & 0x0FFF_FFFF,
            Flavor::ExFat => u32::from_le_bytes(b),
        })
    }

    fn set_fat_entry(&mut self, c: u32, v: u32) -> Result<()> {
        let (at, width) = self.fat_place(c);
        let mut b = [0u8; 4];
        self.fat_read(at, &mut b[..width])?;
        match self.geo.flavor {
            Flavor::Fat12 => {
                let w = u16::from_le_bytes([b[0], b[1]]);
                let w = if c & 1 == 0 { (w & 0xF000) | (v as u16 & 0xFFF) } else { (w & 0x000F) | ((v as u16) << 4) };
                b[..2].copy_from_slice(&w.to_le_bytes());
            }
            Flavor::Fat16 => b[..2].copy_from_slice(&(v as u16).to_le_bytes()),
            Flavor::Fat32 => {
                let keep = u32::from_le_bytes(b) & 0xF000_0000;
                b.copy_from_slice(&(keep | (v & 0x0FFF_FFFF)).to_le_bytes());
            }
            Flavor::ExFat => b.copy_from_slice(&v.to_le_bytes()),
        }
        for i in 0..self.geo.fats as u64 {
            write_bytes(&mut self.dev, self.geo.fat + i * self.geo.fat_size + at, &b[..width])?;
        }
        // The copy of the block kept here is stale now.
        self.fat_block = None;
        Ok(())
    }

    /// Byte offset in the FAT and width of a cluster's entry.
    fn fat_place(&self, c: u32) -> (u64, usize) {
        match self.geo.flavor {
            Flavor::Fat12 => (c as u64 * 3 / 2, 2),
            Flavor::Fat16 => (c as u64 * 2, 2),
            _ => (c as u64 * 4, 4),
        }
    }

    /// Reads from the first FAT through a block kept here (chains are
    /// walked an entry at a time).
    fn fat_read(&mut self, at: u64, out: &mut [u8]) -> Result<()> {
        let abs = self.geo.fat + at;
        let block = abs / BLOCK_SIZE as u64;
        let within = (abs % BLOCK_SIZE as u64) as usize;
        if within + out.len() > BLOCK_SIZE {
            return read_bytes(&mut self.dev, abs, out);
        }
        if self.fat_block.as_ref().is_none_or(|(b, _)| *b != block) {
            let mut data = alloc::boxed::Box::new([0u8; BLOCK_SIZE]);
            self.dev.read_block(block, &mut data)?;
            self.fat_block = Some((block, data));
        }
        let (_, data) = self.fat_block.as_ref().unwrap();
        out.copy_from_slice(&data[within..within + out.len()]);
        Ok(())
    }

    /// The clusters of a chain (`len` bytes long if it is contiguous; a
    /// FAT chain ends where the FAT says, at most `len` if not 0).
    fn chain(&mut self, first: u32, contiguous: bool, len: u64) -> Result<Vec<u32>> {
        let mut out = Vec::new();
        if first == 0 {
            return Ok(out);
        }
        let want = u32::try_from(len.div_ceil(self.geo.cluster as u64)).map_err(|_| Error::Corrupt)?;
        if contiguous {
            let last = first.checked_add(want.max(1) - 1).ok_or(Error::Corrupt)?;
            if !self.geo.valid(first) || !self.geo.valid(last) {
                return Err(Error::Corrupt);
            }
            return Ok((0..want).map(|i| first + i).collect());
        }
        let mut c = first;
        loop {
            if !self.geo.valid(c) || out.len() > self.geo.clusters as usize {
                return Err(Error::Corrupt);
            }
            out.push(c);
            if len != 0 && out.len() as u32 >= want {
                break;
            }
            let next = self.fat_entry(c)?;
            if next >= self.geo.flavor.end() {
                break;
            }
            c = next;
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Free clusters

    fn is_used(&self, c: u32) -> bool {
        bit(&self.used, (c - 2) as usize)
    }

    fn mark(&mut self, c: u32, used: bool) -> Result<()> {
        let i = (c - 2) as usize;
        if bit(&self.used, i) == used {
            return Ok(());
        }
        set_bit(&mut self.used, i, used);
        if used {
            self.free -= 1;
        } else {
            self.free += 1;
        }
        if self.geo.flavor == Flavor::ExFat {
            let byte = i / 8;
            let cs = self.geo.cluster as usize;
            let at = self.geo.offset(self.bitmap_clusters[byte / cs]) + (byte % cs) as u64;
            let v = [self.used[byte]];
            write_bytes(&mut self.dev, at, &v)?;
        }
        Ok(())
    }

    /// Finds `n` free clusters, after `after` if it can (to keep a file in
    /// one piece), and marks them used. FAT entries are not written here.
    fn take(&mut self, n: u32, after: Option<u32>) -> Result<Vec<u32>> {
        if n > self.free {
            return Err(Error::NoSpace);
        }
        let mut out = Vec::with_capacity(n as usize);
        let total = self.geo.clusters;
        let start = after.map(|c| c + 1).filter(|&c| self.geo.valid(c)).unwrap_or(self.hint);
        let mut c = start;
        let mut seen = 0;
        while (out.len() as u32) < n && seen < total {
            if !self.geo.valid(c) {
                c = 2;
            }
            if !self.is_used(c) {
                out.push(c);
            }
            c += 1;
            seen += 1;
        }
        if (out.len() as u32) < n {
            return Err(Error::NoSpace);
        }
        for &c in &out {
            self.mark(c, true)?;
        }
        self.hint = c;
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Nodes

    fn info(&self, id: NodeId) -> Result<Info> {
        self.nodes.get(id as usize).and_then(|n| n.clone()).ok_or(Error::NotFound)
    }

    fn put_info(&mut self, id: NodeId, info: Info) {
        self.nodes[id as usize] = Some(info);
    }

    /// The node of an entry found in a folder (numbered now if it was not).
    fn id_for(&mut self, dir: NodeId, found: &Found) -> NodeId {
        if let Some(&id) = self.by_place.get(&(dir, found.info.at)) {
            return id;
        }
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Some(found.info.clone()));
        self.by_place.insert((dir, found.info.at), id);
        id
    }

    /// The size of a node's contents as stored: a FAT folder has none
    /// written, its chain says.
    fn length(&mut self, id: NodeId, info: &Info) -> Result<u64> {
        if !info.is_dir() || self.geo.flavor == Flavor::ExFat && id != ROOT {
            return Ok(info.size);
        }
        if id == ROOT && info.first == 0 {
            return Ok(self.geo.root_size);
        }
        Ok(self.chain(info.first, false, 0)?.len() as u64 * self.geo.cluster as u64)
    }

    /// The cluster holding the `index`-th cluster of a node.
    fn cluster_at(&mut self, id: NodeId, info: &Info, index: u32) -> Result<u32> {
        if info.first == 0 || !self.geo.valid(info.first) {
            return Err(Error::Corrupt);
        }
        if info.contiguous {
            let c = info.first.checked_add(index).ok_or(Error::Corrupt)?;
            if !self.geo.valid(c) {
                return Err(Error::Corrupt);
            }
            return Ok(c);
        }
        let (mut i, mut c) =
            if self.pos.0 == id && self.pos.1 <= index && self.pos.2 != 0 { (self.pos.1, self.pos.2) } else { (0, info.first) };
        while i < index {
            let next = self.fat_entry(c)?;
            if next >= self.geo.flavor.end() || !self.geo.valid(next) {
                return Err(Error::Corrupt);
            }
            c = next;
            i += 1;
        }
        self.pos = (id, index, c);
        Ok(c)
    }

    /// Reads a node's contents as they are on the disk (up to `len`).
    fn read_raw(&mut self, id: NodeId, info: &Info, offset: u64, buf: &mut [u8]) -> Result<()> {
        if id == ROOT && info.first == 0 {
            return read_bytes(&mut self.dev, self.geo.root_area + offset, buf);
        }
        let cs = self.geo.cluster as u64;
        let mut done = 0;
        while done < buf.len() {
            let at = offset + done as u64;
            let c = self.cluster_at(id, info, (at / cs) as u32)?;
            let within = at % cs;
            let n = ((cs - within) as usize).min(buf.len() - done);
            read_bytes(&mut self.dev, self.geo.offset(c) + within, &mut buf[done..done + n])?;
            done += n;
        }
        Ok(())
    }

    /// Writes within a node's clusters (they must be there).
    fn write_raw(&mut self, id: NodeId, info: &Info, offset: u64, data: &[u8]) -> Result<()> {
        if id == ROOT && info.first == 0 {
            if offset + data.len() as u64 > self.geo.root_size {
                return Err(Error::NoSpace);
            }
            return write_bytes(&mut self.dev, self.geo.root_area + offset, data);
        }
        let cs = self.geo.cluster as u64;
        let mut done = 0;
        while done < data.len() {
            let at = offset + done as u64;
            let c = self.cluster_at(id, info, (at / cs) as u32)?;
            let within = at % cs;
            let n = ((cs - within) as usize).min(data.len() - done);
            write_bytes(&mut self.dev, self.geo.offset(c) + within, &data[done..done + n])?;
            done += n;
        }
        Ok(())
    }

    /// Gives a node `want` clusters (taking or freeing at the end of its
    /// chain). New clusters are not cleared.
    fn resize(&mut self, id: NodeId, info: &mut Info, want: u32) -> Result<()> {
        self.pos = (0, 0, 0);
        let have = if info.first == 0 {
            0
        } else if info.contiguous {
            info.size.div_ceil(self.geo.cluster as u64) as u32
        } else {
            self.chain(info.first, false, 0)?.len() as u32
        };
        let _ = id;
        if want == have {
            return Ok(());
        }
        let exfat = self.geo.flavor == Flavor::ExFat;
        if want < have {
            if info.contiguous {
                for c in info.first + want..info.first + have {
                    self.mark(c, false)?;
                }
            } else {
                let chain = self.chain(info.first, false, 0)?;
                if want > 0 {
                    let eoc = self.geo.flavor.eoc();
                    self.set_fat_entry(chain[want as usize - 1], eoc)?;
                }
                for &c in &chain[want as usize..] {
                    if !exfat {
                        self.set_fat_entry(c, 0)?;
                    }
                    self.mark(c, false)?;
                }
            }
            if want == 0 {
                info.first = 0;
                info.contiguous = false;
            }
            return Ok(());
        }
        // Growing.
        let more = want - have;
        if have == 0 {
            let new = self.take(more, None)?;
            let one_piece = new.windows(2).all(|w| w[1] == w[0] + 1);
            info.first = new[0];
            if exfat && one_piece {
                info.contiguous = true;
            } else {
                info.contiguous = false;
                self.link(&new)?;
            }
            return Ok(());
        }
        let last = if info.contiguous { info.first + have - 1 } else { *self.chain(info.first, false, 0)?.last().unwrap() };
        // A contiguous exFAT file stays so if the clusters after it are free.
        if info.contiguous {
            let free_after = (1..=more).all(|i| self.geo.valid(last + i) && !self.is_used(last + i));
            if free_after {
                for i in 1..=more {
                    self.mark(last + i, true)?;
                }
                return Ok(());
            }
            // Otherwise it gets a FAT chain from now on.
            let old: Vec<u32> = (info.first..info.first + have).collect();
            self.link(&old)?;
            info.contiguous = false;
        }
        let new = self.take(more, Some(last))?;
        self.set_fat_entry(last, new[0])?;
        self.link(&new)
    }

    /// Links clusters into a chain in the FAT, the last one ending it.
    fn link(&mut self, clusters: &[u32]) -> Result<()> {
        for w in clusters.windows(2) {
            self.set_fat_entry(w[0], w[1])?;
        }
        let eoc = self.geo.flavor.eoc();
        self.set_fat_entry(*clusters.last().unwrap(), eoc)
    }

    fn zero_clusters(&mut self, id: NodeId, info: &Info, from: u32, to: u32) -> Result<()> {
        let zero = vec![0u8; self.geo.cluster as usize];
        for i in from..to {
            let c = self.cluster_at(id, info, i)?;
            write_bytes(&mut self.dev, self.geo.offset(c), &zero)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Folders

    fn dir_bytes(&mut self, dir: NodeId) -> Result<Vec<u8>> {
        let info = self.info(dir)?;
        if !info.is_dir() {
            return Err(Error::NotDir);
        }
        let len = self.length(dir, &info)?;
        let mut data = vec![0u8; len as usize];
        self.read_raw(dir, &info, 0, &mut data)?;
        Ok(data)
    }

    /// The entry sets of a folder.
    fn entries(&mut self, dir: NodeId) -> Result<Vec<Found>> {
        if let Some((d, list)) = &self.listing {
            if *d == dir {
                return Ok(list.clone());
            }
        }
        let data = self.dir_bytes(dir)?;
        let list = if self.geo.flavor == Flavor::ExFat { names::parse_exfat(&data, dir) } else { names::parse_fat(&data, dir) };
        self.listing = Some((dir, list.clone()));
        Ok(list)
    }

    fn find_entry(&mut self, dir: NodeId, name: &str) -> Result<(NodeId, Found)> {
        let list = self.entries(dir)?;
        let found = list.into_iter().find(|f| self.same(&f.name, name)).ok_or(Error::NotFound)?;
        Ok((self.id_for(dir, &found), found))
    }

    fn same(&self, a: &str, b: &str) -> bool {
        names::same_name(a, b, &self.upcase)
    }

    /// Writes an entry set into a folder, in the first run of free entries
    /// long enough (growing the folder if there is none); returns where.
    fn insert(&mut self, dir: NodeId, set: &[u8]) -> Result<u64> {
        self.listing = None;
        let data = self.dir_bytes(dir)?;
        let need = set.len() / ENTRY;
        let exfat = self.geo.flavor == Flavor::ExFat;
        let mut run = 0;
        let mut place = None;
        let mut ended = false;
        for (i, e) in data.chunks_exact(ENTRY).enumerate() {
            ended |= e[0] == 0;
            let free = ended || if exfat { e[0] & 0x80 == 0 } else { e[0] == 0xE5 };
            run = if free { run + 1 } else { 0 };
            if run == need {
                place = Some((i + 1 - need) * ENTRY);
                break;
            }
        }
        let mut info = self.info(dir)?;
        let at = match place {
            Some(at) => at as u64,
            None => {
                if dir == ROOT && info.first == 0 {
                    return Err(Error::NoSpace); // the fixed root of FAT12/16
                }
                let at = (data.len() / ENTRY - run) * ENTRY;
                let cs = self.geo.cluster as u64;
                let have = (data.len() as u64).div_ceil(cs) as u32;
                let want = (at as u64 + set.len() as u64).div_ceil(cs) as u32;
                self.resize(dir, &mut info, want)?;
                self.zero_clusters(dir, &info, have, want)?;
                if exfat && dir != ROOT {
                    info.size = want as u64 * cs;
                    info.valid = info.size;
                    self.put_info(dir, info.clone());
                    self.store(dir)?;
                } else {
                    self.put_info(dir, info.clone());
                }
                at as u64
            }
        };
        self.write_raw(dir, &info, at, set)?;
        Ok(at)
    }

    /// Marks an entry set free.
    fn delete_set(&mut self, dir: NodeId, at: u64, slots: u32) -> Result<()> {
        self.listing = None;
        let info = self.info(dir)?;
        let mut set = vec![0u8; slots as usize * ENTRY];
        self.read_raw(dir, &info, at, &mut set)?;
        for e in set.chunks_exact_mut(ENTRY) {
            if self.geo.flavor == Flavor::ExFat {
                e[0] &= 0x7F;
            } else {
                e[0] = 0xE5;
            }
        }
        self.write_raw(dir, &info, at, &set)
    }

    /// Writes a node's size, clusters and times back into its entry.
    fn store(&mut self, id: NodeId) -> Result<()> {
        if id == ROOT {
            return Ok(());
        }
        self.listing = None;
        let info = self.info(id)?;
        let parent = self.info(info.parent)?;
        let mut set = vec![0u8; info.slots as usize * ENTRY];
        self.read_raw(info.parent, &parent, info.at, &mut set)?;
        if self.geo.flavor == Flavor::ExFat {
            names::exfat_update(&mut set, &info);
        } else {
            let e = &mut set[(info.slots as usize - 1) * ENTRY..];
            names::fat_update(e, &info);
        }
        self.write_raw(info.parent, &parent, info.at, &set)
    }

    fn check_writable(&self) -> Result<()> {
        if self.read_only {
            Err(Error::ReadOnly)
        } else {
            Ok(())
        }
    }

    /// The entry set for a new name: FAT gives it a short name unique in
    /// the folder.
    fn new_set(&mut self, dir: NodeId, name: &str, info: &Info) -> Result<Vec<u8>> {
        if self.geo.flavor == Flavor::ExFat {
            return names::exfat_set(name, info, &self.upcase);
        }
        let list = self.entries(dir)?;
        let taken: Vec<[u8; 11]> = list.iter().map(|f| f.short).collect();
        names::fat_set(name, info, &taken)
    }

    fn write_info_flush_fsinfo(&mut self) -> Result<()> {
        if self.read_only || self.geo.fsinfo == 0 {
            return Ok(());
        }
        let mut s = [0u8; 512];
        read_bytes(&mut self.dev, self.geo.fsinfo, &mut s)?;
        if le32(&s, 0) != 0x4161_5252 || le32(&s, 484) != 0x6141_7272 {
            return Ok(());
        }
        s[488..492].copy_from_slice(&self.free.to_le_bytes());
        s[492..496].copy_from_slice(&self.hint.to_le_bytes());
        write_bytes(&mut self.dev, self.geo.fsinfo, &s)
    }
}

impl<D: BlockDevice> FileSystem for FatFs<D> {
    fn kind(&self) -> &'static str {
        self.geo.flavor.name()
    }

    fn label(&self) -> String {
        self.label.clone()
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn space(&self) -> (u64, u64) {
        let cs = self.geo.cluster as u64;
        (self.geo.clusters as u64 * cs, self.free as u64 * cs)
    }

    fn sync(&mut self) -> Result<()> {
        self.write_info_flush_fsinfo()?;
        self.dev.flush()
    }

    fn write_back(&mut self) -> Result<()> {
        self.write_info_flush_fsinfo()?;
        self.dev.write_back()
    }

    fn trim(&mut self, keep: usize) -> u64 {
        self.dev.trim(keep)
    }

    fn node(&mut self, id: NodeId) -> Result<Node> {
        let info = self.info(id)?;
        let size = if info.is_dir() { self.length(id, &info)? } else { info.size };
        let mut flags = 0;
        if info.attr & ATTR_HIDDEN != 0 {
            flags |= justfs::FLAG_HIDDEN;
        }
        if info.attr & ATTR_SYSTEM != 0 {
            flags |= justfs::FLAG_SYSTEM;
        }
        if info.attr & ATTR_READONLY != 0 {
            flags |= justfs::FLAG_READONLY;
        }
        Ok(Node {
            kind: if info.is_dir() { Kind::Dir } else { Kind::File },
            flags,
            mode: 0,
            parent: info.parent,
            size,
            created: info.created,
            modified: info.modified,
            extents: [Extent::default(); DIRECT_EXTENTS],
            extent_count: 0,
            indirect: 0,
        })
    }

    fn read(&mut self, id: NodeId, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let info = self.info(id)?;
        if info.is_dir() {
            return Err(Error::IsDir);
        }
        if offset >= info.size {
            return Ok(0);
        }
        let n = ((info.size - offset) as usize).min(buf.len());
        let buf = &mut buf[..n];
        // exFAT: past the valid length there are zeros, whatever is there.
        let valid = if self.geo.flavor == Flavor::ExFat { info.valid.min(info.size) } else { info.size };
        let real = valid.saturating_sub(offset).min(n as u64) as usize;
        self.read_raw(id, &info, offset, &mut buf[..real])?;
        buf[real..].fill(0);
        Ok(n)
    }

    fn write(&mut self, id: NodeId, offset: u64, data: &[u8]) -> Result<usize> {
        self.check_writable()?;
        let mut info = self.info(id)?;
        if info.is_dir() {
            return Err(Error::IsDir);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let end = offset.checked_add(data.len() as u64).ok_or(Error::NoSpace)?;
        if self.geo.flavor != Flavor::ExFat && end > u32::MAX as u64 {
            return Err(Error::NoSpace); // FAT files end at 4 GiB
        }
        if end > info.size {
            self.grow(id, &mut info, end)?;
        }
        self.write_raw(id, &info, offset, data)?;
        info.modified = self.clock.now();
        info.attr |= ATTR_ARCHIVE;
        self.put_info(id, info);
        self.store(id)?;
        Ok(data.len())
    }

    fn truncate(&mut self, id: NodeId, size: u64) -> Result<()> {
        self.check_writable()?;
        let mut info = self.info(id)?;
        if info.is_dir() {
            return Err(Error::IsDir);
        }
        if size > info.size {
            if self.geo.flavor != Flavor::ExFat && size > u32::MAX as u64 {
                return Err(Error::NoSpace);
            }
            self.grow(id, &mut info, size)?;
        } else if size < info.size {
            let want = size.div_ceil(self.geo.cluster as u64) as u32;
            self.resize(id, &mut info, want)?;
            info.size = size;
            info.valid = info.valid.min(size);
        }
        info.modified = self.clock.now();
        self.put_info(id, info);
        self.store(id)
    }

    fn read_dir(&mut self, dir: NodeId) -> Result<Vec<DirEntry>> {
        let list = self.entries(dir)?;
        let mut out = Vec::with_capacity(list.len());
        for f in &list {
            let id = self.id_for(dir, f);
            out.push(DirEntry { name: f.name.clone(), node: id, kind: if f.info.is_dir() { Kind::Dir } else { Kind::File } });
        }
        Ok(out)
    }

    fn find(&mut self, dir: NodeId, name: &str) -> Result<NodeId> {
        if !self.info(dir)?.is_dir() {
            return Err(Error::NotDir);
        }
        self.find_entry(dir, name).map(|(id, _)| id)
    }

    fn create(&mut self, dir: NodeId, name: &str, kind: Kind) -> Result<NodeId> {
        self.check_writable()?;
        if kind == Kind::Link {
            return Err(Error::InvalidName);
        }
        names::valid_fat_name(name)?;
        let dinfo = self.info(dir)?;
        if !dinfo.is_dir() {
            return Err(Error::NotDir);
        }
        if self.find_entry(dir, name).is_ok() {
            return Err(Error::Exists);
        }
        let now = self.clock.now();
        let mut info = Info {
            parent: dir,
            at: 0,
            slots: 0,
            first: 0,
            contiguous: false,
            size: 0,
            valid: 0,
            attr: if kind == Kind::Dir { ATTR_DIR } else { ATTR_ARCHIVE },
            created: now,
            modified: now,
        };
        // A folder gets its first cluster (FAT: with "." and "..").
        if kind == Kind::Dir {
            let c = self.take(1, None)?;
            info.first = c[0];
            let cs = self.geo.cluster as usize;
            let mut first = vec![0u8; cs];
            if self.geo.flavor == Flavor::ExFat {
                info.contiguous = true;
                info.size = cs as u64;
                info.valid = cs as u64;
            } else {
                let eoc = self.geo.flavor.eoc();
                self.set_fat_entry(c[0], eoc)?;
                let up = if dir == ROOT { 0 } else { dinfo.first };
                names::dot_entries(&mut first, c[0], up, now);
            }
            write_bytes(&mut self.dev, self.geo.offset(c[0]), &first)?;
        }
        let set = match self.new_set(dir, name, &info) {
            Ok(set) => set,
            Err(e) => {
                let mut undo = info.clone();
                self.resize(0, &mut undo, 0)?;
                return Err(e);
            }
        };
        info.slots = (set.len() / ENTRY) as u32;
        let at = match self.insert(dir, &set) {
            Ok(at) => at,
            Err(e) => {
                let mut undo = info.clone();
                self.resize(0, &mut undo, 0)?;
                return Err(e);
            }
        };
        info.at = at;
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Some(info));
        self.by_place.insert((dir, at), id);
        Ok(id)
    }

    fn remove(&mut self, dir: NodeId, name: &str) -> Result<()> {
        self.check_writable()?;
        let (id, found) = self.find_entry(dir, name)?;
        let mut info = self.info(id)?;
        if info.is_dir() && !self.entries(id)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        self.delete_set(dir, info.at, info.slots)?;
        self.resize(id, &mut info, 0)?;
        self.by_place.remove(&(dir, found.info.at));
        self.nodes[id as usize] = None;
        self.listing = None;
        Ok(())
    }

    fn rename(&mut self, dir: NodeId, name: &str, new_dir: NodeId, new_name: &str) -> Result<()> {
        self.check_writable()?;
        names::valid_fat_name(new_name)?;
        let (id, _) = self.find_entry(dir, name)?;
        let new_dinfo = self.info(new_dir)?;
        if !new_dinfo.is_dir() {
            return Err(Error::NotDir);
        }
        if let Ok((other, _)) = self.find_entry(new_dir, new_name) {
            if other != id {
                return Err(Error::Exists);
            }
        }
        // A folder cannot go inside itself.
        let mut up = new_dir;
        while up != ROOT {
            if up == id {
                return Err(Error::InvalidName);
            }
            up = self.info(up)?.parent;
        }
        let mut info = self.info(id)?;
        let old_at = info.at;
        // The new entry first, then the old one goes: a crash in between
        // leaves two names, not none.
        let set = if dir == new_dir {
            // Its own short name is free again for the new one.
            let list = self.entries(dir)?;
            let taken: Vec<[u8; 11]> = list.iter().filter(|f| f.info.at != old_at).map(|f| f.short).collect();
            if self.geo.flavor == Flavor::ExFat {
                names::exfat_set(new_name, &info, &self.upcase)?
            } else {
                names::fat_set(new_name, &info, &taken)?
            }
        } else {
            self.new_set(new_dir, new_name, &info)?
        };
        let at = self.insert(new_dir, &set)?;
        self.delete_set(dir, old_at, info.slots)?;
        self.by_place.remove(&(dir, old_at));
        info.parent = new_dir;
        info.at = at;
        info.slots = (set.len() / ENTRY) as u32;
        self.by_place.insert((new_dir, at), id);
        // A FAT folder that moved has a new "..".
        if info.is_dir() && dir != new_dir && self.geo.flavor != Flavor::ExFat {
            let up = if new_dir == ROOT { 0 } else { new_dinfo.first };
            let mut dotdot = [0u8; ENTRY];
            self.read_raw(id, &info, ENTRY as u64, &mut dotdot)?;
            if &dotdot[..2] == b".." {
                put16(&mut dotdot, 20, (up >> 16) as u16);
                put16(&mut dotdot, 26, up as u16);
                self.write_raw(id, &info, ENTRY as u64, &dotdot)?;
            }
        }
        self.put_info(id, info);
        self.listing = None;
        Ok(())
    }

    fn check(&mut self) -> Result<usize> {
        // Every cluster of every file is used, and in one file only.
        let mut seen = vec![0u8; self.used.len()];
        let mut problems = 0;
        let mut todo = vec![ROOT];
        while let Some(dir) = todo.pop() {
            let info = self.info(dir)?;
            if !(dir == ROOT && info.first == 0) {
                for c in self.chain(info.first, info.contiguous, if info.contiguous { info.size } else { 0 })? {
                    let i = (c - 2) as usize;
                    if bit(&seen, i) || !self.is_used(c) {
                        problems += 1;
                    }
                    set_bit(&mut seen, i, true);
                }
            }
            for e in self.read_dir(dir)? {
                let info = self.info(e.node)?;
                if e.kind == Kind::Dir {
                    todo.push(e.node);
                    continue;
                }
                let want = info.size.div_ceil(self.geo.cluster as u64) as usize;
                let chain = self.chain(info.first, info.contiguous, if info.contiguous { info.size } else { 0 })?;
                if chain.len() != want {
                    problems += 1;
                }
                for c in chain {
                    let i = (c - 2) as usize;
                    if bit(&seen, i) || !self.is_used(c) {
                        problems += 1;
                    }
                    set_bit(&mut seen, i, true);
                }
            }
        }
        if self.geo.flavor == Flavor::ExFat {
            for &c in &self.bitmap_clusters.clone() {
                set_bit(&mut seen, (c - 2) as usize, true);
            }
        }
        Ok(problems)
    }
}

impl<D: BlockDevice> FatFs<D> {
    /// Makes a file `size` bytes long, with zeros after what it had.
    fn grow(&mut self, id: NodeId, info: &mut Info, size: u64) -> Result<()> {
        let cs = self.geo.cluster as u64;
        let want = size.div_ceil(cs) as u32;
        self.resize(id, info, want)?;
        // The bytes between the old end and the new one read as zeros:
        // exFAT says so with its valid length; FAT must write them.
        let old = if self.geo.flavor == Flavor::ExFat { info.valid } else { info.size };
        info.size = size;
        self.put_info(id, info.clone());
        if self.geo.flavor == Flavor::ExFat {
            // Zero what is between the valid length and the end so that
            // the valid length can be the size (simpler for everyone).
            self.zero_range(id, info, old, size)?;
            info.valid = size;
        } else {
            self.zero_range(id, info, old, size)?;
        }
        Ok(())
    }

    fn zero_range(&mut self, id: NodeId, info: &Info, from: u64, to: u64) -> Result<()> {
        let zero = vec![0u8; 64 * 1024];
        let mut at = from;
        while at < to {
            let n = ((to - at) as usize).min(zero.len());
            self.write_raw(id, info, at, &zero[..n])?;
            at += n as u64;
        }
        Ok(())
    }
}

// ----------------------------------------------------------------------------

fn bit(map: &[u8], i: usize) -> bool {
    map[i / 8] & (1 << (i % 8)) != 0
}

fn set_bit(map: &mut [u8], i: usize, on: bool) {
    if on {
        map[i / 8] |= 1 << (i % 8);
    } else {
        map[i / 8] &= !(1 << (i % 8));
    }
}

pub(crate) fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub(crate) fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub(crate) fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

pub(crate) fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
