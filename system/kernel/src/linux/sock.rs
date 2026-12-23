//! BSD sockets for Linux programs: TCP and UDP over IPv4, on the kernel's
//! network stack. IPv6 sockets (AF_INET6) are dual-stack ones on a network
//! without IPv6, as on Linux: they reach IPv4 addresses written as IPv6
//! ones (::ffff:a.b.c.d), :: and ::1, and any other IPv6 address is
//! unreachable (ENETUNREACH), which tells programs to use IPv4; Chromium
//! (Electron, Chrome, Zoom under Wine) gave up on its sockets when AF_INET6
//! was refused. Blocking and non-blocking (connect returns EINPROGRESS,
//! then the socket turns writable), so event loops built on epoll work.
//! Local sockets (AF_UNIX) are in [`super::unix`]; the calls here pass
//! them on.

use super::fd::{self, Desc, Kind, O_NONBLOCK, O_RDWR};
use super::netlink::{self, Netlink};
use super::{err, unix, user_bytes, user_bytes_mut};
use crate::net::tcp::{self, Conn, Read};
use crate::net::{self, Ip};
use crate::sync::IrqLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

const AF_INET: u64 = 2;
const AF_INET6: u64 = 10;
const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;

const MSG_PEEK: u64 = 2;
const MSG_DONTWAIT: u64 = 0x40;

enum State {
    /// Not connected yet; maybe bound to a port.
    Fresh { port: u16 },
    Connecting(Conn),
    Connected(Conn),
    Listening(Conn, u16),
    Udp { port: u16, peer: Option<(Ip, u16)> },
    Closed,
}

pub struct Socket {
    stream: bool,
    state: IrqLock<State>,
    /// An error a non-blocking connect left, for SO_ERROR.
    error: IrqLock<i64>,
    /// Made in a network namespace of its own, which (as a new one on
    /// Linux, with its loopback down) reaches nothing.
    isolated: bool,
    /// An AF_INET6 socket: its addresses are written as IPv6 ones.
    v6: bool,
    /// SO_RCVTIMEO and SO_SNDTIMEO, in ms (0: wait for ever): how long a
    /// blocking receive (or accept) and send wait before EAGAIN. Java's
    /// Socket.setSoTimeout sets the first, and OkHttp's read timeout rests
    /// on it: without it a stalled download hung for ever instead of
    /// being retried.
    rcvtimeo: AtomicU64,
    sndtimeo: AtomicU64,
}

const SO_RCVTIMEO_OLD: u64 = 20;
const SO_SNDTIMEO_OLD: u64 = 21;
const SO_RCVTIMEO_NEW: u64 = 66;
const SO_SNDTIMEO_NEW: u64 = 67;

/// When a blocking call that starts now with `timeo` ms gives up (uptime).
fn deadline(timeo: &AtomicU64) -> Option<u64> {
    match timeo.load(Ordering::Relaxed) {
        0 => None,
        t => Some(crate::time::uptime_ms() + t),
    }
}

fn expired(at: Option<u64>) -> bool {
    at.is_some_and(|at| crate::time::uptime_ms() >= at)
}

fn tcp_err(e: &str) -> i64 {
    match e {
        "connection refused" => -err::ECONNREFUSED,
        "connection timed out" | "timed out" => -err::ETIMEDOUT,
        "connection reset by peer" => -err::ECONNRESET,
        "the network is not configured" => -err::ENETUNREACH,
        "address in use" => -err::EADDRINUSE,
        "not connected" => -err::ENOTCONN,
        _ => -err::EPIPE,
    }
}

/// Reads a `struct sockaddr_in`, or a `struct sockaddr_in6` with an IPv4
/// address in it (mapped, ::, ::1).
fn read_addr(ptr: u64, len: u64) -> Result<(Ip, u16), i64> {
    if len < 8 {
        return Err(-err::EINVAL);
    }
    let b = user_bytes(ptr, 8)?;
    let family = u16::from_le_bytes([b[0], b[1]]) as u64;
    let port = u16::from_be_bytes([b[2], b[3]]);
    if family == AF_INET {
        return Ok((Ip([b[4], b[5], b[6], b[7]]), port));
    }
    if family != AF_INET6 {
        return Err(-err::EAFNOSUPPORT);
    }
    // sin6_family, sin6_port, sin6_flowinfo, then the 16 bytes of the address.
    if len < 24 {
        return Err(-err::EINVAL);
    }
    let b = user_bytes(ptr, 24)?;
    let a = &b[8..24];
    if a[..10].iter().all(|&x| x == 0) && a[10] == 0xff && a[11] == 0xff {
        Ok((Ip([a[12], a[13], a[14], a[15]]), port))
    } else if a.iter().all(|&x| x == 0) {
        Ok((Ip::ANY, port))
    } else if a[..15].iter().all(|&x| x == 0) && a[15] == 1 {
        Ok((Ip([127, 0, 0, 1]), port))
    } else {
        Err(-err::ENETUNREACH)
    }
}

/// Writes a `struct sockaddr_in` where the program asked (with its length),
/// or for an IPv6 socket a `struct sockaddr_in6` with the address mapped.
fn write_addr(ptr: u64, lenp: u64, ip: Ip, port: u16, v6: bool) -> i64 {
    if ptr == 0 || lenp == 0 {
        return 0;
    }
    let cap = match user_bytes(lenp, 4) {
        Ok(b) => u32::from_le_bytes(b[..4].try_into().unwrap()) as usize,
        Err(e) => return e,
    };
    let mut sa = [0u8; 28];
    let size = if v6 {
        sa[0..2].copy_from_slice(&(AF_INET6 as u16).to_le_bytes());
        if ip.0 != [0; 4] {
            sa[18] = 0xff;
            sa[19] = 0xff;
            sa[20..24].copy_from_slice(&ip.0);
        }
        28
    } else {
        sa[0..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
        sa[4..8].copy_from_slice(&ip.0);
        16
    };
    sa[2..4].copy_from_slice(&port.to_be_bytes());
    let n = cap.min(size);
    match user_bytes_mut(ptr, n as u64) {
        Ok(b) => b.copy_from_slice(&sa[..n]),
        Err(e) => return e,
    }
    if let Ok(b) = user_bytes_mut(lenp, 4) {
        b.copy_from_slice(&(size as u32).to_le_bytes());
    }
    0
}

fn socket_of(fd: i32) -> Result<alloc::sync::Arc<Desc>, i64> {
    let d = fd::get(fd).ok_or(-err::EBADF)?;
    match d.kind {
        Kind::Socket(_) | Kind::Unix(_) | Kind::Netlink(_) => Ok(d),
        _ => Err(-err::ENOTSOCK),
    }
}

/// The local socket behind `d`, if it is one.
fn local(d: &Desc) -> Option<&unix::Unix> {
    match &d.kind {
        Kind::Unix(u) => Some(u),
        _ => None,
    }
}

/// The netlink socket behind `d`, if it is one.
fn link(d: &Desc) -> Option<&Netlink> {
    match &d.kind {
        Kind::Netlink(n) => Some(n),
        _ => None,
    }
}

fn sock(d: &Desc) -> &Socket {
    match &d.kind {
        Kind::Socket(s) => s,
        _ => unreachable!(),
    }
}

pub fn sys_socket(domain: u64, ty: u64, proto: u64) -> i64 {
    if domain == unix::AF_UNIX {
        return unix::socket(ty);
    }
    if domain == netlink::AF_NETLINK {
        let n = match Netlink::new(proto) {
            Ok(n) => n,
            Err(e) => return e,
        };
        let flags = O_RDWR | if ty & SOCK_NONBLOCK != 0 { O_NONBLOCK } else { 0 };
        return fd::install(Desc::new(Kind::Netlink(n), flags), ty & SOCK_CLOEXEC != 0);
    }
    if domain != AF_INET && domain != AF_INET6 {
        return -err::EAFNOSUPPORT;
    }
    let base = ty & 0xf;
    let stream = match base {
        SOCK_STREAM => true,
        SOCK_DGRAM => false,
        _ => return -err::EINVAL,
    };
    let isolated = super::ns::net() != 0;
    let s = Socket { stream, state: IrqLock::new(State::Fresh { port: 0 }), error: IrqLock::new(0), isolated, v6: domain == AF_INET6, rcvtimeo: AtomicU64::new(0), sndtimeo: AtomicU64::new(0) };
    let flags = O_RDWR | if ty & SOCK_NONBLOCK != 0 { O_NONBLOCK } else { 0 };
    fd::install(Desc::new(Kind::Socket(s), flags), ty & SOCK_CLOEXEC != 0)
}

pub fn sys_socketpair(domain: u64, ty: u64, ptr: u64) -> i64 {
    if domain != unix::AF_UNIX {
        return -err::EOPNOTSUPP;
    }
    unix::socketpair(ty, ptr)
}

pub fn sys_connect(fd: i32, addr: u64, len: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(_n) = link(&d) {
        return 0;
    }
    if let Some(u) = local(&d) {
        return u.connect(&d, addr, len);
    }
    let s = sock(&d);
    // AF_UNSPEC undoes a datagram socket's connect, as on Linux (Chromium
    // does it to the sockets it probes routes with); a stream socket not
    // yet connected stays as it is.
    if len >= 2 && matches!(user_bytes(addr, 2), Ok(b) if b[0] == 0 && b[1] == 0) {
        if s.stream {
            return match *s.state.lock() {
                State::Fresh { .. } => 0,
                _ => -err::EINVAL,
            };
        }
        let mut st = s.state.lock();
        if let State::Udp { port, .. } = *st {
            *st = State::Udp { port, peer: None };
        }
        return 0;
    }
    let (ip, port) = match read_addr(addr, len) {
        Ok(a) => a,
        Err(e) => {
            // An IPv6 address off the IPv4 network, said in the log: which
            // program tried where, when a program finds no way through.
            if let Ok(b) = user_bytes(addr, 24.min(len)) {
                crate::debug!("socket", "connect to an unreachable address {:02x?}", &b[..]);
            }
            return e;
        }
    };
    if s.isolated {
        crate::debug!("socket", "connect to {}.{}.{}.{}:{port} from an isolated network", ip.0[0], ip.0[1], ip.0[2], ip.0[3]);
        return -err::ENETUNREACH;
    }
    if !s.stream {
        let mut st = s.state.lock();
        let my = match *st {
            State::Udp { port, .. } => port,
            State::Fresh { port } => {
                drop(st);
                let p = match net::udp_bind(port) {
                    Ok(p) => p,
                    Err(e) => return tcp_err(e),
                };
                st = s.state.lock();
                p
            }
            _ => return -err::EINVAL,
        };
        *st = State::Udp { port: my, peer: Some((ip, port)) };
        return 0;
    }
    let conn = {
        let st = s.state.lock();
        match *st {
            State::Connected(_) => return -err::EISCONN,
            State::Connecting(c) => Some(c),
            State::Fresh { .. } => None,
            _ => return -err::EINVAL,
        }
    };
    let conn = match conn {
        Some(c) => {
            if d.nonblocking() {
                return -err::EALREADY;
            }
            c
        }
        None => {
            let local = match *s.state.lock() {
                State::Fresh { port } => port,
                _ => 0,
            };
            match tcp::open(ip, port, local) {
                Ok(c) => {
                    *s.state.lock() = State::Connecting(c);
                    c
                }
                Err(e) => {
                    crate::debug!("socket", "connect to {}.{}.{}.{}:{port} failed: {e}", ip.0[0], ip.0[1], ip.0[2], ip.0[3]);
                    return tcp_err(e);
                }
            }
        }
    };
    if d.nonblocking() {
        return -err::EINPROGRESS;
    }
    loop {
        match tcp::status(conn) {
            Some(Ok(())) => {
                *s.state.lock() = State::Connected(conn);
                return 0;
            }
            Some(Err(e)) => {
                tcp::close(conn);
                *s.state.lock() = State::Closed;
                return tcp_err(e);
            }
            None => {
                // The connection goes on; connect says EINTR.
                if super::signal::interrupted().is_some() {
                    return -err::EINTR;
                }
                net::EVENTS.wait_for_timeout(50, || tcp::status(conn).map(|_| ()));
            }
        }
    }
}

impl Socket {
    /// Turns a finished non-blocking connect into Connected (or an error).
    fn settle(&self) {
        let mut st = self.state.lock();
        if let State::Connecting(c) = *st {
            match tcp::status(c) {
                Some(Ok(())) => *st = State::Connected(c),
                Some(Err(e)) => {
                    *self.error.lock() = tcp_err(e);
                    tcp::close(c);
                    *st = State::Closed;
                }
                None => {}
            }
        }
    }

    pub fn readiness(&self) -> (bool, bool, bool) {
        self.settle();
        let st = self.state.lock();
        match *st {
            State::Connected(c) | State::Listening(c, _) => tcp::ready(c),
            State::Connecting(_) => (false, false, false),
            State::Udp { port, .. } => (net::udp_peek(port).is_some(), true, false),
            State::Fresh { .. } => (false, false, false),
            State::Closed => (true, true, true),
        }
    }

    pub fn pending(&self) -> usize {
        match *self.state.lock() {
            State::Connected(c) => tcp::pending(c),
            State::Udp { port, .. } => net::udp_peek(port).unwrap_or(0),
            _ => 0,
        }
    }

    pub fn close(&self) {
        let old = core::mem::replace(&mut *self.state.lock(), State::Closed);
        match old {
            State::Connected(c) | State::Connecting(c) | State::Listening(c, _) => tcp::close(c),
            State::Udp { port, .. } => net::udp_close(port),
            _ => {}
        }
    }

    pub fn send(&self, d: &Desc, data: &[u8], flags: u64) -> i64 {
        self.settle();
        let st = self.state.lock();
        match *st {
            State::Connected(c) => {
                drop(st);
                let nb = d.nonblocking() || flags & MSG_DONTWAIT != 0;
                let until = deadline(&self.sndtimeo);
                let mut done = 0;
                loop {
                    match tcp::try_send(c, &data[done..]) {
                        Ok(n) => done += n,
                        Err(e) => return if done > 0 { done as i64 } else { tcp_err(e) },
                    }
                    if done == data.len() {
                        return done as i64;
                    }
                    if nb || expired(until) {
                        return if done > 0 { done as i64 } else { -err::EAGAIN };
                    }
                    if let Some(e) = super::signal::interrupted() {
                        return if done > 0 { done as i64 } else { e };
                    }
                    net::EVENTS.wait_for_timeout(50, || tcp::ready(c).1.then_some(()));
                }
            }
            State::Udp { port, peer: Some((ip, p)) } => {
                drop(st);
                match net::send_udp(ip, port, p, data) {
                    Ok(()) => data.len() as i64,
                    Err(_) => -err::ENETUNREACH,
                }
            }
            State::Udp { .. } => -err::EDESTADDRREQ,
            State::Connecting(_) => -err::EAGAIN,
            _ => -err::ENOTCONN,
        }
    }

    /// Receives into `buf`; also returns who sent it (UDP).
    pub fn recv(&self, d: &Desc, buf: &mut [u8], flags: u64) -> (i64, Option<(Ip, u16)>) {
        self.settle();
        let nb = d.nonblocking() || flags & MSG_DONTWAIT != 0;
        let until = deadline(&self.rcvtimeo);
        let st = self.state.lock();
        match *st {
            State::Connected(c) => {
                drop(st);
                loop {
                    if flags & MSG_PEEK != 0 && tcp::pending(c) > 0 {
                        return (tcp::peek(c, buf) as i64, None);
                    }
                    let r = if flags & MSG_PEEK != 0 { tcp::try_recv(c, &mut []) } else { tcp::try_recv(c, buf) };
                    match r {
                        Ok(Read::Data(n)) if n > 0 || buf.is_empty() && flags & MSG_PEEK == 0 => return (n as i64, None),
                        Ok(Read::Eof) => return (0, None),
                        Err(e) => return (tcp_err(e), None),
                        _ => {}
                    }
                    if nb || expired(until) {
                        return (-err::EAGAIN, None);
                    }
                    if let Some(e) = super::signal::interrupted() {
                        return (e, None);
                    }
                    net::EVENTS.wait_for_timeout(50, || tcp::ready(c).0.then_some(()));
                }
            }
            State::Udp { port, .. } => {
                drop(st);
                loop {
                    if let Some((ip, p, data)) = net::udp_try_recv(port) {
                        let n = data.len().min(buf.len());
                        buf[..n].copy_from_slice(&data[..n]);
                        return (n as i64, Some((ip, p)));
                    }
                    if nb || expired(until) {
                        return (-err::EAGAIN, None);
                    }
                    if let Some(e) = super::signal::interrupted() {
                        return (e, None);
                    }
                    net::EVENTS.wait_for_timeout(50, || net::udp_peek(port).map(|_| ()));
                }
            }
            State::Closed => (0, None),
            _ => (-err::ENOTCONN, None),
        }
    }
}

pub fn sys_bind(fd: i32, addr: u64, len: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(u) = local(&d) {
        return u.bind(addr, len);
    }
    if link(&d).is_some() {
        return 0;
    }
    let s = sock(&d);
    let (_, port) = match read_addr(addr, len) {
        Ok(a) => a,
        Err(e) => return e,
    };
    // An isolated socket's port is its namespace's, not the system's.
    if s.stream || s.isolated {
        // Port 0: one is chosen now, so getsockname right after bind gives
        // it (an isolated socket keeps 0: it never reaches the network).
        let port = if port == 0 && s.stream && !s.isolated { tcp::ephemeral_port() } else { port };
        *s.state.lock() = State::Fresh { port };
        return 0;
    }
    match net::udp_bind(port) {
        Ok(p) => {
            *s.state.lock() = State::Udp { port: p, peer: None };
            0
        }
        Err(e) => tcp_err(e),
    }
}

pub fn sys_listen(fd: i32, backlog: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(u) = local(&d) {
        return u.listen(backlog);
    }
    if link(&d).is_some() {
        return -err::EOPNOTSUPP;
    }
    let s = sock(&d);
    let port = match *s.state.lock() {
        State::Fresh { port } => port,
        State::Listening(..) => return 0,
        _ => return -err::EINVAL,
    };
    // Nobody could connect: nothing to listen for.
    if s.isolated {
        return -err::EADDRNOTAVAIL;
    }
    let port = if port == 0 { tcp::ephemeral_port() } else { port };
    match tcp::listen(port) {
        Ok(c) => {
            *s.state.lock() = State::Listening(c, port);
            0
        }
        Err(e) => tcp_err(e),
    }
}

pub fn sys_accept4(fd: i32, addr: u64, lenp: u64, flags: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(u) = local(&d) {
        return u.accept(&d, addr, lenp, flags);
    }
    if link(&d).is_some() {
        return -err::EOPNOTSUPP;
    }
    let s = sock(&d);
    let State::Listening(l, _) = *s.state.lock() else { return -err::EINVAL };
    let until = deadline(&s.rcvtimeo);
    let conn = loop {
        if let Some(c) = tcp::try_accept(l) {
            break c;
        }
        if d.nonblocking() || expired(until) {
            return -err::EAGAIN;
        }
        if let Some(e) = super::signal::interrupted() {
            return e;
        }
        net::EVENTS.wait_for_timeout(50, || tcp::ready(l).0.then_some(()));
    };
    if let Some((_, ip, port)) = tcp::endpoints(conn) {
        write_addr(addr, lenp, ip, port, s.v6);
    }
    let ns = Socket { stream: true, state: IrqLock::new(State::Connected(conn)), error: IrqLock::new(0), isolated: false, v6: s.v6, rcvtimeo: AtomicU64::new(0), sndtimeo: AtomicU64::new(0) };
    let fl = O_RDWR | if flags & SOCK_NONBLOCK != 0 { O_NONBLOCK } else { 0 };
    fd::install(Desc::new(Kind::Socket(ns), fl), flags & SOCK_CLOEXEC != 0)
}

pub fn sys_sendto(fd: i32, ptr: u64, len: u64, flags: u64, addr: u64, alen: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(u) = local(&d) {
        return match user_bytes(ptr, len) {
            Ok(b) => unix::sendto(u, &d, b, flags, addr, alen),
            Err(e) => e,
        };
    }
    if let Some(n) = link(&d) {
        return match user_bytes(ptr, len) {
            Ok(b) => n.send(b),
            Err(e) => e,
        };
    }
    let s = sock(&d);
    let data = match user_bytes(ptr, len) {
        Ok(b) => b.to_vec(),
        Err(e) => return e,
    };
    if addr != 0 && !s.stream {
        let (ip, port) = match read_addr(addr, alen) {
            Ok(a) => a,
            Err(e) => return e,
        };
        if s.isolated {
            return -err::ENETUNREACH;
        }
        let my = {
            let st = s.state.lock();
            match *st {
                State::Udp { port, .. } => Some(port),
                _ => None,
            }
        };
        let my = match my {
            Some(p) => p,
            None => match net::udp_bind(0) {
                Ok(p) => {
                    *s.state.lock() = State::Udp { port: p, peer: None };
                    p
                }
                Err(e) => return tcp_err(e),
            },
        };
        return match net::send_udp(ip, my, port, &data) {
            Ok(()) => data.len() as i64,
            Err(_) => -err::ENETUNREACH,
        };
    }
    s.send(&d, &data, flags)
}

pub fn sys_recvfrom(fd: i32, ptr: u64, len: u64, flags: u64, addr: u64, lenp: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let buf = match user_bytes_mut(ptr, len) {
        Ok(b) => b,
        Err(e) => return e,
    };
    if let Some(u) = local(&d) {
        return unix::recvfrom(u, &d, buf, flags, addr, lenp);
    }
    if let Some(n) = link(&d) {
        let (r, _) = n.recv(buf, flags, d.nonblocking() || flags & MSG_DONTWAIT != 0);
        if r >= 0 {
            netlink::write_addr(addr, lenp, 0);
        }
        return r;
    }
    let (n, from) = sock(&d).recv(&d, buf, flags);
    if let Some((ip, port)) = from {
        write_addr(addr, lenp, ip, port, sock(&d).v6);
    }
    n
}

/// sendmsg/recvmsg: the data is in an iovec array.
pub fn sys_sendmsg(fd: i32, msg: u64, flags: u64) -> i64 {
    let m = match user_bytes(msg, 56) {
        Ok(b) => b.to_vec(),
        Err(e) => return e,
    };
    let rd = |o: usize| u64::from_le_bytes(m[o..o + 8].try_into().unwrap());
    let (name, namelen, iov, iovlen) = (rd(0), rd(8) as u32 as u64, rd(16), rd(24));
    let mut data = Vec::new();
    if let Err(e) = gather(iov, iovlen, |b| data.extend_from_slice(b)) {
        return e;
    }
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(u) = local(&d) {
        return unix::sendmsg(u, &d, msg, &data, flags);
    }
    if let Some(n) = link(&d) {
        return n.send(&data);
    }
    if name != 0 && !sock(&d).stream {
        let (ip, port) = match read_addr(name, namelen) {
            Ok(a) => a,
            Err(e) => return e,
        };
        let my = match *sock(&d).state.lock() {
            State::Udp { port, .. } => Some(port),
            _ => None,
        };
        let my = match my {
            Some(p) => p,
            None => match net::udp_bind(0) {
                Ok(p) => {
                    *sock(&d).state.lock() = State::Udp { port: p, peer: None };
                    p
                }
                Err(e) => return tcp_err(e),
            },
        };
        return match net::send_udp(ip, my, port, &data) {
            Ok(()) => data.len() as i64,
            Err(_) => -err::ENETUNREACH,
        };
    }
    sock(&d).send(&d, &data, flags)
}

fn gather(iov: u64, count: u64, mut f: impl FnMut(&[u8])) -> Result<(), i64> {
    const MAX_IOV: u64 = 1024;
    const MAX_GATHER: u64 = 16 << 20;
    if count > MAX_IOV {
        return Err(-err::EINVAL);
    }
    let v = user_bytes(iov, count * 16)?.to_vec();
    let mut total = 0u64;
    for c in v.chunks(16) {
        let base = u64::from_le_bytes(c[..8].try_into().unwrap());
        let len = u64::from_le_bytes(c[8..].try_into().unwrap());
        total = total.checked_add(len).ok_or(-err::EINVAL)?;
        if total > MAX_GATHER {
            return Err(-err::EMSGSIZE);
        }
        if len > 0 {
            f(user_bytes(base, len)?);
        }
    }
    Ok(())
}

pub fn sys_recvmsg(fd: i32, msg: u64, flags: u64) -> i64 {
    let m = match user_bytes(msg, 56) {
        Ok(b) => b.to_vec(),
        Err(e) => return e,
    };
    let rd = |o: usize| u64::from_le_bytes(m[o..o + 8].try_into().unwrap());
    let (name, iov, iovlen) = (rd(0), rd(16), rd(24));
    if iovlen > 1024 {
        return -err::EINVAL;
    }
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let total: u64 = match user_bytes(iov, iovlen * 16) {
        Ok(v) => match v.chunks(16).try_fold(0u64, |acc, c| acc.checked_add(u64::from_le_bytes(c[8..].try_into().unwrap()))) {
            Some(t) => t,
            None => return -err::EINVAL,
        },
        Err(e) => return e,
    };
    let cap = total.min(1 << 20) as usize;
    let (n, tmp, from) = match local(&d) {
        // It fills in the name, the descriptors and the flags itself.
        Some(u) => match unix::recvmsg(u, &d, msg, cap, flags) {
            Ok((n, data)) => (n, data, None),
            Err(e) => return e,
        },
        None if link(&d).is_some() => {
            let mut tmp = alloc::vec![0u8; cap];
            let (n, cut) = link(&d).unwrap().recv(&mut tmp, flags, d.nonblocking() || flags & MSG_DONTWAIT != 0);
            if n < 0 {
                return n;
            }
            tmp.truncate((n as usize).min(cap));
            if name != 0 {
                netlink::write_addr(name, msg + 8, 0);
            }
            // SCM_CREDENTIALS from the kernel (pid, uid, gid 0) when asked
            // for and msg_control has room for it (32 bytes).
            let mut controllen = 0u64;
            let mut mflags = if cut { 0x20u32 } else { 0 }; // MSG_TRUNC
            if link(&d).unwrap().passcred.load(core::sync::atomic::Ordering::Relaxed) {
                if let Ok(h) = user_bytes(msg + 32, 16) {
                    let (control, room) = (u64::from_le_bytes(h[0..8].try_into().unwrap()), u64::from_le_bytes(h[8..16].try_into().unwrap()));
                    match user_bytes_mut(control, 32) {
                        Ok(c) if control != 0 && room >= 32 => {
                            c.fill(0);
                            c[0..8].copy_from_slice(&28u64.to_le_bytes()); // cmsg_len
                            c[8..12].copy_from_slice(&1u32.to_le_bytes()); // SOL_SOCKET
                            c[12..16].copy_from_slice(&2u32.to_le_bytes()); // SCM_CREDENTIALS
                            controllen = 32;
                        }
                        _ => mflags |= 0x8, // MSG_CTRUNC
                    }
                }
            }
            if let Ok(b) = user_bytes_mut(msg + 40, 16) {
                b[0..8].copy_from_slice(&controllen.to_le_bytes()); // msg_controllen
                b[8..12].copy_from_slice(&mflags.to_le_bytes()); // msg_flags
            }
            scatter(iov, iovlen, &tmp);
            return n;
        }
        None => {
            let mut tmp = alloc::vec![0u8; cap];
            let (n, from) = sock(&d).recv(&d, &mut tmp, flags);
            if n <= 0 {
                return n;
            }
            tmp.truncate(n as usize);
            (n, tmp, from)
        }
    };
    scatter(iov, iovlen, &tmp);
    if let (Some((ip, port)), true) = (from, name != 0) {
        // msg_namelen is at offset 8 (a u32).
        write_addr(name, msg + 8, ip, port, matches!(&d.kind, Kind::Socket(s) if s.v6));
    }
    if local(&d).is_none() {
        // No control data, no flags.
        if let Ok(b) = user_bytes_mut(msg + 40, 16) {
            b[0..8].copy_from_slice(&0u64.to_le_bytes()); // msg_controllen
            b[8..12].copy_from_slice(&0u32.to_le_bytes()); // msg_flags
        }
    }
    n
}

/// Copies `tmp` into the buffers of an iovec array.
fn scatter(iov: u64, iovlen: u64, tmp: &[u8]) {
    let mut off = 0usize;
    let v = user_bytes(iov, iovlen.saturating_mul(16)).map(|b| b.to_vec()).unwrap_or_default();
    for c in v.chunks(16) {
        if off >= tmp.len() {
            break;
        }
        let base = u64::from_le_bytes(c[..8].try_into().unwrap());
        let len = u64::from_le_bytes(c[8..].try_into().unwrap()) as usize;
        let k = len.min(tmp.len() - off);
        if let Ok(b) = user_bytes_mut(base, k as u64) {
            b.copy_from_slice(&tmp[off..off + k]);
        }
        off += k;
    }
}

pub fn sys_shutdown(fd: i32, how: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(_n) = link(&d) {
        return 0;
    }
    if let Some(u) = local(&d) {
        return u.shutdown(how);
    }
    if how >= 1 {
        if let State::Connected(c) = *sock(&d).state.lock() {
            tcp::shutdown(c);
        }
    }
    0
}

pub fn sys_getsockname(fd: i32, addr: u64, lenp: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(n) = link(&d) {
        return netlink::write_addr(addr, lenp, n.port);
    }
    if let Some(u) = local(&d) {
        return u.sockname(addr, lenp);
    }
    let mut me = net::local_ip().unwrap_or(Ip::ANY);
    let port = match *sock(&d).state.lock() {
        State::Connected(c) | State::Connecting(c) => match tcp::endpoints(c) {
            // A connection over the loopback is between two 127.0.0.1
            // addresses, as Linux gives them: Steam looks its webhelper's
            // connection up in the TCP table by both ends (Wine fills it
            // from getsockname and getpeername) and refused it while this
            // end read as the network's address.
            Some((port, remote, _)) => {
                if remote.0[0] == 127 {
                    me = Ip([127, 0, 0, 1]);
                }
                port
            }
            None => 0,
        },
        State::Listening(_, p) | State::Fresh { port: p } | State::Udp { port: p, .. } => p,
        State::Closed => 0,
    };
    write_addr(addr, lenp, me, port, sock(&d).v6)
}

pub fn sys_getpeername(fd: i32, addr: u64, lenp: u64) -> i64 {
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let Some(_n) = link(&d) {
        return netlink::write_addr(addr, lenp, 0);
    }
    if let Some(u) = local(&d) {
        return u.peername(addr, lenp);
    }
    let peer = match *sock(&d).state.lock() {
        State::Connected(c) => tcp::endpoints(c).map(|e| (e.1, e.2)),
        State::Udp { peer, .. } => peer,
        _ => None,
    };
    match peer {
        Some((ip, port)) => write_addr(addr, lenp, ip, port, sock(&d).v6),
        None => -err::ENOTCONN,
    }
}

/// setsockopt: what a Unix socket keeps (SO_PASSCRED) and the timeouts of
/// a TCP or UDP one matter; the rest is taken and ignored.
pub fn sys_setsockopt(fd: i32, level: u64, name: u64, val: u64, len: u64) -> i64 {
    const SOL_SOCKET: u64 = 1;
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    if let (Some(n), SOL_SOCKET, 16, 4..) = (link(&d), level, name, len) {
        // SO_PASSCRED on a netlink socket.
        match user_bytes(val, 4) {
            Ok(b) => n.passcred.store(b[..4] != [0; 4], core::sync::atomic::Ordering::Relaxed),
            Err(e) => return e,
        }
    }
    if let (Some(u), SOL_SOCKET, 4..) = (local(&d), level, len) {
        match user_bytes(val, 4) {
            Ok(b) => u.set_option(name, u32::from_le_bytes(b[..4].try_into().unwrap())),
            Err(e) => return e,
        }
    }
    if let (Kind::Socket(s), SOL_SOCKET, SO_RCVTIMEO_OLD | SO_SNDTIMEO_OLD | SO_RCVTIMEO_NEW | SO_SNDTIMEO_NEW, 16..) = (&d.kind, level, name, len) {
        // struct timeval (64-bit on x86-64, as is __kernel_sock_timeval).
        let b = match user_bytes(val, 16) {
            Ok(b) => b,
            Err(e) => return e,
        };
        let sec = i64::from_le_bytes(b[..8].try_into().unwrap());
        let usec = i64::from_le_bytes(b[8..16].try_into().unwrap());
        if sec < 0 || !(0..1_000_000).contains(&usec) {
            return -err::EINVAL;
        }
        let ms = (sec as u64).saturating_mul(1000).saturating_add((usec as u64).div_ceil(1000));
        let t = if matches!(name, SO_RCVTIMEO_OLD | SO_RCVTIMEO_NEW) { &s.rcvtimeo } else { &s.sndtimeo };
        t.store(ms, Ordering::Relaxed);
    }
    0
}

pub fn sys_getsockopt(fd: i32, level: u64, name: u64, val: u64, lenp: u64) -> i64 {
    const SOL_SOCKET: u64 = 1;
    const SO_TYPE: u64 = 3;
    const SO_ERROR: u64 = 4;
    let d = match socket_of(fd) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let write_opt = |bytes: &[u8]| {
        if val != 0 {
            let cap = user_bytes(lenp, 4).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap()) as usize).unwrap_or(0);
            let k = cap.min(bytes.len());
            if let Ok(b) = user_bytes_mut(val, k as u64) {
                b.copy_from_slice(&bytes[..k]);
            }
            if let Ok(b) = user_bytes_mut(lenp, 4) {
                b.copy_from_slice(&(k as u32).to_le_bytes());
            }
        }
    };
    if let Some(u) = local(&d) {
        let v = if level == SOL_SOCKET { u.option(name) } else { None };
        let v = v.unwrap_or_else(|| Vec::from(0u32.to_le_bytes()));
        write_opt(&v);
        return 0;
    }
    if link(&d).is_some() {
        // SO_TYPE: SOCK_RAW; anything else 0.
        let v: i32 = if (level, name) == (SOL_SOCKET, SO_TYPE) { 3 } else { 0 };
        write_opt(&v.to_le_bytes());
        return 0;
    }
    let s = sock(&d);
    s.settle();
    if let (SOL_SOCKET, SO_RCVTIMEO_OLD | SO_SNDTIMEO_OLD | SO_RCVTIMEO_NEW | SO_SNDTIMEO_NEW) = (level, name) {
        let t = if matches!(name, SO_RCVTIMEO_OLD | SO_RCVTIMEO_NEW) { &s.rcvtimeo } else { &s.sndtimeo };
        let ms = t.load(Ordering::Relaxed);
        let mut tv = [0u8; 16];
        tv[..8].copy_from_slice(&((ms / 1000) as i64).to_le_bytes());
        tv[8..].copy_from_slice(&(((ms % 1000) * 1000) as i64).to_le_bytes());
        write_opt(&tv);
        return 0;
    }
    // TCP_INFO: only tcpi_state, its first byte. Wine's wineserver lists
    // the TCP connections (GetExtendedTcpTable) with their states from it,
    // and Steam accepts its web helper's WebSocket connection only once it
    // finds it established there.
    const IPPROTO_TCP: u64 = 6;
    const TCP_INFO: u64 = 11;
    if (level, name) == (IPPROTO_TCP, TCP_INFO) {
        let state = match &*s.state.lock() {
            State::Connecting(c) | State::Connected(c) | State::Listening(c, _) => tcp::linux_state(*c),
            _ => 7,
        };
        let mut info = [0u8; 232];
        info[0] = state;
        write_opt(&info);
        return 0;
    }
    let v: i32 = match (level, name) {
        (SOL_SOCKET, SO_ERROR) => {
            let e = core::mem::replace(&mut *s.error.lock(), 0);
            (-e) as i32
        }
        (SOL_SOCKET, SO_TYPE) => {
            if s.stream {
                1
            } else {
                2
            }
        }
        _ => 0,
    };
    write_opt(&v.to_le_bytes());
    0
}
