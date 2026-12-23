//! AMD's display engine, DCN 1.0 to 3.5.0 (Radeon RX 5000 to 7000, the
//! graphics of Ryzen 2000 to 7000 and AI 9, Van Gogh): from a framebuffer in video
//! memory to the monitors. Here are the clocks, the pipes and the timing; `dcn_out.rs` has
//! the connectors and what goes down the cable.
//!
//! One pipe reads the framebuffer (HUBP), converts it (DPP), hands it to the
//! blender (MPC) and the output processor (OPP), and a timing generator (OTG)
//! sends it on. They come in equal numbers: pipe `n` here is always HUBP,
//! DPP, MPCC, OPP and OTG `n`.
//!
//! The sequences follow Linux's amdgpu display code (`dc/dcn10` to
//! `dc/dcn32`, MIT licensed). They have never run on a real card.

use crate::atom::{Atom, Card};
use crate::dcn_out::{Output, Sink};
use crate::dcn_regs::{self as regs, Version};
use crate::dmub::Dmub;
use crate::monitor::Timing;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Changes the named fields of a register.
macro_rules! set {
    ($d:expr, $r:ident[$n:expr], $($f:ident: $v:expr),+ $(,)?) => {{
        #[allow(unused_imports)]
        use $crate::dcn_regs::$r as R;
        let fields = [$((R::$f, ($v) as u32)),+];
        $d.update(R::REG, ($n) as usize, &fields)
    }};
}
/// Writes a register whole: the named fields, 0 elsewhere.
macro_rules! put {
    ($d:expr, $r:ident[$n:expr], $($f:ident: $v:expr),+ $(,)?) => {{
        use $crate::dcn_regs::$r as R;
        let fields = [$((R::$f, ($v) as u32)),+];
        $d.compose(R::REG, ($n) as usize, &fields)
    }};
}
/// Changes one of a register's like fields: so many bits after the first.
macro_rules! nth {
    ($d:expr, $r:ident[$n:expr], $f:ident << $by:expr, $v:expr) => {{
        use $crate::dcn_regs::$r as R;
        $d.update_nth(R::REG, ($n) as usize, R::$f, ($by) as u32, ($v) as u32)
    }};
}
macro_rules! get {
    ($d:expr, $r:ident[$n:expr], $f:ident) => {
        $d.field($crate::dcn_regs::$r::REG, ($n) as usize, $crate::dcn_regs::$r::$f)
    };
}
macro_rules! wr {
    ($d:expr, $r:ident[$n:expr], $v:expr) => {{
        let v = $v;
        $d.raw_write($crate::dcn_regs::$r::REG, ($n) as usize, v)
    }};
}
macro_rules! rd {
    ($d:expr, $r:ident[$n:expr]) => {
        $d.raw_read($crate::dcn_regs::$r::REG, ($n) as usize)
    };
}
/// Waits for a field to read a value, at most so many microseconds.
macro_rules! wait {
    ($d:expr, $r:ident[$n:expr], $f:ident == $v:expr, $us:expr) => {
        $d.wait_field($crate::dcn_regs::$r::REG, ($n) as usize, $crate::dcn_regs::$r::$f, $v, $us)
    };
}
/// Whether this version has the register.
macro_rules! has {
    ($d:expr, $r:ident[$n:expr]) => {
        $d.at($crate::dcn_regs::$r::REG, ($n) as usize).is_some()
    };
}
/// The number of the register among all of the card's.
macro_rules! addr {
    ($d:expr, $r:ident[$n:expr]) => {
        $d.at($crate::dcn_regs::$r::REG, ($n) as usize)
    };
}
pub(crate) use {addr, get, has, nth, put, rd, set, wait, wr};

/// The test pattern generator's "bars", all of one colour.
const SOLID: u32 = 4;
/// The most timing generators an engine has.
const TIMERS: usize = 6;

/// One monitor of the layout: output, and what it shows of the framebuffer
/// (left, top, width, height).
pub type Head = (u32, u32, u32, u32, u32);

/// Where the display engine finds things.
#[derive(Clone, Copy, Debug)]
pub struct Memory {
    /// Video memory, as the GPU addresses it: first and last byte.
    pub start: u64,
    pub end: u64,
    pub offset: u64,
}

/// A framebuffer: 32 bits a pixel, blue in the low byte.
#[derive(Clone, Copy, Debug)]
pub struct Surface {
    /// Its address, as the GPU sees it.
    pub address: u64,
    /// Pixels from one line to the next.
    pub pitch: u32,
    pub height: u32,
}

/// A monitor that shows a picture.
#[derive(Clone, Copy, Debug)]
pub struct Lit {
    pub output: usize,
    pub pipe: usize,
    pub timing: Timing,
}

pub struct Dcn<C: Card> {
    pub(crate) c: C,
    pub(crate) v: &'static Version,
    base: [u32; 5],
    pub(crate) atom: Atom,
    memory: Memory,
    /// The clocks, in kHz: the reference, the hub's (from it), the one pixels
    /// go through, and the one DisplayPort pixel clocks are made of.
    pub(crate) ref_khz: u32,
    /// Shared PLLs in use, on the engines that have them.
    pub(crate) plls: Vec<crate::dce_pll::Pll>,
    hub_khz: u32,
    pub(crate) disp_khz: u32,
    pub(crate) dp_ref_khz: u32,
    /// The pipes that work.
    pub(crate) pipes: Vec<usize>,
    pub(crate) outs: Vec<Output>,
    pub(crate) lit: Vec<Lit>,
    /// Whose sound goes through which of the codec's endpoints.
    pub(crate) sound: Vec<(usize, usize)>,
    /// DCN 1.0: the DPPs run at half of DISPCLK.
    half: bool,
    /// The display microcontroller, on the engines that have one to talk to.
    pub(crate) dmub: Option<Dmub>,
    /// The picture the firmware left, until the first layout of our own:
    /// which outputs it lights.
    firmware: Option<Vec<usize>>,
    /// For the journal.
    pub notes: Vec<String>,
}

// ----------------------------------------------------------------------------
// Figures

/// The divider behind the number in DENTIST_DISPCLK_CNTL.
pub fn divider(id: u32) -> u32 {
    match id {
        0..=0x3f => id.max(8),
        0x40..=0x5f => 64 + (id - 0x40) * 2,
        0x60..=0x7d => 128 + (id - 0x60) * 4,
        _ => 248 + (id.min(0x7f) - 0x7e) * 264,
    }
}

/// The timing generator's numbers: it counts from the start of the sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub h_blank: (u32, u32),
    pub v_blank: (u32, u32),
    /// Lines before the picture at which the next frame's settings are taken,
    /// and pixels after that until they are changed and used.
    pub startup: u32,
    pub update_offset: u32,
    pub update_width: u32,
    pub ready_offset: u32,
    pub fp2: u32,
}

pub fn counts(t: &Timing, disp_khz: u32) -> Counts {
    let end = |a: &[u32; 4]| a[3] - a[1];
    let (h, v) = (end(&t.h), end(&t.v));
    let startup = (t.v[3] - t.v[0]).saturating_sub(1).clamp(1, 1023);
    // Linux's figures: 14 and 20 cycles of the hub's deep sleep clock (at
    // least 8 MHz or a sixteenth of the pixel clock), 12 and 10 of the DPP's,
    // and three repeaters.
    let pclk = t.clock_khz as u64;
    let deep = (pclk / 16).max(8000);
    let disp = disp_khz.max(1) as u64;
    let repeat = 3 * 5 * pclk / disp;
    let width = 14 * pclk / deep + 12 * pclk / disp + repeat + 2;
    let ready = (150 * pclk / disp).max(repeat + 20 * pclk / deep + 10 * pclk / disp) + 2;
    Counts {
        h_blank: (h + t.h[0], h),
        v_blank: (v + t.v[0], v),
        startup,
        update_offset: t.h[3].div_ceil(4),
        update_width: width.min(1023) as u32,
        ready_offset: ready as u32,
        fp2: (startup).saturating_sub(v + 1),
    }
}

/// When the pipe asks for the picture: the figures of Linux's "DLG" and "TTU"
/// calculation, for an unscaled, linear, 32-bit surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub ref_to_pix: u32,
    pub per_htotal: u32,
    pub h_blank_end: u32,
    pub next_start: u32,
    pub x_after: u32,
    pub y_after: u32,
    pub prefetch: u32,
    /// Lines of the framebuffer a page table row covers (a power of two).
    pub row: u32,
    pub row_nominal: u32,
    pub group_nominal: u32,
    pub group_blank: u32,
    pub per_line: u32,
    pub per_request: u32,
    pub high_mark: u32,
    pub ttu_blank: u32,
}

pub fn delivery(t: &Timing, c: &Counts, width: u32, pitch: u32, hub_khz: u32, disp_khz: u32) -> Delivery {
    let (hub, pix, disp) = (hub_khz as u64, t.clock_khz.max(1) as u64, disp_khz.max(1) as u64);
    let total = t.h[3] as u64;
    let refs = |pixels: u64| pixels * hub / pix;
    // Cycles through the DPP and after it, in pixels.
    let after = (95 + 119) * pix / disp;
    let requests = width.div_ceil(64).max(1) as u64;
    let row = (344_064 / pitch.max(1)).clamp(8, 128);
    let row = 1 << row.ilog2();
    let groups = (pitch as u64 * row as u64).div_ceil(8192 * 32).max(1);
    let small = |v: u64| v.min((1 << 23) - 1) as u32;
    Delivery {
        ref_to_pix: ((hub << 19) / pix).min((1 << 21) - 1) as u32,
        per_htotal: ((total * hub << 8) / pix).min((1 << 21) - 1) as u32,
        h_blank_end: refs(c.h_blank.1 as u64).min((1 << 13) - 1) as u32,
        next_start: c.v_blank.0 * 4,
        x_after: refs(after % total).min((1 << 13) - 1) as u32,
        y_after: (after / total) as u32,
        prefetch: c.startup.saturating_sub(3).clamp(3, 20) * 4,
        row,
        row_nominal: row * 4,
        group_nominal: small(refs(row as u64 * total) / groups),
        group_blank: small(refs(total) / groups),
        per_line: refs(width as u64).clamp(1, (1 << 13) - 1) as u32,
        per_request: small((refs(width as u64) << 10) / requests),
        high_mark: refs(4 * total).min((1 << 14) - 1) as u32,
        // 24 microseconds, if there are that many before the picture.
        ttu_blank: (hub * 24 / 1000).min(refs((c.startup as u64).saturating_sub(4).max(1) * total)) as u32,
    }
}

// ----------------------------------------------------------------------------
// Registers

impl<C: Card> Dcn<C> {
    pub(crate) fn at(&self, r: usize, n: usize) -> Option<u32> {
        let v = *self.v.regs[r].get(n)?;
        (v != 0).then(|| self.base[(v >> 24) as usize] + (v & 0xff_ffff))
    }

    fn mask(&self, f: usize) -> (u32, u32) {
        let f = self.v.fields[f] as u32;
        let width = f >> 8;
        (f & 0xff, if width >= 32 { u32::MAX } else { (1 << width) - 1 })
    }

    fn put_fields(&self, mut v: u32, fields: &[(usize, u32)]) -> u32 {
        for &(f, x) in fields {
            let (shift, mask) = self.mask(f);
            v = v & !(mask << shift) | (x & mask) << shift;
        }
        v
    }

    pub(crate) fn raw_read(&mut self, r: usize, n: usize) -> u32 {
        self.at(r, n).map_or(0, |a| self.c.read(a))
    }

    pub(crate) fn raw_write(&mut self, r: usize, n: usize, v: u32) {
        if let Some(a) = self.at(r, n) {
            self.c.write(a, v);
        }
    }

    pub(crate) fn update(&mut self, r: usize, n: usize, fields: &[(usize, u32)]) {
        if fields.iter().any(|&(f, _)| self.v.fields[f] != 0) {
            let old = self.raw_read(r, n);
            let v = self.put_fields(old, fields);
            self.raw_write(r, n, v);
        }
    }

    pub(crate) fn update_nth(&mut self, r: usize, n: usize, f: usize, by: u32, v: u32) {
        let (shift, mask) = self.mask(f);
        if let (Some(a), true) = (self.at(r, n), mask != 0) {
            let old = self.c.read(a);
            self.c.write(a, old & !(mask << (shift + by)) | (v & mask) << (shift + by));
        }
    }

    pub(crate) fn compose(&mut self, r: usize, n: usize, fields: &[(usize, u32)]) {
        let v = self.put_fields(0, fields);
        self.raw_write(r, n, v);
    }

    pub(crate) fn field(&mut self, r: usize, n: usize, f: usize) -> u32 {
        let (shift, mask) = self.mask(f);
        self.raw_read(r, n) >> shift & mask
    }

    /// True at once where the version has no such field.
    pub(crate) fn wait_field(&mut self, r: usize, n: usize, f: usize, v: u32, us: u32) -> bool {
        if self.at(r, n).is_none() || self.v.fields[f] == 0 {
            return true;
        }
        let step = (us / 100).clamp(1, 1000);
        let mut waited = 0;
        while self.field(r, n, f) != v {
            if waited >= us {
                return false;
            }
            self.c.delay_us(step);
            waited += step;
        }
        true
    }

    pub(crate) fn note(&mut self, s: String) {
        self.notes.push(s);
    }
}

// ----------------------------------------------------------------------------
// The engine

impl<C: Card> Dcn<C> {
    /// Looks at the display engine without changing its picture. `base` are
    /// the segments of its registers, `pipes` how many the chip was made with.
    /// DCN 3.1 and later need `dmub`, the others have no use for it.
    pub fn new(c: C, v: &'static Version, base: [u32; 5], pipes: usize, bios: Vec<u8>, memory: Memory, dmub: Option<Dmub>) -> Result<Dcn<C>, String> {
        let atom = Atom::new(bios).map_err(|e| format!("the video BIOS: {e:?}"))?;
        let mut d = Dcn {
            c,
            v,
            base,
            atom,
            memory,
            ref_khz: if v.name == "1.0" { 48_000 } else { 100_000 },
            hub_khz: 50_000,
            disp_khz: 0,
            dp_ref_khz: match v.name {
                "2.0.0" => 700_000,
                "DCE 6.0" | "DCE 8.0" | "DCE 10.0" | "DCE 11.0" | "DCE 11.2" | "DCE 12.0" | "1.0" | "2.1.0" | "3.0.1" | "3.1.2" | "3.1.4" | "3.1.5" | "3.1.6" | "3.5.0" => 600_000,
                "3.2.0" | "3.2.1" => 716_666,
                _ => 730_000,
            },
            dmub,
            pipes: Vec::new(),
            outs: Vec::new(),
            lit: Vec::new(),
            sound: Vec::new(),
            half: false,
            plls: Vec::new(),
            firmware: None,
            notes: Vec::new(),
        };
        if d.recent() != d.dmub.is_some() {
            return Err(String::from("the display microcontroller has no firmware"));
        }
        d.clocks()?;
        let broken = get!(d, CC_DC_PIPE_DIS[0], DC_PIPE_DIS);
        d.pipes = (0..pipes).filter(|&n| broken >> n & 1 == 0 && (d.old() && has!(d, CRTC0_CRTC_CONTROL[n]) || has!(d, OTG0_OTG_CONTROL[n]) && has!(d, HUBP0_DCHUBP_CNTL[n]))).collect();
        d.find_outputs()?;
        d.start_dmub()?;
        let shown = d.firmware_outputs();
        if !shown.is_empty() {
            d.firmware = Some(shown);
        }
        d.detect_all();
        Ok(d)
    }

    fn clocks(&mut self) -> Result<(), String> {
        let mut vco = match self.v.name {
            "2.0.0" => 3_850_000,
            "DCE 6.0" | "DCE 8.0" | "DCE 10.0" | "DCE 11.0" | "DCE 11.2" | "DCE 12.0" | "1.0" | "2.1.0" | "3.0.1" | "3.1.2" | "3.1.4" | "3.1.5" | "3.5.0" => 3_600_000,
            "3.1.6" => 2_500_000,
            "3.2.0" | "3.2.1" => 4_300_000,
            _ => 3_650_000,
        };
        if self.older() {
            // The older firmware table, in units of 10 kHz.
            if let Some((at, 2, 2)) = self.atom.table(4) {
                vco = self.atom.u32(at + 20).filter(|v| (50_000..1_000_000).contains(v)).map_or(vco, |v| v * 10);
                self.ref_khz = self.atom.u16(at + 82).filter(|&r| r != 0).map_or(27_000, |r| r as u32 * 10);
            }
        } else if let Some((at, 4, minor)) = self.atom.table(27) {
            if let Some(r) = self.atom.u16(at + 12).filter(|&r| r != 0) {
                self.ref_khz = r as u32 * 10;
            }
            if minor >= 4 {
                let big = |a: Option<u32>| a.filter(|v| (50_000..1_000_000).contains(v)).map(|v| v * 10);
                vco = big(self.atom.u32(at + 48)).unwrap_or(vco);
                self.dp_ref_khz = big(self.atom.u32(at + 52)).unwrap_or(self.dp_ref_khz);
            }
        }
        let halved = !self.first() && get!(self, DCHUBBUB_GLOBAL_TIMER_CNTL[0], DCHUBBUB_GLOBAL_TIMER_REFDIV) == 2;
        self.hub_khz = if halved { self.ref_khz / 2 } else { self.ref_khz };
        let disp = divider(get!(self, DENTIST_DISPCLK_CNTL[0], DENTIST_DISPCLK_WDIVIDER));
        let dpp = if self.old() {
            disp
        } else if self.first() {
            // The DPPs get DISPCLK or half of it. At the lowest voltage they
            // take 400 MHz; more only if the firmware runs one like that.
            let full = 4 * vco / disp <= 400_000
                || (0..4).any(|p| {
                    get!(self, OTG0_OTG_CONTROL[p], OTG_MASTER_EN) == 1
                        && get!(self, DPP_TOP0_DPP_CONTROL[p], DPP_CLOCK_ENABLE) == 1
                        && get!(self, DPP_TOP0_DPP_CONTROL[p], DPPCLK_RATE_CONTROL) == 0
                });
            self.half = !full;
            if full { disp } else { 2 * disp }
        } else {
            divider(get!(self, DENTIST_DISPCLK_CNTL[0], DENTIST_DPPCLK_WDIVIDER))
        };
        self.disp_khz = 4 * vco / disp.max(dpp);
        if self.older() {
            // Only the sound asks for it: the video BIOS sees to the pixels.
            let did = get!(self, DENTIST_DISPCLK_CNTL[0], DENTIST_DPREFCLK_WDIVIDER);
            if did != 0 {
                self.dp_ref_khz = 4 * vco / divider(did);
            }
        }
        if self.oldest() {
            // It has a PLL of its own, which the video BIOS starts at this.
            self.disp_khz = match self.atom.table(4) {
                Some((at, 2, 2)) => self.atom.u32(at + 40).filter(|v| (10_000..100_000).contains(v)).map_or(400_000, |v| v * 10),
                _ => 400_000,
            };
            self.dp_ref_khz = self.disp_khz;
            self.note(format!("DCE 6.0: reference {} kHz, DISPCLK {} kHz", self.ref_khz, self.disp_khz));
            self.disp_khz = (self.disp_khz as u64 * 100 / 115) as u32;
            return Ok(());
        }
        if self.old() {
            // Linux leaves this much for what a pipe loses.
            self.disp_khz = (self.disp_khz as u64 * 100 / 115) as u32;
        }
        self.note(format!(
            "{}{}: reference {} kHz, hub {} kHz, DISPCLK {} kHz, DPPCLK {} kHz, DisplayPort reference {} kHz",
            if self.old() { "" } else { "DCN " },
            self.v.name,
            self.ref_khz,
            self.hub_khz,
            4 * vco / disp,
            4 * vco / dpp,
            self.dp_ref_khz
        ));
        if get!(self, DENTIST_DISPCLK_CNTL[0], DENTIST_DISPCLK_WDIVIDER) == 0 {
            return Err(String::from("the display engine's clock is not set up"));
        }
        Ok(())
    }

    /// The fastest pixel clock a pipe takes. The clocks stay as the firmware
    /// set them: raising them needs more voltage, which the SMU gives.
    pub fn max_pixel_khz(&self) -> u32 {
        self.disp_khz
    }

    /// DCN 1.0 (Raven, Picasso) lacks what the later ones share.
    pub(crate) fn first(&self) -> bool {
        self.v.name == "1.0"
    }

    /// DCN 3.1 and later: transmitters and clocks through the DMUB, and the
    /// hub's buffer shared out by the driver.
    pub(crate) fn recent(&self) -> bool {
        !self.old() && self.v.name >= "3.1"
    }

    /// DCN 3.5: the encoders' modes and clocks are in registers of their own.
    pub(crate) fn split(&self) -> bool {
        has!(self, DIG0_DIG_BE_CLK_CNTL[0])
    }

    /// Whether link encoder `phy` runs, and its mode.
    pub(crate) fn link_state(&mut self, phy: usize) -> (bool, u32) {
        if self.split() {
            return (get!(self, DIG0_DIG_BE_CLK_CNTL[phy], DIG_BE_CLK_EN) == 1, get!(self, DIG0_DIG_BE_CLK_CNTL[phy], DIG_BE_MODE));
        }
        (get!(self, DIG0_DIG_BE_EN_CNTL[phy], DIG_ENABLE) == 1, get!(self, DIG0_DIG_BE_CNTL[phy], DIG_MODE))
    }

    /// The mode of link encoder `phy`, and the front end it sends.
    pub(crate) fn link_mode(&mut self, phy: usize, mode: u32, front: usize) {
        set!(self, DIG0_DIG_BE_CNTL[phy], DIG_MODE: mode, DIG_FE_SOURCE_SELECT: 1 << front);
        // There its clock runs before the transmitter does.
        set!(self, DIG0_DIG_BE_CLK_CNTL[phy], DIG_BE_MODE: mode, DIG_BE_CLK_EN: 1);
    }

    pub(crate) fn link_enable(&mut self, phy: usize, on: bool) {
        set!(self, DIG0_DIG_BE_EN_CNTL[phy], DIG_ENABLE: on);
        set!(self, DIG0_DIG_BE_CLK_CNTL[phy], DIG_BE_CLK_EN: on);
    }

    pub(crate) fn us(&mut self, n: u32) {
        self.c.delay_us(n)
    }

    /// Lines `n` frames up with the timing generator `p`.
    fn frames(&mut self, p: usize, n: u32) {
        for _ in 0..n {
            wait!(self, OTG0_OTG_STATUS[p], OTG_V_BLANK == 0, 50_000);
            wait!(self, CRTC0_CRTC_STATUS[p], CRTC_V_BLANK == 0, 50_000);
            wait!(self, OTG0_OTG_STATUS[p], OTG_V_BLANK == 1, 50_000);
            wait!(self, CRTC0_CRTC_STATUS[p], CRTC_V_BLANK == 1, 50_000);
        }
    }

    // ------------------------------------------------------------------------
    // Pipes

    fn power_pipe(&mut self, p: usize) {
        if self.old() {
            return self.dce_power(p);
        }
        // DCN 3.2 has no such request for its pipes.
        let old = if self.v.name.starts_with("3.2") { 1 } else { get!(self, DC_IP_REQUEST_CNTL[0], IP_REQUEST_EN) };
        if old == 0 {
            set!(self, DC_IP_REQUEST_CNTL[0], IP_REQUEST_EN: 1);
        }
        // DPP and HUBP apart, or since DCN 3.1 the pipe whole.
        let domains = if self.recent() { p..p + 1 } else { 2 * p..2 * p + 2 };
        for domain in domains.rev() {
            set!(self, DOMAIN0_PG_CONFIG[domain], DOMAIN0_POWER_GATE: 0, DOMAIN_POWER_GATE: 0);
            if !wait!(self, DOMAIN0_PG_STATUS[domain], DOMAIN0_PGFSM_PWR_STATUS == 0, 10_000)
                || !wait!(self, DOMAIN0_PG_STATUS[domain], DOMAIN_PGFSM_PWR_STATUS == 0, 10_000)
            {
                self.note(format!("power domain {domain} does not come up"));
            }
        }
        if old == 0 {
            set!(self, DC_IP_REQUEST_CNTL[0], IP_REQUEST_EN: 0);
        }
        // The hub must not stop fetching for the memory's self refresh.
        set!(self, DCHUBBUB_ARB_DRAM_STATE_CNTL[0], DCHUBBUB_ARB_ALLOW_SELF_REFRESH_FORCE_VALUE: 0, DCHUBBUB_ARB_ALLOW_SELF_REFRESH_FORCE_ENABLE: 1);
        set!(self, HUBP0_HUBP_CLK_CNTL[p], HUBP_CLOCK_ENABLE: 1);
        set!(self, DPP_TOP0_DPP_CONTROL[p], DPP_CLOCK_ENABLE: 1);
        if self.first() {
            set!(self, DPP_TOP0_DPP_CONTROL[p], DPPCLK_RATE_CONTROL: self.half);
        }
        // The DPP runs at its full clock, not at a part of it.
        nth!(self, DPPCLK_DTO_CTRL[0], DPPCLK0_DTO_ENABLE << 4 * p, 0);
        if self.split() {
            put!(self, DPPCLK0_DTO_PARAM[p], DPPCLK0_DTO_PHASE: 0xff, DPPCLK0_DTO_MODULO: 0xff);
            nth!(self, DPPCLK_CTRL[0], DPPCLK0_EN << 3 * p, 1);
        }
    }

    /// Shares the hub's buffer out (DCN 3.1 on): 192 KiB for each pipe, and
    /// the rest for the compressed data this driver never has.
    fn share_buffer(&mut self) {
        // In segments of 64 KiB.
        let total = match self.v.name {
            _ if !self.recent() => return,
            "3.1.2" | "3.1.4" | "3.5.0" => 28,
            "3.1.5" | "3.1.6" => 16,
            _ => 20,
        };
        let want = |d: &Self, p: usize| if d.pipes.contains(&p) { 3 } else { 0 };
        let rest = total - 3 * self.pipes.len() as u32;
        if get!(self, DCHUBBUB_COMPBUF_CTRL[0], COMPBUF_SIZE) > rest {
            set!(self, DCHUBBUB_COMPBUF_CTRL[0], COMPBUF_SIZE: rest);
            wait!(self, DCHUBBUB_COMPBUF_CTRL[0], COMPBUF_SIZE_CURRENT == rest, 1000);
        }
        // Whoever has too much gives first.
        for gives in [true, false] {
            for p in 0..4 {
                let size = want(self, p);
                if (get!(self, DCHUBBUB_DET0_CTRL[p], DET0_SIZE) > size) == gives {
                    set!(self, DCHUBBUB_DET0_CTRL[p], DET0_SIZE: size);
                    if !wait!(self, DCHUBBUB_DET0_CTRL[p], DET0_SIZE_CURRENT == size, 1000) {
                        self.note(format!("pipe {p} does not get its buffer"));
                    }
                }
            }
        }
        set!(self, DCHUBBUB_COMPBUF_CTRL[0], COMPBUF_SIZE: rest);
        set!(self, COMPBUF_RESERVED_SPACE[0], COMPBUF_RESERVED_SPACE_64B: 256, COMPBUF_RESERVED_SPACE_ZS: 64);
    }

    /// The pipe reads nothing and the blender forgets it.
    fn stop_pipe(&mut self, p: usize) {
        if self.old() {
            return self.dce_stop_pipe(p);
        }
        set!(self, HUBP0_DCHUBP_CNTL[p], HUBP_BLANK_EN: 1, HUBP_TTU_DISABLE: 1);
        if get!(self, HUBP0_HUBP_CLK_CNTL[p], HUBP_CLOCK_ENABLE) == 1 {
            wait!(self, HUBP0_DCHUBP_CNTL[p], HUBP_NO_OUTSTANDING_REQ == 1, 200);
        }
        put!(self, MPCC0_MPCC_TOP_SEL[p], MPCC_TOP_SEL: 0xf);
        put!(self, MPCC0_MPCC_BOT_SEL[p], MPCC_BOT_SEL: 0xf);
        put!(self, MPCC0_MPCC_OPP_ID[p], MPCC_OPP_ID: 0xf);
        set!(self, MPCC0_MPCC_UPDATE_LOCK_SEL[p], MPCC_UPDATE_LOCK_SEL: 0xf);
        set!(self, MPC_OUT0_MUX[p], MPC_OUT_MUX: 0xf);
    }

    /// The pipe's part of the picture, between a lock and an unlock.
    fn plane(&mut self, p: usize, t: &Timing, fb: &Surface, (x, y, w, h): (u32, u32, u32, u32)) {
        if self.old() {
            return self.dce_plane(p, t, fb, (x, y, w, h));
        }
        let c = counts(t, self.disp_khz);
        let d = delivery(t, &c, w, fb.pitch, self.hub_khz, self.disp_khz);

        // Memory: the GPU's own addresses, no page tables.
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_LOW_ADDR[p], MC_VM_SYSTEM_APERTURE_LOW_ADDR: self.memory.start >> 18);
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_HIGH_ADDR[p], MC_VM_SYSTEM_APERTURE_HIGH_ADDR: self.memory.end >> 18);
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_DEFAULT_ADDR_MSB[p], MC_VM_SYSTEM_APERTURE_DEFAULT_SYSTEM: 1);
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_DEFAULT_ADDR_LSB[p], MC_VM_SYSTEM_APERTURE_DEFAULT_ADDR_LSB: 0);
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_LOW_ADDR_MSB[p], MC_VM_SYSTEM_APERTURE_LOW_ADDR_MSB: self.memory.start >> 44);
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_LOW_ADDR_LSB[p], MC_VM_SYSTEM_APERTURE_LOW_ADDR_LSB: self.memory.start >> 12);
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_HIGH_ADDR_MSB[p], MC_VM_SYSTEM_APERTURE_HIGH_ADDR_MSB: self.memory.end >> 44);
        put!(self, HUBPREQ0_DCN_VM_SYSTEM_APERTURE_HIGH_ADDR_LSB[p], MC_VM_SYSTEM_APERTURE_HIGH_ADDR_LSB: self.memory.end >> 12);
        put!(self, HUBPREQ0_DCN_VM_MX_L1_TLB_CNTL[p], ENABLE_L1_TLB: 1, SYSTEM_ACCESS_MODE: 3);

        // Requests.
        let early = c.startup.saturating_sub((c.ready_offset + c.update_width + c.update_offset) / t.h[3]) <= c.v_blank.1;
        if self.first() {
            let old = get!(self, HUBP0_HUBPREQ_DEBUG_DB[p], HUBPREQ_DEBUG) & !(1 << 12);
            wr!(self, HUBP0_HUBPREQ_DEBUG_DB[p], old | 1 << 8 | (early as u32) << 12);
        } else {
            wr!(self, HUBP0_HUBPREQ_DEBUG_DB[p], 1 << 8);
            wr!(self, HUBP0_HUBPREQ_DEBUG[p], 1 << 26);
        }
        set!(self, HUBP0_DCHUBP_CNTL[p], HUBP_VREADY_AT_OR_AFTER_VSYNC: early, HUBP_VTG_SEL: p, HUBP_UNBOUNDED_REQ_MODE: 0);
        set!(self, HUBP0_DCHUBP_MALL_CONFIG[p], USE_MALL_SEL: 0, USE_MALL_FOR_CURSOR: 0);
        put!(self, HUBPRET0_HUBPRET_CONTROL[p], DET_BUF_PLANE1_BASE_ADDRESS: 0, CROSSBAR_SRC_CB_B: 2, CROSSBAR_SRC_CR_R: 3);
        put!(self, HUBPREQ0_DCN_EXPANSION_MODE[p], DRQ_EXPANSION_MODE: 2, PRQ_EXPANSION_MODE: 1, MRQ_EXPANSION_MODE: 1, CRQ_EXPANSION_MODE: 1);
        put!(
            self,
            HUBP0_DCHUBP_REQ_SIZE_CONFIG[p],
            CHUNK_SIZE: 3,
            MIN_CHUNK_SIZE: 3,
            META_CHUNK_SIZE: 1,
            MIN_META_CHUNK_SIZE: 3,
            DPTE_GROUP_SIZE: 5,
            MPTE_GROUP_SIZE: 5,
            VM_GROUP_SIZE: 5,
            SWATH_HEIGHT: 0,
            PTE_ROW_HEIGHT_LINEAR: d.row.ilog2() - 3,
        );

        // When to ask for them.
        put!(self, HUBPREQ0_BLANK_OFFSET_0[p], REFCYC_H_BLANK_END: d.h_blank_end, DLG_V_BLANK_END: c.v_blank.1);
        put!(self, HUBPREQ0_BLANK_OFFSET_1[p], MIN_DST_Y_NEXT_START: d.next_start);
        put!(self, HUBPREQ0_DST_DIMENSIONS[p], REFCYC_PER_HTOTAL: d.per_htotal);
        put!(self, HUBPREQ0_DST_AFTER_SCALER[p], REFCYC_X_AFTER_SCALER: d.x_after, DST_Y_AFTER_SCALER: d.y_after);
        put!(self, HUBPREQ0_REF_FREQ_TO_PIX_FREQ[p], REF_FREQ_TO_PIX_FREQ: d.ref_to_pix);
        put!(self, HUBPREQ0_VBLANK_PARAMETERS_1[p], REFCYC_PER_PTE_GROUP_VBLANK_L: d.group_blank);
        put!(self, HUBPREQ0_VBLANK_PARAMETERS_3[p], REFCYC_PER_META_CHUNK_VBLANK_L: d.group_blank);
        put!(self, HUBPREQ0_VBLANK_PARAMETERS_5[p], REFCYC_PER_VM_GROUP_VBLANK: d.group_blank);
        put!(self, HUBPREQ0_VBLANK_PARAMETERS_6[p], REFCYC_PER_VM_REQ_VBLANK: d.group_blank / 8);
        put!(self, HUBPREQ0_NOM_PARAMETERS_0[p], DST_Y_PER_PTE_ROW_NOM_L: d.row_nominal);
        put!(self, HUBPREQ0_NOM_PARAMETERS_1[p], REFCYC_PER_PTE_GROUP_NOM_L: d.group_nominal);
        put!(self, HUBPREQ0_NOM_PARAMETERS_4[p], DST_Y_PER_META_ROW_NOM_L: d.row_nominal);
        put!(self, HUBPREQ0_NOM_PARAMETERS_5[p], REFCYC_PER_META_CHUNK_NOM_L: d.group_nominal);
        put!(self, HUBPREQ0_PER_LINE_DELIVERY[p], REFCYC_PER_LINE_DELIVERY_L: d.per_line);
        put!(self, HUBPREQ0_PER_LINE_DELIVERY_PRE[p], REFCYC_PER_LINE_DELIVERY_PRE_L: d.per_line);
        put!(self, HUBPREQ0_PREFETCH_SETTINGS[p], DST_Y_PREFETCH: d.prefetch, VRATIO_PREFETCH: 1 << 19);
        // The name is the header's.
        put!(self, HUBPREQ0_PREFETCH_SETTINS[p], DST_Y_PREFETCH: d.prefetch, VRATIO_PREFETCH: 1 << 19);
        put!(self, HUBPREQ0_VBLANK_PARAMETERS_0[p], DST_Y_PER_VM_VBLANK: 4, DST_Y_PER_ROW_VBLANK: 4);
        put!(self, HUBPREQ0_DST_Y_DELTA_DRQ_LIMIT[p], DST_Y_DELTA_DRQ_LIMIT: 0x7fff);
        put!(self, HUBPREQ0_DCN_TTU_QOS_WM[p], QoS_LEVEL_LOW_WM: 0, QoS_LEVEL_HIGH_WM: d.high_mark);
        put!(self, HUBPREQ0_DCN_GLOBAL_TTU_CNTL[p], MIN_TTU_VBLANK: d.ttu_blank, QoS_LEVEL_FLIP: 14);
        put!(self, HUBPREQ0_DCN_SURF0_TTU_CNTL0[p], REFCYC_PER_REQ_DELIVERY: d.per_request, QoS_LEVEL_FIXED: 8, QoS_RAMP_DISABLE: 0);
        put!(self, HUBPREQ0_DCN_SURF0_TTU_CNTL1[p], REFCYC_PER_REQ_DELIVERY_PRE: d.per_request);

        // The surface.
        put!(self, HUBP0_DCSURF_SURFACE_CONFIG[p], SURFACE_PIXEL_FORMAT: 8);
        set!(self, HUBP0_DCSURF_TILING_CONFIG[p], SW_MODE: 0, META_LINEAR: 0, PIPE_ALIGNED: 0);
        put!(self, HUBPREQ0_DCSURF_SURFACE_PITCH[p], PITCH: fb.pitch - 1);
        put!(self, HUBP0_DCSURF_PRI_VIEWPORT_START[p], PRI_VIEWPORT_X_START: x, PRI_VIEWPORT_Y_START: y);
        put!(self, HUBP0_DCSURF_PRI_VIEWPORT_DIMENSION[p], PRI_VIEWPORT_WIDTH: w, PRI_VIEWPORT_HEIGHT: h);
        put!(self, HUBP0_DCSURF_SEC_VIEWPORT_START[p], SEC_VIEWPORT_X_START: x, SEC_VIEWPORT_Y_START: y);
        put!(self, HUBP0_DCSURF_SEC_VIEWPORT_DIMENSION[p], SEC_VIEWPORT_WIDTH: w, SEC_VIEWPORT_HEIGHT: h);
        set!(self, HUBPREQ0_DCSURF_SURFACE_CONTROL[p], PRIMARY_SURFACE_DCC_EN: 0, SECONDARY_SURFACE_DCC_EN: 0, PRIMARY_SURFACE_TMZ: 0);
        put!(self, CURSOR0_0_CURSOR_CONTROL[p], CURSOR_ENABLE: 0);
        put!(self, CURSOR0_CURSOR_CONTROL[p], CURSOR_ENABLE: 0);
        set!(self, HUBPREQ0_DCSURF_FLIP_CONTROL[p], SURFACE_FLIP_TYPE: 0, SURFACE_UPDATE_LOCK: 0);
        put!(self, HUBPREQ0_VMID_SETTINGS_0[p], VMID: 0);

        // The DPP: as it comes, no scaling and no colour tables.
        put!(
            self,
            CNVC_CFG0_FORMAT_CONTROL[p],
            CNVC_BYPASS: 0,
            FORMAT_EXPANSION_MODE: 0,
            FORMAT_CNV16: 0,
            ALPHA_EN: 1,
            FORMAT_CROSSBAR_R: 0,
            FORMAT_CROSSBAR_G: 1,
            FORMAT_CROSSBAR_B: 2,
        );
        put!(self, CNVC_CFG0_CNVC_SURFACE_PIXEL_FORMAT[p], CNVC_SURFACE_PIXEL_FORMAT: 8);
        put!(self, CNVC_CFG0_PRE_DEALPHA[p], PRE_DEALPHA_EN: 0);
        put!(self, CNVC_CFG0_PRE_REALPHA[p], PRE_REALPHA_EN: 0);
        put!(self, CNVC_CFG0_PRE_CSC_MODE[p], PRE_CSC_MODE: 0);
        put!(self, CNVC_CFG0_PRE_DEGAM[p], PRE_DEGAM_MODE: 0);
        set!(self, CNVC_CUR0_CURSOR0_CONTROL[p], CUR0_ENABLE: 0);
        set!(self, CM0_CM_CONTROL[p], CM_BYPASS: 0, CM_BYPASS_EN: 0);
        set!(self, CM0_CM_IGAM_CONTROL[p], CM_IGAM_LUT_MODE: 0);
        set!(self, CM0_CM_RGAM_CONTROL[p], CM_RGAM_LUT_MODE: 0);
        set!(self, CM0_CM_OCSC_CONTROL[p], CM_OCSC_MODE: 0);
        set!(self, CM0_CM_ICSC_CONTROL[p], CM_ICSC_MODE: 0);
        set!(self, CM0_CM_DGAM_CONTROL[p], CM_DGAM_LUT_MODE: 0);
        set!(self, CM0_CM_POST_CSC_CONTROL[p], CM_POST_CSC_MODE: 0);
        set!(self, CM0_CM_GAMUT_REMAP_CONTROL[p], CM_GAMUT_REMAP_MODE: 0);
        set!(self, CM0_CM_GAMCOR_CONTROL[p], CM_GAMCOR_MODE: 0);
        set!(self, CM0_CM_BLNDGAM_CONTROL[p], CM_BLNDGAM_MODE: 0, CM_BLNDGAM_LUT_MODE: 0);
        set!(self, CM0_CM_SHAPER_CONTROL[p], CM_SHAPER_LUT_MODE: 0);
        set!(self, CM0_CM_3DLUT_MODE[p], CM_3DLUT_MODE: 0);
        put!(self, CM0_CM_HDR_MULT_COEF[p], CM_HDR_MULT_COEF: 0x1f000);
        put!(self, DSCL0_DSCL_AUTOCAL[p], AUTOCAL_MODE: 0);
        put!(self, DSCL0_DSCL_CONTROL[p], SCL_BOUNDARY_MODE: 0);
        // A picture smaller than the monitor's goes in the middle.
        put!(self, DSCL0_RECOUT_START[p], RECOUT_START_X: (t.h[0] - w) / 2, RECOUT_START_Y: (t.v[0] - h) / 2);
        put!(self, DSCL0_RECOUT_SIZE[p], RECOUT_WIDTH: w, RECOUT_HEIGHT: h);
        put!(self, DSCL0_MPC_SIZE[p], MPC_WIDTH: t.h[0], MPC_HEIGHT: t.v[0]);
        put!(self, DSCL0_OTG_H_BLANK[p], OTG_H_BLANK_START: c.h_blank.0, OTG_H_BLANK_END: c.h_blank.1);
        put!(self, DSCL0_OTG_V_BLANK[p], OTG_V_BLANK_START: c.v_blank.0, OTG_V_BLANK_END: c.v_blank.1);
        put!(self, DSCL0_SCL_MODE[p], DSCL_MODE: 6);
        set!(self, DSCL0_OBUF_MEM_PWR_CTRL[p], OBUF_MEM_PWR_FORCE: 0);

        // The blender: this pipe alone, on black.
        put!(self, MPCC0_MPCC_BG_R_CR[p], MPCC_BG_R_CR: 0);
        put!(self, MPCC0_MPCC_BG_G_Y[p], MPCC_BG_G_Y: 0);
        put!(self, MPCC0_MPCC_BG_B_CB[p], MPCC_BG_B_CB: 0);
        put!(self, MPCC0_MPCC_BOT_SEL[p], MPCC_BOT_SEL: 0xf);
        put!(
            self,
            MPCC0_MPCC_CONTROL[p],
            MPCC_MODE: 1,
            MPCC_ALPHA_BLND_MODE: 2,
            MPCC_BLND_ACTIVE_OVERLAP_ONLY: 0,
            MPCC_GLOBAL_ALPHA: 0xff,
            MPCC_GLOBAL_GAIN: 0xff,
            MPCC_BG_BPC: 4,
        );
        put!(self, MPCC0_MPCC_TOP_GAIN[p], MPCC_TOP_GAIN: 0x1f000);
        put!(self, MPCC0_MPCC_BOT_GAIN_INSIDE[p], MPCC_BOT_GAIN_INSIDE: 0x1f000);
        put!(self, MPCC0_MPCC_BOT_GAIN_OUTSIDE[p], MPCC_BOT_GAIN_OUTSIDE: 0x1f000);
        set!(self, MPCC_OGAM0_MPCC_OGAM_CONTROL[p], MPCC_OGAM_MODE: 0);
        set!(self, MPCC_OGAM0_MPCC_OGAM_MODE[p], MPCC_OGAM_MODE: 0);
        set!(self, MPCC_MCM0_MPCC_MCM_SHAPER_CONTROL[p], MPCC_MCM_SHAPER_LUT_MODE: 0);
        set!(self, MPCC_MCM0_MPCC_MCM_3DLUT_MODE[p], MPCC_MCM_3DLUT_MODE: 0);
        set!(self, MPCC_MCM0_MPCC_MCM_1DLUT_CONTROL[p], MPCC_MCM_1DLUT_MODE: 0);
        put!(self, MPCC0_MPCC_TOP_SEL[p], MPCC_TOP_SEL: p);
        put!(self, MPCC0_MPCC_OPP_ID[p], MPCC_OPP_ID: p);
        set!(self, MPCC0_MPCC_UPDATE_LOCK_SEL[p], MPCC_UPDATE_LOCK_SEL: p);
        set!(self, MPC_OUT0_CSC_MODE[p], MPC_OCSC_MODE: 0);
        set!(self, MPC_OUT0_MUX[p], MPC_OUT_MUX: p);

        // The low half of the address takes both, and with them the rest.
        put!(self, HUBPREQ0_DCSURF_PRIMARY_SURFACE_ADDRESS_HIGH[p], PRIMARY_SURFACE_ADDRESS_HIGH: fb.address >> 32);
        put!(self, HUBPREQ0_DCSURF_PRIMARY_SURFACE_ADDRESS[p], PRIMARY_SURFACE_ADDRESS: fb.address);
        set!(self, HUBP0_DCHUBP_CNTL[p], HUBP_BLANK_EN: 0, HUBP_TTU_DISABLE: 0);
    }

    fn lock(&mut self, p: usize, on: bool) {
        if self.old() {
            return self.dce_lock(p, on);
        }
        if on {
            set!(self, OTG0_OTG_GLOBAL_CONTROL0[p], OTG_MASTER_UPDATE_LOCK_SEL: p);
            set!(self, OTG0_OTG_GLOBAL_CONTROL2[p], OTG_MASTER_UPDATE_LOCK_SEL: p);
        }
        put!(self, OTG0_OTG_MASTER_UPDATE_LOCK[p], OTG_MASTER_UPDATE_LOCK: on);
        if on {
            wait!(self, OTG0_OTG_MASTER_UPDATE_LOCK[p], UPDATE_LOCK_STATUS == 1, 1000);
        }
    }

    // ------------------------------------------------------------------------
    // The timing

    fn program_timing(&mut self, p: usize, t: &Timing, dp: bool) {
        let c = counts(t, self.disp_khz);
        put!(self, OTG0_OTG_H_TOTAL[p], OTG_H_TOTAL: t.h[3] - 1);
        put!(self, OTG0_OTG_H_SYNC_A[p], OTG_H_SYNC_A_START: 0, OTG_H_SYNC_A_END: t.h[2] - t.h[1]);
        put!(self, OTG0_OTG_H_BLANK_START_END[p], OTG_H_BLANK_START: c.h_blank.0, OTG_H_BLANK_END: c.h_blank.1);
        set!(self, OTG0_OTG_H_SYNC_A_CNTL[p], OTG_H_SYNC_A_POL: !t.hsync_positive);
        put!(self, OTG0_OTG_V_TOTAL[p], OTG_V_TOTAL: t.v[3] - 1);
        put!(self, OTG0_OTG_V_TOTAL_MAX[p], OTG_V_TOTAL_MAX: t.v[3] - 1);
        put!(self, OTG0_OTG_V_TOTAL_MIN[p], OTG_V_TOTAL_MIN: t.v[3] - 1);
        set!(self, OTG0_OTG_V_TOTAL_CONTROL[p], OTG_V_TOTAL_MIN_SEL: 0, OTG_V_TOTAL_MAX_SEL: 0, OTG_FORCE_LOCK_ON_EVENT: 0);
        put!(self, OTG0_OTG_V_SYNC_A[p], OTG_V_SYNC_A_START: 0, OTG_V_SYNC_A_END: t.v[2] - t.v[1]);
        put!(self, OTG0_OTG_V_BLANK_START_END[p], OTG_V_BLANK_START: c.v_blank.0, OTG_V_BLANK_END: c.v_blank.1);
        set!(self, OTG0_OTG_V_SYNC_A_CNTL[p], OTG_V_SYNC_A_POL: !t.vsync_positive);
        set!(self, OTG0_OTG_INTERLACE_CONTROL[p], OTG_INTERLACE_ENABLE: 0);
        set!(self, OTG0_OTG_CONTROL[p], OTG_START_POINT_CNTL: dp, OTG_FIELD_NUMBER_CNTL: 0, OTG_OUT_MUX: 0);
        set!(self, OTG0_OTG_H_TIMING_CNTL[p], OTG_H_TIMING_DIV_MODE: 0, OTG_H_TIMING_DIV_MODE_MANUAL: 0, OTG_H_TIMING_DIV_BY2: 0);
        set!(self, VTG0_CONTROL[p], VTG0_ENABLE: 0);
        put!(self, OTG0_OTG_VSTARTUP_PARAM[p], VSTARTUP_START: c.startup);
        put!(self, OTG0_OTG_VUPDATE_PARAM[p], VUPDATE_OFFSET: c.update_offset, VUPDATE_WIDTH: c.update_width);
        put!(self, OTG0_OTG_VREADY_PARAM[p], VREADY_OFFSET: c.ready_offset);
        set!(self, VTG0_CONTROL[p], VTG0_VCOUNT_INIT: c.v_blank.0, VTG0_FP2: c.fp2);
        // One segment, from this pipe's output processor.
        set!(self, ODM0_OPTC_DATA_FORMAT_CONTROL[p], OPTC_DSC_MODE: 0);
        put!(
            self,
            ODM0_OPTC_DATA_SOURCE_SELECT[p],
            OPTC_SRC_SEL: p,
            OPTC_NUM_OF_INPUT_SEGMENT: 0,
            OPTC_SEG0_SRC_SEL: p,
            OPTC_SEG1_SRC_SEL: 0xf,
            OPTC_SEG2_SRC_SEL: 0xf,
            OPTC_SEG3_SRC_SEL: 0xf,
        );
        put!(self, ODM0_OPTC_MEMORY_CONFIG[p], OPTC_MEM_SEL: 0);
    }

    fn timing_clock(&mut self, p: usize, on: bool) {
        if on {
            set!(self, ODM0_OPTC_INPUT_CLOCK_CONTROL[p], OPTC_INPUT_CLK_EN: 1, OPTC_INPUT_CLK_GATE_DIS: 1);
            wait!(self, ODM0_OPTC_INPUT_CLOCK_CONTROL[p], OPTC_INPUT_CLK_ON == 1, 1000);
            set!(self, OTG0_OTG_CLOCK_CONTROL[p], OTG_CLOCK_EN: 1, OTG_CLOCK_GATE_DIS: 1);
            wait!(self, OTG0_OTG_CLOCK_CONTROL[p], OTG_CLOCK_ON == 1, 1000);
        } else {
            set!(self, OTG0_OTG_CLOCK_CONTROL[p], OTG_CLOCK_GATE_DIS: 0, OTG_CLOCK_EN: 0);
            set!(self, ODM0_OPTC_INPUT_CLOCK_CONTROL[p], OPTC_INPUT_CLK_GATE_DIS: 0, OPTC_INPUT_CLK_EN: 0);
        }
    }

    /// The output processor: 8 bits a colour, and black instead of the picture
    /// while `black`.
    fn output_processor(&mut self, p: usize, t: &Timing) {
        set!(self, OPP_PIPE0_OPP_PIPE_CONTROL[p], OPP_PIPE_CLOCK_EN: 1);
        set!(self, MPC_OUT0_MUX[p], MPC_OUT_RATE_CONTROL_DISABLE: 0, MPC_OUT_RATE_CONTROL: 0, MPC_OUT_FLOW_CONTROL_MODE: 0, MPC_OUT_FLOW_CONTROL_COUNT: 0);
        set!(self, FMT0_FMT_DYNAMIC_EXP_CNTL[p], FMT_DYNAMIC_EXP_EN: 1, FMT_DYNAMIC_EXP_MODE: 1);
        set!(self, FMT0_FMT_CONTROL[p], FMT_PIXEL_ENCODING: 0, FMT_SUBSAMPLING_MODE: 0, FMT_CBCR_BIT_REDUCTION_BYPASS: 0);
        put!(self, FMT0_FMT_BIT_DEPTH_CONTROL[p], FMT_TRUNCATE_EN: 1, FMT_TRUNCATE_MODE: 0, FMT_TRUNCATE_DEPTH: 1);
        put!(self, FMT0_FMT_CLAMP_CNTL[p], FMT_CLAMP_DATA_EN: 0, FMT_CLAMP_COLOR_FORMAT: 0);
        put!(self, DPG0_DPG_DIMENSIONS[p], DPG_ACTIVE_WIDTH: t.h[0], DPG_ACTIVE_HEIGHT: t.v[0]);
        put!(self, DPG0_DPG_COLOUR_R_CR[p], DPG_COLOUR0_R_CR: 0, DPG_COLOUR1_R_CR: 0);
        put!(self, DPG0_DPG_COLOUR_G_Y[p], DPG_COLOUR0_G_Y: 0, DPG_COLOUR1_G_Y: 0);
        put!(self, DPG0_DPG_COLOUR_B_CB[p], DPG_COLOUR0_B_CB: 0, DPG_COLOUR1_B_CB: 0);
        put!(self, OTG0_OTG_BLACK_COLOR[p], OTG_BLACK_COLOR_B_CB: 0, OTG_BLACK_COLOR_G_Y: 0, OTG_BLACK_COLOR_R_CR: 0);
        self.black(p, true);
    }

    /// Black instead of the picture: from the output processor, or on DCN 1.0
    /// from the timing generator.
    fn black(&mut self, p: usize, on: bool) {
        if self.old() {
            return self.dce_black(p, on);
        }
        if self.first() {
            set!(self, OTG0_OTG_BLANK_CONTROL[p], OTG_BLANK_DATA_EN: on, OTG_BLANK_DE_MODE: 0);
            set!(self, OTG0_OTG_DOUBLE_BUFFER_CONTROL[p], OTG_BLANK_DATA_DOUBLE_BUFFER_EN: 0);
        } else if on {
            put!(self, DPG0_DPG_CONTROL[p], DPG_EN: 1, DPG_MODE: SOLID);
        } else {
            put!(self, DPG0_DPG_CONTROL[p], DPG_EN: 0);
        }
    }

    fn start_timing(&mut self, p: usize) {
        set!(self, VTG0_CONTROL[p], VTG0_ENABLE: 1);
        set!(self, ODM0_OPTC_INPUT_GLOBAL_CONTROL[p], OPTC_UNDERFLOW_CLEAR: 1);
        let point = if self.recent() { 2 } else { 3 };
        set!(self, OTG0_OTG_CONTROL[p], OTG_DISABLE_POINT_CNTL: point, OTG_MASTER_EN: 1);
    }

    fn stop_timing(&mut self, p: usize) {
        if self.old() {
            return self.dce_stop(p);
        }
        if self.v.name >= "3.2" {
            set!(self, ODM0_OPTC_DATA_SOURCE_SELECT[p], OPTC_SEG0_SRC_SEL: 0xf, OPTC_SEG1_SRC_SEL: 0xf, OPTC_SEG2_SRC_SEL: 0xf, OPTC_SEG3_SRC_SEL: 0xf, OPTC_NUM_OF_INPUT_SEGMENT: 0);
            set!(self, ODM0_OPTC_MEMORY_CONFIG[p], OPTC_MEM_SEL: 0);
        }
        let point = if self.recent() { 2 } else { 3 };
        set!(self, OTG0_OTG_CONTROL[p], OTG_DISABLE_POINT_CNTL: point, OTG_MASTER_EN: 0);
        set!(self, VTG0_CONTROL[p], VTG0_ENABLE: 0);
        if !wait!(self, OTG0_OTG_CLOCK_CONTROL[p], OTG_BUSY == 0, 100_000) {
            self.note(format!("timing generator {p} does not stop"));
        }
        self.timing_clock(p, false);
    }

    // ------------------------------------------------------------------------
    // Layouts

    /// The outputs the firmware lights.
    fn firmware_outputs(&mut self) -> Vec<usize> {
        (0..self.outs.len())
            .filter(|&o| {
                let phy = self.outs[o].phy;
                self.link_state(phy).0
                    && (0..TIMERS).any(|p| self.feeds(p, phy))
            })
            .collect()
    }

    fn runs(&mut self, p: usize) -> bool {
        get!(self, OTG0_OTG_CONTROL[p], OTG_MASTER_EN) == 1 || get!(self, CRTC0_CRTC_CONTROL[p], CRTC_MASTER_EN) == 1
    }

    /// Whether timing generator `p` runs and transmitter `phy` sends it.
    fn feeds(&mut self, p: usize, phy: usize) -> bool {
        if !self.runs(p) {
            return false;
        }
        let fronts = get!(self, DIG0_DIG_BE_CNTL[phy], DIG_FE_SOURCE_SELECT);
        (0..7).any(|f| fronts >> f & 1 == 1 && has!(self, DIG0_DIG_FE_CNTL[f]) && get!(self, DIG0_DIG_FE_CNTL[f], DIG_SOURCE_SELECT) == p as u32)
    }

    /// Everything off, whoever lit it: the engine is ours from here on.
    pub(crate) fn take_over(&mut self) {
        if self.split() {
            // The clocks stop by themselves when nobody wants them, but for
            // the transmitters' and those of what this driver never uses.
            wr!(self, DCCG_GATE_DISABLE_CNTL[0], 0);
            put!(
                self,
                DCCG_GATE_DISABLE_CNTL2[0],
                PHYASYMCLK_ROOT_GATE_DISABLE: 1,
                PHYBSYMCLK_ROOT_GATE_DISABLE: 1,
                PHYCSYMCLK_ROOT_GATE_DISABLE: 1,
                PHYDSYMCLK_ROOT_GATE_DISABLE: 1,
                PHYESYMCLK_ROOT_GATE_DISABLE: 1,
            );
            wr!(self, DCCG_GATE_DISABLE_CNTL5[0], !0);
            for p in 0..4 {
                nth!(self, DCCG_GATE_DISABLE_CNTL5[0], DTBCLK_P0_GATE_DISABLE << p, 0);
                nth!(self, DCCG_GATE_DISABLE_CNTL5[0], DPSTREAMCLK0_GATE_DISABLE << 2 * p, 0);
            }
        }
        let phys = self.v.regs[regs::DIG0_DIG_BE_CNTL::REG].len();
        let on: Vec<usize> = (0..phys).filter(|&n| has!(self, DIG0_DIG_BE_EN_CNTL[n]) && self.link_state(n).0).collect();
        for &n in &on {
            let fronts = get!(self, DIG0_DIG_BE_CNTL[n], DIG_FE_SOURCE_SELECT);
            if matches!(self.link_state(n).1, 0 | 5) {
                for f in (0..phys).filter(|f| fronts >> f & 1 == 1) {
                    self.dp_blank(f);
                }
            }
        }
        for p in 0..TIMERS {
            if self.runs(p) {
                self.stop_timing(p);
            }
        }
        for &n in &on {
            let fronts = get!(self, DIG0_DIG_BE_CNTL[n], DIG_FE_SOURCE_SELECT);
            match self.outs.iter().position(|o| o.phy == n && o.behind.is_none()) {
                Some(o) => self.port_off(o),
                None => self.link_enable(n, false),
            }
            set!(self, DIG0_DIG_BE_CNTL[n], DIG_FE_SOURCE_SELECT: 0);
            for f in (0..phys).filter(|f| fronts >> f & 1 == 1) {
                self.front_off(f);
            }
        }
        if self.older() {
            self.dce_gate(0, 7);
        }
        for p in self.pipes.clone() {
            self.power_pipe(p);
            self.stop_pipe(p);
        }
        self.share_buffer();
        // What the hub thinks video memory is (the firmware's, normally).
        if self.old() {
            // No other window into the memory.
            set!(self, DCHUB_AGP_BASE[0], AGP_BASE: 0);
            set!(self, DCHUB_AGP_BOT[0], AGP_BOT: 0x3_ffff);
            set!(self, DCHUB_AGP_TOP[0], AGP_TOP: 0);
        }
        put!(self, DCN_VM_FB_LOCATION_BASE[0], FB_BASE: self.memory.start >> 24);
        put!(self, DCN_VM_FB_LOCATION_TOP[0], FB_TOP: self.memory.end >> 24);
        put!(self, DCN_VM_FB_OFFSET[0], FB_OFFSET: self.memory.offset >> 24);
        self.firmware = None;
    }

    /// The layout is the firmware's own picture, which still stands.
    pub fn is_firmware(&self, heads: &[Head]) -> bool {
        self.firmware.as_ref().is_some_and(|f| f.len() == heads.len() && heads.iter().all(|h| f.contains(&(h.0 as usize))))
    }

    /// The outputs the firmware's picture is on, while it stands.
    pub fn firmware_heads(&self) -> Option<&[usize]> {
        self.firmware.as_deref()
    }

    /// Shows `fb` on the monitors as `heads` say. An error means that none of
    /// them shows a picture.
    pub fn show(&mut self, heads: &[Head], fb: &Surface) -> Result<(), String> {
        let mut want: Vec<(Head, Timing)> = Vec::new();
        for h in heads {
            let t = self.timings(h.0 as usize, h.3, h.4).first().copied();
            let Some(t) = t.filter(|t| h.3 != 0 && h.4 != 0 && h.3 <= t.h[0] && h.4 <= t.v[0]) else {
                return Err(format!("output {} cannot show {}x{}", h.0, h.3, h.4));
            };
            want.push((*h, t));
        }
        if want.len() > self.pipes.len() {
            return Err(String::from("more monitors than pipes"));
        }
        if self.firmware.is_some() || self.lit.is_empty() {
            self.take_over();
        }
        for l in self.lit.clone() {
            if !want.iter().any(|(h, t)| h.0 as usize == l.output && *t == l.timing) {
                self.dark(l.output);
            }
        }
        let mut why = String::from("nothing to show");
        for (h, t) in &want {
            let output = h.0 as usize;
            if !self.lit.iter().any(|l| l.output == output) {
                let pipe = self.pipes.iter().copied().find(|p| !self.lit.iter().any(|l| l.pipe == *p));
                let Some(pipe) = pipe else { continue };
                if let Err(e) = self.light(output, pipe, *t) {
                    why = format!("{}: {e}", self.outs[output].name());
                    self.note(why.clone());
                    continue;
                }
            }
            let Some(l) = self.lit.iter().find(|l| l.output == output).copied() else { continue };
            self.lock(l.pipe, true);
            self.plane(l.pipe, &l.timing, fb, (h.1, h.2, h.3, h.4));
            self.lock(l.pipe, false);
            self.frames(l.pipe, 2);
            self.black(l.pipe, false);
            if get!(self, ODM0_OPTC_INPUT_GLOBAL_CONTROL[l.pipe], OPTC_UNDERFLOW_OCCURRED_STATUS) == 1 {
                self.note(format!("pipe {} ran out of pixels while starting", l.pipe));
                set!(self, ODM0_OPTC_INPUT_GLOBAL_CONTROL[l.pipe], OPTC_UNDERFLOW_CLEAR: 1);
            }
        }
        if self.lit.is_empty() {
            return Err(why);
        }
        Ok(())
    }

    fn light(&mut self, output: usize, p: usize, t: Timing) -> Result<(), String> {
        let sink = self.outs[output].sink.clone().ok_or("no monitor")?;
        let phy = self.outs[output].phy;
        let dp = matches!(sink, Sink::Dp(_));
        self.outs[output].front = self.free_front(output).ok_or("no front end is free")?;
        self.power_pipe(p);
        self.timing_clock(p, true);
        self.pixel_clock(output, p, &t, dp)?;
        if self.old() {
            self.dce_timing(p, &t)?;
        } else {
            self.program_timing(p, &t, dp);
        }
        self.output_processor(p, &t);
        if self.old() {
            self.dce_start(p)?;
        } else {
            self.start_timing(p);
        }
        self.front_end(output, p, &t);
        self.sound_ready(output, &t);
        self.lit.push(Lit { output, pipe: p, timing: t });
        if let Err(e) = self.link_up(output, &t) {
            self.dark(output);
            return Err(e);
        }
        self.sound_on(output);
        self.note(format!(
            "{}: {}x{} at {} Hz, {} kHz, pipe {p}, transmitter {}",
            self.outs[output].name(),
            t.h[0],
            t.v[0],
            t.refresh(),
            t.clock_khz,
            (b'A' + phy as u8) as char
        ));
        Ok(())
    }

    /// Turns an output of ours off.
    pub(crate) fn dark(&mut self, output: usize) {
        let Some(k) = self.lit.iter().position(|l| l.output == output) else { return };
        let l = self.lit.remove(k);
        self.sound_off(output);
        let (phy, front) = (self.outs[output].phy, self.outs[output].front);
        if matches!(self.outs[output].sink, Some(Sink::Dp(_))) || self.link_state(phy).1 == 0 {
            self.dp_blank(front);
        }
        let last = self.hub_leave(output);
        self.black(l.pipe, true);
        self.stop_pipe(l.pipe);
        self.stop_timing(l.pipe);
        if last {
            self.port_off(output);
        }
        self.front_off(front);
        set!(self, OTG0_PIXEL_RATE_CNTL[l.pipe], DP_DTO0_ENABLE: 0);
        set!(self, OPP_PIPE0_OPP_PIPE_CONTROL[l.pipe], OPP_PIPE_CLOCK_EN: 0);
    }
}
