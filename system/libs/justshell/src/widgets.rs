//! The desktop's widgets and chips. Only widgets live on the desktop (the
//! apps are in the launchpad): they sit on a grid of square cells, in three
//! sizes (one cell, two side by side, two by two), anywhere the grid is
//! free. The grid keeps out of the clock, of the chips' corner (top right:
//! a volume plugged in, a system warning) and of the dock.
//!
//! Units are logical pixels, relative to the monitor's top left corner.

use alloc::string::String;
use alloc::vec::Vec;

use crate::anim::{Drop, DROP_MS};

/// A cell's side, the room between cells, the room round the grid.
pub const CELL: i32 = 148;
pub const GAP: i32 = 16;
pub const MARGIN: i32 = 20;
/// The grid's top (the clock floats in the middle of it: its cells are
/// kept free) and the room the dock takes at the bottom.
pub const TOP: i32 = 16;
pub const BOTTOM: i32 = 104;
/// The chips' corner: top right, this wide, room for this many chips (more
/// show as one "+n" chip).
pub const CHIP_W: i32 = 252;
pub const CHIP_H: i32 = 40;
pub const CHIP_GAP: i32 = 8;
pub const CHIPS_SHOWN: usize = 3;

/// A launchpad folder's name, kept in the widget (short, with no `:` or
/// `,`, which the setting uses).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FolderName {
    bytes: [u8; FolderName::MAX],
    len: u8,
}

impl FolderName {
    pub const MAX: usize = 40;

    pub fn new(name: &str) -> Option<FolderName> {
        let name = name.trim();
        if name.is_empty() || name.len() > Self::MAX || name.contains([':', ',', '=']) {
            return None;
        }
        let mut bytes = [0; Self::MAX];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Some(FolderName { bytes, len: name.len() as u8 })
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

/// What a widget shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Greeting,
    Calendar,
    System,
    Music,
    Notes,
    Reminders,
    Events,
    Battery,
    Storage,
    /// A folder of the launchpad: its apps, to open from the desktop.
    Folder(FolderName),
    /// An app's own widget, by its app id: what the app writes in its
    /// `widget.json` (see `docs/widget.md`).
    App(FolderName),
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Greeting,
        Kind::Calendar,
        Kind::Events,
        Kind::Reminders,
        Kind::Notes,
        Kind::Music,
        Kind::System,
        Kind::Battery,
        Kind::Storage,
    ];

    /// A launchpad folder's widget.
    pub fn folder(name: &str) -> Option<Kind> {
        FolderName::new(name).map(Kind::Folder)
    }

    /// An app's widget (`app_id`, as `dev.justos.meteo`).
    pub fn app(app_id: &str) -> Option<Kind> {
        FolderName::new(app_id).map(Kind::App)
    }

    /// The app id, if it is an app's widget.
    pub fn app_id(&self) -> Option<&str> {
        match self {
            Kind::App(n) => Some(n.as_str()),
            _ => None,
        }
    }

    /// The folder it shows, if it is a folder's.
    pub fn folder_name(&self) -> Option<&str> {
        match self {
            Kind::Folder(n) => Some(n.as_str()),
            _ => None,
        }
    }

    /// What it is called in the settings: its id, and a folder's name
    /// ("folder=Giochi").
    pub fn key(self) -> String {
        match self {
            Kind::Folder(n) => alloc::format!("folder={}", n.as_str()),
            Kind::App(n) => alloc::format!("app={}", n.as_str()),
            k => String::from(k.id()),
        }
    }

    pub fn from_key(key: &str) -> Option<Kind> {
        if let Some(id) = key.strip_prefix("app=") {
            return Kind::app(id);
        }
        match key.strip_prefix("folder=") {
            Some(name) => Kind::folder(name),
            None => Kind::from_id(key),
        }
    }

    /// Its name in the settings.
    pub fn id(self) -> &'static str {
        match self {
            Kind::Greeting => "greeting",
            Kind::Calendar => "calendar",
            Kind::System => "system",
            Kind::Music => "music",
            Kind::Notes => "notes",
            Kind::Reminders => "reminders",
            Kind::Events => "events",
            Kind::Battery => "battery",
            Kind::Storage => "storage",
            Kind::Folder(_) => "folder",
            Kind::App(_) => "app",
        }
    }

    pub fn from_id(id: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.id() == id)
    }

    /// Its name and what it shows, in the gallery.
    pub fn title(self) -> &'static str {
        match self {
            Kind::Greeting => "Saluto",
            Kind::Calendar => "Calendario",
            Kind::System => "Sistema",
            Kind::Music => "Musica",
            Kind::Notes => "Note",
            Kind::Reminders => "Promemoria",
            Kind::Events => "Eventi",
            Kind::Battery => "Batteria",
            Kind::Storage => "Spazio",
            Kind::Folder(_) => "Cartella",
            Kind::App(_) => "App",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Kind::Greeting => "Il saluto e la data",
            Kind::Calendar => "Oggi, o tutto il mese",
            Kind::System => "Memoria, rete e da quanto è acceso",
            Kind::Music => "Il brano che suona, con i comandi",
            Kind::Notes => "L'ultima nota",
            Kind::Reminders => "Le cose da fare",
            Kind::Events => "I prossimi eventi",
            Kind::Battery => "La carica della batteria",
            Kind::Storage => "Lo spazio libero dei dischi",
            Kind::Folder(_) => "Le app di una cartella del launchpad",
            Kind::App(_) => "Il widget di un'app",
        }
    }

    /// Its symbol (a name of lucide.dev).
    pub fn icon(self) -> &'static str {
        match self {
            Kind::Greeting => "sun",
            Kind::Calendar => "calendar",
            Kind::System => "activity",
            Kind::Music => "music",
            Kind::Notes => "notebook-pen",
            Kind::Reminders => "list-checks",
            Kind::Events => "calendar-clock",
            Kind::Battery => "battery-medium",
            Kind::Storage => "hard-drive",
            Kind::Folder(_) => "folder",
            Kind::App(_) => "app-window",
        }
    }

    /// The sizes it comes in, smallest first.
    pub fn sizes(self) -> &'static [Size] {
        match self {
            Kind::Greeting => &[Size::Medium],
            Kind::Calendar => &[Size::Small, Size::Large],
            Kind::System | Kind::Music | Kind::Battery | Kind::Storage => &[Size::Small, Size::Medium],
            Kind::Notes | Kind::Reminders | Kind::Events => &[Size::Medium, Size::Large],
            Kind::Folder(_) | Kind::App(_) => &[Size::Small, Size::Medium, Size::Large],
        }
    }

    /// The size it comes in when added.
    pub fn first_size(self) -> Size {
        match self {
            Kind::Calendar => Size::Large,
            Kind::System | Kind::Music | Kind::Folder(_) | Kind::App(_) => Size::Medium,
            _ => self.sizes()[0],
        }
    }

    /// The next size up (`up`) or down, if it has one.
    pub fn step(self, size: Size, up: bool) -> Option<Size> {
        let s = self.sizes();
        let i = s.iter().position(|x| *x == size)?;
        if up {
            s.get(i + 1).copied()
        } else {
            i.checked_sub(1).map(|i| s[i])
        }
    }
}

/// One cell; two side by side; two by two.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Small,
    Medium,
    Large,
}

impl Size {
    /// Columns and rows.
    pub fn cells(self) -> (i32, i32) {
        match self {
            Size::Small => (1, 1),
            Size::Medium => (2, 1),
            Size::Large => (2, 2),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Size::Small => "s",
            Size::Medium => "m",
            Size::Large => "l",
        }
    }

    fn from_id(id: &str) -> Option<Size> {
        [Size::Small, Size::Medium, Size::Large].into_iter().find(|s| s.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Size::Small => "Piccolo",
            Size::Medium => "Medio",
            Size::Large => "Grande",
        }
    }
}

/// A widget where it is on the grid (its top left cell).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Placed {
    pub kind: Kind,
    pub size: Size,
    pub col: i32,
    pub row: i32,
}

/// A rectangle in units: x, y, width, height.
pub type Box4 = (i32, i32, i32, i32);

fn overlaps(a: Box4, b: Box4) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

/// The grid on a monitor `w` x `h`, with the places it keeps free.
#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    pub cols: i32,
    pub rows: i32,
    /// Where no widget goes: the clock, the chips' corner.
    pub kept: Vec<Box4>,
}

impl Grid {
    /// The grid of a monitor `w` x `h` whose clock is at `clock`.
    pub fn new(w: i32, h: i32, clock: Box4) -> Grid {
        let step = CELL + GAP;
        let cols = ((w - 2 * MARGIN + GAP) / step).max(0);
        let rows = ((h - TOP - BOTTOM + GAP) / step).max(0);
        let chips = chips_corner(w);
        Grid { cols, rows, kept: alloc::vec![clock, chips] }
    }

    /// Where a cell starts.
    pub fn at(&self, col: i32, row: i32) -> (i32, i32) {
        (MARGIN + col * (CELL + GAP), TOP + row * (CELL + GAP))
    }

    /// A widget's rectangle.
    pub fn rect(&self, p: &Placed) -> Box4 {
        let (x, y) = self.at(p.col, p.row);
        let (c, r) = p.size.cells();
        (x, y, c * CELL + (c - 1) * GAP, r * CELL + (r - 1) * GAP)
    }

    /// The cell nearest to a widget's top left corner at `x`, `y`.
    pub fn cell_near(&self, x: i32, y: i32) -> (i32, i32) {
        let step = CELL + GAP;
        let col = (x - MARGIN + step / 2).div_euclid(step);
        let row = (y - TOP + step / 2).div_euclid(step);
        (col, row)
    }

    /// The whole grid, for a widget dragged over it.
    pub fn bounds(&self) -> Box4 {
        let (x, y) = self.at(0, 0);
        (x, y, self.cols * (CELL + GAP) - GAP, self.rows * (CELL + GAP) - GAP)
    }
}

/// The chips' corner on a monitor `w` wide.
pub fn chips_corner(w: i32) -> Box4 {
    let n = CHIPS_SHOWN as i32;
    (w - MARGIN - CHIP_W, TOP, CHIP_W, n * CHIP_H + (n - 1) * CHIP_GAP)
}

/// The widgets on the desktop.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub items: Vec<Placed>,
}

impl Layout {
    /// The first widgets: the greeting, the month and the system.
    pub fn first(grid: &Grid) -> Layout {
        let mut l = Layout::default();
        for k in [Kind::Greeting, Kind::Calendar, Kind::System] {
            l.add(grid, k);
        }
        l
    }

    /// From the settings: "greeting:m:0:0,calendar:l:0:1,folder=Giochi:m:2:0" (what does not
    /// fit any more goes where there is room, or waits for it).
    pub fn parse(s: &str, grid: &Grid) -> Layout {
        let mut l = Layout::default();
        for part in s.split(',') {
            let mut f = part.split(':');
            let (Some(k), Some(z), Some(c), Some(r)) = (f.next(), f.next(), f.next(), f.next()) else { continue };
            let (Some(kind), Some(size), Ok(col), Ok(row)) = (Kind::from_key(k.trim()), Size::from_id(z), c.parse(), r.parse()) else {
                continue;
            };
            if !kind.sizes().contains(&size) || l.items.iter().any(|p| p.kind == kind) {
                continue;
            }
            l.items.push(Placed { kind, size, col, row });
        }
        l.fit(grid);
        l
    }

    pub fn to_setting(&self) -> String {
        let mut s = String::new();
        for (i, p) in self.items.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&alloc::format!("{}:{}:{}:{}", p.kind.key(), p.size.id(), p.col, p.row));
        }
        s
    }

    pub fn has(&self, kind: Kind) -> bool {
        self.items.iter().any(|p| p.kind == kind)
    }

    /// Whether `size` fits at `col`, `row`, all but widget `except`.
    pub fn free(&self, grid: &Grid, size: Size, col: i32, row: i32, except: Option<usize>) -> bool {
        let (c, r) = size.cells();
        if col < 0 || row < 0 || col + c > grid.cols || row + r > grid.rows {
            return false;
        }
        let me = grid.rect(&Placed { kind: Kind::Greeting, size, col, row });
        if grid.kept.iter().any(|k| overlaps(me, *k)) {
            return false;
        }
        !self.items.iter().enumerate().any(|(i, p)| Some(i) != except && overlaps(me, grid.rect(p)))
    }

    /// The free place for `size` nearest to `col`, `row` (by its distance
    /// on the screen), all but widget `except`.
    pub fn nearest(&self, grid: &Grid, size: Size, col: i32, row: i32, except: Option<usize>) -> Option<(i32, i32)> {
        let mut best: Option<((i32, i32), i32)> = None;
        for r in 0..grid.rows {
            for c in 0..grid.cols {
                if !self.free(grid, size, c, r, except) {
                    continue;
                }
                let (dc, dr) = (c - col, r - row);
                let d = dc * dc + dr * dr;
                if best.is_none_or(|(_, b)| d < b) {
                    best = Some(((c, r), d));
                }
            }
        }
        best.map(|b| b.0)
    }

    /// The first free place for `size`, down the columns from the left.
    pub fn first_free(&self, grid: &Grid, size: Size) -> Option<(i32, i32)> {
        (0..grid.cols).flat_map(|c| (0..grid.rows).map(move |r| (c, r))).find(|&(c, r)| self.free(grid, size, c, r, None))
    }

    /// A widget more, where there is room (in a smaller size if it has
    /// one that fits); false if it is there already or nothing fits.
    pub fn add(&mut self, grid: &Grid, kind: Kind) -> bool {
        self.add_where(grid, kind, |l, size| l.first_free(grid, size))
    }

    /// A widget more, at the free place nearest to `col`, `row` (where it
    /// was dropped).
    pub fn add_near(&mut self, grid: &Grid, kind: Kind, col: i32, row: i32) -> bool {
        self.add_where(grid, kind, |l, size| l.nearest(grid, size, col, row, None))
    }

    fn add_where(&mut self, _grid: &Grid, kind: Kind, place: impl Fn(&Layout, Size) -> Option<(i32, i32)>) -> bool {
        if self.has(kind) {
            return false;
        }
        let mut sizes: Vec<Size> = alloc::vec![kind.first_size()];
        sizes.extend(kind.sizes().iter().rev().filter(|s| **s != kind.first_size()));
        for size in sizes {
            if let Some((col, row)) = place(self, size) {
                self.items.push(Placed { kind, size, col, row });
                return true;
            }
        }
        false
    }

    pub fn remove(&mut self, i: usize) {
        if i < self.items.len() {
            self.items.remove(i);
        }
    }

    /// Widget `i` dropped with its top left cell at `col`, `row`: there,
    /// or at the free place nearest to it. False if it stayed.
    pub fn move_to(&mut self, grid: &Grid, i: usize, col: i32, row: i32) -> bool {
        let Some(p) = self.items.get(i).copied() else { return false };
        let Some((c, r)) = self.nearest(grid, p.size, col, row, Some(i)) else { return false };
        if (c, r) == (p.col, p.row) {
            return false;
        }
        self.items[i].col = c;
        self.items[i].row = r;
        true
    }

    /// Widget `i` in another size: where it is if it fits, else at the free
    /// place nearest to it. False if it does not fit anywhere.
    pub fn resize(&mut self, grid: &Grid, i: usize, size: Size) -> bool {
        let Some(p) = self.items.get(i).copied() else { return false };
        if p.size == size || !p.kind.sizes().contains(&size) {
            return false;
        }
        let Some((c, r)) = self.nearest(grid, size, p.col, p.row, Some(i)) else { return false };
        self.items[i] = Placed { size, col: c, row: r, ..p };
        true
    }

    /// After the screen changed: what is off the grid or on a kept place
    /// moves to the nearest free place (smaller if it must); what does not
    /// fit at all is left out.
    pub fn fit(&mut self, grid: &Grid) {
        let old = core::mem::take(&mut self.items);
        let (good, bad): (Vec<Placed>, Vec<Placed>) = old.into_iter().partition(|p| {
            let (c, r) = p.size.cells();
            p.col >= 0
                && p.row >= 0
                && p.col + c <= grid.cols
                && p.row + r <= grid.rows
                && !grid.kept.iter().any(|k| overlaps(grid.rect(p), *k))
        });
        for p in good {
            // Two that overlap (a hand-written setting): the second moves.
            if self.free(grid, p.size, p.col, p.row, None) {
                self.items.push(p);
            } else if let Some((c, r)) = self.nearest(grid, p.size, p.col, p.row, None) {
                self.items.push(Placed { col: c, row: r, ..p });
            }
        }
        for p in bad {
            let mut sizes: Vec<Size> = alloc::vec![p.size];
            sizes.extend(p.kind.sizes().iter().rev().filter(|s| **s != p.size));
            if let Some((size, (c, r))) = sizes.into_iter().find_map(|s| self.nearest(grid, s, p.col, p.row, None).map(|at| (s, at))) {
                self.items.push(Placed { size, col: c, row: r, ..p });
            }
        }
    }
}

/// A chip on the desktop: something plugged in or a system warning. `T` is
/// what it shows; `key` tells chips apart.
#[derive(Clone, Debug)]
pub struct Chip<T> {
    pub key: String,
    pub data: T,
    /// When it came, and when it started to go.
    pub at: u64,
    pub gone_at: Option<u64>,
}

impl<T> Chip<T> {
    /// Its drop: out, or back in.
    pub fn drop(&self, now: u64) -> Drop {
        let out = |t: u64| Drop::out(t.min(DROP_MS as u64) as u32);
        match self.gone_at {
            Some(g) if now >= g => Drop::back((now - g).min(DROP_MS as u64) as u32, out(g.saturating_sub(self.at))),
            _ => out(now.saturating_sub(self.at)),
        }
    }

    /// Still moving (to keep drawing frames).
    pub fn moving(&self, now: u64) -> bool {
        match self.gone_at {
            Some(g) => now < g + DROP_MS as u64,
            None => now < self.at + DROP_MS as u64,
        }
    }
}

/// The chips, coming and going as what they show comes and goes.
#[derive(Clone, Debug, Default)]
pub struct Chips<T> {
    pub list: Vec<Chip<T>>,
    /// Closed by the user: not shown again while they last.
    closed: Vec<String>,
}

impl<T: Clone + PartialEq> Chips<T> {
    pub const fn new() -> Self {
        Chips { list: Vec::new(), closed: Vec::new() }
    }

    /// What should show now, newest last: new ones come, the ones gone
    /// go, the others change in place. True if anything changed.
    pub fn sync(&mut self, now: u64, want: Vec<(String, T)>) -> bool {
        let mut changed = false;
        self.closed.retain(|k| want.iter().any(|(w, _)| w == k));
        for c in self.list.iter_mut() {
            let wanted = want.iter().find(|(k, _)| *k == c.key).filter(|(k, _)| !self.closed.contains(k));
            match (wanted, c.gone_at) {
                (Some((_, d)), None) => {
                    if c.data != *d {
                        c.data = d.clone();
                        changed = true;
                    }
                }
                (Some((_, d)), Some(_)) => {
                    // Back while it was going: it comes out again.
                    c.data = d.clone();
                    c.gone_at = None;
                    c.at = now;
                    changed = true;
                }
                (None, None) => {
                    c.gone_at = Some(now);
                    changed = true;
                }
                (None, Some(_)) => {}
            }
        }
        for (k, d) in want {
            if !self.closed.contains(&k) && !self.list.iter().any(|c| c.key == k) {
                self.list.push(Chip { key: k, data: d, at: now, gone_at: None });
                changed = true;
            }
        }
        let before = self.list.len();
        self.list.retain(|c| c.gone_at.is_none_or(|g| now < g + DROP_MS as u64));
        changed || self.list.len() != before
    }

    /// The user closed chip `key`: it goes, and stays away while it lasts.
    pub fn close(&mut self, now: u64, key: &str) {
        if !self.closed.iter().any(|k| k == key) {
            self.closed.push(String::from(key));
        }
        for c in self.list.iter_mut().filter(|c| c.key == key && c.gone_at.is_none()) {
            c.gone_at = Some(now);
        }
    }

    pub fn moving(&self, now: u64) -> bool {
        self.list.iter().any(|c| c.moving(now))
    }

    /// The chips shown, newest first, with how far down each one sits (in
    /// chips: one that comes or goes takes its room little by little).
    pub fn placed(&self, now: u64) -> Vec<(&Chip<T>, Drop, f32)> {
        let mut out = Vec::new();
        let mut slot = 0.0f32;
        for c in self.list.iter().rev() {
            let d = c.drop(now);
            out.push((c, d, slot));
            slot += d.lift.clamp(0.0, 1.0);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1024 x 768 screen with its clock in the middle at the top.
    fn small() -> Grid {
        Grid::new(1024, 768, (400, 18, 224, 44))
    }

    #[test]
    fn the_grid_keeps_out_of_the_clock_the_chips_and_the_dock() {
        let g = small();
        assert_eq!((g.cols, g.rows), (6, 4));
        let l = Layout::default();
        // The clock's cells and the chips' corner are kept.
        assert!(!l.free(&g, Size::Small, 2, 0, None));
        assert!(!l.free(&g, Size::Small, 3, 0, None));
        assert!(!l.free(&g, Size::Small, 5, 0, None));
        assert!(l.free(&g, Size::Small, 5, 1, None));
        // Above the dock.
        let (_, y, _, h) = g.rect(&Placed { kind: Kind::Battery, size: Size::Small, col: 0, row: 3 });
        assert!(y + h <= 768 - BOTTOM + GAP);
        assert!(!l.free(&g, Size::Large, 0, 3, None));
    }

    #[test]
    fn folders_are_widgets_by_name() {
        let g = small();
        let mut l = Layout::default();
        let games = Kind::folder("Giochi").unwrap();
        assert_eq!(games.folder_name(), Some("Giochi"));
        assert!(Kind::folder("a:b").is_none() && Kind::folder("  ").is_none());
        assert!(l.add_near(&g, games, 4, 2));
        assert_eq!(l.items[0].size, Size::Medium);
        // Near where it was dropped, and once per folder.
        assert!(l.items[0].row >= 1 && l.items[0].col >= 3);
        assert!(!l.add(&g, games));
        assert!(l.add(&g, Kind::folder("Produttività").unwrap()));
        let back = Layout::parse(&l.to_setting(), &g);
        assert_eq!(back, l);
        assert!(l.to_setting().contains("folder=Giochi:m:"));
    }

    #[test]
    fn an_apps_widget_keeps_its_app_id() {
        let k = Kind::app("dev.justos.meteo").unwrap();
        assert_eq!(k.key(), "app=dev.justos.meteo");
        assert_eq!(Kind::from_key("app=dev.justos.meteo"), Some(k));
        assert_eq!(k.app_id(), Some("dev.justos.meteo"));
        assert_eq!(Kind::from_key("app="), None);
    }

    #[test]
    fn widgets_go_where_there_is_room() {
        let g = small();
        let mut l = Layout::first(&g);
        assert_eq!(l.items[0], Placed { kind: Kind::Greeting, size: Size::Medium, col: 0, row: 0 });
        assert_eq!(l.items[1], Placed { kind: Kind::Calendar, size: Size::Large, col: 0, row: 1 });
        assert_eq!(l.items[2].kind, Kind::System);
        // No two in one place, and once only.
        assert!(!l.add(&g, Kind::System));
        for k in Kind::ALL {
            l.add(&g, k);
        }
        for (i, a) in l.items.iter().enumerate() {
            for b in &l.items[i + 1..] {
                assert!(!overlaps(g.rect(a), g.rect(b)), "{a:?} {b:?}");
            }
            assert!(g.kept.iter().all(|k| !overlaps(g.rect(a), *k)));
        }
    }

    #[test]
    fn a_widget_dropped_goes_to_the_free_place_nearest() {
        let g = small();
        let mut l = Layout::first(&g);
        let sys = l.items.iter().position(|p| p.kind == Kind::System).unwrap();
        // Where it is free: there.
        assert!(l.move_to(&g, sys, 4, 2));
        assert_eq!((l.items[sys].col, l.items[sys].row), (4, 2));
        // On the calendar: next to it.
        assert!(l.move_to(&g, sys, 1, 1));
        let p = l.items[sys];
        assert!(!overlaps(g.rect(&p), g.rect(&l.items[1])));
        assert!(p.col == 2 || p.col == 3, "{p:?}");
    }

    #[test]
    fn a_widget_grows_where_it_is_or_moves_to_grow() {
        let g = small();
        let mut l = Layout::default();
        l.items.push(Placed { kind: Kind::Notes, size: Size::Medium, col: 4, row: 3 });
        // No room below: it grows where there is.
        assert!(l.resize(&g, 0, Size::Large));
        let p = l.items[0];
        assert_eq!(p.size, Size::Large);
        assert!(p.row + 2 <= g.rows);
        assert!(!l.resize(&g, 0, Size::Small), "Notes has no small size");
        assert_eq!(Kind::Notes.step(Size::Large, false), Some(Size::Medium));
        assert_eq!(Kind::Notes.step(Size::Large, true), None);
    }

    #[test]
    fn the_layout_is_kept_in_the_settings() {
        let g = small();
        let l = Layout::first(&g);
        let s = l.to_setting();
        assert_eq!(Layout::parse(&s, &g), l);
        // Junk, twice the same, a size it has not: left out.
        let l = Layout::parse("greeting:m:0:0,greeting:m:4:2,clock:s:1:1,notes:s:4:1,music:s:4:2", &g);
        assert_eq!(l.items.len(), 2);
    }

    #[test]
    fn on_a_smaller_screen_what_does_not_fit_moves() {
        let big = Grid::new(1440, 900, (600, 18, 240, 44));
        let mut l = Layout::first(&big);
        l.items.push(Placed { kind: Kind::Music, size: Size::Medium, col: 6, row: 3 });
        assert!(l.free(&big, Size::Small, 5, 4, None) || big.rows >= 4);
        let s = l.to_setting();
        let small = small();
        let l = Layout::parse(&s, &small);
        assert!(l.has(Kind::Music));
        for p in &l.items {
            let (c, r) = p.size.cells();
            assert!(p.col + c <= small.cols && p.row + r <= small.rows);
        }
    }

    #[test]
    fn chips_come_and_go_with_what_they_show() {
        let mut c: Chips<u32> = Chips::new();
        assert!(c.sync(0, alloc::vec![(String::from("usb"), 1)]));
        assert!(!c.sync(100, alloc::vec![(String::from("usb"), 1)]));
        // A new one comes on top; one changes in place.
        assert!(c.sync(200, alloc::vec![(String::from("usb"), 2), (String::from("battery"), 9)]));
        let placed = c.placed(200 + DROP_MS as u64);
        assert_eq!(placed[0].0.key, "battery");
        assert_eq!(placed[1].0.data, 2);
        assert!((placed[1].2 - 1.0).abs() < 1e-3);
        // Gone: it goes back in, then is no more.
        assert!(c.sync(2000, alloc::vec![(String::from("battery"), 9)]));
        assert_eq!(c.list.len(), 2);
        c.sync(2000 + DROP_MS as u64, alloc::vec![(String::from("battery"), 9)]);
        assert_eq!(c.list.len(), 1);
        // Closed by the user: away while it lasts, back if it comes again.
        c.close(3000, "battery");
        c.sync(3000 + DROP_MS as u64, alloc::vec![(String::from("battery"), 9)]);
        assert!(c.list.is_empty());
        c.sync(4000, alloc::vec![]);
        c.sync(5000, alloc::vec![(String::from("battery"), 8)]);
        assert_eq!(c.list.len(), 1);
    }
}
