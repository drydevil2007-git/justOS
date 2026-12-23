//! Memory of a Linux process: the program break and the areas `mmap`
//! reserves. Pages are given out when first touched (demand paging): a
//! reservation costs nothing until it is used, as runtimes such as Go's
//! expect when they set aside gigabytes of address space. Shared mappings
//! of shared memory ([`super::shm`]: memfd, /dev/shm, MAP_SHARED |
//! MAP_ANONYMOUS) map its frames, the same ones in every process.
//!
//! A mapped file is read from the disk only where it is touched, a few
//! pages at a time, into frames that every mapping of it shares
//! ([`FileData`]): read-only until a mapping writes to a page, which then
//! gets a copy of its own (copy on write). A browser maps a 160 MB library
//! in each of its processes and uses a part of it; reading it all at the
//! first `mmap` took a minute.
//!
//! A shared mapping that may write to a file maps the frames of a
//! [`SharedFile`], the same in every process; they go back to the file.

use super::shm::Shm;
use super::{err, with_state, LinuxState};
use crate::arch::cpu;
use crate::mem::{self, frame, paging, phys_to_virt, PAGE_SIZE};
use crate::user;
use crate::fs::Path;
use crate::sync::IrqLock;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use crate::user::USER_TOP;

pub const PROT_READ: u32 = 1;
pub const PROT_WRITE: u32 = 2;

const MAP_SHARED: u32 = 0x01;
const MAP_FIXED: u32 = 0x10;
const MAP_ANONYMOUS: u32 = 0x20;
const MAP_FIXED_NOREPLACE: u32 = 0x10_0000;
/// In the first 2 GiB: from 1 GiB to 2 GiB, as Linux places it. ART asks
/// for its Java objects there, to hold their addresses in 32 bits; given
/// one higher, it cut the address and wrote elsewhere.
const MAP_32BIT: u32 = 0x40;
const LOW_FROM: u64 = 0x4000_0000;
const LOW_TO: u64 = 0x8000_0000;

/// Where `mmap` looks for room when the program does not say.
pub const MMAP_BASE: u64 = 0x2000_0000_0000;
const MMAP_TOP: u64 = 0x6000_0000_0000;
/// The main thread's stack may grow down to this size.
pub const STACK_RESERVE: u64 = 8 * 1024 * 1024;

/// What fills an area's pages.
#[derive(Clone)]
pub enum Backing {
    /// Zeroes.
    Anon,
    /// A file (private: what the mapping writes stays its own).
    File(Arc<FileData>),
    /// Shared memory: the same frames for every mapping (true), or a
    /// private copy of each page made when it is first touched.
    Shm(Arc<Shm>, bool),
    /// A file mapped MAP_SHARED: its frames, the same for every mapping.
    SharedFile(Arc<SharedFile>),
    /// A GPU buffer: the host's memory, where the device shows it.
    Device(Arc<super::drm::Bo>),
}

/// A reserved area.
#[derive(Clone)]
pub struct Vma {
    pub end: u64,
    pub prot: u32,
    pub backing: Backing,
    /// Where the area's start is in the backing.
    pub off: u64,
}

impl Vma {
    pub fn anon(end: u64, prot: u32) -> Vma {
        Vma { end, prot, backing: Backing::Anon, off: 0 }
    }
}

/// Is `[start, end)` free of areas?
pub fn free_range(st: &LinuxState, start: u64, end: u64) -> bool {
    // The program's own segments and its heap are taken too.
    let heap_end = mem::align_up(st.brk_cur, PAGE_SIZE);
    let heap = heap_end > st.brk_start && st.brk_start < end && heap_end > start;
    !heap && !st.images.iter().any(|i| i.start < end && i.end > start) && !st.vmas.range(..end).any(|(&s, v)| s < end && v.end > start)
}

/// Removes `[start, end)` from the areas, splitting those that straddle it.
/// Returns the areas it touched: the caller keeps them until the pages are
/// unmapped, so that shared memory is not freed while still mapped.
fn cut(st: &mut LinuxState, start: u64, end: u64) -> Vec<Vma> {
    let hit: Vec<(u64, Vma)> = st.vmas.range(..end).filter(|(&s, v)| s < end && v.end > start).map(|(&s, v)| (s, v.clone())).collect();
    let mut gone = Vec::new();
    for (s, v) in hit {
        st.vmas.remove(&s);
        if s < start {
            let mut left = v.clone();
            left.end = start;
            st.vmas.insert(s, left);
        }
        if v.end > end {
            let mut right = v.clone();
            right.off = v.off + (end - s);
            st.vmas.insert(end, right);
        }
        gone.push(v);
    }
    gone
}

/// Frees the pages of a range that were handed out.
fn release_pages(start: u64, end: u64) {
    let cr3 = cpu::read_cr3();
    let mut freed = Vec::new();
    let mut any = false;
    let mut p = start;
    while let Some(q) = paging::next_user_page(cr3, p, end) {
        any = true;
        if let Some(phys) = paging::unmap_owned_in(cr3, q) {
            freed.push(phys);
        }
        p = q + PAGE_SIZE;
    }
    // Threads on other processors may still reach them through their TLBs.
    if any {
        crate::arch::smp::shootdown_user(cr3);
    }
    for phys in freed {
        frame::free(phys);
    }
}

/// Finds `len` free bytes at or above `from`.
fn find_gap(st: &LinuxState, from: u64, len: u64) -> Option<u64> {
    let mut at = mem::align_up(from, PAGE_SIZE);
    loop {
        if at.checked_add(len)? > MMAP_TOP {
            return None;
        }
        // The furthest end of the areas in the way, if any.
        let blocker = st.vmas.range(..at + len).filter(|(_, v)| v.end > at).map(|(_, v)| v.end).max();
        match blocker {
            None => return Some(at),
            Some(e) => at = mem::align_up(e, PAGE_SIZE),
        }
    }
}

/// A free gap of `len` bytes in `[from, to)`, past the areas, the program's
/// segments and its heap (which low addresses may hold).
fn find_low_gap(st: &LinuxState, from: u64, to: u64, len: u64) -> Option<u64> {
    let mut at = mem::align_up(from, PAGE_SIZE);
    let heap = (st.brk_start, mem::align_up(st.brk_cur, PAGE_SIZE));
    loop {
        let end = at.checked_add(len)?;
        if end > to {
            return None;
        }
        let areas = st.vmas.range(..end).filter(|(_, v)| v.end > at).map(|(_, v)| v.end);
        let images = st.images.iter().filter(|i| i.start < end && i.end > at).map(|i| i.end);
        let brk = (heap.1 > heap.0 && heap.0 < end && heap.1 > at).then_some(heap.1);
        match areas.chain(images).chain(brk).max() {
            None => return Some(at),
            Some(e) => at = mem::align_up(e, PAGE_SIZE),
        }
    }
}

/// Files that are mapped somewhere: the dynamic loader maps each library
/// four or five times, and every process maps the same libc, so they share
/// one [`FileData`] (by path, size and change time) while any mapping of
/// it lives.
static MAPPED: IrqLock<Vec<Weak<FileData>>> = IrqLock::new(Vec::new());

/// How many pages a fault reads from a file at once: the page and the ones
/// after it (programs mostly go forward).
const READ_AHEAD: u64 = 32;

/// A mapped file: the pages read so far, each in a frame of its own that
/// the mappings map read-only (marked [`paging::SHARED`], so unmapping or
/// ending a process never frees it). They go with the last mapping.
pub struct FileData {
    path: Path,
    key: String,
    /// The file as the program named it (/proc/self/maps shows it).
    name: String,
    size: u64,
    modified: u64,
    /// Frames by page number.
    pages: IrqLock<BTreeMap<u64, u64>>,
}

impl FileData {
    /// The frame holding page `n` of the file (zeroes past its end), read
    /// along with the pages after it that are not here yet.
    fn frame(&self, n: u64) -> Option<u64> {
        if let Some(&f) = self.pages.lock().get(&n) {
            return Some(f);
        }
        let last = self.size.div_ceil(PAGE_SIZE);
        let count = if n >= last {
            1
        } else {
            let p = self.pages.lock();
            1 + (1..(last - n).min(READ_AHEAD)).take_while(|i| !p.contains_key(&(n + i))).count() as u64
        };
        // Read without holding a lock: the disk may take a while, and
        // another thread may read the same pages meanwhile (the first one
        // in keeps its frames).
        let mut buf = alloc::vec![0u8; (count * PAGE_SIZE) as usize];
        let mut done = 0;
        while n < last && done < buf.len() {
            match crate::fs::read_at(&self.path, n * PAGE_SIZE + done as u64, &mut buf[done..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => done += k,
            }
        }
        let mut p = self.pages.lock();
        for i in 0..count {
            if p.contains_key(&(n + i)) {
                continue;
            }
            let Some(f) = frame::alloc() else { break };
            // SAFETY: a frame just allocated, reached through the direct map.
            unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr().add((i * PAGE_SIZE) as usize), phys_to_virt(f) as *mut u8, PAGE_SIZE as usize) };
            p.insert(n + i, f);
        }
        p.get(&n).copied()
    }

    /// Reads every page not read yet (before the file changes: mappings
    /// made before keep what it was).
    fn load_all(&self) {
        let mut n = 0;
        while n < self.size.div_ceil(PAGE_SIZE) {
            if self.frame(n).is_none() {
                return;
            }
            n += 1;
        }
    }
}

impl Drop for FileData {
    fn drop(&mut self) {
        for &f in self.pages.lock().values() {
            frame::free(f);
        }
    }
}

/// Files mapped MAP_SHARED by a mapping that may write (or of a file open
/// to write), see [`SharedFile`].
/// One stays here after its last mapping goes, until [`sweep_shared`]
/// writes it back.
static SHARED_FILES: IrqLock<Vec<Arc<SharedFile>>> = IrqLock::new(Vec::new());
/// How many there are: reads and writes of files only look when some are.
static SHARED_COUNT: AtomicUsize = AtomicUsize::new(0);

/// A file mapped MAP_SHARED with write access (or read-only, by a process
/// that opened it to write): its pages in frames that every shared mapping
/// of it maps (writable where the mapping may write), so that processes see
/// each other's stores, as Android's property areas and SQLite's -shm files
/// expect, and a read-only mapping sees what write() puts in the file (bbolt). While it is here, read() and write() of
/// the file go through its frames; they go back to the file at msync and
/// fsync, and when no mapping is left.
pub struct SharedFile {
    path: Path,
    key: String,
    name: String,
    /// Frames by page number.
    pages: IrqLock<BTreeMap<u64, u64>>,
    /// Bumped by every write() of the file: a page read from the disk
    /// meanwhile is read again.
    writes: AtomicU64,
    /// A mapping may write: the pages go back to the file.
    written: AtomicBool,
    /// The file was removed or renamed: nothing goes back.
    detached: AtomicBool,
}

impl SharedFile {
    /// The frame of page `n` (zeroes past the end of the file).
    fn frame(&self, n: u64) -> Option<u64> {
        loop {
            if let Some(&f) = self.pages.lock().get(&n) {
                return Some(f);
            }
            let gen = self.writes.load(Ordering::Acquire);
            let size = crate::fs::stat(&self.path).map(|s| s.size).unwrap_or(0);
            let want = size.saturating_sub(n * PAGE_SIZE).min(PAGE_SIZE) as usize;
            let mut buf = alloc::vec![0u8; PAGE_SIZE as usize];
            let mut done = 0;
            while done < want {
                match crate::fs::read_at(&self.path, n * PAGE_SIZE + done as u64, &mut buf[done..want]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => done += k,
                }
            }
            let f = frame::alloc()?;
            // SAFETY: a frame just allocated, reached through the direct map.
            unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), phys_to_virt(f) as *mut u8, PAGE_SIZE as usize) };
            let mut p = self.pages.lock();
            // Another thread was first, or the file was written meanwhile
            // (then read it again).
            if p.contains_key(&n) || self.writes.load(Ordering::Acquire) != gen {
                let have = p.get(&n).copied();
                drop(p);
                frame::free(f);
                match have {
                    Some(have) => return Some(have),
                    None => continue,
                }
            }
            p.insert(n, f);
            return Some(f);
        }
    }

    /// Writes the pages back to the file (up to its size).
    fn write_back(&self) {
        if !self.written.load(Ordering::Relaxed) || self.detached.load(Ordering::Relaxed) {
            return;
        }
        let Ok(st) = crate::fs::stat(&self.path) else { return };
        let pages: Vec<(u64, u64)> = self.pages.lock().iter().map(|(&n, &f)| (n, f)).filter(|&(n, _)| n * PAGE_SIZE < st.size).collect();
        if pages.is_empty() {
            return;
        }
        forget_file(&self.path);
        // One write for each run of pages.
        let mut i = 0;
        while i < pages.len() {
            let first = pages[i].0;
            let mut buf = Vec::new();
            let mut next = first;
            while i < pages.len() && pages[i].0 == next && buf.len() < 1 << 20 {
                let (n, f) = pages[i];
                let len = (st.size - n * PAGE_SIZE).min(PAGE_SIZE) as usize;
                // SAFETY: the file's frame, through the direct map.
                buf.extend_from_slice(unsafe { core::slice::from_raw_parts(phys_to_virt(f) as *const u8, len) });
                i += 1;
                next += 1;
            }
            let _ = crate::fs::write_at(&self.path, first * PAGE_SIZE, &buf);
        }
    }

    /// Calls `f` with each frame there is in `[off, off + len)`: where the
    /// bytes are in the frame, how many, and where they are in the range.
    fn each(&self, off: u64, len: usize, mut f: impl FnMut(*mut u8, usize, usize)) {
        let end = off + len as u64;
        let p = self.pages.lock();
        for (&n, &frame) in p.range(off / PAGE_SIZE..end.div_ceil(PAGE_SIZE)) {
            let (a, b) = ((n * PAGE_SIZE).max(off), ((n + 1) * PAGE_SIZE).min(end));
            // SAFETY: the file's frame, through the direct map.
            let at = unsafe { (phys_to_virt(frame) as *mut u8).add((a - n * PAGE_SIZE) as usize) };
            f(at, (b - a) as usize, (a - off) as usize);
        }
    }
}

impl Drop for SharedFile {
    fn drop(&mut self) {
        for &f in self.pages.lock().values() {
            frame::free(f);
        }
    }
}

/// The shared file open as `fd`, for a MAP_SHARED mapping: the one already
/// here, or (for a mapping that may write, or one of a file open to write:
/// `writer`) a new one. None: map the file as private mappings do.
fn shared_file(fd: i32, write: bool, writer: bool) -> Result<Option<Arc<SharedFile>>, i64> {
    let path = super::fd::file_path(fd).ok_or(-err::EBADF)?;
    let key = map_key(&path);
    let mut all = SHARED_FILES.lock();
    if let Some(f) = all.iter().find(|f| f.key == key) {
        if write {
            f.written.store(true, Ordering::Relaxed);
        }
        return Ok(Some(f.clone()));
    }
    if !write && !writer {
        return Ok(None);
    }
    let name = super::show_path(&path);
    let f = Arc::new(SharedFile {
        path,
        key,
        name,
        pages: IrqLock::new(BTreeMap::new()),
        writes: AtomicU64::new(0),
        // Only a mapping that may write has anything to give back.
        written: AtomicBool::new(write),
        detached: AtomicBool::new(false),
    });
    all.push(f.clone());
    SHARED_COUNT.fetch_add(1, Ordering::Relaxed);
    Ok(Some(f))
}

fn shared_of(path: &Path) -> Option<Arc<SharedFile>> {
    if SHARED_COUNT.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let key = map_key(path);
    SHARED_FILES.lock().iter().find(|f| f.key == key).cloned()
}

/// `data` was written to the file at `off`: the shared pages get it too.
pub fn file_written(path: &Path, off: u64, data: &[u8]) {
    let Some(f) = shared_of(path) else { return };
    f.each(off, data.len(), |at, n, from| {
        // SAFETY: `at` is `n` bytes of the file's frame.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr().add(from), at, n) };
    });
    f.writes.fetch_add(1, Ordering::Release);
}

/// `buf` was read from the file at `off`: what the shared pages hold is
/// newer.
pub fn file_read(path: &Path, off: u64, buf: &mut [u8]) {
    let Some(f) = shared_of(path) else { return };
    f.each(off, buf.len(), |at, n, from| {
        // SAFETY: `at` is `n` bytes of the file's frame.
        unsafe { core::ptr::copy_nonoverlapping(at as *const u8, buf.as_mut_ptr().add(from), n) };
    });
}

/// The file was cut to `len` bytes: what was past it reads as zeroes.
pub fn file_truncated(path: &Path, len: u64) {
    let Some(f) = shared_of(path) else { return };
    let end = f.pages.lock().keys().next_back().map_or(0, |n| (n + 1) * PAGE_SIZE);
    if end > len {
        f.each(len, (end - len) as usize, |at, n, _| {
            // SAFETY: `at` is `n` bytes of the file's frame.
            unsafe { core::ptr::write_bytes(at, 0, n) };
        });
    }
    f.writes.fetch_add(1, Ordering::Release);
}

/// The file was removed or renamed: its mappings keep their memory, new
/// mappings of the name map the new file.
pub fn file_gone(path: &Path) {
    if SHARED_COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    let key = map_key(path);
    let mut all = SHARED_FILES.lock();
    let before = all.len();
    all.retain(|f| {
        let gone = at_or_under(&f.key, &key);
        if gone {
            f.detached.store(true, Ordering::Relaxed);
        }
        !gone
    });
    SHARED_COUNT.fetch_sub(before - all.len(), Ordering::Relaxed);
}

/// Whether the file with the map key `key` is the one keyed `base`, or in
/// that folder (a folder renamed or removed takes its files with it).
fn at_or_under(key: &str, base: &str) -> bool {
    let base = base.trim_end_matches('/');
    key == base || key.strip_prefix(base).is_some_and(|rest| rest.starts_with('/'))
}

/// fsync: the shared pages of the file go back to it.
pub fn sync_file(path: &Path) {
    if let Some(f) = shared_of(path) {
        f.write_back();
    }
}

/// Writes back the shared files no mapping holds any more, and lets them
/// go (called where mappings end, outside any lock).
pub fn sweep_shared() {
    if SHARED_COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    let idle: Vec<Arc<SharedFile>> = SHARED_FILES.lock().iter().filter(|f| Arc::strong_count(f) == 1).cloned().collect();
    if idle.is_empty() {
        return;
    }
    for f in &idle {
        f.write_back();
    }
    // Those still unused (only here and in `idle`) go; one mapped again
    // meanwhile stays.
    let mut all = SHARED_FILES.lock();
    let before = all.len();
    all.retain(|f| !(Arc::strong_count(f) == 2 && idle.iter().any(|g| Arc::ptr_eq(f, g))));
    SHARED_COUNT.fetch_sub(before - all.len(), Ordering::Relaxed);
    drop(all);
    drop(idle);
}

/// msync: the shared files mapped in the range go back to their files.
pub fn sys_msync(addr: u64, len: u64) -> i64 {
    if !addr.is_multiple_of(PAGE_SIZE) {
        return -err::EINVAL;
    }
    let end = addr.saturating_add(len);
    let files: Vec<Arc<SharedFile>> = with_state(|st| {
        st.vmas
            .range(..end)
            .filter(|&(&s, v)| s < end && v.end > addr)
            .filter_map(|(_, v)| match &v.backing {
                Backing::SharedFile(f) => Some(f.clone()),
                _ => None,
            })
            .collect()
    });
    for f in files {
        f.write_back();
    }
    0
}

/// Whether `addr` is in a shared mapping (of shared memory or of a file),
/// where a futex is the same one for every process that maps it.
pub fn shared_at(addr: u64) -> bool {
    super::try_state(|st| {
        st.vmas.range(..=addr).next_back().is_some_and(|(_, v)| addr < v.end && matches!(v.backing, Backing::Shm(_, true) | Backing::SharedFile(_)))
    })
    .unwrap_or(false)
}

/// An area the loader placed (see `LinuxState::images`).
#[derive(Clone)]
pub struct Image {
    pub start: u64,
    pub end: u64,
    pub prot: u32,
    pub off: u64,
    pub name: Arc<str>,
}

fn map_key(path: &Path) -> String {
    alloc::format!("{path}").to_ascii_lowercase()
}

/// The file open as `fd`, for a mapping (shared between mappings of it).
fn mapped_file(fd: i32) -> Result<Arc<FileData>, i64> {
    let path = super::fd::file_path(fd).ok_or(-err::EBADF)?;
    let st = crate::fs::stat(&path).map_err(|e| -super::errno(user::fs_error(e)))?;
    let key = map_key(&path);
    let mut cache = MAPPED.lock();
    cache.retain(|m| m.strong_count() > 0);
    if let Some(data) = cache.iter().filter_map(Weak::upgrade).find(|d| d.key == key && d.size == st.size && d.modified == st.modified) {
        return Ok(data);
    }
    let name = super::show_path(&path);
    let data = Arc::new(FileData { path, key, name, size: st.size, modified: st.modified, pages: IrqLock::new(BTreeMap::new()) });
    cache.push(Arc::downgrade(&data));
    Ok(data)
}

/// A file that is about to change, be replaced or go: the mappings of it
/// made so far keep it as it is now (as private mappings do), new ones
/// read the new one.
pub fn forget_file(path: &Path) {
    let key = map_key(path);
    let gone: Vec<Arc<FileData>> = {
        let mut cache = MAPPED.lock();
        let gone = cache.iter().filter_map(Weak::upgrade).filter(|d| at_or_under(&d.key, &key)).collect();
        cache.retain(|m| m.upgrade().is_some_and(|d| !at_or_under(&d.key, &key)));
        gone
    };
    for d in gone {
        d.load_all();
    }
}

pub fn sys_mmap(addr: u64, len: u64, prot: u32, flags: u32, fd: i32, off: u64) -> i64 {
    // Any size up to the top of a program's half, as on Linux: V8 and Wine
    // reserve more than a terabyte (Chromium's pointer cage).
    if len == 0 || off % PAGE_SIZE != 0 {
        return -err::EINVAL;
    }
    if len > USER_TOP - MMAP_BASE {
        return -err::ENOMEM;
    }
    let len = mem::align_up(len, PAGE_SIZE);
    let shared = flags & MAP_SHARED != 0;
    let (backing, off) = if flags & MAP_ANONYMOUS != 0 {
        (if shared { Backing::Shm(super::shm::anonymous(len), true) } else { Backing::Anon }, 0)
    } else {
        let Some(d) = super::fd::get(fd) else { return -err::EBADF };
        let memfd = match &d.kind {
            // Writing through a shared map needs a descriptor open for
            // reading and writing, as on Linux (Chromium checks that its
            // read-only copies of shared memory are so).
            super::fd::Kind::Memfd { .. } if shared && prot & PROT_WRITE != 0 && d.flags.load(Ordering::Relaxed) & 3 != super::fd::O_RDWR => {
                return -err::EACCES;
            }
            super::fd::Kind::Memfd { shm, .. } => Some(shm.clone()),
            super::fd::Kind::Binder(b) => {
                // The area where transactions arrive: the driver writes,
                // the process reads.
                let shm = match super::binder::area(b, len, prot) {
                    Ok(s) => s,
                    Err(e) => return e,
                };
                let at = map(addr, len, prot, flags, Backing::Shm(shm, true), 0);
                if at >= 0 {
                    super::binder::mapped(b, at as u64);
                }
                return at;
            }
            super::fd::Kind::Drm(f) => {
                return match super::drm::mmap_target(f, off, len) {
                    Ok((bo, inner)) => map(addr, len, prot, flags, Backing::Device(bo), inner),
                    Err(e) => e,
                };
            }
            super::fd::Kind::I915(f) => {
                return match super::drm_core::mmap_target(&f.objs, off, len) {
                    Ok((bo, inner)) => map(addr, len, prot, flags, Backing::Device(bo), inner),
                    Err(e) => e,
                };
            }
            super::fd::Kind::Amdgpu(f) => {
                return match super::drm_core::mmap_target(&f.objs, off, len) {
                    Ok((bo, inner)) => map(addr, len, prot, flags, Backing::Device(bo), inner),
                    Err(e) => e,
                };
            }
            super::fd::Kind::DmaBuf(bo) => {
                return match super::drm::mmap_dmabuf(bo, off, len) {
                    Ok(inner) => map(addr, len, prot, flags, Backing::Device(bo.clone()), inner),
                    Err(e) => e,
                };
            }
            super::fd::Kind::Video(v) => {
                return match v.mmap_target(off, len) {
                    Ok(shm) => map(addr, len, prot, flags, Backing::Shm(shm, true), 0),
                    Err(e) => e,
                };
            }
            super::fd::Kind::Ashmem(a) => match a.map(len, prot) {
                Ok(shm) if shared => Some(shm),
                // A private mapping of a region is zeroes of its own.
                Ok(_) => return map(addr, len, prot, flags, Backing::Anon, 0),
                Err(e) => return e,
            },
            _ => None,
        };
        let file = if memfd.is_none() && shared {
            // A read-only view of a file this process opened to write also
            // shares the pages: databases such as bbolt and LMDB write with
            // write() and read through the mapping, which must see it.
            let writer = d.flags.load(Ordering::Relaxed) & (super::fd::O_WRONLY | super::fd::O_RDWR) != 0;
            match shared_file(fd, prot & PROT_WRITE != 0, writer) {
                Ok(f) => f,
                Err(e) => return e,
            }
        } else {
            None
        };
        match (memfd, file) {
            (Some(shm), _) => (Backing::Shm(shm, shared), off),
            (None, Some(file)) => (Backing::SharedFile(file), off),
            // A read-only shared mapping of a file that nothing maps to
            // write is as a private one (it cannot write).
            (None, None) => match mapped_file(fd) {
                Ok(d) => (Backing::File(d), off),
                Err(e) => return e,
            },
        }
    };
    map(addr, len, prot, flags, backing, off)
}

/// Reserves an area of `len` bytes (a multiple of the page size).
fn map(addr: u64, len: u64, prot: u32, flags: u32, backing: Backing, off: u64) -> i64 {
    let fixed = flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0;
    let mut old = Vec::new();
    let r = with_state(|st| {
        let at = if fixed {
            let Some(end) = addr.checked_add(len) else {
                return Err(-err::EINVAL);
            };
            if addr % PAGE_SIZE != 0 || addr == 0 || end > USER_TOP {
                return Err(-err::EINVAL);
            }
            if flags & MAP_FIXED_NOREPLACE != 0 && !free_range(st, addr, end) {
                return Err(-err::EEXIST);
            }
            old = cut(st, addr, end);
            addr
        } else if addr != 0 && addr % PAGE_SIZE == 0 && addr.checked_add(len).is_some_and(|e| e <= USER_TOP && free_range(st, addr, e)) {
            addr
        } else if flags & MAP_32BIT != 0 {
            find_low_gap(st, LOW_FROM, LOW_TO, len).ok_or(-err::ENOMEM)?
        } else {
            let at = find_gap(st, st.mmap_next, len).or_else(|| find_gap(st, MMAP_BASE, len)).ok_or(-err::ENOMEM)?;
            st.mmap_next = at + len;
            at
        };
        st.vmas.insert(at, Vma { end: at + len, prot, backing, off });
        Ok(at)
    });
    match r {
        Ok(at) => {
            if fixed {
                // Whatever was mapped there before is gone.
                release_pages(at, at + len);
            }
            drop(old);
            sweep_shared();
            at as i64
        }
        Err(e) => e,
    }
}

/// Maps shared memory `shm` (System V's shmat): at `addr` if not 0.
pub fn map_shared(addr: u64, len: u64, write: bool, shm: Arc<super::shm::Shm>) -> i64 {
    let prot = PROT_READ | if write { PROT_WRITE } else { 0 };
    let flags = MAP_SHARED | if addr != 0 { MAP_FIXED } else { 0 };
    map(addr, mem::align_up(len, PAGE_SIZE), prot, flags, Backing::Shm(shm, true), 0)
}

pub fn sys_munmap(addr: u64, len: u64) -> i64 {
    if addr % PAGE_SIZE != 0 || len == 0 || len > USER_TOP {
        return -err::EINVAL;
    }
    let end = addr.saturating_add(mem::align_up(len, PAGE_SIZE)).min(USER_TOP);
    let old = with_state(|st| cut(st, addr, end));
    release_pages(addr, end);
    drop(old);
    sweep_shared();
    0
}

pub fn sys_mprotect(addr: u64, len: u64, prot: u32) -> i64 {
    if addr % PAGE_SIZE != 0 {
        return -err::EINVAL;
    }
    if len == 0 {
        return 0;
    }
    if len > USER_TOP {
        return -err::ENOMEM;
    }
    let Some(end) = addr.checked_add(mem::align_up(len, PAGE_SIZE)).filter(|&e| e <= USER_TOP) else {
        return -err::ENOMEM;
    };
    with_state(|st| {
        let parts: Vec<(u64, Vma)> = st.vmas.range(..end).filter(|(&s, v)| s < end && v.end > addr).map(|(&s, v)| (s, v.clone())).collect();
        for (s, v) in parts {
            if let (Backing::SharedFile(f), true) = (&v.backing, prot & PROT_WRITE != 0) {
                f.written.store(true, Ordering::Relaxed);
            }
            let (a, b) = (s.max(addr), v.end.min(end));
            cut(st, a, b);
            st.vmas.insert(a, Vma { end: b, prot, backing: v.backing.clone(), off: v.off + (a - s) });
        }
    });
    // PROT_NONE keeps the pages and their contents, as on Linux: JITs, Wine
    // and garbage collectors take access away and give it back later and
    // expect the memory as it was. Its pages lose WRITE here, and the vma
    // with no rights refuses every fault from then on.
    {
        let cr3 = cpu::read_cr3();
        let mut changed = false;
        let mut p = addr;
        while let Some(q) = paging::next_user_page(cr3, p, end) {
            if let Some(e) = paging::entry_in(cr3, q) {
                let flags = e & !paging::ADDR_MASK & !paging::PRESENT;
                let new_flags = if prot & PROT_WRITE == 0 {
                    (flags & !paging::WRITE) | paging::READ_ONLY
                } else if e & (paging::COPY | paging::SHARED) == 0 {
                    (flags | paging::WRITE) & !paging::READ_ONLY
                } else {
                    flags & !paging::READ_ONLY
                };
                if new_flags != flags && paging::replace_in(cr3, q, e, e & paging::ADDR_MASK, new_flags) {
                    changed = true;
                }
            }
            p = q + PAGE_SIZE;
        }
        if changed {
            crate::arch::smp::shootdown_user(cr3);
        }
    }
    0
}

/// mremap: grows an area in place, or moves it: shared memory moves as it
/// is, other memory by copying the pages that were touched.
pub fn sys_mremap(old: u64, old_len: u64, new_len: u64, flags: u32) -> i64 {
    const MREMAP_MAYMOVE: u32 = 1;
    // Nothing mapped at `old` is EFAULT, as on Linux, not ENOMEM: programs
    // ask with mremap(addr, page, 2 pages, 0) whether a page is mapped (ART
    // looks so for free room below 4 GiB, and took ENOMEM for "taken"
    // everywhere, so dex2oat searched until its watchdog ended it).
    if old % PAGE_SIZE != 0 || new_len == 0 || old_len > USER_TOP || new_len > USER_TOP {
        return -err::EINVAL;
    }
    let old_len = mem::align_up(old_len, PAGE_SIZE);
    let new_len = mem::align_up(new_len, PAGE_SIZE);
    let Some(old_end) = old.checked_add(old_len).filter(|&e| e <= USER_TOP) else {
        return -err::EINVAL;
    };
    let Some(new_end) = old.checked_add(new_len).filter(|&e| e <= USER_TOP) else {
        return -err::ENOMEM;
    };
    if old.checked_add(PAGE_SIZE).is_none_or(|e| e > USER_TOP) || with_state(|st| free_range(st, old, old + PAGE_SIZE)) {
        return -err::EFAULT;
    }
    if new_len <= old_len {
        if old_len > new_len {
            sys_munmap(new_end, old_len - new_len);
        }
        return old as i64;
    }
    // Grow in place when the space after it is free.
    let grown = with_state(|st| {
        if free_range(st, old_end, new_end) {
            if let Some((_, v)) = st.vmas.range_mut(..old_end).next_back() {
                if v.end == old_end {
                    v.end = new_end;
                    return true;
                }
            }
        }
        false
    });
    if grown {
        return old as i64;
    }
    if flags & MREMAP_MAYMOVE == 0 {
        return -err::ENOMEM;
    }
    let area = with_state(|st| st.vmas.range(..=old).next_back().map(|(&s, v)| (v.prot, v.backing.clone(), v.off + (old - s))));
    let (prot, backing, off) = area.unwrap_or((PROT_READ | PROT_WRITE, Backing::Anon, 0));
    let shared = matches!(backing, Backing::Shm(_, true) | Backing::SharedFile(_));
    let new = map(0, new_len, prot, 0, backing, off);
    if new < 0 {
        return new;
    }
    // Copy only the pages that exist; the rest come from the backing.
    let cr3 = cpu::read_cr3();
    let mut at = old;
    while let Some(q) = (!shared).then(|| paging::next_user_page(cr3, at, old_end)).flatten() {
        let p = q - old;
        if fault(new as u64 + p, true) {
            // SAFETY: both pages are mapped user memory of this process.
            unsafe { core::ptr::copy_nonoverlapping(q as *const u8, (new as u64 + p) as *mut u8, PAGE_SIZE as usize) };
        }
        at = q + PAGE_SIZE;
    }
    sys_munmap(old, old_len);
    new
}

/// mincore: which pages of a range are in memory (one byte each in `vec`,
/// 1 for a page handed out). A range with a page no area, segment, heap
/// or stack holds is ENOMEM, as on Linux: programs ask it to learn whether
/// an address can be read at all (Mesa's EGL does, to tell a wl_egl_window's
/// version from an old one's pointer).
pub fn sys_mincore(addr: u64, len: u64, vec: u64) -> i64 {
    if addr % PAGE_SIZE != 0 {
        return -err::EINVAL;
    }
    if len == 0 {
        return 0;
    }
    if len > USER_TOP {
        return -err::ENOMEM;
    }
    let end = match addr.checked_add(mem::align_up(len, PAGE_SIZE)) {
        Some(e) if e <= USER_TOP => e,
        _ => return -err::ENOMEM,
    };
    let pages = ((end - addr) / PAGE_SIZE) as usize;
    const MAX_PAGES: usize = 1 << 20;
    if pages > MAX_PAGES {
        return -err::ENOMEM;
    }
    let cr3 = cpu::read_cr3();
    let mut chunk = [0u8; 4096];
    let mut p = addr;
    let mut off = 0usize;
    while p < end {
        let n = ((end - p) / PAGE_SIZE).min(chunk.len() as u64) as usize;
        for item in &mut chunk[..n] {
            let present = paging::user_accessible(cr3, p);
            if !present && with_state(|st| free_range(st, p, p + PAGE_SIZE)) {
                return -err::ENOMEM;
            }
            *item = present as u8;
            p += PAGE_SIZE;
        }
        let Some(dst) = vec.checked_add(off as u64) else { return -err::EFAULT };
        match super::user_bytes_mut(dst, n as u64) {
            Ok(b) => b.copy_from_slice(&chunk[..n]),
            Err(e) => return e,
        }
        off += n;
    }
    0
}

/// madvise: MADV_DONTNEED gives pages back; inside reserved areas they
/// come back as zeroes (or the file's bytes) when next touched. MADV_FREE
/// only allows that, for when memory is short: the pages stay (allocators
/// call it all the time, and giving pages back costs a TLB flush on every
/// processor running the program).
pub fn sys_madvise(addr: u64, len: u64, advice: u64) -> i64 {
    const MADV_DONTNEED: u64 = 4;
    if advice != MADV_DONTNEED {
        return 0;
    }
    if addr % PAGE_SIZE != 0 || len > USER_TOP {
        return -err::EINVAL;
    }
    let end = addr.saturating_add(mem::align_up(len, PAGE_SIZE)).min(USER_TOP);
    let ranges: Vec<(u64, u64)> = with_state(|st| st.vmas.range(..end).filter(|(&s, v)| s < end && v.end > addr).map(|(&s, v)| (s.max(addr), v.end.min(end))).collect());
    for (a, b) in ranges {
        release_pages(a, b);
    }
    0
}

/// A page fault at `addr`: gives the page if an area allows it. Returns
/// whether the access may be retried.
pub fn fault(addr: u64, write: bool) -> bool {
    fault_in(crate::task::current_pid(), cpu::read_cr3(), addr, write)
}

/// [`fault`] in process `pid`, whose page tables are `cr3`: the running
/// one, or another whose memory the kernel reaches (ptrace).
fn fault_in(pid: u32, cr3: u64, addr: u64, write: bool) -> bool {
    let page = addr & !(PAGE_SIZE - 1);
    // A page fork left to both processes, wherever it is (the program's
    // segments and its break are not areas).
    if let Some(e) = paging::entry_in(cr3, page) {
        // mprotect made it read-only: no copy makes it writable (Chromium
        // checks that the kernel refuses to write there).
        if write && e & paging::READ_ONLY != 0 {
            return false;
        }
        if write && e & paging::COPY != 0 {
            let ro = super::with_state_of(pid, |st| {
                st.vmas.range(..=page).next_back().is_some_and(|(_, v)| page < v.end && v.prot & PROT_WRITE == 0)
            })
            .unwrap_or(false);
            if ro {
                return false;
            }
            return copy_on_write_in(cr3, page);
        }
        // Already allowed: another processor still held the old, read-only
        // entry in its TLB (fork's copy made writable meanwhile by another
        // thread). The fault dropped that entry, so trying again works; the
        // break and the program's segments, which are no areas, need this.
        if e & paging::PRESENT != 0 && (!write || e & paging::WRITE != 0) && paging::user_accessible(cr3, page) {
            return true;
        }
    }
    let found = super::with_state_of(pid, |st| {
        let (&s, v) = st.vmas.range(..=page).next_back()?;
        (page < v.end && v.prot != 0).then(|| (s, v.clone()))
    })
    .flatten();
    let Some((start, vma)) = found else { return false };
    if write && vma.prot & PROT_WRITE == 0 {
        return false;
    }
    let w = if vma.prot & PROT_WRITE != 0 { paging::WRITE } else { 0 };
    if let Backing::Device(bo) = &vma.backing {
        // The device's memory: mapped as it is, never copied.
        if let Some(e) = paging::entry_in(cr3, page) {
            return e & paging::PRESENT != 0 && (!write || e & paging::WRITE != 0) && paging::user_accessible(cr3, page);
        }
        let Some((phys, cache)) = bo.page(vma.off + (page - start)) else { return false };
        return paging::map_vacant_in(cr3, page, phys, paging::USER | paging::SHARED | w | cache).is_some();
    }
    if let Some(e) = paging::entry_in(cr3, page) {
        if let (Backing::SharedFile(_) | Backing::Shm(_, true), true) = (&vma.backing, write && e & paging::WRITE == 0 && vma.prot & PROT_WRITE != 0) {
            // Mapped before mprotect let it write: the same frame, writable.
            return paging::replace_in(cr3, page, e, e & paging::ADDR_MASK, paging::USER | paging::SHARED | paging::WRITE) || paging::user_accessible(cr3, page);
        }
        if write && e & paging::WRITE == 0 {
            return copy_on_write_in(cr3, page);
        }
        return paging::user_accessible(cr3, page);
    }
    if paging::translate_in(cr3, page).is_some() {
        return paging::user_accessible(cr3, page);
    }
    let at = vma.off + (page - start);
    // A frame to map as it is (shared memory, or a file's page to read),
    // or what this mapping's own page starts as: a copy of a frame or
    // zeroes.
    let (shared, copy_of) = match &vma.backing {
        Backing::Anon => (None, None),
        Backing::Shm(shm, true) => match shm.frame(at / PAGE_SIZE) {
            Some(f) => (Some((f, w)), None),
            None => return false,
        },
        Backing::Shm(shm, false) => (None, shm.existing(at / PAGE_SIZE)),
        Backing::SharedFile(file) => match file.frame(at / PAGE_SIZE) {
            Some(f) => (Some((f, w)), None),
            None => return false,
        },
        Backing::File(file) => match file.frame(at / PAGE_SIZE) {
            Some(f) if write => (None, Some(f)),
            Some(f) => (Some((f, 0)), None),
            None => return false,
        },
        Backing::Device(_) => return false,
    };
    if let Some((f, write)) = shared {
        return paging::map_vacant_in(cr3, page, f, paging::USER | paging::SHARED | write).is_some();
    }
    let Some(phys) = frame::alloc() else { return false };
    if let Some(from) = copy_of {
        // SAFETY: two frames reached through the direct map; the new one
        // is not mapped anywhere yet.
        unsafe { core::ptr::copy_nonoverlapping(phys_to_virt(from) as *const u8, phys_to_virt(phys) as *mut u8, PAGE_SIZE as usize) };
    }
    match paging::map_vacant_in(cr3, page, phys, paging::USER | w) {
        Some(true) => true,
        // Another thread made the page meanwhile: the access goes there.
        Some(false) => {
            frame::free(phys);
            true
        }
        None => {
            frame::free(phys);
            false
        }
    }
}

/// A write to a page that maps a file's shared frame (read-only), or one
/// that fork left to both processes: the mapping gets a page of its own,
/// writable. Only the page tables are looked at (a read-only user page is
/// nothing else), so the kernel can come here when it writes to a
/// program's memory, whatever it holds.
pub fn copy_on_write(addr: u64) -> bool {
    copy_on_write_in(cpu::read_cr3(), addr)
}

fn copy_on_write_in(cr3: u64, addr: u64) -> bool {
    let page = addr & !(PAGE_SIZE - 1);
    let Some(e) = paging::entry_in(cr3, page) else { return false };
    if e & paging::USER == 0 {
        return false;
    }
    if e & paging::WRITE != 0 {
        return true; // another thread was first
    }
    if e & paging::COPY != 0 {
        return paging::unshare_in(cr3, page).unwrap_or(false);
    }
    if e & paging::SHARED == 0 {
        return false;
    }
    let Some(phys) = frame::alloc() else { return false };
    // SAFETY: the file's frame and a new one, through the direct map.
    unsafe { core::ptr::copy_nonoverlapping(phys_to_virt(e & paging::ADDR_MASK) as *const u8, phys_to_virt(phys) as *mut u8, PAGE_SIZE as usize) };
    if paging::replace_in(cr3, page, e, phys, paging::USER | paging::WRITE) {
        // Other processors running this program may still read the
        // file's frame through their TLBs.
        crate::arch::smp::shootdown_user(cr3);
    } else {
        frame::free(phys);
    }
    true
}

/// May process `pid` write `[addr, addr + len)` itself (every page in an
/// area mapped writable)? For process_vm_writev, which, unlike ptrace,
/// does not write through read-only mappings.
pub fn writable_in(pid: u32, addr: u64, len: u64) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    if pid == crate::task::current_pid() {
        // Its own memory: as a write there would go (the stack, the heap
        // and the program's data are no areas of `vmas`).
        let cr3 = cpu::read_cr3();
        let mut at = addr & !(PAGE_SIZE - 1);
        while at < end {
            let area = with_state(|st| st.vmas.range(..=at).next_back().filter(|(_, v)| at < v.end).map(|(_, v)| v.prot & PROT_WRITE != 0));
            let writable = |cr3| paging::entry_in(cr3, at).is_some_and(|e| e & paging::WRITE != 0);
            let ok = match area {
                Some(w) => w,
                None => writable(cr3) || (fault(at, true) && writable(cr3)),
            };
            if !ok {
                return false;
            }
            at += PAGE_SIZE;
        }
        return true;
    }
    super::with_state_of(pid, |st| {
        let mut at = addr & !(PAGE_SIZE - 1);
        while at < end {
            match st.vmas.range(..=at).next_back() {
                Some((_, v)) if at < v.end && v.prot & PROT_WRITE != 0 => at = v.end,
                _ => return false,
            }
        }
        true
    })
    .unwrap_or(false)
}

/// Reads another process's memory at `addr` into `buf`, or writes `buf`
/// there, for ptrace (PEEKDATA, POKEDATA). Pages it never touched are made
/// as a fault there would make them; a write reaches a read-only page too,
/// as Linux's FOLL_FORCE: a page shared with a file or after fork gets a
/// copy of its own, which stays read-only. False if part of it is not
/// mapped.
pub fn access_in(pid: u32, addr: u64, buf: &mut [u8], write: bool) -> bool {
    let Some(cr3) = user::cr3_of(pid) else { return false };
    let mut done = 0;
    while done < buf.len() {
        let at = addr + done as u64;
        if at >= USER_TOP {
            return false;
        }
        let page = at & !(PAGE_SIZE - 1);
        let n = ((page + PAGE_SIZE - at) as usize).min(buf.len() - done);
        if !paging::user_accessible(cr3, page) && !fault_in(pid, cr3, page, false) {
            return false;
        }
        if write {
            let Some(e) = paging::entry_in(cr3, page) else { return false };
            if e & paging::WRITE == 0 && e & (paging::COPY | paging::SHARED) != 0 {
                let shared_file = super::with_state_of(pid, |st| {
                    st.vmas.range(..=page).next_back().filter(|(_, v)| page < v.end).map(|(_, v)| (matches!(v.backing, Backing::SharedFile(_)), v.prot & PROT_WRITE != 0))
                })
                .flatten();
                // A file mapped shared and read-only is not written.
                if shared_file.is_some_and(|(s, _)| s) || !copy_on_write_in(cr3, page) {
                    return false;
                }
                if !shared_file.is_some_and(|(_, w)| w) {
                    if let Some(e) = paging::entry_in(cr3, page) {
                        paging::replace_in(cr3, page, e, e & paging::ADDR_MASK, paging::USER);
                    }
                }
                crate::arch::smp::shootdown_user(cr3);
            }
        }
        let Some(phys) = paging::translate_in(cr3, at) else { return false };
        let p = phys_to_virt(phys) as *mut u8;
        // SAFETY: `n` bytes within one user page of that process, reached
        // through the direct map.
        unsafe {
            if write {
                core::ptr::copy_nonoverlapping(buf.as_ptr().add(done), p, n);
            } else {
                core::ptr::copy_nonoverlapping(p, buf.as_mut_ptr().add(done), n);
            }
        }
        done += n;
    }
    true
}

/// Makes sure `[ptr, ptr + len)` is backed by pages (before the kernel
/// touches user memory on a program's behalf).
pub fn populate(ptr: u64, len: u64) {
    if len == 0 || ptr >= USER_TOP {
        return;
    }
    let cr3 = cpu::read_cr3();
    let end = ptr.saturating_add(len).min(USER_TOP);
    let mut p = ptr & !(PAGE_SIZE - 1);
    while p < end {
        // A file's page comes read-only; if the kernel writes there, it
        // makes the copy then.
        if !paging::user_accessible(cr3, p) {
            fault(p, false);
        }
        p += PAGE_SIZE;
    }
}

/// What is at `addr` in a Linux process: the file mapped there and the
/// offset in it (`libgtk-3.so.0+0x1234`), or the kind of memory.
pub fn describe(pid: u32, addr: u64) -> String {
    let image = super::with_state_of(pid, |st| st.images.iter().find(|i| i.start <= addr && addr < i.end).cloned()).flatten();
    if let Some(i) = image.filter(|i| !i.name.starts_with('[')) {
        return alloc::format!("{}+{:#x}", i.name.rsplit('/').next().unwrap_or(&i.name), addr - i.start + i.off);
    }
    let found = super::with_state_of(pid, |st| {
        let (&start, v) = st.vmas.range(..=addr).next_back()?;
        (addr < v.end).then(|| match &v.backing {
            Backing::File(f) => alloc::format!("{}+{:#x}", f.name.rsplit('/').next().unwrap_or(&f.name), addr - start + v.off),
            Backing::SharedFile(f) => alloc::format!("{}+{:#x}", f.name.rsplit('/').next().unwrap_or(&f.name), addr - start + v.off),
            _ => alloc::format!("{addr:#x} (memory, +{:#x})", addr - start),
        })
    })
    .flatten();
    found.unwrap_or_else(|| alloc::format!("{addr:#x} (not mapped)"))
}

/// Whether `addr` in process `pid` is in executable memory that no file
/// backs (code a program made at run time, such as a JIT's): the start of
/// that area, for the journal when a stack overflows.
pub fn anon_code(pid: u32, addr: u64) -> Option<u64> {
    super::with_state_of(pid, |st| {
        let (&start, v) = st.vmas.range(..=addr).next_back()?;
        let anon = !matches!(v.backing, Backing::File(_) | Backing::SharedFile(_));
        (addr < v.end && anon && v.prot & 4 != 0).then_some(start) // PROT_EXEC
    })
    .flatten()
}

/// The area around `addr` in process `pid`, for the journal when a page
/// fault goes to the program: its bounds and protection, or where the
/// nearest areas end and start when none holds it.
/// What an area holds, for the journal: the file and where in it.
fn backing_name(v: &Vma) -> String {
    let file = |name: &str| String::from(name.rsplit('/').next().unwrap_or(name));
    match &v.backing {
        Backing::Anon => String::from("anonymous"),
        Backing::File(f) => alloc::format!("{} at {:#x} of {:#x}", file(&f.name), v.off, f.size),
        Backing::Shm(m, shared) => alloc::format!("{} ({})", m.name, if *shared { "shared" } else { "private" }),
        Backing::SharedFile(f) => alloc::format!("{} at {:#x} (shared)", file(&f.name), v.off),
        Backing::Device(_) => String::from("device"),
    }
}

pub fn area_at(pid: u32, addr: u64) -> String {
    super::with_state_of(pid, |st| {
        let below = st.vmas.range(..=addr).next_back().map(|(&s, v)| (s, v.end, v.prot, backing_name(v)));
        match below {
            Some((s, e, prot, what)) if addr < e => alloc::format!("area {s:#x}-{e:#x} prot {prot}, {what}"),
            _ => {
                let above = st.vmas.range(addr..).next().map(|(&s, _)| s);
                alloc::format!("no area: the one below ends at {:#x}, the next starts at {:#x}", below.map_or(0, |b| b.1), above.unwrap_or(0))
            }
        }
    })
    .unwrap_or_default()
}

/// The areas of process `pid`, for /proc/<pid>/maps, by address: start,
/// end, protection, offset in the file and its name (or [heap], [stack]).
pub fn areas(pid: u32) -> Vec<(u64, u64, u32, u64, String)> {
    let mut out = super::with_state_of(pid, |st| {
        let mut out: Vec<(u64, u64, u32, u64, String)> = st.images.iter().map(|i| (i.start, i.end, i.prot, i.off, String::from(&*i.name))).collect();
        let heap_end = mem::align_up(st.brk_cur, PAGE_SIZE);
        if heap_end > st.brk_start {
            out.push((st.brk_start, heap_end, PROT_READ | PROT_WRITE, 0, String::from("[heap]")));
        }
        for (&s, v) in &st.vmas {
            // The stack's reserve is in its [stack] line.
            if st.images.iter().any(|i| i.start <= s && v.end <= i.end) {
                continue;
            }
            let name = match &v.backing {
                Backing::File(f) => f.name.clone(),
                Backing::SharedFile(f) => f.name.clone(),
                _ => String::new(),
            };
            out.push((s, v.end, v.prot, v.off, name));
        }
        out
    })
    .unwrap_or_default();
    out.sort_by_key(|a| a.0);
    out
}

pub fn new_map() -> BTreeMap<u64, Vma> {
    BTreeMap::new()
}
