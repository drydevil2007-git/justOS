//! Disks: the block devices drivers register, their partitions, and the
//! glue that lets file systems use them.
//!
//! Every registered disk is `disk<N>`; MBR and GPT partitions become
//! `disk<N>p<M>`. New disks and partitions are offered to the file system
//! layer right away, so volumes mount by themselves.

use crate::sync::{IrqLock, Mutex};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use justdk::{BlockDesc, Status, BLOCK_READONLY, BLOCK_REMOVABLE, E_INVAL, E_IO, OK};
use justpart::{Copy, Kind, Table};

/// See [`Disk::units_per_sector`].
const UNIT: usize = 512;

pub struct Disk {
    pub name: String,
    pub device: u32,
    pub model: String,
    pub sector_size: u32,
    pub sectors: u64,
    pub readonly: bool,
    pub removable: bool,
    /// For partitions: the whole disk and the first sector.
    pub parent: Option<(Arc<Disk>, u64)>,
    /// Partition type ("JustFS", "FAT32", GUID...) for partitions.
    pub kind: String,
    desc: *const BlockDesc,
    io: Mutex<()>,
    gone: IrqLock<bool>,
    /// Bytes read and written since it came (on the whole disk, for its
    /// partitions too): the activity monitor's disk graph.
    read_bytes: AtomicU64,
    written_bytes: AtomicU64,
}

// SAFETY: driver calls through `desc` are serialised by `io`.
unsafe impl Send for Disk {}
unsafe impl Sync for Disk {}

impl Disk {
    pub fn size_bytes(&self) -> u64 {
        self.sectors * self.sector_size as u64
    }

    /// Bytes read and written since the disk came (a partition's are its
    /// disk's).
    pub fn io_bytes(&self) -> (u64, u64) {
        let (d, _) = self.whole();
        (d.read_bytes.load(Ordering::Relaxed), d.written_bytes.load(Ordering::Relaxed))
    }

    fn whole(&self) -> (&Disk, u64) {
        match &self.parent {
            Some((d, start)) => (d, *start),
            None => (self, 0),
        }
    }

    /// Whether `self` and `other` share sectors: the same disk, a disk and
    /// one of its partitions, or partitions that overlap.
    pub fn overlaps(&self, other: &Disk) -> bool {
        let ((a, a0), (b, b0)) = (self.whole(), other.whole());
        core::ptr::eq(a, b) && a0 < b0.saturating_add(other.sectors) && b0 < a0.saturating_add(self.sectors)
    }

    /// Reads `buf.len() / sector_size` sectors at `lba`.
    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Status {
        self.transfer(lba, buf.as_mut_ptr(), buf.len(), false)
    }

    pub fn write(&self, lba: u64, buf: &[u8]) -> Status {
        if self.readonly {
            return justdk::E_UNSUPPORTED;
        }
        self.transfer(lba, buf.as_ptr() as *mut u8, buf.len(), true)
    }

    /// Disk sectors are this many units of 512 bytes. justOS's own boot
    /// structures (the boot table, BOOT.CTL, the slots) are placed and
    /// counted in those units whatever the disk's sectors are.
    pub fn units_per_sector(&self) -> u64 {
        (self.sector_size as u64 / UNIT as u64).max(1)
    }

    /// The disk's size in units of 512 bytes.
    pub fn units(&self) -> u64 {
        self.sectors.saturating_mul(self.units_per_sector())
    }

    /// Reads `buf` (whole units) at unit `at`, whatever the sector size.
    pub fn read_units(&self, at: u64, buf: &mut [u8]) -> Status {
        let ss = self.sector_size as usize;
        let per = self.units_per_sector();
        if at.is_multiple_of(per) && buf.len().is_multiple_of(ss) {
            return self.read(at / per, buf);
        }
        let skip = (at % per) as usize * UNIT;
        let mut whole = vec![0u8; (skip + buf.len()).next_multiple_of(ss)];
        let st = self.read(at / per, &mut whole);
        if st == OK {
            buf.copy_from_slice(&whole[skip..skip + buf.len()]);
        }
        st
    }

    /// Writes `buf` (whole units) at unit `at`; sectors it covers in part
    /// are read first and keep the rest. Nothing else may be writing those.
    pub fn write_units(&self, at: u64, buf: &[u8]) -> Status {
        let ss = self.sector_size as usize;
        let per = self.units_per_sector();
        if at.is_multiple_of(per) && buf.len().is_multiple_of(ss) {
            return self.write(at / per, buf);
        }
        let first = at / per;
        let skip = (at % per) as usize * UNIT;
        let mut whole = vec![0u8; (skip + buf.len()).next_multiple_of(ss)];
        let last = whole.len() / ss - 1;
        for s in [0, last] {
            let st = self.read(first + s as u64, &mut whole[s * ss..(s + 1) * ss]);
            if st != OK {
                return st;
            }
        }
        whole[skip..skip + buf.len()].copy_from_slice(buf);
        self.write(first, &whole)
    }

    fn transfer(&self, lba: u64, buf: *mut u8, len: usize, write: bool) -> Status {
        let ss = self.sector_size as usize;
        if !len.is_multiple_of(ss) {
            return E_INVAL;
        }
        let count = (len / ss) as u64;
        if lba.checked_add(count).is_none_or(|end| end > self.sectors) {
            return E_INVAL;
        }
        let (disk, offset) = self.whole();
        let Some(base) = offset.checked_add(lba) else {
            return E_INVAL;
        };
        let _io = disk.lock_io();
        if *disk.gone.lock() {
            return E_IO;
        }
        // SAFETY: the descriptor stays valid while the disk is registered;
        // `buf` holds `count` sectors.
        unsafe {
            let d = &*disk.desc;
            let mut done = 0u64;
            // Split big requests so drivers see bounded transfers.
            while done < count {
                let n = (count - done).min(128) as u32;
                let p = buf.add(done as usize * ss);
                let Some(at) = base.checked_add(done) else {
                    return E_INVAL;
                };
                let st = if write { (d.write)(d.ctx, at, n, p) } else { (d.read)(d.ctx, at, n, p) };
                if st != OK {
                    return st;
                }
                done += n as u64;
            }
        }
        let counter = if write { &disk.written_bytes } else { &disk.read_bytes };
        counter.fetch_add(len as u64, Ordering::Relaxed);
        OK
    }

    /// The disk's I/O lock, once the devices are up (they may be asleep).
    fn lock_io(&self) -> crate::sync::MutexGuard<'_, ()> {
        loop {
            let g = self.io.lock();
            if super::pm::awake() {
                return g;
            }
            drop(g);
            super::pm::wait_awake();
        }
    }

    /// Waits for the transfer under way, if any (before the machine sleeps).
    pub fn wait_idle(&self) {
        drop(self.whole().0.io.lock());
    }

    pub fn flush(&self) -> Status {
        let (disk, _) = self.whole();
        let _io = disk.lock_io();
        if *disk.gone.lock() {
            return E_IO;
        }
        // SAFETY: as in transfer.
        unsafe {
            let d = &*disk.desc;
            match d.flush {
                Some(f) => f(d.ctx),
                None => OK,
            }
        }
    }
}

static DISKS: IrqLock<Vec<Arc<Disk>>> = IrqLock::new(Vec::new());
static NEXT: IrqLock<u32> = IrqLock::new(0);

pub fn list() -> Vec<Arc<Disk>> {
    DISKS.lock().clone()
}

/// Whether partitions of `disk` were found.
pub fn has_partitions(disk: &Arc<Disk>) -> bool {
    DISKS.lock().iter().any(|d| d.parent.as_ref().is_some_and(|(p, _)| Arc::ptr_eq(p, disk)))
}

pub fn find(name: &str) -> Option<Arc<Disk>> {
    DISKS.lock().iter().find(|d| d.name.eq_ignore_ascii_case(name)).cloned()
}

/// Called by drivers (through the ABI) for every disk they find.
pub fn register(device: u32, desc: *const BlockDesc) -> Status {
    // SAFETY: the driver passes a descriptor that outlives the disk.
    let d = unsafe { &*desc };
    if d.sector_size == 0 || d.sector_size > 4096 || !d.sector_size.is_power_of_two() || d.sector_count == 0 {
        return E_INVAL;
    }
    let n = {
        let mut next = NEXT.lock();
        let n = *next;
        *next += 1;
        n
    };
    let len = d.model.iter().position(|&b| b == 0).unwrap_or(d.model.len());
    let model = String::from(core::str::from_utf8(&d.model[..len]).unwrap_or("").trim());
    let disk = Arc::new(Disk {
        name: alloc::format!("disk{n}"),
        device,
        model,
        sector_size: d.sector_size,
        sectors: d.sector_count,
        readonly: d.flags & BLOCK_READONLY != 0,
        removable: d.flags & BLOCK_REMOVABLE != 0,
        parent: None,
        kind: String::new(),
        desc,
        io: Mutex::new(()),
        gone: IrqLock::new(false),
        read_bytes: AtomicU64::new(0),
        written_bytes: AtomicU64::new(0),
    });
    crate::info!(
        "disk",
        "{}: {} ({}, {} sectors of {} bytes)",
        disk.name,
        if disk.model.is_empty() { "disk" } else { &disk.model },
        crate::util::Size(disk.size_bytes()),
        disk.sectors,
        disk.sector_size
    );
    DISKS.lock().push(disk.clone());
    let parts = scan_partitions(&disk);
    crate::fs::offer(&disk);
    for p in parts {
        crate::fs::offer(&p);
    }
    n as Status
}

/// Removes the disks of a device (driver unloaded). Fails while one of them
/// holds a mounted volume.
pub fn unregister_device(device: u32) -> Result<(), &'static str> {
    let disks: Vec<Arc<Disk>> = DISKS.lock().iter().filter(|d| d.whole().0.device == device).cloned().collect();
    for d in &disks {
        if crate::fs::is_mounted_on(&d.name) {
            return Err("a volume on this disk is in use");
        }
    }
    for d in &disks {
        *d.gone.lock() = true;
    }
    for d in &disks {
        d.wait_idle();
    }
    DISKS.lock().retain(|d| d.whole().0.device != device);
    Ok(())
}

/// The hardware behind a device's disks is gone (unplugged): their volumes
/// are dropped without flushing and the disks removed.
pub fn device_gone(device: u32) {
    let disks: Vec<Arc<Disk>> = DISKS.lock().iter().filter(|d| d.whole().0.device == device).cloned().collect();
    if disks.is_empty() {
        return;
    }
    for d in &disks {
        *d.gone.lock() = true;
        d.wait_idle();
        crate::fs::disk_gone(&d.name);
    }
    DISKS.lock().retain(|d| d.whole().0.device != device);
    for d in disks.iter().filter(|d| d.parent.is_none()) {
        crate::info!("disk", "{}: removed", d.name);
    }
}

fn add_partition(disk: &Arc<Disk>, index: usize, start: u64, sectors: u64, kind: String) -> Option<Arc<Disk>> {
    let end = start.checked_add(sectors)?;
    if start == 0 || sectors == 0 || end > disk.sectors {
        return None;
    }
    let p = Arc::new(Disk {
        name: alloc::format!("{}p{}", disk.name, index),
        device: disk.device,
        model: disk.model.clone(),
        sector_size: disk.sector_size,
        sectors,
        readonly: disk.readonly,
        removable: disk.removable,
        parent: Some((disk.clone(), start)),
        kind,
        desc: disk.desc,
        io: Mutex::new(()),
        gone: IrqLock::new(false),
        read_bytes: AtomicU64::new(0),
        written_bytes: AtomicU64::new(0),
    });
    {
        let mut disks = DISKS.lock();
        if disks.iter().any(|d| {
            d.parent.as_ref().is_some_and(|(parent, pstart)| {
                Arc::ptr_eq(parent, disk) && pstart.checked_add(d.sectors).is_some_and(|pend| start < pend && *pstart < end)
            })
        }) {
            return None;
        }
        disks.push(p.clone());
    }
    crate::debug!("disk", "{}: partition {} at sector {}, {}", p.name, p.kind, start, crate::util::Size(p.size_bytes()));
    Some(p)
}

/// The MBR disk signature of a whole disk with an MBR
/// (justOS's loaders pass the one they started from).
pub fn signature(disk: &Disk) -> Option<u32> {
    if disk.parent.is_some() || disk.sector_size < 512 {
        return None;
    }
    let mut mbr = vec![0u8; disk.sector_size as usize];
    if disk.read(0, &mut mbr) != OK || mbr[510] != 0x55 || mbr[511] != 0xAA {
        return None;
    }
    Some(u32::from_le_bytes(mbr[0x1B8..0x1BC].try_into().unwrap()))
}

/// A stretch of a whole disk as a disk of its own, not registered: for
/// writing a partition before the partition table that names it exists
/// (the installer).
pub fn view(disk: &Arc<Disk>, start: u64, sectors: u64) -> Option<Arc<Disk>> {
    if disk.parent.is_some() || sectors == 0 || start.checked_add(sectors)? > disk.sectors {
        return None;
    }
    Some(Arc::new(Disk {
        name: alloc::format!("{}@{start}", disk.name),
        device: disk.device,
        model: disk.model.clone(),
        sector_size: disk.sector_size,
        sectors,
        readonly: disk.readonly,
        removable: disk.removable,
        parent: Some((disk.clone(), start)),
        kind: String::new(),
        desc: disk.desc,
        io: Mutex::new(()),
        gone: IrqLock::new(false),
        read_bytes: AtomicU64::new(0),
        written_bytes: AtomicU64::new(0),
    }))
}

/// Reads the partition table of a whole disk again, after it was
/// rewritten: its old partitions go, the new ones are registered (not
/// mounted). Fails while a volume is mounted on one of the old ones.
pub fn rescan(disk: &Arc<Disk>) -> Result<(), &'static str> {
    let ours = |d: &Arc<Disk>| d.parent.as_ref().is_some_and(|(p, _)| Arc::ptr_eq(p, disk));
    let old: Vec<Arc<Disk>> = DISKS.lock().iter().filter(|d| ours(d)).cloned().collect();
    if old.iter().any(|p| crate::fs::is_mounted_on(&p.name)) {
        return Err("a volume on this disk is in use");
    }
    DISKS.lock().retain(|d| !ours(d));
    scan_partitions(disk);
    Ok(())
}

fn mbr_type_name(t: u8) -> &'static str {
    match t {
        0xAC => "JustFS",
        0x01 | 0x04 | 0x06 | 0x0E => "FAT16",
        0x0B | 0x0C => "FAT32",
        0x07 => "NTFS/exFAT",
        0x83 => "Linux",
        0x82 => "Linux swap",
        0xEF => "EFI system",
        0x05 | 0x0F => "extended",
        _ => "unknown",
    }
}

const GPT_JUSTFS: [u8; 16] = *b"justOS-JustFS-1\0";

fn guid_kind(g: &[u8]) -> String {
    match g {
        _ if g == GPT_JUSTFS => String::from("JustFS"),
        [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, ..] => String::from("EFI system"),
        [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, ..] => String::from("Microsoft data"),
        [0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, ..] => String::from("Microsoft reserved"),
        [0xA4, 0xBB, 0x94, 0xDE, 0xD1, 0x06, 0x40, 0x4D, ..] => String::from("Windows recovery"),
        [0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, ..] => String::from("Linux"),
        [0x6D, 0xFD, 0x57, 0x06, 0xAB, 0xA4, 0xC4, 0x43, ..] => String::from("Linux swap"),
        _ => String::from("unknown"),
    }
}

fn read_table(disk: &Arc<Disk>) -> Option<Table> {
    justpart::read(disk.sector_size as usize, disk.sectors, |lba, buf| disk.read(lba, buf) == OK)
}

fn scan_partitions(disk: &Arc<Disk>) -> Vec<Arc<Disk>> {
    let Some(table) = read_table(disk) else { return Vec::new() };
    match &table {
        Table::BadGpt => crate::warn!("disk", "{}: the GPT is damaged and so is its backup: no partition is used", disk.name),
        Table::Gpt { copy: Copy::Backup, .. } => crate::warn!("disk", "{}: the GPT is damaged, its backup is used", disk.name),
        _ => {}
    }
    let kind = |k: &Kind| match k {
        Kind::Mbr(t) => String::from(mbr_type_name(*t)),
        Kind::Gpt(g) => guid_kind(g),
    };
    table.parts().iter().filter_map(|p| add_partition(disk, p.index, p.start, p.sectors, kind(&p.kind))).collect()
}

/// The largest free run of a GPT disk, 1 MiB aligned: (first sector,
/// sectors). None: not GPT (or its first copy is damaged), or no free run
/// of at least 1 MiB.
pub fn gpt_free(disk: &Arc<Disk>) -> Option<(u64, u64)> {
    read_table(disk)?.free(disk.sector_size as usize)
}

/// The disk's partition table is a GPT.
pub fn is_gpt(disk: &Arc<Disk>) -> bool {
    read_table(disk).is_some_and(|t| t.is_gpt())
}

/// JustFS on top of a disk or partition: 4 KiB blocks over its sectors,
/// with the blocks used last kept in memory and writes held back until a
/// flush.
pub struct DiskBlocks {
    pub disk: Arc<Disk>,
    cache: BlockCache,
    /// The last block counts even when the disk ends inside it (see
    /// [`DiskBlocks::whole`]).
    partial: bool,
}

impl DiskBlocks {
    pub fn new(disk: Arc<Disk>) -> DiskBlocks {
        DiskBlocks { disk, cache: BlockCache::new(), partial: false }
    }

    /// Blocks up to the disk's last sector: file systems of other systems
    /// (FAT, exFAT, NTFS) count in sectors, and a partition need not end on
    /// a block. What lies past the end reads as zeros and is not written.
    pub fn whole(disk: Arc<Disk>) -> DiskBlocks {
        DiskBlocks { disk, cache: BlockCache::new(), partial: true }
    }
}

/// Reads at `lba` as much of `buf` as the disk holds; zeros past its end.
fn read_clipped(disk: &Disk, lba: u64, buf: &mut [u8]) -> bool {
    let room = disk.sectors.saturating_sub(lba) * disk.sector_size as u64;
    let n = (buf.len() as u64).min(room) as usize;
    buf[n..].fill(0);
    n != 0 && disk.read(lba, &mut buf[..n]) == OK
}

/// Writes at `lba` as much of `buf` as the disk holds.
fn write_clipped(disk: &Disk, lba: u64, buf: &[u8]) -> bool {
    let room = disk.sectors.saturating_sub(lba) * disk.sector_size as u64;
    let n = (buf.len() as u64).min(room) as usize;
    n != 0 && disk.write(lba, &buf[..n]) == OK
}

/// Blocks read or written last, so that walking a path or reading a file
/// again does not go to the disk each time: JustFS reads a folder's node and
/// all its entries for every name on a path. Written blocks stay here
/// (dirty) until the volume is flushed (by its flusher within a second, by
/// fsync, at shutdown) or until they make room for another block: a file
/// written a little at a time, and the nodes and bitmap blocks every write
/// changes, go to the disk once. Sets of [`WAYS`] blocks, the newest first;
/// a block can only be in the set its number picks.
struct BlockCache {
    sets: Vec<Vec<Entry>>,
}

struct Entry {
    block: u64,
    data: Page,
    /// Changed since it was read from or written to the disk.
    dirty: bool,
}

/// Frames the block caches hold, all volumes together.
static CACHED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Memory the disks' caches hold, in bytes: the system takes it back when
/// programs need it (see `fs::trim_caches`).
pub fn cached() -> u64 {
    CACHED.load(core::sync::atomic::Ordering::Relaxed) * crate::mem::PAGE_SIZE
}

/// A block in a page frame of its own: what the cache lets go is free
/// memory again, for programs too (the kernel heap never gives back what
/// it grew by).
struct Page(u64);

impl Page {
    fn new() -> Option<Page> {
        let phys = crate::mem::frame::alloc()?;
        CACHED.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        Some(Page(phys))
    }
}

impl core::ops::Deref for Page {
    type Target = justfs::Block;
    fn deref(&self) -> &justfs::Block {
        // SAFETY: the frame is this page's alone, reachable through the
        // direct map, and as large as a block.
        unsafe { &*(crate::mem::phys_to_virt(self.0) as *const justfs::Block) }
    }
}

impl core::ops::DerefMut for Page {
    fn deref_mut(&mut self) -> &mut justfs::Block {
        // SAFETY: as in `deref`; `&mut self` makes it the only reference.
        unsafe { &mut *(crate::mem::phys_to_virt(self.0) as *mut justfs::Block) }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        crate::mem::frame::free(self.0);
        CACHED.fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
    }
}

const WAYS: usize = 4;
/// Blocks a flush writes with one command, when they follow each other.
const FLUSH_RUN: usize = 16;
/// Blocks a miss reads with one command: the block and those after it that
/// are not here either (files are mostly runs of blocks, read forward).
const READ_AHEAD: u64 = 8;

impl BlockCache {
    /// A thirty-second of the memory, between 1 and 64 MiB.
    fn new() -> BlockCache {
        let (_, total) = crate::mem::frame::stats();
        let blocks = (total / 32 / justfs::BLOCK_SIZE as u64).clamp(256, 16384) as usize;
        BlockCache { sets: (0..blocks / WAYS).map(|_| Vec::new()).collect() }
    }

    fn set(&mut self, block: u64) -> &mut Vec<Entry> {
        let n = self.sets.len() as u64;
        &mut self.sets[(block % n) as usize]
    }

    fn get(&mut self, block: u64, buf: &mut justfs::Block) -> bool {
        let set = self.set(block);
        let Some(i) = set.iter().position(|e| e.block == block) else { return false };
        let hit = set.remove(i);
        buf.copy_from_slice(&hit.data[..]);
        set.insert(0, hit);
        true
    }

    fn contains(&mut self, block: u64) -> bool {
        self.set(block).iter().any(|e| e.block == block)
    }

    /// The dirty block that keeping `block` would push out, if any.
    fn dirty_victim(&mut self, block: u64) -> Option<&mut Entry> {
        let set = self.set(block);
        if set.len() < WAYS || set.iter().any(|e| e.block == block) {
            return None;
        }
        set.last_mut().filter(|e| e.dirty)
    }

    /// Keeps `data` as `block` (dirty: not on the disk yet). Whatever it
    /// pushes out must be clean ([`dirty_victim`](Self::dirty_victim)).
    /// False when there was no memory for it (and the block is not here).
    fn put(&mut self, block: u64, data: &justfs::Block, dirty: bool) -> bool {
        let set = self.set(block);
        let mut entry = match set.iter().position(|e| e.block == block) {
            Some(i) => {
                let e = set.remove(i);
                Entry { dirty: e.dirty || dirty, ..e }
            }
            None if set.len() == WAYS => Entry { block, dirty, ..set.pop().unwrap() },
            None => match Page::new() {
                Some(data) => Entry { block, data, dirty },
                None => return false,
            },
        };
        entry.data.copy_from_slice(data);
        set.insert(0, entry);
        true
    }

    /// Lets go of the oldest blocks that are on the disk already, until at
    /// most `keep` stay in each set. Returns the bytes freed.
    fn trim(&mut self, keep: usize) -> u64 {
        let mut freed = 0;
        for set in &mut self.sets {
            while set.len() > keep {
                let Some(i) = set.iter().rposition(|e| !e.dirty) else { break };
                set.remove(i);
                freed += justfs::BLOCK_SIZE as u64;
            }
        }
        freed
    }

    /// Where the dirty blocks are (set, way), in block order.
    fn dirty(&self) -> Vec<(u64, usize, usize)> {
        let mut v: Vec<_> = self
            .sets
            .iter()
            .enumerate()
            .flat_map(|(s, set)| set.iter().enumerate().filter(|(_, e)| e.dirty).map(move |(w, e)| (e.block, s, w)))
            .collect();
        v.sort_unstable();
        v
    }
}

impl DiskBlocks {
    fn sectors_per_block(&self) -> u64 {
        justfs::BLOCK_SIZE as u64 / self.disk.sector_size as u64
    }

    /// Writes out the block that keeping `block` would push out, if it was
    /// not on the disk yet.
    fn make_room(&mut self, block: u64) -> justfs::Result<()> {
        let per = self.sectors_per_block();
        let disk = &self.disk;
        if let Some(e) = self.cache.dirty_victim(block) {
            if !write_clipped(disk, e.block * per, &e.data[..]) {
                return Err(justfs::Error::Io);
            }
            e.dirty = false;
        }
        Ok(())
    }

    /// Writes every dirty block, those that follow each other together.
    fn write_dirty(&mut self) -> justfs::Result<()> {
        let per = self.sectors_per_block();
        let dirty = self.cache.dirty();
        let mut buf = Vec::with_capacity(FLUSH_RUN * justfs::BLOCK_SIZE);
        let mut failed = false;
        let mut i = 0;
        while i < dirty.len() {
            let mut n = 1;
            while i + n < dirty.len() && n < FLUSH_RUN && dirty[i + n].0 == dirty[i].0 + n as u64 {
                n += 1;
            }
            buf.clear();
            for &(_, s, w) in &dirty[i..i + n] {
                buf.extend_from_slice(&self.cache.sets[s][w].data[..]);
            }
            if write_clipped(&self.disk, dirty[i].0 * per, &buf) {
                for &(_, s, w) in &dirty[i..i + n] {
                    self.cache.sets[s][w].dirty = false;
                }
            } else {
                failed = true;
            }
            i += n;
        }
        if failed {
            Err(justfs::Error::Io)
        } else {
            Ok(())
        }
    }
}

impl justfs::BlockDevice for DiskBlocks {
    fn read_block(&mut self, block: u64, buf: &mut justfs::Block) -> justfs::Result<()> {
        if block >= self.block_count() {
            return Err(justfs::Error::Io);
        }
        if self.cache.get(block, buf) {
            return Ok(());
        }
        self.make_room(block)?;
        let per = self.sectors_per_block();
        let max = READ_AHEAD.min(self.block_count().saturating_sub(block)).max(1);
        let mut n = 1;
        while n < max && !self.cache.contains(block + n) {
            n += 1;
        }
        let bs = justfs::BLOCK_SIZE;
        let mut run = alloc::vec![0u8; n as usize * bs];
        if !read_clipped(&self.disk, block * per, &mut run) {
            return Err(justfs::Error::Io);
        }
        buf.copy_from_slice(&run[..bs]);
        if !self.cache.put(block, buf, false) {
            return Ok(()); // no memory to keep it (or what came after)
        }
        for i in 1..n {
            if self.make_room(block + i).is_err() {
                break;
            }
            let data: &justfs::Block = run[i as usize * bs..(i as usize + 1) * bs].try_into().unwrap();
            if !self.cache.put(block + i, data, false) {
                break;
            }
        }
        Ok(())
    }

    fn write_block(&mut self, block: u64, buf: &justfs::Block) -> justfs::Result<()> {
        if self.disk.readonly || block >= self.block_count() {
            return Err(justfs::Error::Io);
        }
        self.make_room(block)?;
        if !self.cache.put(block, buf, true) {
            // No memory to keep it until the flush: straight to the disk.
            if !write_clipped(&self.disk, block * self.sectors_per_block(), &buf[..]) {
                return Err(justfs::Error::Io);
            }
        }
        Ok(())
    }

    fn block_count(&self) -> u64 {
        let bytes = self.disk.size_bytes();
        if self.partial {
            bytes.div_ceil(justfs::BLOCK_SIZE as u64)
        } else {
            bytes / justfs::BLOCK_SIZE as u64
        }
    }

    fn write_back(&mut self) -> justfs::Result<()> {
        self.write_dirty()
    }

    fn flush(&mut self) -> justfs::Result<()> {
        self.write_dirty()?;
        if self.disk.flush() == OK {
            Ok(())
        } else {
            Err(justfs::Error::Io)
        }
    }

    fn read_only(&self) -> bool {
        self.disk.readonly
    }

    fn trim(&mut self, keep: usize) -> u64 {
        self.cache.trim(keep)
    }
}
