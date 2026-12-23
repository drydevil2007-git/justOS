//! The live CD's second volume: what the installer copies besides the
//! running system's files.
//!
//! The live system runs from a volume read into memory at boot, which has
//! no room for the Linux programs (Firefox, GTK, dpkg: hundreds of MiB).
//! `justtool iso --extra` puts them in a second JustFS volume ("Linux") at
//! the end of the CD, and says in `sys:/system/install/extra` how long it
//! is and its SHA-256 (`size=…`, `sha256=…`). The CD's end is where its
//! volume descriptor (sector 16) says, on a CD as on a USB stick the CD
//! image was written to. The volume is read whole and its SHA-256 checked
//! before anything is copied from it, then opened read-only.

use crate::dev::block::{self, Disk, DiskBlocks};
use crate::fs;
use crate::sync::Mutex;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use justfs::{Fs, Kind};
use justtls::sha2::Sha256;

const LOCATION: &str = "sys:/system/install/extra";
const CD_SECTOR: u64 = 2048;

static OPEN: Mutex<Option<Fs<DiskBlocks>>> = Mutex::new(None);

struct Clock;

impl justfs::Clock for Clock {
    fn now(&self) -> u64 {
        crate::time::utc()
    }
}

static CLOCK: Clock = Clock;

/// What the system volume says of the second volume: its size and SHA-256.
fn expected() -> Option<(u64, [u8; 32])> {
    let path = fs::abs(LOCATION).ok()?;
    let text = fs::read_file(&path).ok()?;
    let text = core::str::from_utf8(&text).ok()?;
    let (mut size, mut sha) = (None, None);
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("size=") {
            size = v.trim().parse::<u64>().ok();
        } else if let Some(v) = line.strip_prefix("sha256=") {
            let v = v.trim().as_bytes();
            if v.len() == 64 {
                let mut out = [0u8; 32];
                for (i, b) in out.iter_mut().enumerate() {
                    let d = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
                    *b = d(v[2 * i])? << 4 | d(v[2 * i + 1])?;
                }
                sha = Some(out);
            }
        }
    }
    Some((size?, sha?))
}

/// How big the second volume is (0 without one): room the installed
/// system needs besides the running one's files.
pub fn size() -> u64 {
    expected().map_or(0, |(size, _)| size)
}

/// Where a CD image on `disk` ends, in bytes: its volume size.
fn cd_end(disk: &Arc<Disk>) -> Option<u64> {
    let ss = disk.sector_size as u64;
    if ss == 0 || CD_SECTOR % ss != 0 {
        return None;
    }
    let mut pvd = vec![0u8; CD_SECTOR as usize];
    if disk.read(16 * CD_SECTOR / ss, &mut pvd) != justdk::OK || pvd[0] != 1 || &pvd[1..6] != b"CD001" {
        return None;
    }
    let sectors = u32::from_le_bytes(pvd[80..84].try_into().ok()?) as u64;
    Some(sectors * CD_SECTOR)
}

/// The second volume on `disk`, if it is there and whole.
fn on_disk(disk: &Arc<Disk>, size: u64, sha: &[u8; 32]) -> Option<Arc<Disk>> {
    let ss = disk.sector_size as u64;
    let end = cd_end(disk)?;
    let start = end.checked_sub(size)?;
    if start % ss != 0 || size % ss != 0 || end > disk.sectors * ss {
        return None;
    }
    let part = block::view(disk, start / ss, size / ss)?;
    crate::info!("install", "{}: checking the Linux programs ({} MiB)", disk.name, size >> 20);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut off = 0u64;
    while off < size {
        let n = (size - off).min(buf.len() as u64) as usize;
        if part.read(off / ss, &mut buf[..n]) != justdk::OK {
            crate::warn!("install", "{}: cannot read the Linux programs at {off}", disk.name);
            return None;
        }
        h.update(&buf[..n]);
        off += n as u64;
    }
    if &h.finish() != sha {
        crate::warn!("install", "{}: the Linux programs do not match their SHA-256: a damaged disc?", disk.name);
        return None;
    }
    Some(part)
}

/// Opens the second volume, if this system has one and it can be read
/// whole: `Ok(false)` otherwise (the installation goes on without it).
pub fn open() -> Result<bool, String> {
    let Some((size, sha)) = expected() else { return Ok(false) };
    let mut open = OPEN.lock();
    if open.is_some() {
        return Ok(true);
    }
    for disk in block::list().into_iter().filter(|d| d.parent.is_none()) {
        if let Some(part) = on_disk(&disk, size, &sha) {
            let fs = Fs::mount(DiskBlocks::new(part), &CLOCK).map_err(|e| format!("programmi Linux sul disco di installazione: {e}"))?;
            crate::info!("install", "{}: the Linux programs are there", disk.name);
            *open = Some(fs);
            return Ok(true);
        }
    }
    // A CD drive the system cannot read yet (no ATAPI driver), or a disc
    // taken out: justOS goes on without them; `deb get firefox-esr` and
    // the Store bring them later.
    crate::warn!("install", "the Linux programs are not readable on the installation medium: installing without them");
    Ok(false)
}

/// Forgets the second volume (after an installation).
pub fn close() {
    *OPEN.lock() = None;
}

/// One thing on the second volume.
pub struct Entry {
    pub path: String,
    pub kind: Kind,
    pub size: u64,
    pub flags: u8,
    pub mode: u16,
    pub link: String,
}

/// Everything on the open second volume, each folder before what is in it;
/// `enter` says whether to go into a folder.
pub fn walk(enter: &dyn Fn(&str) -> bool) -> Result<Vec<Entry>, String> {
    let mut guard = OPEN.lock();
    let fs = guard.as_mut().ok_or("i programmi Linux non sono aperti")?;
    let err = |p: &str, e: justfs::Error| format!("programmi Linux: {p}: {e}");
    let mut out = Vec::new();
    let root = fs.lookup("/").map_err(|e| err("/", e))?;
    let mut dirs = vec![(String::new(), root)];
    while let Some((dir, id)) = dirs.pop() {
        let entries = fs.read_dir(id).map_err(|e| err(&dir, e))?;
        for e in entries {
            let path = format!("{dir}/{}", e.name);
            let n = fs.node(e.node).map_err(|x| err(&path, x))?;
            let link = if n.kind == Kind::Link { fs.read_link(e.node).map_err(|x| err(&path, x))? } else { String::new() };
            if n.kind == Kind::Dir && enter(&path) {
                dirs.push((path.clone(), e.node));
            }
            out.push(Entry { path, kind: n.kind, size: n.size, flags: n.flags, mode: n.mode, link });
        }
    }
    Ok(out)
}

/// Reads a file of the second volume at `off`.
pub fn read_at(path: &str, off: u64, buf: &mut [u8]) -> Result<usize, String> {
    let mut guard = OPEN.lock();
    let fs = guard.as_mut().ok_or("i programmi Linux non sono aperti")?;
    let id = fs.lookup(path).map_err(|e| format!("{path}: {e}"))?;
    fs.read(id, off, buf).map_err(|e| format!("{path}: {e}"))
}
