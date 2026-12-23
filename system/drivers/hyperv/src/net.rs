//! Virtual network adapters: RNDIS messages, as over USB, in pages the
//! host reads and in a buffer it fills.

use crate::bus::{child, Channel};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use hyperv_proto::network::{self as nvs, Heard};
use hyperv_proto::{direct, ranges, u32_at, Packet, ASKS, COMPLETION, DIRECT, INBAND, RECEIVE_BUFFER};
use justdrv::{Dma, Mutex, NetDesc, Status, E_BUSY, E_INVAL, E_IO, E_NODEV, E_NOMEM, OK};

const FRAME: usize = 1514;
/// Frames under way to the host, each in half a page.
const SLOTS: usize = 64;
const SLOT: usize = 2048;
/// The packet of a request, beside those of the frames.
const CONTROL: u64 = 1 << 32;
const REQUEST_MS: u64 = 5000;

struct Adapter {
    channel: &'static Channel,
    /// The host's frames.
    buffer: Dma,
    slots: Dma,
    /// Slots the host has not given back.
    busy: AtomicU64,
    control: Dma,
    iface: AtomicI32,
    link: AtomicBool,
    /// Held by whoever reads the channel; the last request's number.
    reader: Mutex<u32>,
}

impl Adapter {
    fn nvs(&self, message: &[u8], answer: u32) -> Result<Vec<u8>, Status> {
        self.channel.send((INBAND, ASKS, CONTROL), &[], message, 1000)?;
        self.channel.await_packet(REQUEST_MS, |p| {
            (p.kind == COMPLETION && u32_at(&p.data, 0) == Some(answer)).then_some(p.data)
        })
    }

    fn rndis(&self, message: &[u8]) -> Result<(), Status> {
        self.control.as_mut_slice()[..message.len()].copy_from_slice(message);
        self.channel.send((DIRECT, ASKS, CONTROL), &direct(self.control.phys(), message.len()), &nvs::rndis(true), 1000)
    }

    /// An RNDIS request; returns what its answer brings.
    fn request(&self, last: &mut u32, make: impl Fn(u32) -> Vec<u8>) -> Result<Vec<u8>, Status> {
        *last += 1;
        let id = *last;
        self.rndis(&make(id))?;
        self.channel.await_packet(REQUEST_MS, |p| {
            let mut found = None;
            self.take(&p, |h| {
                if let Heard::Answer { id: i, status, info } = h {
                    if i == id {
                        found = Some(if status == 0 { Ok(info.to_vec()) } else { Err(E_IO) });
                    }
                }
            });
            found
        })?
    }

    /// Looks into a packet; `answer` gets what is not a frame or the link.
    fn take(&self, p: &Packet, mut answer: impl FnMut(Heard<'_>)) {
        match p.kind {
            // A frame of ours has gone.
            COMPLETION if p.tid < SLOTS as u64 => {
                self.busy.fetch_and(!(1 << p.tid), Ordering::AcqRel);
            }
            RECEIVE_BUFFER => {
                for (at, bytes) in ranges(&p.descriptor) {
                    let Some(b) = self.buffer.as_slice().get(at..).and_then(|b| b.get(..bytes)) else { continue };
                    match nvs::hear(b) {
                        Some(Heard::Frame(f)) => {
                            let iface = self.iface.load(Ordering::Acquire);
                            if iface >= 0 {
                                justdrv::net_receive(iface as u32, f);
                            }
                        }
                        Some(Heard::Link(up)) => self.set_link(up),
                        Some(Heard::Alive(id)) => drop(self.rndis(&nvs::alive(id))),
                        Some(h) => answer(h),
                        None => {}
                    }
                }
                // The part of the buffer is the host's again.
                let _ = self.channel.send((COMPLETION, 0, p.tid), &[], &nvs::message(nvs::RNDIS_DONE, &[1]), 1000);
            }
            _ => {}
        }
    }

    fn set_link(&self, up: bool) {
        self.link.store(up, Ordering::Release);
        let iface = self.iface.load(Ordering::Acquire);
        if iface >= 0 {
            justdrv::net_link(iface as u32, up);
        }
    }

    /// From a closed channel to a running adapter. Returns its address.
    fn begin(&self) -> Result<[u8; 6], Status> {
        let last = &mut *self.reader.lock();
        self.channel.open()?;
        self.busy.store(0, Ordering::Release);
        let version = nvs::VERSIONS.into_iter().find(|&v| {
            // Type, version, a limit, status.
            self.nvs(&nvs::message(nvs::INIT, &[v, v]), nvs::INIT_DONE).is_ok_and(|a| u32_at(&a, 12) == Some(1))
        });
        let Some(version) = version else { return Err(E_NODEV) };
        let tell = |m: &[u8]| self.channel.send((INBAND, 0, CONTROL), &[], m, 1000);
        tell(&nvs::message(nvs::CONFIG, &[FRAME as u32, 0, 0, 0]))?;
        tell(&nvs::message(nvs::NDIS_VERSION, &[6, if version > 0x40000 { 30 } else { 1 }]))?;
        let handle = self.channel.lend(&self.buffer)?;
        let a = self.nvs(&nvs::message(nvs::RECEIVE_BUFFER, &[handle, nvs::SIGNATURE]), nvs::RECEIVE_BUFFER_TAKEN)?;
        if u32_at(&a, 4) != Some(1) {
            return Err(E_IO);
        }
        self.request(last, nvs::initialize)?;
        let mac = self.request(last, |id| nvs::query(id, nvs::PERMANENT_ADDRESS))?;
        let mac = mac.get(..6).and_then(|m| m.try_into().ok()).ok_or(E_IO)?;
        // 0 is connected; without an answer it is taken to be.
        let link = self.request(last, |id| nvs::query(id, nvs::LINK));
        self.set_link(link.ok().and_then(|l| u32_at(&l, 0)) != Some(1));
        self.request(last, |id| nvs::set(id, nvs::FILTER, nvs::FILTER_ON))?;
        Ok(mac)
    }

    /// The host gives its buffer and the slots back.
    fn end(&self) {
        let last = &mut *self.reader.lock();
        let _ = self.request(last, |id| nvs::set(id, nvs::FILTER, 0));
        let _ = self.channel.send((INBAND, 0, CONTROL), &[], &nvs::message(nvs::RECEIVE_BUFFER_BACK, &[nvs::SIGNATURE]), 1000);
        self.channel.close();
    }
}

unsafe extern "C" fn send(ctx: *mut c_void, frame: *const u8, len: usize) -> Status {
    // SAFETY: the adapter leaked in `start`.
    let a = unsafe { &*(ctx as *const Adapter) };
    if len > FRAME {
        return E_INVAL;
    }
    // SAFETY: the kernel passes `len` bytes.
    let frame = unsafe { core::slice::from_raw_parts(frame, len) };
    let slot = loop {
        let busy = a.busy.load(Ordering::Acquire);
        let free = busy.trailing_ones() as usize;
        if free >= SLOTS {
            return E_BUSY;
        }
        if a.busy.compare_exchange(busy, busy | 1 << free, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            break free;
        }
    };
    let header = nvs::header(len);
    let bytes = header.len() + len;
    // SAFETY: the slot is this thread's until the host gives it back, and
    // longer than the largest frame with its header.
    unsafe {
        let to = a.slots.as_ptr().add(slot * SLOT);
        core::ptr::copy_nonoverlapping(header.as_ptr(), to, header.len());
        core::ptr::copy_nonoverlapping(frame.as_ptr(), to.add(header.len()), len);
    }
    let pages = direct(a.slots.phys() + (slot * SLOT) as u64, bytes);
    match a.channel.send((DIRECT, ASKS, slot as u64), &pages, &nvs::rndis(false), 100) {
        Ok(()) => OK,
        Err(e) => {
            a.busy.fetch_and(!(1 << slot), Ordering::AcqRel);
            e
        }
    }
}

unsafe extern "C" fn reader(ctx: *mut c_void) {
    // SAFETY: the adapter leaked in `start`.
    let a = unsafe { &*(ctx as *const Adapter) };
    while !a.channel.is_gone() {
        {
            let _reading = a.reader.lock();
            while let Some(p) = a.channel.receive() {
                a.take(&p, |_| {});
            }
        }
        a.channel.event.wait(100);
    }
    a.set_link(false);
}

unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: the adapter leaked in `start`.
    unsafe { &*(ctx as *const Adapter) }.end();
    OK
}

unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: the adapter leaked in `start`.
    match unsafe { &*(ctx as *const Adapter) }.begin() {
        Ok(_) => OK,
        Err(e) => e,
    }
}

pub fn start(channel: &'static Channel) -> Status {
    let Some(buffer) = Dma::new(2 << 20).or_else(|| Dma::new(512 << 10)) else { return E_NOMEM };
    let (Some(slots), Some(control)) = (Dma::new(SLOTS * SLOT), Dma::new(4096)) else { return E_NOMEM };
    let a: &'static Adapter = Box::leak(Box::new(Adapter {
        channel,
        buffer,
        slots,
        busy: AtomicU64::new(0),
        control,
        iface: AtomicI32::new(-1),
        link: AtomicBool::new(false),
        reader: Mutex::new(0),
    }));
    let mac = match a.begin() {
        Ok(m) => m,
        Err(e) => return e,
    };
    let Some(info) = child("vmbus-net", "Hyper-V network adapter") else { return E_NOMEM };
    let ctx = a as *const Adapter as *mut c_void;
    let desc: &'static NetDesc = Box::leak(Box::new(NetDesc { ctx, mac, _pad: [0; 2], mtu: 1500, send }));
    let iface = justdrv::net_register(info.id, desc);
    if iface < 0 {
        return iface;
    }
    a.iface.store(iface, Ordering::Release);
    let up = a.link.load(Ordering::Acquire);
    justdrv::net_link(iface as u32, up);
    justdrv::power_hooks(info.id, ctx, Some(suspend), resume);
    justdrv::info!("network adapter, link {}", if up { "up" } else { "down" });
    justdrv::spawn("vmbus-net", reader, ctx).min(OK)
}
