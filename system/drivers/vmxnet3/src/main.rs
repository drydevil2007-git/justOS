//! VMware VMXNET3 Ethernet driver.
//!
//! One transmit and one receive queue, whole frames in 2 KiB buffers (no
//! checksum or segmentation help from the card), one interrupt, with a
//! polling thread as a fallback. The card reads its whole setup from a
//! shared area in memory when it is activated.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{fence, AtomicBool, AtomicI32, Ordering};
use justdrv::{DeviceInfo, Dma, IrqLock, Mmio, NetDesc, Status, E_INVAL, E_IO, E_NODEV, E_NOMEM, OK, RES_MEMORY};

justdrv::driver! {
    name: "vmxnet3",
    version: "1.0.0",
    probe: probe,
}

// First register window: interrupt mask and the producer indices.
const IMR: usize = 0x000;
const TXPROD: usize = 0x600;
const RXPROD: usize = 0x800;
// Second: versions, commands, address.
const VRRS: usize = 0x00;
const UVRS: usize = 0x08;
const DSAL: usize = 0x10;
const DSAH: usize = 0x18;
const CMD: usize = 0x20;
const MACL: usize = 0x28;
const MACH: usize = 0x30;
const ICR: usize = 0x38;
const ECR: usize = 0x40;

const CMD_ACTIVATE: u32 = 0xCAFE_0000;
const CMD_QUIESCE: u32 = 0xCAFE_0001;
const CMD_RESET: u32 = 0xCAFE_0002;
const CMD_UPDATE_RX_MODE: u32 = 0xCAFE_0003;
const CMD_GET_LINK: u32 = 0xF00D_0002;
const CMD_GET_MAC_LO: u32 = 0xF00D_0003;
const CMD_GET_MAC_HI: u32 = 0xF00D_0004;

/// Events: the receive or the transmit queue stopped on an error.
const EVENT_QUEUE_ERROR: u32 = 1 << 0 | 1 << 1;

// The shared area, and the two queues' descriptions after it.
const MAGIC: u32 = 0xBABE_FEE1;
const SHARED_BYTES: usize = 720;
const SHARED_ECR: usize = 696;
const QUEUES_AT: usize = 1024;
const QUEUE_BYTES: usize = 256;
/// 64 bits, a kernel that is not one VMware knows (it wants a name: Linux).
const GUEST: u32 = 2 | 1 << 2;
const RX_UNICAST: u32 = 1;
const RX_BROADCAST: u32 = 4;
/// What the kernel's IPv6 and mDNS need.
const RX_ALL_MULTICAST: u32 = 8;

// Multiples of 32, as the card wants.
const RX_COUNT: usize = 256;
const TX_COUNT: usize = 64;
const BUF: usize = 2048;

struct Rings {
    shared: Dma,
    rx: Dma,
    rx_done: Dma,
    rx_bufs: Dma,
    rx_next: usize,
    rx_gen: u32,
    tx: Dma,
    tx_done: Dma,
    tx_bufs: Dma,
    tx_next: usize,
    tx_gen: u32,
    tx_done_next: usize,
    tx_done_gen: u32,
    tx_busy: usize,
}

struct Nic {
    /// Producer and mask registers.
    fast: Mmio,
    regs: Mmio,
    rings: IrqLock<Rings>,
    mac: [u8; 6],
    iface: AtomicI32,
    has_irq: AtomicBool,
    /// Asleep: the card is stopped and the poller leaves it alone.
    paused: AtomicBool,
}

impl Rings {
    /// Gives receive buffer `i` to the card, in generation `gen`.
    fn offer(&self, i: usize, gen: u32) {
        self.rx.write::<u64>(i * 16, self.rx_bufs.phys() + (i * BUF) as u64);
        self.rx.write::<u32>(i * 16 + 12, 0);
        fence(Ordering::SeqCst);
        self.rx.write::<u32>(i * 16 + 8, BUF as u32 | gen << 31);
    }

    /// Hands every received frame to the kernel.
    fn receive(&mut self, fast: &Mmio, iface: i32) {
        loop {
            let at = self.rx_next * 16;
            let last = self.rx_done.read::<u32>(at + 12);
            if last >> 31 != self.rx_gen {
                break;
            }
            fence(Ordering::SeqCst);
            let first = self.rx_done.read::<u32>(at);
            let middle = self.rx_done.read::<u32>(at + 8);
            // Every frame fits in one buffer, so the buffers come back in
            // order and the two rings move together.
            let i = first as usize & 0xFFF;
            let len = middle as usize & 0x3FFF;
            let whole = first >> 14 & 3 == 3;
            if whole && middle & 1 << 14 == 0 && iface >= 0 && i < RX_COUNT && len > 0 && len <= BUF {
                justdrv::net_receive(iface as u32, &self.rx_bufs.as_slice()[i * BUF..i * BUF + len]);
            }
            self.offer(self.rx_next, self.rx_gen ^ 1);
            self.rx_next += 1;
            if self.rx_next == RX_COUNT {
                self.rx_next = 0;
                self.rx_gen ^= 1;
            }
            fast.write32(RXPROD, ((self.rx_next + RX_COUNT - 1) % RX_COUNT) as u32);
        }
    }

    /// Takes back the buffers of frames that left.
    fn reclaim(&mut self) {
        while self.tx_busy > 0 && self.tx_done.read::<u32>(self.tx_done_next * 16 + 12) >> 31 == self.tx_done_gen {
            self.tx_busy -= 1;
            self.tx_done_next += 1;
            if self.tx_done_next == TX_COUNT {
                self.tx_done_next = 0;
                self.tx_done_gen ^= 1;
            }
        }
    }

    fn send(&mut self, fast: &Mmio, frame: &[u8]) -> Status {
        if frame.len() > BUF || frame.is_empty() {
            return E_INVAL;
        }
        if !justdrv::wait_until(100, || {
            self.reclaim();
            self.tx_busy < TX_COUNT - 1
        }) {
            return E_IO;
        }
        let i = self.tx_next;
        self.tx_bufs.as_mut_slice()[i * BUF..i * BUF + frame.len()].copy_from_slice(frame);
        self.tx.write::<u64>(i * 16, self.tx_bufs.phys() + (i * BUF) as u64);
        // End of the frame, with a completion.
        self.tx.write::<u32>(i * 16 + 12, 1 << 12 | 1 << 13);
        fence(Ordering::SeqCst);
        self.tx.write::<u32>(i * 16 + 8, frame.len() as u32 | self.tx_gen << 14);
        self.tx_busy += 1;
        self.tx_next += 1;
        if self.tx_next == TX_COUNT {
            self.tx_next = 0;
            self.tx_gen ^= 1;
        }
        fence(Ordering::SeqCst);
        fast.write32(TXPROD, self.tx_next as u32);
        OK
    }

    /// Empty rings and the shared area that describes them.
    fn clear(&mut self) {
        for d in [&mut self.shared, &mut self.rx, &mut self.rx_done, &mut self.tx, &mut self.tx_done] {
            d.as_mut_slice().fill(0);
        }
        (self.rx_next, self.rx_gen) = (0, 1);
        (self.tx_next, self.tx_gen) = (0, 1);
        (self.tx_done_next, self.tx_done_gen, self.tx_busy) = (0, 1, 0);
        for i in 0..RX_COUNT {
            // The card may never own every descriptor: the last one waits.
            self.offer(i, if i < RX_COUNT - 1 { 1 } else { 0 });
        }

        let s = &self.shared;
        let base = s.phys();
        s.write::<u32>(0, MAGIC);
        s.write::<u32>(8, 0x0001_0000); // the driver's version
        s.write::<u32>(12, GUEST);
        s.write::<u32>(16, 1); // revisions of the card and of its
        s.write::<u32>(20, 1); // pass-through this driver speaks
        s.write::<u64>(32, base); // the driver's own data: unused
        s.write::<u64>(40, base + QUEUES_AT as u64);
        s.write::<u32>(48, SHARED_BYTES as u32);
        s.write::<u32>(52, 2 * QUEUE_BYTES as u32);
        s.write::<u32>(56, 1500);
        s.write::<u16>(60, 1); // buffers per received frame
        s.write::<u8>(62, 1); // queues
        s.write::<u8>(63, 1);
        s.write::<u8>(80, 1); // interrupts mask themselves
        s.write::<u8>(81, 1); // one, for queues and events
        s.write::<u32>(120, RX_UNICAST | RX_BROADCAST | RX_ALL_MULTICAST);

        let t = QUEUES_AT;
        s.write::<u64>(t + 16, self.tx.phys());
        s.write::<u64>(t + 32, self.tx_done.phys());
        s.write::<u64>(t + 40, base);
        s.write::<u32>(t + 56, TX_COUNT as u32);
        s.write::<u32>(t + 64, TX_COUNT as u32);
        s.write::<u32>(t + 68, SHARED_BYTES as u32);

        let r = QUEUES_AT + QUEUE_BYTES;
        s.write::<u64>(r + 16, self.rx.phys());
        s.write::<u64>(r + 32, self.rx_done.phys());
        s.write::<u64>(r + 40, base);
        s.write::<u32>(r + 56, RX_COUNT as u32);
        s.write::<u32>(r + 64, RX_COUNT as u32);
        s.write::<u32>(r + 68, SHARED_BYTES as u32);
    }
}

impl Nic {
    fn ask(&self, cmd: u32) -> u32 {
        self.regs.write32(CMD, cmd);
        self.regs.read32(CMD)
    }

    /// A reset, then everything from the start. False if the card refuses.
    fn start(&self, rings: &mut Rings) -> bool {
        self.ask(CMD_RESET);
        rings.clear();
        let m = self.mac;
        self.regs.write32(MACL, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        self.regs.write32(MACH, m[4] as u32 | (m[5] as u32) << 8);
        let phys = rings.shared.phys();
        self.regs.write32(DSAL, phys as u32);
        self.regs.write32(DSAH, (phys >> 32) as u32);
        fence(Ordering::SeqCst);
        if self.ask(CMD_ACTIVATE) != 0 {
            return false;
        }
        self.fast.write32(RXPROD, RX_COUNT as u32 - 1);
        self.regs.write32(CMD, CMD_UPDATE_RX_MODE);
        true
    }

    fn unmask(&self) {
        if self.has_irq.load(Ordering::Relaxed) {
            self.fast.write32(IMR, 0);
        }
    }

    fn work(&self, rings: &mut Rings) {
        rings.receive(&self.fast, self.iface.load(Ordering::Relaxed));
        let events = rings.shared.read::<u32>(SHARED_ECR);
        if events != 0 {
            self.regs.write32(ECR, events);
            if events & EVENT_QUEUE_ERROR != 0 {
                justdrv::warn!("a queue stopped, the card restarts");
                if !self.start(rings) {
                    self.paused.store(true, Ordering::Release);
                }
            }
        }
    }
}

unsafe extern "C" fn send(ctx: *mut c_void, frame: *const u8, len: usize) -> Status {
    // SAFETY: ctx is the leaked Nic; the kernel passes a valid frame.
    let nic = unsafe { &*(ctx as *const Nic) };
    if nic.paused.load(Ordering::Acquire) {
        return E_IO;
    }
    nic.rings.lock().send(&nic.fast, unsafe { core::slice::from_raw_parts(frame, len) })
}

unsafe extern "C" fn irq(ctx: *mut c_void) {
    // SAFETY: the leaked Nic.
    let nic = unsafe { &*(ctx as *const Nic) };
    let mut rings = nic.rings.lock();
    // With a legacy line, reading this tells whose interrupt it is and
    // clears it; with MSI it reads 0.
    nic.regs.read32(ICR);
    if !nic.paused.load(Ordering::Acquire) {
        nic.work(&mut rings);
        nic.unmask();
    }
}

unsafe extern "C" fn poller(ctx: *mut c_void) {
    // SAFETY: the leaked Nic.
    let nic = unsafe { &*(ctx as *const Nic) };
    loop {
        if !nic.paused.load(Ordering::Acquire) {
            nic.work(&mut nic.rings.lock());
        }
        justdrv::sleep_ms(if nic.has_irq.load(Ordering::Relaxed) { 50 } else { 5 });
    }
}

/// Before sleep: interrupts off, the queues stopped.
unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: the leaked Nic.
    let nic = unsafe { &*(ctx as *const Nic) };
    nic.paused.store(true, Ordering::Release);
    let _rings = nic.rings.lock();
    nic.fast.write32(IMR, 1);
    nic.ask(CMD_QUIESCE);
    OK
}

unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: the leaked Nic.
    let nic = unsafe { &*(ctx as *const Nic) };
    if !nic.start(&mut nic.rings.lock()) {
        return E_IO;
    }
    nic.paused.store(false, Ordering::Release);
    nic.unmask();
    OK
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.vendor != 0x15AD || dev.device != 0x07B0 {
        return E_NODEV;
    }
    let (b0, b1) = (dev.resources[0], dev.resources[1]);
    if b0.kind != RES_MEMORY || b0.base == 0 || b1.kind != RES_MEMORY || b1.base == 0 {
        return E_IO;
    }
    justdrv::Pci(dev.id).enable(false, true, true);
    let (Some(fast), Some(regs)) = (Mmio::map(b0.base, 0x1000), Mmio::map(b1.base, 0x1000)) else { return E_NOMEM };
    // The first revision of both interfaces, which every version offers.
    if regs.read32(VRRS) & 1 == 0 || regs.read32(UVRS) & 1 == 0 {
        justdrv::warn!("a revision of the card this driver does not know");
        return E_NODEV;
    }
    regs.write32(VRRS, 1);
    regs.write32(UVRS, 1);
    regs.write32(CMD, CMD_GET_MAC_LO);
    let lo = regs.read32(CMD).to_le_bytes();
    regs.write32(CMD, CMD_GET_MAC_HI);
    let hi = regs.read32(CMD).to_le_bytes();
    let mac = [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1]];

    let (Some(shared), Some(rx), Some(rx_done), Some(rx_bufs), Some(tx), Some(tx_done), Some(tx_bufs)) = (
        Dma::new(4096),
        Dma::new(RX_COUNT * 16),
        Dma::new(RX_COUNT * 16),
        Dma::new(RX_COUNT * BUF),
        Dma::new(TX_COUNT * 16),
        Dma::new(TX_COUNT * 16),
        Dma::new(TX_COUNT * BUF),
    ) else {
        return E_NOMEM;
    };
    let rings = Rings {
        shared,
        rx,
        rx_done,
        rx_bufs,
        rx_next: 0,
        rx_gen: 1,
        tx,
        tx_done,
        tx_bufs,
        tx_next: 0,
        tx_gen: 1,
        tx_done_next: 0,
        tx_done_gen: 1,
        tx_busy: 0,
    };
    let nic: &'static Nic = Box::leak(Box::new(Nic {
        fast,
        regs,
        rings: IrqLock::new(rings),
        mac,
        iface: AtomicI32::new(-1),
        has_irq: AtomicBool::new(false),
        paused: AtomicBool::new(true),
    }));
    let ctx = nic as *const Nic as *mut c_void;
    // Before the card starts: it looks then at how it may interrupt.
    if justdrv::irq_attach_any(dev, irq, ctx) {
        nic.has_irq.store(true, Ordering::Relaxed);
    }
    if !nic.start(&mut nic.rings.lock()) {
        justdrv::warn!("the card does not take its setup");
        return E_IO;
    }
    let desc: &'static NetDesc = Box::leak(Box::new(NetDesc { ctx, mac, _pad: [0; 2], mtu: 1500, send }));
    let iface = justdrv::net_register(dev.id, desc);
    if iface < 0 {
        nic.ask(CMD_QUIESCE);
        return iface;
    }
    nic.iface.store(iface, Ordering::Relaxed);
    nic.paused.store(false, Ordering::Release);
    nic.unmask();
    justdrv::spawn("vmxnet3-rx", poller, ctx);
    justdrv::power_hooks(dev.id, ctx, Some(suspend), resume);
    let link = nic.ask(CMD_GET_LINK);
    justdrv::info!(
        "link {} at {} Mb/s, {}",
        if link & 1 != 0 { "up" } else { "down" },
        link >> 16,
        if nic.has_irq.load(Ordering::Relaxed) { "interrupts" } else { "polling" }
    );
    OK
}
