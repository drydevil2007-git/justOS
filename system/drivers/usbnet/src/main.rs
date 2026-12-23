//! USB network adapters: USB Ethernet dongles and docks, and phones that
//! share their connection over USB (tethering).
//!
//! Three class protocols, the framing of each in `proto.rs`:
//!
//! - CDC-ECM (communications class, subclass 6): Ethernet frames as they
//!   are on the bulk endpoints of the data interface's second alternate;
//! - CDC-NCM (subclass 0x0D): frames packed in NTB16 blocks;
//! - RNDIS (communications class 2/2 with vendor protocol 0xFF, wireless
//!   controller E0/01/03, miscellaneous EF/04/01): control messages through
//!   the encapsulated command requests, every frame behind a header.
//!
//! The control interface is the one the driver gets; the data interface is
//! the one its Union descriptor names. The driver registers an Ethernet
//! interface with the kernel, whose network stack does the rest (DHCP
//! first). A thread reads the bulk IN endpoint; frames go out on bulk OUT.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use justdrv::usb::*;
use justdrv::{DeviceInfo, IrqLock, Mutex, NetDesc, Status, E_GONE, E_INVAL, E_IO, E_NODEV, E_STALL, E_TIMEOUT, OK};
use usbnet_proto as proto;

justdrv::driver! {
    name: "usbnet",
    version: "1.0.0",
    probe: probe,
    remove: remove,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Ecm,
    Ncm,
    Rndis,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Ecm => "CDC-ECM",
            Kind::Ncm => "CDC-NCM",
            Kind::Rndis => "RNDIS",
        }
    }
}

struct Net {
    iface: &'static UsbInterface,
    kind: Kind,
    /// The control interface (requests go to it).
    control: u8,
    ep_in: u8,
    ep_out: u8,
    max_out: u16,
    ntb: proto::NtbParams,
    /// Bytes per read of the bulk IN endpoint.
    rx_size: usize,
    seq: AtomicU32,
    rndis_id: AtomicU32,
    net: AtomicI32,
    out: Mutex<()>,
    dead: AtomicBool,
}

static DEVICES: IrqLock<Vec<(u32, usize)>> = IrqLock::new(Vec::new());

impl Net {
    fn control(&self, setup: Setup, data: &mut [u8]) -> Status {
        // SAFETY: the interface of a present device; `data` holds
        // `setup.length` bytes.
        unsafe { (self.iface.control)(self.iface.ctx, &setup, data.as_mut_ptr(), 1000) }
    }

    fn transfer(&self, ep: u8, data: &mut [u8], ms: u32) -> Status {
        // SAFETY: as above; `data` holds `len` bytes.
        unsafe { (self.iface.transfer)(self.iface.ctx, ep, data.as_mut_ptr(), data.len() as u32, ms) }
    }

    /// Sends an RNDIS control message and waits for its completion.
    fn rndis(&self, msg: &[u8], want: u32) -> Result<Vec<u8>, Status> {
        let id = u32::from_le_bytes([msg[8], msg[9], msg[10], msg[11]]);
        let mut m = msg.to_vec();
        let st = self.control(
            Setup::new(TYPE_CLASS | RECIP_INTERFACE, proto::REQ_SEND_ENCAPSULATED_COMMAND, 0, self.control as u16, m.len() as u16),
            &mut m,
        );
        if st < 0 {
            return Err(st);
        }
        let until = justdrv::time_ms() + 3000;
        let mut buf = alloc::vec![0u8; 1025];
        loop {
            let n = self.control(
                Setup::new(DIR_IN | TYPE_CLASS | RECIP_INTERFACE, proto::REQ_GET_ENCAPSULATED_RESPONSE, 0, self.control as u16, 1025),
                &mut buf,
            );
            if n == E_GONE {
                return Err(E_GONE);
            }
            if n > 0 {
                if let Some((kind, rid, status, _)) = proto::rndis_completion(&buf[..n as usize]) {
                    if kind == want && rid == id {
                        return if status == 0 { Ok(buf[..n as usize].to_vec()) } else { Err(E_IO) };
                    }
                }
            }
            if justdrv::time_ms() >= until {
                return Err(E_TIMEOUT);
            }
            justdrv::sleep_ms(5);
        }
    }

    fn next_id(&self) -> u32 {
        self.rndis_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Starts an RNDIS device: its MAC address.
    fn rndis_start(&self) -> Result<[u8; 6], &'static str> {
        let init = self.rndis(&proto::rndis_initialize(self.next_id()), proto::RNDIS_INITIALIZE_CMPLT).map_err(|_| "no answer to INITIALIZE")?;
        if let Some((max, per)) = proto::rndis_init_limits(&init) {
            justdrv::debug!("RNDIS: transfers up to {max} bytes, {per} frames each");
        }
        let q = self
            .rndis(&proto::rndis_query(self.next_id(), proto::OID_802_3_PERMANENT_ADDRESS), proto::RNDIS_QUERY_CMPLT)
            .map_err(|_| "no MAC address")?;
        let mac = proto::rndis_query_info(&q).filter(|m| m.len() >= 6).ok_or("no MAC address")?;
        let mut m = [0u8; 6];
        m.copy_from_slice(&mac[..6]);
        self.rndis(
            &proto::rndis_set(self.next_id(), proto::OID_GEN_CURRENT_PACKET_FILTER, &proto::RNDIS_FILTER.to_le_bytes()),
            proto::RNDIS_SET_CMPLT,
        )
        .map_err(|_| "packet filter refused")?;
        Ok(m)
    }

    fn send(&self, frame: &[u8]) -> Status {
        if self.dead.load(Ordering::Acquire) {
            return E_GONE;
        }
        if frame.is_empty() || frame.len() > 1514 {
            return E_INVAL;
        }
        let mut buf = match self.kind {
            Kind::Ecm => frame.to_vec(),
            Kind::Ncm => proto::ncm_wrap(frame, self.seq.fetch_add(1, Ordering::Relaxed) as u16, &self.ntb),
            Kind::Rndis => proto::rndis_wrap(frame),
        };
        if proto::needs_pad(buf.len(), self.max_out) {
            buf.push(0);
        }
        let _one = self.out.lock();
        let r = self.transfer(self.ep_out, &mut buf, 1000);
        if r == E_STALL {
            // SAFETY: the interface of a present device.
            unsafe { (self.iface.clear_halt)(self.iface.ctx, self.ep_out) };
        }
        if r < 0 {
            r
        } else {
            OK
        }
    }

    fn deliver(&self, buf: &[u8]) {
        let net = self.net.load(Ordering::Acquire);
        if net < 0 {
            return;
        }
        match self.kind {
            Kind::Ecm => {
                if buf.len() >= 14 {
                    justdrv::net_receive(net as u32, buf);
                }
            }
            Kind::Ncm => {
                for r in proto::ncm_frames(buf) {
                    justdrv::net_receive(net as u32, &buf[r]);
                }
            }
            Kind::Rndis => {
                for r in proto::rndis_frames(buf) {
                    justdrv::net_receive(net as u32, &buf[r]);
                }
            }
        }
    }
}

unsafe extern "C" fn net_send(ctx: *mut c_void, frame: *const u8, len: usize) -> Status {
    // SAFETY: ctx is the leaked Net; the kernel passes a valid frame.
    let n = unsafe { &*(ctx as *const Net) };
    n.send(unsafe { core::slice::from_raw_parts(frame, len) })
}

unsafe extern "C" fn reader(ctx: *mut c_void) {
    // SAFETY: the leaked Net.
    let n = unsafe { &*(ctx as *const Net) };
    let mut buf = alloc::vec![0u8; n.rx_size];
    let mut errors = 0u32;
    while !n.dead.load(Ordering::Acquire) {
        let r = n.transfer(n.ep_in, &mut buf, 1000);
        match r {
            E_GONE => break,
            E_TIMEOUT => {}
            E_STALL => {
                // SAFETY: the interface of a present device.
                unsafe { (n.iface.clear_halt)(n.iface.ctx, n.ep_in) };
            }
            r if r < 0 => {
                errors += 1;
                if errors > 100 {
                    justdrv::warn!("{}: the bulk endpoint keeps failing ({}): stopped", n.kind.name(), justdrv::status_name(r));
                    break;
                }
                justdrv::sleep_ms(10);
            }
            r => {
                errors = 0;
                n.deliver(&buf[..r as usize]);
            }
        }
    }
}

/// A string descriptor as ASCII.
fn string(iface: &UsbInterface, index: u8) -> Vec<u8> {
    let mut s = [0u8; 255];
    let get = Setup::new(DIR_IN, REQ_GET_DESCRIPTOR, (DESC_STRING as u16) << 8 | index as u16, 0x0409, 255);
    // SAFETY: the interface's own control function and a 255-byte buffer.
    let n = unsafe { (iface.control)(iface.ctx, &get, s.as_mut_ptr(), 1000) };
    if n <= 2 {
        return Vec::new();
    }
    let mut out = [0u8; 64];
    let len = decode_string(&s[..n as usize], &mut out);
    out[..len].to_vec()
}

fn kind_of(dev: &DeviceInfo) -> Option<Kind> {
    match (dev.class, dev.subclass, dev.prog_if) {
        (0x02, 0x06, _) => Some(Kind::Ecm),
        (0x02, 0x0D, _) => Some(Kind::Ncm),
        (0x02, 0x02, 0xFF) | (0xE0, 0x01, 0x03) | (0xEF, 0x04, 0x01) => Some(Kind::Rndis),
        _ => None,
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.interface == 0 {
        return E_NODEV;
    }
    let Some(kind) = kind_of(dev) else { return E_NODEV };
    // SAFETY: the host controller driver keeps the interface alive while
    // the device exists.
    let iface: &'static UsbInterface = unsafe { &*(dev.interface as *const UsbInterface) };
    // SAFETY: as above.
    let config = unsafe { iface.config() };
    let f = proto::functional(interface_descriptors(config, iface.number, 0).filter_map(|d| match d {
        Descriptor::Other(proto::CS_INTERFACE, b) => Some(b),
        _ => None,
    }));
    let data = f.data.unwrap_or(iface.number + 1);
    // The data interface's setting with a bulk endpoint each way.
    let mut found = None;
    for alt in 0..4u8 {
        let eps: Vec<EndpointDescriptor> = endpoints(config, data, alt).filter(|e| e.kind() == EP_BULK).collect();
        let (i, o) = (eps.iter().find(|e| e.is_in()), eps.iter().find(|e| !e.is_in()));
        if let (Some(i), Some(o)) = (i, o) {
            found = Some((alt, i.address, o.address, o.packet_size()));
            break;
        }
    }
    let Some((alt, ep_in, ep_out, max_out)) = found else {
        justdrv::info!("{}: data interface {data} has no bulk endpoints", kind.name());
        return E_NODEV;
    };
    let mut n = Net {
        iface,
        kind,
        control: iface.number,
        ep_in,
        ep_out,
        max_out,
        ntb: proto::NtbParams::default(),
        rx_size: 2048,
        seq: AtomicU32::new(0),
        rndis_id: AtomicU32::new(0),
        net: AtomicI32::new(-1),
        out: Mutex::new(()),
        dead: AtomicBool::new(false),
    };

    if kind == Kind::Ncm {
        let mut p = [0u8; 28];
        let r = n.control(Setup::new(DIR_IN | TYPE_CLASS | RECIP_INTERFACE, proto::REQ_GET_NTB_PARAMETERS, 0, n.control as u16, 28), &mut p);
        if r >= 28 {
            if let Some(ntb) = proto::NtbParams::parse(&p) {
                n.ntb = ntb;
            }
        }
        n.rx_size = (n.ntb.in_max as usize).clamp(2048, 65536);
    }
    if kind == Kind::Rndis {
        n.rx_size = proto::RNDIS_MAX_TRANSFER as usize;
    }
    if alt != 0 {
        // Alternate 0 first: the device resets its filters and counters.
        // SAFETY: the interface of a present device.
        let r = unsafe {
            (iface.set_alternate)(iface.ctx, data, 0);
            (iface.set_alternate)(iface.ctx, data, alt)
        };
        if r < 0 {
            justdrv::warn!("{}: data interface {data} alternate {alt} refused ({})", kind.name(), justdrv::status_name(r));
            return E_IO;
        }
    }

    let mac = match kind {
        Kind::Rndis => match n.rndis_start() {
            Ok(m) => m,
            Err(e) => {
                justdrv::warn!("RNDIS: {e}");
                return E_IO;
            }
        },
        _ => {
            let from_string = f.mac_string.and_then(|s| proto::parse_mac(&string(iface, s)));
            let mut none: [u8; 0] = [];
            let st = n.control(
                Setup::new(TYPE_CLASS | RECIP_INTERFACE, proto::REQ_SET_ETHERNET_PACKET_FILTER, proto::ECM_FILTER, n.control as u16, 0),
                &mut none,
            );
            if st < 0 && st != E_STALL {
                justdrv::debug!("{}: packet filter not set ({})", kind.name(), justdrv::status_name(st));
            }
            from_string.unwrap_or_else(|| {
                justdrv::warn!("{}: no MAC address from the device: a made-up one", kind.name());
                [0x02, 0x55, 0x4E, (dev.id >> 16) as u8, (dev.id >> 8) as u8, dev.id as u8]
            })
        }
    };
    let mtu = f.max_segment.map(|s| (s as u32).saturating_sub(14).clamp(576, 1500)).unwrap_or(1500);

    let n: &'static Net = Box::leak(Box::new(n));
    let ctx = n as *const Net as *mut c_void;
    let desc: &'static NetDesc = Box::leak(Box::new(NetDesc { ctx, mac, _pad: [0; 2], mtu, send: net_send }));
    let id = justdrv::net_register(dev.id, desc);
    if id < 0 {
        return id;
    }
    n.net.store(id, Ordering::Release);
    DEVICES.lock().push((dev.id, ctx as usize));
    justdrv::spawn("usbnet-rx", reader, ctx);
    justdrv::info!(
        "net{id}: {} on interfaces {}/{data}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, mtu {mtu}",
        kind.name(),
        iface.number,
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5]
    );
    OK
}

fn remove(device: u32) {
    let mut d = DEVICES.lock();
    if let Some(i) = d.iter().position(|x| x.0 == device) {
        let ctx = d.remove(i).1;
        // SAFETY: a leaked Net, never freed.
        let n = unsafe { &*(ctx as *const Net) };
        n.dead.store(true, Ordering::Release);
    }
}
