//! A small IPv4 network stack: ARP, IPv4, ICMP echo, UDP, TCP ([`tcp`]), a
//! DHCP client and a DNS resolver. Frames come from network drivers through
//! [`crate::dev::net`]; the `netd` thread handles them.

pub mod http;
pub mod sntp;
pub mod tcp;
pub mod wifi;

use crate::dev::net as nic;
use crate::sync::IrqLock;
use crate::task::{self, WaitQueue};
use crate::time;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Ip(pub [u8; 4]);

impl Ip {
    pub const ANY: Ip = Ip([0, 0, 0, 0]);
    pub const BROADCAST: Ip = Ip([255, 255, 255, 255]);

    pub fn parse(s: &str) -> Option<Ip> {
        let mut out = [0u8; 4];
        let mut parts = s.split('.');
        for b in out.iter_mut() {
            *b = parts.next()?.parse().ok()?;
        }
        parts.next().is_none().then_some(Ip(out))
    }

    fn u32(self) -> u32 {
        u32::from_be_bytes(self.0)
    }
}

impl fmt::Display for Ip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}.{}", self.0[0], self.0[1], self.0[2], self.0[3])
    }
}

type Mac = [u8; 6];
const BROADCAST_MAC: Mac = [0xFF; 6];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Config {
    pub ip: Ip,
    pub mask: Ip,
    pub gateway: Ip,
    pub dns: Ip,
    /// A second DNS server, asked when the first does not answer.
    pub dns2: Ip,
    pub lease_s: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dhcp {
    Idle,
    Discovering { xid: u32, since: u64 },
    Requesting { xid: u32, since: u64, offer: Ip, server: Ip },
    Bound,
}

#[derive(Clone, Copy)]
enum DhcpAction {
    Discover,
    Renew { xid: u32, ip: Ip, server: Ip, rebinding: bool },
}

struct Iface {
    mac: Mac,
    config: Config,
    dhcp: Dhcp,
    attempts: u32,
    /// The DHCP server that gave the address.
    server: Ip,
    /// The active DHCP request id while bound, if any.
    renewing: Option<u32>,
    /// DHCP T1, T2, and lease expiry deadlines in uptime milliseconds.
    renew_at: Option<u64>,
    rebind_at: Option<u64>,
    expires_at: Option<u64>,
    rebinding: bool,
    /// The link was up when last looked at.
    link: bool,
}

struct Stack {
    ifaces: BTreeMap<u32, Iface>,
    arp: BTreeMap<Ip, (Mac, u64)>,
    /// (id, seq) -> round-trip start (ms) and the reply time once it arrives.
    pings: BTreeMap<(u16, u16), (u64, Option<u64>)>,
    /// Open UDP ports: received datagrams (source ip, source port, data).
    udp: BTreeMap<u16, Vec<(Ip, u16, Vec<u8>)>>,
    ident: u16,
}

static STACK: IrqLock<Stack> =
    IrqLock::new(Stack { ifaces: BTreeMap::new(), arp: BTreeMap::new(), pings: BTreeMap::new(), udp: BTreeMap::new(), ident: 1 });
/// Signalled on every network event (and by pipes and eventfds of Linux
/// programs, so that poll and epoll wait on a single queue).
pub(crate) static EVENTS: WaitQueue = WaitQueue::new();

fn checksum(data: &[u8]) -> u16 {
    let mut sum = 0u32;
    for chunk in data.chunks(2) {
        let word = if chunk.len() == 2 { u16::from_be_bytes([chunk[0], chunk[1]]) } else { (chunk[0] as u16) << 8 };
        sum += word as u32;
    }
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// The checksum of a TCP or UDP segment, with the IPv4 pseudo-header.
fn checksum_with(src: Ip, dst: Ip, proto: u8, data: &[u8]) -> u16 {
    let mut sum = 0u32;
    for w in [src.0, dst.0] {
        sum += u16::from_be_bytes([w[0], w[1]]) as u32 + u16::from_be_bytes([w[2], w[3]]) as u32;
    }
    sum += proto as u32 + data.len() as u32;
    for chunk in data.chunks(2) {
        let word = if chunk.len() == 2 { u16::from_be_bytes([chunk[0], chunk[1]]) } else { (chunk[0] as u16) << 8 };
        sum += word as u32;
    }
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// Our address (of the first interface that has one).
pub(crate) fn local_ip() -> Option<Ip> {
    let s = STACK.lock();
    s.ifaces.values().find(|i| i.dhcp == Dhcp::Bound || i.config.ip != Ip::ANY).map(|i| i.config.ip)
}

fn be16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

fn ip_at(b: &[u8], o: usize) -> Ip {
    Ip([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

// ----------------------------------------------------------------------------
// Sending

fn send_ethernet(iface: u32, dst: Mac, ethertype: u16, payload: &[u8]) {
    let src = match STACK.lock().ifaces.get(&iface) {
        Some(i) => i.mac,
        None => return,
    };
    let mut frame = Vec::with_capacity(14 + payload.len().max(46));
    frame.extend_from_slice(&dst);
    frame.extend_from_slice(&src);
    frame.extend_from_slice(&ethertype.to_be_bytes());
    frame.extend_from_slice(payload);
    if frame.len() < 60 {
        frame.resize(60, 0);
    }
    nic::send(iface, &frame);
}

fn send_arp(iface: u32, op: u16, target_mac: Mac, target_ip: Ip) {
    let (mac, ip) = match STACK.lock().ifaces.get(&iface) {
        Some(i) => (i.mac, i.config.ip),
        None => return,
    };
    let mut p = Vec::with_capacity(28);
    p.extend_from_slice(&[0, 1, 0x08, 0, 6, 4]);
    p.extend_from_slice(&op.to_be_bytes());
    p.extend_from_slice(&mac);
    p.extend_from_slice(&ip.0);
    p.extend_from_slice(&target_mac);
    p.extend_from_slice(&target_ip.0);
    let dst = if op == 1 { BROADCAST_MAC } else { target_mac };
    send_ethernet(iface, dst, 0x0806, &p);
}

/// The interface and next-hop MAC for a destination, asking ARP if needed.
fn route(dst: Ip) -> Option<(u32, Mac)> {
    let (iface, hop) = {
        let s = STACK.lock();
        let has = |i: &&Iface| i.dhcp == Dhcp::Bound || i.config.ip != Ip::ANY;
        let on_link = |i: &&Iface| i.config.mask != Ip::ANY && dst.u32() & i.config.mask.u32() == i.config.ip.u32() & i.config.mask.u32();
        // The interface whose network the destination is on, or else the
        // first one with an address (its gateway).
        let (&n, i) = s.ifaces.iter().find(|(_, i)| has(i) && on_link(i)).or_else(|| s.ifaces.iter().find(|(_, i)| has(i)))?;
        let c = i.config;
        if dst == Ip::BROADCAST {
            return Some((n, BROADCAST_MAC));
        }
        let local = dst.u32() & c.mask.u32() == c.ip.u32() & c.mask.u32();
        (n, if local || c.gateway == Ip::ANY { dst } else { c.gateway })
    };
    for attempt in 0..3 {
        if let Some(&(mac, _)) = STACK.lock().arp.get(&hop) {
            return Some((iface, mac));
        }
        send_arp(iface, 1, [0; 6], hop);
        let until = time::uptime_ms() + 300 * (attempt + 1);
        while time::uptime_ms() < until {
            if STACK.lock().arp.contains_key(&hop) {
                break;
            }
            task::sleep_ms(5);
        }
    }
    STACK.lock().arp.get(&hop).map(|&(mac, _)| (iface, mac))
}

fn ipv4_packet(src: Ip, dst: Ip, proto: u8, payload: &[u8], ident: u16) -> Vec<u8> {
    let total = 20 + payload.len();
    let mut p = vec![0u8; 20];
    p[0] = 0x45;
    p[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    p[4..6].copy_from_slice(&ident.to_be_bytes());
    p[8] = 64;
    p[9] = proto;
    p[12..16].copy_from_slice(&src.0);
    p[16..20].copy_from_slice(&dst.0);
    let c = checksum(&p);
    p[10..12].copy_from_slice(&c.to_be_bytes());
    p.extend_from_slice(payload);
    p
}

fn send_ipv4(dst: Ip, proto: u8, payload: &[u8]) -> Result<(), &'static str> {
    let (iface, mac) = route(dst).ok_or("no route to host (is the network up?)")?;
    let (src, ident) = {
        let mut s = STACK.lock();
        s.ident = s.ident.wrapping_add(1);
        (s.ifaces.get(&iface).map(|i| i.config.ip).unwrap_or(Ip::ANY), s.ident)
    };
    send_ethernet(iface, mac, 0x0800, &ipv4_packet(src, dst, proto, payload, ident));
    Ok(())
}

fn udp_datagram(src_port: u16, dst_port: u16, data: &[u8]) -> Vec<u8> {
    let mut u = Vec::with_capacity(8 + data.len());
    u.extend_from_slice(&src_port.to_be_bytes());
    u.extend_from_slice(&dst_port.to_be_bytes());
    u.extend_from_slice(&((8 + data.len()) as u16).to_be_bytes());
    u.extend_from_slice(&[0, 0]); // no checksum (allowed on IPv4)
    u.extend_from_slice(data);
    u
}

pub fn send_udp(dst: Ip, src_port: u16, dst_port: u16, data: &[u8]) -> Result<(), &'static str> {
    send_ipv4(dst, 17, &udp_datagram(src_port, dst_port, data))
}

// ----------------------------------------------------------------------------
// DHCP

const DHCP_MAGIC: [u8; 4] = [99, 130, 83, 99];

/// The DHCP message of `kind` (1 discover, 3 request) from `mac`, asking
/// for address and server `requested` if given, with the host name `host`
/// (option 12) so that the network knows the computer by its name.
pub fn dhcp_message(kind: u8, xid: u32, mac: Mac, requested: Option<(Ip, Ip)>, host: &str) -> Vec<u8> {
    let mut d = vec![0u8; 240];
    d[0] = 1; // request
    d[1] = 1; // Ethernet
    d[2] = 6;
    d[4..8].copy_from_slice(&xid.to_be_bytes());
    d[10] = 0x80; // broadcast replies
    d[28..34].copy_from_slice(&mac);
    d[236..240].copy_from_slice(&DHCP_MAGIC);
    d.extend_from_slice(&[53, 1, kind]);
    if let Some((ip, server)) = requested {
        d.extend_from_slice(&[50, 4]);
        d.extend_from_slice(&ip.0);
        d.extend_from_slice(&[54, 4]);
        d.extend_from_slice(&server.0);
    }
    d.extend_from_slice(&[55, 3, 1, 3, 6]); // ask for mask, router, DNS
    let host = &host.as_bytes()[..host.len().min(63)];
    if !host.is_empty() {
        d.extend_from_slice(&[12, host.len() as u8]);
        d.extend_from_slice(host);
    }
    d.push(255);
    d
}

/// The host name in a DHCP message (option 12), if it has one.
pub fn dhcp_host_name(d: &[u8]) -> Option<&[u8]> {
    let mut i = 240;
    while i + 1 < d.len() && d[i] != 255 {
        if d[i] == 0 {
            i += 1;
            continue;
        }
        let len = d[i + 1] as usize;
        if d[i] == 12 {
            return d.get(i + 2..i + 2 + len);
        }
        i += 2 + len;
    }
    None
}

fn dhcp_send(iface: u32, kind: u8, xid: u32, requested: Option<(Ip, Ip)>) {
    let mac = match STACK.lock().ifaces.get(&iface) {
        Some(i) => i.mac,
        None => return,
    };
    let d = dhcp_message(kind, xid, mac, requested, &crate::host::hostname());
    let packet = ipv4_packet(Ip::ANY, Ip::BROADCAST, 17, &udp_datagram(68, 67, &d), 0);
    send_ethernet(iface, BROADCAST_MAC, 0x0800, &packet);
}

/// A DHCPREQUEST during T1/T2: ciaddr is set, with no requested-address or
/// server-id options. T1 is unicast; T2 rebinding is sent as a broadcast.
fn dhcp_renew_message(xid: u32, mac: Mac, ip: Ip, host: &str, rebinding: bool) -> Vec<u8> {
    let mut d = vec![0u8; 240];
    d[0] = 1;
    d[1] = 1;
    d[2] = 6;
    d[4..8].copy_from_slice(&xid.to_be_bytes());
    d[10] = if rebinding { 0x80 } else { 0 };
    d[12..16].copy_from_slice(&ip.0);
    d[28..34].copy_from_slice(&mac);
    d[236..240].copy_from_slice(&DHCP_MAGIC);
    d.extend_from_slice(&[53, 1, 3, 55, 3, 1, 3, 6]);
    let host = &host.as_bytes()[..host.len().min(63)];
    if !host.is_empty() {
        d.extend_from_slice(&[12, host.len() as u8]);
        d.extend_from_slice(host);
    }
    d.push(255);
    d
}

fn dhcp_renew_send(iface: u32, xid: u32, ip: Ip, server: Ip, rebinding: bool) {
    let mac = match STACK.lock().ifaces.get(&iface) {
        Some(i) => i.mac,
        None => return,
    };
    let d = dhcp_renew_message(xid, mac, ip, &crate::host::hostname(), rebinding);
    let udp = udp_datagram(68, 67, &d);
    if rebinding {
        let packet = ipv4_packet(ip, Ip::BROADCAST, 17, &udp, 0);
        send_ethernet(iface, BROADCAST_MAC, 0x0800, &packet);
    } else {
        let _ = send_ipv4(server, 17, &udp);
    }
}

fn dhcp_deadlines(lease_s: u32, t1_s: Option<u32>, t2_s: Option<u32>, now: u64) -> (Option<u64>, Option<u64>, Option<u64>) {
    if lease_s == 0 {
        return (None, None, None);
    }
    let lease_ms = lease_s as u64 * 1000;
    let t1_ms = t1_s.map(|s| s as u64 * 1000).filter(|&ms| ms > 0 && ms < lease_ms).unwrap_or(lease_ms / 2).max(1);
    let t2_ms = t2_s.map(|s| s as u64 * 1000).filter(|&ms| ms >= t1_ms && ms < lease_ms).unwrap_or(lease_ms * 7 / 8).max(t1_ms);
    (Some(now + t1_ms), Some(now + t2_ms), Some(now + lease_ms))
}

fn dhcp_receive(iface: u32, d: &[u8]) {
    if d.len() < 240 || d[0] != 2 || d[236..240] != DHCP_MAGIC {
        return;
    }
    let xid = u32::from_be_bytes(d[4..8].try_into().unwrap());
    let yiaddr = ip_at(d, 16);
    let (mut kind, mut mask, mut router, mut dns, mut server, mut lease, mut t1, mut t2) =
        (0, Ip::ANY, Ip::ANY, Ip::ANY, Ip::ANY, 0, None, None);
    let mut dns2 = Ip::ANY;
    let mut i = 240;
    while i + 1 < d.len() && d[i] != 255 {
        if d[i] == 0 {
            i += 1;
            continue;
        }
        let (code, len) = (d[i], d[i + 1] as usize);
        let v = &d[(i + 2).min(d.len())..(i + 2 + len).min(d.len())];
        match (code, v.len()) {
            (53, 1..) => kind = v[0],
            (1, 4..) => mask = ip_at(v, 0),
            (3, 4..) => router = ip_at(v, 0),
            (6, 4..) => {
                dns = ip_at(v, 0);
                dns2 = if v.len() >= 8 { ip_at(v, 4) } else { Ip::ANY };
            }
            (54, 4..) => server = ip_at(v, 0),
            (51, 4..) => lease = u32::from_be_bytes(v[..4].try_into().unwrap()),
            (58, 4..) => t1 = Some(u32::from_be_bytes(v[..4].try_into().unwrap())),
            (59, 4..) => t2 = Some(u32::from_be_bytes(v[..4].try_into().unwrap())),
            _ => {}
        }
        i += 2 + len;
    }
    let mut s = STACK.lock();
    let Some(i) = s.ifaces.get_mut(&iface) else { return };
    match (i.dhcp, kind) {
        (Dhcp::Discovering { xid: x, .. }, 2) if x == xid => {
            i.dhcp = Dhcp::Requesting { xid, since: time::uptime_ms(), offer: yiaddr, server };
            drop(s);
            dhcp_send(iface, 3, xid, Some((yiaddr, server)));
        }
        (Dhcp::Requesting { xid: x, server: from, .. }, 5) if x == xid => {
            i.config = Config { ip: yiaddr, mask, gateway: router, dns, dns2, lease_s: lease };
            i.dhcp = Dhcp::Bound;
            i.server = if server != Ip::ANY { server } else { from };
            i.attempts = 0;
            i.renewing = None;
            i.rebinding = false;
            (i.renew_at, i.rebind_at, i.expires_at) = dhcp_deadlines(lease, t1, t2, time::uptime_ms());
            drop(s);
            crate::info!("net", "net{iface}: address {yiaddr}, gateway {router}, DNS {dns}");
            EVENTS.notify_all();
        }
        (Dhcp::Requesting { xid: x, .. }, 6) if x == xid => {
            i.dhcp = Dhcp::Idle; // NAK: start over
            i.attempts = 0;
            i.server = Ip::ANY;
        }
        (Dhcp::Bound, 5) if i.renewing == Some(xid) => {
            i.renewing = None;
            i.rebinding = false;
            if yiaddr != Ip::ANY {
                i.config.ip = yiaddr;
            }
            if mask != Ip::ANY {
                i.config.mask = mask;
            }
            if router != Ip::ANY {
                i.config.gateway = router;
            }
            if dns != Ip::ANY {
                (i.config.dns, i.config.dns2) = (dns, dns2);
            }
            if lease != 0 {
                i.config.lease_s = lease;
                (i.renew_at, i.rebind_at, i.expires_at) = dhcp_deadlines(lease, t1, t2, time::uptime_ms());
            }
            if server != Ip::ANY {
                i.server = server;
            }
            let address = i.config.ip;
            drop(s);
            crate::info!("net", "net{iface}: address {address} renewed as {}", crate::host::hostname());
            EVENTS.notify_all();
        }
        (Dhcp::Bound, 6) if i.renewing == Some(xid) => {
            i.config = Config::default();
            i.renewing = None;
            i.rebinding = false;
            i.dhcp = Dhcp::Idle; // the address is gone: start over
            i.attempts = 0;
            i.server = Ip::ANY;
            i.renew_at = None;
            i.rebind_at = None;
            i.expires_at = None;
            drop(s);
            EVENTS.notify_all();
            kick();
        }
        _ => {}
    }
}

// ----------------------------------------------------------------------------
// Receiving

fn ipv4_header_layout(p: &[u8]) -> Option<(usize, usize)> {
    if p.len() < 20 || p[0] >> 4 != 4 {
        return None;
    }
    let ihl = ((p[0] & 0xF) as usize) * 4;
    let total = be16(p, 2) as usize;
    if ihl < 20 || ihl > p.len() || total < ihl || total > p.len() || checksum(&p[..ihl]) != 0 {
        return None;
    }
    let flags_offset = be16(p, 6);
    if flags_offset & 0x8000 != 0 || flags_offset & 0x3FFF != 0 {
        return None;
    }
    Some((ihl, total))
}

fn ipv4_destination_allowed(dst: Ip, config: Option<Config>) -> bool {
    if dst == Ip::BROADCAST {
        return true;
    }
    let Some(config) = config.filter(|c| c.ip != Ip::ANY) else {
        return false;
    };
    if dst == config.ip {
        return true;
    }
    let host_mask = !config.mask.u32();
    if host_mask <= 1 {
        return false;
    }
    let broadcast = Ip(((config.ip.u32() & config.mask.u32()) | host_mask).to_be_bytes());
    dst == broadcast
}

fn ipv4_destination_is_local(iface: u32, dst: Ip) -> bool {
    let config = STACK.lock().ifaces.get(&iface).map(|i| i.config);
    ipv4_destination_allowed(dst, config)
}

fn handle_frame(iface: u32, f: &[u8]) {
    if f.len() < 14 {
        return;
    }
    let ethertype = be16(f, 12);
    let p = &f[14..];
    match ethertype {
        0x0806 if p.len() >= 28 => {
            let op = be16(p, 6);
            let sender_mac: Mac = p[8..14].try_into().unwrap();
            let sender_ip = ip_at(p, 14);
            let target_ip = ip_at(p, 24);
            let my_ip = {
                let mut s = STACK.lock();
                s.arp.insert(sender_ip, (sender_mac, time::uptime_ms()));
                s.ifaces.get(&iface).map(|i| i.config.ip).unwrap_or(Ip::ANY)
            };
            if op == 1 && target_ip == my_ip && my_ip != Ip::ANY {
                send_arp(iface, 2, sender_mac, sender_ip);
            }
        }
        0x0800 => {
            let Some((ihl, total)) = ipv4_header_layout(p) else {
                return;
            };
            let dst = ip_at(p, 16);
            if !ipv4_destination_is_local(iface, dst) {
                return;
            }
            let proto = p[9];
            let src = ip_at(p, 12);
            // Remember who sent it: replies then need no ARP round trip.
            let eth_src: Mac = f[6..12].try_into().unwrap();
            STACK.lock().arp.entry(src).or_insert((eth_src, time::uptime_ms()));
            let body = &p[ihl..total];
            match proto {
                1 if body.len() >= 8 => {
                    let (kind, id, seq) = (body[0], be16(body, 4), be16(body, 6));
                    if kind == 8 {
                        // Echo request: answer with the same payload.
                        let mut reply = body.to_vec();
                        reply[0] = 0;
                        reply[2] = 0;
                        reply[3] = 0;
                        let c = checksum(&reply);
                        reply[2..4].copy_from_slice(&c.to_be_bytes());
                        let _ = send_ipv4(src, 1, &reply);
                    } else if kind == 0 {
                        if let Some(e) = STACK.lock().pings.get_mut(&(id, seq)) {
                            e.1 = Some(time::uptime_ms());
                        }
                        EVENTS.notify_all();
                    }
                }
                6 => tcp::input(src, dst, body),
                17 if body.len() >= 8 => {
                    let (sport, dport) = (be16(body, 0), be16(body, 2));
                    let len = (be16(body, 4) as usize).clamp(8, body.len());
                    let data = &body[8..len];
                    if dport == 68 {
                        dhcp_receive(iface, data);
                    } else {
                        let mut s = STACK.lock();
                        if let Some(q) = s.udp.get_mut(&dport) {
                            if q.len() < 32 {
                                q.push((src, sport, data.to_vec()));
                            }
                        }
                        drop(s);
                        EVENTS.notify_all();
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// Wakes the network thread: a frame came, an interface was added, DHCP
/// starts over, or a connection has something to say (safe in interrupt
/// handlers).
pub fn kick() {
    WAKE.signal();
}

static WAKE: task::Event = task::Event::new();

/// The longest the network thread sleeps when nothing is due: a safety net
/// for a wake-up that was missed, not a timer anything relies on.
const IDLE_MS: u64 = 1000;

/// When DHCP next has something to do on an interface (retry or lease deadline).
fn dhcp_due() -> Option<u64> {
    STACK
        .lock()
        .ifaces
        .values()
        .filter(|i| i.link)
        .filter_map(|i| match i.dhcp {
            Dhcp::Idle => Some(0),
            Dhcp::Discovering { since, .. } | Dhcp::Requesting { since, .. } if i.attempts < DHCP_ATTEMPTS => Some(since + 3001),
            Dhcp::Bound => [i.renew_at, i.rebind_at, i.expires_at].into_iter().flatten().min(),
            _ => None,
        })
        .min()
}

/// The network thread: picks up new interfaces, runs DHCP, handles frames.
/// Between two of these it sleeps until a frame comes or a timer (DHCP's,
/// TCP's) is due: an idle network costs no wake-ups.
pub fn start() {
    task::spawn("netd", || loop {
        let mut busy = false;
        for info in nic::list() {
            if info.claimed {
                // Wi-Fi's (the test radio's carrier): not an IP interface.
                STACK.lock().ifaces.remove(&info.index);
                continue;
            }
            let action = {
                let mut s = STACK.lock();
                let iface = s.ifaces.entry(info.index).or_insert(Iface {
                    mac: info.mac,
                    config: Config::default(),
                    dhcp: Dhcp::Idle,
                    attempts: 0,
                    server: Ip::ANY,
                    renewing: None,
                    renew_at: None,
                    rebind_at: None,
                    expires_at: None,
                    rebinding: false,
                    link: info.link,
                });
                if iface.link != info.link {
                    // Joined a network or left it: the address (if any) was
                    // that network's; ask afresh once the link is up.
                    iface.link = info.link;
                    iface.config = Config::default();
                    iface.dhcp = Dhcp::Idle;
                    iface.attempts = 0;
                    iface.server = Ip::ANY;
                    iface.renewing = None;
                    iface.renew_at = None;
                    iface.rebind_at = None;
                    iface.expires_at = None;
                    iface.rebinding = false;
                    crate::info!("net", "net{}: link {}", info.index, if info.link { "up" } else { "down" });
                    EVENTS.notify_all();
                }
                let now = time::uptime_ms();
                if !info.link {
                    None
                } else {
                    match iface.dhcp {
                        Dhcp::Idle => Some(DhcpAction::Discover),
                        Dhcp::Discovering { since, .. } | Dhcp::Requesting { since, .. } => {
                            if now - since > 3000 && iface.attempts < DHCP_ATTEMPTS {
                                Some(DhcpAction::Discover)
                            } else {
                                None
                            }
                        }
                        Dhcp::Bound => {
                            if iface.expires_at.map_or(false, |deadline| now >= deadline) {
                                iface.config = Config::default();
                                iface.dhcp = Dhcp::Idle;
                                iface.attempts = 0;
                                iface.server = Ip::ANY;
                                iface.renewing = None;
                                iface.renew_at = None;
                                iface.rebind_at = None;
                                iface.expires_at = None;
                                iface.rebinding = false;
                                EVENTS.notify_all();
                                Some(DhcpAction::Discover)
                            } else if !iface.rebinding && iface.rebind_at.map_or(false, |deadline| now >= deadline) {
                                let xid =
                                    *iface.renewing.get_or_insert_with(|| (now as u32).wrapping_mul(2654435761) ^ info.index ^ 0x5EED);
                                iface.rebinding = true;
                                iface.renew_at = Some((now + 1000).min(iface.expires_at.unwrap_or(u64::MAX)));
                                Some(DhcpAction::Renew { xid, ip: iface.config.ip, server: iface.server, rebinding: true })
                            } else if iface.renew_at.map_or(false, |deadline| now >= deadline) {
                                let xid =
                                    *iface.renewing.get_or_insert_with(|| (now as u32).wrapping_mul(2654435761) ^ info.index ^ 0x5EED);
                                let rebinding = iface.rebinding || iface.server == Ip::ANY;
                                iface.rebinding = rebinding;
                                let limit =
                                    if rebinding { iface.expires_at } else { iface.rebind_at.or(iface.expires_at) }.unwrap_or(u64::MAX);
                                let retry_ms = if rebinding { 1000 } else { 3000 };
                                iface.renew_at = Some((now + retry_ms).min(limit));
                                Some(DhcpAction::Renew { xid, ip: iface.config.ip, server: iface.server, rebinding })
                            } else {
                                None
                            }
                        }
                    }
                }
            };
            // An address written by hand: no DHCP, the interface has it at
            // once (and says so to the network with an ARP announcement).
            let manual = if matches!(action, Some(DhcpAction::Discover)) { *MANUAL.lock() } else { None };
            if let Some(m) = manual {
                {
                    let mut s = STACK.lock();
                    let i = s.ifaces.get_mut(&info.index).unwrap();
                    i.config = m;
                    i.dhcp = Dhcp::Bound;
                    i.server = Ip::ANY;
                    i.attempts = 0;
                    i.renewing = None;
                    i.renew_at = None;
                    i.rebind_at = None;
                    i.expires_at = None;
                    i.rebinding = false;
                }
                crate::info!("net", "net{}: {} by hand, router {}", info.index, m.ip, m.gateway);
                send_arp(info.index, 1, [0; 6], m.ip);
                EVENTS.notify_all();
            } else if let Some(action) = action {
                match action {
                    DhcpAction::Discover => {
                        let xid = (time::uptime_ms() as u32).wrapping_mul(2654435761) ^ info.index;
                        {
                            let mut s = STACK.lock();
                            let i = s.ifaces.get_mut(&info.index).unwrap();
                            i.dhcp = Dhcp::Discovering { xid, since: time::uptime_ms() };
                            i.attempts += 1;
                        }
                        dhcp_send(info.index, 1, xid, None);
                    }
                    DhcpAction::Renew { xid, ip, server, rebinding } => {
                        dhcp_renew_send(info.index, xid, ip, server, rebinding);
                    }
                }
            }
            while let Some(frame) = nic::poll(info.index) {
                handle_frame(info.index, &frame);
                busy = true;
            }
        }
        tcp::timers();
        // While packets flow, look again at once; when quiet, sleep until
        // something is due or kick() says something came.
        if busy {
            task::yield_now();
        } else {
            let now = time::uptime_ms();
            let due = [dhcp_due(), tcp::due()].into_iter().flatten().min().unwrap_or(u64::MAX).min(now + IDLE_MS);
            if due > now {
                WAKE.wait(Some(due - now));
            }
        }
    });
}

// ----------------------------------------------------------------------------
// Services for the shell

pub fn config(iface: u32) -> Option<(Config, bool)> {
    STACK.lock().ifaces.get(&iface).map(|i| (i.config, i.dhcp == Dhcp::Bound))
}

/// How DHCP is doing on an interface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lease {
    /// It has an address.
    Bound(Config),
    /// Asking for one: the attempts so far (one every 3 seconds).
    Asking(u32),
    /// No answer after every attempt (no cable, or no DHCP server).
    GaveUp,
}

/// How DHCP is doing on interface `iface` (None: not seen yet).
pub fn lease(iface: u32) -> Option<Lease> {
    let now = time::uptime_ms();
    STACK.lock().ifaces.get(&iface).map(|i| match i.dhcp {
        Dhcp::Bound => Lease::Bound(i.config),
        Dhcp::Discovering { since, .. } | Dhcp::Requesting { since, .. } if i.attempts >= DHCP_ATTEMPTS && now - since > 3000 => {
            Lease::GaveUp
        }
        _ => Lease::Asking(i.attempts),
    })
}

/// Asks for an address again on every interface that has none, from the
/// first attempt (the cable was plugged in, say).
pub fn retry() {
    let mut s = STACK.lock();
    for i in s.ifaces.values_mut() {
        if i.dhcp != Dhcp::Bound {
            i.dhcp = Dhcp::Idle;
            i.attempts = 0;
        }
    }
    drop(s);
    kick();
}

/// The computer's name changed: every interface with an address asks for it
/// again under the new name, so that the network's DHCP server (and the
/// router's list of devices) knows it.
pub fn announce_name() {
    let bound: Vec<(u32, u32, Ip, Ip)> = {
        let mut s = STACK.lock();
        let now = time::uptime_ms() as u32;
        s.ifaces
            .iter_mut()
            .filter(|(_, i)| i.dhcp == Dhcp::Bound && i.server != Ip::ANY)
            .map(|(&n, i)| {
                let xid = now.wrapping_mul(2654435761) ^ n ^ 0x5EED;
                i.renewing = Some(xid);
                (n, xid, i.config.ip, i.server)
            })
            .collect()
    };
    for (n, xid, ip, server) in bound {
        dhcp_send(n, 3, xid, Some((ip, server)));
    }
}

/// Whether this computer reaches the internet: a host the system already
/// talks to (where updates come from) has an address and answers on the
/// HTTPS port. Takes a few seconds at most; call it from a thread of its own.
pub fn internet() -> Result<(), &'static str> {
    if !online() {
        return Err("the network is not configured");
    }
    let ip = resolve(CHECK_HOST)?;
    let conn = tcp::connect(ip, 443, 4000)?;
    tcp::close(conn);
    Ok(())
}

/// The host [`internet`] tries: the one the signed index of updates is on.
pub const CHECK_HOST: &str = "raw.githubusercontent.com";

/// The address written by hand in the settings (None: DHCP).
static MANUAL: IrqLock<Option<Config>> = IrqLock::new(None);

/// An address by hand for every interface (None: back to DHCP). Each one
/// starts again with it.
pub fn set_manual(c: Option<Config>) {
    {
        let mut m = MANUAL.lock();
        if *m == c {
            return;
        }
        *m = c;
    }
    let mut s = STACK.lock();
    for i in s.ifaces.values_mut() {
        i.config = Config::default();
        i.dhcp = Dhcp::Idle;
        i.attempts = 0;
        i.server = Ip::ANY;
        i.renewing = None;
        i.renew_at = None;
        i.rebind_at = None;
        i.expires_at = None;
        i.rebinding = false;
    }
    s.arp.clear();
    drop(s);
    EVENTS.notify_all();
    kick();
}

/// The address by hand, if there is one.
pub fn manual() -> Option<Config> {
    *MANUAL.lock()
}

/// "192.168.1.50/24" or "192.168.1.50/255.255.255.0": the address and the
/// mask. The address must be one a host can have on that network.
pub fn parse_cidr(text: &str) -> Option<(Ip, Ip)> {
    let (a, m) = text.trim().split_once('/')?;
    let ip = Ip::parse(a.trim())?;
    let mask = match m.trim().parse::<u32>() {
        Ok(bits @ 1..=30) => Ip((u32::MAX << (32 - bits)).to_be_bytes()),
        Ok(_) => return None,
        Err(_) => {
            let mask = Ip::parse(m.trim())?;
            // Ones then zeros, and room for hosts.
            let v = mask.u32();
            if v == 0 || v.leading_ones() + v.trailing_zeros() != 32 || v.trailing_zeros() < 2 {
                return None;
            }
            mask
        }
    };
    let host = ip.u32() & !mask.u32();
    (host != 0 && host != !mask.u32() && ip.0[0] != 0 && ip.0[0] < 224 && ip.0[0] != 127).then_some((ip, mask))
}

/// The prefix length of a mask (24 for 255.255.255.0).
pub fn prefix_len(mask: Ip) -> u32 {
    mask.u32().leading_ones()
}

/// The manual-address parser (for `ipconfig test`).
pub fn manual_self_test() -> bool {
    let ok = |t: &str, ip: [u8; 4], m: [u8; 4]| parse_cidr(t) == Some((Ip(ip), Ip(m)));
    ok("192.168.1.50/24", [192, 168, 1, 50], [255, 255, 255, 0])
        && ok("10.0.0.7/255.0.0.0", [10, 0, 0, 7], [255, 0, 0, 0])
        && ok(" 172.16.4.1 / 20 ", [172, 16, 4, 1], [255, 255, 240, 0])
        && parse_cidr("192.168.1.0/24").is_none()
        && parse_cidr("192.168.1.255/24").is_none()
        && parse_cidr("192.168.1.5/255.0.255.0").is_none()
        && parse_cidr("192.168.1.5").is_none()
        && parse_cidr("127.0.0.2/8").is_none()
        && prefix_len(Ip([255, 255, 252, 0])) == 22
}

/// IPv4 input validation, including options, bounds, checksum and destinations.
pub fn ipv4_self_test() -> bool {
    let make_packet = |ihl: usize| {
        let mut p = vec![0u8; ihl + 8];
        p[0] = 0x40 | (ihl / 4) as u8;
        let total = p.len() as u16;
        p[2..4].copy_from_slice(&total.to_be_bytes());
        p[8] = 64;
        p[9] = 1;
        p[12..16].copy_from_slice(&[192, 168, 7, 1]);
        p[16..20].copy_from_slice(&[192, 168, 7, 20]);
        p[20..ihl].fill(1); // Valid NOP options, when present.
        set_ipv4_test_checksum(&mut p);
        p
    };

    let mut base = make_packet(20);
    let options = make_packet(24);
    if ipv4_header_layout(&base) != Some((20, 28)) || ipv4_header_layout(&options) != Some((24, 32)) {
        return false;
    }
    if ipv4_header_layout(&base[..19]).is_some() {
        return false;
    }

    let mut bad = base.clone();
    bad[0] = 0x65;
    set_ipv4_test_checksum(&mut bad);
    if ipv4_header_layout(&bad).is_some() {
        return false;
    }
    let mut bad = base.clone();
    bad[0] = 0x44;
    if ipv4_header_layout(&bad).is_some() {
        return false;
    }
    let mut bad = base.clone();
    bad[2..4].copy_from_slice(&16u16.to_be_bytes());
    set_ipv4_test_checksum(&mut bad);
    if ipv4_header_layout(&bad).is_some() {
        return false;
    }
    let mut bad = base.clone();
    bad[2..4].copy_from_slice(&29u16.to_be_bytes());
    set_ipv4_test_checksum(&mut bad);
    if ipv4_header_layout(&bad).is_some() {
        return false;
    }
    let mut bad = base.clone();
    bad[8] ^= 1;
    if ipv4_header_layout(&bad).is_some() {
        return false;
    }
    let mut bad = base.clone();
    bad[6..8].copy_from_slice(&0x2000u16.to_be_bytes()); // More fragments.
    set_ipv4_test_checksum(&mut bad);
    if ipv4_header_layout(&bad).is_some() {
        return false;
    }
    let mut bad = base.clone();
    bad[6..8].copy_from_slice(&1u16.to_be_bytes()); // Non-zero fragment offset.
    set_ipv4_test_checksum(&mut bad);
    if ipv4_header_layout(&bad).is_some() {
        return false;
    }

    base[6..8].copy_from_slice(&0x4000u16.to_be_bytes()); // Don't fragment is valid.
    set_ipv4_test_checksum(&mut base);
    let config = Config { ip: Ip([192, 168, 7, 20]), mask: Ip([255, 255, 255, 0]), ..Config::default() };
    let narrow = Config { mask: Ip([255, 255, 255, 254]), ..config };
    ipv4_header_layout(&base) == Some((20, 28))
        && ipv4_destination_allowed(Ip::BROADCAST, None)
        && !ipv4_destination_allowed(Ip([192, 168, 7, 20]), None)
        && ipv4_destination_allowed(config.ip, Some(config))
        && ipv4_destination_allowed(Ip([192, 168, 7, 255]), Some(config))
        && !ipv4_destination_allowed(Ip([192, 168, 8, 255]), Some(config))
        && !ipv4_destination_allowed(Ip([192, 168, 7, 21]), Some(narrow))
}

fn set_ipv4_test_checksum(p: &mut [u8]) {
    let ihl = ((p[0] & 0xF) as usize) * 4;
    p[10..12].fill(0);
    let c = checksum(&p[..ihl]);
    p[10..12].copy_from_slice(&c.to_be_bytes());
}

/// DHCP gives up after this many discovers without an answer.
const DHCP_ATTEMPTS: u32 = 10;

/// The DHCP host name option is built as the server expects (a check for
/// the shell's `hostname check`).
pub fn dhcp_self_test() -> bool {
    let d = dhcp_message(1, 1, [2, 0, 0, 0, 0, 1], None, "anna-pc");
    let named = dhcp_host_name(&d) == Some(b"anna-pc".as_slice());
    let mine = crate::host::hostname();
    let d = dhcp_message(3, 2, [2, 0, 0, 0, 0, 1], Some((Ip([10, 0, 2, 15]), Ip([10, 0, 2, 2]))), &mine);
    named && dhcp_host_name(&d) == Some(mine.as_bytes()) && d[d.len() - 1] == 255
}

/// Waits up to `ms` for any interface to get an address.
pub fn wait_configured(ms: u64) -> bool {
    EVENTS.wait_for_timeout(ms, || STACK.lock().ifaces.values().any(|i| i.dhcp == Dhcp::Bound).then_some(())).is_some()
}

/// Sends one echo request; returns the round-trip time in ms.
pub fn ping(dst: Ip, seq: u16, timeout_ms: u64) -> Result<u64, &'static str> {
    let id: u16 = 0xA2C0;
    let mut msg = vec![8u8, 0, 0, 0];
    msg.extend_from_slice(&id.to_be_bytes());
    msg.extend_from_slice(&seq.to_be_bytes());
    msg.extend_from_slice(b"justOS ping payload 0123456789abcdef");
    let c = checksum(&msg);
    msg[2..4].copy_from_slice(&c.to_be_bytes());
    let start = time::uptime_ms();
    STACK.lock().pings.insert((id, seq), (start, None));
    let sent = send_ipv4(dst, 1, &msg);
    let result = sent.and_then(|_| {
        EVENTS.wait_for_timeout(timeout_ms, || STACK.lock().pings.get(&(id, seq)).and_then(|e| e.1)).map(|t| t - start).ok_or("timed out")
    });
    STACK.lock().pings.remove(&(id, seq));
    result
}

/// Resolves a host name with the DNS servers from DHCP: the second one is
/// asked in turn with the first when that does not answer.
pub fn resolve(name: &str) -> Result<Ip, &'static str> {
    if let Some(ip) = Ip::parse(name) {
        return Ok(ip);
    }
    if !online() {
        return Err("the network is not configured");
    }
    let servers = dns_servers();
    if servers.is_empty() {
        return Err("no DNS server");
    }
    let id = (time::uptime_ms() as u16).wrapping_mul(31);
    let mut q = Vec::new();
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]); // recursion desired, one question
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("bad host name");
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]); // type A, class IN
    let port = udp_bind(0)?; // a free port, never one a program has open
    let result = (|| {
        // One server: three times. Two: twice each, in turn.
        let tries = if servers.len() > 1 { 4 } else { 3 };
        for n in 0..tries {
            let dns = servers[n % servers.len()];
            if let Err(e) = send_udp(dns, port, 53, &q) {
                if n + 1 == tries {
                    return Err(e);
                }
                continue;
            }
            let reply = EVENTS.wait_for_timeout(1500, || {
                let mut s = STACK.lock();
                let queue = s.udp.get_mut(&port)?;
                let i = queue.iter().position(|(_, sport, d)| *sport == 53 && d.len() >= 12 && be16(d, 0) == id)?;
                Some(queue.remove(i).2)
            });
            if let Some(r) = reply {
                return parse_dns(&r);
            }
        }
        Err("no answer from the DNS server")
    })();
    STACK.lock().udp.remove(&port);
    result
}

fn parse_dns(r: &[u8]) -> Result<Ip, &'static str> {
    if r[3] & 0xF != 0 {
        return Err("host not found");
    }
    let answers = be16(r, 6);
    let skip_name = |mut i: usize| -> Option<usize> {
        loop {
            let len = *r.get(i)? as usize;
            if len == 0 {
                return Some(i + 1);
            }
            if len & 0xC0 == 0xC0 {
                return Some(i + 2);
            }
            i += len + 1;
        }
    };
    let mut i = skip_name(12).ok_or("bad DNS reply")? + 4;
    for _ in 0..answers {
        i = skip_name(i).ok_or("bad DNS reply")?;
        if i + 10 > r.len() {
            break;
        }
        let (kind, len) = (be16(r, i), be16(r, i + 8) as usize);
        if kind == 1 && len == 4 && i + 14 <= r.len() {
            return Ok(ip_at(r, i + 10));
        }
        i += 10 + len;
    }
    Err("no address for this host")
}

/// (ip, mac, age in s) of the ARP cache.
pub fn arp_table() -> Vec<(Ip, Mac, u64)> {
    let now = time::uptime_ms();
    STACK.lock().arp.iter().map(|(ip, (mac, t))| (*ip, *mac, (now - t) / 1000)).collect()
}

/// Does any interface have an address?
pub fn online() -> bool {
    STACK.lock().ifaces.values().any(|i| i.dhcp == Dhcp::Bound)
}

/// The first DNS server, from DHCP or by hand.
pub fn dns_server() -> Option<Ip> {
    dns_servers().first().copied()
}

/// The DNS servers of the connection, in the order to ask them.
pub fn dns_servers() -> Vec<Ip> {
    let Some(c) = STACK.lock().ifaces.values().find(|i| i.dhcp == Dhcp::Bound).map(|i| i.config) else { return Vec::new() };
    let mut out: Vec<Ip> = [c.dns, c.dns2].into_iter().filter(|d| *d != Ip::ANY).collect();
    out.dedup();
    out
}

/// A network card with a cable (not a Wi-Fi station).
pub struct Wired {
    /// The cable is in.
    pub link: bool,
    pub address: Option<Ip>,
}

/// The wired card in use: the one with an address, else one with a cable,
/// else any.
pub fn wired() -> Option<Wired> {
    let cards: Vec<_> = crate::dev::net::list().into_iter().filter(|i| !i.wifi && !i.claimed).collect();
    let s = STACK.lock();
    cards
        .iter()
        .map(|i| {
            let address = s.ifaces.get(&i.index).filter(|f| f.dhcp == Dhcp::Bound).map(|f| f.config.ip);
            Wired { link: i.link, address }
        })
        .max_by_key(|w| (w.address.is_some(), w.link))
}

// ----------------------------------------------------------------------------
// UDP for sockets

/// Opens UDP port `port` (0: any free one). Returns the port.
pub fn udp_bind(port: u16) -> Result<u16, &'static str> {
    let mut s = STACK.lock();
    let port = if port == 0 {
        let mut p = 40000 + (time::uptime_ms() % 20000) as u16;
        for _ in 0..25000 {
            if !s.udp.contains_key(&p) {
                break;
            }
            p = if p >= 64999 { 40000 } else { p + 1 };
        }
        p
    } else {
        port
    };
    if s.udp.contains_key(&port) {
        return Err("address in use");
    }
    s.udp.insert(port, Vec::new());
    Ok(port)
}

pub fn udp_close(port: u16) {
    STACK.lock().udp.remove(&port);
}

/// The next datagram on `port`: (sender, sender's port, data).
pub fn udp_try_recv(port: u16) -> Option<(Ip, u16, Vec<u8>)> {
    let mut s = STACK.lock();
    let q = s.udp.get_mut(&port)?;
    (!q.is_empty()).then(|| q.remove(0))
}

/// Bytes in the next datagram waiting on `port`, if any.
pub fn udp_peek(port: u16) -> Option<usize> {
    STACK.lock().udp.get(&port).and_then(|q| q.first().map(|d| d.2.len()))
}

/// Every network card: its hardware address and, when it has one, its
/// configuration (for the Linux layer's netlink).
pub fn interfaces() -> Vec<([u8; 6], Option<Config>)> {
    STACK.lock().ifaces.values().map(|i| (i.mac, (i.dhcp == Dhcp::Bound || i.config.ip != Ip::ANY).then_some(i.config))).collect()
}

/// The address of the first interface that has one (for the interface).
pub fn address() -> Option<Ip> {
    STACK.lock().ifaces.values().find(|i| i.dhcp == Dhcp::Bound).map(|i| i.config.ip)
}
