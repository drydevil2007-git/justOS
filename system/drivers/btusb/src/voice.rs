//! SCO voice over USB: the isochronous interface 1 of a Bluetooth adapter
//! (Bluetooth core vol 4, part B, 2.1.1).
//!
//! Interface 1 has an isochronous IN and OUT endpoint; its alternate
//! settings differ in packet size, one for each number of voice links and
//! sample size. Alternate 0 (no bandwidth) is chosen while there is no SCO
//! link. As Linux's btusb does, the driver follows the controller's events:
//! Synchronous Connection Complete opens a link, Disconnection Complete
//! ends it, and the setting is picked from the links there are and their
//! air mode: CVSD with 16-bit samples takes setting 2 for one link (4 for
//! two, 5 for three), transparent data (mSBC) setting 1.
//!
//! Each SCO packet (handle, length, data) goes out in pieces of the
//! endpoint's packet size, one piece per service interval; what comes in is
//! put back together by the same header.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use justdrv::usb::*;
use justdrv::{Event, IrqLock, Status, E_GONE, E_IO, HCI_SCO, OK};

const EV_DISCONN_COMPLETE: u8 = 0x05;
const EV_SYNC_CONN_COMPLETE: u8 = 0x2C;
const AIR_CVSD: u8 = 0x02;
/// SCO data a controller has not taken yet, at most (about half a second).
const MAX_QUEUED: usize = 64;

pub struct Voice {
    iface: &'static UsbInterface,
    /// The device's configuration descriptor: the same for every interface
    /// of the device, so it ties this interface to interface 0's `Bt`.
    key: usize,
    adapter: AtomicI32,
    /// The setting in use, and its endpoints (IN, OUT).
    alt: AtomicU8,
    eps: IrqLock<(u8, u8)>,
    /// SCO links: handle and air mode.
    links: IrqLock<Vec<(u16, u8)>>,
    /// What came in, until a whole packet is there.
    rx: IrqLock<Vec<u8>>,
    /// Packets to send, and how much of the first went out.
    tx: IrqLock<(VecDeque<Vec<u8>>, usize)>,
    wake: Event,
    dead: AtomicBool,
    /// The worker has left: the driver's code may go.
    stopped: AtomicBool,
}

static VOICES: IrqLock<Vec<(u32, &'static Voice)>> = IrqLock::new(Vec::new());

/// Interface `iface` is a voice interface: isochronous endpoints in some
/// setting other than 0.
pub fn is_voice(iface: &UsbInterface) -> bool {
    // SAFETY: the interface of a present device.
    let config = unsafe { iface.config() };
    (1..8u8).any(|alt| endpoints(config, iface.number, alt).any(|e| e.kind() == EP_ISOCH))
}

pub fn attach(device: u32, iface: &'static UsbInterface) -> Status {
    let v: &'static Voice = Box::leak(Box::new(Voice {
        iface,
        key: iface.config as usize,
        adapter: AtomicI32::new(-1),
        alt: AtomicU8::new(0),
        eps: IrqLock::new((0, 0)),
        links: IrqLock::new(Vec::new()),
        rx: IrqLock::new(Vec::new()),
        tx: IrqLock::new((VecDeque::new(), 0)),
        wake: Event::new(),
        dead: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
    }));
    VOICES.lock().push((device, v));
    if justdrv::spawn("btusb-sco", worker, v as *const Voice as *mut c_void) < 0 {
        VOICES.lock().retain(|(d, _)| *d != device);
        return E_IO;
    }
    OK
}

pub fn remove(device: u32) -> bool {
    let v = {
        let mut l = VOICES.lock();
        let Some(i) = l.iter().position(|(d, _)| *d == device) else { return false };
        l.remove(i).1
    };
    v.dead.store(true, Ordering::Release);
    v.stop();
    v.wake.signal();
    // The worker runs the driver's code: wait for it before the driver goes.
    let until = justdrv::time_ms() + 3000;
    while !v.stopped.load(Ordering::Acquire) && justdrv::time_ms() < until {
        justdrv::sleep_ms(5);
    }
    true
}

fn voice(key: usize) -> Option<&'static Voice> {
    VOICES.lock().iter().find(|(_, v)| v.key == key).map(|(_, v)| *v)
}

/// An event of the controller with configuration `key`, on its way to the
/// kernel: SCO links come and go.
pub fn event(key: usize, adapter: i32, ev: &[u8]) {
    let Some(v) = voice(key) else { return };
    v.adapter.store(adapter, Ordering::Release);
    let p = ev.get(2..).unwrap_or(&[]);
    match ev.first() {
        Some(&EV_SYNC_CONN_COMPLETE) if p.len() >= 17 && p[0] == 0 => {
            let handle = u16::from_le_bytes([p[1], p[2]]) & 0x0FFF;
            v.links.lock().push((handle, p[16]));
            v.wake.signal();
        }
        Some(&EV_DISCONN_COMPLETE) if p.len() >= 3 && p[0] == 0 => {
            let handle = u16::from_le_bytes([p[1], p[2]]) & 0x0FFF;
            let mut l = v.links.lock();
            let n = l.len();
            l.retain(|(h, _)| *h != handle);
            if l.len() != n {
                v.wake.signal();
            }
        }
        _ => {}
    }
}

/// SCO data from the kernel for the controller with configuration `key`.
pub fn send(key: usize, data: &[u8]) -> Status {
    let Some(v) = voice(key) else { return justdrv::E_UNSUPPORTED };
    if v.dead.load(Ordering::Acquire) {
        return E_GONE;
    }
    let mut tx = v.tx.lock();
    if tx.0.len() >= MAX_QUEUED {
        // The controller is not taking it (no setting yet): the oldest goes.
        tx.0.pop_front();
        tx.1 = 0;
    }
    tx.0.push_back(data.to_vec());
    OK
}

impl Voice {
    /// The setting the links want, as Linux's btusb picks it, if this
    /// interface has it (else the nearest smaller one).
    fn wanted(&self) -> u8 {
        let links = self.links.lock().clone();
        let Some(&(_, air)) = links.first() else { return 0 };
        let n = links.len().min(3);
        let want = if air == AIR_CVSD { [2, 4, 5][n - 1] } else { 1 };
        // SAFETY: the interface of a present device.
        let config = unsafe { self.iface.config() };
        (1..=want).rev().find(|&a| endpoints(config, self.iface.number, a).any(|e| e.kind() == EP_ISOCH)).unwrap_or(0)
    }

    fn stop(&self) {
        let (ep_in, ep_out) = core::mem::take(&mut *self.eps.lock());
        for ep in [ep_in, ep_out] {
            if ep != 0 {
                // SAFETY: the interface stays valid while the device exists;
                // stopping waits for a running callback.
                unsafe { (self.iface.poll_stop)(self.iface.ctx, ep) };
            }
        }
    }

    fn switch(&'static self, alt: u8) {
        self.stop();
        self.rx.lock().clear();
        *self.tx.lock() = (VecDeque::new(), 0);
        // SAFETY: as in `stop`.
        let st = unsafe { (self.iface.set_alternate)(self.iface.ctx, self.iface.number, alt) };
        if st != OK {
            justdrv::warn!("voice: setting {alt} refused ({})", justdrv::status_name(st));
            self.alt.store(0, Ordering::Release);
            return;
        }
        self.alt.store(alt, Ordering::Release);
        if alt == 0 {
            justdrv::info!("voice: off");
            return;
        }
        // SAFETY: as above.
        let config = unsafe { self.iface.config() };
        let eps: Vec<EndpointDescriptor> = endpoints(config, self.iface.number, alt).filter(|e| e.kind() == EP_ISOCH).collect();
        let ep_in = eps.iter().find(|e| e.is_in());
        let ep_out = eps.iter().find(|e| !e.is_in());
        let (Some(ep_in), Some(ep_out)) = (ep_in, ep_out) else { return };
        let ctx = self as *const Voice as *mut c_void;
        // SAFETY: as above; `self` is never freed.
        let a = unsafe { (self.iface.iso_start)(self.iface.ctx, ep_in.address, iso_in, ctx) };
        // SAFETY: as above.
        let b = unsafe { (self.iface.iso_out_start)(self.iface.ctx, ep_out.address, iso_out, ctx) };
        *self.eps.lock() = (if a == OK { ep_in.address } else { 0 }, if b == OK { ep_out.address } else { 0 });
        justdrv::info!("voice: setting {alt}, {} bytes a packet", ep_out.packet_size());
    }

    fn received(&self, data: &[u8]) {
        let mut done: Vec<Vec<u8>> = Vec::new();
        {
            let mut r = self.rx.lock();
            r.extend_from_slice(data);
            while r.len() >= 3 {
                let n = 3 + r[2] as usize;
                if r.len() < n {
                    break;
                }
                done.push(r.drain(..n).collect());
            }
            if r.len() > 1024 {
                r.clear();
            }
        }
        let adapter = self.adapter.load(Ordering::Acquire);
        if adapter >= 0 {
            for p in done {
                justdrv::hci_receive(adapter as u32, HCI_SCO, &p);
            }
        }
    }
}

unsafe extern "C" fn iso_in(ctx: *mut c_void, data: *const u8, len: u32) {
    // SAFETY: the leaked Voice passed to iso_start.
    let v = unsafe { &*(ctx as *const Voice) };
    if len > 0 {
        // SAFETY: the controller passes `len` bytes.
        v.received(unsafe { core::slice::from_raw_parts(data, len as usize) });
    }
}

unsafe extern "C" fn iso_out(ctx: *mut c_void, data: *mut u8, capacity: u32) -> u32 {
    // SAFETY: the leaked Voice passed to iso_out_start.
    let v = unsafe { &*(ctx as *const Voice) };
    let mut tx = v.tx.lock();
    let (q, at) = &mut *tx;
    let Some(p) = q.front() else { return 0 };
    let n = (p.len() - *at).min(capacity as usize);
    // SAFETY: the controller gives room for `capacity` bytes.
    unsafe { core::ptr::copy_nonoverlapping(p[*at..].as_ptr(), data, n) };
    *at += n;
    if *at >= p.len() {
        q.pop_front();
        *at = 0;
    }
    n as u32
}

/// Follows the links: switches settings when they change.
unsafe extern "C" fn worker(ctx: *mut c_void) {
    // SAFETY: the leaked Voice.
    let v: &'static Voice = unsafe { &*(ctx as *const Voice) };
    while !v.dead.load(Ordering::Acquire) {
        let want = v.wanted();
        if want != v.alt.load(Ordering::Acquire) {
            v.switch(want);
        }
        v.wake.wait(1000);
    }
    v.stopped.store(true, Ordering::Release);
}
