//! Lighting monitors: finding what is plugged into each connector, giving
//! it a mode (PLL, PHY, DisplayPort link training, transcoder), sharing the
//! data buffer between the pipes and scaling the picture.
//!
//! The registers and the order they are written in follow the Intel
//! Programmer's Reference Manuals (Display volumes, "Sequences for
//! DisplayPort / HDMI and DVI") and the Linux i915 driver's display code
//! (MIT licensed), written again in Rust for justOS. The hardware is behind
//! the [`Io`] trait, so the logic runs in tests.
//!
//! USB-C sockets and the other Type-C ports are in `typec.rs`, what only
//! Broadwell does in `bdw.rs`, sound in `audio.rs`, the core clock in
//! `cdclk.rs`, several monitors on one plug in `hub.rs` and `mst.rs`, Meteor
//! Lake's PHYs and PLLs in `cx0.rs` and the power it asks for in `demand.rs`.
//!
//! Left out on purpose: monitors behind Thunderbolt or USB4, laptop panels
//! the firmware did not light (their power sequence and backlight).

use crate::clocks::{self, Drive, Gen, Pll};
use crate::monitor::{self, Child, Monitor, Timing};
use crate::{reg, LitPipe, PlaneSetting};
use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};

#[path = "audio.rs"]
mod audio;
#[path = "bdw.rs"]
mod bdw;
#[path = "cdclk.rs"]
mod cdclk;
#[path = "cx0.rs"]
pub(crate) mod cx0;
#[path = "demand.rs"]
mod demand;
#[path = "hub.rs"]
mod hub;
#[path = "typec.rs"]
mod typec;
#[cfg(test)]
pub(crate) use bdw::wrpll;
#[cfg(test)]
pub(crate) use typec::dividers;
pub(crate) use typec::tc_of;

/// The registers and a clock.
pub trait Io {
    fn rd(&self, r: usize) -> u32;
    fn wr(&self, r: usize, v: u32);
    /// Waits at least `n` microseconds.
    fn us(&self, n: u32);

    fn rmw(&self, r: usize, clear: u32, set: u32) {
        self.wr(r, self.rd(r) & !clear | set);
    }
    fn wait(&self, r: usize, mask: u32, value: u32, us: u32) -> bool {
        let step = (us / 100).clamp(10, 1000);
        let mut waited = 0;
        loop {
            if self.rd(r) & mask == value {
                return true;
            }
            if waited >= us {
                return false;
            }
            self.us(step);
            waited += step;
        }
    }
}

const ON: u32 = 1 << 31;

// Per transcoder, 0x1000 apart; the laptop panel's own is at 0xF000.
const TRANS_HTOTAL: usize = 0x6_0000;
const TRANS_HBLANK: usize = 0x6_0004;
const TRANS_HSYNC: usize = 0x6_0008;
const TRANS_VTOTAL: usize = 0x6_000C;
const TRANS_VBLANK: usize = 0x6_0010;
const TRANS_VSYNC: usize = 0x6_0014;
const TRANS_VSYNCSHIFT: usize = 0x6_0028;
const TRANS_MULT: usize = 0x6_002C;
const TRANS_DATA_M: usize = 0x6_0030;
const TRANS_DATA_N: usize = 0x6_0034;
const TRANS_LINK_M: usize = 0x6_0040;
const TRANS_LINK_N: usize = 0x6_0044;
const TRANS_CONTEXT_LATENCY: usize = 0x6_007C;
const DIP_CTL: usize = 0x6_0200;
const DIP_AVI: usize = 0x6_0220;
const TRANS_FUNC: usize = 0x6_0400;
const TRANS_FUNC2: usize = 0x6_0404;
const TRANS_MSA_MISC: usize = 0x6_0410;
const TGL_DP_TP_CTL: usize = 0x6_0540;
const TRANS_CLK_SEL: usize = 0x4_6140;

// Per pipe, 0x1000 apart.
const PIPE_MISC: usize = 0x7_0030;
const PIPE_CHICKEN: usize = 0x7_0038;
const PIPE_MBUS_DBOX: usize = 0x7_003C;
const CUR_WM: usize = 0x7_0140;
const CUR_BUF_CFG: usize = 0x7_017C;
const PLANE_COLOR_CTL: usize = 0x7_01CC;
const PLANE_KEYVAL: usize = 0x7_0194;
const PLANE_KEYMSK: usize = 0x7_0198;
const PLANE_KEYMAX: usize = 0x7_01A0;
const PLANE_AUX_DIST: usize = 0x7_01C0;
const PLANE_WM: usize = 0x7_0240;
const PLANE_WM_TRANS: usize = 0x7_0268;
const PLANE_NV12_BUF_CFG: usize = 0x7_0278;
const PLANE_BUF_CFG: usize = 0x7_027C;
// Per pipe, 0x800 apart.
const PS_PWR_GATE: usize = 0x6_8160;
const PS_WIN_POS: usize = 0x6_8170;
const PS_WIN_SZ: usize = 0x6_8174;
const PS_CTRL: usize = 0x6_8180;
const PS_VPHASE: usize = 0x6_8188;
const PS_HPHASE: usize = 0x6_8194;
const GAMMA_MODE: usize = 0x4_A480;
const WM_LINETIME: usize = 0x4_5270;

// Per DDI, 0x100 apart.
const DDI_BUF_CTL: usize = 0x6_4000;
const DDI_BUF_IDLE: u32 = 1 << 7;
const DP_TP_CTL: usize = 0x6_4040;
const AUX_CTL: usize = 0x6_4010;

const MBUS_CTL: usize = 0x4_438C;
const CDCLK_CTL: usize = 0x4_6000;
const DC_STATE_EN: usize = 0x4_5504;
const PW_CTL2: usize = 0x4_5404;
/// Meteor Lake: how long the memory takes to wake, in microseconds.
const LATENCY: usize = 0x4_5780;
/// The data buffer's slices.
const BUFFER_SLICES: [usize; 4] = [0x4_5008, 0x4_4FE8, 0x4_4300, 0x4_4304];
const PW_AUX2: usize = 0x4_5444;
const PW_DDI2: usize = 0x4_5454;
const FUSE_STATUS: usize = 0x4_2000;
const DFSM: usize = 0x5_1000;
const DSSM: usize = 0x5_1004;
const PCODE: usize = 0x13_8124;
const PCODE_DATA: usize = 0x13_8128;
const PCODE_DATA1: usize = 0x13_812C;

const SDEISR: usize = 0xC_4000;
const SHOTPLUG_DDI: usize = 0xC_4030;
const SHOTPLUG_TC: usize = 0xC_4034;
const GMBUS0: usize = 0xC_5100;
const GMBUS1: usize = 0xC_5104;
const GMBUS2: usize = 0xC_5108;
const GMBUS3: usize = 0xC_510C;
const GMBUS4: usize = 0xC_5110;
const GMBUS5: usize = 0xC_5120;
const SOUTH_CLOCK_GATE: usize = 0xC_2020;

/// The laptop panel's transcoder, after A to D.
const EDP: u8 = 4;

fn tr(t: u8, r: usize) -> usize {
    r + if t == EDP { 0xF000 } else { t as usize * 0x1000 }
}
fn pi(p: u8, r: usize) -> usize {
    r + p as usize * 0x1000
}
fn ps(p: u8, r: usize) -> usize {
    r + p as usize * 0x800
}

/// The south bridge's display half (hot-plug pins, DDC pins).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pch {
    /// Lynx and Wildcat Point, on desktops.
    Lpt,
    /// The same inside a laptop processor.
    LptLp,
    Spt,
    Cnp,
    Icp,
    Tgp,
    Jsp,
    Adp,
    /// Meteor Lake's own.
    Mtp,
}

impl Pch {
    /// From the PCI id of the ISA bridge.
    pub fn of(device: u16) -> Option<Pch> {
        Some(match device & 0xFF80 {
            0x8C00 | 0x8C80 => Pch::Lpt,
            0x9C00 | 0x9C80 => Pch::LptLp,
            0xA100 | 0x9D00 | 0xA280 | 0xA380 => Pch::Spt,
            0xA300 | 0x9D80 | 0x0280 | 0x0680 => Pch::Cnp,
            0x3480 | 0x3880 | 0x4B00 => Pch::Icp,
            0xA080 | 0x4380 => Pch::Tgp,
            0x4D80 => Pch::Jsp,
            0x7A80 | 0x5180 | 0x7A00 | 0x5480 => Pch::Adp,
            _ => return None,
        })
    }
    /// The one that comes with the chip, when the bridge is unknown.
    pub fn usual(gen: Gen) -> Pch {
        match gen {
            Gen::Bdw => Pch::LptLp,
            Gen::Skl => Pch::Spt,
            Gen::Icl | Gen::Ehl => Pch::Icp,
            Gen::Tgl | Gen::Rkl => Pch::Tgp,
            Gen::Adls | Gen::Adlp => Pch::Adp,
            Gen::Mtl | Gen::Lnl => Pch::Mtp,
        }
    }
}

/// What the driver knows of the chip before it reads its registers.
pub struct Chip {
    /// None: only the pipes the firmware lit are used, as they are.
    pub gen: Option<Gen>,
    pub ver: u32,
    pub device: u16,
    pub pch: Option<Pch>,
    /// The video BIOS table's connectors.
    pub children: Vec<Child>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sink {
    /// DisplayPort: fastest link, most lanes, DPCD revision, training
    /// interval.
    Dp { rate: u32, lanes: u32, rev: u8, interval: u8, enhanced: bool },
    Tmds,
}

#[derive(Clone, Debug)]
struct Port {
    ddi: u8,
    /// The combo PHY; it means nothing on a Type-C port.
    phy: u8,
    /// The Type-C port, from 0, and what the display has of its plug.
    tc: Option<u8>,
    plug: typec::Plugged,
    /// The plug speaks Thunderbolt or USB4: said once.
    tunnel: bool,
    aux: u8,
    ddc: u8,
    hpd: u32,
    dp: bool,
    hdmi: bool,
    internal: bool,
    /// DDI_BUF_CTL's bits that describe the board's wiring.
    wiring: u32,
    /// The hot-plug pin reads as it should.
    hpd_works: bool,
    live: bool,
    seen: bool,
    plugged: Option<(Sink, Monitor)>,
    /// It has no hardware: a monitor behind the hub on another port.
    behind: Option<hub::Behind>,
    /// The hub on this port, when it takes several pictures.
    trunk: Option<hub::Trunk>,
    /// An adapter or a hub, and how many monitors it said it had, when the
    /// driver looked and the last time.
    branch: bool,
    sinks: Option<u8>,
    sinks_seen: Option<u8>,
}

impl Port {
    fn name(&self, gen: Gen) -> String {
        if let Some(b) = self.behind {
            return format!("{}.{}", Port { behind: None, ..self.clone() }.name(gen), b.place.name());
        }
        if let Some(tc) = self.tc {
            return format!("DDI TC{}", tc + 1);
        }
        match (gen, self.ddi) {
            (Gen::Rkl | Gen::Adls, d @ 3..) => format!("DDI TC{}", d - 2),
            (_, d) => format!("DDI {}", (b'A' + d) as char),
        }
    }
}

/// A pipe that shows something.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lit {
    pipe: u8,
    trans: u8,
    port: Option<usize>,
    /// What the monitor gets.
    width: u32,
    height: u32,
    /// What the pipe reads: smaller when it is scaled.
    src: (u32, u32),
    clock_khz: u32,
    htotal: u32,
    dp: bool,
    lanes: u32,
    /// The link's rate, when the driver set it.
    rate: u32,
    sound: bool,
    ours: bool,
    lost: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Out {
    Port(usize),
    /// A pipe the firmware lit on a connector the driver leaves alone.
    Pipe(u8),
}

/// A rectangle of the picture for an output: (output, x, y, width, height).
pub type Head = (u32, u32, u32, u32, u32);

pub struct Display<I: Io> {
    pub io: I,
    chip: Chip,
    ref_khz: u32,
    cdclk_khz: u32,
    /// It did not change when asked.
    clock_stuck: bool,
    ports: Vec<Port>,
    lit: Vec<Lit>,
    outs: Vec<Out>,
    /// The firmware's registers, pipe by pipe, in the order to write them.
    saved: Vec<(u8, Vec<(usize, u32)>)>,
    firmware: Vec<Lit>,
    /// The pipes' buffers are no longer the firmware's.
    touched: bool,
    powered: bool,
    latency_us: u32,
    /// For the journal.
    pub notes: Vec<String>,
}

impl<I: Io> Display<I> {
    /// Reads what the firmware left lit and looks at every connector.
    pub fn new(io: I, chip: Chip) -> Display<I> {
        let mut d = Display {
            io,
            chip,
            ref_khz: 24_000,
            cdclk_khz: 0,
            clock_stuck: false,
            ports: Vec::new(),
            lit: Vec::new(),
            outs: Vec::new(),
            saved: Vec::new(),
            firmware: Vec::new(),
            touched: false,
            powered: false,
            latency_us: 0,
            notes: Vec::new(),
        };
        if d.chip.ver >= 11 {
            d.ref_khz = [24_000, 19_200, 38_400][(d.io.rd(DSSM) >> 29).min(2) as usize];
        }
        if let Some(gen) = d.chip.gen {
            // The firmware must have started the display engine: its core
            // clock's PLL runs.
            let pll = match gen {
                Gen::Bdw => 0x13_0040,
                Gen::Skl => 0x4_6010,
                _ => 0x4_6070,
            };
            let runs = if gen == Gen::Bdw { d.bdw_cdclk().is_some() } else { d.io.rd(pll) & (ON | 1 << 30) == ON | 1 << 30 };
            if !runs {
                d.notes.push(format!("the firmware did not start the display engine (clock PLL {:#010x}): no modes set", d.io.rd(pll)));
                d.chip.gen = None;
            }
        }
        if let Some(gen) = d.chip.gen {
            d.cdclk_khz = d.clock_now();
            d.ports = d.find_ports(gen);
        }
        d.find_lit();
        d.firmware = d.lit.clone();
        d.saved = d.lit.iter().map(|l| (l.pipe, d.save(l.pipe))).collect();
        d.outs = d.lit.iter().map(|l| l.port.map_or(Out::Pipe(l.pipe), Out::Port)).collect();
        for i in 0..d.ports.len() {
            if !d.ports[i].internal && !d.outs.contains(&Out::Port(i)) {
                d.outs.push(Out::Port(i));
            }
        }
        if let Some(gen) = d.chip.gen {
            if d.ports.iter().any(|p| !p.internal) {
                d.power_up(gen);
            }
            d.start_hotplug();
            for i in 0..d.ports.len() {
                let lit = d.lit.iter().any(|l| l.port == Some(i));
                let live = d.live(gen, i, d.io.rd(SDEISR));
                let p = &mut d.ports[i];
                p.hpd_works = live || !lit;
                (p.live, p.seen) = (live, live);
                if (live || lit) && !p.internal {
                    d.probe(i);
                    d.sound_on(i);
                }
            }
        }
        d
    }

    fn note(&mut self, s: String) {
        self.notes.push(s);
    }

    // ------------------------------------------------------------------
    // The board

    fn find_ports(&self, gen: Gen) -> Vec<Port> {
        let pch = self.chip.pch.unwrap_or(Pch::usual(gen));
        // (DDI, PHY)
        let table: &[(u8, u8)] = match gen {
            Gen::Bdw | Gen::Skl => &[(1, 1), (2, 2), (3, 3)],
            Gen::Icl | Gen::Tgl | Gen::Adlp | Gen::Mtl | Gen::Lnl => &[(0, 0), (1, 1)],
            Gen::Ehl => &[(0, 0), (1, 1), (2, 2), (3, 0)],
            Gen::Rkl => &[(0, 0), (1, 1), (3, 2), (4, 3)],
            Gen::Adls => &[(0, 0), (3, 1), (4, 2), (5, 3), (6, 4)],
        };
        // Only the firmware's table tells which Type-C ports are wired.
        let type_c = (2..=8).filter(|&d| tc_of(gen, d).is_some()).map(|d| (d, d));
        let kids = &self.chip.children;
        let ddi_of = |letter: u8| match (gen, letter) {
            (Gen::Rkl, 2..) | (Gen::Adls, 1..) => letter + if gen == Gen::Rkl { 1 } else { 2 },
            (Gen::Adlp | Gen::Mtl | Gen::Lnl, 5..) => letter - 2,
            // Combo ports no laptop chip has.
            (Gen::Adlp | Gen::Mtl | Gen::Lnl, 3 | 4) => 0xFF,
            _ => letter,
        };
        let mut out = Vec::new();
        for (ddi, phy) in table.iter().copied().chain(type_c) {
            let tc = tc_of(gen, ddi);
            let kid = kids.iter().find(|c| ddi_of(c.letter) == ddi);
            if kid.is_none() && (!kids.is_empty() || tc.is_some() || (gen == Gen::Ehl && ddi == 3)) {
                continue;
            }
            if gen == Gen::Bdw && !self.bdw_strapped(ddi) {
                continue;
            }
            if gen == Gen::Ehl && ddi == 3 {
                // DDI D takes PHY A's place; both cannot be.
                out.retain(|p: &Port| p.ddi != 0);
            }
            let usual_ddc = match (pch, gen, ddi) {
                _ if tc.is_some() => ddi - if gen == Gen::Icl { 2 } else { 3 } + 9,
                (Pch::Lpt | Pch::LptLp | Pch::Spt, _, 1) => 5,
                (Pch::Lpt | Pch::LptLp | Pch::Spt, _, 2) => 4,
                (Pch::Lpt | Pch::LptLp | Pch::Spt, _, _) => 6,
                (Pch::Cnp, Gen::Rkl, _) => phy + 1,
                (Pch::Cnp, _, 3) => 4,
                (Pch::Cnp, ..) => ddi,
                (_, _, 0) => 1,
                (_, Gen::Adls, _) => phy + 8,
                (_, _, 1) => 2,
                (_, Gen::Ehl, 2) => 9,
                (_, Gen::Ehl, _) => 1,
                (_, _, _) => phy + 7,
            };
            let said = kid.map_or(0, |c| c.ddc_pin);
            let ddc = match (pch, gen, said) {
                (_, _, 0) => usual_ddc,
                (Pch::Lpt | Pch::LptLp | Pch::Spt, ..) => said,
                (Pch::Cnp, _, 3) => 4,
                (Pch::Cnp, _, 4) => 3,
                (Pch::Cnp, ..) => said,
                (_, Gen::Rkl, 3 | 4) => said + 6,
                (_, Gen::Adls, 2..=5) => said + 7,
                (_, Gen::Adlp | Gen::Mtl | Gen::Lnl, 3..=6) => said + 6,
                (_, _, 4..=9) => said + 5,
                _ => said,
            };
            let aux = kid.and_then(|c| c.aux).map_or(ddi, |a| match (gen, a) {
                (Gen::Adls, 1..) => a + 2,
                (Gen::Rkl, 2..) => a + 1,
                (Gen::Adlp | Gen::Mtl | Gen::Lnl, 5..) => a - 2,
                _ => a,
            });
            let hpd = match (pch, gen, ddi) {
                (Pch::Spt | Pch::Cnp, Gen::Rkl, 3) => 1 << 22,
                (Pch::Spt | Pch::Cnp, Gen::Rkl, 4) => 1 << 23,
                (Pch::Spt | Pch::Cnp, _, 0) => 1 << 24,
                (Pch::Lpt | Pch::LptLp | Pch::Spt | Pch::Cnp, ..) => 1 << (20 + ddi),
                (_, Gen::Ehl, 2) => 1 << 24 | 1 << 18,
                (_, Gen::Ehl, 3) => 1 << 16,
                (_, Gen::Icl, 3..) => 1 << (24 + ddi - 2),
                (_, Gen::Icl, 2) => 1 << 24,
                (_, _, 0..=2) => 1 << (16 + ddi),
                _ => 1 << (24 + ddi - 3),
            };
            let mut wiring = self.io.rd(if gen.cx0() { cx0::buf_ctl(ddi) } else { ddi_reg(ddi, DDI_BUF_CTL) }) & if gen.ver() <= 9 { 1 << 16 | 1 << 4 } else { 1 << 16 };
            if kid.is_some_and(|c| c.lane_reversal) {
                wiring |= 1 << 16;
            }
            out.push(Port {
                ddi,
                phy,
                tc,
                plug: Default::default(),
                tunnel: false,
                aux,
                ddc,
                hpd,
                dp: kid.is_none_or(|c| c.dp),
                hdmi: kid.is_none_or(|c| c.hdmi),
                internal: kid.map_or(ddi == 0, |c| c.internal),
                wiring,
                hpd_works: true,
                live: false,
                seen: false,
                plugged: None,
                behind: None,
                trunk: None,
                branch: false,
                sinks: None,
                sinks_seen: None,
            });
        }
        out
    }

    fn find_lit(&mut self) {
        for pipe in 0..4u8 {
            let src = self.io.rd(pi(pipe, reg::PIPESRC));
            if self.io.rd(pi(pipe, reg::PLANE_CTL)) & reg::PLANE_ENABLE == 0 || src == 0 {
                continue;
            }
            let src = ((src >> 16) + 1, (src & 0xFFFF) + 1);
            let mut lit = Lit {
                pipe,
                trans: pipe,
                port: None,
                width: src.0,
                height: src.1,
                src,
                clock_khz: 0,
                htotal: src.0 + 160,
                dp: false,
                lanes: 4,
                rate: 0,
                sound: false,
                ours: false,
                lost: 0,
            };
            let mut func = self.io.rd(tr(pipe, TRANS_FUNC));
            if self.chip.ver < 12 && func & ON == 0 {
                let f = self.io.rd(tr(EDP, TRANS_FUNC));
                let input = match f >> 12 & 7 {
                    5 => 1,
                    6 => 2,
                    _ => 0,
                };
                if f & ON != 0 && input == pipe {
                    (func, lit.trans) = (f, EDP);
                }
            }
            if func & ON != 0 {
                let (h, v) = (self.io.rd(tr(lit.trans, TRANS_HTOTAL)), self.io.rd(tr(lit.trans, TRANS_VTOTAL)));
                if h != 0 && v != 0 {
                    (lit.width, lit.height) = ((h & 0xFFFF) + 1, (v & 0xFFFF) + 1);
                    lit.htotal = (h >> 16) + 1;
                    // The firmware's modes are 60 Hz ones.
                    lit.clock_khz = (lit.htotal as u64 * ((v >> 16) + 1) as u64 * 61 / 1000) as u32;
                }
                lit.dp = func >> 24 & 7 >= 2;
                lit.lanes = (func >> 1 & 7) + 1;
                let ddi = if lit.trans == EDP {
                    0
                } else if self.chip.ver >= 12 {
                    (func >> 27 & 15).wrapping_sub(1) as u8
                } else {
                    (func >> 28 & 7) as u8
                };
                // Bigger lanes than the driver's pipes, or MST: not ours.
                lit.port = self.ports.iter().position(|p| p.ddi == ddi && !p.internal && func >> 24 & 7 <= 2);
            }
            if lit.clock_khz == 0 {
                lit.clock_khz = (lit.htotal as u64 * (lit.height as u64 + 40) * 61 / 1000) as u32;
            }
            self.lit.push(lit);
        }
    }

    fn plane_regs(pipe: u8) -> [usize; 5] {
        [reg::PLANE_CTL, reg::PLANE_STRIDE, reg::PLANE_POS, reg::PLANE_OFFSET, reg::PLANE_SIZE].map(|r| pi(pipe, r))
    }

    fn save(&self, pipe: u8) -> Vec<(usize, u32)> {
        if self.is_bdw() {
            return Self::bdw_registers(pipe).into_iter().map(|r| (r, self.io.rd(r))).collect();
        }
        let mut regs = vec![pi(pipe, reg::PIPESRC)];
        regs.extend([PS_PWR_GATE, PS_CTRL, PS_VPHASE, PS_HPHASE, PS_WIN_POS, PS_WIN_SZ].map(|r| ps(pipe, r)));
        regs.extend((0..8).flat_map(|i| [pi(pipe, PLANE_WM + i * 4), pi(pipe, CUR_WM + i * 4)]));
        regs.extend([PLANE_WM_TRANS, PLANE_BUF_CFG, CUR_BUF_CFG].map(|r| pi(pipe, r)));
        regs.extend(Self::plane_regs(pipe));
        // The surface last: it arms the update at the next frame.
        regs.push(pi(pipe, reg::PLANE_SURF));
        regs.into_iter().map(|r| (r, self.io.rd(r))).collect()
    }

    // ------------------------------------------------------------------
    // What the kernel asks

    /// Each output: its preferred size if something is plugged in.
    pub fn outputs(&self) -> Vec<Option<(u32, u32)>> {
        self.outs
            .iter()
            .map(|o| match o {
                Out::Pipe(p) => self.lit.iter().find(|l| l.pipe == *p).map(|l| (l.width, l.height)),
                Out::Port(i) => {
                    let lit = self.lit.iter().find(|l| l.port == Some(*i));
                    let best = self.candidates(*i, 0, 0).first().map(|t| (t.width(), t.height()));
                    match (best, lit) {
                        (Some(b), _) => Some(b),
                        (None, Some(l)) => Some((l.width, l.height)),
                        _ => None,
                    }
                }
            })
            .collect()
    }

    /// The sizes the screen can have.
    pub fn modes(&self) -> Vec<(u32, u32)> {
        const USUAL: &[(u32, u32)] = &[
            (640, 480),
            (800, 600),
            (1024, 768),
            (1280, 720),
            (1280, 800),
            (1280, 1024),
            (1366, 768),
            (1440, 900),
            (1600, 900),
            (1680, 1050),
            (1920, 1080),
            (1920, 1200),
            (2560, 1440),
            (2560, 1600),
            (3440, 1440),
            (3840, 2160),
        ];
        let sizes: Vec<_> = self.outputs().into_iter().flatten().collect();
        let mut out: Vec<(u32, u32)> = self.firmware.iter().take(1).map(|l| l.src).collect();
        out.extend(&sizes);
        out.extend(USUAL.iter().filter(|u| sizes.iter().any(|s| u.0 <= s.0 && u.1 <= s.1)));
        out.retain(|m| m.0 >= 640 && m.1 >= 480);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Whether these heads are just what the firmware showed.
    pub fn is_firmware(&self, size: (u32, u32), heads: &[Head]) -> bool {
        match (&self.lit[..], heads) {
            ([l], [h]) => !l.ours && l.src == size && (h.1, h.2, h.3, h.4) == (0, 0, size.0, size.1) && self.lit_of(h.0).is_some(),
            _ => false,
        }
    }

    fn lit_of(&self, output: u32) -> Option<&Lit> {
        match *self.outs.get(output as usize)? {
            Out::Pipe(p) => self.lit.iter().find(|l| l.pipe == p),
            Out::Port(i) => self.lit.iter().find(|l| l.port == Some(i)),
        }
    }

    /// Lights what the heads need. Then, output by output, the pipe that
    /// shows it (empty size: none), for `plan_planes`.
    pub fn prepare(&mut self, heads: &[Head]) -> Option<Vec<LitPipe>> {
        // The core clock first: changing it takes every picture down.
        let fastest = heads.iter().filter_map(|h| match *self.outs.get(h.0 as usize)? {
            Out::Port(p) if !self.lit_of(h.0).is_some_and(|l| l.width >= h.3 && l.height >= h.4) => self.candidates(p, h.3, h.4).first().map(|t| t.clock_khz.max(self.sound_pixels(p, t))),
            _ => None,
        });
        if let Some(khz) = fastest.max() {
            self.raise_clock(khz);
        }
        // A change behind a hub can take the hub's other pictures down: all
        // the changes first.
        for h in heads {
            if let Some(&Out::Port(p)) = self.outs.get(h.0 as usize) {
                if self.ports[p].behind.is_some() && self.lit_of(h.0).is_some_and(|l| l.width < h.3 || l.height < h.4) {
                    self.dark(p);
                }
            }
        }
        for (i, h) in heads.iter().enumerate() {
            if h.3 == 0 || h.4 == 0 || heads[..i].iter().any(|o| o.0 == h.0) {
                return None;
            }
            // The scaler's limit.
            let max = if self.chip.ver >= 11 { 5120 } else { 4096 };
            if h.3 > max || h.4 > 4096 || self.is_bdw() && h.2 > 4095 {
                return None;
            }
            match *self.outs.get(h.0 as usize)? {
                Out::Pipe(_) => {}
                Out::Port(p) => {
                    // One the firmware lit keeps its mode while it is
                    // large enough.
                    let enough = self.lit_of(h.0).is_some_and(|l| l.width >= h.3 && l.height >= h.4);
                    if !enough && !self.light(p, h.3, h.4) {
                        return None;
                    }
                }
            }
            let l = self.lit_of(h.0)?;
            if h.3 > l.width || h.4 > l.height {
                return None;
            }
        }
        let none = LitPipe { pipe: 0, width: 0, height: 0 };
        Some((0..self.outs.len() as u32).map(|o| self.lit_of(o).map_or(none, |l| LitPipe { pipe: l.pipe as usize, width: l.width, height: l.height })).collect())
    }

    /// Shows the planes; pipes without one go dark.
    pub fn show(&mut self, planes: &[PlaneSetting]) {
        let sizes: Vec<Option<(u32, u32)>> = self
            .lit
            .iter()
            .map(|l| planes.iter().find(|q| q.pipe == l.pipe as usize).map(|q| ((q.size & 0xFFFF) + 1, (q.size >> 16) + 1)))
            .collect();
        let resized = self.lit.iter().zip(&sizes).any(|(l, s)| s.is_some_and(|s| s != l.src));
        if resized || self.touched || self.lit.iter().any(|l| l.ours) {
            for l in &self.lit {
                self.plane_off(l.pipe);
            }
            self.io.us(40_000);
            for (l, s) in self.lit.iter_mut().zip(&sizes) {
                l.src = s.unwrap_or(l.src);
            }
            for l in &self.lit {
                self.fit(l);
            }
            if self.is_bdw() {
                self.bdw_watermarks();
                self.touched = true;
            } else if let Some(gen) = self.chip.gen {
                self.share(gen);
                self.touched = true;
            }
        }
        for l in &self.lit {
            let Some(q) = planes.iter().find(|q| q.pipe == l.pipe as usize) else {
                self.plane_off(l.pipe);
                continue;
            };
            let io = &self.io;
            let ctl = match self.saved.iter().find(|s| s.0 == l.pipe) {
                // Linear (tiling bits 12:10 clear), the firmware's format.
                Some(s) if !l.ours => s.1.iter().find(|r| r.0 == pi(l.pipe, reg::PLANE_CTL)).map_or(0, |r| r.1) & !(7 << 10),
                _ if self.chip.ver >= 11 => {
                    // No gamma, no alpha.
                    io.wr(pi(l.pipe, PLANE_COLOR_CTL), 1 << 13);
                    4 << 24
                }
                _ if self.is_bdw() => 6 << 26,
                _ => 4 << 24 | 1 << 13,
            };
            if self.is_bdw() {
                self.bdw_plane(l.pipe, ctl, q);
                continue;
            }
            for (r, v) in Self::plane_regs(l.pipe).into_iter().zip([ctl | reg::PLANE_ENABLE, q.stride, 0, q.offset, q.size]) {
                io.wr(r, v);
            }
            io.wr(pi(l.pipe, reg::PLANE_SURF), q.surf);
        }
    }

    /// Puts back the firmware's picture; false if its monitor is gone or
    /// has another mode by now.
    pub fn restore(&mut self) -> bool {
        let Some(home) = self.firmware.first().cloned() else { return false };
        let same = |l: &Lit| !l.ours && l.pipe == home.pipe;
        if !self.lit.iter().any(same) {
            return false;
        }
        for l in &self.lit {
            if l.ours || self.touched {
                self.plane_off(l.pipe);
            }
        }
        if self.touched || self.lit.iter().any(|l| l.ours) {
            self.io.us(40_000);
        }
        for l in self.lit.iter_mut().filter(|l| !l.ours) {
            for (_, regs) in self.saved.iter().filter(|s| s.0 == l.pipe) {
                for &(r, v) in regs {
                    self.io.wr(r, v);
                }
            }
            l.src = self.firmware.iter().find(|f| f.pipe == l.pipe).map_or(l.src, |f| f.src);
        }
        self.touched = false;
        true
    }

    fn scaler_off(&self, pipe: u8) {
        if self.is_bdw() {
            return self.bdw_fit(pipe, None);
        }
        for r in [PS_CTRL, PS_WIN_POS, PS_WIN_SZ] {
            self.io.wr(ps(pipe, r), 0);
        }
    }

    fn plane_off(&self, pipe: u8) {
        if self.is_bdw() {
            self.bdw_calm(pipe);
        }
        self.io.rmw(pi(pipe, reg::PLANE_CTL), reg::PLANE_ENABLE, 0);
        self.io.wr(pi(pipe, reg::PLANE_SURF), self.io.rd(pi(pipe, reg::PLANE_SURF)));
    }

    /// The pipe's source size, scaled to what the monitor gets.
    fn fit(&self, l: &Lit) {
        let io = &self.io;
        io.wr(pi(l.pipe, reg::PIPESRC), (l.src.0 - 1) << 16 | (l.src.1 - 1));
        if l.src == (l.width, l.height) {
            return self.scaler_off(l.pipe);
        }
        if self.is_bdw() {
            return self.bdw_fit(l.pipe, Some((l.width, l.height)));
        }
        // Two scalers in one on Skylake's pipes A and B.
        let mode = if self.chip.ver == 9 && l.pipe < 2 { 1 << 28 } else { 0 };
        io.wr(ps(l.pipe, PS_CTRL), ON | mode);
        io.wr(ps(l.pipe, PS_VPHASE), clocks::scaler_phase(l.src.1, l.height));
        io.wr(ps(l.pipe, PS_HPHASE), clocks::scaler_phase(l.src.0, l.width));
        io.wr(ps(l.pipe, PS_WIN_POS), 0);
        io.wr(ps(l.pipe, PS_WIN_SZ), l.width << 16 | l.height);
    }

    /// Shares the data buffer between the lit pipes. Their planes are off.
    fn share(&mut self, gen: Gen) {
        if self.latency_us == 0 {
            let level0 = if gen.cx0() { self.io.rd(LATENCY) & 0x1FFF } else { self.pcode(6, 0).map_or(0, |v| v & 0xFF) };
            // Long enough for the memory controller to change frequency.
            self.latency_us = 30 + match (level0, gen) {
                (0, Gen::Mtl | Gen::Lnl) => 6,
                (0, _) => 3,
                _ => level0,
            };
            if gen.ver() <= 9 {
                // On this display the change also waits for the planes: off.
                self.pcode(0x21, 0);
            }
        }
        let io = &self.io;
        let widths: Vec<(u8, u32)> = self.lit.iter().map(|l| (l.pipe, l.src.0)).collect();
        if gen.ver() >= 11 {
            let mask = widths.iter().fold(0, |m, w| m | 1 << w.0);
            let need = widths.iter().fold(0, |m, w| m | clocks::buffer_slices(gen, mask, w.0));
            if gen.cx0() {
                self.demand(0, None);
                self.dboxes();
            }
            for (i, r) in BUFFER_SLICES.into_iter().enumerate() {
                if need & 1 << i != 0 && io.rd(r) & 1 << 30 == 0 {
                    io.rmw(r, 0, ON);
                    io.wait(r, 1 << 30, 1 << 30, 100);
                }
            }
            self.track(gen);
        }
        for (pipe, start, end) in clocks::share_buffer(gen, &widths) {
            let Some(l) = self.lit.iter().find(|l| l.pipe == pipe) else { continue };
            let wm = clocks::watermark(gen.ver(), l.clock_khz, l.htotal, l.src.0, self.latency_us, end - start);
            for i in 0..8 {
                io.wr(pi(pipe, PLANE_WM + i * 4), if i == 0 { wm } else { 0 });
                io.wr(pi(pipe, CUR_WM + i * 4), 0);
            }
            io.wr(pi(pipe, PLANE_WM_TRANS), 0);
            io.wr(pi(pipe, PLANE_BUF_CFG), (end - 1) << 16 | start);
            io.wr(pi(pipe, CUR_BUF_CFG), 0);
            if gen.ver() <= 9 {
                io.wr(pi(pipe, PLANE_NV12_BUF_CFG), 0);
            }
            // The cursor's registers wait for its base.
            io.wr(pi(pipe, 0x7_0084), 0);
            io.wr(WM_LINETIME + pipe as usize * 4, linetime(l.htotal, l.clock_khz));
        }
    }

    fn pcode(&self, command: u32, data: u32) -> Option<u32> {
        let io = &self.io;
        if !io.wait(PCODE, ON, 0, 500) {
            return None;
        }
        io.wr(PCODE_DATA, data);
        io.wr(PCODE_DATA1, 0);
        io.wr(PCODE, ON | command);
        (io.wait(PCODE, ON, 0, 3000) && io.rd(PCODE) & 0xFF == 0).then(|| io.rd(PCODE_DATA))
    }

    // ------------------------------------------------------------------
    // Hot-plug

    fn start_hotplug(&self) {
        let (mut ddi, mut tc) = (0, 0);
        let old = matches!(self.chip.pch, Some(Pch::Lpt | Pch::LptLp | Pch::Spt | Pch::Cnp)) || self.chip.pch.is_none() && self.chip.ver <= 9;
        for p in &self.ports {
            if old {
                // Pins B, C, D, A.
                ddi |= match p.hpd {
                    0x20_0000 => 1 << 4,
                    0x40_0000 => 1 << 12,
                    0x80_0000 => 1 << 20,
                    _ => 1 << 28,
                };
            } else {
                ddi |= (0..3).filter(|i| p.hpd & 1 << (16 + i) != 0).fold(0, |m, i| m | 8 << (i * 4));
                tc |= (0..6).filter(|i| p.hpd & 1 << (24 + i) != 0).fold(0, |m, i| m | 8 << (i * 4));
            }
        }
        if self.chip.gen == Some(Gen::Mtl) {
            // Ignores blips under 250 us; its pins say it upside down.
            self.io.wr(0xC_4038, 0xF8);
            self.io.rmw(0xC_2000, 0, 7 << 15 | 0x3F << 23);
        }
        // The status bits clear when written as ones: left at zero.
        let status = if old { 0x0303_0303 } else { 0x3333 };
        if ddi != 0 {
            self.io.rmw(SHOTPLUG_DDI, status, ddi);
        }
        if tc != 0 {
            self.io.rmw(SHOTPLUG_TC, 0x3333_3333, tc);
        }
    }

    /// Something is plugged into a connector.
    fn live(&mut self, gen: Gen, port: usize, isr: u32) -> bool {
        let p = &self.ports[port];
        let Some(tc) = p.tc else { return isr & p.hpd != 0 };
        let wired = isr & p.hpd != 0;
        let live = self.tc_live(gen, tc);
        if live.tunnel && !p.tunnel {
            let s = format!("{}: Thunderbolt or USB4: a monitor behind it is not reached", p.name(gen));
            self.note(s);
        }
        self.ports[port].tunnel = live.tunnel;
        wired || live.alt
    }

    /// Looks for monitors that came or went. Call it about once a second;
    /// true when the outputs changed.
    pub fn poll(&mut self) -> bool {
        let Some(gen) = self.chip.gen else { return false };
        let isr = if self.ports.is_empty() { return false } else { self.io.rd(SDEISR) };
        let mut changed = false;
        for i in 0..self.ports.len() {
            if self.ports[i].internal || !self.ports[i].hpd_works || self.ports[i].behind.is_some() {
                continue;
            }
            let live = self.live(gen, i, isr);
            let p = &mut self.ports[i];
            // Two readings in a row.
            let steady = live == p.seen;
            p.seen = live;
            if steady && live != p.live {
                p.live = live;
                self.dark(i);
                self.hub_stop(i);
                (self.ports[i].plugged, self.ports[i].branch) = (None, false);
                if live {
                    self.probe(i);
                } else {
                    self.tc_release(gen, i);
                }
                changed = true;
            } else if live && self.ports[i].live && !self.link_up(i) {
                self.dark(i);
                self.probe(i);
                changed = true;
            } else if live && self.ports[i].live {
                changed |= self.hub_news(gen, i);
            }
        }
        changed
    }

    /// False once a DisplayPort link the driver trained is lost twice.
    fn link_up(&mut self, port: usize) -> bool {
        let Some(k) = self.lit.iter().position(|l| l.ours && l.dp && l.port.is_some_and(|p| self.root(p) == port)) else { return true };
        let mut s = [0; 6];
        let ok = if let Some(now) = self.hub_lanes(port).filter(|_| self.ports[port].trunk.is_some()) {
            s = now;
            true
        } else {
            self.dpcd_read(self.ports[port].aux, 0x202, &mut s)
        };
        let ok = ok && link_ok(&s, self.lit[k].lanes, true);
        self.lit[k].lost = if ok { 0 } else { self.lit[k].lost + 1 };
        self.lit[k].lost < 2
    }

    /// Asks the monitor on `port` what it is.
    fn probe(&mut self, port: usize) {
        let Some(gen) = self.chip.gen else { return };
        self.hub_stop(port);
        if !self.tc_connect(gen, port) {
            self.ports[port].plugged = None;
            let s = format!("{}: the USB side does not hand the plug over", self.ports[port].name(gen));
            return self.note(s);
        }
        let (aux, ddc, dp, hdmi, live, plug) = {
            let p = &self.ports[port];
            (p.aux, p.ddc, p.dp || p.plug.alt, p.hdmi, p.live, p.plug)
        };
        let mut found = None;
        if dp {
            self.aux_power(gen, port);
            let mut caps = [0u8; 16];
            let mut got = false;
            for _ in 0..3 {
                got = self.dpcd_read(aux, 0, &mut caps) && caps[0] >= 0x10;
                if got {
                    break;
                }
                self.io.us(2000);
            }
            if got {
                let rate = match caps[1] {
                    0x14.. => 540_000,
                    0x0A.. => 270_000,
                    _ => 162_000,
                };
                let sink = Sink::Dp {
                    rate,
                    lanes: match caps[2] & 0x1F {
                        4.. => 4,
                        2 | 3 => 2,
                        _ => 1,
                    }
                    .min(plug.lanes),
                    rev: caps[0],
                    interval: caps[14] & 0x7F,
                    enhanced: caps[2] & 0x80 != 0,
                };
                self.ports[port].branch = caps[5] & 1 != 0;
                if self.hub_start(gen, port, caps[0], sink) {
                    return;
                }
                // An adapter or hub with nothing behind it.
                let mut count = [0];
                let empty = caps[5] & 1 != 0 && self.dpcd_read(aux, 0x200, &mut count) && count[0] & 0x3F == 0;
                if !empty {
                    let m = self.edid(|d, b| d.edid_aux(aux, b)).unwrap_or_else(Monitor::unknown);
                    found = Some((sink, m));
                }
            }
        }
        // HDMI, or an HDMI monitor on a passive DisplayPort adapter.
        if found.is_none() && !plug.alt {
            if let Some(m) = self.edid(|d, b| d.edid_gmbus(ddc, b)) {
                found = Some((Sink::Tmds, m));
            } else if hdmi && !dp && live {
                found = Some((Sink::Tmds, Monitor::unknown()));
            }
        }
        let name = self.ports[port].name(gen);
        let text = match &found {
            Some((s, m)) => {
                let t = m.preferred();
                format!("{name}: {} monitor, {}x{} at {} Hz ({} timings)", if *s == Sink::Tmds { if m.hdmi { "HDMI" } else { "DVI" } } else { "DisplayPort" }, t.width(), t.height(), t.refresh(), m.timings.len())
            }
            None => format!("{name}: something plugged in, but it does not say what"),
        };
        self.ports[port].plugged = found;
        self.note(text);
    }

    fn edid(&self, read: impl Fn(&Self, usize) -> Option<[u8; 128]>) -> Option<Monitor> {
        let mut all = Vec::new();
        for _ in 0..3 {
            let Some(b) = read(self, 0) else { continue };
            if !monitor::block_ok(&b) {
                continue;
            }
            all.extend_from_slice(&b);
            if b[126] != 0 {
                all.extend(read(self, 1).iter().flatten());
            }
            break;
        }
        monitor::parse_edid(&all)
    }

    // ------------------------------------------------------------------
    // Talking to the monitor

    /// One message on a DisplayPort AUX channel: the reply code and data.
    fn aux(&self, ch: u8, cmd: u8, addr: u32, out: &[u8], want: usize) -> Option<(u8, Vec<u8>)> {
        let io = &self.io;
        let len = if out.is_empty() { want } else { out.len() };
        let mut msg = vec![cmd << 4 | (addr >> 16) as u8 & 15, (addr >> 8) as u8, addr as u8];
        if len > 0 {
            msg.push(len as u8 - 1);
        }
        msg.extend_from_slice(out);
        for attempt in 0..5 {
            // The longest timeout; 18 fast and 32 plain sync pulses.
            let (ctl, how) = if self.is_bdw() {
                self.bdw_aux(ch, attempt)
            } else if let Some(gen) = self.chip.gen.filter(|g| g.cx0()) {
                (cx0::aux_ctl(gen, ch), cx0::AUX_POWER | 3 << 26 | 17 << 5 | 31)
            } else { (AUX_CTL + ch as usize * 0x100, 3 << 26 | 17 << 5 | 31) };
            let data = ctl + 4;
            if !io.wait(ctl, ON, 0, 3000) {
                return None;
            }
            for (i, c) in msg.chunks(4).enumerate() {
                let mut w = [0; 4];
                w[..c.len()].copy_from_slice(c);
                io.wr(data + i * 4, u32::from_be_bytes(w));
            }
            // Busy, done, interrupt, both errors.
            const FLAGS: u32 = 1 << 30 | 1 << 28 | 1 << 25;
            io.wr(ctl, ON | 1 << 29 | FLAGS | how | (msg.len() as u32) << 20);
            if !io.wait(ctl, ON, 0, 10_000) {
                return None;
            }
            let st = io.rd(ctl);
            io.wr(ctl, st | FLAGS);
            if st & (1 << 28 | 1 << 25) != 0 || st & 1 << 30 == 0 {
                io.us(400);
                continue;
            }
            let n = (st >> 20 & 31) as usize;
            if !(1..=20).contains(&n) {
                io.us(400);
                continue;
            }
            let mut r: Vec<u8> = (0..n.div_ceil(4)).flat_map(|i| io.rd(data + i * 4).to_be_bytes()).collect();
            r.truncate(n);
            let code = r.remove(0) >> 4;
            return Some((code, r));
        }
        None
    }

    fn dpcd_read(&self, ch: u8, addr: u32, out: &mut [u8]) -> bool {
        for _ in 0..7 {
            match self.aux(ch, 9, addr, &[], out.len()) {
                Some((0, d)) if d.len() >= out.len() => {
                    out.copy_from_slice(&d[..out.len()]);
                    return true;
                }
                // Not now.
                Some((2, _)) => self.io.us(500),
                Some((0, _)) => {}
                _ => return false,
            }
        }
        false
    }

    fn dpcd_write(&self, ch: u8, addr: u32, data: &[u8]) -> bool {
        for _ in 0..7 {
            match self.aux(ch, 8, addr, data, 0) {
                Some((0, _)) => return true,
                Some((2, _)) => self.io.us(500),
                _ => return false,
            }
        }
        false
    }

    /// One I2C message over the AUX channel.
    fn aux_i2c(&self, ch: u8, cmd: u8, out: &[u8], want: usize) -> Option<Vec<u8>> {
        for _ in 0..20 {
            match self.aux(ch, cmd, 0x50, out, want)? {
                (0, d) => return Some(d),
                (2 | 8, _) => self.io.us(500),
                _ => return None,
            }
        }
        None
    }

    fn edid_aux(&self, ch: u8, block: usize) -> Option<[u8; 128]> {
        const MORE: u8 = 4;
        let mut b = [0; 128];
        self.aux_i2c(ch, MORE, &[block as u8 * 128], 0)?;
        let mut at = 0;
        // A monitor may give fewer bytes than asked for.
        while at < 128 {
            let want = (128 - at).min(16);
            let d = self.aux_i2c(ch, 1 | MORE, &[], want)?;
            let n = d.len().min(want);
            if n == 0 {
                return None;
            }
            b[at..at + n].copy_from_slice(&d[..n]);
            at += n;
        }
        // An empty message without MORE stops the bus.
        let _ = self.aux(ch, 1, 0x50, &[], 0);
        Some(b)
    }

    /// A message on the south bridge's I2C controller.
    fn gmbus(&self, pin: u8, addr: u8, index: Option<u8>, out: Option<u8>, read: &mut [u8]) -> bool {
        let io = &self.io;
        const READY: u32 = 1 << 30;
        let gate = self.chip.ver == 9;
        if gate {
            io.rmw(SOUTH_CLOCK_GATE, 0, ON);
        }
        io.wr(GMBUS5, 0);
        io.wr(GMBUS4, 0);
        io.wr(GMBUS0, pin as u32);
        let idx = index.map_or(0, |i| 2 << 25 | (i as u32) << 8);
        let go = 1 << 25 | READY | idx;
        let mut ok = true;
        if let Some(b) = out {
            io.wr(GMBUS3, b as u32);
            io.wr(GMBUS1, go | 1 << 16 | (addr as u32) << 1);
            ok = io.wait(GMBUS2, 1 << 14 | 1 << 10, 1 << 14, 50_000);
        } else {
            io.wr(GMBUS1, go | (read.len() as u32) << 16 | (addr as u32) << 1 | 1);
            for c in read.chunks_mut(4) {
                let done = |s: u32| s & (1 << 11 | 1 << 10) != 0;
                let mut n = 0;
                while !done(io.rd(GMBUS2)) && n < 1000 {
                    io.us(50);
                    n += 1;
                }
                if io.rd(GMBUS2) & (1 << 11 | 1 << 10) != 1 << 11 {
                    ok = false;
                    break;
                }
                let w = io.rd(GMBUS3).to_le_bytes();
                c.copy_from_slice(&w[..c.len()]);
            }
            ok = ok && io.wait(GMBUS2, 1 << 14, 1 << 14, 50_000);
        }
        if ok {
            io.wr(GMBUS1, 4 << 25 | READY);
        }
        io.wait(GMBUS2, 1 << 9, 0, 10_000);
        if !ok {
            // Clears the refusal.
            io.wr(GMBUS1, ON);
            io.wr(GMBUS1, 0);
        }
        io.wr(GMBUS0, 0);
        if gate {
            io.rmw(SOUTH_CLOCK_GATE, ON, 0);
        }
        ok
    }

    fn edid_gmbus(&self, pin: u8, block: usize) -> Option<[u8; 128]> {
        let mut b = [0; 128];
        self.gmbus(pin, 0x50, Some(block as u8 * 128), None, &mut b).then_some(b)
    }

    // ------------------------------------------------------------------
    // Power

    fn well(&self, ctl: usize, index: u32) -> bool {
        self.io.rmw(ctl, 0, 2 << (index * 2));
        self.io.wait(ctl, 1 << (index * 2), 1 << (index * 2), 2000)
    }

    /// Every power well the pipes and external connectors need.
    fn power_up(&mut self, gen: Gen) {
        if self.powered {
            return;
        }
        self.powered = true;
        if gen == Gen::Bdw {
            // One well for everything but pipe A and the panel.
            if !self.well(PW_CTL2, 15) {
                self.note(String::from("the display's power well did not come up"));
            }
            return;
        }
        self.io.wr(DC_STATE_EN, 0);
        let wells: &[u32] = match gen {
            Gen::Bdw => &[],
            Gen::Skl => &[14, 0, 15],
            Gen::Icl | Gen::Ehl => &[0, 1, 2, 3],
            // It has no second well.
            Gen::Rkl => &[0, 2, 3],
            Gen::Tgl | Gen::Adls => &[0, 1, 2, 3, 4],
            Gen::Adlp | Gen::Mtl | Gen::Lnl => &[0, 1, 5, 6, 7, 8],
        };
        for &w in wells {
            let ok = self.well(PW_CTL2, w);
            if gen.ver() >= 11 {
                self.io.wait(FUSE_STATUS, 1 << (26 - w), 1 << (26 - w), 100);
            } else if w >= 14 {
                self.io.wait(FUSE_STATUS, 1 << (40 - w), 1 << (40 - w), 100);
            }
            if !ok {
                self.note(format!("power well {w} did not come up"));
            }
        }
        self.io.us(100);
        self.sound_init(gen);
        self.tc_wake(gen);
    }

    fn aux_power(&mut self, gen: Gen, port: usize) {
        // On Skylake it comes with the second well.
        if gen.ver() <= 9 {
            return;
        }
        let (aux, phy) = (self.ports[port].aux as u32, self.ports[port].phy);
        if gen.cx0() {
            let r = cx0::aux_ctl(gen, aux as u8);
            if self.io.rd(r) & cx0::AUX_POWER == 0 {
                // Its done and error bits clear when written as ones.
                self.io.rmw(r, 1 << 30 | 1 << 28 | 1 << 25, cx0::AUX_POWER);
                self.io.us(600);
            }
            return;
        }
        self.io.rmw(PW_AUX2, 0, 2 << (aux * 2));
        let tc = self.ports[port].tc;
        if gen.ver() == 11 && tc.is_none() {
            self.io.rmw(combo(phy, 0, 12), 0, 1);
        }
        if gen == Gen::Icl && tc.is_some() && !self.ports[port].plug.alt {
            self.tc_cold_exit();
        }
        self.io.wait(PW_AUX2, 1 << (aux * 2), 1 << (aux * 2), 2000);
        if let Some(tc) = tc.filter(|_| gen.ver() >= 12) {
            self.tc_healthy(tc);
        }
        if gen == Gen::Icl && aux < 2 {
            self.io.rmw([0x16_2398, 0x6_C398][aux as usize], 0, 1 | 1 << 7);
        }
    }

    fn io_power(&self, gen: Gen, ddi: u8, on: bool) {
        if matches!(gen, Gen::Bdw | Gen::Mtl | Gen::Lnl) {
            return;
        }
        let (ctl, i) = if gen.ver() <= 9 { (PW_CTL2, ddi as u32 + 1) } else { (PW_DDI2, ddi as u32) };
        if on {
            self.well(ctl, i);
        } else {
            self.io.rmw(ctl, 2 << (i * 2), 0);
        }
    }

    // ------------------------------------------------------------------
    // Clocks

    /// Where a DDI chooses its PLL: (register, off bit, selector's shift).
    fn clock_map(gen: Gen, ddi: u8, phy: u8) -> (usize, u32, u32) {
        let off = [10, 11, 24, 4, 5];
        match gen {
            Gen::Skl => (0x6_C05C, 1 << (ddi + 15), ddi as u32 * 3 + 1),
            Gen::Rkl => (0x16_4280, 1 << (phy + 10), [0, 2, 4, 27][phy as usize & 3]),
            Gen::Adls => (if phy < 3 { 0x16_4280 } else { 0x16_42BC }, 1 << off[phy as usize % 5], phy as u32 % 3 * 2),
            _ => (0x16_4280, 1 << off[phy as usize % 5], phy as u32 * 2),
        }
    }

    /// The PLL a DDI runs from, if its clock is on.
    fn pll_of(&self, gen: Gen, ddi: u8, phy: u8) -> Option<u8> {
        if gen == Gen::Bdw {
            return self.bdw_clock_of(ddi);
        }
        let (r, off, shift) = Self::clock_map(gen, ddi, phy);
        let v = self.io.rd(r);
        (v & off == 0).then_some((v >> shift & 3) as u8)
    }

    fn pll_enable_reg(gen: Gen, id: u8) -> usize {
        match (gen, id) {
            (Gen::Bdw, _) => [0x4_6040, 0x4_6060][id as usize & 1],
            (Gen::Skl, _) => [0x4_6010, 0x4_6014, 0x4_6040, 0x4_6060][id as usize & 3],
            (Gen::Ehl, 2) => 0x4_6030,
            _ => [0x4_6010, 0x4_6014, 0x4_6018, 0x4_6030][id as usize & 3],
        }
    }

    fn pll_config_regs(gen: Gen, id: u8) -> (usize, usize) {
        let r = match (gen, id) {
            (Gen::Skl, _) => 0x6_C038 + id as usize * 8,
            (Gen::Ehl, 2) => 0x16_4200,
            (Gen::Icl | Gen::Ehl, _) => 0x16_4000 + id as usize * 0x80,
            (_, 0..=2) => 0x16_4284 + id as usize * 8,
            _ => 0x16_42C0,
        };
        (r, r + 4)
    }

    fn pll_read(&self, gen: Gen, id: u8) -> Pll {
        if gen == Gen::Bdw {
            return Pll { ctrl: 0, cfgcr0: self.io.rd(Self::pll_enable_reg(gen, id)), cfgcr1: 0 };
        }
        let (a, b) = Self::pll_config_regs(gen, id);
        if gen.ver() <= 9 {
            let ctrl = self.io.rd(0x6_C058) >> (id * 6) & 0x3F;
            let hdmi = ctrl & 1 << 5 != 0;
            return Pll { ctrl, cfgcr0: if hdmi { self.io.rd(a) } else { 0 }, cfgcr1: if hdmi { self.io.rd(b) } else { 0 } };
        }
        Pll { ctrl: 0, cfgcr0: self.io.rd(a), cfgcr1: self.io.rd(b) }
    }

    /// DDIs whose clock choice lives in these registers.
    fn all_ddis(gen: Gen) -> &'static [(u8, u8)] {
        match gen {
            Gen::Bdw | Gen::Skl => &[(0, 0), (1, 1), (2, 2), (3, 3), (4, 4)],
            // Its PHYs have their own clocks.
            Gen::Mtl | Gen::Lnl => &[],
            Gen::Icl | Gen::Tgl | Gen::Adlp => &[(0, 0), (1, 1)],
            Gen::Ehl => &[(0, 0), (1, 1), (2, 2)],
            Gen::Rkl => &[(0, 0), (1, 1), (3, 2), (4, 3)],
            Gen::Adls => &[(0, 0), (3, 1), (4, 2), (5, 3), (6, 4)],
        }
    }

    fn pll_users(&self, gen: Gen, id: u8) -> usize {
        // Broadwell has no gate: a port that is off may still name a PLL.
        let on = |ddi: u8| gen != Gen::Bdw || self.io.rd(ddi_reg(ddi, DDI_BUF_CTL)) & ON != 0;
        Self::all_ddis(gen).iter().filter(|p| self.pll_of(gen, p.0, p.1) == Some(id) && on(p.0)).count()
    }

    /// Finds a PLL for these settings and starts it.
    fn pll_start(&self, gen: Gen, want: Pll) -> Result<u8, &'static str> {
        let ids = match gen {
            Gen::Bdw => bdw::WRPLLS,
            // The first runs the display's core clock.
            Gen::Skl => 1..4,
            Gen::Mtl | Gen::Lnl => 0..0,
            Gen::Icl | Gen::Tgl | Gen::Adlp => 0..2,
            Gen::Ehl | Gen::Rkl => 0..3,
            Gen::Adls => 0..4,
        };
        let free = |id: &u8| self.pll_users(gen, *id) == 0;
        if let Some(id) = ids.clone().find(|id| !free(id) && self.pll_read(gen, *id) == want) {
            return Ok(id);
        }
        let id = ids.clone().find(free).ok_or("no free PLL")?;
        let io = &self.io;
        let (r, (a, b)) = (Self::pll_enable_reg(gen, id), Self::pll_config_regs(gen, id));
        if io.rd(r) & ON != 0 {
            self.pll_stop(gen, id);
        }
        if gen == Gen::Bdw {
            io.wr(r, want.cfgcr0);
            io.rd(r);
            // It does not say when it has locked.
            io.us(20);
            return Ok(id);
        }
        if gen.ver() <= 9 {
            io.rmw(0x6_C058, 0x3F << (id * 6), want.ctrl << (id * 6));
            io.rd(0x6_C058);
            if want.ctrl & 1 << 5 != 0 {
                io.wr(a, want.cfgcr0);
                io.wr(b, want.cfgcr1);
                io.rd(b);
            }
            io.rmw(r, 0, ON);
            let lock = 1 << (id * 8);
            return if io.wait(0x6_C060, lock, lock, 5000) { Ok(id) } else { Err("the PLL did not lock") };
        }
        io.rmw(r, 0, 1 << 27);
        if !io.wait(r, 1 << 26, 1 << 26, 1000) {
            return Err("the PLL has no power");
        }
        io.wr(a, want.cfgcr0);
        io.wr(b, want.cfgcr1);
        io.rd(b);
        io.rmw(r, 0, ON);
        if io.wait(r, 1 << 30, 1 << 30, 1000) {
            Ok(id)
        } else {
            Err("the PLL did not lock")
        }
    }

    fn pll_stop(&self, gen: Gen, id: u8) {
        let r = Self::pll_enable_reg(gen, id);
        self.io.rmw(r, ON, 0);
        if gen.ver() >= 11 {
            self.io.wait(r, 1 << 30, 0, 1000);
            self.io.rmw(r, 1 << 27, 0);
            self.io.wait(r, 1 << 26, 0, 1000);
        }
    }

    fn clock_on(&self, gen: Gen, p: &Port, id: u8) {
        if gen == Gen::Bdw {
            return self.bdw_clock(p.ddi, Some(id));
        }
        let (r, off, shift) = Self::clock_map(gen, p.ddi, p.phy);
        if gen.ver() <= 9 {
            self.io.rmw(r, off | 3 << shift, (id as u32) << shift | 1 << (shift - 1));
        } else {
            // The choice, then the gate, in two writes.
            self.io.rmw(r, 3 << shift, (id as u32) << shift);
            self.io.rmw(r, off, 0);
        }
    }

    fn clock_off(&self, gen: Gen, p: &Port) {
        if gen.cx0() {
            return self.cx0_stop(p.ddi);
        }
        if let Some(tc) = p.tc {
            return self.tc_clock_off(gen, p.ddi, tc);
        }
        let id = self.pll_of(gen, p.ddi, p.phy);
        if gen == Gen::Bdw {
            self.bdw_clock(p.ddi, None);
        } else {
            let (r, off, _) = Self::clock_map(gen, p.ddi, p.phy);
            self.io.rmw(r, 0, off);
        }
        // Not the PLL of the core clock.
        let own = |id: u8| match gen {
            Gen::Bdw => bdw::WRPLLS.contains(&id),
            Gen::Skl => id != 0,
            _ => true,
        };
        if let Some(id) = id.filter(|&id| self.pll_users(gen, id) == 0 && own(id)) {
            self.pll_stop(gen, id);
        }
    }

    // ------------------------------------------------------------------
    // Choosing a mode

    /// The timings the monitor on `port` takes and the chip can make, at
    /// least `w` x `h`, the best first.
    fn candidates(&self, port: usize, w: u32, h: u32) -> Vec<Timing> {
        let (Some(gen), Some((sink, m))) = (self.chip.gen, &self.ports[port].plugged) else { return Vec::new() };
        m.timings.iter().filter(|t| t.width() >= w && t.height() >= h && self.can(gen, &self.ports[port], *sink, m, t)).copied().collect()
    }

    fn can(&self, gen: Gen, p: &Port, sink: Sink, m: &Monitor, t: &Timing) -> bool {
        let new = gen.ver() >= 11;
        // One pixel a clock, two from Ice Lake on.
        if t.clock_khz > self.max_pixels() || t.width() > if new { 5120 } else { 4096 } || t.height() > 4096 {
            return false;
        }
        match sink {
            Sink::Dp { rate, lanes, .. } => !clocks::link_choices(t.clock_khz, rate, lanes).is_empty() && self.hub_can(p, rate, lanes, t.clock_khz),
            Sink::Tmds => {
                let mut max = if new { 594_000 } else { 300_000 };
                if !m.hdmi || p.dp && !p.hdmi {
                    max = 165_000;
                }
                if m.max_tmds_khz != 0 {
                    max = max.min(m.max_tmds_khz.max(165_000));
                }
                if !m.scrambling {
                    max = max.min(340_000);
                }
                t.clock_khz <= max && if gen.cx0() { cx0::setting(p.ddi, 0, t.clock_khz).is_some() } else if p.tc.is_some() { typec::dividers(gen.ver() >= 12, false, t.clock_khz).is_some() } else if gen == Gen::Bdw { t.clock_khz >= 25_000 } else { self.tmds_pll(gen, t.clock_khz).is_some() }
            }
        }
    }

    fn tmds_pll(&self, gen: Gen, clock: u32) -> Option<Pll> {
        if gen == Gen::Bdw {
            Some(bdw::wrpll(clock))
        } else if gen == Gen::Skl {
            clocks::skl_hdmi_pll(clock)
        } else {
            clocks::combo_hdmi_pll(gen, self.ref_khz, clock)
        }
    }

    /// Lights the monitor on `port` at `w` x `h` or more.
    fn light(&mut self, port: usize, w: u32, h: u32) -> bool {
        let Some(gen) = self.chip.gen else { return false };
        let Some((sink, _)) = self.ports[port].plugged else { return false };
        self.dark(port);
        self.power_up(gen);
        let root = self.root(port);
        // Two connectors can share a PHY's place in the table; a PHY the
        // firmware never started needs its calibration: not done here.
        if gen.ver() >= 11 && !gen.cx0() && self.ports[root].tc.is_none() && !self.phy_ready(gen, self.ports[port].phy) {
            let s = format!("{}: the firmware left its PHY off", self.ports[port].name(gen));
            self.note(s);
            return false;
        }
        if !self.tc_connect(gen, root) {
            let s = format!("{}: the USB side does not hand the plug over", self.ports[port].name(gen));
            self.note(s);
            return false;
        }
        let mut tries = 0;
        for t in self.candidates(port, w, h) {
            let Some(pipe) = self.free_pipe(gen) else {
                self.note(String::from("no free pipe"));
                return false;
            };
            let links = match sink {
                Sink::Dp { rate, lanes, .. } => {
                    let lanes = lanes.min(self.ports[root].plug.lanes);
                    self.hub_links(port, rate, lanes).unwrap_or_else(|| clocks::link_choices(t.clock_khz, rate, lanes))
                }
                Sink::Tmds => vec![(0, 4)],
            };
            for (rate, lanes) in links {
                if gen.cx0() {
                    self.demand(0, Some((root, rate.max(t.clock_khz))));
                }
                let r = match sink {
                    Sink::Dp { rev, interval, enhanced, .. } => self.light_dp(gen, port, pipe, &t, rate, lanes, (rev, interval, enhanced)),
                    Sink::Tmds => self.light_tmds(gen, port, pipe, &t),
                };
                let lit = Lit {
                    pipe,
                    trans: pipe,
                    port: Some(port),
                    width: t.width(),
                    height: t.height(),
                    src: (t.width(), t.height()),
                    clock_khz: t.clock_khz,
                    htotal: t.h[3],
                    dp: rate != 0,
                    lanes,
                    rate,
                    sound: false,
                    ours: true,
                    lost: 0,
                };
                let link = if rate != 0 { format!(", {lanes} lanes of {}.{:02} Gbit/s", rate / 100_000, rate / 1000 % 100) } else { String::new() };
                let what = format!("{} on pipe {}: {}x{} at {} Hz{link}", self.ports[port].name(gen), (b'A' + pipe) as char, t.width(), t.height(), t.refresh());
                self.lit.push(lit);
                match r {
                    Ok(()) => {
                        self.note(format!("{what}: lit"));
                        self.sound_on(port);
                        return true;
                    }
                    Err(e) => {
                        self.note(format!("{what}: {e}"));
                        self.dark(port);
                    }
                }
                tries += 1;
                if tries >= 8 {
                    return false;
                }
            }
        }
        false
    }

    fn phy_ready(&self, gen: Gen, phy: u8) -> bool {
        let misc = phy == 0 || phy == 1 && matches!(gen, Gen::Icl | Gen::Tgl | Gen::Adlp);
        self.io.rd(combo(phy, 0x100, 0)) & ON != 0 && !(misc && self.io.rd(0x6_4C00 + phy as usize * 4) & 1 << 23 != 0)
    }

    fn free_pipe(&self, gen: Gen) -> Option<u8> {
        let pipes = if matches!(gen, Gen::Tgl | Gen::Adls | Gen::Adlp | Gen::Mtl | Gen::Lnl) { 4 } else { 3 };
        let fused = if gen == Gen::Bdw { (self.bdw_no_pipe_c() as u32) << 28 } else { self.io.rd(DFSM) };
        let off = [30, 21, 28, 22];
        (0..pipes).find(|&p| {
            fused & 1 << off[p as usize] == 0 && !self.lit.iter().any(|l| l.pipe == p) && self.io.rd(tr(p, reg::TRANSCONF)) & (ON | 1 << 30) == 0
        })
    }

    // ------------------------------------------------------------------
    // The sequences

    fn func(&self, gen: Gen, ddi: u8, mode: u32, lanes: u32, t: &Timing) -> u32 {
        let port = if gen.ver() >= 12 { (ddi as u32 + 1) << 27 } else { (ddi as u32) << 28 };
        port | mode << 24 | (t.vsync_positive as u32) << 17 | (t.hsync_positive as u32) << 16 | (lanes - 1) << 1
    }

    fn trans_clock(&self, gen: Gen, trans: u8, ddi: Option<u8>) {
        if trans != EDP {
            let v = ddi.map_or(0, |d| (d as u32 + 1) << if gen.ver() >= 12 { 28 } else { 29 });
            self.io.wr(TRANS_CLK_SEL + trans as usize * 4, v);
        }
    }

    fn timings(&self, gen: Gen, pipe: u8, t: &Timing) {
        let io = &self.io;
        let pair = |start: u32, end: u32| (end - 1) << 16 | (start - 1);
        io.wr(tr(pipe, TRANS_VSYNCSHIFT), 0);
        io.wr(tr(pipe, TRANS_HTOTAL), pair(t.h[0], t.h[3]));
        io.wr(tr(pipe, TRANS_HBLANK), pair(t.h[0], t.h[3]));
        io.wr(tr(pipe, TRANS_HSYNC), pair(t.h[1], t.h[2]));
        io.wr(tr(pipe, TRANS_VTOTAL), pair(t.v[0], t.v[3]));
        // From display 13 the blank's start is a delay after the picture.
        io.wr(tr(pipe, TRANS_VBLANK), if gen.ver() >= 13 { pair(1, t.v[3]) } else { pair(t.v[0], t.v[3]) });
        if gen.ver() >= 13 {
            io.wr(tr(pipe, TRANS_CONTEXT_LATENCY), 0);
        }
        io.wr(tr(pipe, TRANS_VSYNC), pair(t.v[1], t.v[2]));
        io.wr(tr(pipe, TRANS_MULT), 0);
        io.wr(tr(pipe, reg::TRANSCONF), 0);
    }

    /// The pipe's own settings, with nothing on it yet.
    fn pipe_setup(&self, gen: Gen, pipe: u8, t: &Timing) {
        let io = &self.io;
        let ver = gen.ver();
        self.plane_off(pipe);
        io.wr(pi(pipe, reg::PIPESRC), (t.width() - 1) << 16 | (t.height() - 1));
        // 8 bits a colour, no dithering.
        io.rmw(pi(pipe, PIPE_MISC), 7 << 5 | 1 << 4 | 3 << 2, if ver >= 12 { 1 << 8 } else { 0 });
        self.scaler_off(pipe);
        io.wr(GAMMA_MODE + pipe as usize * 0x800, 0);
        if ver >= 9 {
            for r in [PLANE_KEYVAL, PLANE_KEYMSK, PLANE_KEYMAX, PLANE_AUX_DIST] {
                io.wr(pi(pipe, r), 0);
            }
        }
        io.wr(WM_LINETIME + pipe as usize * 4, linetime(t.h[3], t.clock_khz));
        if ver >= 11 {
            io.rmw(pi(pipe, PIPE_CHICKEN), 0, 1 << 7 | 1 << 15 | if ver >= 13 { 1 << 30 } else { 0 });
            // The pipe's credits on the memory bus.
            let dbox = match gen {
                Gen::Icl | Gen::Ehl => 1 << 14 | 8 << 8 | 2,
                Gen::Mtl | Gen::Lnl => demand::DBOX | 2 << 14,
                Gen::Adlp => 16 << 20 | 1 << 17 | 1 << 16 | 2 << 14 | 8 << 8 | 4,
                _ => 16 << 20 | 1 << 17 | 1 << 16 | 2 << 14 | 12 << 8 | 2,
            };
            io.wr(pi(pipe, PIPE_MBUS_DBOX), dbox);
        }
    }

    fn trans_on(&self, trans: u8) -> Result<(), &'static str> {
        let r = tr(trans, reg::TRANSCONF);
        self.io.rmw(r, 0, ON);
        if self.io.wait(r, 1 << 30, 1 << 30, 100_000) {
            Ok(())
        } else {
            Err("the transcoder did not start")
        }
    }

    fn light_tmds(&mut self, gen: Gen, port: usize, pipe: u8, t: &Timing) -> Result<(), &'static str> {
        let monitor = self.ports[port].plugged.as_ref().map(|p| p.1.clone()).unwrap_or_else(Monitor::unknown);
        let p = &self.ports[port];
        let io = &self.io;
        let fast = t.clock_khz > 340_000;
        // As HDMI only when the monitor can be told the colours' range;
        // else as DVI, where it is always full.
        let hdmi = monitor.hdmi && (monitor.selectable_range || t.clock_khz > 165_000);
        if gen.ver() >= 13 && io.rd(MBUS_CTL) & ON != 0 {
            return Err("the memory bus is joined for one pipe");
        }
        if gen.cx0() {
            self.cx0_start(p, 0, t.clock_khz, 4)?;
        } else if let Some(tc) = p.tc {
            self.tc_start(gen, p, tc, 0, t.clock_khz, 4)?;
        } else {
            let id = self.pll_start(gen, self.tmds_pll(gen, t.clock_khz).ok_or("no PLL setting")?)?;
            self.clock_on(gen, p, id);
            self.io_power(gen, p.ddi, true);
        }
        self.trans_clock(gen, pipe, Some(p.ddi));
        io.wr(tr(pipe, DIP_CTL), 0);
        if hdmi {
            let frame = avi_frame(t);
            for (i, w) in frame.iter().enumerate() {
                io.wr(tr(pipe, DIP_AVI) + i * 4, *w);
            }
            io.wr(tr(pipe, DIP_CTL), 1 << 12);
        }
        self.timings(gen, pipe, t);
        self.pipe_setup(gen, pipe, t);
        if gen.ver() >= 11 {
            io.wr(tr(pipe, TRANS_FUNC2), 0);
        }
        let scramble = if fast { 1 | 1 << 4 } else { 0 };
        if monitor.scrambling {
            // The monitor's side: its register 0x20 over DDC.
            self.scdc(p.ddc, 0x20, if fast { 3 } else { 0 });
        }
        io.wr(tr(pipe, TRANS_FUNC), ON | self.func(gen, p.ddi, !hdmi as u32, if gen.cx0() { 4 } else { 1 }, t) | scramble);
        self.trans_on(pipe)?;
        if gen.cx0() {
            self.cx0_link(gen, p.ddi, true)?;
            self.cx0_drive(p, 0, 4, [0; 4])?;
            self.cx0_width(p, 4);
            io.wr(ddi_reg(p.ddi, DDI_BUF_CTL), p.wiring | 3 << 1 | cx0::link_bit(gen) | ON);
            return self.buffer_active(gen, p.ddi);
        }
        if gen == Gen::Bdw {
            self.buffer_level(p.ddi, 9, bdw::HDMI_LEVEL);
        } else if gen == Gen::Skl {
            let (lo, hi, boost) = clocks::skl_hdmi_level(clocks::skl_kind(self.chip.device));
            self.buffer_level(p.ddi, 9, (lo, hi));
            self.boost(p.ddi, boost);
            // Workaround 1143: the lanes start from a known level.
            let r = [0x4_20CC, 0x4_20C0, 0x4_20C4, 0x4_20C8, 0x4_20C0][p.ddi as usize % 5];
            io.rmw(r, 0, 3 << 18);
            io.rd(r);
            io.us(1);
            io.rmw(r, 3 << 18, 0);
        } else if let Some(tc) = p.tc {
            self.tc_drive(gen, tc, 0, t.clock_khz, [0; 4]);
        } else {
            self.drive(p.phy, 4, 0, &[clocks::COMBO_HDMI; 4]);
            self.lanes_up(p, 4);
        }
        io.wr(ddi_reg(p.ddi, DDI_BUF_CTL), p.wiring | ON);
        self.buffer_active(gen, p.ddi)
    }

    fn scdc(&self, pin: u8, register: u8, value: u8) -> bool {
        self.gmbus(pin, 0x54, Some(register), Some(value), &mut [])
    }

    fn buffer_active(&self, gen: Gen, ddi: u8) -> Result<(), &'static str> {
        if gen.ver() <= 9 {
            self.io.us(600);
            return Ok(());
        }
        if if gen.cx0() { self.cx0_idle(ddi, false) } else { self.io.wait(ddi_reg(ddi, DDI_BUF_CTL), DDI_BUF_IDLE, 0, 1000) } {
            Ok(())
        } else {
            Err("the port did not start")
        }
    }

    /// An entry of a port's table of voltages.
    fn buffer_level(&self, ddi: u8, entry: usize, (lo, hi): (u32, u32)) {
        let r = 0x6_4E00 + ddi as usize * 0x60 + entry * 8;
        self.io.wr(r, lo);
        self.io.wr(r + 4, hi);
    }

    fn boost(&self, ddi: u8, boost: u8) {
        let (field, off) = (7 << (8 + 3 * ddi), 1 << (23 + ddi));
        self.io.rmw(0x6_C00C, field | off, if boost != 0 { (boost as u32) << (8 + 3 * ddi) } else { off });
    }

    /// Powers the lanes in use on a combo PHY.
    fn lanes_up(&self, p: &Port, lanes: u32) {
        let reversed = p.wiring & 1 << 16 != 0;
        let down: u32 = match (lanes, reversed) {
            (1, false) => 0xE,
            (1, true) => 0x7,
            (2, false) => 0xC,
            (2, true) => 0x3,
            _ => 0,
        };
        self.io.rmw(combo(p.phy, 0, 10), 0xF << 4, down << 4);
    }

    /// The combo PHY's voltages, lane by lane. `rate` 0: HDMI.
    fn drive(&self, phy: u8, lanes: u32, rate: u32, levels: &[Drive; 4]) {
        let io = &self.io;
        const PCS_LANE: usize = 0x800;
        const PCS_ALL: usize = 0x600;
        const TX_LANE: usize = 0x880;
        const TX_ALL: usize = 0x680;
        let lane = |g: usize, ln: usize, dw: usize| combo(phy, g + ln * 0x100, dw);
        // The common keeper: on for DisplayPort.
        let v = io.rd(lane(PCS_LANE, 0, 1)) & !(1 << 26) | ((rate != 0) as u32) << 26;
        io.wr(combo(phy, PCS_ALL, 1), v);
        for ln in 0..4 {
            let load = rate <= 600_000 && if lanes == 4 { ln >= 1 } else { ln == 1 || ln == 2 };
            io.rmw(lane(TX_LANE, ln, 4), ON, (load as u32) << 31);
        }
        io.rmw(combo(phy, 0, 5), 0, 3);
        let v = io.rd(lane(TX_LANE, 0, 5)) & !ON;
        io.wr(combo(phy, TX_ALL, 5), v);
        // Terminations and taps, then swing and emphasis.
        let v = v & !(7 << 18 | 7 << 3 | 1 << 30) | 2 << 18 | 6 << 3 | 1 << 29;
        io.wr(combo(phy, TX_ALL, 5), v);
        for (ln, &(swing, scalar, cursor, post)) in levels.iter().enumerate() {
            let swing = swing as u32;
            io.rmw(lane(TX_LANE, ln, 2), 1 << 15 | 7 << 11 | 0xFF, (swing >> 3) << 15 | (swing & 7) << 11 | 0x98);
            io.rmw(lane(TX_LANE, ln, 4), 0x3F << 12 | 0x3F << 6 | 0x3F, (post as u32) << 12 | cursor as u32);
            io.rmw(lane(TX_LANE, ln, 7), 0x7F << 24, (scalar as u32) << 24);
        }
        // Setting the bit again takes the new values.
        io.wr(combo(phy, TX_ALL, 5), v | ON);
    }

    fn tp_ctl(gen: Gen, ddi: u8, trans: u8) -> usize {
        if gen.ver() >= 12 {
            tr(trans, TGL_DP_TP_CTL)
        } else {
            ddi_reg(ddi, DP_TP_CTL)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn light_dp(&mut self, gen: Gen, port: usize, pipe: u8, t: &Timing, rate: u32, lanes: u32, caps: (u8, u8, bool)) -> Result<(), &'static str> {
        if gen.ver() >= 13 && self.io.rd(MBUS_CTL) & ON != 0 {
            return Err("the memory bus is joined for one pipe");
        }
        let hub = self.ports[port].behind.is_some();
        // The hub's link may run already, for another picture.
        let runs = self.hub_master(port);
        let mut func = self.func(gen, self.ports[port].ddi, if hub { 3 } else { 2 }, lanes, t);
        if hub {
            func |= Self::hub_func(gen, runs.unwrap_or(pipe));
        }
        if runs.is_none() {
            self.link_start(gen, port, pipe, func, rate, lanes, caps)?;
        } else {
            self.hub_wake(port);
        }
        let mut unit = 64;
        if hub {
            unit = self.hub_join(port, pipe, rate, lanes, t.clock_khz)?;
        }
        let io = &self.io;
        if gen.ver() < 12 || runs.is_some() {
            self.trans_clock(gen, pipe, Some(self.ports[port].ddi));
        }

        self.timings(gen, pipe, t);
        let (data, ratio) = clocks::link_ratios(t.clock_khz, rate, lanes);
        // Transfer units of 64, or of the picture's time slots.
        io.wr(tr(pipe, TRANS_DATA_M), (unit - 1) << 25 | data.0);
        io.wr(tr(pipe, TRANS_DATA_N), data.1);
        io.wr(tr(pipe, TRANS_LINK_M), ratio.0);
        io.wr(tr(pipe, TRANS_LINK_N), ratio.1);
        // The stream says: 8 bits a colour, clocks in step.
        io.wr(tr(pipe, TRANS_MSA_MISC), 1 | 1 << 5);
        self.pipe_setup(gen, pipe, t);
        if gen.ver() >= 11 {
            io.wr(tr(pipe, TRANS_FUNC2), 0);
        }
        io.wr(tr(pipe, TRANS_FUNC), ON | func);
        self.hub_show(gen, port, pipe)?;
        self.trans_on(pipe)
    }

    /// Starts the port and trains its link.
    #[allow(clippy::too_many_arguments)]
    fn link_start(&self, gen: Gen, port: usize, pipe: u8, func: u32, rate: u32, lanes: u32, caps: (u8, u8, bool)) -> Result<(), &'static str> {
        let p = &self.ports[self.root(port)];
        let hub = self.ports[port].behind.is_some();
        let io = &self.io;
        if gen.cx0() {
            self.cx0_start(p, rate, 0, lanes)?;
        } else if let Some(tc) = p.tc {
            self.tc_start(gen, p, tc, rate, 0, lanes)?;
        } else {
            let id = if gen == Gen::Bdw {
                bdw::link_clock(rate)
            } else {
                let pll = if gen == Gen::Skl { clocks::skl_dp_pll(rate) } else { clocks::combo_dp_pll(gen, self.ref_khz, rate) };
                self.pll_start(gen, pll.ok_or("no PLL setting")?)?
            };
            self.clock_on(gen, p, id);
            self.io_power(gen, p.ddi, true);
        }
        if gen.ver() >= 12 {
            self.trans_clock(gen, pipe, Some(p.ddi));
            io.wr(tr(pipe, TRANS_FUNC), func);
        }
        if gen == Gen::Bdw {
            for (i, l) in bdw::DP_LEVELS.into_iter().enumerate() {
                self.buffer_level(p.ddi, i, l);
            }
        } else if gen == Gen::Skl {
            for (i, &(lo, hi, _)) in clocks::skl_dp_levels(clocks::skl_kind(self.chip.device)).iter().enumerate() {
                self.buffer_level(p.ddi, i, (lo, hi));
            }
        }
        let mut link = Link { lanes, rate, buf: p.wiring | (lanes - 1) << 1, set: [0; 4] };
        if gen == Gen::Adlp && p.tc.is_some() {
            // This PHY is told the rate here too.
            link.buf |= match rate {
                162_000 => 0,
                270_000 => 1,
                _ => 2,
            } << 20;
        }
        if !gen.cx0() {
            self.levels(gen, p, &mut link);
        }
        if (11..14).contains(&gen.ver()) && p.tc.is_none() {
            self.lanes_up(p, lanes);
        }
        // Wakes the monitor.
        for _ in 0..3 {
            if self.dpcd_write(p.aux, 0x600, &[1]) {
                break;
            }
            io.us(1000);
        }
        io.us(1000);
        self.hub_wake(port);
        self.train(gen, p, pipe, &mut link, caps, hub)
    }

    /// Applies the link's levels to the hardware.
    fn levels(&self, gen: Gen, p: &Port, link: &mut Link) {
        let index = |s: u8| clocks::level_index(s & 3, s >> 3 & 3);
        if gen.ver() <= 9 {
            // One level for every lane: the highest asked for.
            let i = link.set[..link.lanes as usize].iter().map(|&s| index(s)).max().unwrap_or(0).min(8);
            if gen == Gen::Skl {
                self.boost(p.ddi, clocks::skl_dp_levels(clocks::skl_kind(self.chip.device))[i].2);
            }
            link.buf = link.buf & !(15 << 24) | (i as u32) << 24;
            self.io.wr(ddi_reg(p.ddi, DDI_BUF_CTL), link.buf);
        } else if gen.cx0() {
            // If the PHY does not answer the training will tell.
            let _ = self.cx0_drive(p, link.rate, link.lanes, link.set.map(index));
        } else if let Some(tc) = p.tc {
            self.tc_drive(gen, tc, link.rate, 0, link.set.map(index));
        } else {
            let low = gen == Gen::Tgl && !matches!(self.chip.device, 0x9A60 | 0x9A68 | 0x9A70);
            let table = clocks::combo_dp_levels(gen, link.rate, low);
            let l = [0, 1, 2, 3].map(|n| table[index(link.set[n])]);
            self.drive(p.phy, link.lanes, link.rate, &l);
        }
    }

    /// DisplayPort link training: the clock, then the symbols.
    fn train(&self, gen: Gen, p: &Port, trans: u8, link: &mut Link, (rev, interval, enhanced): (u8, u8, bool), hub: bool) -> Result<(), &'static str> {
        let io = &self.io;
        let tp = Self::tp_ctl(gen, p.ddi, trans);
        let n = link.lanes as usize;
        let buf = ddi_reg(p.ddi, DDI_BUF_CTL);
        // No spread spectrum; 8b/10b; the rate and the lanes.
        let ok = self.dpcd_write(p.aux, 0x107, &[0, 1]) && self.dpcd_write(p.aux, 0x100, &[(link.rate / 27_000) as u8, link.lanes as u8 | (enhanced as u8) << 7]);
        if !ok {
            return Err("the monitor does not take the link's settings");
        }
        // Pattern 1 on the wire, then the port.
        let base = ON | if hub { 1 << 27 } else { (enhanced as u32) << 18 };
        io.wr(tp, base);
        io.rd(tp);
        if let Some(tc) = p.tc.filter(|_| gen == Gen::Adlp) {
            self.tc_unreset(tc);
        }
        if gen.cx0() {
            self.cx0_link(gen, p.ddi, true)?;
            link.buf |= cx0::link_bit(gen);
            self.levels(gen, p, link);
            self.cx0_width(p, link.lanes);
        }
        link.buf |= ON;
        io.wr(buf, link.buf);
        self.buffer_active(gen, p.ddi)?;

        // Pattern and drive in one message; 0x20: not scrambled.
        let send = |link: &Link, pattern: u8| {
            let mut m = vec![pattern];
            m.extend_from_slice(&link.set[..n]);
            self.dpcd_write(p.aux, 0x102, &m)
        };
        if !send(link, 0x21) {
            return Err("the monitor does not answer to training");
        }
        let (mut same, mut full) = (1, false);
        let mut locked = false;
        let mut st = [0u8; 6];
        for _ in 0..if rev >= 0x14 { 10 } else { 80 } {
            io.us(if interval == 0 || rev >= 0x14 { 100 } else { interval as u32 * 4000 });
            if !self.dpcd_read(p.aux, 0x202, &mut st) {
                return Err("the monitor stopped answering");
            }
            if link_ok(&st, link.lanes, false) {
                locked = true;
                break;
            }
            if same == 5 || full {
                break;
            }
            let before = link.set;
            link.adjust(gen, &st);
            same = if link.set == before { same + 1 } else { 1 };
            self.levels(gen, p, link);
            if !self.dpcd_write(p.aux, 0x103, &link.set[..n]) {
                return Err("the monitor stopped answering");
            }
            full = link.set[..n].iter().all(|s| s & 4 != 0);
        }
        if !locked {
            return Err("the monitor does not lock on the link's clock");
        }

        // Pattern 2 is enough up to 5.4 Gbit/s where 3 is not taken.
        let mut caps = [0; 3];
        let third = link.rate == 540_000 && self.dpcd_read(p.aux, 0, &mut caps) && caps[2] & 0x40 != 0;
        let (bits, pattern) = if third { (4 << 8, 0x23) } else { (1 << 8, 0x22) };
        io.wr(tp, base | bits);
        if !send(link, pattern) {
            return Err("the monitor stopped answering");
        }
        let mut trained = false;
        for _ in 0..5 {
            io.us(if interval == 0 { 400 } else { interval as u32 * 4000 });
            if !self.dpcd_read(p.aux, 0x202, &mut st) || !link_ok(&st, link.lanes, false) {
                break;
            }
            if link_ok(&st, link.lanes, true) {
                trained = true;
                break;
            }
            link.adjust(gen, &st);
            self.levels(gen, p, link);
            if !self.dpcd_write(p.aux, 0x103, &link.set[..n]) {
                break;
            }
        }
        if !trained {
            return Err("the link's symbols do not line up");
        }
        // Idle symbols until the picture starts.
        io.rmw(tp, 7 << 8, 2 << 8);
        io.wait(tp + 4, 1 << 25, 1 << 25, 1000);
        self.dpcd_write(p.aux, 0x102, &[0]);
        io.rmw(tp, 7 << 8, 3 << 8);
        Ok(())
    }

    /// Turns the output on `port` off, whoever lit it.
    fn dark(&mut self, port: usize) {
        let Some(gen) = self.chip.gen else { return };
        self.hub_order(gen, port);
        let Some(k) = self.lit.iter().position(|l| l.port == Some(port)) else { return };
        let l = self.lit.remove(k);
        self.sound_off(&l);
        let hub = self.ports[port].behind.is_some();
        let io = &self.io;
        self.plane_off(l.pipe);
        io.us(20_000);
        let conf = tr(l.trans, reg::TRANSCONF);
        io.rmw(conf, ON, 0);
        io.wait(conf, 1 << 30, 0, 100_000);
        // Whether the port stops too.
        let last = self.hub_leave(gen, port, l.trans);
        let (p, io) = (&self.ports[self.root(port)], &self.io);
        if gen.ver() >= 11 {
            io.wr(tr(l.trans, TRANS_FUNC2), 0);
        }
        io.rmw(tr(l.trans, TRANS_FUNC), ON | 15 << 27 | 7 << 24 | 1 | 1 << 4 | if hub { 3 << 10 } else { 0 }, 0);
        self.scaler_off(l.pipe);
        if hub {
            // It stays awake, to say what comes and goes.
        } else if l.dp {
            // It may be gone already.
            self.dpcd_write(p.aux, 0x600, &[2]);
        } else {
            io.wr(tr(l.trans, DIP_CTL), 0);
        }
        if gen.ver() < 12 || !last {
            self.trans_clock(gen, l.trans, None);
        }
        if last {
            let buf = ddi_reg(p.ddi, DDI_BUF_CTL);
            io.rmw(buf, ON, 0);
            if gen.cx0() {
                self.cx0_idle(p.ddi, true);
                let _ = self.cx0_link(gen, p.ddi, false);
            }
            if l.dp {
                io.rmw(Self::tp_ctl(gen, p.ddi, l.trans), ON, 0);
            }
            if !gen.cx0() {
                io.wait(buf, DDI_BUF_IDLE, DDI_BUF_IDLE, 8000);
            }
            if gen.ver() >= 12 {
                self.trans_clock(gen, l.trans, None);
            }
            self.io_power(gen, p.ddi, false);
            self.clock_off(gen, p);
        }
        // Its share of the buffer goes back at the next change.
        if !self.is_bdw() {
            io.wr(pi(l.pipe, PLANE_BUF_CFG), 0);
        }
        io.wr(pi(l.pipe, reg::PLANE_SURF), 0);
    }
}

/// A DisplayPort link being trained.
struct Link {
    lanes: u32,
    rate: u32,
    buf: u32,
    /// Per lane, as DPCD 0x103 wants it.
    set: [u8; 4],
}

impl Link {
    /// Takes the drive the monitor asks for.
    fn adjust(&mut self, gen: Gen, st: &[u8; 6]) {
        let most = if gen.ver() <= 9 { 2 } else { 3 };
        let ask = |ln: usize| {
            let b = st[4 + ln / 2] >> (ln % 2 * 4);
            ((b & 3).min(most), b >> 2 & 3)
        };
        let n = self.lanes as usize;
        // Skylake drives every lane alike.
        let all = (0..n).map(ask).fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        for ln in 0..n {
            let (v, pre) = if gen.ver() <= 9 { all } else { ask(ln) };
            let top = 3 - v;
            let pre = pre.min(top);
            self.set[ln] = v | (v == most) as u8 * 4 | pre << 3 | (pre == top) as u8 * 0x20;
        }
    }
}

/// DPCD 0x202-0x204: every lane has the clock; with `symbols`, the
/// equalisation and the lanes' alignment too.
fn link_ok(st: &[u8; 6], lanes: u32, symbols: bool) -> bool {
    let want = if symbols { 7 } else { 1 };
    (0..lanes as usize).all(|l| st[l / 2] >> (l % 2 * 4) & want == want) && (!symbols || st[2] & 1 != 0)
}

fn ddi_reg(ddi: u8, r: usize) -> usize {
    r + ddi as usize * 0x100
}

/// A combo PHY's register: its group and double word.
fn combo(phy: u8, group: usize, dw: usize) -> usize {
    [0x16_2000, 0x6_C000, 0x16_0000, 0x16_1000, 0x16_B000][phy as usize % 5] + group + dw * 4
}

/// The time a line takes, in eighths of a microsecond.
fn linetime(htotal: u32, clock_khz: u32) -> u32 {
    ((htotal as u64 * 8000 + clock_khz as u64 / 2) / clock_khz.max(1) as u64) as u32 & 0x1FF
}

/// The AVI info frame: RGB, full range. The hardware wants an empty byte
/// after the three of the header.
fn avi_frame(t: &Timing) -> [u32; 8] {
    let wide = t.width() * 3 > t.height() * 4 + t.height();
    let mut b = [0u8; 32];
    b[..3].copy_from_slice(&[0x82, 2, 13]);
    // The picture's shape and "same as the picture"; full-range RGB.
    b[6] = (if wide { 2 } else { 1 }) << 4 | 8;
    b[7] = 2 << 2;
    let sum = b.iter().fold(0u8, |a, x| a.wrapping_add(*x));
    b[4] = sum.wrapping_neg();
    core::array::from_fn(|i| u32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]))
}
