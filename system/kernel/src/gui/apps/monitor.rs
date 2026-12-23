//! Gestione attività: what runs and how busy the machine is, in just UI.
//!
//! On the left, as a sidebar's navigation, the five views, each with a
//! small graph of its last minute: Processi, CPU, Memoria, Rete, Disco.
//!
//! - **Processi**: a table of the open windows (the apps), the programs
//!   running without one and justOS itself (whose threads open below it),
//!   by name, share of the processor, memory, threads and number. A click
//!   on a column's head orders by it; the field above filters by name. A
//!   window can be brought to the front or closed, a program ended (after
//!   asking).
//! - **CPU, Memoria, Rete, Disco**: the last minute as a graph, then the
//!   numbers that matter (and every processor, the stacked memory, the
//!   network cards, the disks).
//!
//! Everything is sampled once a second while the window is open.

use crate::gui::gfx::{Canvas, Rect};
use crate::gui::res;
use crate::gui::text::{self, Font};
use crate::gui::ui;
use crate::gui::wm::{self, Action, App, OpenWindow};
use crate::time;
use crate::util::Size;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Samples kept: a minute.
const HISTORY: usize = 60;
const SIDEBAR: i32 = 214;
/// A view's row in the sidebar, and the step to the next.
const SIDE_H: i32 = 52;
const SIDE_STEP: i32 = 55;
/// The header of the content (title, field, button).
const HEADER: i32 = 66;
/// A row of the table, and its column heads.
const ROW_H: i32 = 34;
const HEAD_H: i32 = 30;
/// The line of totals under the table.
const FOOT_H: i32 = 34;
/// The columns of numbers, from the right: PID, threads, memory, CPU.
const COL_PID: i32 = 64;
const COL_THREADS: i32 = 64;
const COL_MEM: i32 = 100;
const COL_CPU: i32 = 76;
const MENU_ROW: i32 = 36;
/// The two series of a graph that has two (received and sent, read and
/// written).
const BLUE: u32 = 0xFF60_A5FA;
const ORANGE: u32 = 0xFFFB_923C;
const PURPLE: u32 = 0xFFC0_84FC;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Processes,
    Cpu,
    Memory,
    Network,
    Disk,
}

const VIEWS: [View; 5] = [View::Processes, View::Cpu, View::Memory, View::Network, View::Disk];

impl View {
    fn name(self) -> &'static str {
        match self {
            View::Processes => "Processi",
            View::Cpu => "CPU",
            View::Memory => "Memoria",
            View::Network => "Rete",
            View::Disk => "Disco",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            View::Processes => "list",
            View::Cpu => "cpu",
            View::Memory => "memory-stick",
            View::Network => "network",
            View::Disk => "hard-drive",
        }
    }

    fn tint(self) -> u32 {
        match self {
            View::Processes => ui::tint::GREY,
            View::Cpu => ui::tint::GREEN,
            View::Memory => ui::tint::PURPLE,
            View::Network => ui::tint::BLUE,
            View::Disk => ui::tint::ORANGE,
        }
    }
}

/// A column of the table, to order by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Col {
    Name,
    Cpu,
    Memory,
    Threads,
    Pid,
}

/// A running program.
struct Proc {
    pid: u32,
    name: String,
    /// Share of all the processors in the last second, in thousandths.
    cpu: u32,
    memory: u64,
    threads: usize,
}

/// A thread of justOS itself.
struct Thread {
    tid: u32,
    name: String,
    cpu: u32,
}

/// What is selected, by what it is (the rows move at every sample).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sel {
    Window(u32),
    Proc(u32),
    System,
    Thread(u32),
}

/// A row of the table.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    /// A group's title: "App", "Programmi", "Sistema".
    Group(&'static str),
    Window(usize),
    Proc(usize),
    System,
    Thread(usize),
}

/// What the pointer is over.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    View(usize),
    Head(Col),
    Row(usize),
    Field,
    Act,
    Cancel,
    Confirm,
}

/// What the menu from the right button does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Do {
    Focus,
    Close,
    End,
    Open,
}

pub struct Monitor {
    view: View,
    // What was measured.
    procs: Vec<Proc>,
    threads: Vec<Thread>,
    windows: Vec<OpenWindow>,
    /// The system's share of the processor (justOS's own threads).
    system_cpu: u32,
    cpu_hist: Vec<u32>,
    cores_hist: Vec<Vec<u32>>,
    mem_hist: Vec<u32>,
    rx_hist: Vec<u64>,
    tx_hist: Vec<u64>,
    read_hist: Vec<u64>,
    write_hist: Vec<u64>,
    switches: u64,
    // The counters at the last sample.
    last_at: u64,
    last_threads: BTreeMap<u32, u64>,
    last_cores: Vec<(u64, u64)>,
    last_switches: u64,
    last_net: (u64, u64),
    last_disk: (u64, u64),
    sampled: bool,
    // The table.
    sort: Col,
    /// Largest first.
    down: bool,
    query: String,
    typing: bool,
    selected: Option<Sel>,
    system_open: bool,
    scroll: i32,
    hot: Option<Hot>,
    /// A program to end, once confirmed.
    confirm: Option<(u32, String)>,
    menu: Option<(Rect, Vec<(&'static str, Do)>)>,
    hover_menu: Option<usize>,
    /// The table's rectangle at the last drawing.
    table_at: Rect,
}

impl Monitor {
    pub fn new() -> Monitor {
        let mut m = Monitor {
            view: View::Processes,
            procs: Vec::new(),
            threads: Vec::new(),
            windows: Vec::new(),
            system_cpu: 0,
            cpu_hist: Vec::new(),
            cores_hist: Vec::new(),
            mem_hist: Vec::new(),
            rx_hist: Vec::new(),
            tx_hist: Vec::new(),
            read_hist: Vec::new(),
            write_hist: Vec::new(),
            switches: 0,
            last_at: 0,
            last_threads: BTreeMap::new(),
            last_cores: Vec::new(),
            last_switches: 0,
            last_net: (0, 0),
            last_disk: (0, 0),
            sampled: false,
            sort: Col::Cpu,
            down: true,
            query: String::new(),
            typing: false,
            selected: None,
            system_open: false,
            scroll: 0,
            hot: None,
            confirm: None,
            menu: None,
            hover_menu: None,
            table_at: Rect::EMPTY,
        };
        m.sample();
        m
    }

    /// Reads every counter and works out the last second.
    fn sample(&mut self) {
        let now = time::uptime_ms();
        let span_ms = now.saturating_sub(self.last_at).max(1);
        let ncpu = crate::arch::smp::count().max(1) as u64;
        let first = !self.sampled;
        // The processors: busy is what their idle thread did not take.
        let stats = crate::task::cpu_stats();
        let cores: Vec<(u64, u64)> = stats.iter().map(|s| (s.ticks, s.idle_ticks)).collect();
        let switches: u64 = stats.iter().map(|s| s.switches).sum();
        if !first {
            let mut total = 0;
            for (i, &(ticks, idle)) in cores.iter().enumerate() {
                let (t0, i0) = self.last_cores.get(i).copied().unwrap_or((ticks, idle));
                let dt = ticks.saturating_sub(t0);
                let busy = (idle.saturating_sub(i0) * 1000).checked_div(dt).map_or(0, |idle| 1000 - idle.min(1000)) as u32;
                total += busy;
                if self.cores_hist.len() <= i {
                    self.cores_hist.resize(i + 1, Vec::new());
                }
                push(&mut self.cores_hist[i], busy);
            }
            push(&mut self.cpu_hist, total / cores.len().max(1) as u32);
            self.switches = switches.saturating_sub(self.last_switches) * 1000 / span_ms;
        }
        self.last_cores = cores;
        self.last_switches = switches;
        // The threads, by program.
        let span = span_ms * ncpu;
        let share = |used: u64| if first { 0 } else { (used * 1000 / span).min(1000) as u32 };
        let list = crate::task::list();
        let mut seen = BTreeMap::new();
        let mut by_pid: BTreeMap<u32, (u64, usize, String)> = BTreeMap::new();
        let mut threads = Vec::new();
        for t in &list {
            let before = self.last_threads.get(&t.tid).copied().unwrap_or(t.cpu_ms);
            let used = t.cpu_ms.saturating_sub(before);
            seen.insert(t.tid, t.cpu_ms);
            if t.name == "idle" {
                continue;
            }
            if t.pid == 0 {
                threads.push(Thread { tid: t.tid, name: t.name.clone(), cpu: share(used) });
            }
            let e = by_pid.entry(t.pid).or_insert_with(|| (0, 0, t.name.clone()));
            e.0 += used;
            e.1 += 1;
        }
        self.last_threads = seen;
        self.system_cpu = by_pid.get(&0).map_or(0, |e| share(e.0));
        self.threads = threads;
        let mem = crate::user::processes_with_memory();
        self.procs = by_pid
            .iter()
            .filter(|(&pid, _)| pid != 0)
            .map(|(&pid, (used, n, name))| {
                let p = mem.iter().find(|p| p.pid == pid);
                Proc {
                    pid,
                    name: p.map_or_else(|| name.clone(), |p| p.label.clone()),
                    cpu: share(*used),
                    memory: p.map_or(0, |p| p.memory),
                    threads: *n,
                }
            })
            .collect();
        self.windows = wm::open_windows();
        // Memory.
        let (used, _, total) = crate::mem::usage();
        push(&mut self.mem_hist, (used * 1000 / total.max(1)) as u32);
        // Network and disks: bytes a second.
        let net = crate::dev::net::list().iter().fold((0, 0), |(r, t), i| (r + i.rx.1, t + i.tx.1));
        let disk = crate::dev::block::list().iter().filter(|d| d.parent.is_none()).fold((0, 0), |(r, w), d| {
            let (dr, dw) = d.io_bytes();
            (r + dr, w + dw)
        });
        if !first {
            let rate = |a: u64, b: u64| a.saturating_sub(b) * 1000 / span_ms;
            push(&mut self.rx_hist, rate(net.0, self.last_net.0));
            push(&mut self.tx_hist, rate(net.1, self.last_net.1));
            push(&mut self.read_hist, rate(disk.0, self.last_disk.0));
            push(&mut self.write_hist, rate(disk.1, self.last_disk.1));
        }
        self.last_net = net;
        self.last_disk = disk;
        self.last_at = now;
        self.sampled = true;
        // What was selected and has gone.
        if let Some(sel) = self.selected {
            let still = match sel {
                Sel::Window(id) => self.windows.iter().any(|w| w.id == id),
                Sel::Proc(pid) => self.procs.iter().any(|p| p.pid == pid),
                Sel::System => true,
                Sel::Thread(tid) => self.threads.iter().any(|t| t.tid == tid),
            };
            if !still {
                self.selected = None;
            }
        }
        if self.confirm.as_ref().is_some_and(|(pid, _)| !self.procs.iter().any(|p| p.pid == *pid)) {
            self.confirm = None;
        }
    }

    // ---- The table ----------------------------------------------------

    /// The program that drew a window, if a program did.
    fn proc_of(&self, w: &OpenWindow) -> Option<&Proc> {
        w.pid.and_then(|pid| self.procs.iter().find(|p| p.pid == pid))
    }

    /// Does a name pass the filter?
    fn passes(&self, name: &str) -> bool {
        let q = self.query.trim();
        q.is_empty() || name.to_lowercase().contains(&q.to_lowercase())
    }

    /// Orders two rows' values by the column chosen.
    fn order(&self, a: (&str, u32, u64, usize, u32), b: (&str, u32, u64, usize, u32)) -> core::cmp::Ordering {
        let o = match self.sort {
            Col::Name => a.0.to_lowercase().cmp(&b.0.to_lowercase()),
            Col::Cpu => a.1.cmp(&b.1),
            Col::Memory => a.2.cmp(&b.2),
            Col::Threads => a.3.cmp(&b.3),
            Col::Pid => a.4.cmp(&b.4),
        };
        let o = if self.down { o.reverse() } else { o };
        o.then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    }

    fn window_key<'a>(&'a self, w: &'a OpenWindow) -> (&'a str, u32, u64, usize, u32) {
        match self.proc_of(w) {
            Some(p) => (&w.title, p.cpu, p.memory, p.threads, p.pid),
            None => (&w.title, 0, 0, 0, 0),
        }
    }

    /// The rows, in groups: the apps (open windows), the programs without
    /// a window, justOS (and its threads, when open).
    fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        let mut wins: Vec<usize> = (0..self.windows.len()).filter(|&i| self.passes(&self.windows[i].title)).collect();
        wins.sort_by(|&a, &b| self.order(self.window_key(&self.windows[a]), self.window_key(&self.windows[b])));
        if !wins.is_empty() {
            out.push(Row::Group("App"));
            out.extend(wins.into_iter().map(Row::Window));
        }
        let with_window: Vec<u32> = self.windows.iter().filter_map(|w| w.pid).collect();
        let mut procs: Vec<usize> =
            (0..self.procs.len()).filter(|&i| !with_window.contains(&self.procs[i].pid) && self.passes(&self.procs[i].name)).collect();
        procs.sort_by(|&a, &b| self.order(proc_key(&self.procs[a]), proc_key(&self.procs[b])));
        if !procs.is_empty() {
            out.push(Row::Group("Programmi"));
            out.extend(procs.into_iter().map(Row::Proc));
        }
        let mut threads: Vec<usize> = (0..self.threads.len()).filter(|&i| self.passes(&self.threads[i].name)).collect();
        let searching = !self.query.trim().is_empty();
        if self.passes("justOS") || !threads.is_empty() {
            out.push(Row::Group("Sistema"));
            out.push(Row::System);
            if self.system_open || searching {
                threads.sort_by(|&a, &b| self.order(thread_key(&self.threads[a]), thread_key(&self.threads[b])));
                out.extend(threads.into_iter().map(Row::Thread));
            }
        }
        out
    }

    fn sel_of(row: Row, m: &Monitor) -> Option<Sel> {
        match row {
            Row::Group(_) => None,
            Row::Window(i) => m.windows.get(i).map(|w| Sel::Window(w.id)),
            Row::Proc(i) => m.procs.get(i).map(|p| Sel::Proc(p.pid)),
            Row::System => Some(Sel::System),
            Row::Thread(i) => m.threads.get(i).map(|t| Sel::Thread(t.tid)),
        }
    }

    /// The program that the selection can end, and its name.
    fn endable(&self) -> Option<(u32, String)> {
        match self.selected? {
            Sel::Proc(pid) => self.procs.iter().find(|p| p.pid == pid).map(|p| (p.pid, p.name.clone())),
            Sel::Window(id) => {
                let w = self.windows.iter().find(|w| w.id == id)?;
                w.pid.map(|pid| (pid, w.title.clone()))
            }
            _ => None,
        }
    }

    // ---- Where things are ---------------------------------------------

    fn side_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, area.y + 48 + i as i32 * SIDE_STEP, SIDEBAR - 24, SIDE_H)
    }

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    /// The button at the right of the header: close the window or end the
    /// program selected.
    fn act_btn(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.right() - 20 - 112, m.y + 16, 112, 34)
    }

    fn field_rect(area: Rect) -> Rect {
        let b = Self::act_btn(area);
        Rect::new(b.x - 10 - 210, b.y, 210, 34)
    }

    fn table(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 14, m.y + HEADER + HEAD_H, m.w - 28, m.h - HEADER - HEAD_H - FOOT_H - 8)
    }

    /// The columns' x: name, then the right edges of CPU, memory,
    /// threads, PID.
    fn cols(t: Rect) -> (i32, [i32; 4]) {
        let pid = t.right() - 14;
        let threads = pid - COL_PID;
        let mem = threads - COL_THREADS;
        let cpu = mem - COL_MEM;
        (t.x + 14, [cpu, mem, threads, pid])
    }

    fn head_at(area: Rect, ax: i32, ay: i32) -> Option<Col> {
        let t = Self::table(area);
        if ay < t.y - HEAD_H || ay >= t.y || ax < t.x || ax >= t.right() {
            return None;
        }
        let (_, r) = Self::cols(t);
        Some(if ax < r[0] - COL_CPU + 8 {
            Col::Name
        } else if ax < r[0] + 8 {
            Col::Cpu
        } else if ax < r[1] + 8 {
            Col::Memory
        } else if ax < r[2] + 8 {
            Col::Threads
        } else {
            Col::Pid
        })
    }

    fn row_at(&self, area: Rect, ax: i32, ay: i32) -> Option<usize> {
        let t = Self::table(area);
        if !t.contains(ax, ay) {
            return None;
        }
        let k = ((ay - t.y + self.scroll) / ROW_H) as usize;
        (k < self.rows().len()).then_some(k)
    }

    /// The confirmation card and its two buttons.
    fn confirm_rects(area: Rect) -> (Rect, Rect, Rect) {
        let m = Self::main(area);
        let card = Rect::new(m.x + (m.w - 380) / 2, m.y + (m.h - 168) / 2, 380, 168);
        let yes = Rect::new(card.right() - 20 - 120, card.bottom() - 20 - 36, 120, 36);
        let no = Rect::new(yes.x - 10 - 100, yes.y, 100, 36);
        (card, no, yes)
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if self.confirm.is_some() {
            let (_, no, yes) = Self::confirm_rects(area);
            return if no.contains(ax, ay) {
                Some(Hot::Cancel)
            } else if yes.contains(ax, ay) {
                Some(Hot::Confirm)
            } else {
                None
            };
        }
        if let Some(i) = (0..VIEWS.len()).find(|&i| Self::side_rect(area, i).contains(ax, ay)) {
            return Some(Hot::View(i));
        }
        if self.view != View::Processes {
            return None;
        }
        if Self::field_rect(area).contains(ax, ay) {
            return Some(Hot::Field);
        }
        if Self::act_btn(area).contains(ax, ay) && self.act_label().is_some() {
            return Some(Hot::Act);
        }
        if let Some(c) = Self::head_at(area, ax, ay) {
            return Some(Hot::Head(c));
        }
        self.row_at(area, ax, ay).map(Hot::Row)
    }

    /// What the header's button does now, if anything.
    fn act_label(&self) -> Option<&'static str> {
        match self.selected? {
            Sel::Window(_) => Some("Chiudi"),
            Sel::Proc(_) => Some("Termina"),
            _ => None,
        }
    }

    // ---- Doing --------------------------------------------------------

    fn act(&mut self) -> Action {
        match self.selected {
            Some(Sel::Window(id)) => Action::Close(id),
            Some(Sel::Proc(_)) => {
                self.confirm = self.endable();
                Action::Redraw
            }
            _ => Action::None,
        }
    }

    fn do_menu(&mut self, d: Do) -> Action {
        match (d, self.selected) {
            (Do::Focus, Some(Sel::Window(id))) => Action::Focus(id),
            (Do::Close, Some(Sel::Window(id))) => Action::Close(id),
            (Do::End, _) => {
                self.confirm = self.endable();
                Action::Redraw
            }
            (Do::Open, _) => {
                self.system_open = !self.system_open;
                Action::Redraw
            }
            _ => Action::Redraw,
        }
    }

    /// The row selected moves by `d` (groups skipped), in sight.
    fn step(&mut self, d: i32) {
        let rows = self.rows();
        let at = self.selected.and_then(|s| rows.iter().position(|&r| Self::sel_of(r, self) == Some(s)));
        let mut k = match at {
            Some(k) => k as i32 + d,
            None if d > 0 => 0,
            None => rows.len() as i32 - 1,
        };
        while k >= 0 && (k as usize) < rows.len() {
            if let Some(s) = Self::sel_of(rows[k as usize], self) {
                self.selected = Some(s);
                let top = k * ROW_H;
                let h = self.table_at.h.max(ROW_H);
                if top < self.scroll {
                    self.scroll = top;
                } else if top + ROW_H > self.scroll + h {
                    self.scroll = top + ROW_H - h;
                }
                return;
            }
            k += d.signum();
        }
    }

    fn max_scroll(&self) -> i32 {
        (self.rows().len() as i32 * ROW_H - self.table_at.h).max(0)
    }

    // ---- Drawing ------------------------------------------------------

    fn draw_sidebar(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        k.caps(c, Font::Caps, area.x + 26, area.y + 18, "Attività", 2, ui::text_faint());
        let chosen = VIEWS.iter().position(|v| *v == self.view);
        for (i, v) in VIEWS.iter().enumerate() {
            let r = Self::side_rect(area, i);
            let radii = justkit::group_corners(i, VIEWS.len(), chosen, 20, 6, false);
            let on = chosen == Some(i);
            k.segment(c, r, radii, "", None, on, self.hot == Some(Hot::View(i)), false, false);
            let ink = if on { ui::text() } else { ui::text_dim() };
            ui::nav_badge(c, r, v.icon(), v.tint());
            let value = match v {
                View::Processes => format!("{} app · {} programmi", self.windows.len(), self.procs.len()),
                View::Cpu => pct(self.cpu_hist.last().copied().unwrap_or(0)),
                View::Memory => format!("{}", Size(crate::mem::usage().0)),
                View::Network => format!("{}/s", Size(last(&self.rx_hist) + last(&self.tx_hist))),
                View::Disk => format!("{}/s", Size(last(&self.read_hist) + last(&self.write_hist))),
            };
            let x = r.x + ui::NAV_TEXT;
            let spark = Rect::new(r.right() - 12 - 48, r.y + 14, 48, r.h - 28);
            let text_w = if *v == View::Processes { r.right() - 12 - x } else { spark.x - 8 - x };
            k.text_fit(c, if on { Font::Strong } else { Font::Body }, x, r.y + 17, text_w, v.name(), ink);
            k.text_fit(c, Font::Small, x, r.y + 35, text_w, &value, if on { ui::text_dim() } else { ui::text_faint() });
            match v {
                View::Processes => {}
                View::Cpu => spark_line(c, spark, &widen(&self.cpu_hist), 1000, ui::GREEN),
                View::Memory => spark_line(c, spark, &widen(&self.mem_hist), 1000, PURPLE),
                View::Network => {
                    let sum: Vec<u64> = self.rx_hist.iter().zip(&self.tx_hist).map(|(a, b)| a + b).collect();
                    spark_line(c, spark, &sum, nice(sum.iter().copied().max().unwrap_or(0)), BLUE);
                }
                View::Disk => {
                    let sum: Vec<u64> = self.read_hist.iter().zip(&self.write_hist).map(|(a, b)| a + b).collect();
                    spark_line(c, spark, &sum, nice(sum.iter().copied().max().unwrap_or(0)), ORANGE);
                }
            }
        }
    }

    fn draw_title(c: &mut Canvas, m: Rect, title: &str, sub: &str) {
        let k = ui::kit();
        k.text_mid(c, Font::Strong20, m.x + 20, m.y + 26, title, ui::text());
        if !sub.is_empty() {
            k.text_fit(c, Font::Small, m.x + 20, m.y + 50, m.w - 40, sub, ui::text_dim());
        }
    }

    fn draw_processes(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let field = Self::field_rect(area);
        let n = self.procs.len();
        Self::draw_title(
            c,
            m,
            "Processi",
            &format!("{} app aperte · {} programmi · {} thread", self.windows.len(), n, self.thread_count()),
        );
        ui::search_field(c, field, &self.query, "Cerca", self.typing);
        let btn = Self::act_btn(area);
        if let Some(label) = self.act_label() {
            let hot = self.hot == Some(Hot::Act);
            ui::button_color(c, btn, label, if hot { ui::DANGER_FILL | 0x2000_0000 } else { ui::DANGER_FILL }, ui::DANGER_TEXT);
        }
        // The heads of the columns, the one ordering with its arrow.
        let t = Self::table(area);
        self.table_at = t;
        let (nx, r) = Self::cols(t);
        let hy = t.y - HEAD_H / 2 - 2;
        let heads = [
            (Col::Name, "Nome", nx, false),
            (Col::Cpu, "CPU", r[0], true),
            (Col::Memory, "Memoria", r[1], true),
            (Col::Threads, "Thread", r[2], true),
            (Col::Pid, "PID", r[3], true),
        ];
        for (col, label, x, right) in heads {
            let on = self.sort == col;
            let ink = if on {
                ui::text()
            } else if self.hot == Some(Hot::Head(col)) {
                ui::text_dim()
            } else {
                ui::text_faint()
            };
            let w = text::width(Font::Small, label);
            let arrow = if on { 14 } else { 0 };
            let x0 = if right { x - w - arrow } else { x };
            k.text_mid(c, Font::Small, x0, hy, label, ink);
            if on {
                k.icon(c, if self.down { "chevron-down" } else { "chevron-up" }, 12, x0 + w + 2, hy - 6, ink);
            }
        }
        c.fill(Rect::new(t.x, t.y - 2, t.w, 1), ui::line());
        // The rows.
        let rows = self.rows();
        self.scroll = self.scroll.clamp(0, self.max_scroll());
        let saved = c.clip();
        c.set_clip(saved.intersect(&t));
        for (i, row) in rows.iter().enumerate() {
            let y = t.y + i as i32 * ROW_H - self.scroll;
            if y + ROW_H < t.y || y > t.bottom() {
                continue;
            }
            let rr = Rect::new(t.x, y + 1, t.w, ROW_H - 2);
            let mid = y + ROW_H / 2;
            let sel = Self::sel_of(*row, self);
            let selected = sel.is_some() && sel == self.selected;
            if selected {
                c.fill_round(rr, 12, ui::sel());
                c.sheen_round(rr, 12, 1, ui::fg(0x33));
            } else if sel.is_some() && self.hot == Some(Hot::Row(i)) {
                c.fill_round(rr, 12, ui::hover());
            }
            let ink = if selected {
                ui::text()
            } else if ui::is_light() {
                0xFF3A_3A3C
            } else {
                0xFFDD_DDDD
            };
            let name_w = r[0] - COL_CPU - nx - 12;
            match *row {
                Row::Group(name) => {
                    k.caps(c, Font::Caps, nx, y + 14, name, 2, ui::text_faint());
                }
                Row::Window(w) => {
                    let win = &self.windows[w];
                    res::draw_icon(c, &win.icon, 22, nx, mid - 11);
                    let mut title = win.title.clone();
                    if win.minimized {
                        title.push_str(" (nel dock)");
                    }
                    k.text_fit(c, Font::Body, nx + 32, mid, name_w - 32, &title, ink);
                    match self.proc_of(win) {
                        Some(p) => self.draw_numbers(c, r, mid, p.cpu, Some(p.memory), Some(p.threads), Some(p.pid), ink),
                        None => {
                            // Built into justOS: part of the system's numbers.
                            let s = "justOS";
                            k.text_mid(c, Font::Small, r[3] - text::width(Font::Small, s), mid, s, ui::text_faint());
                        }
                    }
                }
                Row::Proc(p) => {
                    let p = &self.procs[p];
                    k.icon(c, "app-window", 18, nx + 2, mid - 9, ui::text_dim());
                    k.text_fit(c, Font::Body, nx + 32, mid, name_w - 32, &p.name, ink);
                    self.draw_numbers(c, r, mid, p.cpu, Some(p.memory), Some(p.threads), Some(p.pid), ink);
                }
                Row::System => {
                    let open = self.system_open || !self.query.trim().is_empty();
                    k.icon(c, if open { "chevron-down" } else { "chevron-right" }, 14, nx - 2, mid - 7, ui::text_dim());
                    k.icon(c, "cpu", 18, nx + 14, mid - 9, ui::text_dim());
                    k.text_fit(c, Font::Body, nx + 40, mid, name_w - 40, "justOS", ink);
                    let (used, _, _) = crate::mem::usage();
                    let own: u64 = self.procs.iter().map(|p| p.memory).sum();
                    self.draw_numbers(c, r, mid, self.system_cpu, Some(used.saturating_sub(own)), Some(self.threads.len()), Some(0), ink);
                }
                Row::Thread(i) => {
                    let th = &self.threads[i];
                    k.text_fit(c, Font::Small, nx + 40, mid, name_w - 40, &th.name, ui::text_dim());
                    self.draw_numbers(c, r, mid, th.cpu, None, None, None, ui::text_dim());
                    let s = format!("{}", th.tid);
                    k.text_mid(c, Font::Small, r[3] - text::width(Font::Small, &s), mid, &s, ui::text_faint());
                }
            }
        }
        if rows.is_empty() {
            let w = t.w.min(420);
            let body = format!("Niente si chiama «{}».", self.query.trim());
            let h = k.empty_height(w, true, "Nessun processo", Some(&body));
            k.empty(c, Rect::new(t.x + (t.w - w) / 2, t.y + 16, w, h), ui::symbol("search-x"), "Nessun processo", Some(&body));
        }
        c.set_clip(saved);
        // The totals.
        let foot = Rect::new(m.x + 14, m.bottom() - FOOT_H - 4, m.w - 28, FOOT_H);
        c.fill(Rect::new(foot.x, foot.y, foot.w, 1), ui::line());
        let (used, _, total) = crate::mem::usage();
        let up = time::uptime_ms() / 1000;
        let line = format!(
            "CPU {} · Memoria {} di {} · Rete {}/s · Disco {}/s · acceso da {} h {:02} min",
            pct(self.cpu_hist.last().copied().unwrap_or(0)),
            Size(used),
            Size(total),
            Size(last(&self.rx_hist) + last(&self.tx_hist)),
            Size(last(&self.read_hist) + last(&self.write_hist)),
            up / 3600,
            up / 60 % 60
        );
        k.text_fit(c, Font::Small, foot.x + 4, foot.y + foot.h / 2 + 2, foot.w - 8, &line, ui::text_dim());
    }

    /// A row's numbers, right-aligned in their columns.
    #[allow(clippy::too_many_arguments)]
    fn draw_numbers(
        &self,
        c: &mut Canvas,
        r: [i32; 4],
        mid: i32,
        cpu: u32,
        mem: Option<u64>,
        threads: Option<usize>,
        pid: Option<u32>,
        ink: u32,
    ) {
        let k = ui::kit();
        let right = |c: &mut Canvas, x: i32, s: &str, col: u32| {
            k.text_mid(c, Font::Body, x - text::width(Font::Body, s), mid, s, col);
        };
        // A program that takes a lot shows it.
        let cpu_ink = if cpu >= 500 {
            ui::RED
        } else if cpu >= 200 {
            ui::WARNING
        } else {
            ink
        };
        right(c, r[0], &pct(cpu), cpu_ink);
        if let Some(m) = mem {
            right(c, r[1], &format!("{}", Size(m)), ink);
        }
        if let Some(t) = threads {
            right(c, r[2], &format!("{t}"), ui::text_dim());
        }
        if let Some(p) = pid {
            right(c, r[3], &format!("{p}"), ui::text_dim());
        }
    }

    fn thread_count(&self) -> usize {
        self.threads.len() + self.procs.iter().map(|p| p.threads).sum::<usize>()
    }

    fn draw_cpu(&self, c: &mut Canvas, area: Rect) {
        let m = Self::main(area);
        let mut brand = [0u8; 48];
        let name = String::from(crate::arch::cpu::brand(&mut brand));
        let n = crate::arch::smp::count().max(1);
        Self::draw_title(c, m, "CPU", &format!("{name} · {n} {}", justlang::tr(if n == 1 { "processore" } else { "processori" })));
        let g = Rect::new(m.x + 20, m.y + HEADER + 4, m.w - 40, 176);
        graph(c, g, &[(&widen(&self.cpu_hist), ui::GREEN)], 1000, "100%");
        // Every processor, small.
        let mut y = g.bottom() + 14;
        if n > 1 {
            let cols = n.min(8) as i32;
            let w = (g.w - (cols - 1) * 8) / cols;
            for (i, h) in self.cores_hist.iter().enumerate().take(16) {
                let (col, row) = (i as i32 % cols, i as i32 / cols);
                let r = Rect::new(g.x + col * (w + 8), y + row * 58, w, 50);
                graph(c, r, &[(&widen(h), ui::GREEN)], 1000, "");
                let k = ui::kit();
                k.text_mid(
                    c,
                    Font::Small,
                    r.x + 8,
                    r.y + 10,
                    &format!("{} · {}", i + 1, pct(h.last().copied().unwrap_or(0))),
                    ui::text_dim(),
                );
            }
            y += (self.cores_hist.len().min(16) as i32 + cols - 1) / cols * 58;
        }
        let up = time::uptime_ms() / 1000;
        let tiles = [
            ("Utilizzo", pct(self.cpu_hist.last().copied().unwrap_or(0))),
            ("Del sistema", pct(self.system_cpu)),
            ("Programmi", format!("{}", self.procs.len())),
            ("Thread", format!("{}", self.thread_count())),
            ("Cambi di contesto", format!("{}/s", self.switches)),
            ("Acceso da", format!("{} h {:02} min", up / 3600, up / 60 % 60)),
        ];
        draw_tiles(c, Rect::new(g.x, y, g.w, m.bottom() - 16 - y), &tiles);
    }

    fn draw_memory(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let (used, cached, total) = crate::mem::usage();
        let free = total.saturating_sub(used + cached);
        Self::draw_title(c, m, "Memoria", &format!("{} in tutto", Size(total)));
        let g = Rect::new(m.x + 20, m.y + HEADER + 4, m.w - 40, 176);
        graph(c, g, &[(&widen(&self.mem_hist), PURPLE)], 1000, "100%");
        // In use, cache, free: one bar.
        let bar = Rect::new(g.x, g.bottom() + 16, g.w, 14);
        c.fill_round(bar, 7, ui::fg(0x14));
        let wu = (bar.w as u64 * used / total.max(1)) as i32;
        let wc = (bar.w as u64 * cached / total.max(1)) as i32;
        if wu + wc > 0 {
            c.fill_round(Rect::new(bar.x, bar.y, wu + wc, bar.h), 7, 0x80C0_84FC);
        }
        if wu > 0 {
            c.fill_round(Rect::new(bar.x, bar.y, wu, bar.h), 7, PURPLE);
        }
        let mut x = bar.x;
        let ly = bar.bottom() + 16;
        for (label, color) in [("In uso", PURPLE), ("Cache dei dischi", 0x80C0_84FC), ("Libera", ui::fg(0x40))] {
            c.fill_round(Rect::new(x, ly - 5, 10, 10), 5, color);
            x += 16 + k.text_mid(c, Font::Small, x + 16, ly, label, ui::text_dim()) + 22;
        }
        let top = self.procs.iter().max_by_key(|p| p.memory);
        let own: u64 = self.procs.iter().map(|p| p.memory).sum();
        let tiles = [
            ("In uso", format!("{}", Size(used))),
            ("Cache dei dischi", format!("{}", Size(cached))),
            ("Libera", format!("{}", Size(free))),
            ("Dei programmi", format!("{}", Size(own))),
            ("Di justOS", format!("{}", Size(used.saturating_sub(own)))),
            ("Ne usa di più", top.map_or(String::from("—"), |p| format!("{} ({})", p.name, Size(p.memory)))),
        ];
        let y = ly + 18;
        draw_tiles(c, Rect::new(g.x, y, g.w, m.bottom() - 16 - y), &tiles);
    }

    fn draw_network(&self, c: &mut Canvas, area: Rect) {
        let m = Self::main(area);
        let ifaces = crate::dev::net::list();
        let sub = match ifaces.len() {
            0 => String::from("Nessuna scheda di rete"),
            1 => String::from("1 scheda di rete"),
            n => format!("{n} schede di rete"),
        };
        Self::draw_title(c, m, "Rete", &sub);
        let g = Rect::new(m.x + 20, m.y + HEADER + 4, m.w - 40, 176);
        let max = nice(self.rx_hist.iter().chain(&self.tx_hist).copied().max().unwrap_or(0));
        graph(c, g, &[(&self.rx_hist, BLUE), (&self.tx_hist, ORANGE)], max, &format!("{}/s", Size(max)));
        let y = legend(c, g, &[("Ricevuti", BLUE), ("Inviati", ORANGE)]);
        let (rx, tx) = self.last_net;
        let link = ifaces.iter().any(|i| i.link);
        let tiles = [
            ("Ricezione", format!("{}/s", Size(last(&self.rx_hist)))),
            ("Invio", format!("{}/s", Size(last(&self.tx_hist)))),
            ("Stato", String::from(if link { "Connessa" } else { "Non connessa" })),
            ("Ricevuti", format!("{}", Size(rx))),
            ("Inviati", format!("{}", Size(tx))),
            (
                "Indirizzo fisico",
                ifaces.first().map_or(String::from("—"), |i| {
                    let m = i.mac;
                    format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
                }),
            ),
        ];
        draw_tiles(c, Rect::new(g.x, y, g.w, m.bottom() - 16 - y), &tiles);
    }

    fn draw_disk(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let disks: Vec<_> = crate::dev::block::list().into_iter().filter(|d| d.parent.is_none()).collect();
        let sub = match disks.len() {
            0 => String::from("Nessun disco"),
            1 => String::from("1 disco"),
            n => format!("{n} dischi"),
        };
        Self::draw_title(c, m, "Disco", &sub);
        let g = Rect::new(m.x + 20, m.y + HEADER + 4, m.w - 40, 176);
        let max = nice(self.read_hist.iter().chain(&self.write_hist).copied().max().unwrap_or(0));
        graph(c, g, &[(&self.read_hist, ORANGE), (&self.write_hist, BLUE)], max, &format!("{}/s", Size(max)));
        let y = legend(c, g, &[("Letti", ORANGE), ("Scritti", BLUE)]);
        let (r, w) = self.last_disk;
        let tiles = [
            ("Lettura", format!("{}/s", Size(last(&self.read_hist)))),
            ("Scrittura", format!("{}/s", Size(last(&self.write_hist)))),
            ("Cache", format!("{}", Size(crate::mem::usage().1))),
            ("Letti", format!("{}", Size(r))),
            ("Scritti", format!("{}", Size(w))),
            ("Spazio in tutto", format!("{}", Size(disks.iter().map(|d| d.size_bytes()).sum()))),
        ];
        let th = 2 * 64 + 10;
        draw_tiles(c, Rect::new(g.x, y, g.w, th), &tiles);
        // The disks.
        let mut y = y + th + 14;
        for d in &disks {
            if y + 40 > m.bottom() - 12 {
                break;
            }
            let r = Rect::new(g.x, y, g.w, 40);
            ui::well_pane(c, r, 14);
            k.icon(c, if d.removable { "usb" } else { "hard-drive" }, 16, r.x + 14, r.y + 12, ui::text_dim());
            let model = if d.model.is_empty() { d.name.clone() } else { format!("{} · {}", d.name, d.model) };
            let size = format!("{}", Size(d.size_bytes()));
            let sw = text::width(Font::Small, &size);
            k.text_fit(c, Font::Body, r.x + 40, r.y + 20, r.w - 70 - sw, &model, ui::text());
            k.text_mid(c, Font::Small, r.right() - 14 - sw, r.y + 20, &size, ui::text_dim());
            y += 46;
        }
    }

    fn draw_confirm(&self, c: &mut Canvas, area: Rect) {
        let Some((_, name)) = &self.confirm else { return };
        let k = ui::kit();
        let m = Self::main(area);
        c.fill_round(m, 18, 0x66000000);
        let (card, no, yes) = Self::confirm_rects(area);
        ui::drop_shadow(c, card, 20, 18, 120);
        ui::panel(c, card, 20);
        k.text_fit(c, Font::Strong, card.x + 20, card.y + 30, card.w - 40, &format!("Terminare «{name}»?"), ui::text());
        let body = "Il programma si chiude subito: quello che non ha salvato va perso.";
        for (i, l) in text::wrap(Font::Small, body, card.w - 40).iter().enumerate().take(2) {
            k.text_mid(c, Font::Small, card.x + 20, card.y + 58 + i as i32 * 18, l, ui::text_dim());
        }
        ui::button(c, no, "Annulla", false, self.hot == Some(Hot::Cancel));
        let fill = if self.hot == Some(Hot::Confirm) { 0xFFDC_2626 } else { 0xFFEF_4444 };
        ui::button_color(c, yes, "Termina", fill, ui::WHITE);
    }

    fn draw_menu(&self, c: &mut Canvas) {
        let Some((r, items)) = &self.menu else { return };
        let k = ui::kit();
        ui::drop_shadow(c, *r, 18, 18, 110);
        ui::panel(c, *r, 18);
        for (n, (label, act)) in items.iter().enumerate() {
            let row = Rect::new(r.x + 6, r.y + 6 + n as i32 * MENU_ROW, r.w - 12, MENU_ROW - 2);
            let danger = matches!(act, Do::End | Do::Close);
            if self.hover_menu == Some(n) {
                c.fill_round(row, 12, if danger { ui::DANGER_FILL | 0x2000_0000 } else { ui::sel() });
            }
            let icon = match act {
                Do::Focus => "app-window",
                Do::Close => "x",
                Do::End => "circle-stop",
                Do::Open => "list-tree",
            };
            let mid = row.y + row.h / 2;
            k.icon(c, icon, 16, row.x + 12, mid - 8, if danger { ui::DANGER_TEXT } else { ui::text_dim() });
            k.text_mid(c, Font::Body, row.x + 38, mid, label, if danger { ui::DANGER_TEXT } else { ui::text() });
        }
    }
}

/// A program's values, for ordering.
fn proc_key(p: &Proc) -> (&str, u32, u64, usize, u32) {
    (&p.name, p.cpu, p.memory, p.threads, p.pid)
}

fn thread_key(t: &Thread) -> (&str, u32, u64, usize, u32) {
    (&t.name, t.cpu, 0, 1, t.tid)
}

/// Adds a sample, the oldest going.
fn push<T>(v: &mut Vec<T>, x: T) {
    if v.len() >= HISTORY {
        v.remove(0);
    }
    v.push(x);
}

fn last(v: &[u64]) -> u64 {
    v.last().copied().unwrap_or(0)
}

fn widen(v: &[u32]) -> Vec<u64> {
    v.iter().map(|&x| x as u64).collect()
}

/// Thousandths as a percentage: "12%", "3,5%".
fn pct(v: u32) -> String {
    if v >= 100 {
        format!("{}%", (v + 5) / 10)
    } else {
        format!("{},{}%", v / 10, v % 10)
    }
}

/// A round top for a graph of `v`: 1, 2 or 5 times a power of ten, in
/// bytes (at least 1 KiB).
fn nice(v: u64) -> u64 {
    let v = v.max(1024);
    let mut p = 1u64;
    while p * 10 <= v {
        p *= 10;
    }
    for m in [1, 2, 5, 10] {
        if p * m >= v {
            return p * m;
        }
    }
    p * 10
}

/// The value of a series at pixel `x` of `w` (the last [`HISTORY`]
/// samples across, the newest at the right), between two samples.
fn at(data: &[u64], x: i32, w: i32) -> Option<u64> {
    let slots = (HISTORY - 1) as i64;
    let f = x as i64 * slots * 256 / (w - 1).max(1) as i64;
    let (s, frac) = ((f >> 8) as usize, (f & 255) as u64);
    let off = HISTORY - data.len();
    if s < off {
        return None;
    }
    let a = data[s - off];
    let b = data.get(s - off + 1).copied().unwrap_or(a);
    Some((a * (256 - frac) + b * frac) / 256)
}

/// An area graph of one or two series over the last minute, in a pane
/// with lines across; `top` names its top value.
fn graph(c: &mut Canvas, g: Rect, series: &[(&[u64], u32)], max: u64, top: &str) {
    ui::well_pane(c, g, 16);
    let inner = g.grow(-6);
    for k in 1..4 {
        c.fill(Rect::new(inner.x + 4, inner.y + inner.h * k / 4, inner.w - 8, 1), ui::fg(0x0F));
    }
    let saved = c.clip();
    c.set_clip(saved.intersect(&inner));
    let max = max.max(1);
    for (data, color) in series {
        let fill = (color & ui::fg(0x00)) | 0x2E00_0000;
        for x in 0..inner.w {
            let Some(v) = at(data, x, inner.w) else { continue };
            let h = ((v.min(max) * inner.h as u64) / max) as i32;
            if h <= 0 {
                continue;
            }
            let top_y = inner.bottom() - h;
            c.fill(Rect::new(inner.x + x, top_y, 1, h), fill);
            c.fill(Rect::new(inner.x + x, top_y, 1, 2), *color);
        }
    }
    c.set_clip(saved);
    if !top.is_empty() {
        let k = ui::kit();
        k.text_mid(c, Font::Small, inner.right() - 6 - text::width(Font::Small, top), inner.y + 10, top, ui::text_faint());
        k.text_mid(c, Font::Small, inner.x + 6, inner.bottom() - 10, "60 s", ui::text_faint());
    }
}

/// A small graph without its pane, for the sidebar.
fn spark_line(c: &mut Canvas, r: Rect, data: &[u64], max: u64, color: u32) {
    let max = max.max(1);
    let fill = (color & ui::fg(0x00)) | 0x33_000000;
    for x in 0..r.w {
        let Some(v) = at(data, x, r.w) else { continue };
        let h = (((v.min(max) * r.h as u64) / max) as i32).max(1);
        c.fill(Rect::new(r.x + x, r.bottom() - h, 1, h), fill);
        c.fill(Rect::new(r.x + x, r.bottom() - h, 1, 1), color);
    }
}

/// The names of a graph's series under it; gives where what follows goes.
fn legend(c: &mut Canvas, g: Rect, items: &[(&str, u32)]) -> i32 {
    let k = ui::kit();
    let y = g.bottom() + 16;
    let mut x = g.x + 4;
    for (label, color) in items {
        c.fill_round(Rect::new(x, y - 5, 10, 10), 5, *color);
        x += 16 + k.text_mid(c, Font::Small, x + 16, y, label, ui::text_dim()) + 22;
    }
    y + 16
}

/// Numbers as tiles, three in a row: a name, and the value big.
fn draw_tiles(c: &mut Canvas, r: Rect, tiles: &[(&str, String)]) {
    let k = ui::kit();
    let cols = 3;
    let w = (r.w - (cols - 1) * 10) / cols;
    for (i, (label, value)) in tiles.iter().enumerate() {
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        let t = Rect::new(r.x + col * (w + 10), r.y + row * 74, w, 64);
        if t.bottom() > r.bottom() + 2 {
            break;
        }
        ui::well_pane(c, t, 16);
        k.text_mid(c, Font::Small, t.x + 14, t.y + 18, label, ui::text_dim());
        k.text_fit(c, Font::Strong, t.x + 14, t.y + 42, t.w - 28, value, ui::text());
    }
}

impl App for Monitor {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Vista",
                alloc::vec![
                    m::item("Processi", "list", m::ctrl(K::Char('1'))),
                    m::item("CPU", "cpu", m::ctrl(K::Char('2'))),
                    m::item("Memoria", "memory-stick", m::ctrl(K::Char('3'))),
                    m::item("Rete", "network", m::ctrl(K::Char('4'))),
                    m::item("Disco", "hard-drive", m::ctrl(K::Char('5')))
                ]
            ),
            m::Menu::new(
                "Processo",
                alloc::vec![m::item("Cerca", "search", m::ctrl(K::Char('f'))), m::item("Termina", "circle-x", m::key(K::Delete))]
            )
        ]
    }

    fn title(&self) -> String {
        String::from("Gestione attività")
    }

    fn icon(&self) -> &str {
        "activity"
    }

    fn kind(&self) -> &'static str {
        "monitor"
    }

    fn size(&self) -> (i32, i32) {
        (900, 600)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        self.draw_sidebar(c, area);
        match self.view {
            View::Processes => self.draw_processes(c, area),
            View::Cpu => self.draw_cpu(c, area),
            View::Memory => self.draw_memory(c, area),
            View::Network => self.draw_network(c, area),
            View::Disk => self.draw_disk(c, area),
        }
        self.draw_confirm(c, area);
        self.draw_menu(c);
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        if let Some((r, items)) = &self.menu {
            let h = at.and_then(|(x, y)| {
                let (ax, ay) = (area.x + x, area.y + y);
                r.contains(ax, ay).then(|| ((ay - r.y - 6) / MENU_ROW) as usize).filter(|&k| k < items.len())
            });
            let changed = h != self.hover_menu;
            self.hover_menu = h;
            return changed;
        }
        let hot = at.and_then(|(x, y)| self.hot_at(area, area.x + x, area.y + y));
        let changed = hot != self.hot;
        self.hot = hot;
        changed
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        if let Some((r, items)) = self.menu.take() {
            if r.contains(ax, ay) {
                let k = ((ay - r.y - 6) / MENU_ROW) as usize;
                if let Some(&(_, d)) = items.get(k) {
                    return self.do_menu(d);
                }
            }
            return Action::Redraw;
        }
        if let Some((pid, _)) = self.confirm.clone() {
            match self.hot_at(area, ax, ay) {
                Some(Hot::Confirm) => {
                    crate::user::kill(pid);
                    self.confirm = None;
                    self.selected = None;
                    self.sample();
                }
                Some(Hot::Cancel) => self.confirm = None,
                _ => {}
            }
            return Action::Redraw;
        }
        match self.hot_at(area, ax, ay) {
            Some(Hot::View(i)) => {
                self.view = VIEWS[i];
                self.typing = false;
            }
            Some(Hot::Field) => self.typing = true,
            Some(Hot::Act) => return self.act(),
            Some(Hot::Head(col)) => {
                if self.sort == col {
                    self.down = !self.down;
                } else {
                    self.sort = col;
                    // Names from A, numbers from the largest.
                    self.down = col != Col::Name;
                }
            }
            Some(Hot::Row(k)) => {
                self.typing = false;
                let rows = self.rows();
                let Some(&row) = rows.get(k) else { return Action::Redraw };
                // The arrow by justOS opens its threads.
                let t = Self::table(area);
                if row == Row::System && (double || ax < t.x + 30) {
                    self.system_open = !self.system_open;
                }
                self.selected = Self::sel_of(row, self).or(self.selected);
                if double {
                    if let Row::Window(i) = row {
                        return Action::Focus(self.windows[i].id);
                    }
                }
            }
            _ => {
                if Self::table(area).contains(ax, ay) {
                    self.selected = None;
                }
                self.typing = false;
            }
        }
        Action::Redraw
    }

    fn menu(&mut self, x: i32, y: i32, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        if self.view != View::Processes || self.confirm.is_some() {
            return Action::None;
        }
        let Some(k) = self.row_at(area, ax, ay) else { return Action::None };
        let rows = self.rows();
        let Some(&row) = rows.get(k) else { return Action::None };
        let Some(sel) = Self::sel_of(row, self) else { return Action::None };
        self.selected = Some(sel);
        let items: Vec<(&'static str, Do)> = match row {
            Row::Window(i) if self.windows[i].pid.is_some() => {
                alloc::vec![("Passa all'app", Do::Focus), ("Chiudi la finestra", Do::Close), ("Termina il programma", Do::End)]
            }
            Row::Window(_) => alloc::vec![("Passa all'app", Do::Focus), ("Chiudi la finestra", Do::Close)],
            Row::Proc(_) => alloc::vec![("Termina il programma", Do::End)],
            Row::System => alloc::vec![(if self.system_open { "Nascondi i thread" } else { "Mostra i thread" }, Do::Open)],
            _ => return Action::Redraw,
        };
        let (w, h) = (240, items.len() as i32 * MENU_ROW + 12);
        let r = Rect::new(ax.min(area.right() - w - 6), ay.min(area.bottom() - h - 6), w, h);
        self.menu = Some((r, items));
        self.hover_menu = None;
        Action::Redraw
    }

    fn key(&mut self, ev: crate::dev::input::KeyEvent) -> Action {
        use crate::dev::input::Key;
        if self.menu.take().is_some() && ev.key == Key::Escape {
            return Action::Redraw;
        }
        if let Some((pid, _)) = self.confirm.clone() {
            match ev.key {
                Key::Enter => {
                    crate::user::kill(pid);
                    self.confirm = None;
                    self.selected = None;
                    self.sample();
                }
                Key::Escape => self.confirm = None,
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        // Ctrl+1…5: the views.
        if ev.ctrl {
            if let Key::Char(ch @ '1'..='5') = ev.key {
                self.view = VIEWS[ch as usize - '1' as usize];
                return Action::Redraw;
            }
            if matches!(ev.key, Key::Char('f' | 'F')) {
                self.view = View::Processes;
                self.typing = true;
                return Action::Redraw;
            }
            return Action::None;
        }
        if self.view != View::Processes {
            return Action::None;
        }
        match ev.key {
            Key::Down => self.step(1),
            Key::Up => self.step(-1),
            Key::Enter => match self.selected {
                Some(Sel::Window(id)) => return Action::Focus(id),
                Some(Sel::System) => self.system_open = !self.system_open,
                _ => return Action::None,
            },
            Key::Right if self.selected == Some(Sel::System) => self.system_open = true,
            Key::Left if self.selected == Some(Sel::System) => self.system_open = false,
            Key::Delete if !self.typing || self.query.is_empty() => return self.act(),
            Key::Escape if !self.query.is_empty() => {
                self.query.clear();
                self.scroll = 0;
            }
            Key::Escape => self.typing = false,
            _ => {
                // Typing filters.
                if ui::edit_text(&mut self.query, &ev, 40) {
                    self.typing = true;
                    self.scroll = 0;
                } else {
                    return Action::None;
                }
            }
        }
        Action::Redraw
    }

    fn scroll(&mut self, lines: i32) -> bool {
        if self.view != View::Processes {
            return false;
        }
        let old = self.scroll;
        self.scroll = (self.scroll + lines * ROW_H).clamp(0, self.max_scroll());
        old != self.scroll
    }

    fn tick(&mut self) -> bool {
        if time::uptime_ms().saturating_sub(self.last_at) >= 1000 {
            self.sample();
            return true;
        }
        false
    }
}
