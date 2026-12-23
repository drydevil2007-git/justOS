//! The few Linux calls std does not offer: descriptors passed along a
//! socket (SCM_RIGHTS), the peer's process, shared memory, `poll` and
//! `ioctl`. musl has them; they are declared here, as there is no `libc`
//! crate.

use std::ffi::c_void;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::Instant;

#[repr(C)]
struct IoVec {
    base: *mut c_void,
    len: usize,
}

/// `struct msghdr` (musl's int fields with their padding are the same
/// bytes as these, on a little-endian machine).
#[repr(C)]
struct MsgHdr {
    name: *mut c_void,
    namelen: u32,
    iov: *mut IoVec,
    iovlen: usize,
    control: *mut c_void,
    controllen: usize,
    flags: i32,
}

#[repr(C)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

#[repr(C)]
#[derive(Default)]
struct Ucred {
    pid: i32,
    uid: u32,
    gid: u32,
}

#[repr(C)]
struct Stat {
    dev: u64,
    ino: u64,
    nlink: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    pad0: u32,
    rdev: u64,
    size: i64,
    blksize: i64,
    blocks: i64,
    rest: [u64; 9],
}

extern "C" {
    fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn getsockopt(fd: i32, level: i32, name: i32, val: *mut c_void, len: *mut u32) -> i32;
    fn memfd_create(name: *const u8, flags: u32) -> i32;
    fn poll(fds: *mut PollFd, n: u64, timeout: i32) -> i32;
    fn pipe2(fds: *mut i32, flags: i32) -> i32;
    fn ioctl(fd: i32, req: u64, ...) -> i32;
    fn fstat(fd: i32, st: *mut Stat) -> i32;
    fn write(fd: i32, buf: *const c_void, n: usize) -> isize;
    fn read(fd: i32, buf: *mut c_void, n: usize) -> isize;
    fn pread(fd: i32, buf: *mut c_void, n: usize, off: i64) -> isize;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const SO_PEERCRED: i32 = 17;
const MSG_DONTWAIT: i32 = 0x40;
const MSG_NOSIGNAL: i32 = 0x4000;
const MSG_CMSG_CLOEXEC: i32 = 0x4000_0000;
const MFD_CLOEXEC: u32 = 1;
const O_CLOEXEC: i32 = 0o2000000;
const O_NONBLOCK: i32 = 0o4000;
pub const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLERR: i16 = 8;
const POLLHUP: i16 = 16;
const POLLNVAL: i16 = 32;
const F_SETFL: i32 = 4;
const EAGAIN: i32 = 11;

/// Largest shared memory pool size read from a client (256 MiB).
const MAX_SHM: u64 = 256 << 20;

/// Most descriptors one message carries.
const MAX_FDS: usize = 28;

/// Reads what a socket has: the bytes go to `buf`, the descriptors to
/// `fds`. Ok(false) when the other end closed it; nothing waiting is
/// Ok(true) with nothing read.
pub fn receive(fd: RawFd, buf: &mut Vec<u8>, fds: &mut Vec<OwnedFd>, max_buf: usize, max_fds: usize) -> io::Result<bool> {
    let mut data = [0u8; 4096];
    let mut control = [0u64; (16 + MAX_FDS * 4).div_ceil(8)];
    loop {
        let mut iov = IoVec { base: data.as_mut_ptr().cast(), len: data.len() };
        let mut msg = MsgHdr {
            name: core::ptr::null_mut(),
            namelen: 0,
            iov: &mut iov,
            iovlen: 1,
            control: control.as_mut_ptr().cast(),
            controllen: core::mem::size_of_val(&control),
            flags: 0,
        };
        let n = unsafe { recvmsg(fd, &mut msg, MSG_DONTWAIT | MSG_CMSG_CLOEXEC) };
        if n < 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(EAGAIN) => Ok(true),
                Some(4) => continue, // EINTR
                _ => Err(e),
            };
        }
        // The descriptors: control messages of SCM_RIGHTS.
        let bytes: &[u8] = unsafe { core::slice::from_raw_parts(control.as_ptr().cast(), msg.controllen.min(core::mem::size_of_val(&control))) };
        let mut at = 0;
        while at + 16 <= bytes.len() {
            let len = u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
            let level = i32::from_le_bytes(bytes[at + 8..at + 12].try_into().unwrap());
            let kind = i32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap());
            if len < 16 || at + len > bytes.len() {
                break;
            }
            if level == SOL_SOCKET && kind == SCM_RIGHTS {
                for c in bytes[at + 16..at + len].chunks_exact(4) {
                    let raw = i32::from_le_bytes(c.try_into().unwrap());
                    fds.push(unsafe { OwnedFd::from_raw_fd(raw) });
                }
            }
            at += len.div_ceil(8) * 8;
        }
        if n == 0 {
            return Ok(false);
        }
        buf.extend_from_slice(&data[..n as usize]);
        if buf.len() > max_buf || fds.len() > max_fds {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "input limit exceeded"));
        }
        if (n as usize) < data.len() {
            return Ok(true);
        }
    }
}

/// Sends bytes, and descriptors with the first of them. False when the
/// socket is closed or full (the client is stuck).
pub fn send(fd: RawFd, data: &[u8], fds: &[OwnedFd]) -> bool {
    let mut at = 0;
    let mut first = true;
    let mut tries = 0;
    while at < data.len() {
        let mut control = [0u64; (16 + MAX_FDS * 4).div_ceil(8)];
        let mut controllen = 0;
        if first && !fds.is_empty() {
            let n = fds.len().min(MAX_FDS);
            let bytes: &mut [u8] = unsafe { core::slice::from_raw_parts_mut(control.as_mut_ptr().cast(), core::mem::size_of_val(&control)) };
            let len = 16 + n * 4;
            bytes[0..8].copy_from_slice(&(len as u64).to_le_bytes());
            bytes[8..12].copy_from_slice(&SOL_SOCKET.to_le_bytes());
            bytes[12..16].copy_from_slice(&SCM_RIGHTS.to_le_bytes());
            for (i, f) in fds.iter().take(n).enumerate() {
                bytes[16 + i * 4..20 + i * 4].copy_from_slice(&f.as_raw_fd().to_le_bytes());
            }
            controllen = len.div_ceil(8) * 8;
        }
        let rest = &data[at..];
        let mut iov = IoVec { base: rest.as_ptr() as *mut c_void, len: rest.len() };
        let msg = MsgHdr {
            name: core::ptr::null_mut(),
            namelen: 0,
            iov: &mut iov,
            iovlen: 1,
            control: if controllen > 0 { control.as_mut_ptr().cast() } else { core::ptr::null_mut() },
            controllen,
            flags: 0,
        };
        let n = unsafe { sendmsg(fd, &msg, MSG_DONTWAIT | MSG_NOSIGNAL) };
        if n < 0 {
            match io::Error::last_os_error().raw_os_error() {
                Some(4) => continue,
                // Full: the client reads slowly; give it a moment.
                Some(EAGAIN) if tries < 200 => {
                    tries += 1;
                    let mut p = PollFd { fd, events: 4, revents: 0 }; // POLLOUT
                    unsafe { poll(&mut p, 1, 10) };
                    continue;
                }
                _ => return false,
            }
        }
        first = false;
        at += n as usize;
    }
    true
}

/// The process at the other end of a local socket.
pub fn peer_pid(fd: RawFd) -> u32 {
    let mut c = Ucred::default();
    let mut len = core::mem::size_of::<Ucred>() as u32;
    let r = unsafe { getsockopt(fd, SOL_SOCKET, SO_PEERCRED, (&mut c as *mut Ucred).cast(), &mut len) };
    if r == 0 {
        c.pid.max(0) as u32
    } else {
        0
    }
}

/// Waits until one of `fds` can be read, or `ms` milliseconds.
pub fn wait(fds: &mut [PollFd], ms: i32) {
    for f in fds.iter_mut() {
        f.revents = 0;
    }
    unsafe { poll(fds.as_mut_ptr(), fds.len() as u64, ms) };
}

/// A pipe that wakes a thread: (read end, write end), non-blocking.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut p = [0i32; 2];
    if unsafe { pipe2(p.as_mut_ptr(), O_CLOEXEC | O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(p[0]), OwnedFd::from_raw_fd(p[1])) })
}

/// A pipe for a transfer to a client (the data device): the read end,
/// ours, non-blocking; the write end, for the client, blocking.
pub fn transfer_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let (r, w) = pipe()?;
    unsafe { fcntl(w.as_raw_fd(), F_SETFL, 0) };
    Ok((r, w))
}

/// Reads `fd` to its end: at most `limit` bytes, for at most `ms`
/// milliseconds in all. None when it did not end in time.
pub fn read_all(fd: RawFd, limit: usize, ms: u64) -> Option<Vec<u8>> {
    let end = uptime_ms() + ms;
    let mut out = Vec::new();
    let mut b = vec![0u8; 64 << 10];
    loop {
        let n = unsafe { read(fd, b.as_mut_ptr().cast(), b.len()) };
        if n == 0 {
            return Some(out);
        }
        if n > 0 {
            if out.len() + n as usize > limit {
                return None;
            }
            out.extend_from_slice(&b[..n as usize]);
            continue;
        }
        if io::Error::last_os_error().raw_os_error() != Some(EAGAIN) {
            return Some(out);
        }
        let now = uptime_ms();
        if now >= end {
            return None;
        }
        let mut p = [PollFd { fd, events: POLLIN, revents: 0 }];
        wait(&mut p, (end - now).min(1000) as i32);
    }
}

/// Writes all of `data` to `fd`, blocking or not, for at most `ms`
/// milliseconds in all.
pub fn write_all(fd: RawFd, data: &[u8], ms: u64) -> bool {
    let end = uptime_ms() + ms;
    let mut at = 0;
    while at < data.len() {
        let now = uptime_ms();
        if now >= end {
            return false;
        }
        let mut p = [PollFd { fd, events: POLLOUT, revents: 0 }];
        wait(&mut p, (end - now).min(1000) as i32);
        if p[0].revents & (POLLERR | POLLHUP | POLLNVAL) != 0 {
            return false;
        }
        if p[0].revents & POLLOUT == 0 {
            continue;
        }
        let chunk = (data.len() - at).min(4096);
        let n = unsafe { write(fd, data[at..].as_ptr().cast(), chunk) };
        if n > 0 {
            at += n as usize;
            continue;
        }
        if n < 0 {
            let err = io::Error::last_os_error().raw_os_error();
            if err != Some(EAGAIN) && err != Some(4) {
                return false;
            }
        }
    }
    true
}

/// Whether process `pid` still runs (0: not known, taken as running).
pub fn alive(pid: u32) -> bool {
    const ESRCH: i32 = 3;
    if pid == 0 || unsafe { kill(pid as i32, 0) } == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() != Some(ESRCH)
}

pub fn poke(fd: RawFd) {
    let b = 1u8;
    unsafe { write(fd, (&b as *const u8).cast(), 1) };
}

pub fn drain(fd: RawFd) {
    let mut b = [0u8; 64];
    while unsafe { read(fd, b.as_mut_ptr().cast(), b.len()) } > 0 {}
}

/// An ioctl whose argument points to eight words, in and out.
pub fn ioctl8(fd: RawFd, req: u64, words: &mut [u64; 8]) -> i64 {
    let r = unsafe { ioctl(fd, req, words.as_mut_ptr()) };
    if r < 0 {
        -(io::Error::last_os_error().raw_os_error().unwrap_or(5) as i64)
    } else {
        r as i64
    }
}

fn size_of_fd(fd: RawFd) -> Option<u64> {
    let mut st: Stat = unsafe { core::mem::zeroed() };
    (unsafe { fstat(fd, &mut st) } == 0).then_some(st.size.max(0) as u64)
}

/// A pool of shared memory a client draws into: read via `pread` on its
/// memfd so a client that shrinks or truncates the file cannot raise
/// `SIGBUS`.
pub struct Shm {
    fd: OwnedFd,
}

impl Shm {
    pub fn new(fd: OwnedFd) -> Shm {
        Shm { fd }
    }

    /// Returns the file's current size, capped at [`MAX_SHM`].
    pub fn remap(&self) -> u64 {
        size_of_fd(self.fd.as_raw_fd()).unwrap_or(0).min(MAX_SHM)
    }

    /// Copies from offset `at` into `buf`, as far as the pool goes: the
    /// bytes copied. What is past the file's end now is left out, so a
    /// client that shrinks its file under us is no harm.
    pub fn read_at(&self, at: u64, buf: &mut [u8], limit: u64) -> usize {
        let end = limit.min(MAX_SHM);
        if at >= end || buf.is_empty() {
            return 0;
        }
        let want = buf.len().min((end - at) as usize);
        let mut done = 0;
        while done < want {
            let Ok(off) = i64::try_from(at + done as u64) else { break };
            let n = unsafe { pread(self.fd.as_raw_fd(), buf[done..].as_mut_ptr().cast(), want - done, off) };
            if n > 0 {
                done += n as usize;
            } else if n < 0 && io::Error::last_os_error().raw_os_error() == Some(4) {
                continue; // EINTR
            } else {
                break;
            }
        }
        done
    }
}

/// A sealed-looking memfd with `data` in it (the keymap).
pub fn memfd_with(name: &str, data: &[u8]) -> Option<OwnedFd> {
    let mut n = name.as_bytes().to_vec();
    n.push(0);
    let fd = unsafe { memfd_create(n.as_ptr(), MFD_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut at = 0;
    while at < data.len() {
        let w = unsafe { write(fd.as_raw_fd(), data[at..].as_ptr().cast(), data.len() - at) };
        if w <= 0 {
            return None;
        }
        at += w as usize;
    }
    Some(fd)
}

/// Milliseconds since the compositor started.
pub fn uptime_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}
