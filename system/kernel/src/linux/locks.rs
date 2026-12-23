//! File locks: `flock`, and `fcntl`'s record locks, of a process (POSIX) or
//! of an open file (OFD). SQLite, Firefox, dpkg and wineserver keep two
//! programs off one file with them.
//!
//! As on Linux, `flock` and the record locks do not see each other; a
//! process's record locks go when it closes *any* descriptor of the file,
//! the others with the last copy of their descriptor.

use super::fd::{Desc, Kind};
use super::{err, user_bytes, user_bytes_mut};
use crate::fs;
use crate::sync::IrqLock;
use crate::task::{self, WaitQueue};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

/// A file: its volume and its node there (every path to it is the same
/// file), or shared memory by its address.
#[derive(Clone, PartialEq)]
enum File {
    Node(String, u32),
    Memory(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Process(u32),
    /// An open file, by the address of its [`Desc`].
    Open(usize),
}

struct Lock {
    file: File,
    /// Its path when locked: a deleted file has no node to find it by.
    path: Option<fs::Path>,
    owner: Owner,
    flock: bool,
    write: bool,
    /// The first and the last byte (`u64::MAX`: to the end, however long).
    first: u64,
    last: u64,
}

static LOCKS: IrqLock<Vec<Lock>> = IrqLock::new(Vec::new());
/// How many there are, for closing files without a look at the table.
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// Told whenever one goes.
static FREED: WaitQueue = WaitQueue::new();
/// Processes that wait for a record lock, and for whom (deadlocks).
static WAITING: IrqLock<BTreeMap<u32, u32>> = IrqLock::new(BTreeMap::new());

/// What a call asks for.
struct Want {
    file: File,
    path: Option<fs::Path>,
    owner: Owner,
    flock: bool,
    write: bool,
    first: u64,
    last: u64,
}

impl Want {
    fn against(&self, l: &Lock) -> bool {
        l.flock == self.flock
            && l.owner != self.owner
            && (l.write || self.write)
            && l.first <= self.last
            && self.first <= l.last
            && l.file == self.file
    }
}

/// Takes `first..=last` out of the owner's locks on the file. Whether
/// anything was there.
fn cut(all: &mut Vec<Lock>, w: &Want) -> bool {
    let mut rest = Vec::new();
    let before = all.len();
    all.retain(|l| {
        if l.flock != w.flock || l.owner != w.owner || l.first > w.last || w.first > l.last || l.file != w.file {
            return true;
        }
        let part = |first, last| Lock { file: l.file.clone(), path: l.path.clone(), owner: l.owner, flock: l.flock, write: l.write, first, last };
        if l.first < w.first {
            rest.push(part(l.first, w.first - 1));
        }
        if l.last > w.last {
            rest.push(part(w.last + 1, l.last));
        }
        false
    });
    let found = all.len() != before;
    all.append(&mut rest);
    found
}

/// Takes the lock, or says whose lock is in the way.
fn take(w: &Want) -> Result<(), Owner> {
    let mut all = LOCKS.lock();
    if let Some(l) = all.iter().find(|l| w.against(l)) {
        return Err(l.owner);
    }
    let had = cut(&mut all, w);
    // Neighbours of the same kind become one: a program that locks a file
    // byte by byte does not fill the table.
    let (mut first, mut last) = (w.first, w.last);
    all.retain(|l| {
        let joins = l.flock == w.flock
            && l.owner == w.owner
            && l.write == w.write
            && (l.last.checked_add(1) == Some(first) || last.checked_add(1) == Some(l.first))
            && l.file == w.file;
        if joins {
            first = first.min(l.first);
            last = last.max(l.last);
        }
        !joins
    });
    all.push(Lock { file: w.file.clone(), path: w.path.clone(), owner: w.owner, flock: w.flock, write: w.write, first, last });
    COUNT.store(all.len(), Ordering::Relaxed);
    drop(all);
    // A write lock may have become a read one.
    if had {
        FREED.notify_all();
    }
    Ok(())
}

fn give_back(w: &Want) {
    let mut all = LOCKS.lock();
    let had = cut(&mut all, w);
    COUNT.store(all.len(), Ordering::Relaxed);
    drop(all);
    if had {
        FREED.notify_all();
    }
}

/// Drops every lock `gone` says.
fn sweep(gone: impl Fn(&Lock) -> bool) {
    if COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut all = LOCKS.lock();
    let before = all.len();
    all.retain(|l| !gone(l));
    let fewer = all.len() != before;
    COUNT.store(all.len(), Ordering::Relaxed);
    drop(all);
    if fewer {
        FREED.notify_all();
    }
}

fn file_of(d: &Desc) -> Option<(File, Option<fs::Path>)> {
    match &d.kind {
        Kind::File { path, .. } | Kind::Dir { path, .. } => {
            let node = fs::stat(path).ok()?.node;
            Some((File::Node(path.volume.to_ascii_lowercase(), node), Some(path.clone())))
        }
        Kind::Memfd { shm, .. } => Some((File::Memory(alloc::sync::Arc::as_ptr(shm) as usize), None)),
        _ => None,
    }
}

/// The calling process closed a descriptor of `d`: its record locks on that
/// file go, whichever descriptor they were made with. Not to be called with
/// the state lock held (it may read the disk).
pub fn closed(d: &Desc) {
    if COUNT.load(Ordering::Relaxed) == 0 {
        return;
    }
    let me = Owner::Process(task::current_pid());
    if !LOCKS.lock().iter().any(|l| l.owner == me) {
        return;
    }
    let path = match &d.kind {
        Kind::File { path, .. } | Kind::Dir { path, .. } => Some(path),
        _ => None,
    };
    let file = file_of(d).map(|(f, _)| f);
    sweep(|l| l.owner == me && (file.as_ref() == Some(&l.file) || path.is_some() && l.path.as_ref() == path));
}

/// The last copy of an open file went (its descriptor's address).
pub fn dropped(d: &Desc) {
    let open = Owner::Open(d as *const Desc as usize);
    sweep(|l| l.owner == open);
}

/// A process ended.
pub fn forget(pid: u32) {
    sweep(|l| l.owner == Owner::Process(pid));
}

/// Whether `pid` waiting for `other` closes a circle of processes that wait
/// for each other.
fn circle(pid: u32, other: u32) -> bool {
    let waiting = WAITING.lock();
    let mut at = other;
    for _ in 0..=waiting.len() {
        if at == pid {
            return true;
        }
        match waiting.get(&at) {
            Some(&next) => at = next,
            None => return false,
        }
    }
    false
}

fn lock(w: &Want, wait: bool) -> i64 {
    let me = match w.owner {
        Owner::Process(pid) => Some(pid),
        Owner::Open(_) => None,
    };
    let out = loop {
        let Err(whose) = take(w) else { break 0 };
        if !wait {
            break -err::EAGAIN;
        }
        if let (Some(me), Owner::Process(other)) = (me, whose) {
            if circle(me, other) {
                break -err::EDEADLK;
            }
            WAITING.lock().insert(me, other);
        }
        if let Some(e) = super::signal::interrupted() {
            break e;
        }
        let until = crate::time::uptime_ms() + 200;
        task::wait_any(&[&FREED], Some(until), || (!LOCKS.lock().iter().any(|l| w.against(l))).then_some(()));
    };
    if let (true, Some(me)) = (wait, me) {
        WAITING.lock().remove(&me);
    }
    out
}

pub fn sys_flock(fd: i32, op: u32) -> i64 {
    const LOCK_SH: u32 = 1;
    const LOCK_EX: u32 = 2;
    const LOCK_NB: u32 = 4;
    const LOCK_UN: u32 = 8;
    let Some(d) = super::fd::get(fd) else { return -err::EBADF };
    let what = op & !LOCK_NB;
    if !matches!(what, LOCK_SH | LOCK_EX | LOCK_UN) {
        return -err::EINVAL;
    }
    // Pipes, sockets and devices: nobody shares those by name here.
    let Some((file, path)) = file_of(&d) else { return 0 };
    let owner = Owner::Open(alloc::sync::Arc::as_ptr(&d) as usize);
    let w = Want { file, path, owner, flock: true, write: what == LOCK_EX, first: 0, last: u64::MAX };
    if what == LOCK_UN {
        give_back(&w);
        return 0;
    }
    if op & LOCK_NB == 0 {
        // Another kind of lock is a new one, as on Linux: two programs that
        // both go from reading to writing do not wait for each other.
        let other = LOCKS.lock().iter().any(|l| l.flock && l.owner == owner && l.write != w.write);
        if other {
            give_back(&w);
        }
    }
    lock(&w, op & LOCK_NB == 0)
}

/// The bytes a `struct flock` names, first and last.
fn range(whence: i64, start: i64, len: i64) -> Result<(u64, u64), i64> {
    let from = whence.checked_add(start).ok_or(-err::EOVERFLOW)?;
    let (first, last) = match len {
        0 => (from, u64::MAX),
        1.. => (from, from.checked_add(len - 1).ok_or(-err::EOVERFLOW)? as u64),
        _ => (from.checked_add(len).ok_or(-err::EINVAL)?, (from - 1) as u64),
    };
    if first < 0 {
        return Err(-err::EINVAL);
    }
    Ok((first as u64, last))
}

/// `fcntl`'s F_GETLK (`test`), F_SETLK and F_SETLKW (`wait`), and the same of
/// an open file (`ofd`), with the `struct flock` at `arg`.
pub fn sys_record(d: &alloc::sync::Arc<Desc>, arg: u64, ofd: bool, test: bool, wait: bool) -> i64 {
    const F_RDLCK: i16 = 0;
    const F_WRLCK: i16 = 1;
    const F_UNLCK: i16 = 2;
    let b = match user_bytes(arg, 32) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let i64_at = |at: usize| i64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let kind = i16::from_le_bytes([b[0], b[1]]);
    let whence = i16::from_le_bytes([b[2], b[3]]);
    let (start, len, pid) = (i64_at(8), i64_at(16), i32::from_le_bytes(b[24..28].try_into().unwrap()));
    if !matches!(kind, F_RDLCK | F_WRLCK | F_UNLCK) || test && kind == F_UNLCK || ofd && pid != 0 {
        return -err::EINVAL;
    }
    // Reading locks want a file open for reading, writing ones for writing.
    let access = d.flags.load(Ordering::Relaxed) & 3;
    if !test && (kind == F_RDLCK && access == 1 || kind == F_WRLCK && access == 0) {
        return -err::EBADF;
    }
    let Some((file, path)) = file_of(d) else {
        // As if nobody else had it.
        if test {
            return match user_bytes_mut(arg, 32) {
                Ok(b) => {
                    b[..2].copy_from_slice(&F_UNLCK.to_le_bytes());
                    0
                }
                Err(e) => e,
            };
        }
        return 0;
    };
    let from = match (whence, &d.kind) {
        (0, _) => 0,
        (1, Kind::File { pos, .. } | Kind::Memfd { pos, .. }) => *pos.lock() as i64,
        (2, Kind::File { path, .. }) => fs::stat(path).map_or(0, |s| s.size as i64),
        (2, Kind::Memfd { shm, .. }) => shm.size() as i64,
        _ => return -err::EINVAL,
    };
    let (first, last) = match range(from, start, len) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let owner = if ofd { Owner::Open(alloc::sync::Arc::as_ptr(d) as usize) } else { Owner::Process(task::current_pid()) };
    let w = Want { file, path, owner, flock: false, write: kind == F_WRLCK, first, last };
    if !test {
        if kind == F_UNLCK {
            give_back(&w);
            return 0;
        }
        return lock(&w, wait);
    }
    let found = LOCKS.lock().iter().find(|l| w.against(l)).map(|l| (l.write, l.first, l.last, l.owner));
    let b = match user_bytes_mut(arg, 32) {
        Ok(b) => b,
        Err(e) => return e,
    };
    match found {
        None => b[..2].copy_from_slice(&F_UNLCK.to_le_bytes()),
        Some((write, first, last, owner)) => {
            let len = if last == u64::MAX { 0 } else { last - first + 1 };
            let pid = match owner {
                Owner::Process(p) => super::ns::local(p) as i32,
                Owner::Open(_) => -1,
            };
            b[..2].copy_from_slice(&if write { F_WRLCK } else { F_RDLCK }.to_le_bytes());
            b[2..4].copy_from_slice(&0i16.to_le_bytes());
            b[8..16].copy_from_slice(&first.to_le_bytes());
            b[16..24].copy_from_slice(&len.to_le_bytes());
            b[24..28].copy_from_slice(&pid.to_le_bytes());
        }
    }
    0
}
