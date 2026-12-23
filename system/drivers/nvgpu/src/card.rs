//! The monitors of a card: which connectors there are, what hangs on them,
//! and the way from the kernel's layout to lit outputs. `nvd`
//! and `evo` drive the display engines themselves.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::bus::{Aux, Gpios, I2c, PANEL_POWER};
use crate::dp::{Link, Sink, Training};
use crate::hub::{Behind, Trunk};
use crate::init::{self, Target};
use crate::evo::Evo;
use crate::monitor::{self, Monitor, Timing};
use crate::nvd::Nvd;
use crate::regs::{vram_size, Chip, Regs};
use crate::sor::{self, link_of, route, routed, Sor};
use crate::vbios::{Bios, OutKind, Output};

/// An output's part of the picture: output, x, y, width, height.
pub type Head = (u32, u32, u32, u32, u32);

/// The picture: its place in video memory, its line length in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    pub address: u64,
    pub pitch: u32,
    pub height: u32,
}

/// What a head needs to know to turn on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub head: u8,
    pub sor: u8,
    pub proto: u8,
    /// The heads that feed the same output resource already (a bit each).
    pub beside: u8,
    /// The output's number in the video BIOS.
    pub output: u8,
    pub timing: Timing,
    pub dp: Option<Link>,
    pub six_bits: bool,
}

impl Setup {
    /// What the output resource is told when `heads` feed it.
    pub fn control(&self, heads: u8) -> u32 {
        if heads == 0 { 0 } else { (self.proto as u32) << 8 | heads as u32 }
    }
}

/// What every part of the driver works with.
pub struct Card<R: Regs> {
    pub r: R,
    pub chip: Chip,
    pub bios: Bios,
    pub gpios: Gpios,
    pub(crate) outs: Vec<Output>,
    /// The output each SOR drives.
    using: [Cell<Option<u8>>; 8],
    notes: RefCell<Vec<String>>,
}

impl<R: Regs> Card<R> {
    pub fn note(&self, what: String) {
        let mut n = self.notes.borrow_mut();
        // A broken card must not fill the memory.
        if n.len() < 32 {
            n.push(what);
        }
    }
    pub fn driven(&self, sor: u8) -> Option<Output> {
        self.using[sor as usize & 7].get().map(|o| self.outs[o as usize])
    }
    /// The AUX channel of an output.
    pub(crate) fn aux(&self, output: u8) -> Option<Aux<'_, R>> {
        Aux::open(&self.r, self.chip, &self.bios.wires(self.outs[output as usize].i2c))
    }
    /// Runs a script of the video BIOS.
    pub fn script(&self, target: Target, start: usize) {
        if let Err(e) = init::run(&self.r, self.chip, &self.bios, &self.gpios, target, start) {
            self.note(format!("script {start:#x}: {e}"));
        }
    }
}

/// A monitor and the output that reaches it.
pub(crate) struct Found {
    pub output: u8,
    pub monitor: Monitor,
    /// It answers over DisplayPort.
    pub sink: Option<Sink>,
    pub six_bits: bool,
}

/// A connector.
#[derive(Default)]
pub(crate) struct Port {
    index: u8,
    kind: u8,
    pub panel: bool,
    pub outputs: Vec<u8>,
    /// The function of its hotplug line.
    hpd: Option<u8>,
    pub found: Option<Found>,
    /// The hub plugged into it, or the one it is behind of.
    pub trunk: Option<Trunk>,
    pub behind: Option<Behind>,
    /// How many monitors its adapter counts, and did at the last look.
    pub sinks: Option<u8>,
    pub seen: Option<u8>,
}

impl Port {
    /// A connector for something behind this one.
    pub fn hanging(&self) -> Port {
        Port { index: self.index, kind: self.kind, outputs: self.outputs.clone(), ..Port::default() }
    }
    pub fn name(&self) -> String {
        let what = match self.kind {
            0x30..=0x33 => "DVI",
            0x38 | 0x39 | 0x3a => "DVI",
            0x40 | 0x41 => "LVDS",
            0x46 | 0x48 => "DisplayPort",
            0x47 => "panel",
            0x60..=0x64 => "HDMI",
            0x71 => "USB-C",
            _ => "connector",
        };
        match &self.behind {
            Some(b) => format!("{what} {} ({})", self.index, b.place.name()),
            None => format!("{what} {}", self.index),
        }
    }
}

/// The two kinds of display engine.
enum Engine {
    Nvd(Nvd),
    Evo(Evo),
}

macro_rules! either {
    ($e:expr, $x:ident => $what:expr) => {
        match $e {
            Engine::Nvd($x) => $what,
            Engine::Evo($x) => $what,
        }
    };
}

type Area = (u32, u32, u32, u32);

impl Engine {
    fn new<R: Regs>(c: &Card<R>, mem: u64, vram: u64) -> Result<Engine, String> {
        if c.chip.volta() { Nvd::new(c, mem, vram).map(Engine::Nvd) } else { Evo::new(c, mem, vram).map(Engine::Evo) }
    }
    fn heads(&self) -> u8 {
        either!(self, x => x.heads)
    }
    fn sors(&self) -> u8 {
        either!(self, x => x.sors)
    }
    fn lit<R: Regs>(&self, r: &R) -> Vec<(u8, u8, u8)> {
        either!(self, x => x.lit(r))
    }
    fn take_over<R: Regs>(&mut self, c: &Card<R>) -> Result<(), String> {
        either!(self, x => x.take_over(c))
    }
    fn stop<R: Regs>(&self, r: &R) {
        either!(self, x => x.stop(r))
    }
    fn off<R: Regs>(&mut self, c: &Card<R>, s: &Setup, rest: u8) -> Result<(), String> {
        either!(self, x => x.off(c, s, rest))
    }
    fn on<R: Regs>(&mut self, c: &Card<R>, s: &Setup, area: Area, fb: &Surface) -> Result<(), String> {
        either!(self, x => x.on(c, s, area, fb))
    }
    fn plane<R: Regs>(&mut self, c: &Card<R>, s: &Setup, area: Area, fb: &Surface) -> Result<(), String> {
        either!(self, x => x.plane(c, s, area, fb))
    }
    fn service<R: Regs>(&mut self, c: &Card<R>) {
        either!(self, x => x.service(c))
    }
}

#[derive(Clone)]
struct Lit {
    port: usize,
    setup: Setup,
}

pub struct Display<R: Regs> {
    pub c: Card<R>,
    engine: Engine,
    pub(crate) ports: Vec<Port>,
    lit: Vec<Lit>,
    /// The connectors the firmware lit, until the driver takes over.
    pub(crate) firmware: Option<Vec<usize>>,
    /// The output resources that carry sound.
    sound: u8,
}

const HOTPLUG: [u8; 7] = [0x07, 0x08, 0x51, 0x52, 0x5e, 0x5f, 0x60];

impl<R: Regs> Display<R> {
    /// `mem` is where in video memory the engine may keep `nvd::ROOM` bytes.
    pub fn new(r: R, chip: Chip, bios: Bios, mem: u64) -> Result<Display<R>, String> {
        if !chip.display() {
            return Err(String::from("this chip's display engine is not one the driver knows"));
        }
        let vram = vram_size(&r, chip);
        if vram < mem + crate::nvd::ROOM {
            return Err(format!("video memory is not set up ({vram:#x} bytes)"));
        }
        let gpios = Gpios::new(&bios, chip);
        // Only digital outputs of this card; older chips had others.
        let outs: Vec<Output> = bios.outputs();
        let c = Card { r, chip, bios, gpios, outs, using: Default::default(), notes: RefCell::new(Vec::new()) };
        let engine = Engine::new(&c, mem, vram)?;
        let mut ports: Vec<Port> = Vec::new();
        for (i, o) in c.outs.iter().enumerate() {
            if !matches!(o.kind, OutKind::Tmds | OutKind::Dp) || o.location != 0 || o.or == 0 || o.link == 0 || i >= 32 {
                continue;
            }
            if let Some(p) = ports.iter_mut().find(|p| p.index == o.connector) {
                p.outputs.push(i as u8);
                continue;
            }
            let conn = c.bios.connector(o.connector).unwrap_or_default();
            let line = HOTPLUG.get(conn.hpd.trailing_zeros() as usize).copied();
            ports.push(Port {
                index: o.connector,
                kind: conn.kind,
                panel: conn.panel(),
                outputs: vec![i as u8],
                hpd: line.filter(|&f| c.gpios.find(f).is_some()),
                ..Port::default()
            });
        }
        if ports.is_empty() {
            return Err(String::from("the video BIOS names no digital output"));
        }
        let mut on = Vec::new();
        for (_, sor, proto) in engine.lit(&c.r) {
            let at = c.outs.iter().position(|o| {
                let dp = proto >= sor::DP_A;
                o.kind == if dp { OutKind::Dp } else { OutKind::Tmds } && routed(&c.r, c.chip, o).is_some_and(|(s, l)| s == sor && l & link_of(proto) != 0)
            });
            if let Some(o) = at {
                c.using[sor as usize].set(Some(o as u8));
                on.extend(ports.iter().position(|p| p.outputs.contains(&(o as u8))));
            }
        }
        sor::show_sound_card(&c.r);
        let sound = sor::with_sound(&c.r, chip);
        let mut d = Display { c, engine, ports, lit: Vec::new(), firmware: Some(on), sound };
        for p in 0..d.ports.len() {
            d.look(p);
        }
        for port in &d.ports {
            if let Some(f) = &port.found {
                let t = f.monitor.preferred();
                let how = if f.sink.is_some() { "DisplayPort" } else if f.monitor.hdmi { "HDMI" } else { "DVI" };
                d.c.note(format!("{}: {}x{} at {} Hz over {how}", port.name(), t.width(), t.height(), t.refresh()));
            }
        }
        Ok(d)
    }

    pub fn notes(&mut self) -> Vec<String> {
        core::mem::take(self.c.notes.get_mut())
    }

    // ------------------------------------------------------------------------
    // Finding monitors

    pub(crate) fn plugged(&self, p: usize) -> bool {
        let port = &self.ports[p];
        port.panel || port.hpd.is_none_or(|f| self.c.gpios.get(&self.c.r, f) != Some(false))
    }

    /// Finds out what is on `p`.
    pub(crate) fn look(&mut self, p: usize) {
        self.ports[p].found = if self.hub_start(p) { None } else { self.detect(p) };
    }

    fn detect(&self, p: usize) -> Option<Found> {
        let (c, port) = (&self.c, &self.ports[p]);
        if !self.plugged(p) {
            return None;
        }
        if port.panel && c.gpios.get(&c.r, PANEL_POWER) == Some(false) {
            c.gpios.set(&c.r, PANEL_POWER, true);
            c.r.delay_us(300_000);
        }
        let of = |kind: OutKind| port.outputs.iter().copied().filter(move |&o| c.outs[o as usize].kind == kind);
        for output in of(OutKind::Dp) {
            let o = &c.outs[output as usize];
            let Some(aux) = c.aux(output) else { continue };
            let Some(sink) = Sink::read(&aux, o.dp_bw, o.dp_lanes, port.panel).filter(|s| port.panel || !s.absent(&aux)) else { continue };
            let e = edid(|at, into| aux.i2c(0x50, &[at], into));
            let six_bits = port.panel && e.as_ref().is_some_and(|e| e[20] & 0xf0 == 0x90);
            let monitor = e.and_then(|e| monitor::parse_edid(&e)).unwrap_or_else(Monitor::unknown);
            return Some(Found { output, monitor, sink: Some(sink), six_bits });
        }
        for output in of(OutKind::Tmds) {
            let Some(i2c) = I2c::open(&c.r, c.chip, &c.bios.wires(c.outs[output as usize].i2c)) else { continue };
            let monitor = edid(|at, into| i2c.transfer(0x50, &[at], into)).and_then(|e| monitor::parse_edid(&e));
            // Without a hotplug line, silence means nobody is there.
            let known = port.hpd.is_some() && of(OutKind::Dp).next().is_none();
            if let Some(monitor) = monitor.or_else(|| known.then(Monitor::unknown)) {
                return Some(Found { output, monitor, sink: None, six_bits: false });
            }
        }
        None
    }

    /// The timings a connector can show of at least this size, best first.
    pub(crate) fn timings(&self, p: usize, w: u32, h: u32) -> Vec<Timing> {
        let Some(f) = self.ports.get(p).and_then(|p| p.found.as_ref()) else { return Vec::new() };
        let m = &f.monitor;
        let max = match &f.sink {
            Some(s) => s.max_khz(),
            None => {
                let max = match self.c.outs[f.output as usize].link {
                    _ if m.hdmi && !self.c.chip.maxwell2() => 297_000,
                    _ if m.hdmi && m.scrambling => 600_000,
                    _ if m.hdmi => 340_000,
                    3 => 330_000,
                    _ => 165_000,
                };
                if m.max_tmds_khz != 0 { max.min(m.max_tmds_khz.max(165_000)) } else { max }
            }
        };
        let fits = |t: &&Timing| t.h[0] >= w && t.v[0] >= h && t.h[3] < 1 << 15 && t.v[3] < 1 << 15 && t.clock_khz <= max && self.hub_can(p, t.clock_khz);
        m.timings.iter().filter(fits).copied().collect()
    }

    /// Each connector's best size, if a monitor is there.
    pub fn outputs(&self) -> Vec<Option<(u32, u32)>> {
        (0..self.ports.len()).map(|p| self.timings(p, 0, 0).first().map(|t| (t.h[0], t.v[0]))).collect()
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
        let mut out = sizes.clone();
        out.extend(USUAL.iter().filter(|u| sizes.iter().any(|s| u.0 <= s.0 && u.1 <= s.1)));
        out.retain(|m| m.0 >= 640 && m.1 >= 480);
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Looks for monitors that came or went; true if the layout must change.
    pub fn poll(&mut self) -> bool {
        if self.firmware.is_none() {
            self.engine.service(&self.c);
        }
        let mut changed = false;
        for p in 0..self.ports.len() {
            if self.ports[p].panel || self.ports[p].hpd.is_none() {
                continue;
            }
            let known = |d: &Self| d.ports[p].found.is_some() || d.ports[p].trunk.is_some();
            let there = self.plugged(p);
            if there != known(self) {
                if there {
                    self.look(p);
                    if !known(self) {
                        continue;
                    }
                } else {
                    self.hub_stop(p);
                    self.dark(p);
                    self.ports[p].found = None;
                }
                self.c.note(format!("{}: monitor {}", self.ports[p].name(), if there { "plugged in" } else { "gone" }));
                changed = true;
            } else if self.link_lost(p) {
                self.c.note(format!("{}: the link was lost", self.ports[p].name()));
                self.dark(p);
                changed = true;
            } else {
                changed |= self.hub_news(p);
            }
        }
        changed
    }

    fn link_lost(&self, p: usize) -> bool {
        let Some(link) = self.lit.iter().find(|l| l.port == p).and_then(|l| l.setup.dp) else { return false };
        let Some(f) = &self.ports[p].found else { return false };
        let mut st = [0u8; 3];
        self.c.aux(f.output).is_some_and(|a| a.read(0x202, &mut st)) && !link.holds(&st)
    }

    // ------------------------------------------------------------------------
    // Showing

    pub fn firmware_heads(&self) -> Option<&[usize]> {
        self.firmware.as_deref()
    }

    /// Whether these outputs are what the firmware shows.
    pub fn is_firmware(&self, heads: &[Head]) -> bool {
        self.firmware.as_ref().is_some_and(|f| f.len() == heads.len() && heads.iter().all(|h| f.contains(&(h.0 as usize))))
    }

    /// Lights exactly these outputs, each with its part of the picture.
    pub fn show(&mut self, heads: &[Head], fb: &Surface) -> Result<(), String> {
        let mut want: Vec<(Head, Timing)> = Vec::new();
        for h in heads {
            let list = self.timings(h.0 as usize, h.3, h.4);
            // The very size if the monitor has it, or the best one, scaled.
            let t = list.iter().find(|t| (t.h[0], t.v[0]) == (h.3, h.4)).or(list.first()).copied();
            let Some(t) = t.filter(|_| h.3 != 0 && h.4 != 0) else {
                return Err(format!("output {} cannot show {}x{}", h.0, h.3, h.4));
            };
            want.push((*h, t));
        }
        if want.len() > self.engine.heads().count_ones() as usize {
            return Err(String::from("more monitors than heads"));
        }
        if self.firmware.is_some() {
            self.take_over()?;
        }
        for l in self.lit.clone() {
            if !want.iter().any(|(h, t)| h.0 as usize == l.port && *t == l.setup.timing) {
                self.dark(l.port);
            }
        }
        let mut why = String::from("nothing to show");
        for (h, t) in &want {
            let (p, area) = (h.0 as usize, (h.1, h.2, h.3, h.4));
            let done = match self.lit.iter().find(|l| l.port == p) {
                Some(l) => self.engine.plane(&self.c, &l.setup, area, fb),
                None => self.light(p, *t, area, fb),
            };
            if let Err(e) = done {
                why = format!("{}: {e}", self.ports[p].name());
                self.c.note(why.clone());
                self.dark(p);
            }
        }
        if self.lit.is_empty() { Err(why) } else { Ok(()) }
    }

    pub(crate) fn take_over(&mut self) -> Result<(), String> {
        let c = &self.c;
        let before = self.engine.lit(&c.r);
        self.firmware = None;
        if let Err(e) = self.engine.take_over(c) {
            self.engine.stop(&c.r);
            return Err(e);
        }
        for (head, id, proto) in before {
            self.release(head, id, proto, false);
        }
        for id in (0..8).filter(|s| self.engine.sors() & 1 << s != 0) {
            if !(Sor { r: &self.c.r, chip: self.c.chip, id, link: 1 }).power() {
                self.c.note(format!("output resource {id} does not wake up"));
            }
        }
        for o in &self.c.outs {
            if matches!(o.kind, OutKind::Tmds | OutKind::Dp) && o.location == 0 && o.or != 0 {
                route(&self.c.r, self.c.chip, o, None);
            }
        }
        Ok(())
    }

    /// Puts an output to sleep after its head went off. A hub stays awake:
    /// it has news to tell.
    fn release(&self, head: u8, id: u8, proto: u8, hub: bool) {
        let c = &self.c;
        sor::hdmi_off(&c.r, c.chip, head);
        let Some(out) = c.driven(id) else { return };
        if proto >= sor::DP_A {
            let s = c.bios.dp(&out).map_or(0, |d| d.script[4]);
            if s != 0 {
                c.script(Target { out, or: id, link: link_of(proto), head }, s as usize);
            }
            if let Some(a) = Aux::open(&c.r, c.chip, &c.bios.wires(out.i2c)).filter(|_| !hub) {
                a.write(0x600, &[2]);
            }
        }
        route(&c.r, c.chip, &out, None);
        c.using[id as usize & 7].set(None);
    }

    /// Turns a connector off.
    pub(crate) fn dark(&mut self, p: usize) {
        let Some(i) = self.lit.iter().position(|l| l.port == p) else { return };
        let s = self.lit.remove(i).setup;
        if self.sound & 1 << s.sor != 0 {
            sor::sound_off(&self.c.r, self.c.chip, s.head, s.sor, s.dp.is_some());
        }
        self.hub_leave(p);
        // Monitors behind a hub share the output resource.
        let rest = self.on_sor(s.sor);
        if let Err(e) = self.engine.off(&self.c, &s, rest) {
            self.c.note(e);
        }
        self.hub_left(p);
        if rest == 0 {
            self.release(s.head, s.sor, s.proto, self.ports[p].behind.is_some());
        }
    }

    /// The heads that feed an output resource.
    fn on_sor(&self, sor: u8) -> u8 {
        self.lit.iter().filter(|l| l.setup.sor == sor).fold(0, |m, l| m | 1 << l.setup.head)
    }

    fn light(&mut self, p: usize, timing: Timing, area: (u32, u32, u32, u32), fb: &Surface) -> Result<(), String> {
        let c = &self.c;
        let f = self.ports[p].found.as_ref().ok_or("no monitor")?;
        let root = self.ports[p].behind.map(|b| b.root);
        // The link to its hub that runs already.
        let up = self.hub_runs(p).zip(self.lit.iter().find(|l| root.is_some() && self.ports[l.port].behind.map(|b| b.root) == root));
        let out = c.outs[f.output as usize];
        let free = |mask: u8, used: &dyn Fn(&Lit) -> u8| (0..8u8).find(|i| mask & 1 << i != 0 && !self.lit.iter().any(|l| used(l) == *i));
        let heads = self.engine.heads() & out.heads;
        let head = free(heads, &|l| l.setup.head).ok_or("no free head reaches it")?;
        // A panel's backlight belongs to one output resource, which the
        // others leave alone; older chips have all of them wired like that.
        let own = |o: &Output| 1u8.checked_shl(o.or.trailing_zeros()).unwrap_or(0);
        let sors = if self.ports[p].panel || !c.chip.maxwell2() {
            own(&out)
        } else {
            let panels = self.ports.iter().filter(|p| p.panel).flat_map(|p| &p.outputs);
            !panels.fold(0, |m, &o| m | own(&c.outs[o as usize]))
        };
        // Those that carry sound are for the monitors that play it.
        let eld = &f.monitor.eld;
        let (sors, loud) = (self.engine.sors() & sors, if eld.is_empty() && !self.hub_plays(p) { !self.sound } else { self.sound });
        let own = || free(sors & loud, &|l| l.setup.sor).or_else(|| free(sors, &|l| l.setup.sor));
        let id = up.map(|(_, l)| l.setup.sor).or_else(own).ok_or("no free output resource")?;
        let eld = if self.sound & 1 << id != 0 { eld.clone() } else { Vec::new() };
        c.using[id as usize].set(Some(f.output));
        let link = if out.link & 1 != 0 { 1 } else { 2 };
        if up.is_none() {
            route(&c.r, c.chip, &out, Some((id, link)));
        }
        let mut setup = Setup { head, sor: id, proto: 0, beside: self.on_sor(id), output: f.output, timing, dp: None, six_bits: f.six_bits };
        if let Some(sink) = &f.sink {
            setup.proto = if link == 1 { sor::DP_A } else { sor::DP_B };
            let run = || self.train(&out, id, link, head, sink, timing.clock_khz, root.is_some());
            let Some(l) = up.map(|u| u.0).or_else(run) else {
                self.release(head, id, setup.proto, root.is_some());
                return Err(String::from("the DisplayPort link does not come up"));
            };
            setup.dp = Some(l);
        } else {
            let dual = out.link == 3 && !f.monitor.hdmi && timing.clock_khz > 165_000;
            setup.proto = match link {
                _ if dual => sor::TMDS_DUAL,
                1 => sor::TMDS_A,
                _ => sor::TMDS_B,
            };
            let fast = timing.clock_khz > 340_000;
            let wires = f.monitor.scrambling.then(|| c.bios.wires(out.i2c));
            if let Some(i2c) = wires.and_then(|w| I2c::open(&c.r, c.chip, &w)) {
                let mut old = [0u8];
                if i2c.transfer(0x54, &[0x20], &mut old) {
                    i2c.transfer(0x54, &[0x20, old[0] & !3 | if fast { 3 } else { 0 }], &mut []);
                }
            }
            Sor { r: &c.r, chip: c.chip, id, link }.scdc(fast, fast);
            if f.monitor.hdmi {
                sor::hdmi_on(&c.r, c.chip, head, &timing, f.monitor.selectable_range);
            } else {
                sor::hdmi_off(&c.r, c.chip, head);
            }
        }
        self.lit.push(Lit { port: p, setup });
        if let Some(l) = setup.dp {
            self.hub_join(p, head, timing.clock_khz, l)?;
        }
        self.engine.on(&self.c, &setup, area, fb)?;
        self.hub_joined(p)?;
        if !eld.is_empty() {
            sor::sound_on(&self.c.r, self.c.chip, head, id, setup.dp.is_some(), &eld);
        }
        Ok(())
    }

    fn train(&self, out: &Output, id: u8, link: u8, head: u8, sink: &Sink, khz: u32, streams: bool) -> Option<Link> {
        let c = &self.c;
        let aux = Aux::open(&c.r, c.chip, &c.bios.wires(out.i2c))?;
        let sor = Sor { r: &c.r, chip: c.chip, id, link };
        let script = |s: usize| c.script(Target { out: *out, or: id, link, head }, s);
        Training { bios: &c.bios, table: c.bios.dp(out)?, aux: &aux, sor: &sor, sink, streams, script: &script }.run(khz)
    }
}

/// Reads an EDID of one or two blocks.
pub(crate) fn edid(mut block: impl FnMut(u8, &mut [u8]) -> bool) -> Option<Vec<u8>> {
    let mut e = vec![0u8; 128];
    for _ in 0..3 {
        if block(0, &mut e) && monitor::block_ok(&e) {
            let mut b = [0u8; 128];
            if e[126] != 0 && block(128, &mut b) && monitor::block_ok(&b) {
                e.extend_from_slice(&b);
            }
            return Some(e);
        }
    }
    None
}
