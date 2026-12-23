//! The hypervisor's interface, the bus and its channels.

use crate::{disk, input, net};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::ffi::c_void;
use core::sync::atomic::{fence, AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use hyperv_proto::{self as proto, Guid, Offer, Packet, Ring, PAGE};
use justdrv::{DeviceInfo, Dma, Event, IrqLock, Mutex, Status, BUS_PLATFORM, DEVICE_OWNED, E_GONE, E_IO, E_NODEV, E_NOMEM, E_TIMEOUT, OK};

const MSR_OS_ID: u32 = 0x4000_0000;
const MSR_HYPERCALL: u32 = 0x4000_0001;
const MSR_PROCESSOR: u32 = 0x4000_0002;
const MSR_CONTROL: u32 = 0x4000_0080;
const MSR_EVENTS: u32 = 0x4000_0082;
const MSR_MESSAGES: u32 = 0x4000_0083;
const MSR_END_OF_MESSAGE: u32 = 0x4000_0084;
const MSR_SINT0: u32 = 0x4000_0090;
/// VMBus always talks to this one of the 16 synthetic interrupts.
const SINT: usize = 2;
const SINT_MASKED: u64 = 1 << 16;

/// An open source system, not one of those with a number of their own.
const OS_ID: u64 = 1 << 63 | 0x4A << 48 | 1;

const POST_MESSAGE: u64 = 0x5C;
/// With its input in a register.
const SIGNAL_EVENT: u64 = 0x5D | 1 << 16;
const INVALID_CONNECTION: u16 = 0x12;

/// Pages of a channel's ring, in each direction.
const RING: usize = 16;
const CHANNELS: usize = 2048;
const ANSWER_MS: u64 = 5000;

// The hypervisor lays its own code over this page.
global_asm!(
    ".section .text.hypercall, \"ax\"",
    ".p2align 12",
    "hyperv_hypercall_page:",
    ".skip 4096, 0xCC",
    ".text",
);

extern "C" {
    static hyperv_hypercall_page: u8;
}

/// # Safety
/// The register has to exist: the kernel looked at CPUID.
unsafe fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: the caller's.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    (hi as u64) << 32 | lo as u64
}

/// # Safety
/// As `rdmsr`; the pages given have to stay.
unsafe fn wrmsr(msr: u32, v: u64) {
    // SAFETY: the caller's.
    unsafe { asm!("wrmsr", in("ecx") msr, in("eax") v as u32, in("edx") (v >> 32) as u32, options(nostack)) };
}

/// Asks the hypervisor; 0 is success.
fn hypercall(control: u64, input: u64) -> u16 {
    let result: u64;
    // SAFETY: `setup` put the hypervisor's code there; it returns like a
    // function, and changes what a function may.
    unsafe {
        asm!(
            "call {page}",
            page = in(reg) &raw const hyperv_hypercall_page,
            inout("rcx") control => _,
            inout("rdx") input => _,
            inout("r8") 0u64 => _,
            out("rax") result,
            out("r9") _,
            out("r10") _,
            out("r11") _,
        );
    }
    result as u16
}

type Message = [u8; 240];

struct Bus {
    device: u32,
    vector: u8,
    /// The processor that hears the host.
    processor: AtomicU32,
    /// Where the hypervisor leaves messages and event flags for it.
    messages: Dma,
    events: Dma,
    /// Flags of channels that share a connection, and two pages the host
    /// asks for and this driver does not use.
    flags: Dma,
    monitors: Dma,
    /// Messages the interrupt handler took.
    arrived: IrqLock<VecDeque<Message>>,
    arrival: Event,
    talk: Mutex<Talk>,
}

/// What only one thread at a time may do.
struct Talk {
    input: Dma,
    /// Offers and rescinds that came while something else was awaited.
    news: Vec<Message>,
    /// The last name given to memory of ours.
    handle: u32,
}

static BUS: AtomicPtr<Bus> = AtomicPtr::new(core::ptr::null_mut());
/// The open channels by number, for the interrupt handler.
static OPEN: [AtomicPtr<Channel>; CHANNELS] = [const { AtomicPtr::new(core::ptr::null_mut()) }; CHANNELS];
/// All channels in use.
static ALL: Mutex<Vec<&'static Channel>> = Mutex::new(Vec::new());

fn bus() -> &'static Bus {
    // SAFETY: set in probe before anything else runs, and never freed.
    unsafe { &*BUS.load(Ordering::Acquire) }
}

fn kind(m: &Message) -> u32 {
    proto::u32_at(m, 0).unwrap_or(0)
}

fn word(m: &Message, i: usize) -> u32 {
    proto::u32_at(m, 8 + i * 4).unwrap_or(0)
}

unsafe extern "C" fn interrupt(ctx: *mut c_void) {
    // SAFETY: the bus leaked in probe.
    let bus = unsafe { &*(ctx as *const Bus) };
    // Messages come one at a time: the next one after this is taken.
    let slot = bus.messages.as_ptr().wrapping_add(SINT * 256);
    // SAFETY: aligned and in the page the hypervisor writes.
    let present = unsafe { &*(slot as *const AtomicU32) };
    while present.load(Ordering::Acquire) != 0 {
        let mut m: Message = [0; 240];
        // SAFETY: the slot is 256 bytes long; the hypervisor leaves it
        // alone until it is marked empty.
        let more = unsafe {
            core::ptr::copy_nonoverlapping(slot.add(16), m.as_mut_ptr(), m.len());
            slot.add(5).read_volatile() & 1 != 0
        };
        present.store(0, Ordering::Release);
        fence(Ordering::SeqCst);
        if more {
            // SAFETY: this processor's own register.
            unsafe { wrmsr(MSR_END_OF_MESSAGE, 0) };
        }
        let mut q = bus.arrived.lock();
        // No allocation here: the room was made in probe.
        if q.len() < q.capacity() {
            q.push_back(m);
        }
        drop(q);
        bus.arrival.signal();
    }
    let flags = bus.events.as_ptr().wrapping_add(SINT * 256) as *const AtomicU64;
    for i in 0..CHANNELS / 64 {
        // SAFETY: 2048 flags for each synthetic interrupt.
        let word = unsafe { &*flags.add(i) };
        if word.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let mut set = word.swap(0, Ordering::AcqRel);
        while set != 0 {
            let channel = OPEN[i * 64 + set.trailing_zeros() as usize].load(Ordering::Acquire);
            set &= set - 1;
            if !channel.is_null() {
                // SAFETY: channels are never freed.
                unsafe { (*channel).event.signal() };
            }
        }
    }
}

impl Bus {
    /// Runs `f` with interrupts off on the processor that hears the host:
    /// its registers are its own. Without luck for two seconds, the one
    /// this runs on takes over.
    fn on_processor(&self, f: impl Fn()) {
        let _held = IrqLock::new(());
        let end = justdrv::time_ms() + 2000;
        loop {
            let guard = _held.lock();
            // SAFETY: the register exists with a VMBus.
            let here = unsafe { rdmsr(MSR_PROCESSOR) } as u32;
            if here == self.processor.load(Ordering::Relaxed) || justdrv::time_ms() >= end {
                self.processor.store(here, Ordering::Relaxed);
                f();
                return;
            }
            drop(guard);
            justdrv::sleep_ms(1);
        }
    }

    fn setup(&self) {
        self.on_processor(|| {
            let code = justdrv::virt_to_phys(&raw const hyperv_hypercall_page);
            // SAFETY: the pages are this driver's for good; the low bits of
            // the registers that are not known are kept.
            unsafe {
                wrmsr(MSR_OS_ID, OS_ID);
                wrmsr(MSR_HYPERCALL, rdmsr(MSR_HYPERCALL) & 0xFFE | code | 1);
                wrmsr(MSR_MESSAGES, rdmsr(MSR_MESSAGES) & 0xFFE | self.messages.phys() | 1);
                wrmsr(MSR_EVENTS, rdmsr(MSR_EVENTS) & 0xFFE | self.events.phys() | 1);
                wrmsr(MSR_SINT0 + SINT as u32, self.vector as u64);
                wrmsr(MSR_CONTROL, rdmsr(MSR_CONTROL) | 1);
            }
        });
    }

    fn undo(&self) {
        self.on_processor(|| {
            // SAFETY: as in `setup`.
            unsafe {
                wrmsr(MSR_SINT0 + SINT as u32, SINT_MASKED | self.vector as u64);
                wrmsr(MSR_CONTROL, rdmsr(MSR_CONTROL) & !1);
                wrmsr(MSR_MESSAGES, 0);
                wrmsr(MSR_EVENTS, 0);
                wrmsr(MSR_HYPERCALL, 0);
                wrmsr(MSR_OS_ID, 0);
            }
        });
    }

    fn post(&self, talk: &mut Talk, message: &[u8]) -> Result<(), Status> {
        // Connection 1 and message type 1 are the bus.
        talk.input.write::<[u32; 4]>(0, [1, 0, 1, message.len() as u32]);
        talk.input.as_mut_slice()[16..16 + message.len()].copy_from_slice(message);
        // The host may be out of buffers for a while.
        for wait in [1, 1, 10, 10, 100, 100, 500, 1000, 1000] {
            match hypercall(POST_MESSAGE, talk.input.phys()) {
                0 => return Ok(()),
                // No bus here, or not for this version of the protocol.
                INVALID_CONNECTION if proto::u32_at(message, 0) == Some(proto::CONNECT) => return Err(E_NODEV),
                _ => justdrv::sleep_ms(wait),
            }
        }
        justdrv::warn!("the host takes no messages");
        Err(E_IO)
    }

    /// Waits for a message of type `want` that `is` the right one.
    fn hear(&self, talk: &mut Talk, want: u32, is: impl Fn(&Message) -> bool) -> Result<Message, Status> {
        let end = justdrv::time_ms() + ANSWER_MS;
        loop {
            loop {
                let Some(m) = self.arrived.lock().pop_front() else { break };
                if kind(&m) == want && is(&m) {
                    return Ok(m);
                }
                if matches!(kind(&m), proto::OFFER | proto::RESCIND) {
                    talk.news.push(m);
                }
            }
            if justdrv::time_ms() >= end {
                return Err(E_TIMEOUT);
            }
            justdrv::sleep_ms(1);
        }
    }

    /// Agrees on a version with the host. Returns it.
    fn connect(&self) -> Result<u32, Status> {
        let talk = &mut *self.talk.lock();
        for version in proto::VERSIONS {
            let pages = [self.flags.phys(), self.monitors.phys(), self.monitors.phys() + PAGE as u64];
            match self.post(talk, &proto::connect(version, self.processor.load(Ordering::Relaxed), pages)) {
                Err(E_NODEV) => continue,
                r => r?,
            }
            if self.hear(talk, proto::CONNECTED, |_| true)?[8] != 0 {
                return Ok(version);
            }
        }
        Err(E_NODEV)
    }

    /// The devices there are now.
    fn offers(&self) -> Result<Vec<Offer>, Status> {
        let talk = &mut *self.talk.lock();
        talk.news.clear();
        self.post(talk, &proto::message(proto::REQUEST_OFFERS, &[]))?;
        self.hear(talk, proto::OFFERS_DONE, |_| true)?;
        let mut offers = Vec::new();
        talk.news.retain(|m| {
            offers.extend((kind(m) == proto::OFFER).then(|| Offer::parse(m)).flatten());
            kind(m) != proto::OFFER
        });
        Ok(offers)
    }

    /// Gives the host memory for a channel's use. Returns its name.
    fn lend(&self, talk: &mut Talk, channel: u32, phys: u64, bytes: usize) -> Result<u32, Status> {
        talk.handle += 1;
        let handle = talk.handle;
        for m in proto::pages(channel, handle, phys, bytes) {
            self.post(talk, &m)?;
        }
        let answer = self.hear(talk, proto::PAGES_TAKEN, |m| word(m, 0) == channel && word(m, 1) == handle)?;
        if word(&answer, 2) != 0 {
            return Err(E_IO);
        }
        Ok(handle)
    }
}

/// One device's two rings.
pub struct Channel {
    instance: Guid,
    /// Its number and its signal's, new after every connect.
    id: AtomicU32,
    connection: AtomicU32,
    memory: Dma,
    /// Names of the memory lent, the rings' first.
    lent: Mutex<Vec<u32>>,
    send: Mutex<Ring>,
    receive: Mutex<Ring>,
    /// The host put something in the ring.
    pub event: Event,
    open: AtomicBool,
    gone: AtomicBool,
}

impl Channel {
    fn new(offer: &Offer) -> Option<&'static Channel> {
        let memory = Dma::new(2 * RING * PAGE)?;
        // SAFETY: the memory is the channel's, which is never freed; a lock
        // guards each half.
        let (send, receive) =
            unsafe { (Ring::new(memory.as_ptr(), RING * PAGE), Ring::new(memory.as_ptr().add(RING * PAGE), RING * PAGE)) };
        Some(Box::leak(Box::new(Channel {
            instance: offer.instance,
            id: AtomicU32::new(offer.channel),
            connection: AtomicU32::new(offer.connection),
            memory,
            lent: Mutex::new(Vec::new()),
            send: Mutex::new(send),
            receive: Mutex::new(receive),
            event: Event::new(),
            open: AtomicBool::new(false),
            gone: AtomicBool::new(false),
        })))
    }

    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    /// Opens the channel, with empty rings.
    pub fn open(&'static self) -> Result<(), Status> {
        if self.is_gone() {
            return Err(E_GONE);
        }
        self.close();
        let (bus, id) = (bus(), self.id.load(Ordering::Acquire));
        self.send.lock().reset();
        self.receive.lock().reset();
        let talk = &mut *bus.talk.lock();
        let handle = bus.lend(talk, id, self.memory.phys(), self.memory.len())?;
        self.lent.lock().push(handle);
        OPEN[id as usize].store(self as *const Channel as *mut Channel, Ordering::Release);
        bus.post(talk, &proto::open(id, handle, bus.processor.load(Ordering::Relaxed), RING as u32))?;
        if word(&bus.hear(talk, proto::OPENED, |m| word(m, 0) == id)?, 2) != 0 {
            return Err(E_IO);
        }
        self.open.store(true, Ordering::Release);
        Ok(())
    }

    /// Closes it if it is open. The host then leaves all memory alone.
    pub fn close(&self) {
        self.open.store(false, Ordering::Release);
        let lent = core::mem::take(&mut *self.lent.lock());
        if lent.is_empty() {
            return;
        }
        let (bus, id) = (bus(), self.id.load(Ordering::Acquire));
        let talk = &mut *bus.talk.lock();
        let mut ok = bus.post(talk, &proto::message(proto::CLOSE, &[id])).is_ok();
        for &handle in lent.iter().rev() {
            ok &= bus.post(talk, &proto::message(proto::PAGES_BACK, &[id, handle])).is_ok()
                && bus.hear(talk, proto::PAGES_RETURNED, |m| word(m, 0) == handle).is_ok();
        }
        OPEN[id as usize].store(core::ptr::null_mut(), Ordering::Release);
        if !ok && !self.is_gone() {
            justdrv::warn!("the host does not close channel {}", id);
        }
    }

    /// Gives the host more memory, until the channel closes.
    pub fn lend(&self, memory: &Dma) -> Result<u32, Status> {
        let bus = bus();
        let handle = bus.lend(&mut bus.talk.lock(), self.id.load(Ordering::Acquire), memory.phys(), memory.len())?;
        self.lent.lock().push(handle);
        Ok(handle)
    }

    fn signal(&self) {
        let id = self.id.load(Ordering::Relaxed);
        // The second half of the page is the host's to read; it does so for
        // channels that share a connection.
        let flags = bus().flags.as_ptr().wrapping_add(PAGE / 2 + id as usize / 64 * 8) as *const AtomicU64;
        // SAFETY: aligned and in the page: `id` is below 2048.
        unsafe { (*flags).fetch_or(1 << (id % 64), Ordering::AcqRel) };
        hypercall(SIGNAL_EVENT, self.connection.load(Ordering::Relaxed) as u64);
    }

    /// Puts a packet into the ring; waits up to `ms` for room.
    pub fn send(&self, packet: (u16, u16, u64), descriptor: &[u8], data: &[u8], ms: u64) -> Result<(), Status> {
        let end = justdrv::time_ms() + ms;
        loop {
            if !self.open.load(Ordering::Acquire) {
                return Err(E_GONE);
            }
            let pushed = self.send.lock().push(packet.0, packet.1, packet.2, descriptor, data);
            match pushed {
                Ok(tell) => {
                    if tell {
                        self.signal();
                    }
                    return Ok(());
                }
                Err(proto::Error::Full) if justdrv::time_ms() < end => justdrv::sleep_ms(1),
                Err(proto::Error::Full) => return Err(E_TIMEOUT),
                Err(proto::Error::Broken) => return Err(E_IO),
            }
        }
    }

    /// The next packet, if there is one.
    pub fn receive(&self) -> Option<Packet> {
        if !self.open.load(Ordering::Acquire) {
            return None;
        }
        let popped = self.receive.lock().pop();
        match popped {
            Ok(None) => None,
            Ok(Some((p, tell))) => {
                if tell {
                    self.signal();
                }
                Some(p)
            }
            Err(_) => {
                justdrv::warn!("channel {}: nonsense in the ring, it is left alone", self.id.load(Ordering::Relaxed));
                self.open.store(false, Ordering::Release);
                None
            }
        }
    }

    /// Hands packets to `f` until it returns something, for up to `ms`.
    pub fn await_packet<R>(&self, ms: u64, mut f: impl FnMut(Packet) -> Option<R>) -> Result<R, Status> {
        let end = justdrv::time_ms() + ms;
        loop {
            while let Some(p) = self.receive() {
                if let Some(r) = f(p) {
                    return Ok(r);
                }
            }
            if !self.open.load(Ordering::Acquire) {
                return Err(E_GONE);
            }
            if justdrv::time_ms() >= end {
                return Err(E_TIMEOUT);
            }
            // The thread of the device may take the signal instead.
            self.event.wait(20);
        }
    }
}

/// The device a channel's driver registers with.
pub fn child(name: &str, description: &str) -> Option<DeviceInfo> {
    let mut info = DeviceInfo::empty();
    info.bus = BUS_PLATFORM;
    info.set_name(name);
    let id = justdrv::device_add(bus().device, &info, description, DEVICE_OWNED);
    info.id = u32::try_from(id).ok()?;
    info.parent = bus().device;
    Some(info)
}

/// Starts the driver of an offered device, if there is one.
fn start(offer: &Offer) {
    // More channels of a device that has one.
    if offer.sub != 0 {
        return;
    }
    if offer.channel as usize >= CHANNELS {
        justdrv::warn!("channel {} is beyond what fits", offer.channel);
        return;
    }
    let run: fn(&'static Channel) -> Status = match offer.class {
        proto::SCSI => disk::start,
        proto::NETWORK => net::start,
        proto::KEYBOARD => input::start_keyboard,
        proto::MOUSE => input::start_mouse,
        _ => return,
    };
    let Some(channel) = Channel::new(offer) else { return };
    ALL.lock().push(channel);
    let status = run(channel);
    if status != OK {
        justdrv::warn!("channel {}: {}", offer.channel, justdrv::status_name(status));
        channel.close();
    }
}

/// Devices that come and go while the machine runs.
unsafe extern "C" fn watch(_: *mut c_void) {
    let bus = bus();
    loop {
        bus.arrival.wait(1000);
        let news = {
            let mut talk = bus.talk.lock();
            loop {
                let Some(m) = bus.arrived.lock().pop_front() else { break };
                talk.news.push(m);
            }
            core::mem::take(&mut talk.news)
        };
        for m in news {
            match kind(&m) {
                proto::OFFER => {
                    if let Some(o) = Offer::parse(&m) {
                        start(&o);
                    }
                }
                proto::RESCIND => rescind(word(&m, 0)),
                _ => {}
            }
        }
    }
}

/// The host takes a device away.
fn rescind(id: u32) {
    let channel = {
        let mut all = ALL.lock();
        all.iter().position(|c| c.id.load(Ordering::Relaxed) == id).map(|i| all.swap_remove(i))
    };
    if let Some(c) = channel {
        c.gone.store(true, Ordering::Release);
        c.close();
        c.event.signal();
    }
    let bus = bus();
    let _ = bus.post(&mut bus.talk.lock(), &proto::message(proto::RELEASED, &[id]));
}

/// The devices went to sleep before their bus.
unsafe extern "C" fn suspend(_: *mut c_void) -> Status {
    let bus = bus();
    for c in ALL.lock().iter() {
        c.open.store(false, Ordering::Release);
        // The host forgets them all at once.
        c.lent.lock().clear();
    }
    let talk = &mut *bus.talk.lock();
    match bus.post(talk, &proto::message(proto::DISCONNECT, &[])).and_then(|_| bus.hear(talk, proto::DISCONNECTED, |_| true)) {
        Ok(_) => {
            for c in &OPEN {
                c.store(core::ptr::null_mut(), Ordering::Release);
            }
            OK
        }
        Err(e) => e,
    }
}

/// A new connection; the devices find their channels by name.
unsafe extern "C" fn resume(_: *mut c_void) -> Status {
    let bus = bus();
    bus.flags.as_mut_slice().fill(0);
    bus.setup();
    let offers = match bus.connect().and_then(|_| bus.offers()) {
        Ok(o) => o,
        Err(e) => return e,
    };
    let mut fresh = Vec::new();
    {
        let all = ALL.lock();
        for c in all.iter() {
            match offers.iter().find(|o| o.instance == c.instance && o.sub == 0 && (o.channel as usize) < CHANNELS) {
                Some(o) => {
                    c.id.store(o.channel, Ordering::Release);
                    c.connection.store(o.connection, Ordering::Release);
                }
                None => c.gone.store(true, Ordering::Release),
            }
        }
        fresh.extend(offers.iter().filter(|o| all.iter().all(|c| c.instance != o.instance)));
    }
    for o in fresh {
        start(o);
    }
    OK
}

pub fn probe(dev: &DeviceInfo) -> Status {
    // The kernel publishes this only if the hypervisor has all it takes.
    if dev.name() != "vmbus" || !BUS.load(Ordering::Acquire).is_null() {
        return E_NODEV;
    }
    let (Some(messages), Some(events), Some(flags), Some(monitors), Some(input)) =
        (Dma::new(PAGE), Dma::new(PAGE), Dma::new(PAGE), Dma::new(2 * PAGE), Dma::new(PAGE))
    else {
        return E_NOMEM;
    };
    let bus: &'static mut Bus = Box::leak(Box::new(Bus {
        device: dev.id,
        vector: 0,
        processor: AtomicU32::new(0),
        messages,
        events,
        flags,
        monitors,
        arrived: IrqLock::new(VecDeque::with_capacity(256)),
        arrival: Event::new(),
        talk: Mutex::new(Talk { input, news: Vec::new(), handle: 0xE1E10 }),
    }));
    let ctx = bus as *mut Bus;
    let vector = justdrv::irq_attach_msi(dev.id, interrupt, ctx as *mut c_void);
    if vector < 0 {
        return vector;
    }
    bus.vector = vector as u8;
    BUS.store(ctx, Ordering::Release);
    let bus = self::bus();
    bus.setup();
    let version = match bus.connect() {
        Ok(v) => v,
        Err(e) => {
            // Other hypervisors speak Hyper-V's language without this bus.
            bus.undo();
            justdrv::irq_detach(dev.id, 0);
            justdrv::info!("no virtual machine bus: {}", justdrv::status_name(e));
            return E_NODEV;
        }
    };
    let offers = match bus.offers() {
        Ok(o) => o,
        Err(e) => {
            justdrv::warn!("the host does not name its devices: {}", justdrv::status_name(e));
            return e;
        }
    };
    justdrv::info!("VMBus {}.{}, {} devices", version >> 16, version & 0xFFFF, offers.len());
    justdrv::power_hooks(dev.id, core::ptr::null_mut(), Some(suspend), resume);
    for o in &offers {
        start(o);
    }
    justdrv::spawn("vmbus", watch, core::ptr::null_mut()).min(OK)
}
