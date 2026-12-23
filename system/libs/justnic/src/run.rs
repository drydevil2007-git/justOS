use alloc::boxed::Box;
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use justdrv::{DeviceInfo, Dma, IrqLock, Mutex, NetDesc, Status, E_BUSY, E_INVAL, OK};
use crate::Link;

/// The longest frame, without its CRC.
pub const MAX_FRAME: usize = 1514;
/// Room for one frame in [`Buffers`].
pub const BUFFER: usize = 2048;

/// A chip. `Rings` is what changes while it runs: sending and the
/// interrupt have it in turn, starting and stopping take it away from
/// both.
pub trait Chip: Send + Sync + 'static {
    type Rings: Send;

    fn name(&self) -> &str;

    /// Whether message interrupts work; if not, the legacy line is used.
    fn msi(&self) -> bool {
        true
    }

    /// Resets the chip and sets it up, its interrupts still masked. Also
    /// called after sleep, and when it hung.
    fn start(&self, rings: &mut Self::Rings, mac: &[u8; 6]) -> Status;

    /// Masks the interrupts and stops all DMA.
    fn stop(&self, rings: &mut Self::Rings);

    fn unmask(&self);

    /// Queues a frame of 14 to [`MAX_FRAME`] bytes; `E_BUSY` when the ring
    /// is full.
    fn send(&self, rings: &mut Self::Rings, frame: &[u8]) -> Status;

    /// Called on each interrupt, and by the poller: acknowledges the
    /// causes, hands every received frame (no CRC) to `rx` and takes back
    /// the sent ones. False if the chip must be started again.
    fn service(&self, rings: &mut Self::Rings, rx: &mut dyn FnMut(&[u8])) -> bool;

    /// The place of the oldest frame still to be sent, if any: the same
    /// for 5 seconds with a link means a hang.
    fn oldest(&self, rings: &Self::Rings) -> Option<usize>;

    fn link(&self) -> Option<Link>;

    /// The MAC follows what the PHY agreed on; also called once after
    /// each start, with the link of that moment.
    fn set_link(&self, link: Option<Link>);
}

/// Frame buffers the chip reads and writes, [`BUFFER`] bytes each.
pub struct Buffers(Dma);

impl Buffers {
    pub fn new(count: usize) -> Option<Buffers> {
        Dma::new(count * BUFFER).map(Buffers)
    }

    pub fn phys(&self, i: usize) -> u64 {
        self.0.phys() + (i * BUFFER) as u64
    }

    pub fn get(&self, i: usize, len: usize) -> &[u8] {
        &self.0.as_slice()[i * BUFFER..][..len.min(BUFFER)]
    }

    /// Copies a frame into buffer `i`, padded to the 60 bytes an Ethernet
    /// frame has at least. Returns its length.
    pub fn put(&self, i: usize, frame: &[u8]) -> usize {
        let b = &mut self.0.as_mut_slice()[i * BUFFER..][..BUFFER];
        b[..frame.len()].copy_from_slice(frame);
        if frame.len() < 60 {
            b[frame.len()..60].fill(0);
        }
        frame.len().max(60)
    }
}

struct Nic<C: Chip> {
    chip: C,
    device: u32,
    mac: [u8; 6],
    net: AtomicI32,
    /// None while the chip is being started or stopped.
    rings: IrqLock<Option<C::Rings>>,
    /// Starting, stopping and the link, one at a time; holds the rings of
    /// a stopped chip.
    control: Mutex<Control<C>>,
    broken: AtomicBool,
    up: AtomicBool,
    has_irq: AtomicBool,
}

struct Control<C: Chip> {
    stopped: Option<C::Rings>,
    link: Option<Link>,
    asleep: bool,
}

impl<C: Chip> Nic<C> {
    fn service(&self) {
        let net = self.net.load(Ordering::Acquire);
        let mut rings = self.rings.lock();
        let Some(r) = rings.as_mut() else { return };
        let ok = self.chip.service(r, &mut |frame| {
            if net >= 0 && (14..=MAX_FRAME).contains(&frame.len()) {
                justdrv::net_receive(net as u32, frame);
            }
        });
        if !ok {
            self.broken.store(true, Ordering::Release);
        }
    }

    fn send(&self, frame: &[u8]) -> Status {
        if !(14..=MAX_FRAME).contains(&frame.len()) {
            return E_INVAL;
        }
        if !self.up.load(Ordering::Acquire) {
            return E_BUSY;
        }
        match self.rings.lock().as_mut() {
            Some(r) => self.chip.send(r, frame),
            None => E_BUSY,
        }
    }

    fn stop(&self, c: &mut Control<C>) {
        // Whoever has the rings finishes first.
        let r = self.rings.lock().take();
        if let Some(mut r) = r {
            self.chip.stop(&mut r);
            c.stopped = Some(r);
        }
    }

    fn start(&self, c: &mut Control<C>) -> Status {
        let Some(r) = c.stopped.as_mut() else { return OK };
        let st = self.chip.start(r, &self.mac);
        if st != OK {
            return st;
        }
        self.broken.store(false, Ordering::Release);
        self.follow(c, self.chip.link());
        *self.rings.lock() = c.stopped.take();
        self.chip.unmask();
        OK
    }

    /// The MAC and the kernel learn about the link.
    fn follow(&self, c: &mut Control<C>, now: Option<Link>) {
        self.chip.set_link(now);
        self.up.store(now.is_some(), Ordering::Release);
        let net = self.net.load(Ordering::Acquire);
        if net < 0 {
            return;
        }
        if now != c.link {
            match now {
                Some(l) => justdrv::info!("net{net}: link {} Mbit/s, {} duplex", l.mbps, if l.full_duplex { "full" } else { "half" }),
                None => justdrv::info!("net{net}: no link"),
            }
        }
        justdrv::net_link(net as u32, now.is_some());
        c.link = now;
    }

    fn watch(&self) {
        let mut waiting = (None, 0);
        loop {
            {
                let mut c = self.control.lock();
                if !c.asleep {
                    let oldest = self.rings.lock().as_ref().and_then(|r| self.chip.oldest(r));
                    waiting = match oldest {
                        Some(_) if oldest == waiting.0 && c.link.is_some() => (oldest, waiting.1 + 1),
                        _ => (oldest, 0),
                    };
                    if self.broken.load(Ordering::Acquire) || waiting.1 >= 5 || c.stopped.is_some() {
                        justdrv::warn!("{}: the card hangs: started again", self.chip.name());
                        self.stop(&mut c);
                        self.start(&mut c);
                        waiting = (None, 0);
                    } else {
                        let now = self.chip.link();
                        if now != c.link {
                            self.follow(&mut c, now);
                        }
                    }
                }
            }
            justdrv::sleep_ms(1000);
        }
    }
}

unsafe extern "C" fn send<C: Chip>(ctx: *mut c_void, frame: *const u8, len: usize) -> Status {
    // SAFETY: ctx is the leaked Nic; the kernel passes a valid frame.
    let nic = unsafe { &*(ctx as *const Nic<C>) };
    // SAFETY: as above.
    nic.send(unsafe { core::slice::from_raw_parts(frame, len) })
}

unsafe extern "C" fn irq<C: Chip>(ctx: *mut c_void) {
    // SAFETY: the leaked Nic.
    unsafe { &*(ctx as *const Nic<C>) }.service();
}

/// Interrupt routing can be wrong on some boards: a slow poll as a safety
/// net, a quick one without an interrupt.
unsafe extern "C" fn poller<C: Chip>(ctx: *mut c_void) {
    // SAFETY: the leaked Nic.
    let nic = unsafe { &*(ctx as *const Nic<C>) };
    loop {
        nic.service();
        justdrv::sleep_ms(if nic.has_irq.load(Ordering::Relaxed) { 50 } else { 5 });
    }
}

unsafe extern "C" fn watcher<C: Chip>(ctx: *mut c_void) {
    // SAFETY: the leaked Nic.
    unsafe { &*(ctx as *const Nic<C>) }.watch();
}

unsafe extern "C" fn suspend<C: Chip>(ctx: *mut c_void) -> Status {
    // SAFETY: the leaked Nic.
    let nic = unsafe { &*(ctx as *const Nic<C>) };
    let mut c = nic.control.lock();
    c.asleep = true;
    nic.stop(&mut c);
    OK
}

unsafe extern "C" fn resume<C: Chip>(ctx: *mut c_void) -> Status {
    // SAFETY: the leaked Nic.
    let nic = unsafe { &*(ctx as *const Nic<C>) };
    let mut c = nic.control.lock();
    justdrv::Pci(nic.device).enable(false, true, true);
    c.asleep = false;
    nic.start(&mut c)
}

/// Starts `chip` and gives the kernel its interface. Returns what `probe`
/// has to.
pub fn register<C: Chip>(dev: &DeviceInfo, chip: C, rings: C::Rings, mac: [u8; 6]) -> Status {
    let mac = if mac == [0; 6] || mac[0] & 1 != 0 {
        justdrv::warn!("{}: no MAC address from the card: a made-up one", chip.name());
        [0x02, 0x4A, 0x4E, (dev.location >> 8) as u8, dev.location as u8, dev.id as u8]
    } else {
        mac
    };
    let nic: &'static Nic<C> = Box::leak(Box::new(Nic {
        chip,
        device: dev.id,
        mac,
        net: AtomicI32::new(-1),
        rings: IrqLock::new(None),
        control: Mutex::new(Control { stopped: Some(rings), link: None, asleep: false }),
        broken: AtomicBool::new(false),
        up: AtomicBool::new(false),
        has_irq: AtomicBool::new(false),
    }));
    let ctx = nic as *const Nic<C> as *mut c_void;
    {
        let mut c = nic.control.lock();
        let desc: &'static NetDesc = Box::leak(Box::new(NetDesc { ctx, mac, _pad: [0; 2], mtu: 1500, send: send::<C> }));
        let net = justdrv::net_register(dev.id, desc);
        if net < 0 {
            return net;
        }
        nic.net.store(net, Ordering::Release);
        justdrv::net_link(net as u32, false);
        let has_irq = if nic.chip.msi() {
            justdrv::irq_attach_any(dev, irq::<C>, ctx)
        } else {
            dev.irq != justdrv::IRQ_NONE && justdrv::irq_attach(dev.id, dev.irq, irq::<C>, ctx) == OK
        };
        nic.has_irq.store(has_irq, Ordering::Relaxed);
        let st = nic.start(&mut c);
        if st != OK {
            // The watcher tries again each second.
            justdrv::warn!("{}: does not start ({})", nic.chip.name(), justdrv::status_name(st));
        }
        justdrv::info!(
            "net{net}: {}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, {}",
            nic.chip.name(),
            mac[0],
            mac[1],
            mac[2],
            mac[3],
            mac[4],
            mac[5],
            if nic.has_irq.load(Ordering::Relaxed) { "interrupts" } else { "polling" }
        );
    }
    justdrv::spawn("nic-poll", poller::<C>, ctx);
    justdrv::spawn("nic-link", watcher::<C>, ctx);
    justdrv::power_hooks(dev.id, ctx, Some(suspend::<C>), resume::<C>);
    OK
}
