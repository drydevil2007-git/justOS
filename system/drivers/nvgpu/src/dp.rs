//! DisplayPort: what the monitor accepts and the training of the link. From
//! nouveau's `nvkm/engine/disp/dp.c` and `nouveau_dp.c` (MIT licensed).
//! Repeaters on the way are left in transparent mode, where the monitor's
//! end is trained through them.

use alloc::vec::Vec;

use crate::bus::Aux;
use crate::regs::Regs;
use crate::sor::Sor;
use crate::vbios::{Bios, DpTable};

/// What the monitor's end can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sink {
    caps: [u8; 16],
    /// The rates in KB/s a lane, fastest first, with their number in the
    /// monitor's own table if it has one.
    rates: Vec<(u32, Option<u8>)>,
    lanes: u8,
}

impl Sink {
    /// Asks the monitor; none if it does not answer.
    pub fn read<R: Regs>(aux: &Aux<'_, R>, max_bw: u8, max_lanes: u8, panel: bool) -> Option<Sink> {
        let mut caps = [0u8; 16];
        if !aux.read(0, &mut caps) || caps[0] == 0 {
            return None;
        }
        if caps[0xe] & 0x80 != 0 {
            // The real capabilities are further on.
            let mut more = [0u8; 16];
            if aux.read(0x2200, &mut more) && more[0] >= caps[0] {
                caps = more;
            }
        }
        let mut rates = Vec::new();
        if panel && caps[0] >= 0x13 {
            let mut table = [0u8; 16];
            if aux.read(0x10, &mut table) {
                for (i, e) in table.chunks(2).enumerate() {
                    let v = u16::from_le_bytes([e[0], e[1]]) as u32 * 20;
                    if v == 0 {
                        break;
                    }
                    if v <= max_bw as u32 * 27_000 {
                        rates.push((v, Some(i as u8)));
                    }
                }
            }
        }
        if rates.is_empty() {
            let top = caps[1].min(max_bw);
            rates.extend([0x06u8, 0x0a, 0x14, 0x1e].iter().filter(|&&b| b <= top).map(|&b| (b as u32 * 27_000, None)));
        }
        rates.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let lanes = match (caps[2] & 0x1f).min(max_lanes) {
            4.. => 4,
            n @ 2.. => n & 2,
            1 => 1,
            0 => return None,
        };
        (!rates.is_empty()).then_some(Sink { caps, rates, lanes })
    }

    /// A dock without a monitor counts no sinks.
    pub fn absent<R: Regs>(&self, aux: &Aux<'_, R>) -> bool {
        self.caps[0] >= 0x11 && aux.byte(0x200).is_some_and(|n| n & 0x3f == 0)
    }
    pub(crate) fn version(&self) -> u8 {
        self.caps[0]
    }
    /// It passes the picture on to others: a hub or an adapter.
    pub(crate) fn branch(&self) -> bool {
        self.caps[5] & 1 != 0
    }
    /// The fastest rate in KB/s a lane, and the lanes.
    pub(crate) fn fastest(&self) -> (u32, u32) {
        (self.rates[0].0, self.lanes as u32)
    }

    /// The fastest pixel clock at 24 bits a pixel.
    pub fn max_khz(&self) -> u32 {
        self.rates[0].0 * self.lanes as u32 / 3
    }
    fn enhanced(&self) -> bool {
        self.caps[2] & 0x80 != 0
    }
    fn wait_us(&self, short: u32) -> u32 {
        match self.caps[0xe] & 0x7f {
            0 => short,
            _ if short == 100 && self.caps[0] >= 0x14 => 100,
            n => n.min(4) as u32 * 4000,
        }
    }
}

/// A trained link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub bw: u8,
    pub lanes: u8,
    pub enhanced: bool,
}

impl Link {
    /// The monitor's lane status (from 0x202) says that all is well.
    pub(crate) fn holds(&self, st: &[u8]) -> bool {
        st[2] & 1 != 0 && (0..self.lanes as usize).all(|i| st[i / 2] >> (4 * (i & 1)) & 7 == 7)
    }
}

pub struct Training<'a, R: Regs> {
    pub bios: &'a Bios,
    pub table: DpTable,
    pub aux: &'a Aux<'a, R>,
    pub sor: &'a Sor<'a, R>,
    pub sink: &'a Sink,
    /// For the several pictures of a hub.
    pub streams: bool,
    /// Runs one of the video BIOS's scripts.
    pub script: &'a dyn Fn(usize),
}

struct Lanes {
    count: usize,
    status: [u8; 6],
    /// What was last asked of the monitor, a byte a lane.
    set: [u8; 4],
}

impl<R: Regs> Training<'_, R> {
    /// Finds the fastest setting that carries `khz` and trains it.
    pub fn run(&self, khz: u32) -> Option<Link> {
        let run = |s: Option<usize>| {
            if let Some(s) = s {
                (self.script)(s);
            }
        };
        let fixed = |n: usize| Some(self.table.script[n] as usize).filter(|&s| s != 0);
        self.wake();
        if self.aux.byte(0xf_0000).is_some_and(|v| v >= 0x14) {
            self.aux.write(0xf_0003, &[0x55]);
        }
        run(fixed(if self.sink.caps[3] & 1 != 0 { 2 } else { 3 }));
        if !self.sor.chip.ampere() {
            run(fixed(0));
        }
        let mut link = None;
        let mut lanes = self.sink.lanes;
        'all: while lanes > 0 {
            for &(rate, index) in &self.sink.rates {
                if (rate as u64 * lanes as u64) < khz as u64 * 3 {
                    break;
                }
                for _ in 0..2 {
                    if let Some(l) = self.setting(rate, index, lanes) {
                        link = Some(l);
                        break 'all;
                    }
                }
            }
            lanes >>= 1;
        }
        run(fixed(1));
        link
    }

    fn wake(&self) {
        for _ in 0..3 {
            if self.aux.write(0x600, &[1]) {
                break;
            }
            self.sor.r.delay_us(1000);
        }
        self.sor.r.delay_us(1000);
    }

    fn setting(&self, rate: u32, index: Option<u8>, lanes: u8) -> Option<Link> {
        let bw = (rate / 27_000) as u8;
        let enhanced = self.sink.enhanced();
        let before = self.sor.chip.ampere().then(|| self.bios.dp_rate_before(&self.table, bw));
        if let Some(s) = before.flatten() {
            (self.script)(s);
        }
        if let Some(s) = self.bios.dp_rate_script(&self.table, bw) {
            (self.script)(s);
        }
        if !self.sor.dp_links(bw, lanes, enhanced, self.streams) || !self.sor.dp_power(lanes) {
            return None;
        }
        let set = [if index.is_some() { 0 } else { bw }, lanes | if enhanced { 0x80 } else { 0 }];
        if !self.aux.write(0x100, &set) {
            return None;
        }
        if let Some(i) = index {
            let old = self.aux.byte(0x115)?;
            self.aux.write(0x115, &[old & !7 | i]);
        }
        let mut l = Lanes { count: lanes as usize, status: [0; 6], set: [0; 4] };
        let ok = self.clock_recovery(&mut l) && self.equalise(&mut l);
        self.pattern(0);
        ok.then_some(Link { bw, lanes, enhanced })
    }

    fn pattern(&self, pattern: u8) {
        self.sor.dp_pattern(pattern);
        let old = self.aux.byte(0x102).unwrap_or(0) & !0x2f;
        let sent = if pattern == 4 { 7 } else { pattern };
        // Training patterns 1 to 3 go out unscrambled.
        let plain = if matches!(pattern, 1..=3) { 0x20 } else { 0 };
        self.aux.write(0x102, &[old | sent | plain]);
    }

    /// Sets each lane as the monitor asked.
    fn drive(&self, l: &mut Lanes) -> bool {
        for i in 0..l.count {
            let ask = l.status[4 + i / 2] >> (4 * (i & 1)) & 0xf;
            let (mut pre, mut swing) = (ask >> 2 & 3, ask & 3);
            let top = 3 - pre;
            if pre >= 3 {
                pre = 3 | 4;
                swing = top;
            } else if swing >= top {
                swing = top | 4;
            }
            l.set[i] = pre << 3 | swing;
            if let Some(d) = self.bios.dp_drive(&self.table, 0, swing & 3, pre & 3) {
                self.sor.dp_drive(i as u8, &d);
            }
        }
        self.aux.write(0x103, &l.set)
    }

    fn sense(&self, l: &mut Lanes, us: u32) -> bool {
        self.sor.r.delay_us(us);
        self.aux.read(0x202, &mut l.status)
    }

    fn clock_recovery(&self, l: &mut Lanes) -> bool {
        self.pattern(1);
        let (mut tries, mut swing) = (0, 0xff);
        while tries < 5 {
            if !self.drive(l) || !self.sense(l, self.sink.wait_us(100)) {
                return false;
            }
            let bad = (0..l.count).find(|&i| l.status[i / 2] >> (4 * (i & 1)) & 1 == 0);
            let Some(bad) = bad else { return true };
            if l.set[bad] & 4 != 0 {
                return false;
            }
            if l.set[0] & 3 != swing {
                swing = l.set[0] & 3;
                tries = 0;
            }
            tries += 1;
        }
        false
    }

    fn equalise(&self, l: &mut Lanes) -> bool {
        let c = &self.sink.caps;
        self.pattern(if c[0] >= 0x14 && self.sor.chip.0 >= 0x110 && c[3] & 0x80 != 0 {
            4
        } else if c[0] >= 0x12 && c[2] & 0x40 != 0 {
            3
        } else {
            2
        });
        for tries in 0..6 {
            if tries > 0 && !self.drive(l) || !self.sense(l, self.sink.wait_us(400)) {
                return false;
            }
            let lane = |i: usize| l.status[i / 2] >> (4 * (i & 1)) & 7;
            if (0..l.count).any(|i| lane(i) & 1 == 0) {
                return false;
            }
            if l.status[2] & 1 != 0 && (0..l.count).all(|i| lane(i) == 7) {
                return true;
            }
        }
        false
    }
}
