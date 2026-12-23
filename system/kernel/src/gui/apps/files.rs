//! File: the file manager, in just UI. Places on the left as a sidebar's
//! navigation (rows joined in a group, the one open a white pill, its
//! neighbours rounding round it: just UI's corner game), the folder on the
//! right: a header with the back button, the folder's name and how many
//! things it holds, then the items as tiles with Lucide's symbols (pictures
//! as thumbnails). Tabs above it, as a ButtonGroup, when more than one
//! folder is open.
//!
//! The search (Ctrl+F, the magnifier, or just typing): a field in place of
//! the folder's name, where to look (this folder, the home, everywhere) and
//! what kind of thing, then what was found as rows, best first: the
//! letters that matched lit, where each one is, or the line of the file
//! that says what was typed. See [`filefind`] and `justshell::filesearch`.

use super::filefind::{self, Finder};
use crate::fs::{self, Path};
use crate::gui::dnd;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::res;
use crate::gui::text::{self, Font};
use crate::gui::thumbs::{self, Thumb};
use crate::gui::ui;
use crate::gui::wm::{Action, App};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use justshell::filesearch::Kind;

const SIDEBAR: i32 = 196;
const TILE_W: i32 = 104;
const TILE_H: i32 = 108;
const HEADER: i32 = 66;
/// A place's row in the sidebar, and the step to the next (3 apart).
const PLACE_H: i32 = 36;
const PLACE_STEP: i32 = 39;
/// An item's icon (the icon theme's picture), across.
const ICON: i32 = 64;
/// The tab bar's height, when there are tabs.
const TABS_H: i32 = 38;
/// The box a picture's thumbnail fits in, centred where the icon would be.
const THUMB_W: i32 = 76;
const THUMB_H: i32 = 56;
/// The middle of the icon (and of a thumbnail), from the top of its tile.
const ICON_MID: i32 = 38;
/// The search's bar under the header: where, and what kind.
const FILTER_H: i32 = 46;
/// A row of what the search found, and its icon.
const ROW_H: i32 = 54;
const ROW_ICON: i32 = 36;
/// The box a picture's thumbnail fits in, in a row.
const ROW_THUMB_W: i32 = 44;
const ROW_THUMB_H: i32 = 38;
/// Rows shown at most (the best ones).
const LIMIT: usize = 500;
/// The search's share of a frame, in nanoseconds.
const STEP_NS: u64 = 5_000_000;

const PLACES: [(&str, &str); 9] = [
    ("Home", "sys:/home"),
    ("Scrivania", "sys:/home/Scrivania"),
    ("Documenti", "sys:/home/Documenti"),
    ("Scaricati", "sys:/home/Scaricati"),
    ("Immagini", "sys:/home/Immagini"),
    ("Musica", "sys:/home/Musica"),
    ("Video", "sys:/home/Video"),
    ("Cestino", "sys:/home/Cestino"),
    ("Sistema", "sys:/"),
];

struct Item {
    name: String,
    dir: bool,
    size: u64,
    modified: u64,
    preview: Preview,
    /// Found by the search: the folder it is in.
    at: Option<String>,
    /// The letters of the name that matched the search (byte ranges).
    marks: Vec<(usize, usize)>,
    /// Found by what it says: the line, and the words in it.
    says: Option<(String, (usize, usize))>,
}

/// Where the search looks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The folder it started from, and below.
    Here,
    Home,
    /// Every volume.
    All,
}

struct Search {
    text: String,
    /// Keys go to the field (and the caret shows).
    focus: bool,
    scope: Scope,
    /// The folder shown when the search started.
    from: Path,
    kind: Kind,
    finder: Finder,
    /// Was it walking at the last frame? (Its end is drawn.)
    walking: bool,
}

/// What a tile shows in place of the type icon.
enum Preview {
    /// Nothing: not a picture, or one without a thumbnail (too large, not
    /// readable).
    None,
    /// A picture whose thumbnail is being made: the type icon meanwhile.
    Wanted,
    Ready(Arc<Canvas>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Do {
    Open,
    Rename,
    ToBin,
    Delete,
    NewFolder,
    EmptyBin,
    OpenTab,
    /// A thing found: its folder, with it selected.
    Reveal,
    /// The kind of thing searched.
    Kind(Kind),
    /// "Apri con": a built-in app other than the file's usual one.
    OpenWith(&'static str),
    /// To the devices nearby, with JustShare.
    Share,
    /// To a phone connected with Link (by its session; None: the only one).
    ToPhone(Option<u32>),
}

/// What a click on a selected item does once the button goes up without a
/// drag (with a drag, the whole selection goes).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Up {
    Nothing,
    /// That item alone stays selected.
    Only,
    /// Ctrl+click: that item leaves the selection.
    Deselect,
}

/// What the pointer is over.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    Place(usize),
    Tab(usize),
    Item(usize),
    Back,
    NewTab,
    /// The magnifier, and the search's field.
    Find,
    Field,
    Scope(usize),
    Kind,
}

/// Where files carried over the window would land.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// A folder in the grid.
    Item(usize),
    /// The folder shown.
    Here,
    Place(usize),
    Tab(usize),
}

pub struct Files {
    trash: bool,
    /// The folder of each tab; the one shown is `dir`.
    tabs: Vec<Path>,
    tab: usize,
    dir: Path,
    items: Vec<Item>,
    /// The items selected, and the one the keyboard is on (the last clicked).
    selection: Vec<usize>,
    selected: Option<usize>,
    /// A press on an item: where (in the content), which, and what the
    /// selection becomes if the button goes up without a drag.
    press_at: Option<(i32, i32, usize, Up)>,
    /// Files dragged out of the window, for the desktop to take.
    out: Option<Vec<String>>,
    /// Where files carried over the window would land now.
    drop_at: Option<Target>,
    scroll: i32,
    /// A menu from the right button: where, and its choices.
    menu: Option<(Rect, Vec<(&'static str, Do)>)>,
    /// An item being renamed, and the name typed so far.
    renaming: Option<(usize, String)>,
    hover_menu: Option<usize>,
    /// What the pointer is over (outside the menu).
    hot: Option<Hot>,
    /// The grid's rectangle at the last drawing.
    grid_at: Rect,
    /// Items whose thumbnail arrived since the last drawing.
    fresh: Vec<usize>,
    /// The search, while open (the items are then what it found).
    search: Option<Search>,
    /// The quick look (the space bar on an item, as on macOS), while open.
    quick: Option<Quick>,
}

/// The quick look: a card over the folder with what the item holds,
/// without opening it. Space or Escape closes it, the arrows go on to the
/// next item, Enter opens the item.
struct Quick {
    index: usize,
    name: String,
    dir: bool,
    size: u64,
    modified: u64,
    look: Look,
    /// The picture fitted to the card, and the size it was fitted to.
    fitted: Option<(i32, i32, Canvas)>,
    /// The card and its close button at the last drawing.
    card: Rect,
    close: Rect,
}

enum Look {
    Picture(Canvas),
    /// The first lines of a text file.
    Text(Vec<String>),
    /// What there is to say of it: its icon, kind, size and date.
    Info,
}

/// How much of a text file the quick look reads.
const QUICK_TEXT: usize = 16 * 1024;
/// Lines of a text file shown at most.
const QUICK_LINES: usize = 200;
/// The card's largest size, and the room left round it.
const QUICK_W: i32 = 760;
const QUICK_H: i32 = 560;
const QUICK_HEAD: i32 = 56;
const QUICK_FOOT: i32 = 44;

/// What kind of thing a file is, in words.
fn kind_of(name: &str, dir: bool) -> &'static str {
    match icon_for(name, dir) {
        "file-pdf" => "Documento PDF",
        "file-image" => "Immagine",
        "file-text" => "Documento di testo",
        "file-archive" => "Archivio",
        "file-code" => "Codice sorgente",
        "file-audio" => "Audio",
        "file-exe" => "Programma Windows",
        "file-deb" => "Pacchetto Debian",
        "window" => "Applicazione",
        "file" => "File",
        "trash" => "Cestino",
        _ => "Cartella",
    }
}

fn size_text(b: u64) -> String {
    match b {
        0..=1023 => format!("{b} byte"),
        1024..=1_048_575 => format!("{} kB", b / 1024),
        _ => format!("{},{} MB", b / 1_048_576, b % 1_048_576 * 10 / 1_048_576),
    }
}

/// The start of a file as text, if it is text: UTF-8 without NULs (a
/// character cut at the end of what was read does not count).
fn as_text(data: &[u8]) -> Option<Vec<String>> {
    if data.contains(&0) {
        return None;
    }
    let s = match core::str::from_utf8(data) {
        Ok(s) => s,
        Err(e) if e.error_len().is_none() => core::str::from_utf8(&data[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    Some(s.lines().take(QUICK_LINES).map(|l| l.replace('\t', "    ").replace('\r', "")).collect())
}

const MENU_ROW: i32 = 36;
/// A place that takes the files carried over it.
const DROP_FILL: u32 = 0x1FFF_FFFF;
const DROP_EDGE: u32 = 0xB3FF_FFFF;

/// The icon of a file or folder.
pub fn icon_for(name: &str, dir: bool) -> &'static str {
    if dir {
        return match name {
            "Documenti" => "folder-documents",
            "Scaricati" => "folder-downloads",
            "Immagini" => "folder-pictures",
            "Musica" => "folder-music",
            "Video" => "folder-videos",
            "home" => "folder-home",
            "Scrivania" => "folder-desktop",
            "Cestino" => "trash",
            _ => "folder",
        };
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => "file-pdf",
        "jpg" | "jpeg" | "png" | "qoi" | "bmp" | "gif" => "file-image",
        "txt" | "md" | "odt" | "doc" | "docx" | "rtf" => "file-text",
        "zip" | "tar" | "gz" | "xz" | "jdp" | "7z" => "file-archive",
        "as" | "arcs" | "arc" | "py" | "rs" | "c" | "h" | "js" | "sh" | "toml" | "json" | "html" | "css" => "file-code",
        "mp3" | "wav" | "ogg" | "flac" => "file-audio",
        "exe" => "file-exe",
        "deb" => "file-deb",
        "app" => "window",
        _ => "file",
    }
}

impl Files {
    pub fn new(path: &str) -> Files {
        let dir = fs::abs(path).unwrap_or_else(|_| Path::root("sys"));
        let mut f = Files {
            trash: false,
            tabs: alloc::vec![dir.clone()],
            tab: 0,
            dir,
            items: Vec::new(),
            selection: Vec::new(),
            selected: None,
            press_at: None,
            out: None,
            drop_at: None,
            scroll: 0,
            menu: None,
            renaming: None,
            hover_menu: None,
            hot: None,
            grid_at: Rect::EMPTY,
            fresh: Vec::new(),
            search: None,
            quick: None,
        };
        f.reload();
        f
    }

    /// The bin: a Files window of its own kind.
    pub fn trash() -> Files {
        let mut f = Files::new("sys:/home/Cestino");
        f.trash = true;
        f
    }

    /// Lists the folder shown (ending the search, if open).
    fn reload(&mut self) {
        self.search = None;
        self.quick = None;
        self.items = fs::list_dir(&self.dir)
            .map(|list| list.into_iter().filter(|(_, st)| !st.hidden).map(|(e, st)| self.item(e.name, &st)).collect())
            .unwrap_or_default();
        self.selection.clear();
        self.selected = None;
        self.scroll = 0;
        self.fresh.clear();
    }

    /// An entry of the folder. A picture shows the thumbnail made before
    /// at once, so listing the folder again does not flash its icon.
    fn item(&self, name: String, st: &fs::Stat) -> Item {
        let dir = st.kind == justfs::Kind::Dir;
        let it = Item { name, dir, size: st.size, modified: st.modified, preview: Preview::None, at: None, marks: Vec::new(), says: None };
        self.with_preview(it)
    }

    /// A picture's thumbnail, at once if it was made before.
    fn with_preview(&self, mut it: Item) -> Item {
        if !it.dir && it.size <= thumbs::MAX_FILE && thumbs::is_picture(&it.name) {
            it.preview = match thumbs::cached(&self.thumb_key(&it, crate::gui::scale())) {
                Some(t) => Preview::Ready(t),
                None => Preview::Wanted,
            };
        }
        it
    }

    /// Which thumbnail an item shows, at `scale` pixels per unit (smaller
    /// in a row of what was found).
    fn thumb_key(&self, it: &Item, scale: i32) -> thumbs::Key {
        let (w, h) = if it.at.is_some() { (ROW_THUMB_W, ROW_THUMB_H) } else { (THUMB_W, THUMB_H) };
        thumbs::Key { path: format!("{}", self.path_of(it)), size: it.size, modified: it.modified, w, h, scale }
    }

    /// Where an item is: in the folder shown, or where the search found it.
    fn path_of(&self, it: &Item) -> Path {
        match &it.at {
            Some(dir) => fs::abs(&filefind::join(dir, &it.name)).unwrap_or_else(|_| self.dir.join(&it.name)),
            None => self.dir.join(&it.name),
        }
    }

    /// Is the window showing what the search found (rows, not tiles)?
    fn results(&self) -> bool {
        self.search.is_some()
    }

    /// The items in sight at the last drawing.
    fn in_sight(&self) -> core::ops::Range<usize> {
        let g = self.grid_at;
        let (first, last) = if self.results() {
            ((self.scroll / ROW_H) as usize, ((self.scroll + g.h) / ROW_H + 1) as usize)
        } else {
            let cols = (g.w / TILE_W).max(1) as usize;
            ((self.scroll / TILE_H) as usize * cols, ((self.scroll + g.h) / TILE_H + 1) as usize * cols)
        };
        first.min(self.items.len())..last.min(self.items.len())
    }

    /// Item `i`'s tile in the grid, or its row in what was found.
    fn tile(&self, grid: Rect, cols: i32, i: usize) -> Rect {
        if self.results() {
            return Rect::new(grid.x, grid.y + i as i32 * ROW_H - self.scroll, grid.w, ROW_H);
        }
        let (col, row) = (i as i32 % cols, i as i32 / cols);
        Rect::new(grid.x + col * TILE_W, grid.y + row * TILE_H - self.scroll, TILE_W, TILE_H)
    }

    /// How far the items scroll at most.
    fn max_scroll(&self) -> i32 {
        let g = self.grid_at;
        let h = if self.results() {
            self.items.len() as i32 * ROW_H
        } else {
            let cols = (g.w / TILE_W).max(1);
            (self.items.len() as i32 + cols - 1) / cols * TILE_H
        };
        (h - g.h.max(1)).max(0)
    }

    /// Scrolls so that item `i` is in sight.
    fn show_item(&mut self, i: usize) {
        let g = self.grid_at;
        let (top, h) = if self.results() {
            (i as i32 * ROW_H, ROW_H)
        } else {
            let cols = (g.w / TILE_W).max(1);
            (i as i32 / cols * TILE_H, TILE_H)
        };
        if top < self.scroll {
            self.scroll = top;
        } else if top + h > self.scroll + g.h {
            self.scroll = top + h - g.h;
        }
        self.scroll = self.scroll.clamp(0, self.max_scroll());
    }

    /// Only item `i` selected.
    fn select_only(&mut self, i: usize) {
        self.selection.clear();
        self.selection.push(i);
        self.selected = Some(i);
    }

    fn select_none(&mut self) {
        self.selection.clear();
        self.selected = None;
    }

    /// The names of the selected items, in the folder's order.
    fn selected_names(&self) -> Vec<String> {
        self.items.iter().enumerate().filter(|(i, _)| self.selection.contains(i)).map(|(_, it)| it.name.clone()).collect()
    }

    /// The selected items as absolute paths.
    fn selected_paths(&self) -> Vec<String> {
        self.items.iter().enumerate().filter(|(i, _)| self.selection.contains(i)).map(|(_, it)| format!("{}", self.path_of(it))).collect()
    }

    /// The item under a point of the window (absolute coordinates).
    fn item_at(&self, ax: i32, ay: i32, area: Rect) -> Option<usize> {
        let (grid, cols) = self.grid(area);
        if !grid.contains(ax, ay) {
            return None;
        }
        if self.results() {
            let i = ((ay - grid.y + self.scroll) / ROW_H) as usize;
            return (i < self.items.len()).then_some(i);
        }
        let col = (ax - grid.x) / TILE_W;
        let row = (ay - grid.y + self.scroll) / TILE_H;
        let i = (row * cols + col) as usize;
        (col < cols && i < self.items.len()).then_some(i)
    }

    fn place_rect(i: usize, area: Rect) -> Rect {
        Rect::new(area.x + 12, area.y + 44 + i as i32 * PLACE_STEP, SIDEBAR - 26, PLACE_H)
    }

    /// The back button, in the folder's header.
    fn back_btn(&self, area: Rect) -> Rect {
        let c = self.content(area);
        Rect::new(c.x + 16, c.y + 15, 36, 36)
    }

    /// What is under a point of the window (absolute coordinates).
    fn hot_at(&self, ax: i32, ay: i32, area: Rect) -> Option<Hot> {
        if let Some(i) = (0..PLACES.len()).find(|&i| Self::place_rect(i, area).contains(ax, ay)) {
            return Some(Hot::Place(i));
        }
        if self.tabs.len() > 1 {
            let (rects, plus) = self.tab_rects(area);
            if let Some(i) = rects.iter().position(|r| r.contains(ax, ay)) {
                return Some(Hot::Tab(i));
            }
            if plus.contains(ax, ay) {
                return Some(Hot::NewTab);
            }
        }
        if self.back_btn(area).contains(ax, ay) {
            return Some(Hot::Back);
        }
        if self.results() {
            if self.field_rect(area).contains(ax, ay) {
                return Some(Hot::Field);
            }
            if let Some(i) = self.scope_rects(area).iter().position(|r| r.contains(ax, ay)) {
                return Some(Hot::Scope(i));
            }
            if self.kind_btn(area).contains(ax, ay) {
                return Some(Hot::Kind);
            }
        } else if !self.trash {
            if self.new_tab_btn(area).contains(ax, ay) {
                return Some(Hot::NewTab);
            }
            if self.find_btn(area).contains(ax, ay) {
                return Some(Hot::Find);
            }
        }
        self.item_at(ax, ay, area).map(Hot::Item)
    }

    /// Where files carried to a point of the window would land.
    fn target_at(&self, ax: i32, ay: i32, area: Rect, paths: &[String]) -> Option<Target> {
        if self.trash {
            return (self.content(area).contains(ax, ay) || area.contains(ax, ay)).then_some(Target::Here);
        }
        if let Some(i) = (0..PLACES.len()).find(|&i| Self::place_rect(i, area).contains(ax, ay)) {
            return Some(Target::Place(i));
        }
        if self.tabs.len() > 1 {
            let (rects, _) = self.tab_rects(area);
            if let Some(i) = rects.iter().position(|r| r.contains(ax, ay)) {
                return (i != self.tab).then_some(Target::Tab(i));
            }
        }
        if let Some(i) = self.item_at(ax, ay, area) {
            let it = &self.items[i];
            let path = format!("{}", self.path_of(it));
            if it.dir && !paths.contains(&path) {
                return Some(Target::Item(i));
            }
        }
        // What was found is in many folders: none of them is here.
        if self.results() || !self.content(area).contains(ax, ay) {
            return None;
        }
        // Here: unless everything comes from here (moving it would do nothing).
        let here = format!("{}", self.dir);
        let from_here = paths.iter().all(|p| fs::abs(p).is_ok_and(|p| format!("{}", p.parent()) == here));
        (!from_here || dnd_copy_held()).then_some(Target::Here)
    }

    /// The folder a target stands for.
    fn target_dir(&self, t: Target) -> Option<Path> {
        match t {
            Target::Item(i) => self.items.get(i).map(|it| self.path_of(it)),
            Target::Here => Some(self.dir.clone()),
            Target::Place(i) => {
                let p = fs::abs(PLACES.get(i)?.1).ok()?;
                if !fs::exists(&p) {
                    let _ = fs::make_dir(&p);
                }
                Some(p)
            }
            Target::Tab(i) => self.tabs.get(i).cloned(),
        }
    }

    fn do_action(&mut self, act: Do) -> Action {
        let selected = self.selected.and_then(|i| self.items.get(i).map(|it| (i, it.name.clone())));
        match act {
            Do::Open => {
                if let Some((i, _)) = selected {
                    return self.open_item(i);
                }
            }
            Do::OpenWith(id) => {
                if let Some((i, _)) = selected {
                    return Action::OpenWith(id, format!("{}", self.path_of(&self.items[i])));
                }
            }
            Do::Share => {
                let paths: Vec<String> = self
                    .selected_paths()
                    .into_iter()
                    .filter(|p| crate::fs::abs(p).is_ok_and(|a| !crate::fs::is_dir(&a)))
                    .collect();
                if !paths.is_empty() {
                    crate::share::stage(paths);
                    return Action::Open("share");
                }
            }
            Do::ToPhone(sid) => {
                let mut sent = 0;
                for p in self.selected_paths() {
                    if crate::fs::abs(&p).is_ok_and(|a| !crate::fs::is_dir(&a)) {
                        if let Err(e) = crate::connect::send_file(sid, &p) {
                            return Action::Notify(String::from("Link"), String::from(e), "connect");
                        }
                        sent += 1;
                    }
                }
                if sent > 0 {
                    let phones = crate::connect::phones();
                    let phone = phones.iter().find(|p| sid.is_none_or(|s| s == p.sid)).map(|p| p.name.clone()).unwrap_or_default();
                    return Action::Notify(String::from("Link"), format!("Invio a {phone}"), "connect");
                }
            }
            Do::Rename => {
                if let Some((i, name)) = selected {
                    self.renaming = Some((i, name));
                }
            }
            Do::ToBin => {
                let paths = self.selected_paths();
                if !paths.is_empty() {
                    let r = dnd::to_bin(&paths);
                    self.refresh();
                    if let Err(e) = r {
                        return Action::Notify(String::from("Cestino"), format!("Non si può spostare nel Cestino: {e}"), "trash");
                    }
                }
            }
            Do::Delete => {
                let names = self.selected_names();
                for name in names {
                    if let Err(e) = fs::remove_all(&self.dir.join(&name)) {
                        self.reload();
                        return Action::Notify(name, format!("Non si può eliminare: {e}"), "trash");
                    }
                }
                self.reload();
            }
            Do::NewFolder => {
                // Named in the language of the interface: it is the user's name.
                let base = justlang::tr("Nuova cartella").into_owned();
                let mut name = base.clone();
                let mut n = 2;
                while fs::exists(&self.dir.join(&name)) {
                    name = format!("{base} {n}");
                    n += 1;
                }
                if let Err(e) = fs::make_dir(&self.dir.join(&name)) {
                    return Action::Notify(String::from("Nuova cartella"), format!("Non si può creare: {e}"), "folder");
                }
                self.reload();
                if let Some(i) = self.items.iter().position(|it| it.name == name) {
                    self.select_only(i);
                    self.renaming = Some((i, name));
                }
            }
            Do::EmptyBin => {
                for it in &self.items {
                    let p = self.dir.join(&it.name);
                    let _ = if it.dir { fs::remove_all(&p) } else { fs::remove(&p) };
                }
                self.reload();
            }
            Do::OpenTab => {
                if let Some((i, _)) = selected {
                    let path = self.path_of(&self.items[i]);
                    self.close_search();
                    self.new_tab(path);
                }
            }
            Do::Reveal => {
                if let Some((i, name)) = selected {
                    let path = self.path_of(&self.items[i]);
                    self.close_search();
                    self.go(path.parent());
                    if let Some(k) = self.items.iter().position(|it| it.name == name) {
                        self.select_only(k);
                        self.show_item(k);
                    }
                }
            }
            Do::Kind(kind) => {
                if let Some(s) = &mut self.search {
                    s.kind = kind;
                    s.finder.set_query(&s.text, kind);
                    self.scroll = 0;
                    self.select_none();
                    self.find_more();
                }
            }
        }
        Action::Redraw
    }

    /// Opens `path` in a new tab after the others, and shows it.
    fn new_tab(&mut self, path: Path) {
        if !fs::is_dir(&path) {
            return;
        }
        self.renaming = None;
        self.tabs.push(path.clone());
        self.tab = self.tabs.len() - 1;
        self.dir = path;
        self.reload();
    }

    fn switch_tab(&mut self, i: usize) {
        if i == self.tab || i >= self.tabs.len() {
            return;
        }
        self.renaming = None;
        self.tab = i;
        self.dir = self.tabs[i].clone();
        self.reload();
    }

    fn close_tab(&mut self, i: usize) {
        if self.tabs.len() <= 1 || i >= self.tabs.len() {
            return;
        }
        self.tabs.remove(i);
        if i < self.tab {
            self.tab -= 1;
        } else if i == self.tab {
            self.tab = i.min(self.tabs.len() - 1);
            self.dir = self.tabs[self.tab].clone();
            self.renaming = None;
            self.reload();
        }
    }

    fn tabs_h(&self) -> i32 {
        if self.tabs.len() > 1 {
            TABS_H
        } else {
            0
        }
    }

    /// The tabs, and the button that adds one, above the folder.
    fn tab_rects(&self, area: Rect) -> (Vec<Rect>, Rect) {
        let bar = Rect::new(area.x + SIDEBAR + 18, area.y + 8, area.w - SIDEBAR - 30, TABS_H - 8);
        let plus = Rect::new(bar.right() - bar.h, bar.y, bar.h, bar.h);
        let n = self.tabs.len() as i32;
        let w = ((bar.w - bar.h - 8 - (n - 1) * 3) / n.max(1)).min(200);
        let rects = (0..n).map(|i| Rect::new(bar.x + i * (w + 3), bar.y, w, bar.h)).collect();
        (rects, plus)
    }

    /// The button that opens a new tab, in the folder's header.
    fn new_tab_btn(&self, area: Rect) -> Rect {
        let c = self.content(area);
        Rect::new(c.right() - 16 - 36, c.y + 15, 36, 36)
    }

    fn finish_rename(&mut self) {
        let Some((i, name)) = self.renaming.take() else { return };
        let name = String::from(name.trim());
        let Some(old) = self.items.get(i).map(|it| it.name.clone()) else { return };
        if name.is_empty() || name == old || name.contains('/') || name.contains(':') {
            return;
        }
        if fs::rename(&self.dir.join(&old), &self.dir.join(&name)).is_ok() {
            self.reload();
            if let Some(i) = self.items.iter().position(|it| it.name == name) {
                self.select_only(i);
            }
        }
    }

    fn menu_rect(x: i32, y: i32, n: usize, area: Rect) -> Rect {
        let (w, h) = (220, n as i32 * MENU_ROW + 12);
        Rect::new(x.min(area.right() - w - 6), y.min(area.bottom() - h - 6), w, h)
    }

    fn go(&mut self, path: Path) {
        if fs::is_dir(&path) {
            self.tabs[self.tab] = path.clone();
            self.dir = path;
            self.reload();
        }
    }

    /// The folder's part of the window, under the tabs.
    fn content(&self, area: Rect) -> Rect {
        let t = self.tabs_h();
        Rect::new(area.x + SIDEBAR + 6, area.y + t, area.w - SIDEBAR - 6, area.h - t)
    }

    fn grid(&self, area: Rect) -> (Rect, i32) {
        let c = self.content(area);
        let top = if self.results() { HEADER + FILTER_H } else { HEADER };
        let g = Rect::new(c.x + 12, c.y + top, c.w - 24, c.h - top - 10);
        let cols = (g.w / TILE_W).max(1);
        (g, cols)
    }

    fn open_item(&mut self, i: usize) -> Action {
        let item = &self.items[i];
        let path = self.path_of(item);
        // A macOS app is a folder too: opening it says it cannot run.
        if item.dir && !super::mac_bundle(&format!("{path}")) {
            self.close_search();
            self.go(path);
            return Action::Redraw;
        }
        Action::OpenFile(format!("{path}"))
    }

    /// The quick look of item `i`: the picture decoded, the text's first
    /// lines read, or only what is known of it.
    fn quick_of(&self, i: usize) -> Quick {
        let it = &self.items[i];
        let path = self.path_of(it);
        let mut look = Look::Info;
        if !it.dir && it.size > 0 {
            if thumbs::is_picture(&it.name) && it.size <= thumbs::MAX_FILE {
                if let Some(img) = thumbs::read(&path, it.size).and_then(|d| thumbs::decode(&d)) {
                    look = Look::Picture(img);
                }
            } else {
                let mut buf = alloc::vec![0u8; (it.size as usize).min(QUICK_TEXT)];
                if let Ok(n) = fs::read_at(&path, 0, &mut buf) {
                    if let Some(lines) = as_text(&buf[..n]) {
                        look = Look::Text(lines);
                    }
                }
            }
        }
        Quick { index: i, name: it.name.clone(), dir: it.dir, size: it.size, modified: it.modified, look, fitted: None, card: Rect::EMPTY, close: Rect::EMPTY }
    }

    /// Opens (or, on another item, moves) the quick look.
    fn show_quick(&mut self, i: usize) {
        if i < self.items.len() {
            self.quick = Some(self.quick_of(i));
        }
    }

    /// The quick look's keys, while it is open.
    fn quick_key(&mut self, ev: &crate::dev::input::KeyEvent) -> Action {
        use crate::dev::input::Key;
        let n = self.items.len();
        let at = self.quick.as_ref().map_or(0, |q| q.index);
        if at >= n {
            self.quick = None;
            return Action::Redraw;
        }
        match ev.key {
            Key::Char(' ') | Key::Escape => self.quick = None,
            Key::Enter => {
                self.quick = None;
                return self.open_item(at);
            }
            Key::Right | Key::Down if n > 0 => {
                let i = (at + 1).min(n - 1);
                self.select_only(i);
                self.show_item(i);
                self.show_quick(i);
            }
            Key::Left | Key::Up if n > 0 => {
                let i = at.saturating_sub(1);
                self.select_only(i);
                self.show_item(i);
                self.show_quick(i);
            }
            _ => return Action::None,
        }
        Action::Redraw
    }

    /// The quick look over the folder: the folder dimmed, a card in the
    /// middle with the item's name, what it holds and a line on it.
    fn draw_quick(&mut self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let Some(q) = &mut self.quick else { return };
        c.fill(area, 0x7000_0000);
        let w = (area.w - 64).min(QUICK_W);
        let h = (area.h - 64).min(QUICK_H);
        let card = Rect::new(area.x + (area.w - w) / 2, area.y + (area.h - h) / 2, w, h);
        q.card = card;
        ui::drop_shadow(c, card, 24, 28, 150);
        ui::panel(c, card, 24);
        // The head: the item's icon and name, the close button.
        let mid = card.y + QUICK_HEAD / 2;
        res::draw_icon(c, icon_for(&q.name, q.dir), 24, card.x + 18, mid - 12);
        q.close = Rect::new(card.right() - 46, mid - 15, 30, 30);
        justlang::raw(|| k.text_fit(c, Font::Strong, card.x + 52, mid, q.close.x - card.x - 64, &q.name, ui::text()));
        ui::icon_button(c, q.close, "x", false);
        c.fill(Rect::new(card.x + 1, card.y + QUICK_HEAD, card.w - 2, 1), ui::line());
        // What it holds.
        let body = Rect::new(card.x + 16, card.y + QUICK_HEAD + 12, card.w - 32, card.h - QUICK_HEAD - QUICK_FOOT - 20);
        let saved = c.clip();
        c.set_clip(body.intersect(&saved));
        match &q.look {
            Look::Picture(img) => {
                // Fitted once to the room there is (never larger than it is).
                let (iw, ih) = (img.w.max(1), img.h.max(1));
                let s = (body.w * 1000 / iw).min(body.h * 1000 / ih).min(1000);
                let (fw, fh) = ((iw * s / 1000).max(1), (ih * s / 1000).max(1));
                if q.fitted.as_ref().is_none_or(|(w, h, _)| (*w, *h) != (fw, fh)) {
                    q.fitted = Some((fw, fh, img.scaled(fw, fh)));
                }
                if let Some((fw, fh, pic)) = &q.fitted {
                    let r = Rect::new(body.x + (body.w - fw) / 2, body.y + (body.h - fh) / 2, *fw, *fh);
                    c.blit_round_from(pic, 0, 0, r, 12.min(fw / 4).min(fh / 4), 0);
                    c.stroke_round(r, 12.min(fw / 4).min(fh / 4), 1, ui::line());
                }
            }
            Look::Text(lines) => {
                ui::well_pane(c, body, 14);
                let (lh, _) = text::metrics(Font::Mono);
                let mut y = body.y + 10;
                for l in lines {
                    if y + lh > body.bottom() - 8 {
                        break;
                    }
                    text::draw(c, Font::Mono, body.x + 12, y, &text::fit(Font::Mono, l, body.w - 24), ui::text());
                    y += lh;
                }
                if lines.is_empty() {
                    k.text_mid(c, Font::Body, body.x + 12, body.y + 20, "Il file è vuoto", ui::text_dim());
                }
            }
            Look::Info => {
                let cy = body.y + body.h / 2;
                res::draw_icon(c, icon_for(&q.name, q.dir), 128, body.x + body.w / 2 - 64, cy - 92);
                justlang::raw(|| text::draw_centered(c, Font::Strong18, body.x + body.w / 2, cy + 48, &text::fit(Font::Strong18, &q.name, body.w - 40), ui::text()));
                text::draw_centered(c, Font::Body, body.x + body.w / 2, cy + 78, kind_of(&q.name, q.dir), ui::text_dim());
            }
        }
        c.set_clip(saved);
        // The foot: kind, size, when it changed, and how to open it.
        let fmid = card.bottom() - QUICK_FOOT / 2;
        let mut line = String::from(kind_of(&q.name, q.dir));
        if !q.dir {
            line.push_str(" · ");
            line.push_str(&size_text(q.size));
        }
        if q.modified > 0 {
            line.push_str(" · ");
            line.push_str(&super::notes::when(q.modified));
        }
        k.text_fit(c, Font::Small, card.x + 20, fmid, card.w / 2, &line, ui::text_dim());
        let hint = "Invio apre · Spazio chiude";
        let hw = text::width(Font::Small, hint);
        k.text_mid(c, Font::Small, card.right() - 20 - hw, fmid, hint, ui::text_faint());
    }

    /// The menu from the right button (or the search's kind button), over
    /// everything.
    fn draw_menu(&self, c: &mut Canvas) {
        let k = ui::kit();
        if let Some((r, items)) = &self.menu {
            // just UI's popup: glass with rows that light up.
            ui::drop_shadow(c, *r, 18, 18, 110);
            ui::panel(c, *r, 18);
            for (n, (label, act)) in items.iter().enumerate() {
                let row = Rect::new(r.x + 6, r.y + 6 + n as i32 * MENU_ROW, r.w - 12, MENU_ROW - 2);
                let danger = matches!(act, Do::Delete | Do::EmptyBin);
                if self.hover_menu == Some(n) {
                    c.fill_round(row, 12, if danger { ui::DANGER_FILL | 0x2000_0000 } else { ui::sel() });
                }
                let ink = if danger { ui::DANGER_TEXT } else { ui::text() };
                let icon = match act {
                    Do::Open => "external-link",
                    Do::Rename => "pencil",
                    Do::ToBin => "trash-2",
                    Do::Delete => "trash-2",
                    Do::NewFolder => "folder-plus",
                    Do::EmptyBin => "trash-2",
                    Do::OpenTab => "panels-top-left",
                    Do::Reveal => "folder-search",
                    Do::Kind(kind) => kind.icon(),
                    Do::OpenWith(_) => "app-window",
                    Do::Share => "share",
                    Do::ToPhone(_) => "smartphone",
                };
                let mid = row.y + row.h / 2;
                k.icon(c, icon, 16, row.x + 12, mid - 8, if danger { ui::DANGER_TEXT } else { ui::text_dim() });
                // One row a phone when there are more: its name.
                let label = match act {
                    Do::ToPhone(Some(sid)) => match crate::connect::phones().into_iter().find(|p| p.sid == *sid) {
                        Some(p) => format!("Invia a {}", p.name),
                        None => String::from(*label),
                    },
                    _ => String::from(*label),
                };
                k.text_mid(c, Font::Body, row.x + 38, mid, &label, ink);
                // The kind searched now.
                if matches!(act, Do::Kind(kind) if self.search.as_ref().is_some_and(|s| s.kind == *kind)) {
                    k.icon(c, "check", 16, row.right() - 28, mid - 8, ui::text());
                }
            }
        }
    }

    fn title_of(&self) -> String {
        Self::name_of(&self.dir)
    }

    /// Opens the search (or goes back to its field), with `typed` added
    /// to what is looked for. Not in the bin.
    fn open_search(&mut self, typed: &str) {
        if self.trash {
            return;
        }
        self.menu = None;
        self.renaming = None;
        self.press_at = None;
        if self.search.is_none() {
            let from = self.dir.clone();
            let scope = if from == home() { Scope::Home } else { Scope::Here };
            let finder = Finder::new(&roots(scope, &from));
            self.search = Some(Search { text: String::new(), focus: true, scope, from, kind: Kind::Any, finder, walking: true });
            self.items.clear();
            self.fresh.clear();
            self.select_none();
            self.scroll = 0;
        }
        if let Some(s) = &mut self.search {
            s.focus = true;
            s.text.push_str(typed);
        }
        self.query_changed();
    }

    /// Back to the folder the search started from.
    fn close_search(&mut self) {
        if self.search.is_some() {
            self.reload();
        }
    }

    /// What is looked for changed: compared again with what was walked.
    fn query_changed(&mut self) {
        let Some(s) = &mut self.search else { return };
        s.finder.set_query(&s.text, s.kind);
        s.finder.step(STEP_NS);
        self.scroll = 0;
        self.select_none();
        self.take_found();
    }

    /// Looks somewhere else: walked again from there.
    fn set_scope(&mut self, scope: Scope) {
        let Some(s) = &mut self.search else { return };
        if s.scope == scope {
            return;
        }
        s.scope = scope;
        s.finder = Finder::new(&roots(scope, &s.from));
        s.walking = true;
        self.query_changed();
    }

    /// The places the search can look in: this folder (unless it is the
    /// home), the home, everywhere.
    fn scopes(&self) -> Vec<Scope> {
        match &self.search {
            Some(s) if s.from != home() => alloc::vec![Scope::Here, Scope::Home, Scope::All],
            _ => alloc::vec![Scope::Home, Scope::All],
        }
    }

    fn scope_label(&self, scope: Scope) -> String {
        match (scope, &self.search) {
            (Scope::Here, Some(s)) => Self::name_of(&s.from),
            (Scope::Here, None) => self.title_of(),
            (Scope::Home, _) => String::from("Home"),
            (Scope::All, _) => String::from("Ovunque"),
        }
    }

    /// The search goes on for a part of a frame; true if what is shown
    /// changed.
    fn find_more(&mut self) -> bool {
        let Some(s) = &mut self.search else { return false };
        let changed = s.finder.step(STEP_NS);
        let walking = s.finder.walking();
        let ended = walking != s.walking;
        s.walking = walking;
        if changed {
            self.take_found();
        }
        changed || ended
    }

    /// What the search found as the items (the best [`LIMIT`]), what was
    /// selected staying selected.
    fn take_found(&mut self) {
        let Some(s) = &self.search else { return };
        let f = &s.finder;
        let keep = self.selected_paths();
        let last = self.selected.and_then(|i| self.items.get(i)).map(|it| format!("{}", self.path_of(it)));
        let found: Vec<Item> = f
            .hits
            .iter()
            .take(LIMIT)
            .map(|h| {
                let e = &f.entries[h.entry];
                let it = Item {
                    name: e.name.clone(),
                    dir: e.dir,
                    size: e.size,
                    modified: e.modified,
                    preview: Preview::None,
                    at: Some(String::from(f.folder_of(h.entry))),
                    marks: h.marks.clone(),
                    says: h.says.clone(),
                };
                self.with_preview(it)
            })
            .collect();
        self.items = found;
        self.fresh.clear();
        self.selection.clear();
        self.selected = None;
        for (i, it) in self.items.iter().enumerate() {
            let path = format!("{}", self.path_of(it));
            if keep.contains(&path) {
                self.selection.push(i);
            }
            if last.as_ref() == Some(&path) {
                self.selected = Some(i);
            }
        }
        self.scroll = self.scroll.clamp(0, self.max_scroll());
    }

    /// How many were found, for the header ("" before anything is asked).
    fn found_text(&self) -> String {
        let Some(s) = &self.search else { return String::new() };
        if s.text.trim().is_empty() && s.kind == Kind::Any {
            return String::new();
        }
        let n = s.finder.hits.len();
        match (s.finder.walking(), n) {
            (true, 0) => String::from("Cerco…"),
            (true, n) => format!("{n} trovati…"),
            (false, 0) => String::from("Nessun risultato"),
            (false, 1) => String::from("1 risultato"),
            (false, n) => format!("{n} risultati"),
        }
    }

    /// The button that opens the search, in the folder's header.
    fn find_btn(&self, area: Rect) -> Rect {
        let nt = self.new_tab_btn(area);
        Rect::new(nt.x - 6 - 36, nt.y, 36, 36)
    }

    /// The search's field, where the folder's name is otherwise.
    fn field_rect(&self, area: Rect) -> Rect {
        let c = self.content(area);
        let back = self.back_btn(area);
        let found = self.found_text();
        let right = if found.is_empty() { c.right() - 16 } else { c.right() - 16 - ui::kit().tag_size(&found, false).0 - 10 };
        Rect::new(back.right() + 10, back.y, right - back.right() - 10, back.h)
    }

    /// The search's bar: where (a ButtonGroup) and what kind (a button).
    fn filter_bar(&self, area: Rect) -> Rect {
        let c = self.content(area);
        Rect::new(c.x + 16, c.y + HEADER - 6, c.w - 32, 34)
    }

    fn kind_btn(&self, area: Rect) -> Rect {
        let bar = self.filter_bar(area);
        let label = self.search.as_ref().map_or(Kind::Any, |s| s.kind).label();
        let w = 14 + 16 + 8 + text::width(Font::Body, label) + 8 + 14 + 12;
        Rect::new(bar.right() - w, bar.y, w, bar.h)
    }

    fn scope_rects(&self, area: Rect) -> Vec<Rect> {
        if !self.results() {
            return Vec::new();
        }
        let bar = self.filter_bar(area);
        let n = self.scopes().len() as i32;
        let w = (n * 124).min(self.kind_btn(area).x - 12 - bar.x);
        ui::segments(Rect::new(bar.x, bar.y, w, bar.h), n as usize)
    }

    /// The kind menu, under its button.
    fn kind_menu(&mut self, area: Rect) {
        let kb = self.kind_btn(area);
        let items: Vec<(&'static str, Do)> = Kind::ALL.iter().map(|k| (k.label(), Do::Kind(*k))).collect();
        self.menu = Some((Self::menu_rect(kb.right() - 220, kb.bottom() + 6, items.len(), area), items));
        self.hover_menu = None;
    }

    /// The search: the field in the header, the bar under it, the rows of
    /// what was found (or why there are none).
    fn draw_search(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let Some(s) = &self.search else { return };
        let content = self.content(area);
        let back = self.back_btn(area);
        ui::icon_button(c, back, "chevron-left", self.hot == Some(Hot::Back));
        let field = self.field_rect(area);
        ui::search_field(c, field, &s.text, "Cerca nei file", s.focus);
        let found = self.found_text();
        if !found.is_empty() {
            let (_, th) = k.tag_size(&found, false);
            k.tag(c, field.right() + 10, back.y + back.h / 2 - th / 2, &found, None, "");
        }
        // Where, and what kind.
        let scopes = self.scopes();
        let labels: Vec<String> = scopes.iter().map(|sc| self.scope_label(*sc)).collect();
        let labels: Vec<&str> = labels.iter().map(|l| l.as_str()).collect();
        let sel = scopes.iter().position(|sc| *sc == s.scope).unwrap_or(0);
        let hover = match self.hot {
            Some(Hot::Scope(i)) => Some(i),
            _ => None,
        };
        let sr = self.scope_rects(area);
        if let (Some(a), Some(b)) = (sr.first(), sr.last()) {
            ui::segmented_hover(c, a.union(b), &labels, sel, hover);
        }
        let kb = self.kind_btn(area);
        let on = s.kind != Kind::Any;
        let fill = if on {
            ui::sel()
        } else if self.hot == Some(Hot::Kind) {
            ui::hover()
        } else {
            ui::fg(0x14)
        };
        c.fill_round(kb, kb.h / 2, fill);
        c.stroke_round(kb, kb.h / 2, 1, ui::line());
        let mid = kb.y + kb.h / 2;
        let ink = if on { ui::text() } else { ui::text_dim() };
        k.icon(c, s.kind.icon(), 16, kb.x + 14, mid - 8, ink);
        let tw = k.text_mid(c, Font::Body, kb.x + 38, mid, s.kind.label(), ink);
        k.icon(c, "chevron-down", 14, kb.x + 38 + tw + 8, mid - 7, ui::text_dim());
        // What was found.
        let (grid, cols) = self.grid(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&grid));
        let asked = !s.text.trim().is_empty() || s.kind != Kind::Any;
        if self.items.is_empty() {
            let place = self.scope_label(s.scope);
            let (icon, title, body) = if !asked {
                ("search", String::from("Cerca nei file"), String::from("Per nome, anche solo con le iniziali o con una lettera sbagliata. Tra virgolette, le parole esatte. I file di testo anche per quello che dicono."))
            } else if s.finder.walking() {
                ("search", String::from("Cerco…"), format!("Ho guardato in {} cartelle.", s.finder.looked))
            } else if s.scope == Scope::All {
                ("search-x", String::from("Nessun risultato"), String::from("Nulla si chiama così o lo dice, in nessun disco."))
            } else {
                (
                    "search-x",
                    String::from("Nessun risultato"),
                    format!("Nulla in «{place}» si chiama così o lo dice. Prova a cercare Ovunque."),
                )
            };
            let w = grid.w.min(440);
            let h = k.empty_height(w, true, &title, Some(&body));
            let r = Rect::new(grid.x + (grid.w - w) / 2, grid.y + 12, w, h);
            k.empty(c, r, ui::symbol(icon), &title, Some(&body));
        }
        for i in self.in_sight() {
            let it = &self.items[i];
            let r = self.tile(grid, cols, i);
            let card = r.grow(-2);
            let selected = self.selection.contains(&i);
            if selected {
                c.fill_round(card, 16, ui::sel());
                c.sheen_round(card, 16, 1, ui::fg(0x33));
            } else if self.hot == Some(Hot::Item(i)) {
                c.fill_round(card, 16, ui::hover());
            }
            if self.drop_at == Some(Target::Item(i)) {
                c.fill_round(card, 16, DROP_FILL);
                c.stroke_round(card, 16, 2, DROP_EDGE);
            }
            let (ix, mid) = (r.x + 12 + ROW_THUMB_W / 2, r.y + r.h / 2);
            match &it.preview {
                Preview::Ready(th) if th.scale() == c.scale() => draw_thumb(c, th, ix, mid),
                _ => res::draw_icon(c, icon_for(&it.name, it.dir), ROW_ICON, ix - ROW_ICON / 2, mid - ROW_ICON / 2),
            }
            // When and how big, on the right.
            let when = super::notes::when(it.modified);
            let size = if it.dir { String::from("Cartella") } else { format!("{}", crate::util::Size(it.size)) };
            let side = text::width(Font::Small, &when).max(text::width(Font::Small, &size));
            let right = r.right() - 14;
            k.text_mid(c, Font::Small, right - text::width(Font::Small, &when), r.y + 18, &when, ui::text_dim());
            k.text_mid(c, Font::Small, right - text::width(Font::Small, &size), r.y + 37, &size, ui::text_faint());
            // The name, the letters found lit; under it where it is, or
            // the line where the file says what was asked.
            let x = r.x + 12 + ROW_THUMB_W + 12;
            let max = right - side - 16 - x;
            let ink = ui::text();
            let parent = it.at.clone().unwrap_or_else(|| format!("{}", self.dir));
            let shown = shown_name(&parent, &it.name, it.dir);
            let marks: &[(usize, usize)] = if shown == it.name { &it.marks } else { &[] };
            justlang::raw(|| draw_marked(c, Font::Body, x, r.y + 18, max, &shown, marks, ink, ui::text()));
            match &it.says {
                Some((line, mark)) => {
                    draw_marked(c, Font::Small, x, r.y + 37, max, line, &[*mark], ui::text_dim(), ui::text());
                }
                None => {
                    let place = filefind::place_of(it.at.as_deref().unwrap_or(""));
                    k.text_fit(c, Font::Small, x, r.y + 37, max, &place, ui::text_dim());
                }
            }
        }
        c.set_clip(saved);
        let _ = content;
    }

    /// A folder's name as shown: the place's name for the places.
    fn name_of(dir: &Path) -> String {
        match PLACES.iter().find(|(_, p)| fs::abs(p).is_ok_and(|q| q == *dir)) {
            Some((n, _)) => justlang::tr(n).into_owned(),
            None => {
                let n = dir.name();
                if n.is_empty() {
                    format!("{}:", dir.volume)
                } else {
                    String::from(n)
                }
            }
        }
    }
}

/// The menu's rows for sending to the phones connected with Link: one if
/// there is one, one a phone (named when drawn) if there are more.
fn to_phones() -> Vec<(&'static str, Do)> {
    let phones = crate::connect::phones();
    match phones.len() {
        0 => Vec::new(),
        1 => alloc::vec![("Invia al telefono", Do::ToPhone(None))],
        _ => phones.iter().map(|p| ("Invia al telefono", Do::ToPhone(Some(p.sid)))).collect(),
    }
}

/// The name of an item as shown: the folders of the home the system makes
/// (Scaricati, Musica...) in the language of the interface, anything else
/// as it is. `parent` is the folder it is in.
pub fn shown_name(parent: &str, name: &str, dir: bool) -> String {
    let parent = parent.trim_end_matches('/');
    if dir && parent == "sys:/home" && PLACES.iter().any(|(n, p)| *n == name && p.ends_with(&format!("/{name}"))) {
        return justlang::tr(name).into_owned();
    }
    String::from(name)
}

/// Lucide's symbol for a place in the sidebar, by its name.
/// The colour of a place's badge in the sidebar.
fn place_tint(name: &str) -> u32 {
    use ui::tint::*;
    match name {
        "Home" => BLUE,
        "Scrivania" => INDIGO,
        "Scaricati" => GREEN,
        "Immagini" => TEAL,
        "Musica" => PINK,
        "Video" => PURPLE,
        "Cestino" | "Sistema" => GREY,
        "Progetti" => ORANGE,
        _ => BLUE,
    }
}

fn place_symbol(name: &str) -> &'static str {
    match name {
        "Home" => "house",
        "Scrivania" => "monitor",
        "Documenti" => "folder-open",
        "Scaricati" => "folder-down",
        "Immagini" => "image",
        "Musica" => "music",
        "Video" => "film",
        "Cestino" => "trash-2",
        "Sistema" => "hard-drive",
        "Progetti" => "folder-code",
        _ => "folder",
    }
}

/// The home folder.
fn home() -> Path {
    fs::abs("sys:/home").unwrap_or_else(|_| Path::root("sys"))
}

/// The folders a search walks, for where it looks.
fn roots(scope: Scope, from: &Path) -> Vec<String> {
    match scope {
        Scope::Here => alloc::vec![format!("{from}")],
        Scope::Home => alloc::vec![String::from("sys:/home")],
        Scope::All => fs::volumes().iter().map(|v| format!("{}:/", v.name)).collect(),
    }
}

/// `s` on its line at `mid` from `x`, cut to `max` with "…", the parts
/// `marks` (byte ranges) lit: in `lit`, on a faint pill.
#[allow(clippy::too_many_arguments)]
fn draw_marked(c: &mut Canvas, font: Font, x: i32, mid: i32, max: i32, s: &str, marks: &[(usize, usize)], ink: u32, lit: u32) {
    let k = ui::kit();
    let shown = text::fit(font, s, max);
    let end = if shown == s { s.len() } else { shown.len() - '…'.len_utf8() };
    let mut marks: Vec<(usize, usize)> = marks.iter().map(|&(a, b)| (a.min(end), b.min(end))).filter(|(a, b)| a < b).collect();
    marks.sort();
    let line = k.line(font);
    let mut pen = x;
    let mut at = 0;
    for (a, b) in marks {
        let a = a.max(at);
        if a >= b || !s.is_char_boundary(a) || !s.is_char_boundary(b) {
            continue;
        }
        pen += k.text_mid(c, font, pen, mid, &s[at..a], ink);
        let w = text::width(font, &s[a..b]);
        c.fill_round(Rect::new(pen - 2, mid - line / 2, w + 4, line), 5, ui::fg(0x2E));
        pen += k.text_mid(c, font, pen, mid, &s[a..b], lit);
        at = b;
    }
    pen += k.text_mid(c, font, pen, mid, &s[at..end], ink);
    if end < s.len() {
        k.text_mid(c, font, pen, mid, "…", ink);
    }
}

/// A picture's thumbnail centred on (`cx`, `cy`), where the icon would be:
/// a rounded tile with a faint pane under it (for pictures with transparent
/// parts), a small shadow and a thin line around, as the soft-pixel tiles.
fn draw_thumb(c: &mut Canvas, th: &Canvas, cx: i32, cy: i32) {
    let r = Rect::new(cx - th.w / 2, cy - th.h / 2, th.w, th.h);
    let rad = 10.min(r.w / 4).min(r.h / 4);
    c.shadow(r, rad, 6, ui::shadow_strength(70));
    c.fill_round(r, rad, ui::pane());
    c.blit_round_from(th, 0, 0, r, rad, 0);
    c.stroke_round(r, rad, 1, ui::line());
}

/// Is Ctrl or Alt (without Shift) held, so that a drop copies?
fn dnd_copy_held() -> bool {
    let (ctrl, alt, shift) = crate::dev::input::mods();
    (ctrl || alt) && !shift
}

/// The button that closes a tab, at its right end.
fn tab_close(tab: Rect) -> Rect {
    Rect::new(tab.right() - 28, tab.y + (tab.h - 20) / 2, 20, 20)
}

impl App for Files {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "File",
                alloc::vec![
                    m::item("Nuova scheda", "plus", m::ctrl(K::Char('t'))),
                    m::item("Chiudi la scheda", "x", m::ctrl(K::Char('w'))),
                    m::line(),
                    m::command("Nuova cartella", "folder-plus"),
                    m::item("Rinomina", "pencil", m::key(K::F(2))),
                    m::item("Sposta nel cestino", "trash-2", m::key(K::Delete))
                ]
            ),
            m::Menu::new(
                "Modifica",
                alloc::vec![
                    m::item("Seleziona tutto", "text-select", m::ctrl(K::Char('a'))),
                    m::item("Cerca", "search", m::ctrl(K::Char('f')))
                ]
            ),
            m::Menu::new(
                "Vai",
                alloc::vec![
                    m::item("Cartella superiore", "arrow-up", m::key(K::Backspace)),
                    m::item("Scheda successiva", "arrow-right-left", m::ctrl(K::Tab))
                ]
            )
        ]
    }

    fn command(&mut self, menu: usize, item: usize) -> Action {
        if (menu, item) == (0, 3) {
            return self.do_action(Do::NewFolder);
        }
        Action::None
    }

    fn title(&self) -> String {
        self.title_of()
    }

    fn icon(&self) -> &str {
        if self.trash {
            "trash"
        } else {
            "files"
        }
    }

    fn kind(&self) -> &'static str {
        if self.trash {
            "trash"
        } else {
            "files"
        }
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR - 2
    }

    fn size(&self) -> (i32, i32) {
        (SIDEBAR + 18 + 24 + TILE_W * 4 + 8, 440)
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, _focused: bool) {
        let k = ui::kit();
        // Places: the sidebar's navigation, in a group.
        let open = PLACES.iter().position(|(_, path)| fs::abs(path).is_ok_and(|p| p == self.dir));
        k.caps(c, Font::Caps, area.x + 26, area.y + 18, "Risorse", 2, ui::text_faint());
        for (i, (name, _)) in PLACES.iter().enumerate() {
            let r = Self::place_rect(i, area);
            let radii = justkit::group_corners(i, PLACES.len(), open, 20, 6, false);
            ui::nav_row(c, r, radii, place_symbol(name), place_tint(name), name, open == Some(i), self.hot == Some(Hot::Place(i)), 0);
            if self.drop_at == Some(Target::Place(i)) {
                c.fill_round(r, PLACE_H / 2, DROP_FILL);
                c.stroke_round(r, PLACE_H / 2, 2, DROP_EDGE);
            }
        }
        // The tabs: a ButtonGroup, the one shown a pill.
        if self.tabs.len() > 1 {
            let (rects, plus) = self.tab_rects(area);
            let n = rects.len();
            for (i, r) in rects.iter().enumerate() {
                let on = i == self.tab;
                let radii = justkit::group_corners(i, n, Some(self.tab), 20, 6, true);
                let name = Self::name_of(&self.tabs[i]);
                let hot = self.hot == Some(Hot::Tab(i));
                k.segment(c, *r, radii, "", None, on, hot, false, true);
                let ink = if on { ui::text() } else { ui::text_dim() };
                let mid = r.y + r.h / 2;
                k.icon(c, place_symbol(&name), 16, r.x + 14, mid - 8, ink);
                k.text_fit(c, if on { Font::Strong } else { Font::Body }, r.x + 38, mid, r.w - 72, &name, ink);
                let x = tab_close(*r);
                k.icon_mid(c, "x", 14, x.x + x.w / 2, x.y + x.h / 2, ui::text_dim());
                if self.drop_at == Some(Target::Tab(i)) {
                    c.fill_round(*r, r.h / 2, DROP_FILL);
                    c.stroke_round(*r, r.h / 2, 2, DROP_EDGE);
                }
            }
            ui::icon_button(c, plus, "plus", self.hot == Some(Hot::NewTab));
        }
        if self.results() {
            self.draw_search(c, area);
            self.grid_at = self.grid(area).0;
            self.draw_menu(c);
            self.draw_quick(c, area);
            return;
        }
        // The folder's header: back, its name, how many things it holds.
        let content = self.content(area);
        let back = self.back_btn(area);
        ui::icon_button(c, back, "chevron-left", self.hot == Some(Hot::Back));
        let nt = self.new_tab_btn(area);
        let count = match self.items.len() {
            1 => String::from("1 elemento"),
            n => format!("{n} elementi"),
        };
        let (tw, th) = k.tag_size(&count, false);
        let tag_x = if self.trash { content.right() - 16 - tw } else { self.find_btn(area).x - 10 - tw };
        let title_x = back.right() + 14;
        let mid = back.y + back.h / 2;
        let title = self.title_of();
        justlang::raw(|| k.text_fit(c, Font::Strong20, title_x, mid, tag_x - title_x - 12, &title, ui::text()));
        k.tag(c, tag_x, mid - th / 2, &count, None, "");
        if !self.trash {
            ui::icon_button(c, nt, "plus", self.hot == Some(Hot::NewTab) && self.tabs.len() <= 1);
            ui::icon_button(c, self.find_btn(area), "search", self.hot == Some(Hot::Find));
        }
        // The items.
        let (grid, cols) = self.grid(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&grid));
        if self.items.is_empty() {
            let (body, title) = if self.trash {
                ("Ciò che elimini resta qui finché non svuoti il cestino.", "Il cestino è vuoto")
            } else {
                ("Trascina qui i file da copiare.", "La cartella è vuota")
            };
            let w = grid.w.min(420);
            let h = k.empty_height(w, true, title, Some(body));
            let r = Rect::new(grid.x + (grid.w - w) / 2, grid.y + 12, w, h);
            k.empty(c, r, ui::symbol(if self.trash { "trash-2" } else { "folder-open" }), title, Some(body));
        }
        for (i, item) in self.items.iter().enumerate() {
            let t = self.tile(grid, cols, i);
            if t.bottom() < grid.y || t.y > grid.bottom() {
                continue;
            }
            let card = t.grow(-3);
            let selected = self.selection.contains(&i);
            if selected {
                c.fill_round(card, 18, ui::sel());
                c.sheen_round(card, 18, 1, ui::fg(0x33));
            } else if self.hot == Some(Hot::Item(i)) {
                c.fill_round(card, 18, ui::hover());
            }
            if self.drop_at == Some(Target::Item(i)) {
                c.fill_round(card, 18, DROP_FILL);
                c.stroke_round(card, 18, 2, DROP_EDGE);
            }
            match &item.preview {
                // A thumbnail made for another scale waits for the next tick
                // to be made again; the symbol meanwhile.
                Preview::Ready(th) if th.scale() == c.scale() => draw_thumb(c, th, t.x + TILE_W / 2, t.y + ICON_MID),
                // The icon theme's picture of the folder or the file.
                _ => res::draw_icon(c, icon_for(&item.name, item.dir), ICON, t.x + (TILE_W - ICON) / 2, t.y + ICON_MID - ICON / 2),
            }
            match &self.renaming {
                Some((k2, name)) if *k2 == i => {
                    let w = (text::width(Font::Small, name) + 16).clamp(48, TILE_W + 20);
                    let f = Rect::new(t.x + TILE_W / 2 - w / 2, t.y + 74, w, 24);
                    c.fill_round(f, 8, ui::field());
                    c.stroke_round(f, 8, 1, ui::fg(0x66));
                    let tw = justlang::raw(|| text::draw(c, Font::Small, f.x + 8, f.y + 3, &text::fit(Font::Small, name, f.w - 14), ui::text()));
                    c.fill(Rect::new(f.x + 9 + tw, f.y + 5, 1, 14), ui::accent());
                }
                _ => {
                    let parent = item.at.clone().unwrap_or_else(|| format!("{}", self.dir));
                    let shown = shown_name(&parent, &item.name, item.dir);
                    let ink = ui::text();
                    justlang::raw(|| {
                        let label = text::fit(Font::Small, &shown, TILE_W - 12);
                        text::draw_centered(c, Font::Small, t.x + TILE_W / 2, t.y + 76, &label, ink);
                    });
                }
            }
        }
        c.set_clip(saved);
        if self.drop_at == Some(Target::Here) {
            // The whole folder takes them.
            c.stroke_round(content.grow(-4), 16, 2, DROP_EDGE);
        }
        self.grid_at = grid;
        self.draw_menu(c);
        self.draw_quick(c, area);
    }

    fn menu(&mut self, x: i32, y: i32, area: Rect) -> Action {
        self.finish_rename();
        let (ax, ay) = (area.x + x, area.y + y);
        let (grid, _) = self.grid(area);
        if !grid.contains(ax, ay) {
            return Action::None;
        }
        let items: Vec<(&'static str, Do)> = if let Some(i) = self.item_at(ax, ay, area) {
            if !self.selection.contains(&i) {
                self.select_only(i);
            }
            self.selected = Some(i);
            if self.selection.len() > 1 {
                if self.trash {
                    alloc::vec![("Elimina definitivamente", Do::Delete)]
                } else {
                    let mut v = alloc::vec![("Condividi", Do::Share)];
                    v.extend(to_phones());
                    v.push(("Sposta nel Cestino", Do::ToBin));
                    v
                }
            } else if self.trash {
                alloc::vec![("Elimina definitivamente", Do::Delete)]
            } else if self.results() {
                // Found: where it is, instead of renaming it here.
                if self.items[i].dir {
                    alloc::vec![
                        ("Apri", Do::Open),
                        ("Apri in una nuova scheda", Do::OpenTab),
                        ("Mostra nella cartella", Do::Reveal),
                        ("Sposta nel Cestino", Do::ToBin)
                    ]
                } else {
                    alloc::vec![("Apri", Do::Open), ("Mostra nella cartella", Do::Reveal), ("Sposta nel Cestino", Do::ToBin)]
                }
            } else if self.items[i].dir {
                alloc::vec![
                    ("Apri", Do::Open),
                    ("Apri in una nuova scheda", Do::OpenTab),
                    ("Rinomina", Do::Rename),
                    ("Sposta nel Cestino", Do::ToBin)
                ]
            } else {
                let path = format!("{}", self.path_of(&self.items[i]));
                let mut v = alloc::vec![("Apri", Do::Open)];
                v.extend(super::defaults::open_with(&path).into_iter().map(|(id, label)| (label, Do::OpenWith(id))));
                v.push(("Condividi", Do::Share));
                v.extend(to_phones());
                v.extend([("Rinomina", Do::Rename), ("Sposta nel Cestino", Do::ToBin)]);
                v
            }
        } else if self.results() {
            self.select_none();
            return Action::Redraw;
        } else if self.trash {
            if self.items.is_empty() {
                return Action::Redraw;
            }
            alloc::vec![("Svuota il Cestino", Do::EmptyBin)]
        } else {
            self.select_none();
            alloc::vec![("Nuova cartella", Do::NewFolder)]
        };
        self.menu = Some((Self::menu_rect(ax, ay, items.len(), area), items));
        self.hover_menu = None;
        Action::Redraw
    }
    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let Some((r, items)) = &self.menu else {
            let hot = at.and_then(|(x, y)| self.hot_at(area.x + x, area.y + y, area));
            let changed = hot != self.hot;
            self.hot = hot;
            return changed;
        };
        let h = at.and_then(|(x, y)| {
            let (ax, ay) = (area.x + x, area.y + y);
            (r.contains(ax, ay)).then(|| ((ay - r.y - 5) / MENU_ROW) as usize).filter(|&k| k < items.len())
        });
        let changed = h != self.hover_menu;
        self.hover_menu = h;
        changed
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        // The quick look: its close button or a press outside closes it, a
        // double press on it opens the item.
        if let Some(q) = &self.quick {
            let (card, close, i) = (q.card, q.close, q.index);
            if close.contains(ax, ay) || !card.contains(ax, ay) {
                self.quick = None;
                return Action::Redraw;
            }
            if double && i < self.items.len() {
                self.quick = None;
                return self.open_item(i);
            }
            return Action::None;
        }
        if let Some((r, items)) = self.menu.take() {
            if r.contains(ax, ay) {
                let k = ((ay - r.y - 5) / MENU_ROW) as usize;
                if let Some(&(_, act)) = items.get(k) {
                    return self.do_action(act);
                }
            }
            return Action::Redraw;
        }
        self.finish_rename();
        if self.tabs.len() > 1 {
            let (rects, plus) = self.tab_rects(area);
            if let Some(i) = rects.iter().position(|r| tab_close(*r).grow(3).contains(ax, ay)) {
                self.close_tab(i);
                return Action::Redraw;
            }
            if let Some(i) = rects.iter().position(|r| r.contains(ax, ay)) {
                self.switch_tab(i);
                return Action::Redraw;
            }
            if plus.contains(ax, ay) {
                self.new_tab(self.dir.clone());
                return Action::Redraw;
            }
        }
        if self.results() {
            if self.field_rect(area).contains(ax, ay) {
                if let Some(s) = &mut self.search {
                    s.focus = true;
                }
                return Action::Redraw;
            }
            if let Some(i) = self.scope_rects(area).iter().position(|r| r.contains(ax, ay)) {
                if let Some(&scope) = self.scopes().get(i) {
                    self.set_scope(scope);
                }
                return Action::Redraw;
            }
            if self.kind_btn(area).contains(ax, ay) {
                self.kind_menu(area);
                return Action::Redraw;
            }
            if self.back_btn(area).contains(ax, ay) {
                self.close_search();
                return Action::Redraw;
            }
        } else if !self.trash {
            if self.new_tab_btn(area).contains(ax, ay) {
                self.new_tab(self.dir.clone());
                return Action::Redraw;
            }
            if self.find_btn(area).contains(ax, ay) {
                self.open_search("");
                return Action::Redraw;
            }
        }
        for (i, (_, path)) in PLACES.iter().enumerate() {
            if Self::place_rect(i, area).contains(ax, ay) {
                if let Ok(p) = fs::abs(path) {
                    if !fs::exists(&p) {
                        let _ = fs::make_dir(&p);
                    }
                    self.go(p);
                }
                return Action::Redraw;
            }
        }
        if self.back_btn(area).contains(ax, ay) {
            let parent = Path::parse("..", &self.dir).unwrap_or_else(|_| self.dir.clone());
            self.go(parent);
            return Action::Redraw;
        }
        let (grid, _) = self.grid(area);
        if grid.contains(ax, ay) {
            // A click among what was found: the keys go to it (Delete,
            // Enter), until a letter is typed.
            if let Some(s) = &mut self.search {
                s.focus = false;
            }
            let (ctrl, _, shift) = crate::dev::input::mods();
            match self.item_at(ax, ay, area) {
                Some(i) if double => {
                    self.select_only(i);
                    return self.open_item(i);
                }
                // Ctrl: one more, or (without a drag: Ctrl also copies what
                // is dragged) one less.
                Some(i) if ctrl => {
                    let had = self.selection.contains(&i);
                    if !had {
                        self.selection.push(i);
                    }
                    self.selected = Some(i);
                    self.press_at = Some((x, y, i, if had { Up::Deselect } else { Up::Nothing }));
                }
                // Shift: all from the last one clicked.
                Some(i) if shift && self.selected.is_some() => {
                    let from = self.selected.unwrap_or(i);
                    self.selection = (from.min(i)..=from.max(i)).collect();
                    self.press_at = Some((x, y, i, Up::Nothing));
                }
                Some(i) => {
                    // A press on a selection keeps it (to drag it all);
                    // without a drag it ends up the only one selected.
                    let keep = self.selection.contains(&i);
                    if !keep {
                        self.select_only(i);
                    }
                    self.selected = Some(i);
                    self.press_at = Some((x, y, i, if keep && self.selection.len() > 1 { Up::Only } else { Up::Nothing }));
                }
                None if ctrl || shift => {}
                None => self.select_none(),
            }
            return Action::Redraw;
        }
        Action::None
    }

    fn drag(&mut self, x: i32, y: i32, _area: Rect) -> bool {
        let Some((px, py, _, _)) = self.press_at else { return false };
        if (x - px).abs() > 6 || (y - py).abs() > 6 {
            self.press_at = None;
            let paths = self.selected_paths();
            if !paths.is_empty() {
                self.out = Some(paths);
            }
        }
        false
    }

    fn release(&mut self, _area: Rect) -> Action {
        match self.press_at.take() {
            Some((_, _, i, Up::Only)) => {
                self.select_only(i);
                Action::Redraw
            }
            Some((_, _, i, Up::Deselect)) => {
                self.selection.retain(|&k| k != i);
                self.selected = self.selection.last().copied();
                Action::Redraw
            }
            _ => Action::None,
        }
    }

    fn drag_files(&mut self) -> Option<Vec<String>> {
        self.out.take()
    }

    fn drop_over(&mut self, at: Option<(i32, i32)>, paths: &[String], area: Rect) -> bool {
        let t = at.and_then(|(x, y)| self.target_at(area.x + x, area.y + y, area, paths));
        let changed = t != self.drop_at;
        self.drop_at = t;
        changed
    }

    fn drop_files(&mut self, paths: &[String], x: i32, y: i32, area: Rect) -> Option<Action> {
        self.drop_at = None;
        let t = self.target_at(area.x + x, area.y + y, area, paths)?;
        let dir = self.target_dir(t)?;
        let r = if self.trash { dnd::to_bin(paths) } else { dnd::transfer(paths, &dir, dnd::copying(paths, &dir)) };
        Some(match r {
            Ok(_) => Action::Redraw,
            Err(e) => Action::Notify(String::from(justlang::app_name("File")), e, "files"),
        })
    }

    /// Lists the folder again, keeping what was selected and the scroll; a
    /// folder that went away gives way to the nearest one still there.
    fn refresh(&mut self) {
        // Searching: walked again, what was selected staying so.
        if let Some(s) = &mut self.search {
            s.finder = Finder::new(&roots(s.scope, &s.from));
            s.finder.set_query(&s.text, s.kind);
            s.finder.step(STEP_NS);
            s.walking = true;
            self.take_found();
            return;
        }
        while !fs::is_dir(&self.dir) && self.dir.inner != "/" {
            self.dir = self.dir.parent();
            self.tabs[self.tab] = self.dir.clone();
        }
        let names = self.selected_names();
        let scroll = self.scroll;
        self.reload();
        self.scroll = scroll;
        self.selection = self.items.iter().enumerate().filter(|(_, it)| names.contains(&it.name)).map(|(i, _)| i).collect();
        self.selected = self.selection.last().copied();
        self.renaming = None;
    }

    /// Asks for the thumbnails of the pictures in sight and takes those
    /// that are ready. The decoding happens in the thumbnails' own thread
    /// (see [`thumbs`]), never here or while drawing.
    fn tick(&mut self) -> bool {
        let k = crate::gui::scale();
        // From the last one up: the last asked for is made first, so the
        // grid fills from the top.
        for i in self.in_sight().rev() {
            let it = &self.items[i];
            match &it.preview {
                Preview::Ready(th) if th.scale() == k => continue,
                Preview::None => continue,
                _ => {}
            }
            let preview = match thumbs::get(&self.thumb_key(it, k)) {
                Thumb::Waiting => Preview::Wanted,
                Thumb::Never => Preview::None,
                Thumb::Ready(th) => {
                    self.fresh.push(i);
                    Preview::Ready(th)
                }
            };
            self.items[i].preview = preview;
        }
        !self.fresh.is_empty()
    }

    /// Only the tiles that got their thumbnail.
    fn changed(&mut self, area: Rect) -> Option<Rect> {
        let (grid, cols) = self.grid(area);
        let fresh = core::mem::take(&mut self.fresh);
        let r = fresh.into_iter().map(|i| self.tile(grid, cols, i)).reduce(|a, b| a.union(&b))?;
        Some(r.intersect(&grid))
    }

    fn key(&mut self, ev: crate::dev::input::KeyEvent) -> Action {
        use crate::dev::input::Key;
        if let Some((_, name)) = &mut self.renaming {
            match ev.key {
                Key::Enter => self.finish_rename(),
                Key::Escape => self.renaming = None,
                _ => {
                    crate::gui::ui::edit_text(name, &ev, 60);
                }
            }
            return Action::Redraw;
        }
        if self.menu.take().is_some() && ev.key == Key::Escape {
            return Action::Redraw;
        }
        if self.quick.is_some() {
            return self.quick_key(&ev);
        }
        // The space bar on an item: the quick look (not while typing a search).
        if ev.key == Key::Char(' ') && !ev.ctrl && !self.search.as_ref().is_some_and(|s| s.focus) {
            if let Some(i) = self.selected.filter(|&i| i < self.items.len()) {
                self.show_quick(i);
                return Action::Redraw;
            }
        }
        let n = self.items.len();
        if let Some(s) = &mut self.search {
            let focus = s.focus;
            match ev.key {
                Key::Escape => self.close_search(),
                Key::Enter => {
                    let i = self.selected.or((n > 0).then_some(0));
                    return match i {
                        Some(i) => {
                            self.select_only(i);
                            self.open_item(i)
                        }
                        None => Action::None,
                    };
                }
                Key::Down if n > 0 => {
                    let i = self.selected.map_or(0, |i| (i + 1).min(n - 1));
                    self.select_only(i);
                    self.show_item(i);
                }
                Key::Up if n > 0 => {
                    let i = self.selected.map_or(0, |i| i.saturating_sub(1));
                    self.select_only(i);
                    self.show_item(i);
                }
                Key::Delete if !focus && !self.selection.is_empty() => return self.do_action(Do::ToBin),
                Key::Char('a' | 'A') if ev.ctrl => {
                    self.selection = (0..n).collect();
                    self.selected = n.checked_sub(1);
                }
                Key::Char('f' | 'F') if ev.ctrl => s.focus = true,
                _ if ev.ctrl => return Action::None,
                _ => {
                    s.focus = true;
                    if ui::edit_text(&mut s.text, &ev, 80) {
                        self.query_changed();
                    }
                }
            }
            return Action::Redraw;
        }
        // Typing in a folder searches (not in the bin).
        if let Key::Char(ch) = ev.key {
            if !self.trash && !ev.ctrl && !ch.is_whitespace() && !ch.is_control() {
                self.open_search(&String::from(ch));
                return Action::Redraw;
            }
        }
        // Tabs: Ctrl+T opens one on this folder, Ctrl+W closes it, Ctrl+Tab
        // (with Shift backwards) goes to the next.
        if ev.ctrl && matches!(ev.key, Key::Char('a' | 'A')) {
            self.selection = (0..n).collect();
            self.selected = n.checked_sub(1);
            return Action::Redraw;
        }
        if ev.ctrl && !self.trash {
            match ev.key {
                Key::Char('t' | 'T') => self.new_tab(self.dir.clone()),
                Key::Char('f' | 'F') => self.open_search(""),
                Key::Char('w' | 'W') => self.close_tab(self.tab),
                Key::Tab if ev.shift => self.switch_tab((self.tab + self.tabs.len() - 1) % self.tabs.len()),
                Key::Tab => self.switch_tab((self.tab + 1) % self.tabs.len()),
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        match ev.key {
            Key::Delete => self.do_action(if self.trash { Do::Delete } else { Do::ToBin }),
            Key::F(2) => self.do_action(Do::Rename),
            Key::Enter => match self.selected {
                Some(i) => self.open_item(i),
                None => Action::None,
            },
            Key::Backspace => {
                let parent = Path::parse("..", &self.dir).unwrap_or_else(|_| self.dir.clone());
                self.go(parent);
                Action::Redraw
            }
            Key::Right | Key::Down if n > 0 => {
                let i = self.selected.map_or(0, |i| (i + 1).min(n - 1));
                self.select_only(i);
                self.show_item(i);
                Action::Redraw
            }
            Key::Left | Key::Up if n > 0 => {
                let i = self.selected.map_or(0, |i| i.saturating_sub(1));
                self.select_only(i);
                self.show_item(i);
                Action::Redraw
            }
            _ => Action::None,
        }
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let old = self.scroll;
        self.scroll = (self.scroll + lines * 40).clamp(0, self.max_scroll());
        old != self.scroll
    }

    /// While the search walks, compares and reads: a part of each frame.
    fn animating(&self) -> bool {
        self.search.as_ref().is_some_and(|s| !s.finder.done() || s.walking)
    }

    fn frame(&mut self) -> bool {
        self.find_more()
    }
}
