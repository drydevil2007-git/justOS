//! Gestione disco: the disks of the computer, as Windows' Disk Management
//! shows them. Each disk in the sidebar; for the one chosen, a bar with its
//! partitions to scale, then each partition with its file system, the
//! volume it is (and how full) and, for a disk that can be taken out,
//! "Espelli".

use crate::dev::block::{self, Disk};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui;
use crate::gui::wm::{self, Action, App};
use crate::util::Size;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

const SIDEBAR: i32 = 260;
const DISK_H: i32 = 62;
const PART_H: i32 = 74;
/// The colours of the partitions in the bar, in turn.
const COLORS: [u32; 6] = [0xFF0A_84FF, 0xFF34_C759, 0xFFFF_9F0A, 0xFFBF_5AF2, 0xFF64_D2FF, 0xFFFF_375F];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Disk(usize),
    Eject(usize),
    Open(usize),
}

struct Part {
    disk: Arc<Disk>,
    start: u64,
    /// The volume on it: its name, file system, label, total and free.
    volume: Option<(String, &'static str, String, u64, u64)>,
}

pub struct Disks {
    disks: Vec<Arc<Disk>>,
    selected: usize,
    parts: Vec<Part>,
    hot: Option<Hot>,
    note: String,
    scroll: i32,
    seen: u64,
}

impl Disks {
    pub fn new() -> Disks {
        let mut d = Disks { disks: Vec::new(), selected: 0, parts: Vec::new(), hot: None, note: String::new(), scroll: 0, seen: 0 };
        d.reload();
        d
    }

    fn reload(&mut self) {
        let all = block::list();
        let whole: Vec<Arc<Disk>> = all.iter().filter(|d| d.parent.is_none()).cloned().collect();
        let name = self.disks.get(self.selected).map(|d| d.name.clone());
        self.disks = whole;
        self.selected = name.and_then(|n| self.disks.iter().position(|d| d.name == n)).unwrap_or(0).min(self.disks.len().saturating_sub(1));
        let vols = fs::volumes();
        let mut parts: Vec<Part> = match self.disks.get(self.selected) {
            Some(disk) => {
                let mut list: Vec<Part> = all
                    .iter()
                    .filter_map(|p| {
                        let (parent, start) = p.parent.as_ref()?;
                        Arc::ptr_eq(parent, disk).then(|| Part { disk: p.clone(), start: *start, volume: None })
                    })
                    .collect();
                // A disk with a file system on all of it (no partitions).
                if list.is_empty() {
                    list.push(Part { disk: disk.clone(), start: 0, volume: None });
                }
                list
            }
            None => Vec::new(),
        };
        for p in &mut parts {
            if let Some(v) = vols.iter().find(|v| v.source.eq_ignore_ascii_case(&p.disk.name)) {
                let (total, free) = v.space();
                p.volume = Some((v.name.clone(), v.kind, v.label.clone(), total, free));
            }
        }
        parts.sort_by_key(|p| p.start);
        self.parts = parts;
        self.seen = crate::time::uptime_ms();
    }

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP + 20, area.y + 16, area.w - SIDEBAR - wm::GAP - 40, area.h - 32)
    }

    fn disk_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 10, area.y + 52 + i as i32 * (DISK_H + 4), SIDEBAR - 20, DISK_H)
    }

    fn bar_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x, m.y + 76, m.w, 44)
    }

    fn part_rect(&self, area: Rect, i: usize) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x, Self::bar_rect(area).bottom() + 24 + i as i32 * (PART_H + 8) - self.scroll, m.w, PART_H)
    }

    fn eject_rect(part: Rect) -> Rect {
        Rect::new(part.right() - 14 - 110, part.y + (part.h - 34) / 2, 110, 34)
    }

    fn open_rect(part: Rect) -> Rect {
        let e = Self::eject_rect(part);
        Rect::new(e.x - 8 - 90, e.y, 90, 34)
    }

    fn removable(&self) -> bool {
        self.disks.get(self.selected).is_some_and(|d| d.removable)
    }

    fn hit(&self, area: Rect, x: i32, y: i32) -> Option<Hot> {
        if let Some(i) = (0..self.disks.len()).find(|&i| Self::disk_rect(area, i).contains(x, y)) {
            return Some(Hot::Disk(i));
        }
        for (i, p) in self.parts.iter().enumerate() {
            let r = self.part_rect(area, i);
            if p.volume.is_none() || !r.contains(x, y) {
                continue;
            }
            if self.removable() && Self::eject_rect(r).contains(x, y) {
                return Some(Hot::Eject(i));
            }
            if Self::open_rect(r).contains(x, y) {
                return Some(Hot::Open(i));
            }
        }
        None
    }

    fn kind_of(d: &Disk) -> &'static str {
        let n = d.name.to_ascii_lowercase();
        if d.removable {
            "Rimovibile (USB)"
        } else if n.starts_with("nvme") {
            "NVMe"
        } else if n.starts_with("vd") || n.starts_with("virtio") {
            "Virtuale"
        } else {
            "SATA"
        }
    }

    fn icon_of(d: &Disk) -> &'static str {
        if d.removable {
            "usb"
        } else {
            "hard-drive"
        }
    }

    fn table(d: &Arc<Disk>) -> &'static str {
        if block::is_gpt(d) {
            "GPT"
        } else if block::has_partitions(d) {
            "MBR"
        } else {
            "Nessuna"
        }
    }
}

impl App for Disks {
    fn title(&self) -> String {
        String::from("Gestione disco")
    }

    fn icon(&self) -> &str {
        "disks"
    }

    fn kind(&self) -> &'static str {
        "disks"
    }

    fn size(&self) -> (i32, i32) {
        (940, 600)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        let kit = ui::kit();
        kit.caps(c, Font::Caps, area.x + 20, area.y + 24, "Dischi", 2, ui::text_faint());
        for (i, d) in self.disks.iter().enumerate() {
            let r = Self::disk_rect(area, i);
            if i == self.selected {
                c.fill_round(r, 12, ui::sel());
            } else if self.hot == Some(Hot::Disk(i)) {
                c.fill_round(r, 12, ui::hover());
            }
            kit.icon_mid(c, Self::icon_of(d), 22, r.x + 26, r.y + r.h / 2, ui::text());
            let model = if d.model.trim().is_empty() { d.name.as_str() } else { d.model.trim() };
            kit.text_fit(c, Font::Strong, r.x + 50, r.y + 21, r.w - 60, model, ui::text());
            kit.text_mid(c, Font::Small, r.x + 50, r.y + 42, &format!("{} · {}", Size(d.size_bytes()), Self::kind_of(d)), ui::text_dim());
        }
        let m = Self::main(area);
        let Some(disk) = self.disks.get(self.selected).cloned() else {
            text::draw_centered(c, Font::Body, m.x + m.w / 2, m.y + m.h / 2, "Nessun disco", ui::text_dim());
            return;
        };
        // The disk.
        let model = if disk.model.trim().is_empty() { disk.name.clone() } else { String::from(disk.model.trim()) };
        text::draw(c, Font::Heading, m.x, m.y + 4, &model, ui::text());
        let mut facts = format!("{} · {} · {} · partizioni: {}", disk.name, Size(disk.size_bytes()), Self::kind_of(&disk), Self::table(&disk));
        if disk.readonly {
            facts.push_str(" · sola lettura");
        }
        text::draw(c, Font::Body, m.x, m.y + 36, &facts, ui::text_dim());
        // The bar: each partition to scale (at least a sliver).
        let bar = Self::bar_rect(area);
        c.fill_round(bar, 10, ui::cell());
        let total = disk.sectors.max(1);
        for (i, p) in self.parts.iter().enumerate() {
            let x = bar.x + (p.start as i128 * bar.w as i128 / total as i128) as i32;
            let w = ((p.disk.sectors as i128 * bar.w as i128 / total as i128) as i32).max(6).min(bar.right() - x);
            let r = Rect::new(x, bar.y, w, bar.h);
            let col = COLORS[i % COLORS.len()];
            c.fill_round(r.grow(-2), 8, col);
            // How full, darker.
            if let Some((_, _, _, t, f)) = &p.volume {
                if *t > 0 {
                    let used = ((t - f) as i128 * (r.w - 4) as i128 / *t as i128) as i32;
                    c.fill_round(Rect::new(r.x + 2, r.bottom() - 8, used.max(0), 6), 3, 0x99FF_FFFF);
                }
            }
            if w > 70 {
                let name = p.volume.as_ref().map_or(p.disk.kind.as_str(), |v| v.1);
                kit.text_fit(c, Font::Strong, r.x + 10, r.y + 18, w - 16, name, 0xFFFF_FFFF);
            }
        }
        // The partitions.
        let saved = c.clip();
        let list = Rect::new(m.x, bar.bottom() + 16, m.w, m.bottom() - bar.bottom() - 40);
        c.set_clip(saved.intersect(&list));
        for (i, p) in self.parts.iter().enumerate() {
            let r = self.part_rect(area, i);
            c.fill_round(r, 14, ui::pane());
            c.stroke_round(r, 14, 1, ui::line());
            c.fill_round(Rect::new(r.x + 14, r.y + 18, 12, 12), 4, COLORS[i % COLORS.len()]);
            let size = Size(p.disk.sectors * p.disk.sector_size as u64);
            match &p.volume {
                Some((name, fs_kind, label, t, f)) => {
                    let title = if label.is_empty() { format!("{name}:") } else { format!("{label} ({name}:)") };
                    text::draw(c, Font::Strong, r.x + 36, r.y + 14, &title, ui::text());
                    let line = format!("{fs_kind} · {size} · liberi {} su {}", Size(*f), Size(*t));
                    text::draw(c, Font::Small, r.x + 36, r.y + 38, &line, ui::text_dim());
                    // A meter of how full.
                    let mw = 160.min(r.w / 4);
                    let mr = Rect::new(r.x + 36, r.y + 58, mw, 5);
                    c.fill_round(mr, 2, ui::cell());
                    if *t > 0 {
                        let used = ((t - f) as i128 * mw as i128 / *t as i128) as i32;
                        let full = f * 10 < *t;
                        c.fill_round(Rect::new(mr.x, mr.y, used, 5), 2, if full { 0xFFFF_3B30 } else { ui::accent() });
                    }
                    ui::button(c, Self::open_rect(r), "Apri", false, self.hot == Some(Hot::Open(i)));
                    if self.removable() {
                        ui::button(c, Self::eject_rect(r), "Espelli", true, self.hot == Some(Hot::Eject(i)));
                    }
                }
                None => {
                    let kind = if p.disk.kind.is_empty() { "Sconosciuta" } else { p.disk.kind.as_str() };
                    text::draw(c, Font::Strong, r.x + 36, r.y + 14, &format!("{} ({})", p.disk.name, kind), ui::text());
                    text::draw(c, Font::Small, r.x + 36, r.y + 38, &format!("{size} · non montata"), ui::text_dim());
                }
            }
        }
        c.set_clip(saved);
        if !self.note.is_empty() {
            text::draw(c, Font::Small, m.x, m.bottom() - 16, &self.note, ui::text_dim());
        }
    }

    fn press(&mut self, x: i32, y: i32, _double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        match self.hit(area, ax, ay) {
            Some(Hot::Disk(i)) => {
                self.selected = i;
                self.scroll = 0;
                self.note.clear();
                self.reload();
            }
            Some(Hot::Open(i)) => {
                if let Some((name, ..)) = self.parts.get(i).and_then(|p| p.volume.as_ref()) {
                    return Action::OpenFile(format!("{name}:/"));
                }
            }
            Some(Hot::Eject(i)) => {
                if let Some((name, ..)) = self.parts.get(i).and_then(|p| p.volume.clone()) {
                    self.note = match fs::unmount(&name) {
                        Ok(()) => format!("{name}: espulso, puoi scollegarlo"),
                        Err(e) => format!("{name}: non espulso ({e})"),
                    };
                    self.reload();
                }
            }
            None => return Action::None,
        }
        Action::Redraw
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let h = at.and_then(|(x, y)| self.hit(area, area.x + x, area.y + y));
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let old = self.scroll;
        let max = (self.parts.len() as i32 * (PART_H + 8) - 260).max(0);
        self.scroll = (self.scroll + lines * 40).clamp(0, max);
        old != self.scroll
    }

    fn tick(&mut self) -> bool {
        // Disks come and go (USB sticks): look again every two seconds.
        if crate::time::uptime_ms() < self.seen + 2000 {
            return false;
        }
        let sig = |d: &Disks| (d.disks.len(), d.parts.iter().map(|p| p.volume.as_ref().map_or(0, |v| v.4)).sum::<u64>(), d.parts.len());
        let before = sig(self);
        self.reload();
        sig(self) != before
    }
}
