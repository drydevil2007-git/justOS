//! Netlink route sockets (`AF_NETLINK`, `NETLINK_ROUTE`), enough for a
//! program to list the network interfaces and their addresses: glibc's
//! `getifaddrs` and `if_nameindex` ask this way, and through them Wine's
//! nsiproxy (GetAdaptersAddresses, the .NET runtime's NetworkInterface).
//! Without it `if_nameindex` gave NULL and Wine read through it.
//!
//! A request is answered at once: dumps of the links (`RTM_GETLINK`: the
//! loopback and one Ethernet interface per network card), of the IPv4
//! addresses (`RTM_GETADDR`) and of the IPv4 routes (`RTM_GETROUTE`: each
//! configured card's subnet and its default route through the gateway;
//! GLib's GNetworkMonitor, and with it Android apps under ATL, says
//! "offline" without a default route); any other dump is empty, any other request
//! gets an acknowledgement. Nothing is ever announced to the groups a
//! socket binds to (nothing changes that a program must hear about).

use super::{err, user_bytes, user_bytes_mut};
use crate::sync::IrqLock;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

pub const AF_NETLINK: u64 = 16;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const NLM_F_ACK: u16 = 4;
const NLM_F_MULTI: u16 = 2;
const NLM_F_DUMP: u16 = 0x300;
const RTM_GETLINK: u16 = 18;
const RTM_NEWLINK: u16 = 16;
const RTM_GETADDR: u16 = 22;
const RTM_NEWADDR: u16 = 20;
const RTM_GETROUTE: u16 = 26;
const RTM_NEWROUTE: u16 = 24;
const MSG_PEEK: u64 = 2;
const MSG_TRUNC: u64 = 0x20;

pub struct Netlink {
    /// The answers not read yet, one datagram each.
    queue: IrqLock<VecDeque<Vec<u8>>>,
    /// Its port id (the process's, as Linux gives the first socket).
    pub port: u32,
    /// SO_PASSCRED: each message comes with the sender's credentials, the
    /// kernel's (pid 0). GLib's network monitor drops messages without
    /// them, and saw no route at all.
    pub passcred: core::sync::atomic::AtomicBool,
}

impl Netlink {
    pub fn new(proto: u64) -> Result<Netlink, i64> {
        // NETLINK_ROUTE only.
        if proto != 0 {
            return Err(-err::EPROTONOSUPPORT);
        }
        Ok(Netlink { queue: IrqLock::new(VecDeque::new()), port: crate::task::current_pid(), passcred: core::sync::atomic::AtomicBool::new(false) })
    }

    pub fn readable(&self) -> bool {
        !self.queue.lock().is_empty()
    }

    pub fn pending(&self) -> usize {
        self.queue.lock().front().map_or(0, |d| d.len())
    }

    /// A request (one or more messages); the answers are queued.
    pub fn send(&self, data: &[u8]) -> i64 {
        let mut at = 0;
        while at + 16 <= data.len() {
            let len = u32_at(data, at) as usize;
            if len < 16 || at + len > data.len() {
                break;
            }
            let (ty, flags, seq) = (u16_at(data, at + 4), u16_at(data, at + 6), u32_at(data, at + 8));
            let answer = self.answer(ty, flags, seq, &data[at..at + len]);
            self.queue.lock().push_back(answer);
            at += (len + 3) & !3;
        }
        data.len() as i64
    }

    fn answer(&self, ty: u16, flags: u16, seq: u32, req: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if flags & NLM_F_DUMP == NLM_F_DUMP {
            match ty {
                RTM_GETLINK => links(&mut out, seq, self.port),
                RTM_GETADDR | RTM_GETROUTE => {
                    // The family asked for (rtgenmsg/ifaddrmsg/rtmsg): IPv4, or any.
                    let family = req.get(16).copied().unwrap_or(0);
                    if family == 0 || family == 2 {
                        if ty == RTM_GETADDR {
                            addresses(&mut out, seq, self.port);
                        } else {
                            routes(&mut out, seq, self.port);
                        }
                    }
                }
                _ => {}
            }
            message(&mut out, NLMSG_DONE, NLM_F_MULTI, seq, self.port, &0i32.to_le_bytes());
        } else {
            // An error message with 0 is the acknowledgement; anything
            // that would change the interfaces is refused.
            let code: i32 = if ty == RTM_GETLINK || ty == RTM_GETADDR || ty == RTM_GETROUTE || flags & NLM_F_ACK != 0 && ty < RTM_NEWLINK { 0 } else { -(err::EPERM as i32) };
            let mut body = Vec::from(code.to_le_bytes());
            body.extend_from_slice(&req[..16.min(req.len())]);
            message(&mut out, NLMSG_ERROR, 0, seq, self.port, &body);
        }
        out
    }

    /// The next answer into `buf`: its whole length with MSG_TRUNC, and
    /// whether it did not fit.
    pub fn recv(&self, buf: &mut [u8], flags: u64, nonblocking: bool) -> (i64, bool) {
        loop {
            {
                let mut q = self.queue.lock();
                if let Some(d) = q.front() {
                    let n = d.len().min(buf.len());
                    buf[..n].copy_from_slice(&d[..n]);
                    let (len, cut) = (d.len(), d.len() > buf.len());
                    if flags & MSG_PEEK == 0 {
                        q.pop_front();
                    }
                    return (if flags & MSG_TRUNC != 0 { len } else { n } as i64, cut);
                }
            }
            // Nothing will come: answers are queued by the caller's own
            // requests only.
            if nonblocking {
                return (-err::EAGAIN, false);
            }
            if let Some(e) = super::signal::interrupted() {
                return (e, false);
            }
            crate::task::sleep_ms(50);
        }
    }
}

/// Writes a `struct sockaddr_nl` (from the kernel: port 0) where the
/// program asked, with its length; `port` for getsockname.
pub fn write_addr(ptr: u64, lenp: u64, port: u32) -> i64 {
    if ptr == 0 || lenp == 0 {
        return 0;
    }
    let cap = match user_bytes(lenp, 4) {
        Ok(b) => u32::from_le_bytes(b[..4].try_into().unwrap()) as usize,
        Err(e) => return e,
    };
    let mut sa = [0u8; 12];
    sa[0..2].copy_from_slice(&(AF_NETLINK as u16).to_le_bytes());
    sa[4..8].copy_from_slice(&port.to_le_bytes());
    let n = cap.min(12);
    match user_bytes_mut(ptr, n as u64) {
        Ok(b) => b.copy_from_slice(&sa[..n]),
        Err(e) => return e,
    }
    if let Ok(b) = user_bytes_mut(lenp, 4) {
        b.copy_from_slice(&12u32.to_le_bytes());
    }
    0
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn pad(v: &mut Vec<u8>) {
    while v.len() % 4 != 0 {
        v.push(0);
    }
}

/// One netlink message (header and body) onto `out`.
fn message(out: &mut Vec<u8>, ty: u16, flags: u16, seq: u32, port: u32, body: &[u8]) {
    let len = 16 + body.len();
    out.extend_from_slice(&(len as u32).to_le_bytes());
    out.extend_from_slice(&ty.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&port.to_le_bytes());
    out.extend_from_slice(body);
    pad(out);
}

/// A route attribute onto `v`.
fn attr(v: &mut Vec<u8>, ty: u16, data: &[u8]) {
    v.extend_from_slice(&((4 + data.len()) as u16).to_le_bytes());
    v.extend_from_slice(&ty.to_le_bytes());
    v.extend_from_slice(data);
    pad(v);
}

/// The interfaces: (index, name, hardware address, configuration).
fn interfaces() -> Vec<(u32, String, Option<[u8; 6]>, Option<crate::net::Config>)> {
    let mut v = alloc::vec![(1, String::from("lo"), None, None)];
    for (i, (mac, config)) in crate::net::interfaces().into_iter().enumerate() {
        v.push((i as u32 + 2, alloc::format!("eth{i}"), Some(mac), config));
    }
    v
}

/// /proc/net/route, as Linux writes it: each configured card's subnet and
/// its default route through the gateway, the addresses as the hexadecimal
/// of their bytes read in the machine's order. Wine's nsiproxy reads it for
/// the IPv4 routes (GetAdaptersAddresses with gateways, GetIpForwardTable),
/// and without it GetAdaptersAddresses failed with ERROR_NOT_SUPPORTED:
/// Steam and Chromium found no network adapter.
pub fn proc_route() -> String {
    const RTF_UP: u32 = 1;
    const RTF_GATEWAY: u32 = 2;
    let hex = |b: [u8; 4]| alloc::format!("{:08X}", u32::from_le_bytes(b));
    let mut text = String::from("Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n");
    let mut line = |name: &str, dst: [u8; 4], gw: [u8; 4], flags: u32, mask: [u8; 4]| {
        text.push_str(&alloc::format!("{name}\t{}\t{}\t{flags:04X}\t0\t0\t100\t{}\t0\t0\t0\n", hex(dst), hex(gw), hex(mask)));
    };
    for (_, name, mac, config) in interfaces() {
        let (Some(_), Some(c)) = (mac, config) else { continue };
        if c.gateway.0 != [0; 4] {
            line(&name, [0; 4], c.gateway.0, RTF_UP | RTF_GATEWAY, [0; 4]);
        }
        let net = (u32::from_be_bytes(c.ip.0) & u32::from_be_bytes(c.mask.0)).to_be_bytes();
        line(&name, net, [0; 4], RTF_UP, c.mask.0);
    }
    text
}

fn links(out: &mut Vec<u8>, seq: u32, port: u32) {
    const IFF_UP: u32 = 1;
    const IFF_BROADCAST: u32 = 2;
    const IFF_LOOPBACK: u32 = 8;
    const IFF_RUNNING: u32 = 0x40;
    const IFF_MULTICAST: u32 = 0x1000;
    for (index, name, mac, config) in interfaces() {
        let up = mac.is_none() || config.is_some();
        let (kind, flags): (u16, u32) = match mac {
            None => (772, IFF_UP | IFF_LOOPBACK | IFF_RUNNING),
            Some(_) => (1, IFF_BROADCAST | IFF_MULTICAST | if up { IFF_UP | IFF_RUNNING } else { 0 }),
        };
        // struct ifinfomsg: family, type, index, flags, change.
        let mut body = alloc::vec![0u8, 0];
        body.extend_from_slice(&kind.to_le_bytes());
        body.extend_from_slice(&(index as i32).to_le_bytes());
        body.extend_from_slice(&flags.to_le_bytes());
        body.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut z = name.into_bytes();
        z.push(0);
        attr(&mut body, 3, &z); // IFLA_IFNAME
        attr(&mut body, 4, &(if mac.is_none() { 65536u32 } else { 1500 }).to_le_bytes()); // IFLA_MTU
        attr(&mut body, 13, &1000u32.to_le_bytes()); // IFLA_TXQLEN
        attr(&mut body, 16, &[if up { 6 } else { 2 }]); // IFLA_OPERSTATE: up or down
        let hw = mac.unwrap_or([0; 6]);
        attr(&mut body, 1, &hw); // IFLA_ADDRESS
        attr(&mut body, 2, &if mac.is_some() { [0xff; 6] } else { [0; 6] }); // IFLA_BROADCAST
        message(out, RTM_NEWLINK, NLM_F_MULTI, seq, port, &body);
    }
}

fn addresses(out: &mut Vec<u8>, seq: u32, port: u32) {
    for (index, name, mac, config) in interfaces() {
        let (ip, mask) = match (mac, config) {
            (None, _) => ([127, 0, 0, 1], [255, 0, 0, 0]),
            (Some(_), Some(c)) => (c.ip.0, c.mask.0),
            _ => continue,
        };
        let prefix = u32::from_be_bytes(mask).leading_ones() as u8;
        // struct ifaddrmsg: family, prefix length, flags (permanent), scope
        // (host for the loopback), index.
        let mut body = alloc::vec![2u8, prefix, 0x80, if mac.is_none() { 254 } else { 0 }];
        body.extend_from_slice(&index.to_le_bytes());
        attr(&mut body, 1, &ip); // IFA_ADDRESS
        attr(&mut body, 2, &ip); // IFA_LOCAL
        if mac.is_some() {
            let b = u32::from_be_bytes(ip) | !u32::from_be_bytes(mask);
            attr(&mut body, 4, &b.to_be_bytes()); // IFA_BROADCAST
        }
        let mut z = name.into_bytes();
        z.push(0);
        attr(&mut body, 3, &z); // IFA_LABEL
        message(out, RTM_NEWADDR, NLM_F_MULTI, seq, port, &body);
    }
}

fn routes(out: &mut Vec<u8>, seq: u32, port: u32) {
    const RT_TABLE_MAIN: u8 = 254;
    for (index, _, mac, config) in interfaces() {
        let (Some(_), Some(c)) = (mac, config) else { continue };
        let mask = u32::from_be_bytes(c.mask.0);
        let prefix = mask.leading_ones() as u8;
        let net = (u32::from_be_bytes(c.ip.0) & mask).to_be_bytes();
        // struct rtmsg: family, dst_len, src_len, tos, table, protocol
        // (kernel, dhcp), scope (link, universe), type (unicast), flags.
        let mut body = alloc::vec![2u8, prefix, 0, 0, RT_TABLE_MAIN, 2, 253, 1];
        body.extend_from_slice(&0u32.to_le_bytes());
        attr(&mut body, 15, &(RT_TABLE_MAIN as u32).to_le_bytes()); // RTA_TABLE
        attr(&mut body, 1, &net); // RTA_DST
        attr(&mut body, 7, &c.ip.0); // RTA_PREFSRC
        attr(&mut body, 4, &index.to_le_bytes()); // RTA_OIF
        message(out, RTM_NEWROUTE, NLM_F_MULTI, seq, port, &body);
        if c.gateway.0 == [0; 4] {
            continue;
        }
        let mut body = alloc::vec![2u8, 0, 0, 0, RT_TABLE_MAIN, 16, 0, 1];
        body.extend_from_slice(&0u32.to_le_bytes());
        attr(&mut body, 15, &(RT_TABLE_MAIN as u32).to_le_bytes()); // RTA_TABLE
        attr(&mut body, 5, &c.gateway.0); // RTA_GATEWAY
        attr(&mut body, 7, &c.ip.0); // RTA_PREFSRC
        attr(&mut body, 4, &index.to_le_bytes()); // RTA_OIF
        message(out, RTM_NEWROUTE, NLM_F_MULTI, seq, port, &body);
    }
}
