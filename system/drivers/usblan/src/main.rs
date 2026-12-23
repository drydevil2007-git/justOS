//! USB Ethernet adapters that do not follow the communications class:
//! Realtek's RTL8152/8153/8156 and ASIX's AX88179, inside most dongles and
//! docks. The chips are in `chips.rs`.
//!
//! The driver starts the chip and registers an Ethernet interface with the
//! kernel, whose network stack does the rest. One thread reads the bulk IN
//! endpoint, another watches the link once a second: the ASIX's MAC must be
//! told the speed the PHY negotiated.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use justdrv::usb::*;
use justdrv::{DeviceInfo, IrqLock, Mutex, NetDesc, Status, E_GONE, E_INVAL, E_IO, E_NODEV, E_STALL, E_TIMEOUT, E_UNSUPPORTED, OK};
use usblan_chips::{asix, realtek, Bus, Error, Link, Speed};

justdrv::driver! {
    name: "usblan",
    version: "1.0.0",
    probe: probe,
    remove: remove,
}

/// Vendor requests on the control endpoint.
struct Control(&'static UsbInterface);

impl Control {
    fn request(&self, kind: u8, request: u8, value: u16, index: u16, data: &mut [u8]) -> Result<(), Error> {
        let setup = Setup::new(kind | TYPE_VENDOR, request, value, index, data.len() as u16);
        // SAFETY: the interface of a present device; `data` holds
        // `setup.length` bytes.
        let r = unsafe { (self.0.control)(self.0.ctx, &setup, data.as_mut_ptr(), 1000) };
        match r {
            r if r < 0 => Err(Error::Bus(r)),
            r if kind == DIR_IN && r as usize != data.len() => Err(Error::Bus(E_IO)),
            _ => Ok(()),
        }
    }
}

impl Bus for Control {
    fn read(&self, request: u8, value: u16, index: u16, data: &mut [u8]) -> Result<(), Error> {
        self.request(DIR_IN, request, value, index, data)
    }

    fn write(&self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), Error> {
        self.request(0, request, value, index, &mut data.to_vec())
    }

    fn sleep_ms(&self, ms: u32) {
        justdrv::sleep_ms(ms as _);
    }
}

enum Chip {
    Asix(asix::Asix<Control>),
    Realtek(realtek::Realtek<Control>),
}

impl Chip {
    fn name(&self) -> &'static str {
        match self {
            Chip::Asix(_) => "AX88179",
            Chip::Realtek(c) => c.name(),
        }
    }

    fn mac(&self) -> Result<[u8; 6], Error> {
        match self {
            Chip::Asix(c) => c.mac(),
            Chip::Realtek(c) => c.mac(),
        }
    }

    fn start(&self, mac: &[u8; 6]) -> Result<(), Error> {
        match self {
            Chip::Asix(c) => c.start(mac),
            Chip::Realtek(c) => c.start(mac),
        }
    }

    fn stop(&self) -> Result<(), Error> {
        match self {
            Chip::Asix(c) => c.stop(),
            Chip::Realtek(c) => c.stop(),
        }
    }

    fn link(&self) -> Result<Option<Link>, Error> {
        match self {
            Chip::Asix(c) => c.link(),
            Chip::Realtek(c) => c.link(),
        }
    }

    fn link_up(&self, l: Link) -> Result<(), Error> {
        match self {
            Chip::Asix(c) => c.medium(l),
            Chip::Realtek(c) => c.link_up(),
        }
    }

    fn rx_size(&self) -> usize {
        match self {
            Chip::Asix(_) => asix::RX_SIZE,
            Chip::Realtek(c) => c.rx_size(),
        }
    }

    fn wrap(&self, frame: &[u8], max_packet: u16) -> Vec<u8> {
        match self {
            Chip::Asix(_) => asix::wrap_frame(frame, max_packet),
            Chip::Realtek(_) => realtek::wrap_frame(frame, max_packet),
        }
    }

    fn frames(&self, b: &[u8]) -> Vec<Range<usize>> {
        match self {
            Chip::Asix(_) => asix::frames(b),
            Chip::Realtek(_) => realtek::frames(b),
        }
    }
}

struct Net {
    iface: &'static UsbInterface,
    chip: Chip,
    ep_in: u8,
    ep_out: u8,
    max_out: u16,
    net: AtomicI32,
    out: Mutex<()>,
    dead: AtomicBool,
}

static DEVICES: IrqLock<Vec<(u32, usize)>> = IrqLock::new(Vec::new());

impl Net {
    fn transfer(&self, ep: u8, data: &mut [u8], ms: u32) -> Status {
        // SAFETY: the interface of a present device; `data` holds `len`
        // bytes.
        unsafe { (self.iface.transfer)(self.iface.ctx, ep, data.as_mut_ptr(), data.len() as u32, ms) }
    }

    fn clear_halt(&self, ep: u8) {
        // SAFETY: the interface of a present device.
        unsafe { (self.iface.clear_halt)(self.iface.ctx, ep) };
    }

    fn send(&self, frame: &[u8]) -> Status {
        if self.dead.load(Ordering::Acquire) {
            return E_GONE;
        }
        if frame.is_empty() || frame.len() > 1514 {
            return E_INVAL;
        }
        let mut buf = self.chip.wrap(frame, self.max_out);
        let _one = self.out.lock();
        let r = self.transfer(self.ep_out, &mut buf, 1000);
        if r == E_STALL {
            self.clear_halt(self.ep_out);
        }
        r.min(OK)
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
    let mut buf = alloc::vec![0u8; n.chip.rx_size()];
    let mut errors = 0u32;
    while !n.dead.load(Ordering::Acquire) {
        match n.transfer(n.ep_in, &mut buf, 1000) {
            E_GONE => break,
            E_TIMEOUT => {}
            E_STALL => n.clear_halt(n.ep_in),
            r if r < 0 => {
                errors += 1;
                if errors > 100 {
                    justdrv::warn!("{}: the bulk endpoint keeps failing ({}): stopped", n.chip.name(), justdrv::status_name(r));
                    break;
                }
                justdrv::sleep_ms(10);
            }
            r => {
                errors = 0;
                let b = &buf[..r as usize];
                let net = n.net.load(Ordering::Acquire);
                for f in n.chip.frames(b) {
                    justdrv::net_receive(net as u32, &b[f]);
                }
            }
        }
    }
}

unsafe extern "C" fn watcher(ctx: *mut c_void) {
    // SAFETY: the leaked Net.
    let n = unsafe { &*(ctx as *const Net) };
    let id = n.net.load(Ordering::Acquire);
    justdrv::net_link(id as u32, false);
    let mut last = None;
    while !n.dead.load(Ordering::Acquire) {
        match n.chip.link() {
            Ok(now) if now != last => match now {
                Some(l) => {
                    // Tried again at the next turn if it fails.
                    if n.chip.link_up(l).is_ok() {
                        justdrv::info!("net{id}: link {} Mbit/s, {} duplex", l.mbps, if l.full_duplex { "full" } else { "half" });
                        justdrv::net_link(id as u32, true);
                        last = now;
                    }
                }
                None => {
                    justdrv::info!("net{id}: no link");
                    justdrv::net_link(id as u32, false);
                    last = now;
                }
            },
            Err(Error::Bus(E_GONE)) => break,
            _ => {}
        }
        justdrv::sleep_ms(1000);
    }
}

/// Says what went wrong, once per device.
fn failed(what: &str, e: Error) -> Status {
    match e {
        Error::Bus(s) => {
            justdrv::warn!("{what}: {}", justdrv::status_name(s));
            s
        }
        Error::Timeout(on) => {
            justdrv::warn!("{what}: no answer from {on}");
            E_TIMEOUT
        }
        Error::Unsupported(why) => {
            justdrv::warn!("{what}: {why} not supported");
            E_UNSUPPORTED
        }
    }
}

fn is_asix(vendor: u16, product: u16) -> bool {
    matches!(vendor, 0x0B95 | 0x04B4 | 0x0711 | 0x07C9 | 0x0DF6)
        || matches!((vendor, product), (0x04E8, 0xA100) | (0x050D, 0x0128) | (0x0930, 0x0A13) | (0x17EF, 0x304B) | (0x2001, 0x4A00))
}

fn probe(dev: &DeviceInfo) -> Status {
    // Some of these devices have other interfaces, or a firmware that
    // follows the communications class: usbnet's.
    if dev.interface == 0 || dev.class != 0xFF {
        return E_NODEV;
    }
    // SAFETY: the host controller driver keeps the interface alive while
    // the device exists.
    let iface: &'static UsbInterface = unsafe { &*(dev.interface as *const UsbInterface) };
    // SAFETY: as above.
    let config = unsafe { iface.config() };
    let bulk = |is_in: bool| endpoints(config, iface.number, 0).find(|e| e.kind() == EP_BULK && e.is_in() == is_in);
    let (Some(i), Some(o)) = (bulk(true), bulk(false)) else { return E_NODEV };
    let (ep_in, ep_out, max_out) = (i.address, o.address, o.packet_size());

    let chip = if is_asix(dev.vendor, dev.device) {
        Chip::Asix(asix::Asix { bus: Control(iface) })
    } else {
        let speed = match iface.speed {
            SPEED_FULL => Speed::Full,
            SPEED_HIGH => Speed::High,
            _ => Speed::Super,
        };
        match realtek::Realtek::new(Control(iface), speed) {
            Ok(c) => Chip::Realtek(c),
            Err(e) => return failed("USB Ethernet", e),
        }
    };
    let mac = match chip.mac() {
        // Neither empty, nor a group's.
        Ok(m) if m != [0; 6] && m[0] & 1 == 0 => m,
        Ok(_) => {
            justdrv::warn!("{}: no MAC address from the device: a made-up one", chip.name());
            [0x02, 0x55, 0x4C, (dev.id >> 16) as u8, (dev.id >> 8) as u8, dev.id as u8]
        }
        Err(e) => return failed(chip.name(), e),
    };
    if let Err(e) = chip.start(&mac) {
        return failed(chip.name(), e);
    }

    let net = Net { iface, chip, ep_in, ep_out, max_out, net: AtomicI32::new(-1), out: Mutex::new(()), dead: AtomicBool::new(false) };
    let n: &'static Net = Box::leak(Box::new(net));
    let ctx = n as *const Net as *mut c_void;
    let desc: &'static NetDesc = Box::leak(Box::new(NetDesc { ctx, mac, _pad: [0; 2], mtu: 1500, send: net_send }));
    let id = justdrv::net_register(dev.id, desc);
    if id < 0 {
        return id;
    }
    n.net.store(id, Ordering::Release);
    DEVICES.lock().push((dev.id, ctx as usize));
    justdrv::spawn("usblan-rx", reader, ctx);
    justdrv::spawn("usblan-link", watcher, ctx);
    justdrv::info!(
        "net{id}: {}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        n.chip.name(),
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
    let ctx = {
        let mut d = DEVICES.lock();
        let Some(i) = d.iter().position(|x| x.0 == device) else { return };
        d.remove(i).1
    };
    // SAFETY: a leaked Net, never freed.
    let n = unsafe { &*(ctx as *const Net) };
    n.dead.store(true, Ordering::Release);
    // Fails if the device is gone.
    let _ = n.chip.stop();
}
