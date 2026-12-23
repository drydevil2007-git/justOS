//! The display engine against a card made of rules: registers that answer as
//! the headers say they do, a video BIOS with two small programs, one
//! DisplayPort and one HDMI monitor. It proves the order and the numbers, not
//! that a real card likes them.

use crate::atom::Card;
use crate::dcn::{counts, delivery, divider, Dcn, Memory, Surface};
use crate::dcn_out::{avi_frame, links, Kind};
use crate::dcn_regs::{self as regs, Version};
use crate::dmub::{self, Dmub, Firmware, Ram};
use crate::monitor::Timing;
use crate::mst_fake::{Hub, Thing};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

const BASE: [u32; 5] = [0x12, 0xC0, 0x34C0, 0x9000, 0x0240_3C00];
/// Where the BIOS's programs leave their parameters.
const TRANSMITTER: u32 = 0xf000;
const CLOCK: u32 = 0xf010;
const STREAM: u32 = 0xf020;
const CRTC: u32 = 0xf030;
const TIMING: u32 = 0xf040;
const GATE: u32 = 0xf050;

const HD: Timing = Timing { clock_khz: 148_500, h: [1920, 2008, 2052, 2200], v: [1080, 1084, 1089, 1125], hsync_positive: true, vsync_positive: true };

struct State {
    v: &'static Version,
    mem: HashMap<u32, u32>,
    names: HashMap<u32, (usize, usize)>,
    us: u64,
    dpcd: Vec<u8>,
    /// What the AUX and the I2C engines hold.
    aux: Vec<u8>,
    aux_at: usize,
    edid_at: usize,
    i2c: Vec<u8>,
    i2c_at: usize,
    /// Which hot plug pins are high.
    hpd: [bool; 6],
    /// The transmitter's and the clock's calls: PHY, action, mode, lanes, 10 kHz.
    calls: Vec<(u32, u32, u32, u32, u32)>,
    clocks: Vec<[u32; 3]>,
    /// The clock's source and the hot plug pin of the transmitters lit in the
    /// older form.
    configs: HashMap<u32, u32>,
    /// The front ends' set-ups, and the timings, by timing generator.
    streams: Vec<[u32; 3]>,
    timings: HashMap<u32, [u32; 5]>,
    on: HashSet<u32>,
    /// The fastest rate at which the monitor trains.
    trains: u32,
    scdc: Option<u8>,
    /// The display microcontroller's memory, and the commands it ran.
    ram: Shared,
    dmub: Vec<u32>,
    /// The endpoints' registers, by endpoint and index.
    endpoints: HashMap<(usize, u32), u32>,
    /// What is in the DisplayPort connector, if not a monitor.
    hub: Option<Rc<Hub>>,
}

#[derive(Clone)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Ram for Shared {
    fn put(&mut self, at: u64, bytes: &[u8]) {
        self.0.lock().unwrap()[at as usize..][..bytes.len()].copy_from_slice(bytes);
    }
    fn zero(&mut self, at: u64, len: u64) {
        self.0.lock().unwrap()[at as usize..][..len as usize].fill(0);
    }
    fn get32(&mut self, at: u64) -> u32 {
        u32::from_le_bytes(self.0.lock().unwrap()[at as usize..][..4].try_into().unwrap())
    }
    fn flush(&mut self) {}
}

/// Where the GPU sees that memory.
const DMUB: u64 = 0x80_0100_0000;

#[derive(Clone)]
struct Fake(Rc<RefCell<State>>);

fn edid(hdmi: bool) -> Vec<u8> {
    let mut e = vec![0u8; 256];
    e[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
    e[18] = 1;
    e[19] = 4;
    e[20] = 0xa5;
    let (hb, vb) = (280u32, 45u32);
    let d = &mut e[54..72];
    d[..2].copy_from_slice(&14850u16.to_le_bytes());
    d[2] = 1920u32 as u8;
    d[3] = hb as u8;
    d[4] = (1920 >> 8 << 4 | hb >> 8) as u8;
    d[5] = 1080u32 as u8;
    d[6] = vb as u8;
    d[7] = (1080 >> 8 << 4 | vb >> 8) as u8;
    d[8] = 88;
    d[9] = 44;
    d[10] = 4 << 4 | 5;
    d[17] = 0x1e;
    e[8..12].copy_from_slice(&[0x10, 0xac, 0x34, 0x12]);
    e[72..77].copy_from_slice(&[0, 0, 0, 0xfc, 0]);
    e[77..90].copy_from_slice(b"Loud one\n    ");
    // CTA extension: 2 and 6 channels of LPCM up to 48 kHz and AC-3, 5.1 speakers;
    // HDMI's identifier.
    e[126] = 1;
    let blocks = [0x29, 0x09, 7, 1, 0x0d, 7, 7, 0x15, 7, 80, 0x83, 0x0f, 0, 0, 0x65, 3, 12, 0, 0x10, 0];
    let n = if hdmi { 20 } else { 14 };
    e[128..132].copy_from_slice(&[2, 3, 4 + n as u8, 1 << 6]);
    e[132..132 + n].copy_from_slice(&blocks[..n]);
    for b in 0..2 {
        let sum = e[b * 128..b * 128 + 127].iter().fold(0u8, |a, x| a.wrapping_add(*x));
        e[b * 128 + 127] = sum.wrapping_neg();
    }
    e
}

impl State {
    fn at(&self, r: usize, n: usize) -> u32 {
        let v = self.v.regs[r][n];
        BASE[(v >> 24) as usize] + (v & 0xff_ffff)
    }
    fn f(&self, r: usize, n: usize, f: usize) -> u32 {
        if self.v.regs[r].get(n).is_none_or(|x| *x == 0) {
            return 0;
        }
        let (s, w) = (self.v.fields[f] & 0xff, self.v.fields[f] >> 8);
        (self.mem.get(&self.at(r, n)).copied().unwrap_or(0) as u64 >> s & ((1u64 << w) - 1)) as u32
    }
    fn set(&mut self, r: usize, n: usize, f: usize, v: u32) {
        // A register this engine lacks.
        if self.v.regs[r].get(n).is_none_or(|x| *x == 0) {
            return;
        }
        let (s, w) = (self.v.fields[f] & 0xff, self.v.fields[f] >> 8);
        let a = self.at(r, n);
        let m = (((1u64 << w) - 1) << s) as u32;
        let old = self.mem.get(&a).copied().unwrap_or(0);
        self.mem.insert(a, old & !m | v << s & m);
    }

    fn dmub_runs(&self) -> bool {
        self.f(regs::DMCUB_CNTL::REG, 0, regs::DMCUB_CNTL::DMCUB_ENABLE) == 1 && self.f(regs::DMCUB_CNTL2::REG, 0, regs::DMCUB_CNTL2::DMCUB_SOFT_RESET) == 0
    }

    /// The microcontroller carries out what is new in its ring.
    fn dmub_go(&mut self) {
        // The ring through the window it lies in.
        let word = |s: &State, r: usize, n: usize| s.mem[&s.at(r, n)];
        let ring = word(self, regs::DMCUB_INBOX1_BASE_ADDRESS::REG, 0);
        let (base, top) = (word(self, regs::DMCUB_REGION3_CW0_BASE_ADDRESS::REG, 4), word(self, regs::DMCUB_REGION3_CW0_TOP_ADDRESS::REG, 4));
        let size = word(self, regs::DMCUB_INBOX1_SIZE::REG, 0);
        assert!(top >> 31 == 1 && ring >= base && ring + size <= top & !(1 << 31));
        let at = word(self, regs::DMCUB_REGION3_CW0_OFFSET::REG, 4) as u64 | (word(self, regs::DMCUB_REGION3_CW0_OFFSET_HIGH::REG, 4) as u64) << 32;
        let at = at - DMUB + (ring - base) as u64;
        let end = word(self, regs::DMCUB_INBOX1_WPTR::REG, 0);
        let mut tail = word(self, regs::DMCUB_INBOX1_RPTR::REG, 0);
        while tail != end {
            let mut ram = self.ram.clone();
            let w: Vec<u32> = (0..16).map(|i| ram.get32(at + tail as u64 + i * 4)).collect();
            let (sub, bytes) = (w[0] >> 8 & 0xff, w[0] >> 24);
            assert_eq!(w[0] & 0xff, 128);
            self.dmub.push(sub);
            match (sub, bytes) {
                (1, 60) => self.transmitter(w[1], w[2]),
                (2, 16) => self.clocks.push([w[1], w[2], w[3]]),
                (15, 8) => {}
                // USB data on half of the cable.
                (26, 4) => ram.put(at + tail as u64 + 4, &[w[1] as u8, 1, 0, 0]),
                _ => panic!("command {sub} of {bytes} bytes"),
            }
            tail = (tail + 64) % size;
        }
        self.set(regs::DMCUB_INBOX1_RPTR::REG, 0, regs::DMCUB_INBOX1_RPTR::DMCUB_INBOX1_RPTR, end);
    }

    fn transmitter(&mut self, p: u32, clock: u32) {
        let (phy, action) = (p & 0xff, p >> 8 & 0xff);
        match action {
            0 => {
                assert!(phy != 0 || !self.hpd[0] || !self.hub.as_ref().is_some_and(|h| h.streams()) || self.rows().is_empty(), "transmitter off with a hub's pictures on");
                self.on.remove(&phy);
            }
            1 => drop(self.on.insert(phy)),
            _ => {}
        }
        self.calls.push((phy, action, p >> 16 & 0xff, p >> 24, clock));
    }

    /// The first link's table of slots: front end, how many.
    fn rows(&self) -> Vec<(u32, u32)> {
        use regs::{DP0_DP_MSE_SAT0 as A, DP0_DP_MSE_SAT1 as B};
        let all = [
            (A::REG, A::DP_MSE_SAT_SRC0, A::DP_MSE_SAT_SLOT_COUNT0),
            (A::REG, A::DP_MSE_SAT_SRC1, A::DP_MSE_SAT_SLOT_COUNT1),
            (B::REG, B::DP_MSE_SAT_SRC2, B::DP_MSE_SAT_SLOT_COUNT2),
            (B::REG, B::DP_MSE_SAT_SRC3, B::DP_MSE_SAT_SLOT_COUNT3),
        ];
        let mut rows: Vec<_> = all.iter().map(|x| (self.f(x.0, 0, x.1), self.f(x.0, 0, x.2))).collect();
        while rows.last() == Some(&(0, 0)) {
            rows.pop();
        }
        assert!(rows.iter().all(|r| r.1 != 0), "a hole in the table: {rows:?}");
        rows
    }

    /// A link encoder's mode, wherever this engine has it.
    fn mode(&self, phy: usize) -> u32 {
        use regs::{DIG0_DIG_BE_CLK_CNTL as K, DIG0_DIG_BE_CNTL as B};
        self.f(B::REG, phy, B::DIG_MODE) + self.f(K::REG, phy, K::DIG_BE_MODE)
    }

    /// DCN 3.5: whether both ends of a link have their clocks and agree.
    fn joined(&self, front: usize, phy: usize) {
        use regs::{DIG0_DIG_BE_CLK_CNTL as K, DIG0_DIG_FE_CLK_CNTL as F, DIG0_DIG_FE_EN_CNTL as E, DIG0_STREAM_MAPPER_CONTROL as M, SYMCLKA_CLOCK_ENABLE as C};
        if self.v.name != "3.5.0" {
            return;
        }
        assert_eq!((self.f(F::REG, front, F::DIG_FE_MODE), self.f(K::REG, phy, K::DIG_BE_CLK_EN)), (self.mode(phy), 1));
        assert_eq!((self.f(F::REG, front, F::DIG_FE_CLK_EN), self.f(E::REG, front, E::DIG_FE_ENABLE)), (1, 1));
        assert_eq!((self.f(C::REG, front, C::SYMCLKA_FE_EN), self.f(C::REG, front, C::SYMCLKA_FE_SRC_SEL)), (1, phy as u32));
        assert_eq!((self.f(C::REG, phy, C::SYMCLKA_CLOCK_ENABLE), self.f(M::REG, front, M::DIG_STREAM_LINK_TARGET)), (1, phy as u32));
    }

    /// DCN 3.5: the front ends that run.
    fn awake(&self) -> usize {
        use regs::{DIG0_DIG_FE_CLK_CNTL as F, DIG0_DIG_FE_EN_CNTL as E, SYMCLKA_CLOCK_ENABLE as C};
        let mut n = 0;
        for f in 0..5 {
            let on = self.f(F::REG, f, F::DIG_FE_CLK_EN);
            assert_eq!((self.f(E::REG, f, E::DIG_FE_ENABLE), self.f(C::REG, f, C::SYMCLKA_FE_EN)), (on, on), "front end {f}");
            n += on as usize;
        }
        n
    }

    /// The front ends that feed a link encoder.
    fn fronts(&self, back: usize) -> u32 {
        self.f(regs::DIG0_DIG_BE_CNTL::REG, back, regs::DIG0_DIG_BE_CNTL::DIG_FE_SOURCE_SELECT)
    }

    /// The link encoder a front end feeds.
    fn back(&self, front: usize) -> usize {
        let all: Vec<usize> = (0..6).filter(|&n| self.fronts(n) >> front & 1 == 1).collect();
        assert_eq!(all.len(), 1, "front end {front} feeds {all:?}");
        all[0]
    }

    /// The DPCD as the monitor has it.
    fn dpcd_read(&self, a: usize) -> u8 {
        let lanes = (self.dpcd[0x101] & 7) as usize;
        let rate = self.dpcd[0x100] as u32 * 27_000;
        let phy = 0;
        let wire = self.f(regs::DP0_DP_DPHY_TRAINING_PATTERN_SEL::REG, phy, regs::DP0_DP_DPHY_TRAINING_PATTERN_SEL::DPHY_TRAINING_PATTERN_SEL);
        let sent = self.dpcd[0x102] & 7;
        // The lanes lock from the level 1 on, if the link is lit as told.
        let powered = self.on.contains(&0);
        let locked = |l: usize| l < lanes && powered && self.dpcd[0x103 + l] & 3 >= 1 && rate <= self.trains;
        let same = sent as u32 == wire + 1 || sent == 7 && wire == 3 || sent == 0;
        let symbols = same && (sent == 0 || sent >= 2);
        match a {
            0x202 | 0x203 => (0..2).fold(0, |v, i| {
                let l = (a - 0x202) * 2 + i;
                v | if locked(l) { if symbols { 7 } else { 1 } } else { 0 } << (4 * i)
            }),
            0x204 => symbols as u8,
            0x206 | 0x207 => 0x11,
            _ => self.dpcd[a],
        }
    }

    fn aux_go(&mut self) {
        let m = core::mem::take(&mut self.aux);
        self.aux_at = 0;
        let cmd = m[0] >> 4;
        let a = (m[0] as usize & 0xf) << 16 | (m[1] as usize) << 8 | m[2] as usize;
        let size = m.get(3).map_or(0, |n| *n as usize + 1);
        let mut reply = vec![0u8];
        if let Some(h) = self.hub.clone() {
            let st: Vec<u8> = (0x202..0x205).map(|a| self.dpcd_read(a)).collect();
            match cmd {
                9 if (0x202..0x208).contains(&a) => reply.extend((a..a + size).map(|x| self.dpcd_read(x))),
                9 => {
                    h.wr(0x202, &st);
                    let mut b = vec![0; size];
                    // Silence is a refusal here.
                    if h.rd(a as u32, &mut b) { reply.extend(b) } else { reply[0] = 0x10 }
                }
                8 => {
                    if a + size <= 0x1000 {
                        self.dpcd[a..a + size].copy_from_slice(&m[4..]);
                    }
                    if !h.wr(a as u32, &m[4..]) {
                        reply[0] = 0x10;
                    }
                }
                4 => self.edid_at = m[4] as usize,
                5 => {
                    assert!(!h.streams(), "a hub with several pictures asked for one description");
                    reply.extend_from_slice(&h.first()[self.edid_at..self.edid_at + size]);
                    self.edid_at += size;
                }
                _ => {}
            }
            self.aux = reply;
            return;
        }
        match cmd {
            9 => reply.extend((a..a + size).map(|x| self.dpcd_read(x))),
            8 => {
                assert_eq!(m.len(), 4 + size);
                self.dpcd[a..a + size].copy_from_slice(&m[4..]);
            }
            4 => self.edid_at = m[4] as usize,
            5 => {
                let e = edid(false);
                reply.extend_from_slice(&e[self.edid_at..self.edid_at + size]);
                self.edid_at += size;
            }
            1 => {}
            _ => panic!("AUX command {cmd}"),
        }
        self.aux = reply;
    }

    fn i2c_go(&mut self) {
        let m = core::mem::take(&mut self.i2c);
        let count = |s: &State, n| s.f(regs::DC_I2C_TRANSACTION0::REG, n, regs::DC_I2C_TRANSACTION0::DC_I2C_COUNT0) as usize;
        let two = self.f(regs::DC_I2C_CONTROL::REG, 0, regs::DC_I2C_CONTROL::DC_I2C_TRANSACTION_COUNT) == 1;
        let line = self.f(regs::DC_I2C_CONTROL::REG, 0, regs::DC_I2C_CONTROL::DC_I2C_DDC_SELECT);
        assert_eq!(line, 1, "the HDMI connector's line");
        let mut out = m.clone();
        if m[0] == 0xa0 {
            assert_eq!((count(self, 0), two, m.len(), m[2]), (1, true, 3, 0xa1));
            let from = m[1] as usize;
            out.extend_from_slice(&edid(true)[from..from + count(self, 1)]);
        } else {
            assert_eq!((m[0], m[1], two, count(self, 0)), (0xa8, 0x20, false, 2));
            self.scdc = Some(m[2]);
        }
        self.i2c = out;
        self.set(regs::DC_I2C_SW_STATUS::REG, 0, regs::DC_I2C_SW_STATUS::DC_I2C_SW_DONE, 1);
    }
}

impl Card for Fake {
    fn read(&mut self, a: u32) -> u32 {
        let mut s = self.0.borrow_mut();
        let s = &mut *s;
        let &(r, n) = s.names.get(&a).unwrap_or_else(|| panic!("read of an unknown register {a:#x}"));
        match r {
            regs::AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_DATA::REG => {
                let index = s.mem[&s.at(regs::AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_INDEX::REG, n)];
                return s.endpoints.get(&(n, index)).copied().unwrap_or(0);
            }
            regs::OTG0_OTG_STATUS::REG => {
                let v = s.f(r, n, regs::OTG0_OTG_STATUS::OTG_V_BLANK);
                s.set(r, n, regs::OTG0_OTG_STATUS::OTG_V_BLANK, v ^ 1);
            }
            regs::CRTC0_CRTC_STATUS::REG => {
                let v = s.f(r, n, regs::CRTC0_CRTC_STATUS::CRTC_V_BLANK);
                s.set(r, n, regs::CRTC0_CRTC_STATUS::CRTC_V_BLANK, v ^ 1);
            }
            regs::PIPE0_DMIF_BUFFER_CONTROL::REG => s.set(r, n, regs::PIPE0_DMIF_BUFFER_CONTROL::DMIF_BUFFERS_ALLOCATION_COMPLETED, 1),
            regs::OTG0_OTG_CLOCK_CONTROL::REG => {
                use regs::OTG0_OTG_CLOCK_CONTROL as R;
                let on = s.f(r, n, R::OTG_CLOCK_EN);
                s.set(r, n, R::OTG_CLOCK_ON, on);
                let busy = s.f(regs::OTG0_OTG_CONTROL::REG, n, regs::OTG0_OTG_CONTROL::OTG_MASTER_EN);
                s.set(r, n, R::OTG_BUSY, busy);
            }
            regs::ODM0_OPTC_INPUT_CLOCK_CONTROL::REG => {
                use regs::ODM0_OPTC_INPUT_CLOCK_CONTROL as R;
                let on = s.f(r, n, R::OPTC_INPUT_CLK_EN);
                s.set(r, n, R::OPTC_INPUT_CLK_ON, on);
            }
            regs::OTG0_OTG_MASTER_UPDATE_LOCK::REG => {
                use regs::OTG0_OTG_MASTER_UPDATE_LOCK as R;
                let on = s.f(r, n, R::OTG_MASTER_UPDATE_LOCK);
                s.set(r, n, R::UPDATE_LOCK_STATUS, on);
            }
            regs::DOMAIN0_PG_STATUS::REG => {
                use regs::{DOMAIN0_PG_CONFIG as C, DOMAIN0_PG_STATUS as R};
                let (gate, status) = if s.v.name >= "3.1" { (C::DOMAIN_POWER_GATE, R::DOMAIN_PGFSM_PWR_STATUS) } else { (C::DOMAIN0_POWER_GATE, R::DOMAIN0_PGFSM_PWR_STATUS) };
                if s.v.name == "3.5.0" {
                    assert_eq!(s.f(regs::DC_IP_REQUEST_CNTL::REG, 0, regs::DC_IP_REQUEST_CNTL::IP_REQUEST_EN), 1);
                }
                let off = s.f(C::REG, n, gate);
                s.set(r, n, status, off * 2);
            }
            regs::DMCUB_SCRATCH0::REG if n == 0 => {
                let ready = if s.dmub_runs() { 3 } else { 0 };
                s.set(r, 0, regs::DMCUB_SCRATCH0::DMCUB_SCRATCH0, ready);
            }
            regs::DCHUBBUB_DET0_CTRL::REG => {
                use regs::DCHUBBUB_DET0_CTRL as R;
                let size = s.f(r, n, R::DET0_SIZE);
                s.set(r, n, R::DET0_SIZE_CURRENT, size);
            }
            regs::DCHUBBUB_COMPBUF_CTRL::REG => {
                use regs::DCHUBBUB_COMPBUF_CTRL as R;
                let size = s.f(r, n, R::COMPBUF_SIZE);
                s.set(r, n, R::COMPBUF_SIZE_CURRENT, size);
            }
            regs::DIG0_DIG_FIFO_CTRL0::REG => {
                use regs::DIG0_DIG_FIFO_CTRL0 as R;
                let reset = s.f(r, n, R::DIG_FIFO_RESET);
                s.set(r, n, R::DIG_FIFO_RESET_DONE, reset);
            }
            regs::HUBP0_DCHUBP_CNTL::REG => {
                use regs::HUBP0_DCHUBP_CNTL as R;
                let blank = s.f(r, n, R::HUBP_BLANK_EN);
                s.set(r, n, R::HUBP_NO_OUTSTANDING_REQ, blank);
            }
            regs::DP0_DP_VID_STREAM_CNTL::REG => {
                use regs::DP0_DP_VID_STREAM_CNTL as R;
                let on = s.f(r, n, R::DP_VID_STREAM_ENABLE);
                s.set(r, n, R::DP_VID_STREAM_STATUS, on);
            }
            regs::HPD0_DC_HPD_INT_STATUS::REG => {
                let on = s.hpd[n] as u32;
                s.set(r, n, regs::HPD0_DC_HPD_INT_STATUS::DC_HPD_SENSE, on);
            }
            regs::DP_AUX0_AUX_CONTROL::REG => {
                use regs::DP_AUX0_AUX_CONTROL as R;
                let v = s.f(r, n, R::AUX_RESET);
                s.set(r, n, R::AUX_RESET_DONE, v);
            }
            regs::DP_AUX0_AUX_ARB_CONTROL::REG => {
                use regs::DP_AUX0_AUX_ARB_CONTROL as R;
                let v = s.f(r, n, R::AUX_SW_USE_AUX_REG_REQ);
                s.set(r, n, R::AUX_REG_RW_CNTL_STATUS, v);
            }
            regs::DP_AUX0_AUX_SW_DATA::REG => {
                assert_eq!(n, 0, "the DisplayPort connector's line");
                let v = s.aux.get(s.aux_at).copied().unwrap_or(0);
                // The first byte is the reply's code, in its high half.
                s.aux_at += 1;
                s.set(r, n, regs::DP_AUX0_AUX_SW_DATA::AUX_SW_DATA, v as u32);
            }
            regs::DC_I2C_DATA::REG => {
                let v = s.i2c.get(s.i2c_at).copied().unwrap_or(0);
                s.i2c_at += 1;
                s.set(r, n, regs::DC_I2C_DATA::DC_I2C_DATA, v as u32);
            }
            _ => {}
        }
        s.mem.get(&a).copied().unwrap_or(0)
    }

    fn write(&mut self, a: u32, v: u32) {
        let mut s = self.0.borrow_mut();
        let s = &mut *s;
        s.mem.insert(a, v);
        if let Some(&(regs::AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_DATA::REG, n)) = s.names.get(&a) {
            let index = s.mem[&s.at(regs::AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_INDEX::REG, n)];
            assert_eq!(index >> 8, (s.v.name == "DCE 6.0") as u32);
            let (index, open) = (index & 0xff, |s: &State| s.endpoints.get(&(n, 0x54)).is_some_and(|v| v & 1 == 1));
            assert!(index == 0x54 || open(s), "endpoint {n} is asleep");
            s.endpoints.insert((n, index), v);
        }
        if (TRANSMITTER..TRANSMITTER + 3).contains(&a) {
            if a == TRANSMITTER + 2 && s.v.name == "DCE 6.0" {
                // The form before those, which does not name the mode.
                let (p, q) = (s.mem[&TRANSMITTER], s.mem[&(TRANSMITTER + 1)]);
                let (config, action) = (p >> 16 & 0xff, p >> 24);
                let phy = config >> 6 << 1 | config >> 2 & 1;
                if action == 1 {
                    assert_eq!(config >> 3 & 1, s.fronts(phy as usize).trailing_zeros() & 1, "the wrong source");
                    s.configs.insert(phy, config);
                }
                let mode = if action == 11 { p >> 8 & 0xff } else { 0 };
                s.transmitter(phy | action << 8 | mode << 16 | (q & 0xff) << 24, p & 0xffff);
            } else if a == TRANSMITTER + 2 && shared_plls(s.v) {
                let (p, q) = (s.mem[&TRANSMITTER], s.mem[&(TRANSMITTER + 1)]);
                let (phy, action) = (p >> 16 & 0xff, p >> 24);
                if action == 1 {
                    let source = if s.v.name == "DCE 8.0" { s.fronts(phy as usize) } else { 0 };
                    assert_eq!(v & 0xff, source, "the wrong source");
                    s.configs.insert(phy, q >> 24 | (v & 0xff) << 8);
                }
                let mode = if v >> 8 != 0 { v >> 8 } else { q >> 16 & 0xff };
                s.transmitter(phy | action << 8 | mode << 16 | (q & 0xff) << 24, p & 0xffff);
            } else if a == TRANSMITTER + 2 {
                let (p, clock) = (s.mem[&TRANSMITTER], s.mem[&(TRANSMITTER + 1)]);
                s.transmitter(p, clock);
            }
            return;
        }
        if (CLOCK..CLOCK + 4).contains(&a) {
            if a == CLOCK + 2 + shared_plls(s.v) as u32 {
                s.clocks.push([s.mem[&CLOCK], s.mem[&(CLOCK + 1)], s.mem[&(CLOCK + 2)]]);
            }
            return;
        }
        if (STREAM..=GATE + 1).contains(&a) {
            let word = |s: &State, a: u32| s.mem[&a];
            use regs::{CRTC0_CRTC_BLANK_CONTROL as B, CRTC0_CRTC_CONTROL as R};
            if a == STREAM + 2 {
                s.streams.push([word(s, STREAM), word(s, STREAM + 1), v]);
            } else if a == CRTC {
                let (n, on) = ((v & 0xff) as usize, v >> 8);
                if on == 1 {
                    assert!(s.timings.contains_key(&(n as u32)));
                    assert_eq!(s.f(B::REG, n, B::CRTC_BLANK_DATA_EN), 1, "a controller starts black");
                }
                s.set(R::REG, n, R::CRTC_MASTER_EN, on);
                s.set(R::REG, n, R::CRTC_CURRENT_MASTER_EN_STATE, on);
            } else if a == TIMING + 5 {
                assert_eq!(s.f(R::REG, v as usize, R::CRTC_MASTER_EN), 0);
                assert_eq!(s.f(B::REG, v as usize, B::CRTC_BLANK_DATA_EN), 1);
                let t = core::array::from_fn(|i| word(s, TIMING + i as u32));
                s.timings.insert(v, t);
            }
            return;
        }
        let &(r, n) = s.names.get(&a).unwrap_or_else(|| panic!("write to an unknown register {a:#x}"));
        match r {
            regs::DP_AUX0_AUX_SW_DATA::REG => {
                use regs::DP_AUX0_AUX_SW_DATA as R;
                if s.f(r, n, R::AUX_SW_DATA_RW) == 0 {
                    if s.f(r, n, R::AUX_SW_AUTOINCREMENT_DISABLE) == 1 {
                        s.aux.clear();
                    }
                    let b = s.f(r, n, R::AUX_SW_DATA) as u8;
                    s.aux.push(b);
                } else {
                    s.aux_at = 0;
                }
            }
            regs::DP_AUX0_AUX_SW_CONTROL::REG => {
                use regs::DP_AUX0_AUX_SW_CONTROL as R;
                if s.f(r, n, R::AUX_SW_GO) == 1 {
                    assert_eq!(s.f(r, n, R::AUX_SW_WR_BYTES) as usize, s.aux.len());
                    s.set(r, n, R::AUX_SW_GO, 0);
                    s.aux_go();
                    use regs::DP_AUX0_AUX_SW_STATUS as T;
                    s.set(T::REG, n, T::AUX_SW_DONE, 1);
                    let len = s.aux.len() as u32;
                    s.set(T::REG, n, T::AUX_SW_REPLY_BYTE_COUNT, len);
                }
            }
            regs::DP_AUX0_AUX_INTERRUPT_CONTROL::REG => {
                use regs::DP_AUX0_AUX_SW_STATUS as T;
                s.set(T::REG, n, T::AUX_SW_DONE, 0);
            }
            regs::DC_I2C_DATA::REG => {
                use regs::DC_I2C_DATA as R;
                if s.f(r, n, R::DC_I2C_DATA_RW) == 1 {
                    s.i2c_at = s.f(r, n, R::DC_I2C_INDEX) as usize;
                } else {
                    if s.f(r, n, R::DC_I2C_INDEX_WRITE) == 1 {
                        s.i2c.clear();
                    }
                    let b = s.f(r, n, R::DC_I2C_DATA) as u8;
                    s.i2c.push(b);
                }
            }
            regs::DC_I2C_CONTROL::REG => {
                use regs::DC_I2C_CONTROL as R;
                if s.f(r, n, R::DC_I2C_SW_STATUS_RESET) == 1 {
                    s.set(regs::DC_I2C_SW_STATUS::REG, 0, regs::DC_I2C_SW_STATUS::DC_I2C_SW_DONE, 0);
                }
                if s.f(r, n, R::DC_I2C_GO) == 1 {
                    s.set(r, n, R::DC_I2C_GO, 0);
                    s.i2c_go();
                }
            }
            regs::DMCUB_INBOX1_WPTR::REG if s.dmub_runs() => s.dmub_go(),
            regs::DMCUB_GPINT_DATAIN1::REG if v >> 28 == 1 && s.dmub_runs() => {
                assert_eq!(v, 0x1002_0000);
                s.mem.insert(a, v & 0x0fff_ffff);
                s.set(regs::DMCUB_SCRATCH0::REG, 7, regs::DMCUB_SCRATCH0::DMCUB_SCRATCH0, 0xdead_dead);
                s.set(regs::DMCUB_CNTL::REG, 0, regs::DMCUB_CNTL::DMCUB_PWAIT_MODE_STATUS, 1);
            }
            regs::DP0_DP_VID_STREAM_CNTL::REG => {
                use regs::DP0_DP_VID_STREAM_CNTL as R;
                if s.f(r, n, R::DP_VID_STREAM_ENABLE) == 1 {
                    let l = regs::DP0_DP_LINK_CNTL::REG;
                    let phy = s.back(n);
                    if s.mode(phy) == 5 {
                        assert!(s.rows().iter().any(|r| r.0 == n as u32), "a picture without slots");
                    }
                    assert_eq!(s.f(l, phy, regs::DP0_DP_LINK_CNTL::DP_LINK_TRAINING_COMPLETE), 1, "picture before the link");
                }
            }
            regs::DP0_DP_MSE_SAT_UPDATE::REG => {
                use regs::DP0_DP_MSE_SAT_UPDATE as R;
                assert_eq!((n, s.f(r, n, R::DP_MSE_SAT_UPDATE)), (0, 1));
                s.set(r, n, R::DP_MSE_SAT_UPDATE, 0);
                let rows = s.rows();
                assert!(rows.iter().all(|r| s.back(r.0 as usize) == 0));
                if let (Some(h), true) = (&s.hub, s.hpd[0]) {
                    h.change_over(&rows.iter().map(|r| r.1).collect::<Vec<_>>());
                }
            }
            _ => {}
        }
    }

    fn delay_us(&mut self, us: u32) {
        self.0.borrow_mut().us += us as u64;
    }
    fn now_ms(&mut self) -> u64 {
        self.0.borrow().us / 1000
    }
}

fn bios(ddc: [u32; 2], hpd: u32) -> Vec<u8> {
    let mut b = vec![0u8; 4096];
    fn put(b: &mut [u8], at: usize, v: &[u8]) {
        b[at..at + v.len()].copy_from_slice(v)
    }
    let half = |v: usize| (v as u16).to_le_bytes();
    put(&mut b, 0, &[0x55, 0xaa, 8]);
    put(&mut b, 0x48, &half(0x100));
    put(&mut b, 0x104, b"ATOM");
    put(&mut b, 0x11e, &half(0x200));
    put(&mut b, 0x120, &half(0x300));
    // Two programs: parameters to registers, end.
    let programs = [(76usize, 0x400usize, 6u8, TRANSMITTER, 3u8), (12, 0x440, 7, CLOCK, 3), (4, 0x480, 5, STREAM, 3), (35, 0x4a0, 1, CRTC, 1), (49, 0x4c0, 3, TIMING, 6)];
    for (index, at, rev, to, n) in programs {
        put(&mut b, 0x204 + index * 2, &half(at));
        put(&mut b, at, &[7 + n * 5, 0, 1, rev, 0, 24]);
        for i in 0..n {
            let [lo, hi] = ((to + i as u32) as u16).to_le_bytes();
            put(&mut b, at + 6 + i as usize * 5, &[1, 1, lo, hi, i]);
        }
        b[at + 6 + n as usize * 5] = 91;
    }
    // Clocks.
    put(&mut b, 0x304 + 27 * 2, &half(0x500));
    put(&mut b, 0x500, &[64, 0, 4, 4]);
    put(&mut b, 0x500 + 12, &10_000u16.to_le_bytes());
    put(&mut b, 0x500 + 48, &365_000u32.to_le_bytes());
    put(&mut b, 0x500 + 52, &73_000u32.to_le_bytes());
    // Pins: two lines, two hot plugs.
    put(&mut b, 0x304 + 12 * 2, &half(0x600));
    put(&mut b, 0x600, &[4 + 32, 0, 2, 1]);
    for (i, (reg, shift, id)) in [(ddc[0], 0u8, 0x90u8), (ddc[1], 0, 0x91), (hpd, 0, 1), (hpd, 8, 2)].into_iter().enumerate() {
        put(&mut b, 0x604 + i * 8, &reg.to_le_bytes());
        put(&mut b, 0x608 + i * 8, &[shift, 0, id, 0]);
    }
    // DisplayPort on PHY A, HDMI on PHY B.
    put(&mut b, 0x304 + 22 * 2, &half(0x700));
    put(&mut b, 0x700, &[200, 0, 1, 4, 0, 0, 2]);
    for (i, (connector, encoder)) in [(0x3113u16, 0x211eu16), (0x310c, 0x221e)].into_iter().enumerate() {
        let at = 0x708 + i * 16;
        let recs = 0x40 + i * 0x20;
        put(&mut b, at, &connector.to_le_bytes());
        put(&mut b, at + 2, &half(recs));
        put(&mut b, at + 4, &encoder.to_le_bytes());
        put(&mut b, at + 8, &half(recs + 0x10));
        put(&mut b, at + 12, &[8, 0]);
        put(&mut b, 0x700 + recs, &[1, 4, 0x90 + i as u8, 0, 2, 4, 1 + i as u8, 0, 0xff, 0]);
        put(&mut b, 0x700 + recs + 0x10, &[20, 6, 15, 0, 0, 0, 0xff, 0]);
    }
    b
}

/// The same video BIOS as cards before Vega have it.
fn older(v: &Version, b: &mut [u8], ddc: [u32; 2], hpd: u32) {
    fn put(b: &mut [u8], at: usize, v: &[u16]) {
        for (i, v) in v.iter().enumerate() {
            b[at + i * 2..][..2].copy_from_slice(&v.to_le_bytes());
        }
    }
    b[0x304 + 27 * 2..][..2].fill(0);
    b[0x500..0x800].fill(0);
    // Power gating.
    put(b, 0x204 + 13 * 2, &[0x4f0]);
    b[0x4f0..][..12].copy_from_slice(&[12, 0, 2, 1, 0, 4, 1, 1, GATE as u8, (GATE >> 8) as u8, 0, 91]);
    if shared_plls(v) {
        (b[0x403], b[0x483]) = (5, if matches!(v.name, "DCE 8.0" | "DCE 10.0") { 4 } else { 5 });
        b[0x440..][..27].copy_from_slice(&[27, 0, 1, 6, 0, 16, 1, 1, 0x10, 0xf0, 0, 1, 1, 0x11, 0xf0, 1, 1, 1, 0x12, 0xf0, 2, 1, 1, 0x13, 0xf0, 3, 91]);
        // The PLL gives what it is asked for: the clock without the rest.
        put(b, 0x204 + 17 * 2, &[0x800]);
        b[0x800..][..14].copy_from_slice(&[14, 0, 1, 3, 0, 8, 8, 5, 0, 0xff, 0xff, 0, 0, 91]);
        put(b, 0x204 + 65 * 2, &[0x820]);
        b[0x820..][..12].copy_from_slice(&[12, 0, 1, 3, 0, 8, 1, 1, (GATE + 1) as u8, (GATE >> 8) as u8, 0, 91]);
    }
    if v.name == "DCE 6.0" {
        (b[0x403], b[0x443], b[0x483]) = (4, 5, 4);
    }
    // Clocks, in units of 10 kHz.
    put(b, 0x304 + 4 * 2, &[0x500]);
    put(b, 0x500, &[100, 0x202]);
    put(b, 0x500 + 20, &[(365_000u32 & 0xffff) as u16, (365_000u32 >> 16) as u16]);
    put(b, 0x500 + 32, &[(300_000u32 & 0xffff) as u16, (300_000u32 >> 16) as u16]);
    put(b, 0x500 + 40, &[60_000]);
    put(b, 0x500 + 56, &[(150_000u32 & 0xffff) as u16, (150_000u32 >> 16) as u16]);
    put(b, 0x500 + 74, &[1_350, 2_700]);
    // DisplayPort's own clock: the oldest card here has none.
    put(b, 0x500 + 82, &[2_700, 0, if matches!(v.name, "DCE 8.0" | "DCE 10.0") { 0 } else { 10_000 }]);
    // I2C lines 1 and 2, hot plug pins.
    put(b, 0x304 + 10 * 2, &[0x580]);
    put(b, 0x580, &[4 + 27 * 3, 0x101]);
    put(b, 0x584 + 27 + 6, &[ddc[0] as u16]);
    put(b, 0x584 + 54 + 6, &[ddc[1] as u16]);
    put(b, 0x304 + 12 * 2, &[0x600]);
    put(b, 0x600, &[12, 0x101, hpd as u16, 1 << 8, hpd as u16, 8 | 2 << 8]);
    // Connectors at 0x20, encoders at 0x40, their sources and records after.
    put(b, 0x700, &[0x100, 0x301, 0, 0x20, 0, 0x40, 0, 0]);
    (b[0x720], b[0x740]) = (2, 2);
    for (i, (connector, encoder)) in [(0x3113u16, 0x211eu16), (0x310c, 0x221e)].into_iter().enumerate() {
        let (n, sources, records) = (i as u8, 0x60 + i as u16 * 4, 0x70 + i as u16 * 0x20);
        put(b, 0x724 + i * 8, &[connector, sources, records, 0]);
        put(b, 0x744 + i * 8, &[encoder, 0, records + 0x10, 0]);
        b[0x700 + sources as usize] = 1;
        b[0x700 + sources as usize + 1..][..2].copy_from_slice(&encoder.to_le_bytes());
        b[0x700 + records as usize..][..10].copy_from_slice(&[1, 4, 0x91 + n, 0, 2, 4, 1 + n, 0, 0xff, 0]);
        b[0x710 + records as usize..][..6].copy_from_slice(&[20, 4, 6, 0, 0xff, 0]);
    }
}

fn shared_plls(v: &Version) -> bool {
    matches!(v.name, "DCE 6.0" | "DCE 8.0" | "DCE 10.0" | "DCE 11.0")
}

fn before_vega(v: &Version) -> bool {
    old(v) && v.name != "DCE 12.0"
}

fn old(v: &Version) -> bool {
    v.name.starts_with("DCE")
}

/// With a microcontroller.
fn recent(v: &Version) -> bool {
    !old(v) && v.name >= "3.1"
}

fn card(v: &'static Version, trains: u32) -> (Fake, Result<Dcn<Fake>, String>) {
    card_with(v, trains, false, |_| {})
}

/// `muxed`, and `edit` for the video BIOS: only since DCN 3.1.
fn card_with(v: &'static Version, trains: u32, muxed: bool, edit: fn(&mut [u8])) -> (Fake, Result<Dcn<Fake>, String>) {
    card_on(v, trains, muxed, edit, None)
}

/// With `hub` in the DisplayPort connector.
fn card_on(v: &'static Version, trains: u32, muxed: bool, edit: fn(&mut [u8]), hub: Option<Rc<Hub>>) -> (Fake, Result<Dcn<Fake>, String>) {
    let mut names = HashMap::new();
    for (r, l) in v.regs.iter().enumerate() {
        for (n, &x) in l.iter().enumerate().filter(|x| *x.1 != 0) {
            let a = BASE[(x >> 24) as usize] + (x & 0xff_ffff);
            assert!(names.insert(a, (r, n)).is_none(), "{} has two names for {a:#x}", v.name);
        }
    }
    let mut dpcd = vec![0u8; 0x1000];
    // Revision 1.2, 5.4 Gbit/s, 4 lanes with enhanced framing and pattern 3.
    dpcd[..3].copy_from_slice(&[0x12, 0x14, 0xc4]);
    let mut s = State {
        v,
        mem: HashMap::new(),
        names,
        us: 0,
        dpcd,
        aux: Vec::new(),
        aux_at: 0,
        edid_at: 0,
        i2c: Vec::new(),
        i2c_at: 0,
        hpd: [true, true, false, false, false, false],
        calls: Vec::new(),
        clocks: Vec::new(),
        configs: HashMap::new(),
        streams: Vec::new(),
        timings: HashMap::new(),
        on: HashSet::from([0]),
        trains,
        scdc: None,
        ram: Shared(Arc::new(Mutex::new(vec![0xaa; dmub::MEMORY as usize]))),
        dmub: Vec::new(),
        // The first endpoint goes nowhere.
        endpoints: HashMap::from([((0, 0x56), 1 << 30)]),
        hub,
    };
    // The firmware lit the DisplayPort monitor with timing generator 0.
    use regs::*;
    s.set(DENTIST_DISPCLK_CNTL::REG, 0, DENTIST_DISPCLK_CNTL::DENTIST_DISPCLK_WDIVIDER, 24);
    s.set(DENTIST_DISPCLK_CNTL::REG, 0, DENTIST_DISPCLK_CNTL::DENTIST_DPPCLK_WDIVIDER, 24);
    s.set(DENTIST_DISPCLK_CNTL::REG, 0, DENTIST_DISPCLK_CNTL::DENTIST_DPREFCLK_WDIVIDER, 24);
    s.set(DCHUBBUB_GLOBAL_TIMER_CNTL::REG, 0, DCHUBBUB_GLOBAL_TIMER_CNTL::DCHUBBUB_GLOBAL_TIMER_REFDIV, 2);
    if old(v) {
        s.set(CRTC0_CRTC_CONTROL::REG, 0, CRTC0_CRTC_CONTROL::CRTC_MASTER_EN, 1);
    } else {
        s.set(OTG0_OTG_CONTROL::REG, 0, OTG0_OTG_CONTROL::OTG_MASTER_EN, 1);
    }
    s.set(DIG0_DIG_BE_EN_CNTL::REG, 0, DIG0_DIG_BE_EN_CNTL::DIG_ENABLE, 1);
    s.set(DIG0_DIG_BE_CLK_CNTL::REG, 0, DIG0_DIG_BE_CLK_CNTL::DIG_BE_CLK_EN, 1);
    s.set(DIG0_DIG_FE_CLK_CNTL::REG, 0, DIG0_DIG_FE_CLK_CNTL::DIG_FE_CLK_EN, 1);
    s.set(DIG0_DIG_FE_EN_CNTL::REG, 0, DIG0_DIG_FE_EN_CNTL::DIG_FE_ENABLE, 1);
    s.set(SYMCLKA_CLOCK_ENABLE::REG, 0, SYMCLKA_CLOCK_ENABLE::SYMCLKA_FE_EN, 1);
    s.set(DIG0_DIG_BE_CNTL::REG, 0, DIG0_DIG_BE_CNTL::DIG_FE_SOURCE_SELECT, 1);
    s.set(DP0_DP_LINK_CNTL::REG, 0, DP0_DP_LINK_CNTL::DP_LINK_TRAINING_COMPLETE, 1);
    s.set(DP0_DP_VID_STREAM_CNTL::REG, 0, DP0_DP_VID_STREAM_CNTL::DP_VID_STREAM_ENABLE, 1);
    let ddc = [s.at(DC_GPIO_DDC1_A::REG, 0), s.at(DC_GPIO_DDC1_A::REG, 1)];
    let mut rom = bios(ddc, 0x5db5);
    if before_vega(v) {
        older(v, &mut rom, ddc, 0x5db5);
    }
    let mut dmub = None;
    if recent(v) {
        // Paths without an encoder's records, and programs nobody may run.
        rom[0x703] = 5;
        for i in 0..2 {
            rom[0x708 + i * 16 + 8..][..2].fill(0);
        }
        (rom[0x403], rom[0x443]) = (9, 9);
        s.set(CC_DC_PIPE_DIS::REG, 0, CC_DC_PIPE_DIS::DC_DMCUB_ENABLE, 1);
        // The firmware's own copy runs already.
        s.set(DMCUB_CNTL::REG, 0, DMCUB_CNTL::DMCUB_ENABLE, 1);
        s.set(DENTIST_DISPCLK_CNTL::REG, 0, DENTIST_DISPCLK_CNTL::DENTIST_DISPCLK_RDIVIDER, 24);
        edit(&mut rom);
        let f = Firmware { image: Vec::new(), state: 0x1_0000, trace: 0x1_0000 };
        dmub = Some(Dmub::new(Box::new(s.ram.clone()), DMUB, &f, muxed));
    }
    let fake = Fake(Rc::new(RefCell::new(s)));
    let memory = Memory { start: 0x80_0000_0000, end: 0x83_ffff_ffff, offset: 0 };
    let d = Dcn::new(fake.clone(), v, BASE, if recent(v) { 4 } else { 6 }, rom, memory, dmub);
    (fake, d)
}

const ALL: [&Version; 20] = [
    &regs::DCE_6_0,
    &regs::DCE_8_0,
    &regs::DCE_10_0,
    &regs::DCE_11_0,
    &regs::DCE_11_2,
    &regs::DCE_12_0,
    &regs::DCN_1_0,
    &regs::DCN_2_0_0,
    &regs::DCN_2_1_0,
    &regs::DCN_3_0_0,
    &regs::DCN_3_0_1,
    &regs::DCN_3_0_2,
    &regs::DCN_3_0_3,
    &regs::DCN_3_1_2,
    &regs::DCN_3_1_4,
    &regs::DCN_3_1_5,
    &regs::DCN_3_1_6,
    &regs::DCN_3_2_0,
    &regs::DCN_3_2_1,
    &regs::DCN_3_5_0,
];

#[test]
fn finds_monitors_and_leaves_the_firmware_alone() {
    for v in ALL {
        let (fake, d) = card(v, 540_000);
        let d = d.unwrap();
        assert_eq!(d.outputs(), [Some((1920, 1080)); 2], "{}: {:?}", v.name, d.notes);
        assert_eq!((d.outs[0].kind, d.outs[1].kind), (Kind::Dp, Kind::Hdmi));
        assert_eq!(d.outs[1].phy, 1);
        // DCN 1.0's pipes run at half of a clock this high.
        assert_eq!(d.max_pixel_khz(), if v.name == "DCE 6.0" { 521_739 } else { 4 * 3_650_000 / if v.name == "1.0" { 48 } else { 24 } * if old(v) { 100 } else { 115 } / 115 });
        assert!(d.is_firmware(&[(0, 0, 0, 1920, 1080)]));
        assert!(!d.is_firmware(&[(1, 0, 0, 1920, 1080)]));
        assert!(d.modes().contains(&(1280, 720)));
        // Nothing was switched.
        assert!(fake.0.borrow().calls.is_empty() && fake.0.borrow().clocks.is_empty());
    }
}

#[test]
fn lights_two_monitors() {
    for v in ALL {
        if old(v) {
            continue;
        }
        let (fake, d) = card(v, 540_000);
        let mut d = d.unwrap();
        let fb = Surface { address: 0x80_0400_0000, pitch: 3840, height: 1080 };
        d.show(&[(0, 0, 0, 1920, 1080), (1, 1920, 0, 1920, 1080)], &fb).unwrap_or_else(|e| panic!("{}: {e} {:?}", v.name, d.notes));
        assert_eq!(d.lit.len(), 2, "{}: {:?}", v.name, d.notes);
        assert!(!d.is_firmware(&[(0, 0, 0, 1920, 1080)]));
        {
            use regs::*;
            let s = fake.0.borrow();
            for n in 0..2 {
                assert_eq!(s.f(OTG0_OTG_CONTROL::REG, n, OTG0_OTG_CONTROL::OTG_MASTER_EN), 1);
                assert_eq!(s.f(OTG0_OTG_H_TOTAL::REG, n, OTG0_OTG_H_TOTAL::OTG_H_TOTAL), 2199);
                assert_eq!(s.f(OTG0_OTG_MASTER_UPDATE_LOCK::REG, n, OTG0_OTG_MASTER_UPDATE_LOCK::OTG_MASTER_UPDATE_LOCK), 0);
                if v.name == "1.0" {
                    assert_eq!(s.f(OTG0_OTG_BLANK_CONTROL::REG, n, OTG0_OTG_BLANK_CONTROL::OTG_BLANK_DATA_EN), 0);
                    assert_eq!(s.f(ODM0_OPTC_DATA_SOURCE_SELECT::REG, n, ODM0_OPTC_DATA_SOURCE_SELECT::OPTC_SRC_SEL), n as u32);
                    use HUBPREQ0_DCN_VM_SYSTEM_APERTURE_HIGH_ADDR_LSB as R;
                    assert_eq!(s.f(R::REG, n, R::MC_VM_SYSTEM_APERTURE_HIGH_ADDR_LSB), 0x83f_ffff);
                } else {
                    assert_eq!(s.f(DPG0_DPG_CONTROL::REG, n, DPG0_DPG_CONTROL::DPG_EN), 0);
                }
                assert_eq!(s.f(HUBP0_DCHUBP_CNTL::REG, n, HUBP0_DCHUBP_CNTL::HUBP_BLANK_EN), 0);
                assert_eq!(s.f(HUBP0_DCSURF_PRI_VIEWPORT_START::REG, n, HUBP0_DCSURF_PRI_VIEWPORT_START::PRI_VIEWPORT_X_START), n as u32 * 1920);
                assert_eq!(s.f(HUBPREQ0_DCSURF_PRIMARY_SURFACE_ADDRESS::REG, n, HUBPREQ0_DCSURF_PRIMARY_SURFACE_ADDRESS::PRIMARY_SURFACE_ADDRESS), 0x0400_0000);
                assert_eq!(s.f(HUBPREQ0_DCSURF_PRIMARY_SURFACE_ADDRESS_HIGH::REG, n, HUBPREQ0_DCSURF_PRIMARY_SURFACE_ADDRESS_HIGH::PRIMARY_SURFACE_ADDRESS_HIGH), 0x80);
                assert_eq!(s.f(MPCC0_MPCC_TOP_SEL::REG, n, MPCC0_MPCC_TOP_SEL::MPCC_TOP_SEL), n as u32);
                assert_eq!(s.f(MPC_OUT0_MUX::REG, n, MPC_OUT0_MUX::MPC_OUT_MUX), n as u32);
                assert_eq!(s.f(DIG0_DIG_FE_CNTL::REG, n, DIG0_DIG_FE_CNTL::DIG_SOURCE_SELECT), n as u32);
                assert_eq!(s.f(DIG0_DIG_BE_CNTL::REG, n, DIG0_DIG_BE_CNTL::DIG_FE_SOURCE_SELECT), 1 << n);
                assert_eq!(s.mode(n), [0, 3][n]);
                assert_eq!(s.f(DIG0_DIG_BE_EN_CNTL::REG, n, DIG0_DIG_BE_EN_CNTL::DIG_ENABLE), (v.name != "3.5.0") as u32);
                s.joined(n, n);
                if v.name == "3.5.0" {
                    assert_eq!(s.mem[&s.at(DPPCLK_CTRL::REG, 0)] >> (3 * n) & 7, 1);
                    use DPPCLK0_DTO_PARAM as D;
                    assert_eq!((s.f(D::REG, n, D::DPPCLK0_DTO_PHASE), s.f(D::REG, n, D::DPPCLK0_DTO_MODULO)), (0xff, 0xff));
                    assert_eq!(s.awake(), 2);
                    assert_eq!(s.f(DCHUBBUB_COMPBUF_CTRL::REG, 0, DCHUBBUB_COMPBUF_CTRL::COMPBUF_SIZE), 28 - 4 * 3);
                    // The clocks of what nobody uses may stop.
                    assert_eq!(s.mem[&s.at(DCCG_GATE_DISABLE_CNTL5::REG, 0)], !0x2a8f);
                    assert_eq!(s.mem[&s.at(DCCG_GATE_DISABLE_CNTL::REG, 0)], 0);
                    use DCCG_GATE_DISABLE_CNTL2 as H;
                    assert_eq!((s.f(H::REG, 0, H::PHYASYMCLK_ROOT_GATE_DISABLE), s.f(H::REG, 0, H::PHYESYMCLK_ROOT_GATE_DISABLE)), (1, 1));
                }
                if recent(v) {
                    assert_eq!(s.f(DCHUBBUB_DET0_CTRL::REG, n, DCHUBBUB_DET0_CTRL::DET0_SIZE), 3);
                    assert_eq!(s.f(OTG0_PIXEL_RATE_CNTL::REG, n, OTG0_PIXEL_RATE_CNTL::PIPE0_DTO_SRC_SEL), 1 - n as u32);
                }
                if v.name == "3.1.4" || v.name >= "3.2" {
                    assert_eq!(s.f(DIG0_DIG_FIFO_CTRL0::REG, n, DIG0_DIG_FIFO_CTRL0::DIG_FIFO_ENABLE), 1);
                    let div = s.mem[&s.at(OTG_PIXEL_RATE_DIV::REG, 0)] >> (3 * n);
                    assert_eq!(div & 7, 3 << 1);
                }
            }
            assert_eq!(s.f(DP0_DP_VID_STREAM_CNTL::REG, 0, DP0_DP_VID_STREAM_CNTL::DP_VID_STREAM_ENABLE), 1);
            // On DCN 1.0 the video BIOS sets DisplayPort's clock too.
            let dp = [1_485_000, 11 | 0x1e << 8, 0];
            if v.name != "1.0" {
                assert_eq!(s.mem[&s.at(DP_DTO0_PHASE::REG, 0)], 148_500_000);
                assert_eq!(s.mem[&s.at(DP_DTO0_MODULO::REG, 0)], 730_000_000);
            }
            // Off first; then 4 lanes at 1.62 Gbit/s are enough.
            assert_eq!(s.calls[0], (0, 0, 0, 0, 0));
            assert!(s.calls.contains(&(0, 1, 0, 4, 16_200)), "{:?}", s.calls);
            assert!(s.calls.contains(&(1, 1, 3, 4, 14_850)), "{:?}", s.calls);
            // 100 Hz units; PLL 21, encoder 0x1e, HDMI; timing generator 1.
            let hdmi = [1_485_000, 21 | 0x1e << 8 | 3 << 16, 1];
            assert_eq!(s.clocks, if v.name == "1.0" { vec![dp, hdmi] } else { vec![hdmi] });
            assert_eq!((s.dpcd[0x100], s.dpcd[0x101], s.dpcd[0x102], s.dpcd[0x600]), (6, 0x84, 0, 1));
        }
        // The same monitors on another framebuffer: nothing is switched.
        let before = fake.0.borrow().calls.len();
        d.show(&[(0, 0, 0, 1920, 1080), (1, 0, 0, 1920, 1080)], &Surface { address: 0x80_0800_0000, pitch: 1920, height: 1080 }).unwrap();
        assert_eq!(fake.0.borrow().calls.len(), before);
        assert!(!d.poll());
        // One goes away.
        fake.0.borrow_mut().hpd[1] = false;
        assert!(d.poll() && !d.poll());
        assert_eq!(d.outputs(), [Some((1920, 1080)), None]);
        assert_eq!(d.lit.len(), 1);
        assert!(!fake.0.borrow().on.contains(&1));
        if v.name == "3.5.0" {
            let s = fake.0.borrow();
            use regs::SYMCLKA_CLOCK_ENABLE as C;
            assert_eq!((s.awake(), s.f(C::REG, 0, C::SYMCLKA_CLOCK_ENABLE), s.f(C::REG, 1, C::SYMCLKA_CLOCK_ENABLE)), (1, 1, 0));
        }
    }
}

/// The microcontroller of DCN 3.5 must not put the engine to sleep.
#[test]
fn stays_awake() {
    let (fake, d) = card_with(&regs::DCN_3_5_0, 540_000, true, |_| {});
    let mut d = d.unwrap();
    // What the firmware lit goes to sleep, and only that runs which is asked.
    d.show(&[(1, 0, 0, 1920, 1080)], &Surface { address: 0x80_0400_0000, pitch: 1920, height: 1080 }).unwrap();
    let s = fake.0.borrow();
    assert_eq!(s.awake(), 1);
    assert_eq!(s.mem[&s.at(regs::DMCUB_SCRATCH14::REG, 0)], 1 << 20 | 1 << 6 | 1 << 10);
    use regs::DMU_CLK_CNTL as K;
    for f in [K::LONO_DISPCLK_GATE_DISABLE, K::LONO_SOCCLK_GATE_DISABLE, K::LONO_DMCUBCLK_GATE_DISABLE] {
        assert_eq!(s.f(K::REG, 0, f), 1);
    }
}

/// The commands go around the ring, and PHY C's clock is behind F's name.
#[test]
fn microcontroller() {
    let (fake, d) = card_with(&regs::DCN_3_1_2, 540_000, true, |_| {});
    let mut d = d.unwrap();
    {
        let s = fake.0.borrow();
        // It has the video BIOS in its first window.
        assert_eq!(s.ram.0.lock().unwrap()[..3], [0x55, 0xaa, 8]);
        assert_eq!(s.mem[&s.at(regs::DMCUB_SCRATCH0::REG, 0)] & 3, 3);
        assert_eq!(s.mem[&s.at(regs::DMCUB_SCRATCH14::REG, 0)], 1 << 6 | 1 << 10);
    }
    for _ in 0..300 {
        d.dmub_send(dmub::PANEL, 8, &[2, 0]).unwrap();
    }
    assert_eq!(fake.0.borrow().dmub.len(), 300);
    d.outs[1].phy = 2;
    d.pixel_clock(1, 1, &HD, false).unwrap();
    {
        let s = fake.0.borrow();
        use regs::PHYPLLA_PIXCLK_RESYNC_CNTL as R;
        let written = |n| s.mem.contains_key(&s.at(R::REG, n));
        assert_eq!((written(2), written(5)), (false, true));
    }
    // One that hangs is an error, not a wait forever.
    {
        let mut s = fake.0.borrow_mut();
        let at = s.at(regs::DMCUB_INBOX1_WPTR::REG, 0);
        s.names.insert(at, (usize::MAX, 0));
    }
    assert!(d.dmub_send(dmub::PANEL, 8, &[2, 0]).is_err());
}

/// USB-C with USB data on it: two lanes, at a higher rate.
#[test]
fn usb_c() {
    let (fake, d) = card_with(&regs::DCN_3_1_4, 540_000, false, |rom| rom[0x708] = 0x18);
    let mut d = d.unwrap();
    let fb = Surface { address: 0x80_0400_0000, pitch: 1920, height: 1080 };
    d.show(&[(0, 0, 0, 1920, 1080)], &fb).unwrap();
    let s = fake.0.borrow();
    assert!(s.dmub.contains(&26) && s.calls.contains(&(0, 1, 0, 2, 27_000)), "{:?}", s.calls);
}

#[test]
fn raven_keeps_the_firmwares_full_clock() {
    use regs::DPP_TOP0_DPP_CONTROL as R;
    let (fake, _) = card(&regs::DCN_1_0, 540_000);
    let rom = {
        let mut s = fake.0.borrow_mut();
        s.set(R::REG, 0, R::DPP_CLOCK_ENABLE, 1);
        bios([s.at(regs::DC_GPIO_DDC1_A::REG, 0), s.at(regs::DC_GPIO_DDC1_A::REG, 1)], 0x5db5)
    };
    let memory = Memory { start: 0xf4_0000_0000, end: 0xf4_1fff_ffff, offset: 0 };
    let d = Dcn::new(fake, &regs::DCN_1_0, BASE, 4, rom, memory, None).unwrap();
    assert_eq!(d.max_pixel_khz(), 4 * 3_650_000 / 24);
}

#[test]
fn engines_before_dcn_light_two_monitors() {
    for v in [&regs::DCE_6_0, &regs::DCE_8_0, &regs::DCE_10_0, &regs::DCE_11_0, &regs::DCE_12_0, &regs::DCE_11_2] {
        dce_lights_two_monitors(v);
    }
}

fn dce_lights_two_monitors(v: &'static Version) {
    use regs::*;
    let (fake, d) = card(v, 540_000);
    let mut d = d.unwrap();
    assert_eq!(d.ref_khz, if before_vega(v) { 27_000 } else { 100_000 });
    assert!(d.outs.iter().all(|o| o.max_rate == if before_vega(v) { 540_000 } else { 810_000 }));
    if shared_plls(v) {
        // Whatever the video BIOS says.
        assert!(d.outs.iter().all(|o| !o.hdmi_6g));
    }
    let fb = Surface { address: 0x80_0400_0000, pitch: 3840, height: 1080 };
    d.show(&[(0, 0, 0, 1920, 1080), (1, 1920, 0, 1280, 720)], &fb).unwrap_or_else(|e| panic!("{e} {:?}", d.notes));
    assert_eq!(d.lit.len(), 2, "{:?}", d.notes);
    {
        let s = fake.0.borrow();
        if before_vega(v) {
            // Linear, and the second pipe's power was the last switched on.
            assert_eq!(s.f(DCP0_GRPH_CONTROL::REG, 0, DCP0_GRPH_CONTROL::GRPH_ARRAY_MODE), 1);
            if v.name == "DCE 6.0" {
                assert_eq!(s.f(LB0_DC_LB_MEM_SIZE::REG, 1, LB0_DC_LB_MEM_SIZE::DC_LB_MEM_SIZE), 1712);
                assert_eq!((s.mem[&s.at(SCL0_SCL_UPDATE::REG, 1)], s.mem[&s.at(SCL0_SCL_SCALER_ENABLE::REG, 1)]), (0, 0));
                assert_eq!(s.f(CRTC0_CRTC_CONTROL::REG, 1, CRTC0_CRTC_CONTROL::CRTC_PREFETCH_EN), 1);
            } else {
                assert_eq!(s.f(LB0_LB_MEMORY_CTRL::REG, 0, LB0_LB_MEMORY_CTRL::LB_MEMORY_SIZE), if shared_plls(v) { 1712 } else { 5124 });
            }
            assert_eq!(s.f(DCFE0_DCFE_CLOCK_CONTROL::REG, 0, DCFE0_DCFE_CLOCK_CONTROL::DCFE_CLOCK_ENABLE), 1);
            assert_eq!(s.f(DVMM_PTE_REQ::REG, 0, DVMM_PTE_REQ::MAX_PTEREQ_TO_ISSUE), if matches!(v.name, "DCE 6.0" | "DCE 8.0" | "DCE 10.0") { 0 } else { 255 });
            assert_eq!(s.mem[&GATE] & 0xffff, 1);
        }
        for n in 0..2 {
            assert_eq!(s.f(CRTC0_CRTC_CONTROL::REG, n, CRTC0_CRTC_CONTROL::CRTC_MASTER_EN), 1);
            assert_eq!(s.f(CRTC0_CRTC_BLANK_CONTROL::REG, n, CRTC0_CRTC_BLANK_CONTROL::CRTC_BLANK_DATA_EN), 0);
            if v.name != "DCE 6.0" {
                assert_eq!(s.mem[&s.at(BLND0_BLND_V_UPDATE_LOCK::REG, n)], 0);
            }
            assert_eq!(s.f(PIPE0_DMIF_BUFFER_CONTROL::REG, n, PIPE0_DMIF_BUFFER_CONTROL::DMIF_BUFFERS_ALLOCATED), 2);
            assert_eq!(s.f(DCP0_GRPH_ENABLE::REG, n, DCP0_GRPH_ENABLE::GRPH_ENABLE), 1);
            assert_eq!(s.mem[&s.at(DCP0_GRPH_PRIMARY_SURFACE_ADDRESS_HIGH::REG, n)], 0x80);
            assert_eq!(s.mem[&s.at(DCP0_GRPH_PRIMARY_SURFACE_ADDRESS::REG, n)], 0x0400_0000);
            assert_eq!(s.mem[&s.at(DCP0_GRPH_PITCH::REG, n)], 3840);
            assert_eq!(s.f(SCL0_VIEWPORT_START::REG, n, SCL0_VIEWPORT_START::VIEWPORT_X_START), n as u32 * 1920);
            // DisplayPort's divider for the first, the PLL of PHY B for the other.
            if !shared_plls(v) {
                assert_eq!(s.f(OTG0_PIXEL_RATE_CNTL::REG, n, OTG0_PIXEL_RATE_CNTL::DP_DTO0_ENABLE), 1 - n as u32);
            }
            assert_eq!(s.f(DIG0_DIG_FE_CNTL::REG, n, DIG0_DIG_FE_CNTL::DIG_SOURCE_SELECT), n as u32);
            assert_eq!(s.mode(n), [0, 3][n]);
        }
        use CRTC0_PHYPLL_PIXEL_RATE_CNTL as P;
        if !shared_plls(v) {
            assert_eq!(s.f(P::REG, 1, P::CRTC0_PHYPLL_PIXEL_RATE_SOURCE), 1);
        }
        // The width divides by four lanes.
        assert_eq!(s.f(CRTC0_CRTC_CONTROL::REG, 0, CRTC0_CRTC_CONTROL::CRTC_HBLANK_EARLY_CONTROL), 4);
        let whole = [1920 | 280 << 16, 1080 | 45 << 16, 88 | 44 << 16, 4 | 5 << 16, 0];
        assert_eq!(s.timings[&0], whole);
        // The older form has a PLL (names 2, 0, 1; 255 for none), and its
        // dividers: 162 MHz is 27 * 108 / 18, 148.5 is 27 * 110 / 20.
        let hdmi = |pll: u32| [14_850 | 1 << 24, 110 | 20 << 16 | 1 << 24, pll | 0x1e << 8 | 3 << 16];
        match v.name {
            "DCE 8.0" | "DCE 10.0" => {
                assert_eq!(s.clocks, [[14_850, 108 | 18 << 16 | 1 << 24, 2 | 0x1e << 8], hdmi(0)]);
                // Up to DCE 8 the table is told which source feeds the PHY.
                let source = if v.name == "DCE 8.0" { 1 << 8 } else { 0 };
                assert_eq!(s.configs, HashMap::from([(0, 2 << 2 | 1 << 4 | source), (1, 2 << 4 | source << 1)]));
            }
            "DCE 6.0" => {
                let mut b = hdmi(0);
                b[0] = 1 | 14_850 << 16;
                assert_eq!(s.clocks, [[14_850 << 16, 0, 255 | 0x1e << 8], b]);
                assert_eq!(s.configs, HashMap::from([(0, 1 << 1 | 3 << 4), (1, 7 << 1)]));
            }
            "DCE 11.0" => {
                assert_eq!(s.clocks, [[14_850, 0, 255 | 0x1e << 8], hdmi(2)]);
                assert_eq!(s.configs, HashMap::from([(0, 3 << 2 | 1 << 4), (1, 2 << 2 | 2 << 4)]));
            }
            _ => assert_eq!(s.clocks, [[1_485_000, 11 | 0x1e << 8, 0], [1_485_000, 21 | 0x1e << 8 | 3 << 16, 1]]),
        }
        if matches!(v.name, "DCE 6.0" | "DCE 8.0" | "DCE 10.0") {
            assert_eq!(s.streams, [[14_850 | 1 << 20 | 0x0f << 24, 3 | 4 << 8 | 2 << 16, 0]]);
        } else {
            assert_eq!(s.streams, [[1 | 0x0f << 8 | 3 << 16 | 4 << 24, 14_850, 2]]);
        }
        assert!(s.calls.contains(&(0, 1, 0, 4, 16_200)) && s.calls.contains(&(1, 1, if v.name == "DCE 6.0" { 0 } else { 3 }, 4, 14_850)), "{:?}", s.calls);
        assert_eq!(s.f(DP0_DP_VID_STREAM_CNTL::REG, 0, DP0_DP_VID_STREAM_CNTL::DP_VID_STREAM_ENABLE), 1);
    }
    // One goes away: its controller stops and gives the buffer back.
    fake.0.borrow_mut().hpd[1] = false;
    assert!(d.poll() && !d.poll());
    let s = fake.0.borrow();
    assert_eq!(s.f(CRTC0_CRTC_CONTROL::REG, 1, CRTC0_CRTC_CONTROL::CRTC_MASTER_EN), 0);
    assert_eq!(s.f(PIPE0_DMIF_BUFFER_CONTROL::REG, 1, PIPE0_DMIF_BUFFER_CONTROL::DMIF_BUFFERS_ALLOCATED), 0);
    assert_eq!(s.f(DCP0_GRPH_ENABLE::REG, 1, DCP0_GRPH_ENABLE::GRPH_ENABLE), 0);
    assert_eq!(s.on, HashSet::from([0]));
}

#[test]
fn monitors_with_sound() {
    use crate::audio::{channels, regeneration};
    use regs::*;
    for v in ALL {
        let (fake, d) = card(v, 540_000);
        let mut d = d.unwrap();
        let fb = Surface { address: 0x80_0400_0000, pitch: 3840, height: 1080 };
        let both = [(0, 0, 0, 1920, 1080), (1, 1920, 0, 1920, 1080)];
        d.show(&both, &fb).unwrap();
        let reference = d.dp_ref_khz;
        match v.name {
            "DCE 6.0" => assert_eq!(reference, 600_000),
            _ if before_vega(v) => assert_eq!(reference, 4 * 3_650_000 / 24),
            _ => {}
        }
        // The first endpoint is not wired, so the first output has the next
        // and the second has to look further.
        assert_eq!(d.sound, [(0, 1), (1, 2)], "{}: {:?}", v.name, d.notes);
        {
            let s = fake.0.borrow();
            for (f, dp, e) in [(0, true, 1), (1, false, 2)] {
                let at = |i: u32| s.endpoints[&(e, i)];
                assert_eq!(at(0x54), 1 << 31, "{}", v.name);
                assert_eq!(at(0x25), 0x0f | if dp { 1 << 17 } else { 1 << 16 });
                assert_eq!((at(0x28), at(0x29), at(0x2a)), (5 | 7 << 8 | 7 << 16 | 7 << 24, 5 | 7 << 8 | 80 << 16, 0));
                assert_eq!((at(0x3a), at(0x3b)), (0x1234_ac10, 9));
                assert_eq!((at(0x3e), at(0x3f), at(0x40)), (u32::from_le_bytes(*b"Loud"), u32::from_le_bytes(*b" one"), 0));
                assert_eq!(s.f(DIG0_AFMT_AUDIO_SRC_CONTROL::REG, f, DIG0_AFMT_AUDIO_SRC_CONTROL::AFMT_AUDIO_SRC_SELECT), e as u32);
                assert_eq!(s.f(DIG0_AFMT_AUDIO_PACKET_CONTROL2::REG, f, DIG0_AFMT_AUDIO_PACKET_CONTROL2::AFMT_AUDIO_CHANNEL_ENABLE), 0x3f);
                use DIG0_AFMT_AUDIO_PACKET_CONTROL as P;
                assert_eq!(s.f(P::REG, f, P::AFMT_AUDIO_SAMPLE_SEND), 1);
            }
            use DP0_DP_SEC_CNTL as D;
            assert_eq!([D::DP_SEC_STREAM_ENABLE, D::DP_SEC_ASP_ENABLE, D::DP_SEC_ATP_ENABLE, D::DP_SEC_AIP_ENABLE].map(|x| s.f(D::REG, 0, x)), [1; 4]);
            assert_eq!(s.f(DIG0_HDMI_ACR_48_0::REG, 1, DIG0_HDMI_ACR_48_0::HDMI_ACR_CTS_48), 148_500);
            assert_eq!(s.f(DIG0_HDMI_ACR_44_1::REG, 1, DIG0_HDMI_ACR_44_1::HDMI_ACR_N_44), 6272);
            // HDMI's pixels make the clock: 1485000 to 240000.
            assert_eq!(s.f(DCCG_AUDIO_DTO_SOURCE::REG, 0, DCCG_AUDIO_DTO_SOURCE::DCCG_AUDIO_DTO_SEL), 0);
            assert_eq!(s.f(DCCG_AUDIO_DTO_SOURCE::REG, 0, DCCG_AUDIO_DTO_SOURCE::DCCG_AUDIO_DTO0_SOURCE_SEL), d.lit[1].pipe as u32);
            assert_eq!([s.mem[&s.at(DCCG_AUDIO_DTO0_MODULE::REG, 0)], s.mem[&s.at(DCCG_AUDIO_DTO0_PHASE::REG, 0)]], [1_485_000, 240_000]);
        }
        // Without it DisplayPort's reference does.
        fake.0.borrow_mut().hpd[1] = false;
        assert!(d.poll());
        let s = fake.0.borrow();
        assert_eq!((d.sound.len(), s.endpoints[&(2, 0x54)]), (1, 0));
        assert_eq!(s.f(DIG0_AFMT_AUDIO_PACKET_CONTROL::REG, 1, DIG0_AFMT_AUDIO_PACKET_CONTROL::AFMT_AUDIO_SAMPLE_SEND), 0);
        assert_eq!(s.f(DCCG_AUDIO_DTO_SOURCE::REG, 0, DCCG_AUDIO_DTO_SOURCE::DCCG_AUDIO_DTO_SEL), 1);
        assert_eq!([s.mem[&s.at(DCCG_AUDIO_DTO0_MODULE::REG, 1)], s.mem[&s.at(DCCG_AUDIO_DTO0_PHASE::REG, 1)]], [reference * 10, 240_000]);
    }
    // Stereo; 5.1; 7.1; one behind.
    assert_eq!([1, 0x0f, 0x4f, 0x11].map(channels), [3, 0x3f, 0xff, 0x13]);
    assert_eq!(regeneration(25_200), [(4096, 25_200), (6272, 28_000), (6144, 25_200)]);
    assert_eq!(regeneration(74_250), [(4096, 74_250), (6272, 82_500), (6144, 74_250)]);
    assert_eq!(regeneration(148_352)[1], (8918, 234_375));
    // Every pair makes its rate: clock * N / (128 * CTS).
    for khz in [25_175, 27_027, 54_054, 74_176, 148_352, 296_703, 297_000, 593_407, 594_000, 241_500] {
        for ((n, cts), rate) in regeneration(khz).into_iter().zip([32_000f64, 44_100., 48_000.]) {
            let made = khz as f64 * 1000. * n as f64 / 128. / cts as f64;
            assert!((made / rate - 1.).abs() < 2e-4, "{khz}: {made} for {rate}");
        }
    }
}

#[test]
fn a_picture_smaller_than_the_monitor() {
    let (fake, d) = card(&regs::DCN_3_0_0, 540_000);
    let mut d = d.unwrap();
    d.show(&[(1, 0, 0, 1280, 720)], &Surface { address: 0x80_0400_0000, pitch: 1280, height: 720 }).unwrap();
    let s = fake.0.borrow();
    use regs::DSCL0_RECOUT_START as R;
    assert_eq!((s.f(R::REG, 0, R::RECOUT_START_X), s.f(R::REG, 0, R::RECOUT_START_Y)), (320, 180));
    // The firmware's output is dark, the other is lit.
    assert_eq!(s.on, HashSet::from([1]));
}

#[test]
fn a_link_that_does_not_train() {
    let (fake, d) = card(&regs::DCN_3_0_0, 0);
    let mut d = d.unwrap();
    let e = d.show(&[(0, 0, 0, 1920, 1080)], &Surface { address: 0x80_0400_0000, pitch: 1920, height: 1080 }).unwrap_err();
    assert!(e.contains("does not lock"), "{e}");
    assert!(d.lit.is_empty() && fake.0.borrow().on.is_empty());
}

#[test]
fn refuses_other_video_bioses() {
    let memory = Memory { start: 0, end: 0, offset: 0 };
    let (fake, _) = card(&regs::DCN_3_0_0, 0);
    assert!(Dcn::new(fake.clone(), &regs::DCN_3_0_0, BASE, 6, vec![0; 4096], memory, None).is_err());
    let mut rom = bios([0; 2], 0);
    rom[0x403] = 7;
    let e = Dcn::new(fake, &regs::DCN_3_0_0, BASE, 6, rom, memory, None).err().unwrap();
    assert!(e.contains("unknown versions"), "{e}");
}

#[test]
fn figures() {
    assert_eq!([divider(24), divider(0x40), divider(0x42), divider(0x60), divider(0x61), divider(0x7e)], [24, 64, 68, 128, 132, 248]);
    let c = counts(&HD, 600_000);
    assert_eq!((c.h_blank, c.v_blank, c.startup), ((2112, 192), (1121, 41), 44));
    assert_eq!((c.update_offset, c.fp2), (550, 2));
    let d = delivery(&HD, &c, 1920, 1920, 50_000, 600_000);
    assert_eq!((d.ref_to_pix, d.per_line), ((50_000u64 * (1 << 19) / 148_500) as u32, 646));
    assert_eq!((d.next_start, d.prefetch, d.row), (4484, 80, 128));
    // 5K at the top of the pixel clock still fits every field.
    let big = Timing { clock_khz: 938_000, h: [5120, 5168, 5200, 5280], v: [2880, 2883, 2888, 2962], hsync_positive: true, vsync_positive: false };
    let c = counts(&big, 1_200_000);
    assert!(c.update_width < 1024 && c.startup < 1024 && c.update_offset + c.update_width < 5280 && c.ready_offset < 1 << 16);
    assert_eq!(delivery(&big, &c, 5120, 5120, 50_000, 1_200_000).row, 64);

    let rates = [(162_000, None), (270_000, None), (540_000, None)];
    assert_eq!(links(148_500, 4, &rates)[0], (162_000, None, 4));
    assert_eq!(links(533_250, 4, &rates), [(540_000, None, 4)]);
    assert_eq!(links(148_500, 1, &rates), [(540_000, None, 1)]);
    let f = avi_frame(&HD);
    let sum = f.iter().flat_map(|w| w.to_le_bytes()).fold(0u8, |a, x| a.wrapping_add(x));
    assert_eq!((f[0], sum), (0x000d_0282, 0));
}

const FHD: (u32, u32) = (1920, 1080);
const QHD: (u32, u32) = (2560, 1440);

fn monitor(size: (u32, u32)) -> Thing {
    let mut e = edid(false);
    if size == QHD {
        // 241.5 MHz, 160 and 41 of blanking.
        e[54..65].copy_from_slice(&[0x56, 0x5e, 0, 160, 0xa0, 0xa0, 41, 0x50, 48, 32, 0x35]);
        e[127] = 0;
        e[127] = e[..127].iter().fold(0u8, |a, x| a.wrapping_add(*x)).wrapping_neg();
    }
    Thing::Monitor(e)
}

fn with_hub(sizes: &[(u32, u32)]) -> Rc<Hub> {
    let hub = Rc::new(Hub::new());
    for (i, s) in sizes.iter().enumerate() {
        hub.plug(&[i as u8 + 1], monitor(*s));
    }
    hub
}

/// The sizes of the monitors on the hub that get the picture meant for them,
/// in the order of the link's slots.
fn on_hub(fake: &Fake, d: &Dcn<Fake>) -> Vec<(u32, u32)> {
    use regs::{DIG0_DIG_BE_CNTL as B, DIG0_DIG_FE_CNTL as F, DP0_DP_MSE_RATE_CNTL as R, DP0_DP_VID_STREAM_CNTL as V};
    let s = fake.0.borrow();
    let rows = s.rows();
    let fronts = rows.iter().fold(0, |a, r| a | 1 << r.0);
    if !rows.is_empty() {
        assert_eq!((s.mode(0), s.f(B::REG, 0, B::DIG_FE_SOURCE_SELECT)), (5, fronts));
        assert!(s.on.contains(&0));
    }
    for f in (0..6).filter(|&f| d.lit.iter().all(|l| d.outs[l.output].front != f)) {
        assert_eq!((s.f(R::REG, f, R::DP_MSE_RATE_X), s.f(R::REG, f, R::DP_MSE_RATE_Y)), (0, 0), "{f} still sends");
    }
    let slot = s.dpcd[0x100] as u64 * 27 / 54 * (s.dpcd[0x101] & 7) as u64;
    let lit: Vec<_> = rows.iter().map(|r| *d.lit.iter().find(|l| d.outs[l.output].front == r.0 as usize && d.outs[l.output].phy == 0).unwrap()).collect();
    for (r, l) in rows.iter().zip(&lit) {
        let f = r.0 as usize;
        s.joined(f, 0);
        assert_eq!((s.f(F::REG, f, F::DIG_SOURCE_SELECT), s.f(V::REG, f, V::DP_VID_STREAM_ENABLE)), (l.pipe as u32, 1));
        // Its data, in 1/2^26 of a slot of 27/32 MB/s, fit and are not wasted.
        let fill = (s.f(R::REG, f, R::DP_MSE_RATE_X) as u64) << 26 | s.f(R::REG, f, R::DP_MSE_RATE_Y) as u64;
        let need = ((l.timing.clock_khz as u64 * 3 * 64) << 26) / (54_000 * slot);
        assert!(fill >= need && fill <= need * 102 / 100 && fill <= (r.1 as u64) << 26 && fill > (r.1 as u64 - 1) << 26, "{fill} for {need}, {} slots", r.1);
    }
    let shown = s.hub.as_ref().unwrap().shown(&lit.iter().map(|l| l.timing.clock_khz).collect::<Vec<_>>());
    shown
        .iter()
        .zip(&lit)
        .map(|(e, l)| {
            let e = e.as_ref().unwrap();
            let size = (e[56] as u32 | (e[58] as u32 >> 4) << 8, e[59] as u32 | (e[61] as u32 >> 4) << 8);
            assert_eq!(size, (l.timing.h[0], l.timing.v[0]));
            size
        })
        .collect()
}

const FB: Surface = Surface { address: 0x80_0400_0000, pitch: 7680, height: 2160 };

/// A card of ours that lights the HDMI monitor, and then gets `hub`.
fn hub_arrives(v: &'static Version, trains: u32, hub: &Rc<Hub>) -> (Fake, Dcn<Fake>) {
    let (fake, d) = card(v, trains);
    let mut d = d.unwrap();
    fake.0.borrow_mut().hpd[0] = false;
    assert!(d.poll());
    d.show(&[(1, 0, 0, 1920, 1080)], &FB).unwrap();
    {
        let mut s = fake.0.borrow_mut();
        s.hub = Some(hub.clone());
        s.hpd[0] = true;
    }
    assert!(d.poll(), "{}: {:?}", v.name, d.notes);
    assert!(!d.poll() && !d.poll());
    (fake, d)
}

#[test]
fn a_hub_and_its_monitors() {
    for v in ALL {
        let hub = with_hub(&[QHD, FHD]);
        let (fake, mut d) = hub_arrives(v, 540_000, &hub);
        assert_eq!(d.outputs(), [None, Some(FHD), Some(QHD), Some(FHD)], "{}: {:?}", v.name, d.notes);
        let few = d.pipes.len() < 3;
        let mut heads = vec![(2, 0, 0, 2560, 1440), (3, 2560, 0, 1920, 1080)];
        if !few {
            heads.push((1, 4480, 0, 1920, 1080));
        }
        d.show(&heads, &FB).unwrap_or_else(|e| panic!("{}: {e} {:?}", v.name, d.notes));
        assert_eq!(d.lit.len(), heads.len(), "{}: {:?}", v.name, d.notes);
        assert_eq!(on_hub(&fake, &d), [QHD, FHD]);
        // Sound for each, on an endpoint of its own.
        assert_eq!(d.sound.len(), heads.len());
        {
            use regs::{DIG0_AFMT_AUDIO_PACKET_CONTROL as A, DP0_DP_SEC_CNTL as E};
            let s = fake.0.borrow();
            for l in &d.lit {
                let f = d.outs[l.output].front;
                assert_eq!(s.f(A::REG, f, A::AFMT_AUDIO_SAMPLE_SEND), 1);
                assert_eq!(s.f(E::REG, f, E::DP_SEC_STREAM_ENABLE), (l.output != 1) as u32);
            }
            // The hub's transmitter was set up and lit once, for streams.
            assert_eq!(s.calls.iter().filter(|c| c.0 == 0 && c.1 == 7).count(), 1);
            let on: Vec<_> = s.calls.iter().filter(|c| c.0 == 0 && c.1 == 1).collect();
            // The oldest form does not say the link's mode.
            if !few {
                // Every connector has its own front end.
                assert_eq!((d.outs[1].front, d.outs[2].front, d.outs[3].front), (1, 0, 2));
            }
            assert_eq!(on, [&(0, 1, if v.name == "DCE 6.0" { 0 } else { 5 }, 4, 54_000)], "{}", v.name);
        }
        assert!(!d.poll());
        if few {
            continue;
        }

        // A third, found while the others are on.
        hub.plug(&[4], monitor(FHD));
        assert!(d.poll() && !d.poll());
        assert_eq!(d.outputs(), [None, Some(FHD), Some(QHD), Some(FHD), Some(FHD)]);
        assert_eq!(on_hub(&fake, &d), [QHD, FHD]);
        heads[2] = (4, 4480, 0, 1920, 1080);
        d.show(&heads, &FB).unwrap();
        assert_eq!(on_hub(&fake, &d), [QHD, FHD, FHD]);
        // The first goes: the others' slots move, their pictures stay.
        let calls = fake.0.borrow().calls.len();
        hub.unplug(&[1]);
        assert!(d.poll() && !d.poll());
        assert_eq!(on_hub(&fake, &d), [FHD, FHD]);
        assert_eq!(d.outputs(), [None, Some(FHD), None, Some(FHD), Some(FHD)]);
        // Another takes its place, and its output.
        hub.plug(&[5], monitor(QHD));
        assert!(d.poll());
        assert_eq!(d.outputs(), [None, Some(FHD), Some(QHD), Some(FHD), Some(FHD)]);
        d.show(&heads, &FB).unwrap();
        assert_eq!(on_hub(&fake, &d), [FHD, FHD, QHD]);
        // On a front end that is not its own.
        {
            use regs::DIG0_DIG_FE_CNTL as F;
            fake.0.borrow_mut().hpd[1] = false;
            assert!(d.poll());
            d.show(&heads[..1], &FB).unwrap();
            d.show(&heads[..2], &FB).unwrap();
            assert_eq!(d.outs[3].front, 1);
            fake.0.borrow_mut().hpd[1] = true;
            assert!(d.poll());
            d.show(&[heads[0], heads[1], (1, 4480, 0, 1920, 1080)], &FB).unwrap();
            let s = fake.0.borrow();
            assert_eq!((d.lit.len(), d.outs[1].front, s.fronts(1), s.mode(1)), (3, 2, 4, 3));
            assert_eq!(s.f(F::REG, 2, F::DIG_SOURCE_SELECT), d.lit[2].pipe as u32);
        }
        // The HDMI monitor alone with the first.
        d.show(&[(1, 0, 0, 1920, 1080), heads[0]], &FB).unwrap();
        assert_eq!(on_hub(&fake, &d), [QHD]);
        assert!(d.lit.len() == 2 && fake.0.borrow().on.contains(&1));
        assert!(!hub.awake(&[2]) && hub.awake(&[5]));
        assert!(fake.0.borrow().calls[calls..].iter().all(|c| c.0 != 0));
        // Dark on the hub: its link goes too, but the hub stays awake.
        d.show(&[(1, 0, 0, 1920, 1080)], &FB).unwrap();
        assert!(on_hub(&fake, &d).is_empty() && !fake.0.borrow().on.contains(&0));
        assert_eq!(fake.0.borrow().dpcd[0x600], 1);
        d.show(&heads, &FB).unwrap();
        assert_eq!(on_hub(&fake, &d).len(), 3);
        hub.clean();
        // The whole hub is pulled out.
        hub.gone(true);
        fake.0.borrow_mut().hpd[0] = false;
        assert!(d.poll() && !d.poll());
        assert_eq!(d.outputs(), [None, Some(FHD), None, None, None]);
        assert!(d.lit.is_empty() && !fake.0.borrow().on.contains(&0));
        hub.clean();
    }
}

#[test]
fn a_hub_loses_its_link_and_trains_slower() {
    for v in [&regs::DCE_6_0, &regs::DCE_8_0, &regs::DCE_11_2, &regs::DCN_1_0, &regs::DCN_2_0_0, &regs::DCN_3_1_4, &regs::DCN_3_2_0] {
        let hub = with_hub(&[FHD, FHD]);
        let (fake, mut d) = hub_arrives(v, 270_000, &hub);
        let heads = [(2, 0, 0, 1920, 1080), (3, 1920, 0, 1920, 1080)];
        d.show(&heads, &FB).unwrap_or_else(|e| panic!("{}: {e} {:?}", v.name, d.notes));
        assert_eq!((on_hub(&fake, &d).len(), fake.0.borrow().dpcd[0x100]), (2, 10));
        if shared_plls(v) {
            // One PLL for the link, at the speed it came up at.
            let plls: Vec<_> = d.plls.iter().map(|l| (l.khz, l.dp, l.id)).collect();
            let config = fake.0.borrow().configs[&0];
            if d.dp_external() {
                assert_eq!((plls, config >> 4 & 3), (vec![], 3));
            } else {
                assert_eq!((plls, config >> 2 & 3), (vec![(270_000, true, 2); 2], 2));
            }
        }
        assert!(!d.poll());
        // The hub forgets the training.
        fake.0.borrow_mut().dpcd[0x103..0x107].fill(0);
        assert!(d.poll() && !d.poll());
        assert!(d.lit.is_empty() && !hub.awake(&[1]) && !hub.awake(&[2]));
        d.show(&heads, &FB).unwrap();
        assert_eq!(on_hub(&fake, &d).len(), 2);
        // Nothing trains: an error, and nothing left behind.
        d.show(&[(1, 0, 0, 1920, 1080)], &FB).unwrap();
        fake.0.borrow_mut().trains = 0;
        d.show(&[(1, 0, 0, 1920, 1080), heads[0]], &FB).unwrap();
        assert!(d.lit.len() == 1 && !fake.0.borrow().on.contains(&0));
        assert_eq!(fake.0.borrow().rows(), []);
        fake.0.borrow_mut().trains = 540_000;
        d.show(&heads, &FB).unwrap();
        assert_eq!(on_hub(&fake, &d).len(), 2);
        // One monitor in its place: an ordinary link again.
        hub.gone(true);
        fake.0.borrow_mut().hpd[0] = false;
        assert!(d.poll());
        fake.0.borrow_mut().hub = None;
        fake.0.borrow_mut().hpd[0] = true;
        assert!(d.poll());
        assert_eq!(d.outputs(), [Some(FHD), Some(FHD), None, None]);
        d.show(&[(0, 0, 0, 1920, 1080)], &FB).unwrap();
        assert_eq!(fake.0.borrow().mode(0), 0);
        if v.name == "3.5.0" {
            assert_eq!(fake.0.borrow().awake(), 1);
        }
        hub.clean();
    }
}

/// Four monitors get what the link has room for, and a hub with one is an
/// ordinary monitor until there is another.
#[test]
fn a_hub_shares_its_link() {
    let hub = with_hub(&[QHD, FHD, FHD, FHD]);
    let (fake, mut d) = hub_arrives(&regs::DCN_3_0_0, 270_000, &hub);
    // At 5.4 Gbit/s three take 14 slots of 63: not enough is left for the
    // fourth's best size.
    assert_eq!(d.outputs(), [None, Some(FHD), Some((1024, 768)), Some(FHD), Some(FHD), Some(FHD)]);
    let heads = [(3, 0, 0, 1920, 1080), (4, 0, 0, 1920, 1080), (5, 0, 0, 1920, 1080)];
    // The link comes up at half of that: two fit.
    d.show(&heads, &FB).unwrap();
    assert_eq!(on_hub(&fake, &d), [FHD, FHD]);
    assert!(d.notes.iter().any(|n| n.contains("no room")), "{:?}", d.notes);
    hub.clean();

    // Three equal ones get the same, though two would fit at their best.
    let hub = with_hub(&[QHD, QHD, QHD]);
    let (_, d) = hub_arrives(&regs::DCN_3_0_0, 540_000, &hub);
    assert_eq!(d.outputs(), [None, Some(FHD), Some((1024, 768)), Some((1024, 768)), Some((1024, 768))]);
    // A narrow way to the monitor.
    let hub = with_hub(&[QHD, FHD]);
    hub.narrow(600);
    let (_, d) = hub_arrives(&regs::DCN_3_0_0, 540_000, &hub);
    assert_eq!(d.outputs(), [None, Some(FHD), Some((1024, 768)), Some(FHD)]);
    // USB-C with USB data on it: two lanes.
    let hub = with_hub(&[FHD, FHD]);
    let (fake, d) = card_on(&regs::DCN_3_1_4, 540_000, false, |rom| rom[0x708] = 0x18, Some(hub.clone()));
    let mut d = d.unwrap();
    assert!((0..4).any(|_| d.poll()));
    d.show(&[(2, 0, 0, 1920, 1080), (3, 0, 0, 1920, 1080)], &FB).unwrap();
    assert_eq!((on_hub(&fake, &d).len(), fake.0.borrow().dpcd[0x101] & 7), (2, 2));
    hub.clean();

    let hub = with_hub(&[FHD]);
    let (fake, mut d) = hub_arrives(&regs::DCN_3_0_0, 540_000, &hub);
    assert!(!hub.streams() && d.outputs() == [Some(FHD); 2]);
    d.show(&[(0, 0, 0, 1920, 1080)], &FB).unwrap();
    hub.plug(&[2], monitor(QHD));
    assert!(!d.poll() && d.poll() && !d.poll());
    assert_eq!(d.outputs(), [None, Some(FHD), Some(FHD), Some(QHD)]);
    d.show(&[(2, 0, 0, 1920, 1080), (3, 0, 0, 2560, 1440)], &FB).unwrap();
    assert_eq!(on_hub(&fake, &d), [FHD, QHD]);
    hub.clean();
}

/// The firmware's picture on a hub stays until the driver is up, then the
/// hub is asked for what it really has; one with one monitor is let be.
#[test]
fn the_firmware_on_a_hub() {
    for v in ALL {
        for n in [1, 2] {
            let hub = with_hub(&[FHD, QHD][..n]);
            let (fake, d) = card_on(v, 540_000, false, |_| {}, Some(hub.clone()));
            let mut d = d.unwrap();
            // As the firmware trained it.
            {
                let mut s = fake.0.borrow_mut();
                s.dpcd[0x100..0x104].copy_from_slice(&[10, 0x84, 0, 1]);
                s.dpcd[0x104..0x107].fill(1);
                s.on.insert(0);
            }
            assert_eq!(d.outputs(), [Some(FHD); 2]);
            assert!(d.firmware_heads().is_some() && !hub.streams());
            let news = (0..4).filter(|_| d.poll()).count();
            if n == 1 {
                // It may have sent its picture as one of several.
                fake.0.borrow_mut().set(regs::DIG0_DIG_BE_CNTL::REG, 0, regs::DIG0_DIG_BE_CNTL::DIG_MODE, 5);
                fake.0.borrow_mut().set(regs::DIG0_DIG_BE_CLK_CNTL::REG, 0, regs::DIG0_DIG_BE_CLK_CNTL::DIG_BE_MODE, 5);
                fake.0.borrow_mut().set(regs::DP0_DP_MSE_SAT0::REG, 0, regs::DP0_DP_MSE_SAT0::DP_MSE_SAT_SLOT_COUNT0, 14);
                assert!(hub.wr(0x111, &[1]));
                d.show(&[(0, 0, 0, 1920, 1080)], &FB).unwrap();
                assert!(!hub.streams() && d.lit.len() == 1, "{}", v.name);
                assert_eq!(fake.0.borrow().mode(0), 0);
                continue;
            }
            assert_eq!((news, hub.streams(), d.firmware_heads().is_some()), (1, true, false), "{}", v.name);
            {
                assert_eq!(d.outputs(), [None, Some(FHD), Some(FHD), Some(QHD)]);
                d.show(&[(2, 0, 0, 1920, 1080), (3, 0, 0, 2560, 1440)], &FB).unwrap();
                assert_eq!(on_hub(&fake, &d), [FHD, QHD]);
            }
            hub.clean();
        }
    }
}
