//! Running Linux programs.
//!
//! justOS loads statically linked Linux executables (built against musl or
//! glibc, or by the Go and Rust toolchains) and serves the Linux system
//! calls they make. Programs arrive on the `syscall` instruction (see
//! [`crate::arch::syscall`]) with the call number in `rax` and arguments in
//! `rdi, rsi, rdx, r10, r8, r9`, as on Linux for x86-64.
//!
//! What is there: files and folders (the Linux file tree is a view of the
//! process's justOS volume), the console as a terminal ([`tty`]), memory with
//! demand paging ([`mm`]), threads and futexes ([`thread`]), pipes and
//! eventfds ([`fd`]), TCP and UDP sockets ([`sock`]), local sockets that
//! pass descriptors along ([`unix`]), shared memory ([`shm`]), poll, select
//! and epoll
//! ([`poll`]), clocks and randomness. Dynamically linked programs start in
//! the dynamic loader they name (glibc's ld-linux-x86-64.so.2, found on the
//! volume like any file), which maps their shared libraries with `mmap`.
//! New processes come from fork, vfork and posix_spawn, and execve
//! replaces a program (scripts with `#!` too); parents wait for children
//! with wait4. Signals ([`signal`]) run the program's handlers, as on Linux,
//! seccomp filters ([`seccomp`]) can sandbox a program's calls, and
//! namespaces ([`ns`]), capabilities and chroot give sandboxes a view of
//! their own.

pub mod amdgpu;
mod ashmem;
mod binder;
mod drm;
mod drm_core;
pub mod i915;
pub mod calls;
pub mod fd;
mod inotify;
mod itimer;
mod locks;
pub mod mm;
mod netlink;
pub mod ns;
pub mod opener;
mod poll;
mod ptrace;
pub mod pulse;
mod seccomp;
mod shm;
pub mod signal;
mod sock;
pub(crate) mod thread;
mod timerfd;
mod tty;
mod unix;
mod v4l2;
pub mod wayland;

use crate::arch::idt::TrapFrame;
use crate::fs::Path;
use crate::mem::{self, PAGE_SIZE};
use crate::sync::IrqLock;
use crate::task;
use crate::user;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use justdk::syscall::Error as JustError;

/// Seconds between the Unix epoch (1970) and justOS's epoch (2000).
pub const UNIX_2000: u64 = 946_684_800;

// ----------------------------------------------------------------------------
// Errors (Linux errno values, returned negated)

#[allow(dead_code)]
pub mod err {
    pub const EPERM: i64 = 1;
    pub const ENOENT: i64 = 2;
    pub const ESRCH: i64 = 3;
    pub const EIO: i64 = 5;
    pub const ECANCELED: i64 = 125;
    pub const ENODEV: i64 = 19;
    pub const EDEADLK: i64 = 35;
    pub const EINTR: i64 = 4;
    pub const E2BIG: i64 = 7;
    pub const ENOEXEC: i64 = 8;
    pub const EBADF: i64 = 9;
    pub const ECHILD: i64 = 10;
    pub const EAGAIN: i64 = 11;
    pub const EOVERFLOW: i64 = 75;
    pub const ENOMEM: i64 = 12;
    pub const EACCES: i64 = 13;
    pub const EFAULT: i64 = 14;
    pub const EBUSY: i64 = 16;
    pub const EEXIST: i64 = 17;
    pub const ENOTDIR: i64 = 20;
    pub const EISDIR: i64 = 21;
    pub const EINVAL: i64 = 22;
    pub const EMFILE: i64 = 24;
    pub const ENOTTY: i64 = 25;
    pub const EFBIG: i64 = 27;
    pub const ENOSPC: i64 = 28;
    pub const ESPIPE: i64 = 29;
    pub const EPIPE: i64 = 32;
    pub const ERANGE: i64 = 34;
    pub const ENOSYS: i64 = 38;
    pub const ENOTEMPTY: i64 = 39;
    pub const ENOTSOCK: i64 = 88;
    pub const EDESTADDRREQ: i64 = 89;
    pub const EMSGSIZE: i64 = 90;
    pub const EOPNOTSUPP: i64 = 95;
    pub const EAFNOSUPPORT: i64 = 97;
    pub const EPROTONOSUPPORT: i64 = 93;
    pub const EADDRINUSE: i64 = 98;
    pub const EADDRNOTAVAIL: i64 = 99;
    pub const ENETUNREACH: i64 = 101;
    pub const ECONNRESET: i64 = 104;
    pub const EISCONN: i64 = 106;
    pub const ENOTCONN: i64 = 107;
    pub const ETIME: i64 = 62;
    pub const ETIMEDOUT: i64 = 110;
    pub const ECONNREFUSED: i64 = 111;
    pub const EALREADY: i64 = 114;
    pub const EINPROGRESS: i64 = 115;
}

pub fn errno(e: JustError) -> i64 {
    match e {
        JustError::NotFound => err::ENOENT,
        JustError::Exists => err::EEXIST,
        JustError::NotDir => err::ENOTDIR,
        JustError::IsDir => err::EISDIR,
        JustError::NotEmpty => err::ENOTEMPTY,
        JustError::NoSpace => err::ENOSPC,
        JustError::InvalidName => err::EINVAL,
        JustError::ReadOnly => err::EACCES,
        JustError::Io => err::EACCES,
        JustError::BadHandle => err::EBADF,
        JustError::BadAddress => err::EFAULT,
        JustError::NoMemory => err::ENOMEM,
        JustError::BadProgram => err::ENOENT,
        JustError::Unknown => err::EINVAL,
        JustError::Timeout => err::ETIMEDOUT,
        JustError::Closed => err::EPIPE,
        JustError::Full => err::EAGAIN,
        JustError::TooLarge => err::EINVAL,
        JustError::Denied => err::EACCES,
        JustError::Cancelled => err::EINTR,
    }
}

// ----------------------------------------------------------------------------
// Per-process state

pub struct LinuxState {
    /// Open descriptors and their close-on-exec flag.
    pub fds: BTreeMap<i32, (Arc<fd::Desc>, bool)>,
    pub brk_start: u64,
    pub brk_cur: u64,
    pub mmap_next: u64,
    /// Areas reserved with mmap (and the stack), by start address.
    pub vmas: BTreeMap<u64, mm::Vma>,
    /// Per thread: where to write 0 and wake when it ends.
    pub clear_tid: BTreeMap<task::Tid, u64>,
    pub sigactions: [[u8; 32]; 65],
    /// Per thread: the signal mask and alternate stack.
    pub sigthreads: BTreeMap<task::Tid, signal::ThreadSig>,
    /// Signals sent and not yet taken.
    pub pending: Vec<signal::Pending>,
    /// The program, as a Linux path.
    pub exe: String,
    /// The permissions files and folders it makes do not get.
    pub umask: u32,
    /// What the loader placed (the program's and the dynamic loader's
    /// segments, the stack), for /proc/self/maps: start, end, protection,
    /// file offset and name.
    pub images: Vec<mm::Image>,
}

const BRK_BASE: u64 = 0x1000_0000_0000;

impl LinuxState {
    fn new() -> LinuxState {
        let mut fds = BTreeMap::new();
        let console = fd::Desc::new(fd::Kind::Console, fd::O_RDWR);
        for i in 0..3 {
            fds.insert(i, (console.clone(), false));
        }
        LinuxState {
            fds,
            brk_start: BRK_BASE,
            brk_cur: BRK_BASE,
            mmap_next: mm::MMAP_BASE,
            vmas: mm::new_map(),
            clear_tid: BTreeMap::new(),
            sigactions: [[0; 32]; 65],
            sigthreads: BTreeMap::new(),
            pending: Vec::new(),
            exe: String::new(),
            umask: 0o022,
            images: Vec::new(),
        }
    }
}

static STATES: IrqLock<BTreeMap<u32, LinuxState>> = IrqLock::new(BTreeMap::new());

/// Drops the Linux state of a process that is ending (closing its
/// descriptors outside the lock).
pub fn forget(pid: u32) {
    let st = STATES.lock().remove(&pid);
    if let Some(s) = &st {
        signal::forgotten(s);
    }
    drop(st);
    locks::forget(pid);
    mm::sweep_shared();
    seccomp::forget(pid);
    // The end of a PID namespace's init ends the namespace.
    for p in ns::exited(pid) {
        signal::kill(p);
    }
}

/// An ended process was waited for (or never will be): its ids in PID
/// namespaces go.
pub fn released(pid: u32) {
    ns::released(pid);
}

pub fn with_state<T>(f: impl FnOnce(&mut LinuxState) -> T) -> T {
    let pid = task::current_pid();
    let mut states = STATES.lock();
    f(states.entry(pid).or_insert_with(LinuxState::new))
}

/// Like [`with_state`], but only for a process that already has a Linux
/// state (never creates one: native programs fault through here too).
pub fn try_state<T>(f: impl FnOnce(&mut LinuxState) -> T) -> Option<T> {
    let pid = task::current_pid();
    let mut states = STATES.lock();
    states.get_mut(&pid).map(f)
}

/// Runs `f` on another process's Linux state, if it has one.
pub fn with_state_of<T>(pid: u32, f: impl FnOnce(&mut LinuxState) -> T) -> Option<T> {
    STATES.lock().get_mut(&pid).map(f)
}

/// The Linux state of a child made by fork or vfork: a copy of the
/// caller's, with the same open descriptions (as Linux shares them), memory
/// areas and signal setup.
pub fn fork_state(child: u32, tid: task::Tid) {
    let pid = task::current_pid();
    let me = task::current_tid();
    let mut states = STATES.lock();
    let copy = states.get(&pid).map(|st| LinuxState {
        fds: st.fds.clone(),
        brk_start: st.brk_start,
        brk_cur: st.brk_cur,
        mmap_next: st.mmap_next,
        vmas: st.vmas.clone(),
        clear_tid: BTreeMap::new(),
        sigactions: st.sigactions,
        sigthreads: signal::forked(st, me, tid),
        pending: Vec::new(),
        exe: st.exe.clone(),
        umask: st.umask,
        images: st.images.clone(),
    });
    if let Some(c) = copy {
        states.insert(child, c);
    }
}

/// sendmmsg / recvmmsg: several sendmsg or recvmsg calls, each message's
/// length written after its header (struct mmsghdr). Receiving waits only
/// for the first message; it stops at the first error after that.
fn sys_mmsg(fd: i32, vec: u64, count: u64, flags: u64, send: bool) -> i64 {
    const MSG_DONTWAIT: u64 = 0x40;
    const MSG_WAITFORONE: u64 = 0x1_0000;
    let mut done = 0u64;
    while done < count.min(1024) {
        let hdr = vec + done * 64;
        let f = if !send && done > 0 { (flags & !MSG_WAITFORONE) | MSG_DONTWAIT } else { flags & !MSG_WAITFORONE };
        let r = if send { sock::sys_sendmsg(fd, hdr, f) } else { sock::sys_recvmsg(fd, hdr, f) };
        if r < 0 {
            return if done > 0 { done as i64 } else { r };
        }
        if let Ok(len) = user_bytes_mut(hdr + 56, 4) {
            len.copy_from_slice(&(r as u32).to_le_bytes());
        }
        done += 1;
    }
    done as i64
}

/// The file at `path` is losing its name while descriptors still have it
/// open: as Linux keeps such a file until the last one closes (temporary
/// files, and Wine's shared memory, are made like that), its contents move
/// to memory and every descriptor of it, in every process, to that memory.
pub fn keep_open(path: &Path) {
    let same = |d: &fd::Desc| matches!(&d.kind, fd::Kind::File { path: p, .. } if p == path);
    let mut open: Vec<Arc<fd::Desc>> = Vec::new();
    for st in STATES.lock().values() {
        for (d, _) in st.fds.values() {
            if same(d) && !open.iter().any(|o| Arc::ptr_eq(o, d)) {
                open.push(d.clone());
            }
        }
    }
    if open.is_empty() {
        return;
    }
    // Read outside the lock; each open description keeps its position.
    let data = crate::fs::read_file(path).unwrap_or_default();
    let shm = shm::Shm::new(alloc::format!("{} (deleted)", show_path(path)), 0, 0);
    let _ = shm.write_at(0, &data);
    let moved: Vec<(Arc<fd::Desc>, Arc<fd::Desc>)> = open
        .into_iter()
        .map(|d| {
            let pos = match &d.kind {
                fd::Kind::File { pos, .. } => *pos.lock(),
                _ => 0,
            };
            let flags = d.flags.load(core::sync::atomic::Ordering::Relaxed);
            let new = fd::Desc::new(fd::Kind::Memfd { shm: shm.clone(), pos: IrqLock::new(pos) }, flags);
            (d, new)
        })
        .collect();
    let mut old = Vec::new();
    for st in STATES.lock().values_mut() {
        for (d, _) in st.fds.values_mut() {
            if let Some((_, new)) = moved.iter().find(|(o, _)| Arc::ptr_eq(o, d)) {
                old.push(core::mem::replace(d, new.clone()));
            }
        }
    }
    drop(old);
}

/// Where `p` is in `base`: "" if it is `base`, "/rest" if it is inside the
/// folder `base` (without case, as the volume compares names), None if
/// neither.
fn rest_under<'a>(p: &'a Path, base: &Path) -> Option<&'a str> {
    let b = base.inner.trim_end_matches('/');
    let n = b.len();
    if b.is_empty() || !p.volume.eq_ignore_ascii_case(&base.volume) || !p.inner.is_char_boundary(n) {
        return None;
    }
    let (head, rest) = p.inner.split_at(n);
    (head.eq_ignore_ascii_case(b) && (rest.is_empty() || rest.starts_with('/'))).then_some(rest)
}

/// The open descriptions (each once, from every process) of `from` or of
/// anything in the folder `from`, each with where it is in it ("" or
/// "/rest"), found before a rename (while every name still leads
/// somewhere). Names compare with their links followed: Wine opens files
/// through dosdevices/c: and renames them through drive_c.
pub fn open_under(from: &Path) -> Vec<(Arc<fd::Desc>, String)> {
    let Some(name) = from.inner.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).map(|n| n.to_ascii_lowercase()) else {
        return Vec::new();
    };
    // Only paths with that name in them can lead there (most renames, as
    // dpkg's, have no descriptor at all to follow).
    let names_it = |p: &Path| {
        let l = p.inner.to_ascii_lowercase();
        l.match_indices(name.as_str()).any(|(i, _)| l[..i].ends_with('/') && matches!(l.as_bytes().get(i + name.len()), None | Some(b'/')))
    };
    let mut seen: Vec<(Arc<fd::Desc>, Path)> = Vec::new();
    for st in STATES.lock().values() {
        for (d, _) in st.fds.values() {
            let (fd::Kind::File { path, .. } | fd::Kind::Dir { path, .. }) = &d.kind else { continue };
            if names_it(path) && !seen.iter().any(|(o, _)| Arc::ptr_eq(o, d)) {
                seen.push((d.clone(), path.clone()));
            }
        }
    }
    if seen.is_empty() {
        return Vec::new();
    }
    // Outside the lock: following links reads the volume.
    let real = crate::fs::real_path(from);
    seen.into_iter()
        .filter_map(|(d, p)| {
            let rest = rest_under(&p, from).map(String::from).or_else(|| rest_under(&crate::fs::real_path(&p), &real).map(String::from))?;
            Some((d, rest))
        })
        .collect()
}

/// A rename to `to` happened: as on Linux, where an open file stays open
/// whatever its name or its folder's name becomes, the descriptions found
/// by [`open_under`] follow it to the new name, in every process, keeping
/// their position. (Edge Update moves the files of its temporary folder
/// while a DLL there is still open; wineserver reuses that description for
/// the next process's mapping, and its fstat gave ENOENT.)
pub fn follow_rename(open: Vec<(Arc<fd::Desc>, String)>, to: &Path) {
    use core::sync::atomic::Ordering::Relaxed;
    if open.is_empty() {
        return;
    }
    let base = to.inner.trim_end_matches('/');
    let moved: Vec<(Arc<fd::Desc>, Arc<fd::Desc>)> = open
        .into_iter()
        .filter_map(|(d, rest)| {
            let path = Path { volume: to.volume.clone(), inner: alloc::format!("{base}{rest}") };
            let kind = match &d.kind {
                fd::Kind::File { pos, append, .. } => fd::Kind::File { path, pos: IrqLock::new(*pos.lock()), append: *append },
                fd::Kind::Dir { names, .. } => fd::Kind::Dir { path, names: IrqLock::new(names.lock().clone()) },
                _ => return None,
            };
            let new = fd::Desc::new(kind, d.flags.load(Relaxed));
            Some((d, new))
        })
        .collect();
    let mut old = Vec::new();
    for st in STATES.lock().values_mut() {
        for (d, _) in st.fds.values_mut() {
            if let Some((_, new)) = moved.iter().find(|(o, _)| Arc::ptr_eq(o, d)) {
                old.push(core::mem::replace(d, new.clone()));
            }
        }
    }
    // Dropped outside the lock.
    drop(old);
    drop(moved);
}

// ----------------------------------------------------------------------------
// Paths: a Linux path names a place in the running process's justOS volume.

/// A path a program names, as the kernel looks it up: unchanged, unless the
/// process was shut into a folder with chroot. Then the path starts there
/// (a relative one at the current folder inside it), and ".." never climbs
/// above it.
/// Folders bind-mounted into the tree (mount with MS_BIND) are followed:
/// a path inside one names the folder it shows.
pub fn rooted(text: &str) -> alloc::borrow::Cow<'_, str> {
    let root = user::root();
    let binds = user::binds();
    if text.is_empty() || (root.is_none() && binds.is_empty()) {
        return alloc::borrow::Cow::Borrowed(text);
    }
    let path = resolve_under(root.as_deref().unwrap_or(""), &binds, text);
    alloc::borrow::Cow::Owned(through_binds(&binds, path))
}

/// `path` (of the whole tree) with the longest bind mount it is in followed.
fn through_binds(binds: &[(String, String)], path: String) -> String {
    let best = binds.iter().filter_map(|(at, what)| strip_root(&path, at).map(|rest| (at.len(), what, rest))).max_by_key(|b| b.0);
    match best {
        Some((_, what, rest)) => alloc::format!("{what}{rest}"),
        None => path,
    }
}

/// A path of the whole tree as the process sees it: back through the bind
/// mount it is shown by, then from inside the root (None: out of reach).
fn as_seen(binds: &[(String, String)], root: &str, path: &str) -> Option<String> {
    let best = binds.iter().filter_map(|(at, what)| strip_root(path, what).map(|rest| (what.len(), at, rest))).max_by_key(|b| b.0);
    let path = match best {
        Some((_, at, rest)) => alloc::format!("{at}{rest}"),
        None => String::from(path),
    };
    strip_root(&path, root).map(String::from)
}

/// `text` as an absolute Linux path under `root` ("" for the whole tree),
/// with "." and ".." resolved.
fn resolve_under(root: &str, binds: &[(String, String)], text: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut add = |part: &str| match part {
        "" | "." => {}
        ".." => {
            parts.pop();
        }
        p => parts.push(String::from(p)),
    };
    if !text.starts_with('/') {
        let cwd = user::cwd().map(|c| show_path(&c)).unwrap_or_default();
        // A current folder outside the root counts as the root.
        if let Some(inside) = as_seen(binds, root, &cwd) {
            inside.split('/').for_each(&mut add);
        }
    }
    text.split('/').for_each(&mut add);
    let mut out = String::from(root);
    for p in parts {
        out.push('/');
        out.push_str(&p);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// A Linux path as seen from inside `root`, if it is there.
fn strip_root<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(root)?;
    (rest.is_empty() || rest.starts_with('/')).then_some(rest)
}

/// Reads a path a program passes, as the kernel looks it up ([`rooted`]).
pub fn path_text(ptr: u64) -> Result<String, i64> {
    let text = user::user_cstr(ptr, 4096).map_err(|e| -errno(e))?;
    root_alive(&text)?;
    Ok(rooted(&text).into_owned())
}

/// Like [`path_text`], for a path relative to the open folder `dirfd`: that
/// is looked up from the folder, as it is.
pub fn path_text_at(dirfd: i32, ptr: u64) -> Result<String, i64> {
    let text = user::user_cstr(ptr, 4096).map_err(|e| -errno(e))?;
    if dirfd != fd::AT_FDCWD && !text.starts_with('/') {
        // Relative to an open /proc folder (Chromium's sandbox opens /proc
        // and asks for "self/task/"): a path of the virtual files.
        if let Some(dir) = fd::proc_dir(dirfd) {
            let joined = alloc::format!("{dir}/{text}");
            return Ok(String::from(joined.trim_end_matches('/')));
        }
        return Ok(text);
    }
    root_alive(&text)?;
    Ok(rooted(&text).into_owned())
}

/// A root in the /proc folder of a process that ended (where Firefox's
/// sandbox shuts itself) has nothing left in it: Linux answers ESRCH.
fn root_alive(text: &str) -> Result<(), i64> {
    if text.is_empty() {
        return Ok(());
    }
    let Some(root) = user::root() else { return Ok(()) };
    let who = root.strip_prefix("/proc/").map(|r| r.split('/').next().unwrap_or(""));
    match who.and_then(|n| n.parse::<u32>().ok()) {
        Some(pid) if !user::is_running(pid) => Err(-err::ESRCH),
        _ => Ok(()),
    }
}

pub fn linux_path(text: &str) -> Result<Path, i64> {
    let cwd = user::cwd().map_err(|e| -errno(e))?;
    // An absolute Linux path is rooted at the volume; a relative one hangs
    // off the current folder.
    let base = if text.starts_with('/') { Path::root(&cwd.volume) } else { cwd };
    Path::parse(&no_volume(text), &base).map_err(|e| -errno(user::fs_error(e)))
}

/// A Linux path never names a volume: a relative one whose first name has
/// a ':' ("c:") starts with "./" so that it is not read as one.
pub fn no_volume(text: &str) -> alloc::borrow::Cow<'_, str> {
    if !text.starts_with('/') && text.split('/').next().is_some_and(|first| first.contains(':')) {
        alloc::borrow::Cow::Owned(alloc::format!("./{text}"))
    } else {
        alloc::borrow::Cow::Borrowed(text)
    }
}

/// Turns a justOS path back into the Linux path a program sees ("/a/b").
pub fn show_path(path: &Path) -> String {
    path.inner.clone()
}

pub fn user_bytes<'a>(ptr: u64, len: u64) -> Result<&'a [u8], i64> {
    user::user_slice(ptr, len).map(|s| &*s).map_err(|e| -errno(e))
}

pub fn user_bytes_mut<'a>(ptr: u64, len: u64) -> Result<&'a mut [u8], i64> {
    user::user_slice_mut(ptr, len).map_err(|e| -errno(e))
}

// ----------------------------------------------------------------------------
// Loading an executable

/// Loads a Linux program into the current (empty) address space and returns
/// where to start and the initial stack pointer. The stack holds argc, the
/// argument and environment pointers and the auxiliary vector, as the System
/// V ABI lays them out. A dynamically linked program starts in its dynamic
/// loader, which finds the program through the auxiliary vector.
pub fn load(elf: &[u8], name: &str, args: &str, exe: &str, env: &[String]) -> Result<(u64, u64), JustError> {
    let argv = core::iter::once(name.to_string()).chain(justrt_split(args)).collect::<Vec<_>>();
    // The Linux view of the program's path ("/apps/rg").
    let exe_linux = match exe.split_once(':') {
        Some((_, rest)) => rest.to_string(),
        None => exe.to_string(),
    };
    tty::reset();
    load_program(elf, name, &argv, &default_env(env), &exe_linux)
}

/// Maps a program (and the dynamic loader it names) into the current,
/// empty address space and builds its stack with `argv` and `envp`.
///
/// The program's file goes into /proc/self/exe and /proc/self/maps under
/// its real name, with links resolved, as Linux does: Firefox started as
/// /usr/bin/firefox-esr (a link) looks for libxul.so beside
/// /proc/self/exe, which must then be /usr/lib/firefox-esr. The auxiliary
/// vector keeps the name the program was started by.
fn load_program(elf: &[u8], name: &str, argv: &[String], envp: &[String], exe_linux: &str) -> Result<(u64, u64), JustError> {
    let real = linux_path(exe_linux).map_or_else(|_| exe_linux.to_string(), |p| show_path(&crate::fs::real_path(&p)));
    let info = map_segments(elf, PIE_BASE, &real).map_err(|_| JustError::BadProgram)?;
    let interp = match interpreter(elf) {
        Some(path) => Some(load_interpreter(name, &path)?),
        None => None,
    };
    with_state(|st| {
        st.exe = real;
        st.brk_start = info.brk;
        st.brk_cur = info.brk;
    });
    let interp_base = interp.as_ref().map_or(0, |i| i.base);
    let stack = build_stack(&info, interp_base, argv, envp, exe_linux)?;
    Ok((interp.map_or(info.entry, |i| i.entry), stack))
}

/// Variables the shell's `export` added to the environment of the Linux
/// programs justOS starts ("NAME=value"; they replace defaults of the same
/// name).
static EXTRA_ENV: crate::sync::IrqLock<Vec<String>> = crate::sync::IrqLock::new(Vec::new());

/// Sets a variable for the Linux programs started from now on; an empty
/// value takes it away again.
pub fn set_env(name: &str, value: &str) {
    let mut env = EXTRA_ENV.lock();
    env.retain(|v| v.split_once('=').map(|(n, _)| n) != Some(name));
    if !value.is_empty() {
        env.push(alloc::format!("{name}={value}"));
    }
}

pub fn extra_env() -> Vec<String> {
    EXTRA_ENV.lock().clone()
}

/// Permissions `mode` less the caller's umask, for a file or folder it makes.
pub fn masked(mode: u32) -> u16 {
    (mode & 0o7777 & !with_state(|st| st.umask)) as u16
}

/// The language of Linux programs: the interface's (Settings, Lingua),
/// when the system has its glibc locale (compiled by
/// tools/linux/debroot.py, LINUX_LOCALES in the Makefile); otherwise
/// C.UTF-8, which libc-bin brings (a locale glibc cannot find would leave
/// programs in "C", ASCII only). A system volume made before may lack a
/// locale, since updates replace only the system slots, and the live CD
/// has no Linux tree at all. With the locale come the translations of the
/// programs' texts (GTK's, Firefox's language pack, Wine's) and the
/// language's dates and numbers ("1,5 MB" in Italian and German, as
/// justOS's own apps write them): no LC_NUMERIC=C. A script that reads
/// numbers or messages sets LC_ALL=C itself, as Debian's do and as the
/// dpkg runs of gui/apps/debinst.rs do; `export LC_NUMERIC=C` in the
/// Terminal brings the dot back.
fn lang() -> String {
    let locale = justlang::current().locale();
    let dir = locale.replace(".UTF-8", ".utf8");
    if crate::fs::abs(&alloc::format!("sys:/usr/lib/locale/{dir}/LC_CTYPE")).is_ok_and(|p| crate::fs::exists(&p)) {
        alloc::format!("LANG={locale}")
    } else {
        String::from("LANG=C.UTF-8")
    }
}

/// A variable of the environment a program started from the desktop gets
/// (the defaults, `export` over them, the user's name): for programs of
/// justOS itself, which have no environment of their own (`ENV`).
pub fn env_var(name: &str) -> Option<String> {
    if matches!(name, "USER" | "LOGNAME") {
        return Some(String::from("user"));
    }
    default_env(&[]).into_iter().find_map(|v| v.split_once('=').filter(|(n, _)| *n == name).map(|(_, v)| v.to_string()))
}

/// The environment of a Linux program justOS starts (one started by
/// another Linux program gets what that one passes to execve).
///
/// `own` are variables for this program alone, over the defaults and over
/// `export`: "NAME=value" sets one, "NAME=" leaves it out.
fn default_env(own: &[String]) -> Vec<String> {
    let (cols, rows) = crate::console::size();
    let extra = extra_env();
    let set = |v: &String| extra.iter().any(|e| e.split_once('=').map(|(n, _)| n) == v.split_once('=').map(|(n, _)| n));
    ["PATH=/apps:/usr/local/bin:/usr/bin:/bin:/usr/games", "HOME=/home", "USER=root", "TERM=xterm", "SHELL=/bin/sh"]
        .iter()
        .map(|s| s.to_string())
        .chain([lang()])
        .chain([alloc::format!("COLUMNS={cols}"), alloc::format!("LINES={rows}")])
        .chain([alloc::format!("XDG_RUNTIME_DIR={}", wayland::RUNTIME_DIR), alloc::format!("WAYLAND_DISPLAY={}", wayland::DISPLAY)])
        // Qt programs (VLC) draw through Wayland too: there is no X server.
        .chain([String::from("QT_QPA_PLATFORM=wayland"), String::from("XDG_SESSION_TYPE=wayland")])
        // Sound: the kernel's PulseAudio server (libpulse would otherwise
        // look in the runtime folder, then try to start a server).
        .chain([alloc::format!("PULSE_SERVER=unix:{}", pulse::SOCKET)])
        // Under QEMU's emulator (TCG) Mesa's software renderer goes
        // without AVX: TCG gets AVX2's gathers (vpgatherdd) wrong, and
        // llvmpipe's texture reads then fault far outside the texture
        // (Excel stopped on its splash). On a real processor it keeps all.
        .chain(crate::arch::cpu::emulated().then(|| String::from("GALLIUM_OVERRIDE_CPU_CAPS=sse4.1")))
        // Vulkan on a GPU (venus, through virtio-gpu) shows its frames
        // through shared memory (wl_shm): the compositor takes no dma-buf.
        .chain(crate::dev::gpu::get().is_some().then(|| String::from("MESA_VK_WSI_DEBUG=sw")))
        // OpenGL on that GPU: Mesa's zink, on Vulkan (venus). EGL finds the
        // render node in justwl's dma-buf feedback; where zink cannot draw
        // there (a host with no GPU), Mesa falls back to llvmpipe.
        .chain(crate::dev::gpu::get().is_some().then(|| String::from("MESA_LOADER_DRIVER_OVERRIDE=zink")))
        // GTK and GLib: settings in a file (there is no dconf service), so
        // that justOS's defaults in /etc/glib-2.0/settings/defaults apply
        // (the file chooser opens in the program's folder, not on an empty
        // "Recent") and what the user changes stays, in
        // ~/.config/glib-2.0/settings/keyfile; and no accessibility bus to
        // look for.
        .chain(["GSETTINGS_BACKEND=keyfile", "NO_AT_BRIDGE=1"].iter().map(|s| s.to_string()))
        // GTK's theme: justOS's, in just UI (the programs read it when they
        // start).
        .chain([String::from("GTK_THEME=justOS")])
        .filter(|v| !set(v))
        .chain(extra.iter().cloned())
        .filter(|v| !own.iter().any(|o| o.split_once('=').map(|(n, _)| n) == v.split_once('=').map(|(n, _)| n)))
        .chain(own.iter().filter(|o| !o.ends_with('=')).cloned())
        .collect()
}

/// The dynamic loader an ELF asks for (its PT_INTERP), if any.
fn interpreter(elf: &[u8]) -> Option<String> {
    const PT_INTERP: u32 = 3;
    let phoff = u64_at(elf, 32)?;
    let phent = u16_at(elf, 54)? as u64;
    let phnum = u16_at(elf, 56)? as u64;
    (0..phnum).find_map(|i| {
        let p = (phoff + i * phent) as usize;
        if u32_at(elf, p)? != PT_INTERP {
            return None;
        }
        let off = u64_at(elf, p + 8)? as usize;
        let len = u64_at(elf, p + 32)? as usize;
        let raw = elf.get(off..off.checked_add(len)?)?;
        let raw = raw.split(|&b| b == 0).next()?;
        core::str::from_utf8(raw).ok().map(String::from)
    })
}

/// Where a program built as a PIE goes (its lowest page).
const PIE_BASE: u64 = 0x10_0000;
/// Where the dynamic loader goes: above the mmap area, below the stack.
const INTERP_BASE: u64 = 0x7000_0000_0000;

/// Maps the dynamic loader `path` (a Linux path on the program's volume).
fn load_interpreter(name: &str, path: &str) -> Result<Loaded, JustError> {
    let Some(bytes) = linux_path(&rooted(path)).ok().and_then(|p| crate::fs::read_file(&p).ok()) else {
        crate::println!("\x1b[91m{name}: needs {path}, which is not on this volume (are the Linux libraries installed?)\x1b[0m");
        return Err(JustError::BadProgram);
    };
    if u16_at(&bytes, 16) != Some(3) || interpreter(&bytes).is_some() {
        crate::println!("\x1b[91m{name}: {path} is not a dynamic loader\x1b[0m");
        return Err(JustError::BadProgram);
    }
    map_segments(&bytes, INTERP_BASE, path).map_err(|_| JustError::BadProgram)
}

struct Loaded {
    entry: u64,
    /// How far the ELF was moved from its own addresses (0 for ET_EXEC).
    base: u64,
    phdr: u64,
    phent: u64,
    phnum: u64,
    /// The first page after the program: where the break starts.
    brk: u64,
}

const PT_LOAD: u32 = 1;
const PT_PHDR: u32 = 6;

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Maps the loadable segments of an ELF (ET_EXEC at its own addresses, a
/// PIE or shared object moved so its lowest page is at `pie_base`) and
/// returns where the headers landed. `name` is the file, as Linux shows
/// it in /proc/self/maps.
fn map_segments(elf: &[u8], pie_base: u64, name: &str) -> Result<Loaded, ()> {
    if elf.len() < 64 || &elf[..4] != b"\x7fELF" || elf[4] != 2 || elf[5] != 1 {
        return Err(());
    }
    let etype = u16_at(elf, 16).ok_or(())?;
    if etype != 2 && etype != 3 {
        return Err(()); // only ET_EXEC and ET_DYN (PIE)
    }
    if u16_at(elf, 18) != Some(0x3E) {
        return Err(()); // not x86-64
    }
    // A PIE is moved so its lowest page sits at pie_base; an ET_EXEC keeps
    // its own addresses (bias 0).
    let entry = u64_at(elf, 24).ok_or(())?;
    let phoff = u64_at(elf, 32).ok_or(())?;
    let phentsize = u16_at(elf, 54).ok_or(())? as u64;
    let phnum = u16_at(elf, 56).ok_or(())? as u64;
    if phentsize < 56 || phnum == 0 || phnum > 64 {
        return Err(());
    }

    let mut min_vaddr = u64::MAX;
    for i in 0..phnum {
        let p = (phoff + i * phentsize) as usize;
        if u32_at(elf, p).ok_or(())? == PT_LOAD {
            min_vaddr = min_vaddr.min(u64_at(elf, p + 16).ok_or(())?);
        }
    }
    let bias = if etype == 3 { pie_base.wrapping_sub(min_vaddr & !(PAGE_SIZE - 1)) } else { 0 };

    let mut phdr = 0;
    let mut top = 0u64;
    for i in 0..phnum {
        let p = (phoff + i * phentsize) as usize;
        let kind = u32_at(elf, p).ok_or(())?;
        let flags = u32_at(elf, p + 4).ok_or(())?;
        let offset = u64_at(elf, p + 8).ok_or(())?;
        let vaddr = u64_at(elf, p + 16).ok_or(())?.wrapping_add(bias);
        let filesz = u64_at(elf, p + 32).ok_or(())?;
        let memsz = u64_at(elf, p + 40).ok_or(())?;
        if kind == PT_PHDR {
            phdr = vaddr;
        }
        if kind != PT_LOAD || memsz == 0 {
            continue;
        }
        if filesz > memsz || offset.checked_add(filesz).is_none_or(|e| e > elf.len() as u64) {
            return Err(());
        }
        // Map whole pages covering [vaddr, vaddr + memsz), then copy the file
        // part in. Fresh pages are zero, so .bss needs nothing.
        let start = vaddr & !(PAGE_SIZE - 1);
        let end = mem::align_up(vaddr + memsz, PAGE_SIZE);
        top = top.max(end);
        map_maybe(start, end - start).map_err(|_| ())?;
        // PF_R 4, PF_W 2, PF_X 1 as PROT_READ 1, PROT_WRITE 2, PROT_EXEC 4.
        let prot = (flags >> 2 & 1) | (flags & 2) | (flags & 1) << 2;
        let image = mm::Image { start, end, prot, off: offset & !(PAGE_SIZE - 1), name: name.into() };
        with_state(|st| st.images.push(image));
        // SAFETY: the range was just mapped writable in this address space.
        unsafe {
            core::ptr::copy_nonoverlapping(elf.as_ptr().add(offset as usize), vaddr as *mut u8, filesz as usize);
        }
    }
    // If there was no PT_PHDR, the headers are still in the first segment at
    // file offset phoff, which the ABI places at min_vaddr + phoff for a
    // standard layout.
    if phdr == 0 {
        phdr = min_vaddr.wrapping_add(bias).wrapping_add(phoff);
    }
    // The break starts a little after the program (a gap catches strays).
    let brk = if top != 0 { mem::align_up(top, PAGE_SIZE) + 16 * PAGE_SIZE } else { BRK_BASE };
    Ok(Loaded { entry: entry.wrapping_add(bias), base: bias, phdr, phent: phentsize, phnum, brk })
}

/// Maps pages for a range, skipping any page already present (segments can
/// share a page at their boundary).
fn map_maybe(addr: u64, len: u64) -> Result<(), JustError> {
    let mut page = addr;
    let end = addr + len;
    while page < end {
        if crate::mem::paging::translate_in(crate::arch::cpu::read_cr3(), page).is_none() {
            user::map_fixed(page, PAGE_SIZE)?;
        }
        page += PAGE_SIZE;
    }
    Ok(())
}

fn justrt_split(args: &str) -> Vec<String> {
    // The same splitting justrt::split_args does, kept here to avoid a cycle.
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut any = false;
    for c in args.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                any = true;
            }
            None if c.is_whitespace() => {
                if any {
                    out.push(core::mem::take(&mut cur));
                    any = false;
                }
            }
            None => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

const AT_NULL: u64 = 0;
const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_PAGESZ: u64 = 6;
const AT_BASE: u64 = 7;
const AT_FLAGS: u64 = 8;
const AT_ENTRY: u64 = 9;
const AT_RANDOM: u64 = 25;
const AT_UID: u64 = 11;
const AT_EUID: u64 = 12;
const AT_GID: u64 = 13;
const AT_EGID: u64 = 14;
const AT_PLATFORM: u64 = 15;
const AT_HWCAP: u64 = 16;
const AT_CLKTCK: u64 = 17;
const AT_SECURE: u64 = 23;
const AT_EXECFN: u64 = 31;
const AT_HWCAP2: u64 = 26;
const AT_MINSIGSTKSZ: u64 = 51;

/// Builds the initial stack: argc, argv, envp, the auxiliary vector and the
/// strings they point at. Returns the stack pointer to start the program on.
/// `interp_base` is where the dynamic loader went (0: none).
fn build_stack(info: &Loaded, interp_base: u64, argv: &[String], envp: &[String], exe: &str) -> Result<u64, JustError> {
    const PAGES: u64 = 64;
    let top = justdk::syscall::USER_STACK_TOP;
    let bottom = top - PAGES * PAGE_SIZE;
    user::map_fixed(bottom, PAGES * PAGE_SIZE)?;
    // The rest of an 8 MiB stack comes page by page as it is used.
    with_state(|st| {
        st.vmas.insert(top - mm::STACK_RESERVE, mm::Vma::anon(bottom, mm::PROT_READ | mm::PROT_WRITE));
        let rw = mm::PROT_READ | mm::PROT_WRITE;
        st.images.push(mm::Image { start: top - mm::STACK_RESERVE, end: top, prot: rw, off: 0, name: "[stack]".into() });
    });

    // String area at the top; collect the addresses as we go.
    let mut p = top;
    let mut push_str = |s: &str| {
        p -= s.len() as u64 + 1;
        // SAFETY: inside the mapped stack; we stay well below its size.
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p as *mut u8, s.len());
            *(p as *mut u8).add(s.len()) = 0;
        }
        p
    };
    let arg_ptrs: Vec<u64> = argv.iter().map(|a| push_str(a)).collect();
    let env_ptrs: Vec<u64> = envp.iter().map(|e| push_str(e)).collect();
    let platform = push_str("x86_64");
    let execfn = push_str(exe);
    // 16 random bytes for AT_RANDOM (stack protector and pointer guard).
    let mut seed = [0u8; 16];
    crate::rand::fill(&mut seed);
    p -= 16;
    p &= !15;
    let rand_at = p;
    // SAFETY: inside the mapped stack.
    unsafe { core::ptr::copy_nonoverlapping(seed.as_ptr(), p as *mut u8, 16) };

    // The word array: argc, argv[...], 0, envp[...], 0, auxv..., must end
    // 16-byte aligned so that after `argc` the stack meets the ABI.
    let mut words: Vec<u64> = Vec::new();
    words.push(arg_ptrs.len() as u64);
    words.extend_from_slice(&arg_ptrs);
    words.push(0);
    words.extend_from_slice(&env_ptrs);
    words.push(0);
    for (k, v) in [
        (AT_PHDR, info.phdr),
        (AT_PHENT, info.phent),
        (AT_PHNUM, info.phnum),
        (AT_PAGESZ, PAGE_SIZE),
        (AT_BASE, interp_base),
        (AT_FLAGS, 0),
        (AT_ENTRY, info.entry),
        (AT_RANDOM, rand_at),
        (AT_UID, 0),
        (AT_EUID, 0),
        (AT_GID, 0),
        (AT_EGID, 0),
        (AT_SECURE, 0),
        (AT_CLKTCK, 100),
        (AT_HWCAP, crate::arch::cpu::cpuid(1, 0).edx as u64),
        // Linux's HWCAP2 bits on x86 are ring-3 MWAIT and FSGSBASE, neither
        // of which the kernel turns on.
        (AT_HWCAP2, 0),
        // A handler's frame grows with the XSAVE area (AVX-512: ~3 KiB).
        (AT_MINSIGSTKSZ, signal::min_frame()),
        (AT_PLATFORM, platform),
        (AT_EXECFN, execfn),
        (AT_NULL, 0),
    ] {
        words.push(k);
        words.push(v);
    }
    let mut sp = p & !15;
    if (sp - words.len() as u64 * 8) & 15 != 0 {
        sp -= 8;
    }
    sp -= words.len() as u64 * 8;
    // SAFETY: inside the mapped stack, which is much larger than this.
    unsafe { core::ptr::copy_nonoverlapping(words.as_ptr(), sp as *mut u64, words.len()) };
    Ok(sp)
}

// ----------------------------------------------------------------------------
// System call dispatch

/// Every Linux system call goes to the journal (the shell's `strace on`):
/// the ones that may wait when they start, all of them with their result.
pub static TRACE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The calls traced (`strace 83,258`): a bit per call number, all when none
/// is set.
static TRACE_ONLY: [core::sync::atomic::AtomicU64; 8] = [const { core::sync::atomic::AtomicU64::new(0) }; 8];

/// Only calls that failed are traced (`strace failed`).
static TRACE_FAILED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Only the calls of this thread are traced (`strace t116`; 0: all).
static TRACE_TID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Sets what `strace` logs: the calls (none: all), whether only failures,
/// and of which thread (0: all).
pub fn set_trace(on: bool, only: &[u16], failed: bool, tid: task::Tid) {
    use core::sync::atomic::Ordering::Relaxed;
    for word in &TRACE_ONLY {
        word.store(0, Relaxed);
    }
    for &n in only {
        if let Some(word) = TRACE_ONLY.get(n as usize / 64) {
            word.fetch_or(1 << (n % 64), Relaxed);
        }
    }
    TRACE_FAILED.store(failed, Relaxed);
    TRACE_TID.store(tid, Relaxed);
    TRACE.store(on, Relaxed);
}

/// Whether `strace` logs call `n` of the running thread.
pub fn traced(n: u64) -> bool {
    use core::sync::atomic::Ordering::Relaxed;
    if !TRACE.load(Relaxed) {
        return false;
    }
    let tid = TRACE_TID.load(Relaxed);
    if tid != 0 && tid != task::current_tid() {
        return false;
    }
    if TRACE_ONLY.iter().all(|w| w.load(Relaxed) == 0) {
        return true;
    }
    TRACE_ONLY.get(n as usize / 64).is_some_and(|w| w.load(Relaxed) & (1 << (n % 64)) != 0)
}

/// Calls that may wait: traced when they start too, to see where a program
/// stopped.
fn may_wait(n: u64) -> bool {
    matches!(n, 0 | 7 | 19 | 23 | 34 | 35 | 43 | 45 | 47 | 61 | 130 | 202 | 230 | 232 | 247 | 270 | 271 | 281 | 288 | 299 | 441)
}

/// The file name a call is about, for the trace (` "/usr/lib/…"`).
fn traced_path(n: u64, a: &[u64; 6]) -> String {
    let ptr = match n {
        2 | 4 | 6 | 21 | 59 | 80 | 82 | 83 | 84 | 85 | 87 | 89 | 90 => a[0],
        257 | 258 | 262 | 263 | 264 | 267 | 268 | 269 | 316 | 332 | 439 | 452 => a[1],
        266 => a[2],
        _ => return String::new(),
    };
    user::user_cstr(ptr, 200).map(|s| alloc::format!(" \"{s}\"")).unwrap_or_default()
}

/// `int 0x80` from a Linux program: the system calls of 32-bit Linux, by
/// their numbers there and with 32-bit arguments. Only what a 64-bit
/// program has a reason to ask this way is here: a descriptor for a 32-bit
/// segment of its own (Wine's 32-bit thread block, found through FS).
pub fn syscall32(frame: &mut TrapFrame) {
    crate::arch::cpu::enable_irq();
    let n = frame.rax as u32;
    let ret = match n {
        243 => thread::sys_set_thread_area(frame.rbx & 0xffff_ffff),
        _ => {
            crate::debug!("linux", "{}: unimplemented 32-bit syscall {n}", user::current_name());
            -err::ENOSYS
        }
    };
    frame.rax = ret as u64;
    crate::arch::cpu::disable_irq();
}

pub fn syscall(frame: &mut TrapFrame) {
    crate::arch::cpu::enable_irq();
    let n = frame.rax;
    if task::current_flags() & seccomp::FILTERED != 0 && !seccomp::allows(frame, n) {
        // A filter answered for the call: an error, or a SIGSYS handler.
        if user::kill_requested() {
            user::terminate(-130);
        }
        signal::deliver(frame, None);
        crate::arch::cpu::disable_irq();
        return;
    }
    if n == 15 {
        // rt_sigreturn: the registers come back from the signal frame.
        signal::sys_rt_sigreturn(frame);
        signal::deliver(frame, None);
        crate::arch::cpu::disable_irq();
        return;
    }
    calls::count(n);
    task::set_in_call(Some(n));
    let a = [frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9];
    let trace = traced(n);
    let failed_only = TRACE_FAILED.load(core::sync::atomic::Ordering::Relaxed);
    let named = if trace { traced_path(n, &a) } else { String::new() };
    if trace && !failed_only && may_wait(n) {
        crate::debug!("strace", "{}[{}] {n}({:#x}, {:#x}, {:#x}, {:#x}){named} ...", user::current_name(), task::current_tid(), a[0], a[1], a[2], a[3]);
    }
    // clone, fork and vfork need the caller's registers for the child.
    let ret = match n {
        56 => thread::sys_clone(frame, a[0], a[1], a[2], a[3], a[4]),
        57 => thread::sys_fork(frame),
        58 => thread::sys_vfork(frame),
        _ => dispatch(n, a),
    };
    // clone3 and copy_file_range are left to fail on purpose: callers fall
    // back to clone and to read and write.
    if ret == -err::ENOSYS && n != 435 && n != 326 {
        crate::debug!("linux", "{}: unimplemented syscall {n}", user::current_name());
    }
    if trace && (!failed_only || (-4095..0).contains(&ret)) {
        crate::debug!("strace", "{}[{}] {n}({:#x}, {:#x}, {:#x}, {:#x}){named} = {ret:#x}", user::current_name(), task::current_tid(), a[0], a[1], a[2], a[3]);
    }
    task::set_in_call(None);
    frame.rax = ret as u64;
    if user::kill_requested() {
        user::terminate(-130);
    }
    crate::freeze::hold();
    if user::kill_requested() {
        user::terminate(-130);
    }
    signal::deliver(frame, Some(n));
    crate::arch::cpu::disable_irq();
}

fn dispatch(n: u64, a: [u64; 6]) -> i64 {
    let fd0 = a[0] as i32;
    match n {
        0 => fd::sys_read(fd0, a[1], a[2]),
        1 => fd::sys_write(fd0, a[1], a[2]),
        2 => fd::sys_openat(fd::AT_FDCWD, a[0], a[1] as u32, a[2] as u32),
        3 => fd::sys_close(fd0),
        4 => fd::sys_newfstatat(fd::AT_FDCWD, a[0], a[1], 0),         // stat
        6 => fd::sys_newfstatat(fd::AT_FDCWD, a[0], a[1], fd::AT_SYMLINK_NOFOLLOW), // lstat
        5 => fd::sys_fstat(fd0, a[1]),
        7 => poll::sys_poll(a[0], a[1], a[2] as i32 as i64),
        8 => fd::sys_lseek(fd0, a[1] as i64, a[2] as i32),
        9 => mm::sys_mmap(a[0], a[1], a[2] as u32, a[3] as u32, a[4] as i32, a[5]),
        10 => mm::sys_mprotect(a[0], a[1], a[2] as u32),
        11 => mm::sys_munmap(a[0], a[1]),
        12 => sys_brk(a[0]),
        13 => signal::sys_rt_sigaction(a[0], a[1], a[2], a[3]),
        14 => signal::sys_rt_sigprocmask(a[0], a[1], a[2]),
        34 => signal::sys_pause(),
        16 => fd::sys_ioctl(fd0, a[1], a[2]),
        17 => fd::sys_pread(fd0, a[1], a[2], a[3]),
        18 => fd::sys_pwrite(fd0, a[1], a[2], a[3]),
        19 => sys_readv(fd0, a[1], a[2]),
        20 => sys_writev(fd0, a[1], a[2]),
        // preadv, pwritev and their v2 (dex2oat writes with pwritev2): at
        // an offset, or at the file position when a v2 call gives -1. The
        // RWF_* hints change nothing here.
        295 | 327 => sys_preadv(fd0, a[1], a[2], a[3], n == 327, false),
        296 | 328 => sys_preadv(fd0, a[1], a[2], a[3], n == 328, true),
        21 => fd::sys_faccessat(fd::AT_FDCWD, a[0], a[1]),
        22 => fd::sys_pipe2(a[0], 0),
        23 => poll::sys_select_tv(a[0], a[1], a[2], a[3], a[4]),
        24 => {
            task::yield_now();
            0
        }
        25 => mm::sys_mremap(a[0], a[1], a[2], a[3] as u32),
        26 => mm::sys_msync(a[0], a[1]),
        27 => mm::sys_mincore(a[0], a[1], a[2]),
        28 => mm::sys_madvise(a[0], a[1], a[2]),
        285 => shm::sys_fallocate(fd0, a[1], a[2], a[3]),
        319 => shm::sys_memfd_create(a[0], a[1] as u32),
        29 => shm::sys_shmget(a[0] as i32, a[1], a[2] as u32),
        64 => shm::sys_semget(a[0] as i32, a[1] as i32, a[2] as u32),
        65 => shm::sys_semop(a[0] as i32, a[1], a[2], 0),
        220 => shm::sys_semop(a[0] as i32, a[1], a[2], a[3]),
        66 => shm::sys_semctl(a[0] as i32, a[1] as i32, a[2] as u32, a[3]),
        30 => shm::sys_shmat(a[0] as i32, a[1], a[2] as u32),
        31 => shm::sys_shmctl(a[0] as i32, a[1] as u32, a[2]),
        67 => shm::sys_shmdt(a[0]),
        32 => fd::sys_dup(fd0),
        33 => fd::sys_dup3(fd0, a[1] as i32, u32::MAX),
        35 => sys_nanosleep(a[0]),
        36 => itimer::sys_getitimer(a[0], a[1]),
        37 => itimer::sys_alarm(a[0] as u32 as u64),
        38 => itimer::sys_setitimer(a[0], a[1], a[2]),
        222 => itimer::sys_timer_create(a[0], a[1], a[2]),
        223 => itimer::sys_timer_settime(a[0] as u32 as u64, a[1], a[2], a[3]),
        224 => itimer::sys_timer_gettime(a[0] as u32 as u64, a[1]),
        225 => itimer::sys_timer_getoverrun(a[0] as u32 as u64),
        226 => itimer::sys_timer_delete(a[0] as u32 as u64),
        39 => ns::local(task::current_pid()) as i64,
        41 => sock::sys_socket(a[0], a[1], a[2]),
        42 => sock::sys_connect(fd0, a[1], a[2]),
        43 => sock::sys_accept4(fd0, a[1], a[2], 0),
        44 => sock::sys_sendto(fd0, a[1], a[2], a[3], a[4], a[5]),
        45 => sock::sys_recvfrom(fd0, a[1], a[2], a[3], a[4], a[5]),
        46 => sock::sys_sendmsg(fd0, a[1], a[2]),
        47 => sock::sys_recvmsg(fd0, a[1], a[2]),
        299 => sys_mmsg(fd0, a[1], a[2], a[3], false), // recvmmsg
        307 => sys_mmsg(fd0, a[1], a[2], a[3], true),  // sendmmsg
        // Extended attributes: the volumes keep none (as a file system
        // without them answers).
        188..=199 => -err::EOPNOTSUPP,
        48 => sock::sys_shutdown(fd0, a[1]),
        49 => sock::sys_bind(fd0, a[1], a[2]),
        50 => sock::sys_listen(fd0, a[1]),
        51 => sock::sys_getsockname(fd0, a[1], a[2]),
        52 => sock::sys_getpeername(fd0, a[1], a[2]),
        53 => sock::sys_socketpair(a[0], a[1], a[3]),
        54 => sock::sys_setsockopt(fd0, a[1], a[2], a[3], a[4]),
        55 => sock::sys_getsockopt(fd0, a[1], a[2], a[3], a[4]),
        59 => sys_execve(a[0], a[1], a[2]),
        60 => thread::sys_exit((a[0] & 0xFF) as i64),
        61 => sys_wait4(a[0] as i32 as i64, a[1], a[2]),
        62 => signal::sys_kill(a[0] as i32 as i64, a[1]),
        63 => sys_uname(a[0]),
        72 => fd::sys_fcntl(fd0, a[1], a[2]),
        73 => locks::sys_flock(fd0, a[1] as u32),
        74 | 75 | 306 => fd::sys_fsync(fd0), // fsync, fdatasync, syncfs
        162 => {
            crate::fs::sync_all();
            0
        }
        76 => match linux_arg_path(a[0]) {
            Ok(p) => fd::truncate_path(&p, a[1]),
            Err(e) => e,
        },
        77 => fd::sys_ftruncate(fd0, a[1]),
        78 | 217 => fd::sys_getdents64(fd0, a[1], a[2]),
        79 => sys_getcwd(a[0], a[1]),
        80 => sys_chdir(a[0]),
        81 => sys_fchdir(fd0),
        82 => fd::sys_renameat(fd::AT_FDCWD, a[0], fd::AT_FDCWD, a[1]),
        83 => fd::sys_mkdirat(fd::AT_FDCWD, a[0], a[1] as u32),
        84 => fd::sys_unlinkat(fd::AT_FDCWD, a[0], true),
        87 => fd::sys_unlinkat(fd::AT_FDCWD, a[0], false),
        85 => fd::sys_openat(fd::AT_FDCWD, a[0], fd::O_CREAT | fd::O_WRONLY | fd::O_TRUNC, a[1] as u32), // creat
        86 => fd::sys_linkat(fd::AT_FDCWD, a[0], fd::AT_FDCWD, a[1]), // link: a copy
        88 => fd::sys_symlinkat(a[0], fd::AT_FDCWD, a[1]),
        89 => fd::sys_readlinkat(fd::AT_FDCWD, a[0], a[1], a[2]),
        90 => fd::sys_fchmodat(fd::AT_FDCWD, a[0], a[1] as u32, 0),
        91 => fd::sys_fchmod(fd0, a[1] as u32),
        92..=94 => 0, // chown, fchown, lchown
        95 => with_state(|st| core::mem::replace(&mut st.umask, a[0] as u32 & 0o777)) as i64,
        96 => sys_gettimeofday(a[0]),
        97 => sys_getrlimit(a[0], a[1]),
        98 => zero_out(a[1], 144), // getrusage
        99 => sys_sysinfo(a[0]),
        100 => zero_out(a[0], 32), // times
        101 => ptrace::sys_ptrace(a[0], a[1], a[2], a[3]),
        102 | 107 => ns::uid() as i64, // getuid, geteuid
        104 | 108 => ns::gid() as i64, // getgid, getegid
        112 => match user::leave_job() {
            // setsid: a new session, without the terminal.
            Some(me) => ns::local(me) as i64,
            None => -err::EPERM,
        },
        109 => sys_setpgid(a[0] as i32 as i64, a[1] as i32 as i64),
        105 | 106 | 113 | 114 | 116 | 117 | 119 => 0, // set*id...
        110 => ns::local(user::parent_pid()) as i64,
        111 => sys_getpgid(0, false), // getpgrp
        121 => sys_getpgid(a[0] as i32 as i64, false),
        124 => sys_getpgid(a[0] as i32 as i64, true), // getsid
        115 => 0,                                                 // getgroups: none
        118 => sys_getresid(a[0], a[1], a[2], ns::uid()),
        120 => sys_getresid(a[0], a[1], a[2], ns::gid()),
        125 => ns::sys_capget(a[0], a[1]),
        126 => ns::sys_capset(a[0], a[1]),
        127 => signal::sys_rt_sigpending(a[0]),
        128 => signal::sys_rt_sigtimedwait(a[0], a[1], a[2]),
        130 => signal::sys_rt_sigsuspend(a[0]),
        131 => signal::sys_sigaltstack(a[0], a[1]),
        137 => sys_statfs(fd::volume_of(Some(a[0]), -1), a[1]),
        138 => sys_statfs(fd::volume_of(None, a[0] as i32), a[1]),
        140 => 20, // getpriority: 20 - nice, nice 0
        141 => 0,  // setpriority
        142 | 144 => 0, // sched_setparam, sched_setscheduler: accepted, changes nothing
        143 => zero_out(a[1], 4), // sched_getparam: priority 0
        145 => 0, // sched_getscheduler: SCHED_OTHER
        // mlock, munlock, mlockall, munlockall: justOS never pages memory out,
        // so every page is locked already (Wine's VirtualLock: Zoom's sqlcipher).
        149..=152 => 0,
        146 => if matches!(a[0], 1 | 2) { 99 } else { 0 }, // sched_get_priority_max: FIFO, RR
        147 => if matches!(a[0], 1 | 2) { 1 } else { 0 },  // sched_get_priority_min
        157 => sys_prctl(a[0], a[1], a[2], a[3], a[4]),
        158 => sys_arch_prctl(a[0], a[1]),
        205 => thread::sys_set_thread_area(a[0]),
        160 => 0, // setrlimit
        161 => sys_chroot(a[0]),
        165 => sys_mount(a[0], a[1], a[2], a[3]),
        166 => sys_umount(a[0]),
        170 => ns::set_name(false, a[0], a[1]),
        171 => ns::set_name(true, a[0], a[1]),
        186 => thread::sys_gettid(),
        187 => 0, // readahead: the cache reads what is asked
        200 => signal::sys_tgkill(0, a[0] as i32 as i64, a[1]),
        201 => sys_time(a[0]),
        202 => thread::sys_futex(a[0], a[1], a[2], a[3], a[4], a[5]),
        203 => 0, // sched_setaffinity
        204 => sys_sched_getaffinity(a[1], a[2]),
        213 => poll::sys_epoll_create1(0),
        221 => 0, // fadvise64: only advice
        218 => thread::sys_set_tid_address(a[0]),
        228 => sys_clock_gettime(a[0], a[1]),
        229 => sys_clock_getres(a[1]),
        230 => sys_clock_nanosleep(a[0], a[1], a[2]),
        231 => user::terminate((a[0] & 0xFF) as i64),
        247 => sys_waitid(a[0], a[1], a[2], a[3]),
        232 => poll::sys_epoll_wait(fd0, a[1], a[2] as i32, a[3] as i32 as i64),
        233 => poll::sys_epoll_ctl(fd0, a[1] as u32, a[2] as i32, a[3]),
        234 => signal::sys_tgkill(a[0] as i32 as i64, a[1] as i32 as i64, a[2]),
        257 => fd::sys_openat(fd0, a[1], a[2] as u32, a[3] as u32),
        258 => fd::sys_mkdirat(fd0, a[1], a[2] as u32),
        262 => fd::sys_newfstatat(fd0, a[1], a[2], a[3]),
        263 => fd::sys_unlinkat(fd0, a[1], a[2] & 0x200 != 0), // AT_REMOVEDIR
        264 | 316 => fd::sys_renameat(fd0, a[1], a[2] as i32, a[3]),
        265 => fd::sys_linkat(fd0, a[1], a[2] as i32, a[3]), // linkat: a copy
        266 => fd::sys_symlinkat(a[0], a[1] as i32, a[2]),
        267 => fd::sys_readlinkat(fd0, a[1], a[2], a[3]),
        268 => fd::sys_fchmodat(fd0, a[1], a[2] as u32, 0),
        452 => fd::sys_fchmodat(fd0, a[1], a[2] as u32, a[3]), // fchmodat2
        260 | 277 | 280 => 0,     // fchownat, sync_file_range, utimensat
        269 | 439 => fd::sys_faccessat(fd0, a[1], a[2]),
        270 => poll::sys_pselect6(a[0], a[1], a[2], a[3], a[4]),
        271 => poll::sys_ppoll(a[0], a[1], a[2]),
        272 => ns::sys_unshare(a[0]),
        273 | 334 => 0, // set_robust_list, rseq... (glibc asks rseq; 0 = "fine")
        281 => poll::sys_epoll_wait(fd0, a[1], a[2] as i32, a[3] as i32 as i64),
        253 => inotify::sys_inotify_init1(0),
        254 => inotify::sys_inotify_add_watch(fd0, a[1], a[2] as u32),
        255 => inotify::sys_inotify_rm_watch(fd0, a[1] as i32),
        284 => fd::sys_eventfd2(a[0] as u32, 0),
        288 => sock::sys_accept4(fd0, a[1], a[2], a[3]),
        290 => fd::sys_eventfd2(a[0] as u32, a[1] as u32),
        282 => signal::sys_signalfd4(fd0, a[1], a[2], 0),
        289 => signal::sys_signalfd4(fd0, a[1], a[2], a[3] as u32),
        283 => timerfd::sys_timerfd_create(a[0], a[1] as u32),
        286 => timerfd::sys_timerfd_settime(fd0, a[1] as u32, a[2], a[3]),
        287 => timerfd::sys_timerfd_gettime(fd0, a[1]),
        291 => poll::sys_epoll_create1(a[0] as u32),
        292 => fd::sys_dup3(fd0, a[1] as i32, a[2] as u32),
        293 => fd::sys_pipe2(a[0], a[1] as u32),
        294 => inotify::sys_inotify_init1(a[0] as u32),
        302 => sys_prlimit(a[1], a[3]),
        309 => sys_getcpu(a[0], a[1]),
        310 | 311 => ptrace::sys_process_vm(a[0], a[1], a[2], a[3], a[4], a[5], n == 311),
        312 => fd::sys_kcmp(a[0], a[1], a[2] as u32, a[3] as i32, a[4] as i32),
        317 => seccomp::sys_seccomp(a[0], a[1], a[2]),
        318 => sys_getrandom(a[0], a[1]),
        322 if a[0] as i32 == fd::AT_FDCWD || a[4] == 0 => sys_execve(a[1], a[2], a[3]), // execveat
        324 => 0, // membarrier
        325 => 0, // mlock2: as mlock
        332 => fd::sys_statx(fd0, a[1], a[2], a[4]),
        435 => -err::ENOSYS, // clone3: callers fall back to clone
        424 => sys_pidfd_send_signal(fd0, a[1], a[3]),
        434 => sys_pidfd_open(a[0] as i32, a[1] as u32),
        436 => fd::sys_close_range(a[0] as u32, a[1] as u32, a[2] as u32),
        441 => poll::sys_epoll_pwait2(fd0, a[1], a[2] as i32, a[3]),
        _ => -err::ENOSYS,
    }
}

/// prctl: seccomp and no_new_privs (see [`seccomp`]), and the thread's name
/// (`ps` and `top` show it); the other options are accepted and change
/// nothing.
fn sys_prctl(option: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
    const PR_SET_NAME: u64 = 15;
    const PR_GET_NAME: u64 = 16;
    const PR_SET_PTRACER: u64 = 0x5961_6d61;
    match option {
        21 | 22 | 38 | 39 => seccomp::prctl(option, a2, a3, a4, a5),
        PR_SET_PTRACER => ptrace::set_ptracer(a2),
        // Linux takes up to 16 bytes and keeps 15: a name of 15 or more
        // characters (ART's "dex2oat watch dog") is cut, not refused.
        PR_SET_NAME => match user::user_cstr(a2, 16).or_else(|e| match e {
            justdk::syscall::Error::BadAddress => Err(e),
            _ => user_bytes(a2, 15).map(|b| String::from_utf8_lossy(b).into_owned()).map_err(|_| e),
        }) {
            Ok(name) => {
                let name: String = name.chars().take(15).collect();
                task::set_name(task::current_tid(), &name);
                // The first thread's name is the process's, as in Linux:
                // Wine names its processes after the Windows program.
                user::rename_if_first(task::current_tid(), &name);
                0
            }
            Err(_) => -err::EFAULT,
        },
        PR_GET_NAME => match user_bytes_mut(a2, 16) {
            Ok(b) => {
                let name = task::name_of(task::current_tid()).unwrap_or_default();
                let n = name.len().min(15);
                b.fill(0);
                b[..n].copy_from_slice(&name.as_bytes()[..n]);
                0
            }
            Err(e) => e,
        },
        _ => 0,
    }
}

fn linux_arg_path(ptr: u64) -> Result<Path, i64> {
    linux_path(&path_text(ptr)?)
}

fn zero_out(ptr: u64, len: u64) -> i64 {
    if ptr == 0 {
        return 0;
    }
    match user_bytes_mut(ptr, len) {
        Ok(b) => {
            b.fill(0);
            0
        }
        Err(e) => e,
    }
}

// ----------------------------------------------------------------------------
// New programs and their end

/// A NULL-ended array of C strings in user memory (argv, envp).
fn user_strings(ptr: u64) -> Result<Vec<String>, i64> {
    let mut out = Vec::new();
    if ptr == 0 {
        return Ok(out);
    }
    for i in 0..65_536u64 {
        let addr = ptr.checked_add(i * 8).ok_or(-err::EFAULT)?;
        let b = user_bytes(addr, 8)?;
        let p = u64::from_le_bytes(b[..8].try_into().unwrap());
        if p == 0 {
            return Ok(out);
        }
        out.push(user::user_cstr(p, 128 * 1024).map_err(|e| -errno(e))?);
    }
    Err(-err::E2BIG)
}

/// execve: the process becomes another program. A script starting with
/// `#!interpreter [arg]` runs the interpreter with the script's path. Past
/// the checks there is no way back: if loading fails, the process ends.
fn sys_execve(path_ptr: u64, argv_ptr: u64, envp_ptr: u64) -> i64 {
    let text = match user::user_cstr(path_ptr, 4096) {
        Ok(t) => t,
        Err(e) => return -errno(e),
    };
    let text = match fd::proc_exe(&text) {
        Some(Ok(exe)) => exe,
        Some(Err(e)) => return e,
        None => text,
    };
    let (mut argv, envp) = match (user_strings(argv_ptr), user_strings(envp_ptr)) {
        (Ok(a), Ok(e)) => (a, e),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let read = |linux: &str| -> Result<(Path, Vec<u8>), i64> {
        let path = linux_path(&rooted(linux))?;
        if crate::fs::is_dir(&path) {
            return Err(-err::EACCES);
        }
        let data = crate::fs::read_file(&path).map_err(|e| -errno(user::fs_error(e)))?;
        Ok((path, data))
    };
    let (mut path, mut image) = match read(&text) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if image.starts_with(b"#!") {
        let end = image.iter().position(|&b| b == b'\n').unwrap_or(image.len()).min(256);
        let line = String::from_utf8_lossy(&image[2..end]).trim().to_string();
        let (interp, arg) = match line.split_once([' ', '\t']) {
            Some((i, a)) => (i.to_string(), a.trim().to_string()),
            None => (line.clone(), String::new()),
        };
        if interp.is_empty() {
            return -err::ENOEXEC;
        }
        let mut with = alloc::vec![interp.clone()];
        if !arg.is_empty() {
            with.push(arg);
        }
        with.push(text.clone());
        with.extend(argv.into_iter().skip(1));
        argv = with;
        (path, image) = match read(&interp) {
            Ok(v) => v,
            Err(e) => return e,
        };
    }
    if image.len() < 64 || &image[..4] != b"\x7fELF" {
        return -err::ENOEXEC;
    }
    if let Some(ld) = interpreter(&image) {
        if !linux_path(&rooted(&ld)).is_ok_and(|p| crate::fs::exists(&p)) {
            return -err::ENOENT;
        }
    }
    // The other threads end first (from here on execve cannot fail back).
    if !user::only_thread() && user::end_other_threads().is_err() {
        return -err::EAGAIN;
    }
    let name = text.rsplit('/').next().unwrap_or(&text).to_string();
    if argv.is_empty() {
        argv.push(name.clone());
    }
    if user::exec_address_space(&name, &path).is_err() {
        return -err::ENOMEM;
    }
    ns::exec();
    reset_for_exec();
    let loaded = load_program(&image, &name, &argv, &envp, &show_path(&path));
    // Nothing on this stack is dropped once the new program starts.
    drop((image, argv, envp, path, text, name));
    match loaded {
        Ok((entry, sp)) => user::start_loaded(entry, sp),
        Err(_) => user::terminate(-(128 + 9)),
    }
}

/// What execve keeps of the Linux state: descriptors without close-on-exec,
/// the signal mask and ignored signals. The rest starts afresh.
fn reset_for_exec() {
    let me = task::current_tid();
    let closed: Vec<(Arc<fd::Desc>, bool)> = with_state(|st| {
        let gone: Vec<i32> = st.fds.iter().filter(|(_, (_, cloexec))| *cloexec).map(|(&fd, _)| fd).collect();
        let closed = gone.iter().filter_map(|fd| st.fds.remove(fd)).collect();
        st.vmas = mm::new_map();
        st.images.clear();
        st.mmap_next = mm::MMAP_BASE;
        st.clear_tid.clear();
        for act in st.sigactions.iter_mut() {
            // A handler's code is gone; SIG_DFL (0) and SIG_IGN (1) stay.
            if u64::from_le_bytes(act[..8].try_into().unwrap()) > 1 {
                *act = [0; 32];
            }
        }
        signal::exec(st, me);
        closed
    });
    // Closed outside the state lock: closing a socket talks to the network.
    for (d, _) in &closed {
        locks::closed(d);
    }
    drop(closed);
    // The old program's shared mappings of files go back to them.
    mm::sweep_shared();
}

/// The wait status of a child's exit code: a normal exit (code << 8), or
/// the signal that ended it (codes -(128 + signal)).
fn wait_status(code: i64) -> u32 {
    if code < -128 {
        ((-code - 128) & 0x7f) as u32
    } else {
        ((code as u32) & 0xff) << 8
    }
}

fn sys_wait4(pid: i64, status: u64, options: u64) -> i64 {
    const WNOHANG: u64 = 1;
    let want = match pid {
        p if p > 0 => match ns::global(p as u32) {
            Some(g) => Some(g),
            None => return -err::ECHILD,
        },
        _ => None,
    };
    // A thread the caller attached to with ptrace: stopped by SIGSTOP.
    if let Some(id) = ptrace::take_stop(pid) {
        if status != 0 {
            if let Ok(b) = user_bytes_mut(status, 4) {
                b.copy_from_slice(&0x137fu32.to_le_bytes());
            }
        }
        return id;
    }
    // WUNTRACED (2) and WCONTINUED (8).
    match user::wait_child(want, options & WNOHANG != 0, options as u32 & 10, signal::pending_here) {
        Ok(Some((child, got))) => {
            let (word, gone) = match got {
                user::Waited::Exited(code) => (wait_status(code), true),
                user::Waited::Job(s) => (s, false),
            };
            if status != 0 {
                if let Ok(b) = user_bytes_mut(status, 4) {
                    b.copy_from_slice(&word.to_le_bytes());
                }
            }
            let seen = ns::local(child);
            if gone {
                ns::released(child);
            }
            seen as i64
        }
        Ok(None) => 0,
        Err(JustError::Cancelled) => signal::interrupted().unwrap_or(-err::EINTR),
        Err(_) => -err::ECHILD,
    }
}

/// pidfd_open: a descriptor for a process, readable once it ended.
fn sys_pidfd_open(pid: i32, flags: u32) -> i64 {
    if pid <= 0 || flags & !fd::O_NONBLOCK != 0 {
        return -err::EINVAL;
    }
    match ns::global(pid as u32) {
        Some(p) if user::known(p) => fd::install(fd::Desc::new(fd::Kind::Pid(p), flags), true),
        _ => -err::ESRCH,
    }
}

/// The process a pidfd is for.
fn pid_of_fd(n: i32) -> Option<u32> {
    match fd::get(n)?.kind {
        fd::Kind::Pid(p) => Some(p),
        _ => None,
    }
}

fn sys_pidfd_send_signal(n: i32, sig: u64, flags: u64) -> i64 {
    match pid_of_fd(n) {
        _ if flags != 0 => -err::EINVAL,
        Some(p) => signal::sys_kill(ns::local(p) as i64, sig),
        None => -err::EBADF,
    }
}

/// waitid with P_ALL, P_PID or P_PIDFD and WEXITED, filling a siginfo_t.
fn sys_waitid(idtype: u64, id: u64, info: u64, options: u64) -> i64 {
    const WNOHANG: u64 = 1;
    const P_PID: u64 = 1;
    const P_PIDFD: u64 = 3;
    let want = match idtype {
        P_PID => match ns::global(id as u32) {
            Some(g) => Some(g),
            None => return -err::ECHILD,
        },
        P_PIDFD => match pid_of_fd(id as i32) {
            Some(g) => Some(g),
            None => return -err::EBADF,
        },
        _ => None,
    };
    // WSTOPPED (2) and WCONTINUED (8).
    let got = match user::wait_child(want, options & WNOHANG != 0, options as u32 & (10 | user::WNOWAIT), signal::pending_here) {
        Ok(g) => g,
        Err(JustError::Cancelled) => return signal::interrupted().unwrap_or(-err::EINTR),
        Err(_) => return -err::ECHILD,
    };
    let got = got.map(|(child, w)| {
        let seen = ns::local(child);
        if matches!(w, user::Waited::Exited(_)) && options as u32 & user::WNOWAIT == 0 {
            ns::released(child);
        }
        (seen, w)
    });
    if info != 0 {
        let Ok(b) = user_bytes_mut(info, 128) else { return -err::EFAULT };
        b.fill(0);
        if let Some((child, w)) = got {
            // si_code: CLD_EXITED, CLD_KILLED, CLD_STOPPED, CLD_CONTINUED.
            let (code, status) = match w {
                user::Waited::Exited(c) if c < -128 => (2u32, (-c - 128) as u32),
                user::Waited::Exited(c) => (1, (c as u32) & 0xff),
                user::Waited::Job(0xffff) => (6, 18),
                user::Waited::Job(s) => (5, s >> 8),
            };
            b[0..4].copy_from_slice(&17u32.to_le_bytes()); // si_signo: SIGCHLD
            b[8..12].copy_from_slice(&code.to_le_bytes());
            b[16..20].copy_from_slice(&child.to_le_bytes());
            b[24..28].copy_from_slice(&status.to_le_bytes());
        }
    }
    0
}

// ----------------------------------------------------------------------------
// Memory

fn sys_brk(req: u64) -> i64 {
    with_state(|st| {
        if req == 0 || req < st.brk_start {
            return st.brk_cur as i64;
        }
        let new = mem::align_up(req, PAGE_SIZE);
        let old = mem::align_up(st.brk_cur, PAGE_SIZE);
        if new > old {
            // The heap does not grow over other mappings (malloc then uses mmap).
            if !mm::free_range(st, old, new) || user::map_fixed(old, new - old).is_err() {
                return st.brk_cur as i64;
            }
        } else if new < old {
            let _ = user::unmap_range(new, old - new);
        }
        st.brk_cur = req;
        req as i64
    })
}

// ----------------------------------------------------------------------------
// Thread-local storage

const ARCH_SET_FS: u64 = 0x1002;
const ARCH_SET_GS: u64 = 0x1001;
const ARCH_GET_FS: u64 = 0x1003;

fn sys_arch_prctl(code: u64, addr: u64) -> i64 {
    let which = match code {
        ARCH_SET_FS => justdk::syscall::TLS_FS,
        ARCH_SET_GS => justdk::syscall::TLS_GS,
        ARCH_GET_FS => {
            let fs = crate::arch::syscall::user_bases().0;
            return match user_bytes_mut(addr, 8) {
                Ok(b) => {
                    b.copy_from_slice(&fs.to_le_bytes());
                    0
                }
                Err(e) => e,
            };
        }
        _ => return -err::EINVAL,
    };
    match user::set_tls(which, addr) {
        Ok(()) => 0,
        Err(e) => -errno(e),
    }
}

// ----------------------------------------------------------------------------
// Vectored I/O

fn sys_preadv(fd: i32, iov: u64, count: u64, off: u64, v2: bool, write: bool) -> i64 {
    if v2 && off as i64 == -1 {
        return if write { sys_writev(fd, iov, count) } else { sys_readv(fd, iov, count) };
    }
    if (off as i64) < 0 {
        return -err::EINVAL;
    }
    let mut at = off;
    iov_each(iov, count, |ptr, len| {
        let r = if write { fd::sys_pwrite(fd, ptr, len, at) } else { fd::sys_pread(fd, ptr, len, at) };
        if r > 0 {
            at += r as u64;
        }
        r
    })
}

fn sys_readv(fd: i32, iov: u64, count: u64) -> i64 {
    iov_each(iov, count, |ptr, len| fd::sys_read(fd, ptr, len))
}

fn sys_writev(fd: i32, iov: u64, count: u64) -> i64 {
    iov_each(iov, count, |ptr, len| fd::sys_write(fd, ptr, len))
}

/// Runs `f` on each `struct iovec { base, len }`, summing the bytes until one
/// transfer falls short or fails.
fn iov_each(iov: u64, count: u64, mut f: impl FnMut(u64, u64) -> i64) -> i64 {
    let bytes = match user_bytes(iov, count.saturating_mul(16)) {
        Ok(b) => b.to_vec(),
        Err(e) => return e,
    };
    let mut total = 0i64;
    for chunk in bytes.chunks(16) {
        let base = u64::from_le_bytes(chunk[..8].try_into().unwrap());
        let len = u64::from_le_bytes(chunk[8..].try_into().unwrap());
        if len == 0 {
            continue;
        }
        let r = f(base, len);
        if r < 0 {
            return if total > 0 { total } else { r };
        }
        total += r;
        if (r as u64) < len {
            break;
        }
    }
    total
}

// ----------------------------------------------------------------------------
// cwd

fn sys_getcwd(ptr: u64, cap: u64) -> i64 {
    let cwd = match user::cwd() {
        Ok(c) => c,
        Err(e) => return -errno(e),
    };
    let mut text = show_path(&cwd);
    // Inside a chroot, the folder as seen from the root; Linux marks one
    // outside it.
    let binds = user::binds();
    let root = user::root();
    if root.is_some() || !binds.is_empty() {
        text = match as_seen(&binds, root.as_deref().unwrap_or(""), &text) {
            Some(inside) if inside.is_empty() => String::from("/"),
            Some(inside) => inside,
            None => alloc::format!("(unreachable){text}"),
        };
    }
    let bytes = text.as_bytes();
    if bytes.len() + 1 > cap as usize {
        return -err::ERANGE;
    }
    let buf = match user_bytes_mut(ptr, bytes.len() as u64 + 1) {
        Ok(b) => b,
        Err(e) => return e,
    };
    buf[..bytes.len()].copy_from_slice(bytes);
    buf[bytes.len()] = 0;
    bytes.len() as i64 + 1
}

fn sys_chdir(path_ptr: u64) -> i64 {
    let text = match path_text(path_ptr) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match linux_path(&text) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if !fd::is_dir(&show_path(&path)) {
        return if crate::fs::exists(&path) { -err::ENOTDIR } else { -err::ENOENT };
    }
    user::set_cwd(path);
    0
}

/// A path a program names for mount, without following bind mounts: the
/// place itself.
fn mount_point(ptr: u64) -> Result<String, i64> {
    let text = user::user_cstr(ptr, 4096).map_err(|e| -errno(e))?;
    let binds = user::binds();
    let path = resolve_under(user::root().as_deref().unwrap_or(""), &binds, &text);
    let p = linux_path(&path)?;
    // The kernel's own folders (/dev, /proc) need not be on the disk.
    if !crate::fs::exists(&p) && !fd::is_dir(&show_path(&p)) {
        return Err(-err::ENOENT);
    }
    Ok(String::from(show_path(&p).trim_end_matches('/')))
}

/// mount: bind mounts (MS_BIND, also of a single file), which is what
/// sandboxes and containers build their tree with (bubblewrap, the Android
/// Translation Layer's launcher). The kernel's own folders mount as binds of
/// themselves (proc, sysfs, devtmpfs, devpts); a tmpfs leaves the folder as
/// it is. Propagation and read-only remounts change nothing: no mount is
/// shared, and nothing else is mounted.
fn sys_mount(src: u64, target: u64, fstype: u64, flags: u64) -> i64 {
    const MS_REMOUNT: u64 = 0x20;
    const MS_BIND: u64 = 0x1000;
    const MS_MOVE: u64 = 0x2000;
    const PROPAGATION: u64 = (1 << 17) | (1 << 18) | (1 << 19) | (1 << 20);
    if !ns::capable(ns::CAP_SYS_ADMIN) {
        return -err::EPERM;
    }
    if flags & (MS_REMOUNT | PROPAGATION) != 0 {
        return 0;
    }
    if flags & MS_MOVE != 0 {
        return -err::EINVAL;
    }
    let at = match mount_point(target) {
        Ok(a) => a,
        Err(e) => return e,
    };
    let what = if flags & MS_BIND != 0 {
        match path_text(src).and_then(|t| linux_path(&t)) {
            Ok(p) if crate::fs::exists(&p) || fd::is_dir(&show_path(&p)) => String::from(show_path(&p).trim_end_matches('/')),
            Ok(_) => return -err::ENOENT,
            Err(e) => return e,
        }
    } else {
        let ty = user::user_cstr(fstype, 64).unwrap_or_default();
        match ty.as_str() {
            "proc" => String::from("/proc"),
            "sysfs" => String::from("/sys"),
            "devtmpfs" => String::from("/dev"),
            "devpts" => String::from("/dev/pts"),
            "tmpfs" | "mqueue" | "cgroup2" => return 0,
            _ => return -err::ENODEV,
        }
    };
    crate::debug!("linux", "{}: bind {what} at {at}", user::current_name());
    if at != what {
        user::add_bind(at, what);
    }
    0
}

/// umount2: takes a bind mount away.
fn sys_umount(target: u64) -> i64 {
    if !ns::capable(ns::CAP_SYS_ADMIN) {
        return -err::EPERM;
    }
    match mount_point(target) {
        Ok(at) if user::remove_bind(&at) => 0,
        Ok(_) => -err::EINVAL,
        Err(e) => e,
    }
}

/// chroot: the process (and those sharing its folders, CLONE_FS) sees
/// `path` as "/" from now on. Sandboxes shut themselves in an empty folder
/// with it (Firefox's in the /proc/<pid>/fdinfo of a helper that then
/// ends, which leaves nothing to see).
fn sys_chroot(path_ptr: u64) -> i64 {
    if !ns::capable(ns::CAP_SYS_CHROOT) {
        return -err::EPERM;
    }
    let text = match path_text(path_ptr) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let path = match linux_path(&text) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mut target = show_path(&path);
    // The root stays where it was found: /proc/self is this process's
    // folder, not that of whoever looks later.
    let me = task::current_pid();
    for (alias, real) in [("/proc/self", alloc::format!("/proc/{me}")), ("/proc/thread-self", alloc::format!("/proc/{me}/task/{me}"))] {
        if let Some(rest) = strip_root(&target, alias) {
            target = alloc::format!("{real}{rest}");
        }
    }
    if !fd::is_dir(&target) {
        return if crate::fs::exists(&path) { -err::ENOTDIR } else { -err::ENOENT };
    }
    let target = String::from(target.trim_end_matches('/'));
    crate::debug!("linux", "{}: chroot to {target}", user::current_name());
    user::set_root(target);
    0
}

fn sys_fchdir(fd: i32) -> i64 {
    match fd::get(fd).map(|d| match &d.kind {
        fd::Kind::Dir { path, .. } => Some(path.clone()),
        _ => None,
    }) {
        Some(Some(p)) => {
            user::set_cwd(p);
            0
        }
        Some(None) => -err::ENOTDIR,
        None => -err::EBADF,
    }
}

// ----------------------------------------------------------------------------
// Time

/// Sleeps; false if a signal handler is to run first (the call fails
/// with EINTR).
fn sleep_interruptible(ms: u64) -> bool {
    // A signal wakes the thread (also one another thread takes): the time
    // left is measured again after every wake-up.
    let until = crate::time::uptime_ms().saturating_add(ms);
    loop {
        if signal::interrupted().is_some() {
            return false;
        }
        let now = crate::time::uptime_ms();
        if now >= until {
            return true;
        }
        task::sleep_ms((until - now).min(1000));
    }
}

fn read_timespec(ptr: u64) -> Result<(u64, u64), i64> {
    let b = user_bytes(ptr, 16)?;
    Ok((
        i64::from_le_bytes(b[0..8].try_into().unwrap()).max(0) as u64,
        i64::from_le_bytes(b[8..16].try_into().unwrap()).max(0) as u64,
    ))
}

fn sys_nanosleep(req: u64) -> i64 {
    match read_timespec(req) {
        Ok((s, ns)) => {
            if sleep_interruptible(s.saturating_mul(1000).saturating_add(ns.div_ceil(1_000_000)).min(86_400_000)) {
                0
            } else {
                -err::EINTR
            }
        }
        Err(e) => e,
    }
}

/// (seconds, nanoseconds) on one of the Linux clocks.
/// Seconds and nanoseconds on clock `id`: the wall clock (realtime and its
/// variants) is the start time plus the uptime, so both move together and
/// neither goes back.
fn clock_now(id: u64) -> (u64, u64) {
    let ns = crate::time::uptime_ns();
    let (s, sub) = (ns / 1_000_000_000, ns % 1_000_000_000);
    match id {
        0 | 5 | 8 | 11 => (crate::time::boot_unix() + s, sub), // realtime
        _ => (s, sub), // monotonic, boottime, cputime
    }
}

fn sys_clock_gettime(id: u64, tp: u64) -> i64 {
    let (s, ns) = clock_now(id);
    match user_bytes_mut(tp, 16) {
        Ok(b) => {
            b[0..8].copy_from_slice(&s.to_le_bytes());
            b[8..16].copy_from_slice(&ns.to_le_bytes());
            0
        }
        Err(e) => e,
    }
}

fn sys_clock_getres(tp: u64) -> i64 {
    if tp == 0 {
        return 0;
    }
    match user_bytes_mut(tp, 16) {
        Ok(b) => {
            // The tick refined by the time stamp counter (see uptime_ns).
            b[0..8].copy_from_slice(&0u64.to_le_bytes());
            b[8..16].copy_from_slice(&1000u64.to_le_bytes());
            0
        }
        Err(e) => e,
    }
}

fn sys_clock_nanosleep(id: u64, flags: u64, req: u64) -> i64 {
    const TIMER_ABSTIME: u64 = 1;
    let (s, ns) = match read_timespec(req) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let want = s.saturating_mul(1_000_000_000).saturating_add(ns);
    let left = if flags & TIMER_ABSTIME != 0 {
        let (now_s, now_ns) = clock_now(id);
        want.saturating_sub(now_s * 1_000_000_000 + now_ns)
    } else {
        want
    };
    // Rounded up to the tick, as nanosleep does: a sleep shorter than a
    // millisecond (glibc's nanosleep and usleep come here) still sleeps,
    // rather than returning at once to a caller that sleeps in a loop.
    if sleep_interruptible(left.div_ceil(1_000_000).min(86_400_000)) {
        0
    } else {
        -err::EINTR
    }
}

fn sys_gettimeofday(tv: u64) -> i64 {
    if tv == 0 {
        return 0;
    }
    let (s, ns) = clock_now(0);
    match user_bytes_mut(tv, 16) {
        Ok(b) => {
            b[0..8].copy_from_slice(&s.to_le_bytes());
            b[8..16].copy_from_slice(&(ns / 1000).to_le_bytes());
            0
        }
        Err(e) => e,
    }
}

fn sys_time(ptr: u64) -> i64 {
    let t = crate::time::unix_now();
    if ptr != 0 {
        if let Ok(b) = user_bytes_mut(ptr, 8) {
            b.copy_from_slice(&t.to_le_bytes());
        }
    }
    t as i64
}

// ----------------------------------------------------------------------------
// The rest: random, uname, limits, CPU, file systems

fn sys_getrandom(ptr: u64, len: u64) -> i64 {
    let buf = match user_bytes_mut(ptr, len.min(1 << 20)) {
        Ok(b) => b,
        Err(e) => return e,
    };
    crate::rand::fill(buf);
    buf.len() as i64
}

fn sys_uname(buf: u64) -> i64 {
    // struct utsname: six fixed 65-byte fields.
    let out = match user_bytes_mut(buf, 65 * 6) {
        Ok(b) => b,
        Err(e) => return e,
    };
    out.fill(0);
    let (host, domain) = ns::names();
    let fields = ["Linux", &host, "6.1.0-justos", "#1 SMP justOS", "x86_64", &domain];
    for (i, f) in fields.iter().enumerate() {
        let at = i * 65;
        out[at..at + f.len()].copy_from_slice(f.as_bytes());
    }
    0
}

fn rlimit(resource: u64) -> (u64, u64) {
    match resource {
        3 => (8 * 1024 * 1024, u64::MAX), // RLIMIT_STACK
        7 => (fd::MAX_OPEN as u64, fd::MAX_OPEN as u64), // RLIMIT_NOFILE
        _ => (u64::MAX, u64::MAX),
    }
}

fn sys_getrlimit(resource: u64, ptr: u64) -> i64 {
    let (cur, max) = rlimit(resource);
    match user_bytes_mut(ptr, 16) {
        Ok(b) => {
            b[0..8].copy_from_slice(&cur.to_le_bytes());
            b[8..16].copy_from_slice(&max.to_le_bytes());
            0
        }
        Err(e) => e,
    }
}

/// prlimit64(pid, resource, new, old): limits are fixed here, so a new one
/// is accepted and changes nothing.
fn sys_prlimit(resource: u64, old: u64) -> i64 {
    if old != 0 {
        return sys_getrlimit(resource, old);
    }
    0
}

/// getresuid, getresgid: the real, effective and saved ids are one.
fn sys_getresid(a: u64, b: u64, c: u64, id: u32) -> i64 {
    for p in [a, b, c] {
        if p != 0 {
            match user_bytes_mut(p, 4) {
                Ok(x) => x.copy_from_slice(&id.to_le_bytes()),
                Err(e) => return e,
            }
        }
    }
    0
}

fn sys_sched_getaffinity(len: u64, mask: u64) -> i64 {
    if len < 8 {
        return -err::EINVAL;
    }
    // Every processor that runs: the threads of a program run on all of
    // them (llvmpipe and lavapipe draw with as many threads as this says).
    let n = crate::arch::smp::count().clamp(1, 64);
    let bits = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
    match user_bytes_mut(mask, 8) {
        Ok(b) => {
            b.copy_from_slice(&bits.to_le_bytes());
            8
        }
        Err(e) => e,
    }
}

fn sys_getcpu(cpu: u64, node: u64) -> i64 {
    for p in [cpu, node] {
        if p != 0 {
            if let Ok(b) = user_bytes_mut(p, 4) {
                b.copy_from_slice(&0u32.to_le_bytes());
            }
        }
    }
    0
}

fn sys_sysinfo(ptr: u64) -> i64 {
    let out = match user_bytes_mut(ptr, 112) {
        Ok(b) => b,
        Err(e) => return e,
    };
    out.fill(0);
    let (free, total) = crate::mem::frame::stats();
    out[0..8].copy_from_slice(&(crate::time::uptime_ms() / 1000).to_le_bytes());
    out[32..40].copy_from_slice(&total.to_le_bytes());
    out[40..48].copy_from_slice(&free.to_le_bytes());
    out[80..82].copy_from_slice(&(user::count() as u16).to_le_bytes());
    out[104..108].copy_from_slice(&1u32.to_le_bytes()); // mem_unit
    0
}

/// `statfs` and `fstatfs`: the size and free space of `volume` (the one
/// the path or the file is on; the system volume if it is none, as for
/// /proc). Installers (Wine's GetDiskFreeSpaceEx) read the free space here.
fn sys_statfs(volume: Option<String>, ptr: u64) -> i64 {
    const BLOCK: u64 = 4096;
    let (total, free) = volume
        .and_then(|v| crate::fs::volume(&v))
        .or_else(|| crate::fs::volume("sys"))
        .map_or((4 << 30, 4 << 30), |v| v.space());
    let out = match user_bytes_mut(ptr, 120) {
        Ok(b) => b,
        Err(e) => return e,
    };
    out.fill(0);
    out[0..8].copy_from_slice(&0xA2C0u64.to_le_bytes()); // f_type
    out[8..16].copy_from_slice(&BLOCK.to_le_bytes()); // f_bsize
    out[16..24].copy_from_slice(&(total / BLOCK).to_le_bytes()); // f_blocks
    for off in [24, 32] {
        out[off..off + 8].copy_from_slice(&(free / BLOCK).to_le_bytes()); // f_bfree, f_bavail
    }
    out[72..80].copy_from_slice(&BLOCK.to_le_bytes()); // f_frsize
    out[64..72].copy_from_slice(&255u64.to_le_bytes()); // f_namelen
    0
}

/// The process a pid argument names: 0 is the caller.
fn named_pid(pid: i64) -> Option<u32> {
    match pid {
        0 => Some(task::current_pid()),
        p if p > 0 => ns::global(p as u32),
        _ => None,
    }
}

/// setpgid: a process (0: the caller) joins group `pgid` (0: its own).
fn sys_setpgid(pid: i64, pgid: i64) -> i64 {
    if pgid < 0 {
        return -err::EINVAL;
    }
    let Some(target) = named_pid(pid) else { return -err::ESRCH };
    let group = if pgid == 0 {
        target
    } else {
        match ns::global(pgid as u32) {
            Some(g) => g,
            None => return -err::EPERM,
        }
    };
    match user::set_group(target, group) {
        Ok(()) => 0,
        Err(true) => -err::EPERM,
        Err(false) => -err::ESRCH,
    }
}

/// getpgid (0: the caller), or getsid with `session`.
fn sys_getpgid(pid: i64, session: bool) -> i64 {
    match named_pid(pid).and_then(user::group_of) {
        Some((pgid, sid)) => ns::local(if session { sid } else { pgid }) as i64,
        None => -err::ESRCH,
    }
}
