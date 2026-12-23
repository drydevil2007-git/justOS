//! Aquantia (now Marvell) AQtion Ethernet, 100 Mbit/s to 10 Gbit/s: AQC107,
//! AQC108 and the like, and the second generation, AQC113.
//!
//! The PHY belongs to the firmware on the card: the driver restarts it,
//! says which speeds to offer and asks for the result. One ring each way,
//! no offloads, no jumbo frames, no pauses.
//!
//! Written from OpenBSD's and NetBSD's drivers; never tried on a real card.

#![no_std]
#![no_main]

mod fw;
mod regs;

use core::sync::atomic::{fence, AtomicBool, Ordering};
use fw::{set, Firmware};
use justdrv::{DeviceInfo, Dma, IrqLock, Mmio, Pci, Status, E_BUSY, E_NODEV, E_NOMEM, E_TIMEOUT, OK, RES_MEMORY};
use justnic::{Buffers, Chip, Link};
use regs::*;

/// Multiples of 8, at most 4088.
const RX_COUNT: usize = 512;
const TX_COUNT: usize = 256;
const TX_RING: usize = RX_COUNT * 16;

const RX_DMA_ERROR: u32 = 1 << 12;
const RX_DONE: u16 = 1 << 0;
const RX_END: u16 = 1 << 1;
const RX_MAC_ERROR: u16 = 1 << 2;

/// Descriptor type "data", the last of its frame, CRC added by the MAC,
/// the ring's head written back.
const TX_DATA: u32 = 1 | 1 << 21 | 1 << 23 | 1 << 27;

struct Aq {
    r: Mmio,
    pci: Pci,
    v2: bool,
    speeds: u32,
    /// Revision of the first generation: 1 A0, 2 B0, 0xA B1.
    revision: u32,
    fw: IrqLock<Firmware>,
    /// The firmware was just restarted: `start` need not.
    fresh: AtomicBool,
    memory: Dma,
    rx: Buffers,
    tx: Buffers,
}

#[derive(Default)]
struct Rings {
    rx_next: usize,
    /// Set in the middle of a frame longer than a buffer.
    skipping: bool,
    tx_next: usize,
    tx_oldest: usize,
}

justdrv::driver! {
    name: "aq",
    version: "1.0.0",
    probe: probe,
}

fn probe(dev: &DeviceInfo) -> Status {
    use fw::*;
    let (v2, speeds) = match dev.device {
        0x04C0 | 0x14C0 | 0x34C0 | 0x94C0 => (true, MBPS_10000 | MBPS_5000 | MBPS_2500 | MBPS_1000 | MBPS_100),
        0x93C0 => (true, MBPS_5000 | MBPS_2500 | MBPS_1000 | MBPS_100),
        0x12C0 => (true, MBPS_2500 | MBPS_1000 | MBPS_100),
        0x11C0 => (true, MBPS_1000 | MBPS_100),
        0x08B1 | 0x11B1 | 0x88B1 | 0x91B1 | 0xD108 => (false, MBPS_5000 | MBPS_2500 | MBPS_1000 | MBPS_100),
        0x09B1 | 0x12B1 | 0x89B1 | 0x92B1 | 0xD109 => (false, MBPS_2500 | MBPS_1000 | MBPS_100),
        // Also those with a fibre module: it offers what it can.
        _ => (false, MBPS_10000 | MBPS_5000 | MBPS_2500 | MBPS_1000 | MBPS_100),
    };
    let pci = Pci(dev.id);
    pci.enable(false, true, true);
    let bar = dev.resources.iter().find(|r| r.kind == RES_MEMORY && r.base != 0);
    let Some(r) = bar.and_then(|b| Mmio::map(b.base, if v2 { 0x18000 } else { 0x10000 })) else { return E_NODEV };
    let fw = match fw::reboot(&r, v2) {
        Ok(fw) => fw,
        Err(st) => return st,
    };
    let mac = fw::mac_address(&r, v2, &fw).unwrap_or_default();
    justdrv::info!("aq: AQC {:04x}, firmware {}", dev.device, fw::Version(fw.version));
    let (Some(memory), Some(rx), Some(tx)) =
        (Dma::new(TX_RING + TX_COUNT * 16), Buffers::new(RX_COUNT), Buffers::new(TX_COUNT))
    else {
        return E_NOMEM;
    };
    let chip = Aq {
        revision: r.read32(HW_REVISION) & 0xF,
        r,
        pci,
        v2,
        speeds,
        fw: IrqLock::new(fw),
        fresh: AtomicBool::new(true),
        memory,
        rx,
        tx,
    };
    justnic::register(dev, chip, Rings::default(), mac)
}

impl Aq {
    fn set(&self, reg: usize, clear: u32, bits: u32) {
        set(&self.r, reg, clear, bits);
    }

    fn write(&self, regs: &[(usize, u32)]) {
        for &(reg, v) in regs {
            self.r.write32(reg, v);
        }
    }

    /// An entry of the second generation's action table: frames whose tags
    /// under `mask` are `tag` get `action`.
    fn act(&self, base: usize, i: usize, tag: u32, mask: u32, action: u32) -> Status {
        if !justdrv::wait_until(100, || self.r.read32(V2_CPU_SEM_ART) == 1) {
            return E_TIMEOUT;
        }
        let at = V2_ART + (base + i) * 16;
        self.write(&[(at, tag), (at + 4, mask), (at + 8, action), (V2_CPU_SEM_ART, 1)]);
        OK
    }

    fn setup_tx(&self) {
        self.set(TPB_TX_BUF, TPB_TX_BUF_CLK_GATE, TPB_TX_BUF_TC_MODE | TPB_TX_BUF_SCP_INS);
        self.write(&[
            (THM_LSO_FLAGS1, 0xFF6 << 16 | 0xFF6),
            (THM_LSO_FLAGS2, 0xF7F),
            (TX_TPO2, if !self.v2 && self.revision != 1 { TX_TPO2_EN } else { 0 }),
            (TPO_HWCSUM, 0),
            (TDM_LSO_EN, 0),
        ]);
        self.set(TDM_DCA, RING_EN | 0xF, 0);
    }

    fn setup_rx(&self, mac: &[u8; 6], art: usize) -> Status {
        // One of 4 traffic classes of 8 rings, no pauses, no hashing.
        self.set(RPB_RX, 0x30, RPB_RX_TC_MODE);
        if self.v2 {
            self.set(V2_REDIR2, 0, V2_REDIR2_HASH_ALL);
        }
        self.r.write32(RSS_CONTROL1, 0);
        if !self.v2 {
            for i in 0..32 {
                self.set(ETHERTYPE_FILTER + i * 4, 1 << 31, 0);
            }
        }
        for i in 0..L2UC_COUNT {
            self.set(L2UC_MSW + i * 8, L2UC_EN | 7 << 16, L2UC_ACTION_HOST);
        }
        // Every multicast frame: the kernel sorts them out.
        self.write(&[
            (MCAST_MASK, MCAST_MASK_ALLMULTI),
            (MCAST_FILTER0, MCAST_FILTER_EN | 0x0001_0FFF),
            (VLAN_TPID, 0x88A8 << 16 | 0x8100),
        ]);
        self.set(VLAN_MODE, 0, VLAN_MODE_PROMISC);
        if self.v2 || self.revision != 1 {
            self.set(VLAN_MODE, 7 << 3, VLAN_MODE_ACCEPT_UNTAGGED | VLAN_MODE_UNTAGGED_HOST);
        }
        if self.v2 {
            self.set(V2_REC_TAB_ENABLE, 0, 0xFFFF);
            self.set(V2_L2BC_TAG, 0x3F, 1);
            // Our frames have tag 1, whatever has none is dropped.
            let mut st = self.act(art, 0, 0, V2_TAG_UNICAST | V2_TAG_MULTICAST, V2_ART_DROP);
            if st == OK {
                st = self.act(art, 1, 0, V2_TAG_VLAN | V2_TAG_UNTAGGED, V2_ART_DROP);
            }
            for i in 0..8 {
                if st == OK {
                    st = self.act(art, 56 + i, (i as u32) << 29, V2_TAG_PRIORITY, V2_ART_TC0);
                }
            }
            if st != OK {
                justdrv::warn!("aq: the table of filters is not free");
                return st;
            }
        } else {
            self.r.write32(RX_RSS_HASH, if self.revision != 1 { RX_RSS_HASH_RPF2 } else { 0 } | 0x1E);
        }
        // Broadcast: to the host, without a limit.
        self.set(L2BC, 0xFFFF_7000, 0xFFFF_0000 | 1 << 12 | 1);
        self.set(RX_DCA, RING_EN | 0xF, 0);
        self.write(&[(RPO_HWCSUM, 0), (RPO_LRO_ENABLE, 0)]);

        let [a, b, c, d, e, f] = *mac;
        self.r.write32(L2UC_LSW, u32::from_be_bytes([c, d, e, f]));
        let tag = if self.v2 { V2_L2UC_TAG1 } else { 0 };
        self.r.write32(L2UC_MSW, L2UC_EN | tag | L2UC_ACTION_HOST | u16::from_be_bytes([a, b]) as u32);
        OK
    }

    /// The packet memory, all to traffic class 0.
    fn setup_memory(&self) {
        let (tx, rx) = if self.v2 { (128, 192) } else { (160, 320) };
        let marks = |kib: u32| (kib * 32 * 66 / 100) << 16 | kib * 32 * 50 / 100;
        self.set(TPS_DESC_RATE, 1 << 31 | 0x7FF, 0xA);
        self.write(&[
            (TPS_DESC_VM_ARB, 0),
            (TPS_DESC_TC_ARB, 0),
            (TPS_DATA_TC_ARB, 0),
            (TPS_DATA_TCT, if self.v2 { 0xFFF0 << 16 | 0x640 } else { 0xFFF << 16 | 0x64 }),
            (TPS_DESC_TCT, 0x50 << 16 | 0x1E),
            (TXB_BUFSIZE, tx),
            (TXB_THRESH, marks(tx)),
            (RXB_BUFSIZE, rx),
            (RXB_XOFF, marks(rx)),
            (RX_TC_UPT, 0),
        ]);
        if self.v2 {
            self.set(TPB_TX_BUF, 0, V2_TPB_TX_BUF_Q_RAND_MAP);
            for i in 0..8 {
                self.r.write32(V2_TX_Q_TC_MAP + i * 4, i as u32 / 2 * 0x0101_0101);
            }
            for i in 0..4 {
                self.r.write32(V2_RX_Q_TC_MAP + i * 4, i as u32 * 0x1111_1111);
            }
            self.set(V2_RPF_NEW_CTRL, 0, V2_RPF_NEW_CTRL_EN);
        }
    }

    fn setup_interrupts(&self) {
        // As the kernel attached it: MSI-X, MSI or the line. All causes
        // are number 0, the kernel gives us one vector.
        let on = |cap: u8, bit: u16| {
            self.pci.find_capability(cap, 0).is_some_and(|c| self.pci.read16(c + 2) & bit != 0)
        };
        let mode = if on(0x11, 1 << 15) {
            2 | INTR_CTRL_MULTIVEC
        } else if on(0x05, 1) {
            1
        } else {
            0
        };
        self.r.write32(INTR_CTRL, INTR_CTRL_RESET_DIS | mode);
        self.r.write32(INTR_AUTOMASK, !0);
        self.set(TX_INT_WRWB, TX_INT_WRWB_EN, TX_INT_MODERATE_EN);
        self.set(RX_INT_WRWB, RX_INT_WRWB_EN, RX_INT_MODERATE_EN);
        // Shortest and longest delay in units of 2 µs.
        let tx = 200 << 16 | 20 << 8 | 1 << 1;
        self.r.write32(if self.v2 { V2_TX_MODERATION0 } else { TX_MODERATION0 }, tx);
        self.r.write32(RX_MODERATION0, 60 << 16 | 6 << 8 | 1 << 1);
        self.r.write32(INTR_MAP_RING0, INTR_MAP_TX_EN | INTR_MAP_RX_EN);
    }

    fn rx_descriptor(&self, i: usize) {
        self.memory.write::<u64>(i * 16 + 8, 0);
        self.memory.write::<u64>(i * 16, self.rx.phys(i));
    }

    fn flush_rx_cache(&self) {
        self.r.write32(RX_CACHE_INIT, self.r.read32(RX_CACHE_INIT) ^ 1);
    }

    /// The place the chip is at in the ring behind `reg`.
    fn head(&self, reg: usize, count: usize) -> Option<usize> {
        let v = (self.r.read32(reg) & 0xFFF) as usize;
        (v < count).then_some(v)
    }

    fn setup_rings(&self, rings: &mut Rings) -> Status {
        self.set(TX_RING_CTL, RING_EN, 0);
        self.set(RX_RING_CTL, RING_EN, 0);
        self.flush_rx_cache();

        let at = self.memory.phys() + TX_RING as u64;
        self.r.write32(TX_RING_BASE_LO, at as u32);
        self.r.write32(TX_RING_BASE_HI, (at >> 32) as u32);
        self.set(TX_RING_CTL, 0xFF8, TX_COUNT as u32);
        let Some(first) = self.head(TX_RING_HEAD, TX_COUNT) else { return E_TIMEOUT };
        self.write(&[(TX_RING_TAIL, first as u32), (TX_RING_WRWB_THRESH, 0), (TDM_DCAD0, 0)]);
        (rings.tx_next, rings.tx_oldest) = (first, first);

        for i in 0..RX_COUNT {
            self.rx_descriptor(i);
        }
        let at = self.memory.phys();
        self.r.write32(RX_RING_BASE_LO, at as u32);
        self.r.write32(RX_RING_BASE_HI, (at >> 32) as u32);
        // No split of headers (28), VLAN tags left in place (29).
        self.set(RX_RING_CTL, 0x1FF8 | 1 << 25 | 3 << 28, RX_COUNT as u32);
        let Some(first) = self.head(RX_RING_HEAD, RX_COUNT) else { return E_TIMEOUT };
        self.write(&[(RX_RING_BUFSIZE, (justnic::BUFFER / 1024) as u32), (RX_DCAD0, 0)]);
        rings.rx_next = first;
        rings.skipping = false;
        fence(Ordering::SeqCst);

        self.set(TX_RING_CTL, 0, RING_EN);
        self.set(RX_RING_CTL, 0, RING_EN);
        self.set(TPB_TX_BUF, 0, TPB_TX_BUF_EN);
        self.set(RPB_RX, 0, RPB_RX_BUF_EN);
        self.r.write32(RX_RING_TAIL, ((first + RX_COUNT - 1) % RX_COUNT) as u32);
        OK
    }
}

impl Chip for Aq {
    type Rings = Rings;

    fn name(&self) -> &str {
        if self.v2 {
            "Marvell AQtion (AQC113 family)"
        } else {
            "Aquantia AQtion (AQC107 family)"
        }
    }

    fn start(&self, rings: &mut Rings, mac: &[u8; 6]) -> Status {
        if !self.fresh.swap(false, Ordering::Relaxed) {
            match fw::reboot(&self.r, self.v2) {
                Ok(fw) => *self.fw.lock() = fw,
                Err(st) => return st,
            }
        }
        let fw = *self.fw.lock();
        if self.v2 {
            let version = self.r.read32(V2_FPGA_VERSION);
            let ratio = match version {
                0..=0x00FF_FFFF => 1,
                0x0100_8502.. => 2,
                _ => 4,
            };
            self.set(V2_LAUNCH_TIME, 0xFF00, ratio << 8);
        } else {
            // Reads of at most 2 KiB, and not too many at once: the chip
            // has 8 KiB for the answers.
            self.set(PCI_CONTROL_6, 0x707, 0x404);
            self.r.write32(TX_DMA_TOTAL_REQ_LIMIT, 24);
        }
        self.r.write32(INTR_MASK_CLR, !0);
        self.setup_tx();
        let st = self.setup_rx(mac, fw.art_base);
        if st != OK {
            return st;
        }
        self.setup_memory();
        self.setup_interrupts();
        let st = self.setup_rings(rings);
        if st != OK {
            return st;
        }
        fw::offer(&self.r, self.v2, &fw, self.speeds)
    }

    fn stop(&self, _: &mut Rings) {
        self.r.write32(INTR_MASK_CLR, !0);
        self.set(TPB_TX_BUF, TPB_TX_BUF_EN, 0);
        self.set(RPB_RX, RPB_RX_BUF_EN, 0);
        self.set(TX_RING_CTL, RING_EN, 0);
        self.set(RX_RING_CTL, RING_EN, 0);
        self.flush_rx_cache();
        self.r.write32(INTR_STATUS_CLR, !0);
        // What was on its way ends.
        justdrv::sleep_ms(1);
        let fw = *self.fw.lock();
        fw::offer(&self.r, self.v2, &fw, 0);
    }

    fn unmask(&self) {
        self.r.write32(INTR_MASK_SET, 1);
    }

    fn send(&self, rings: &mut Rings, frame: &[u8]) -> Status {
        let i = rings.tx_next;
        let next = (i + 1) % TX_COUNT;
        if next == rings.tx_oldest {
            self.reclaim(rings);
            if next == rings.tx_oldest {
                return E_BUSY;
            }
        }
        let len = self.tx.put(i, frame) as u32;
        let at = TX_RING + i * 16;
        self.memory.write::<u64>(at, self.tx.phys(i));
        self.memory.write::<u32>(at + 8, TX_DATA | len << 4);
        self.memory.write::<u32>(at + 12, len << 14);
        rings.tx_next = next;
        fence(Ordering::SeqCst);
        self.r.write32(TX_RING_TAIL, next as u32);
        OK
    }

    fn service(&self, rings: &mut Rings, rx: &mut dyn FnMut(&[u8])) -> bool {
        // The causes masked themselves; what comes from here on raises the
        // interrupt again once unmasked.
        if self.r.read32(INTR_STATUS) != 0 {
            self.r.write32(INTR_STATUS_CLR, !0);
        }
        if !self.reclaim(rings) {
            return false;
        }
        let first = rings.rx_next;
        for _ in 0..RX_COUNT {
            let i = rings.rx_next;
            let status = self.memory.read::<u16>(i * 16 + 8);
            if status & RX_DONE == 0 {
                break;
            }
            fence(Ordering::SeqCst);
            let kind = self.memory.read::<u32>(i * 16);
            let len = self.memory.read::<u16>(i * 16 + 10) as usize;
            let whole = status & RX_END != 0 && !rings.skipping;
            rings.skipping = status & RX_END == 0;
            if whole && status & RX_MAC_ERROR == 0 && kind & RX_DMA_ERROR == 0 && len <= justnic::BUFFER {
                rx(self.rx.get(i, len));
            }
            self.rx_descriptor(i);
            rings.rx_next = (i + 1) % RX_COUNT;
        }
        if rings.rx_next != first {
            fence(Ordering::SeqCst);
            self.r.write32(RX_RING_TAIL, ((rings.rx_next + RX_COUNT - 1) % RX_COUNT) as u32);
        }
        self.unmask();
        true
    }

    fn oldest(&self, rings: &Rings) -> Option<usize> {
        (rings.tx_oldest != rings.tx_next).then_some(rings.tx_oldest)
    }

    fn link(&self) -> Option<Link> {
        let fw = *self.fw.lock();
        let mbps = fw::speed(&self.r, self.v2, &fw)?;
        Some(Link { mbps, full_duplex: true, tx_pause: false, rx_pause: false })
    }

    /// The firmware sets the MAC.
    fn set_link(&self, _: Option<Link>) {}
}

impl Aq {
    /// Takes back what was sent. False if the chip talks nonsense.
    fn reclaim(&self, rings: &mut Rings) -> bool {
        match self.head(TX_RING_HEAD, TX_COUNT) {
            Some(head) => {
                rings.tx_oldest = head;
                true
            }
            None => false,
        }
    }
}
