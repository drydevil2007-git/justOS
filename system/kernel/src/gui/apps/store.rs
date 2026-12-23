//! Negozio: justOS apps that come with the system, and real Linux and Windows
//! programs from the internet (the catalog, or any GitHub project found by
//! searching). Each has a page; one click downloads, installs, opens or
//! removes it, with a ring that fills as the download goes. Aggiornamenti
//! lists the new versions of installed apps ([`crate::appupdate`]).
//!
//! Drawn in just UI: the categories are a ButtonGroup down the sidebar with
//! Lucide's symbols, the apps ModularPanels, the platform a Tag, GitHub's
//! projects and files list rows joined by their corners.

use crate::appupdate::{self, Update};
use crate::dev::input::{Key, KeyEvent};
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::res;
use crate::gui::text::{self, Font};
use crate::gui::ui::{self, LineEdit};
use crate::gui::wm::{Action, App};
use crate::store::{self, Asset, CatalogApp, GhRepo, PackageInfo, Platform};
use crate::sync::IrqLock;
use crate::util::Size;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const SIDEBAR: i32 = 224;
/// The categories and their symbols (names of lucide.dev).
const SECTIONS: [(&str, &str, u32); 12] = [
    ("Scopri", "compass", ui::tint::BLUE),
    ("Ufficio", "file-text", ui::tint::INDIGO),
    ("Multimedia", "music", ui::tint::PINK),
    ("Giochi", "gamepad-2", ui::tint::RED),
    ("Creatività", "palette", ui::tint::ORANGE),
    ("Sviluppatori", "code", ui::tint::GREY),
    ("Strumenti", "wrench", ui::tint::YELLOW),
    ("Internet", "globe", ui::tint::TEAL),
    ("Windows", "app-window", ui::tint::BLUE),
    ("GitHub", "git-fork", ui::tint::PURPLE),
    ("Installate", "download", ui::tint::GREEN),
    ("Aggiornamenti", "refresh-cw", ui::tint::GREEN),
];
/// The filter by where apps come from: all, then each [`Origin`], then
/// justOS's own (justScript included).
const ORIGINS: [&str; 5] = ["Tutte", "Windows", "Linux", "Android", "justOS"];
const UPDATES: usize = 11;
const INSTALLED: usize = 10;
/// The page where a project's GitHub link is pasted.
const GITHUB: usize = 9;
const CARD_H: i32 = 90;
/// The corners of an app's card (a ModularPanel) and of the featured one.
const CARD_RAD: i32 = 22;
const BANNER_RAD: i32 = justkit::kit::size::CARD_RADIUS;
/// The list rows of GitHub's projects and files: corners and gap.
const ROW_RAD: i32 = justkit::kit::size::CARD_RADIUS;
const ROW_GAP: i32 = 4;

/// An update not installed yet for the app `id`.
fn update_for(id: &str) -> Option<Update> {
    appupdate::list().into_iter().find(|u| u.id == id && u.state != appupdate::State::Installed)
}

/// "oggi alle 18:20", "3/11 alle 9:05" or "mai".
fn when(t: u64) -> String {
    if t == 0 {
        return String::from("mai");
    }
    let (d, today) = (crate::time::from_epoch(t), crate::time::from_epoch(crate::time::now()));
    if (d.year, d.month, d.day) == (today.year, today.month, today.day) {
        format!("oggi alle {}:{:02}", d.hour, d.min)
    } else {
        format!("{}/{} alle {}:{:02}", d.day, d.month, d.hour, d.min)
    }
}

/// Something the store shows: an app on this computer or one from the
/// internet.
#[derive(Clone)]
enum Item {
    Local(PackageInfo),
    Remote(CatalogApp),
}

impl Item {
    fn id(&self) -> &str {
        match self {
            Item::Local(p) => &p.id,
            Item::Remote(a) => &a.id,
        }
    }

    fn name(&self) -> &str {
        match self {
            Item::Local(p) => &p.name,
            Item::Remote(a) => &a.name,
        }
    }

    fn category(&self) -> &str {
        match self {
            Item::Local(p) => &p.category,
            Item::Remote(a) => &a.category,
        }
    }

    fn about(&self) -> &str {
        match self {
            Item::Local(p) => &p.about,
            Item::Remote(a) => &a.about,
        }
    }

    fn developer(&self) -> &str {
        match self {
            Item::Local(p) => &p.developer,
            Item::Remote(a) => &a.developer,
        }
    }

    fn platform(&self) -> Platform {
        match self {
            Item::Local(p) => p.platform,
            Item::Remote(a) => a.platform,
        }
    }

    /// Where the app comes from, for the dot on its icon: Windows, Linux
    /// or Android. justOS's own apps and justScript programs have none.
    fn origin(&self) -> Option<Origin> {
        match self {
            Item::Local(_) => None,
            Item::Remote(a) if a.category.eq_ignore_ascii_case("android") || a.tags.iter().any(|t| t == "android" || t == "apk") => {
                Some(Origin::Android)
            }
            Item::Remote(a) => match a.platform {
                Platform::Windows => Some(Origin::Windows),
                Platform::Linux => Some(Origin::Linux),
                Platform::Android => Some(Origin::Android),
                Platform::Justos | Platform::Script => None,
            },
        }
    }

    fn installed(&self) -> Option<PackageInfo> {
        store::installed(self.id())
    }

    fn matches(&self, q: &str) -> bool {
        let q = q.to_lowercase();
        // "Just Chords" finds JustChords: names are written both ways.
        let tight: String = q.chars().filter(|c| !c.is_whitespace()).collect();
        self.name().to_lowercase().contains(&q)
            || (!tight.is_empty() && self.name().to_lowercase().replace(' ', "").contains(&tight))
            || self.about().to_lowercase().contains(&q)
            || self.category().to_lowercase().contains(&q)
            || matches!(self, Item::Remote(a) if a.tags.iter().any(|t| t.contains(&q)) || a.command.contains(&q))
    }

    fn in_section(&self, s: usize) -> bool {
        let cat = self.category();
        match s {
            0 => true,
            1 => cat == "Ufficio",
            2 => cat == "Multimedia",
            3 => cat == "Giochi",
            4 => cat == "Creatività",
            5 => cat == "Sviluppatori",
            6 => cat == "Strumenti",
            7 => cat == "Internet",
            8 => self.platform() == Platform::Windows,
            INSTALLED => self.installed().is_some(),
            _ => false,
        }
    }
}

/// Searches and release lookups on GitHub, done by a background thread.
#[derive(Clone)]
enum Remote {
    Idle,
    Busy,
    Repos(String, Vec<GhRepo>),
    Release(GhRepo, String, Vec<Asset>),
    Failed(String),
}

static REMOTE: IrqLock<Remote> = IrqLock::new(Remote::Idle);

/// The project of a pasted link, looked up by a background thread.
#[derive(Clone)]
enum Link {
    Idle,
    /// Looking for a release of this project (`owner/repo`).
    Busy(String),
    /// The project, the release found and its files for justOS (none: no
    /// release has one).
    Found(GhRepo, String, Vec<Asset>),
    Failed(String),
}

static LINK: IrqLock<Link> = IrqLock::new(Link::Idle);
static CATALOG_READY: IrqLock<bool> = IrqLock::new(false);

/// A picture of an app at work, for its page: being fetched, ready (at
/// [`SHOT_H`] units high, sharp at scale 2), or not to be had.
#[derive(Clone)]
enum Shot {
    Loading,
    Ready(Arc<Canvas>),
    Failed,
}

/// The pictures fetched so far, by address.
static SHOTS: IrqLock<BTreeMap<String, Shot>> = IrqLock::new(BTreeMap::new());
/// What a justScript project shows of itself (its pictures and NEWS.md),
/// by app id; `None` while it is read.
static EXTRAS: IrqLock<BTreeMap<String, Option<(Vec<String>, String)>>> = IrqLock::new(BTreeMap::new());

/// How high a picture is shown on an app's page.
const SHOT_H: i32 = 200;
/// The widest one may be.
const SHOT_MAX_W: i32 = 360;

/// A picture, fetched in the background the first time it is asked for.
fn shot(src: &str) -> Option<Arc<Canvas>> {
    let mut shots = SHOTS.lock();
    match shots.get(src) {
        Some(Shot::Ready(img)) => return Some(img.clone()),
        Some(_) => return None,
        None => {}
    }
    shots.insert(String::from(src), Shot::Loading);
    drop(shots);
    let url = String::from(src);
    let spawned = crate::task::spawn("store-shot", move || {
        let bytes = if url.starts_with("http://") || url.starts_with("https://") {
            crate::net::http::get(&url).ok().filter(|r| r.ok()).map(|r| r.body)
        } else {
            crate::fs::abs(&url).ok().and_then(|p| crate::fs::read_file(&p).ok())
        };
        let img = bytes.and_then(|b| justimage::decode(&b)).filter(|i| i.w > 0 && i.h > 0).map(|i| {
            let w = (i.w * SHOT_H / i.h).clamp(60, SHOT_MAX_W);
            Arc::new(i.scaled_at(w, SHOT_H, 2))
        });
        SHOTS.lock().insert(url, img.map_or(Shot::Failed, Shot::Ready));
    });
    if spawned.is_none() {
        SHOTS.lock().insert(String::from(src), Shot::Failed);
    }
    None
}

/// Whether a picture is still on its way.
fn shots_loading() -> bool {
    SHOTS.lock().values().any(|s| matches!(s, Shot::Loading)) || EXTRAS.lock().values().any(Option::is_none)
}

/// An app's pictures and what is new in it: from its package or the
/// catalog, else, for a justScript project, from its repository.
fn media(it: &Item) -> (Vec<String>, String) {
    let (shots, news, repo) = match it {
        Item::Local(p) => (p.screenshots.clone(), p.news.clone(), None),
        Item::Remote(a) => (
            a.screenshots.clone(),
            a.news.clone(),
            (a.platform == Platform::Script && !a.github.is_empty()).then(|| (a.github.clone(), a.folder.clone())),
        ),
    };
    // What the installed copy brought (its `info`).
    let (shots, news) = match it.installed() {
        Some(p) if shots.is_empty() && news.is_empty() => (p.screenshots, p.news),
        _ => (shots, news),
    };
    let Some((repo, folder)) = repo.filter(|_| shots.is_empty() && news.is_empty()) else {
        return (shots, news);
    };
    let id = String::from(it.id());
    let mut extras = EXTRAS.lock();
    match extras.get(&id) {
        Some(Some(got)) => return got.clone(),
        Some(None) => return (shots, news),
        None => {}
    }
    extras.insert(id.clone(), None);
    drop(extras);
    let spawned = crate::task::spawn("store-extras", move || {
        let got = store::script_extras(&repo, &folder);
        EXTRAS.lock().insert(id, Some(got));
    });
    if spawned.is_none() {
        EXTRAS.lock().insert(String::from(it.id()), Some((Vec::new(), String::new())));
    }
    (shots, news)
}

/// What the content shows.
#[derive(Clone)]
enum View {
    List,
    Page(Item),
    GitHub,
}

pub struct Store {
    items: Vec<Item>,
    section: usize,
    view: View,
    hover: Option<Rect>,
    scroll: i32,
    search: String,
    searching: bool,
    /// Installations started from this window.
    watching: Vec<String>,
    /// Shown under the title while the catalog is fetched.
    note: String,
    /// The card chosen with the keyboard, an index into [`Self::shown`].
    sel: Option<usize>,
    /// The area of the last frame, to keep the chosen card in sight.
    last: Rect,
    /// The filter by where apps come from, an index into [`ORIGINS`].
    origin: usize,
    /// The GitHub page's field, whether it has the keyboard, and the
    /// project last looked up from it.
    link: LineEdit,
    linking: bool,
    looked: String,
    /// What the content showed last, and when that page came (anim_ms):
    /// it fades in.
    page_key: String,
    page_at: u64,
    /// How far an app's page is scrolled below its facts, how tall that
    /// part was last drawn, its pictures as drawn (to click), and the one
    /// shown large.
    page_scroll: i32,
    page_h: i32,
    shot_rects: Vec<(Rect, String)>,
    zoom: Option<String>,
}

fn load_items() -> Vec<Item> {
    // The big programs of Debian's archive first, then justOS's own.
    let (big, other): (Vec<_>, Vec<_>) = store::catalog().into_iter().partition(|a| !a.deb.is_empty() || !a.tarball.is_empty());
    let mut v: Vec<Item> = big.into_iter().map(Item::Remote).collect();
    v.extend(store::available().into_iter().map(Item::Local));
    v.extend(other.into_iter().map(Item::Remote));
    v
}

impl Store {
    /// What is shown, to tell when the page changes (not the search's
    /// letters: the results change as they are typed).
    fn shown_key(&self) -> String {
        let view = match &self.view {
            View::List => String::from("list"),
            View::Page(it) => format!("page:{}", it.name()),
            View::GitHub => String::from("github"),
        };
        format!("{view}:{}:{}", self.section, self.search.is_empty())
    }

    /// The content beside the categories, clipped to it.
    fn draw_content(&mut self, c: &mut Canvas, area: Rect, focused: bool) {
        let ct = Self::content(area);
        match self.view.clone() {
            View::Page(it) => {
                self.draw_page(c, area, &it);
                return;
            }
            View::GitHub => {
                self.draw_github(c, area);
                return;
            }
            View::List => {}
        }
        if self.section == UPDATES && self.search.is_empty() {
            self.draw_updates(c, area);
            return;
        }
        if self.on_link_page() {
            self.draw_link(c, area, focused);
            return;
        }
        let title = if self.search.is_empty() { SECTIONS[self.section].0 } else { "Risultati" };
        text::draw(c, Font::Title, ct.x + 14, ct.y + 8, title, ui::text());
        let k = ui::kit();
        let filter = Self::origin_rect(area);
        if let Some(f) = filter {
            let hover = ui::segments(f, ORIGINS.len()).iter().position(|s| Some(*s) == self.hover);
            ui::segmented_hover(c, f, &ORIGINS, self.origin, hover);
        }
        if !self.note.is_empty() {
            let x = filter.map_or(ct.right() - 16, |f| f.x - 16);
            text::draw_right(c, Font::Small, x, ct.y + 22, &self.note, ui::text_faint());
        }
        let shown = self.shown();
        // Scrolled up, the banner and the cards go under the title, not over it.
        let saved = c.clip();
        c.set_clip(saved.intersect(&Rect::new(ct.x, ct.y + 52, ct.w, ct.h - 52)));
        if self.show_banner() {
            let b = self.banner_at(area);
            if let Some(fi) = self.featured() {
                let it = self.items[fi].clone();
                // A ModularPanel with a soft light in its corner.
                k.modular(c, b, [BANNER_RAD; 4], self.hover == Some(b));
                c.glow_round(b, BANNER_RAD, b.x + b.w / 5, b.y, b.w * 2 / 3, ui::GLOW, 170);
                k.tag(c, b.x + 28, b.y + 20, "In evidenza", ui::symbol("star"), "info");
                text::draw(c, Font::Title, b.x + 28, b.y + 44, it.name(), ui::text());
                for (k, l) in text::wrap(Font::Body, it.about(), b.w - 260).iter().take(2).enumerate() {
                    text::draw(c, Font::Body, b.x + 28, b.y + 88 + k as i32 * 22, l, ui::text_dim());
                }
                Self::draw_icon(c, &it, 112, b.right() - 150, b.y + 28);
                let btn = Rect::new(b.x + 28, b.bottom() - 52, 104, 36);
                self.draw_button(c, btn, &it);
            }
            k.caps(c, Font::Caps, ct.x + 16, b.bottom() + 20, "Tutte le app", 2, ui::text_faint());
        }
        if shown.is_empty() && self.search.is_empty() {
            let msg = if self.section == INSTALLED { "Nessuna app installata dal Negozio" } else { "Nessuna app" };
            let w = (ct.w - 24).min(420);
            let h = k.empty_height(w, true, msg, None);
            k.empty(c, Rect::new(ct.x + (ct.w - w) / 2, self.grid_top(area) + 12, w, h), ui::symbol("package-open"), msg, None);
        }
        for (n, &i) in shown.iter().enumerate() {
            let r = self.card(area, n);
            if r.bottom() < ct.y || r.y > ct.bottom() {
                continue;
            }
            let it = self.items[i].clone();
            k.modular(c, r, [CARD_RAD; 4], self.hover == Some(r));
            Self::draw_icon(c, &it, 58, r.x + 16, r.y + 16);
            text::draw(c, Font::Strong16, r.x + 90, r.y + 14, &text::fit(Font::Strong16, it.name(), r.w - 220), ui::text());
            item_chip(c, r.x + 90, r.y + 38, &it);
            text::draw(c, Font::Small, r.x + 90, r.y + 64, &text::fit(Font::Small, it.about(), r.w - 220), ui::text_faint());
            self.draw_button(c, Self::get_btn(r), &it);
            if self.sel == Some(n) && focused {
                c.stroke_round(r, CARD_RAD, 2, ui::accent());
            }
        }
        if !self.search.is_empty() {
            let g = self.github_row(area);
            if g.y < ct.bottom() {
                // A ListItem with its chevron.
                let title = format!("Cerca «{}» su GitHub", self.search);
                let row = justkit::Row {
                    title: &title,
                    description: Some("Programmi Linux e Windows dai progetti open source"),
                    icon: ui::symbol("search"),
                    chevron: justkit::Chevron::Right,
                    hover: self.hover == Some(g),
                    ..Default::default()
                };
                k.row(c, g, [CARD_RAD; 4], &row);
            }
        }
        c.set_clip(saved);
    }

    pub fn new() -> Store {
        *CATALOG_READY.lock() = false;
        crate::task::spawn("store-catalog", || {
            let _ = store::refresh_catalog();
            *CATALOG_READY.lock() = true;
        });
        Store {
            items: load_items(),
            section: 0,
            view: View::List,
            hover: None,
            scroll: 0,
            search: String::new(),
            searching: false,
            watching: Vec::new(),
            note: String::from("Aggiorno il catalogo…"),
            sel: None,
            last: Rect::new(0, 0, 960, 620),
            origin: 0,
            link: LineEdit::new("", 200),
            linking: false,
            looked: String::new(),
            page_key: String::new(),
            page_at: 0,
            page_scroll: 0,
            page_h: 0,
            shot_rects: Vec::new(),
            zoom: None,
        }
    }

    fn shown(&self) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&i| {
                let it = &self.items[i];
                let origin_ok = match self.origin {
                    1 => it.origin() == Some(Origin::Windows),
                    2 => it.origin() == Some(Origin::Linux),
                    3 => it.origin() == Some(Origin::Android),
                    4 => it.origin().is_none(),
                    _ => true,
                };
                origin_ok && if self.search.is_empty() { it.in_section(self.section) } else { it.matches(&self.search) }
            })
            .collect()
    }

    fn featured(&self) -> Option<usize> {
        self.items
            .iter()
            .position(|i| matches!(i, Item::Remote(a) if a.featured && a.id == "gimp"))
            .or_else(|| self.items.iter().position(|i| matches!(i, Item::Remote(a) if a.featured)))
    }

    fn content(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + 8, area.y + 8, area.w - SIDEBAR - 16, area.h - 16)
    }

    fn banner(area: Rect) -> Rect {
        let c = Self::content(area);
        Rect::new(c.x + 12, c.y + 56, c.w - 24, 168)
    }

    /// The banner where it is drawn: it scrolls with the cards below it.
    fn banner_at(&self, area: Rect) -> Rect {
        let b = Self::banner(area);
        Rect::new(b.x, b.y - self.scroll, b.w, b.h)
    }

    fn show_banner(&self) -> bool {
        self.section == 0 && self.search.is_empty() && self.featured().is_some()
    }

    fn grid_top(&self, area: Rect) -> i32 {
        let c = Self::content(area);
        if self.show_banner() {
            Self::banner(area).bottom() + 48
        } else {
            c.y + 60
        }
    }

    /// The filter by origin, at the right of the title (none in a narrow
    /// window: the menu Provenienza has it too).
    fn origin_rect(area: Rect) -> Option<Rect> {
        let c = Self::content(area);
        let seg = ORIGINS.iter().map(|l| text::width(Font::Strong15, l)).max().unwrap_or(0) + 28;
        let w = seg * ORIGINS.len() as i32 + 3 * (ORIGINS.len() as i32 - 1);
        (c.w >= w + 200).then(|| Rect::new(c.right() - 14 - w, c.y + 12, w, 32))
    }

    fn set_origin(&mut self, o: usize) -> Action {
        self.origin = o.min(ORIGINS.len() - 1);
        self.view = View::List;
        self.scroll = 0;
        self.sel = None;
        Action::Redraw
    }

    fn card(&self, area: Rect, k: usize) -> Rect {
        let c = Self::content(area);
        let cols = if c.w > 620 { 2 } else { 1 };
        let w = (c.w - 24 - (cols - 1) * 12) / cols;
        let (col, row) = (k as i32 % cols, k as i32 / cols);
        Rect::new(c.x + 12 + col * (w + 12), self.grid_top(area) + row * (CARD_H + 12) - self.scroll, w, CARD_H)
    }

    /// The "search on GitHub" row under the results.
    fn github_row(&self, area: Rect) -> Rect {
        let n = self.shown().len();
        let c = Self::content(area);
        let cols = if c.w > 620 { 2 } else { 1 };
        let rows = (n as i32 + cols - 1) / cols;
        Rect::new(c.x + 12, self.grid_top(area) + rows * (CARD_H + 12) - self.scroll, c.w - 24, 74)
    }

    fn get_btn(card: Rect) -> Rect {
        Rect::new(card.right() - 114, card.y + (card.h - 36) / 2, 96, 36)
    }

    fn place(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, area.y + 94 + i as i32 * 39, SIDEBAR - 24, 36)
    }

    fn search_rect(area: Rect) -> Rect {
        Rect::new(area.x + 12, area.y + 14, SIDEBAR - 24, 38)
    }

    fn back_btn(area: Rect) -> Rect {
        let c = Self::content(area);
        Rect::new(c.x + 12, c.y + 12, 36, 36)
    }

    fn page_btns(area: Rect) -> [Rect; 2] {
        let c = Self::content(area);
        [Rect::new(c.x + 170, c.y + 154, 120, 36), Rect::new(c.x + 300, c.y + 154, 120, 36)]
    }

    fn cols(area: Rect) -> usize {
        if Self::content(area).w > 620 {
            2
        } else {
            1
        }
    }

    /// Shows a category from the start.
    fn go(&mut self, i: usize) -> Action {
        self.section = i.min(SECTIONS.len() - 1);
        self.view = View::List;
        self.scroll = 0;
        self.search.clear();
        self.searching = false;
        self.linking = self.section == GITHUB;
        self.sel = None;
        Action::Redraw
    }

    /// Moves the keyboard choice by `d` cards and scrolls it into sight.
    fn step(&mut self, d: i32) {
        let n = self.shown().len() as i32;
        if n == 0 {
            return;
        }
        let k = match self.sel {
            None => 0,
            Some(k) => (k as i32 + d).clamp(0, n - 1),
        } as usize;
        self.sel = Some(k);
        let area = self.last;
        let ct = Self::content(area);
        let r = self.card(area, k);
        if r.y < ct.y + 56 {
            self.scroll = (self.scroll - (ct.y + 56 - r.y)).max(0);
        } else if r.bottom() > ct.bottom() - 8 {
            self.scroll += r.bottom() - (ct.bottom() - 8);
        }
    }

    /// Draws an app's icon: its own picture once installed, else a tile in
    /// its colour with its initials.
    fn draw_icon(c: &mut Canvas, it: &Item, size: i32, x: i32, y: i32) {
        if let Some(icon) = store::icon(it.id()) {
            res::draw_icon(c, &icon, size, x, y);
        } else {
            match it {
                Item::Local(p) => res::draw_icon(c, if p.gui { "window" } else { "terminal" }, size, x, y),
                Item::Remote(a) => draw_tile(c, Rect::new(x, y, size, size), &a.name, a.color),
            }
        }
        if let Some(o) = it.origin() {
            origin_dot(c, Rect::new(x, y, size, size), o);
        }
    }

    /// The state of an item's button: (label, primary); "" while installing.
    fn button_state(&self, it: &Item) -> (&'static str, bool) {
        if store::job(it.id()).is_some_and(|j| j.result.is_none()) {
            return ("", false);
        }
        match it.installed() {
            Some(_)
                if update_for(it.id()).is_some_and(|u| matches!(u.state, appupdate::State::Available | appupdate::State::Failed(_))) =>
            {
                ("Aggiorna", true)
            }
            Some(_) => ("Apri", false),
            None => ("Ottieni", true),
        }
    }

    fn draw_button(&self, c: &mut Canvas, r: Rect, it: &Item) {
        let progress = match store::job(it.id()).filter(|j| j.result.is_none()) {
            Some(j) => Some((j.done, j.total)),
            None => match update_for(it.id()).map(|u| u.state) {
                Some(appupdate::State::Downloading { done, total }) => Some((done, total)),
                _ => None,
            },
        };
        if let Some((done, total)) = progress {
            draw_ring(c, r, done, total);
            return;
        }
        let (label, primary) = self.button_state(it);
        ui::button(c, r, label, primary, self.hover == Some(r));
    }

    /// The button of an item was pressed.
    fn act(&mut self, it: &Item) -> Action {
        if store::job(it.id()).is_some_and(|j| j.result.is_none()) {
            return Action::None;
        }
        if self.button_state(it).0 == "Aggiorna" {
            return self.update(it.id());
        }
        if let Some(p) = it.installed() {
            return if p.gui { Action::Spawn(store::program_path(&p)) } else { Action::Run(p.open.clone()) };
        }
        match it {
            Item::Local(p) => match store::install(&p.id) {
                Ok(_) => {
                    let how = if p.gui { "La trovi tra le applicazioni." } else { "Si usa nel Terminale." };
                    Action::Notify(format!("{} installata", p.name), String::from(how), "store")
                }
                Err(e) => Action::Notify(p.name.clone(), format!("Installazione non riuscita: {e}"), "store"),
            },
            Item::Remote(a) => {
                if !crate::net::online() {
                    return Action::Notify(a.name.clone(), String::from("Serve una connessione a internet."), "store");
                }
                store::start_install(a.clone());
                self.watching.push(a.id.clone());
                Action::Redraw
            }
        }
    }

    /// Updates one app ("all": every one) in the background.
    fn update(&mut self, id: &str) -> Action {
        if !crate::net::online() && update_for(id).is_some_and(|u| u.state != appupdate::State::Ready) {
            return Action::Notify(String::from("Aggiornamenti"), String::from("Serve una connessione a internet."), "store");
        }
        appupdate::install_in_background(id);
        Action::Redraw
    }

    // ------------------------------------------------------------------------
    // Aggiornamenti

    fn check_btn(area: Rect) -> Rect {
        let c = Self::content(area);
        Rect::new(c.right() - 160, c.y + 10, 146, 36)
    }

    fn all_btn(area: Rect) -> Rect {
        let c = Self::content(area);
        Rect::new(c.right() - 316, c.y + 10, 146, 36)
    }

    /// "Aggiorna le app automaticamente": a SettingRow.
    fn auto_row(area: Rect) -> Rect {
        let c = Self::content(area);
        Rect::new(c.x + 12, c.y + 84, c.w - 24, justkit::kit::size::ROW_PAD_Y * 2 + 38)
    }

    /// Where the SettingRow draws its toggle.
    fn auto_toggle(area: Rect) -> Rect {
        let r = Self::auto_row(area);
        let (w, h) = (justkit::kit::size::TOGGLE_W, justkit::kit::size::TOGGLE_H);
        Rect::new(r.right() - 18 - w, r.y + (r.h - h) / 2, w, h)
    }

    /// Where the list of updates starts.
    fn updates_top(area: Rect) -> i32 {
        Self::auto_row(area).bottom() + 18
    }

    fn update_rows(&self, area: Rect, n: usize) -> Vec<Rect> {
        let c = Self::content(area);
        let top = Self::updates_top(area);
        (0..n).map(|i| Rect::new(c.x + 12, top + i as i32 * (CARD_H + 12) - self.scroll, c.w - 24, CARD_H)).collect()
    }

    fn draw_updates(&mut self, c: &mut Canvas, area: Rect) {
        let ct = Self::content(area);
        text::draw(c, Font::Title, ct.x + 14, ct.y + 8, "Aggiornamenti", ui::text());
        let list = appupdate::list();
        let open = list.iter().filter(|u| u.state != appupdate::State::Installed).count();
        let check = Self::check_btn(area);
        let k = ui::kit();
        if appupdate::checking() {
            k.spinner(c, check.x + 20, check.y + check.h / 2, spin());
            k.text_mid(c, Font::Body, check.x + 44, check.y + check.h / 2, "Controllo…", ui::text_dim());
        } else {
            ui::button(c, check, "Controlla ora", false, self.hover == Some(check));
        }
        if open > 1 {
            let all = Self::all_btn(area);
            ui::button(c, all, "Aggiorna tutte", true, self.hover == Some(all));
        }
        let mut line = format!("Ultimo controllo: {}", when(appupdate::last_check()));
        if let Some(e) = appupdate::last_error() {
            line.push_str(&format!(" · {e}"));
        }
        text::draw(c, Font::Small, ct.x + 16, ct.y + 56, &text::fit(Font::Small, &line, ct.w - 40), ui::text_faint());
        let row = Self::auto_row(area);
        let auto = justkit::Row {
            title: "Aggiorna le app automaticamente",
            description: Some("Ogni sei ore; un'app aperta si aggiorna quando la chiudi"),
            icon: ui::symbol("refresh-cw"),
            hover: self.hover == Some(row),
            ..Default::default()
        };
        k.setting(c, row, [justkit::kit::size::CARD_RADIUS; 4], &auto, appupdate::auto(), ui::accent(), false);
        let top = Self::updates_top(area);
        if list.is_empty() {
            let w = (ct.w - 24).min(420);
            let h = k.empty_height(w, true, "Le tue app sono aggiornate", None);
            k.empty(c, Rect::new(ct.x + (ct.w - w) / 2, top + 12, w, h), ui::symbol("circle-check"), "Le tue app sono aggiornate", None);
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&Rect::new(ct.x, top - 6, ct.w, ct.bottom() - top + 6)));
        for (r, u) in self.update_rows(area, list.len()).into_iter().zip(list.iter()) {
            if r.bottom() < top || r.y > ct.bottom() {
                continue;
            }
            k.modular(c, r, [CARD_RAD; 4], false);
            match store::icon(&u.id) {
                Some(icon) => res::draw_icon(c, &icon, 58, r.x + 14, r.y + 14),
                None => res::draw_icon(c, "window", 58, r.x + 14, r.y + 14),
            }
            text::draw(c, Font::Strong16, r.x + 86, r.y + 14, &text::fit(Font::Strong16, &u.name, r.w - 240), ui::text());
            text::draw(c, Font::Small, r.x + 86, r.y + 38, &format!("Versione {} (prima {})", u.version, u.current), ui::text_dim());
            let note = if !u.new_permissions.is_empty() && u.state != appupdate::State::Installed {
                let what: Vec<String> = u.new_permissions.iter().map(|p| crate::sandbox::describe(p)).collect();
                format!("Chiede anche: {}", what.join(", "))
            } else {
                match &u.state {
                    appupdate::State::Ready if u.in_use() => String::from("Si installa quando chiudi l'app"),
                    appupdate::State::Ready => String::from("Scaricato"),
                    appupdate::State::Installed => String::from("Aggiornata"),
                    appupdate::State::Failed(e) => format!("Non riuscito: {e}"),
                    appupdate::State::Downloading { .. } => String::from("Scarico…"),
                    appupdate::State::Available => String::new(),
                }
            };
            text::draw(c, Font::Small, r.x + 86, r.y + 58, &text::fit(Font::Small, &note, r.w - 220), ui::text_faint());
            let btn = Self::get_btn(r);
            match &u.state {
                appupdate::State::Downloading { done, total } => draw_ring(c, btn, *done, *total),
                appupdate::State::Installed => {}
                appupdate::State::Ready if !u.needs_approval() && u.in_use() => {}
                _ => ui::button(c, btn, "Aggiorna", true, self.hover == Some(btn)),
            }
        }
        c.set_clip(saved);
    }

    fn press_updates(&mut self, area: Rect, ax: i32, ay: i32) -> Action {
        if Self::check_btn(area).contains(ax, ay) && !appupdate::checking() {
            if !crate::net::online() {
                return Action::Notify(String::from("Aggiornamenti"), String::from("Serve una connessione a internet."), "store");
            }
            appupdate::check_in_background();
            return Action::Redraw;
        }
        let list = appupdate::list();
        if list.iter().filter(|u| u.state != appupdate::State::Installed).count() > 1 && Self::all_btn(area).contains(ax, ay) {
            return self.update("all");
        }
        if Self::auto_toggle(area).contains(ax, ay) || Self::auto_row(area).contains(ax, ay) {
            appupdate::set_auto(!appupdate::auto());
            return Action::Redraw;
        }
        for (r, u) in self.update_rows(area, list.len()).into_iter().zip(list.iter()) {
            if Self::get_btn(r).contains(ax, ay)
                && u.state != appupdate::State::Installed
                && !matches!(u.state, appupdate::State::Downloading { .. })
            {
                return self.update(&u.id);
            }
        }
        Action::Redraw
    }

    fn remove(&mut self, it: &Item) -> Action {
        let name = it.name().to_string();
        if it.installed().is_some_and(|p| p.removes_slowly()) {
            // dpkg takes a while: in the background, with the ring.
            store::start_remove(it.id());
            self.watching.push(it.id().to_string());
            return Action::Redraw;
        }
        match store::remove(it.id()) {
            Ok(()) => Action::Notify(format!("{name} rimossa"), String::from("Puoi installarla di nuovo quando vuoi."), "store"),
            Err(e) => Action::Notify(name, format!("Non si è potuta rimuovere: {e}"), "store"),
        }
    }

    fn start_github_search(&mut self) {
        let q = self.search.trim().to_string();
        if q.is_empty() {
            return;
        }
        *REMOTE.lock() = Remote::Busy;
        self.view = View::GitHub;
        self.scroll = 0;
        crate::task::spawn("store-github", move || {
            let r = match store::github_search(&q) {
                Ok(v) => Remote::Repos(q, v),
                Err(e) => Remote::Failed(e),
            };
            *REMOTE.lock() = r;
        });
    }

    fn open_repo(&mut self, repo: GhRepo) {
        *REMOTE.lock() = Remote::Busy;
        crate::task::spawn("store-github", move || {
            let r = match store::github_release(&repo.full_name) {
                Ok((tag, assets)) => Remote::Release(repo, tag, assets),
                Err(e) => Remote::Failed(e),
            };
            *REMOTE.lock() = r;
        });
    }

    fn repo_rows(area: Rect, n: usize, scroll: i32) -> Vec<Rect> {
        let c = Self::content(area);
        (0..n).map(|i| Rect::new(c.x + 12, c.y + 64 + i as i32 * (62 + ROW_GAP) - scroll, c.w - 24, 62)).collect()
    }

    /// A page's title beside the back button.
    fn header(c: &mut Canvas, area: Rect, title: &str) {
        let ct = Self::content(area);
        let b = Self::back_btn(area);
        ui::kit().text_fit(c, Font::Strong20, b.right() + 14, b.y + b.h / 2, ct.right() - b.right() - 30, title, ui::text());
    }

    fn draw_github(&mut self, c: &mut Canvas, area: Rect) {
        let ct = Self::content(area);
        let k = ui::kit();
        ui::icon_button(c, Self::back_btn(area), "chevron-left", self.hover == Some(Self::back_btn(area)));
        let state = REMOTE.lock().clone();
        match state {
            Remote::Idle | Remote::Busy => {
                Self::header(c, area, "GitHub");
                k.spinner(c, ct.x + ct.w / 2, ct.y + 180, spin());
                text::draw_centered(c, Font::Body, ct.x + ct.w / 2, ct.y + 214, "Cerco su GitHub…", ui::text_dim());
            }
            Remote::Failed(e) => {
                Self::header(c, area, "GitHub");
                let w = (ct.w - 24).min(460);
                let h = k.alert_height(w, "danger", None, "GitHub non risponde", Some(&e));
                k.alert(c, Rect::new(ct.x + (ct.w - w) / 2, ct.y + 120, w, h), "danger", None, "GitHub non risponde", Some(&e));
            }
            Remote::Repos(q, repos) => {
                Self::header(c, area, &format!("«{q}» su GitHub"));
                if repos.is_empty() {
                    let w = (ct.w - 24).min(420);
                    let h = k.empty_height(w, true, "Nessun progetto trovato", None);
                    k.empty(c, Rect::new(ct.x + (ct.w - w) / 2, ct.y + 120, w, h), ui::symbol("search"), "Nessun progetto trovato", None);
                }
                let n = repos.len();
                // Scrolled up, the rows go under the title, not over it.
                let saved = c.clip();
                c.set_clip(saved.intersect(&Rect::new(ct.x, ct.y + 56, ct.w, ct.h - 56)));
                for (i, (r, repo)) in Self::repo_rows(area, n, self.scroll).into_iter().zip(repos.iter()).enumerate() {
                    if r.bottom() < ct.y + 56 || r.y > ct.bottom() {
                        continue;
                    }
                    k.row_box(c, r, justkit::corners(i, n, ROW_RAD, 6, false), self.hover == Some(r), false);
                    let name = repo.full_name.rsplit('/').next().unwrap_or("");
                    draw_tile(c, Rect::new(r.x + 12, r.y + 9, 44, 44), name, 0xFF3B_4252);
                    text::draw(c, Font::Strong16, r.x + 70, r.y + 11, &text::fit(Font::Strong16, &repo.full_name, r.w - 200), ui::text());
                    text::draw(c, Font::Small, r.x + 70, r.y + 34, &text::fit(Font::Small, &repo.description, r.w - 200), ui::text_dim());
                    let stars = format!("{}", repo.stars);
                    let sw = text::width(Font::Small, &stars);
                    k.text_mid(c, Font::Small, r.right() - 20 - sw, r.y + r.h / 2, &stars, ui::text_dim());
                    k.icon(c, "star", 14, r.right() - 20 - sw - 20, r.y + r.h / 2 - 7, ui::text_dim());
                }
                c.set_clip(saved);
            }
            Remote::Release(repo, tag, assets) => {
                Self::header(c, area, &repo.full_name);
                text::draw(c, Font::Body, ct.x + 14, ct.y + 62, &text::fit(Font::Body, &repo.description, ct.w - 30), ui::text_dim());
                k.caps(c, Font::Caps, ct.x + 14, ct.y + 98, &format!("Ultima versione {tag}"), 1, ui::text_faint());
                if assets.is_empty() {
                    text::draw(
                        c,
                        Font::Body,
                        ct.x + 14,
                        ct.y + 130,
                        "Nessuna versione per justOS (Linux statico, Windows x64 o Android) in questa release.",
                        ui::text_dim(),
                    );
                }
                let n = assets.len();
                for (i, (r, a)) in Self::repo_rows(area, n, 0).into_iter().map(|r| r.offset(0, 64)).zip(assets.iter()).enumerate() {
                    if r.y > ct.bottom() {
                        break;
                    }
                    k.row_box(c, r, justkit::corners(i, n, ROW_RAD, 6, false), false, false);
                    platform_chip(c, r.x + 16, r.y + 20, a.platform);
                    text::draw(c, Font::Strong16, r.x + 96, r.y + 12, &text::fit(Font::Strong16, &a.name, r.w - 240), ui::text());
                    text::draw(c, Font::Small, r.x + 96, r.y + 34, &if a.platform == Platform::Script { String::from("app per justOS") } else { format!("{}", Size(a.size)) }, ui::text_dim());
                    let it = Item::Remote(self.asset_app(&repo, a));
                    self.draw_button(c, Self::get_btn(r), &it);
                }
                text::draw(
                    c,
                    Font::Small,
                    ct.x + 14,
                    ct.bottom() - 26,
                    "Le app di GitHub non sono verificate da justOS: installa solo progetti di cui ti fidi.",
                    ui::text_faint(),
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // GitHub: a pasted link

    fn on_link_page(&self) -> bool {
        self.section == GITHUB && self.search.is_empty() && matches!(self.view, View::List)
    }

    /// The field, the found project's card and its two buttons (Annulla,
    /// Installa).
    fn link_parts(area: Rect) -> (Rect, Rect, Rect, Rect) {
        let ct = Self::content(area);
        let field = Rect::new(ct.x + 14, ct.y + 92, ct.w - 28, 40);
        let card = Rect::new(ct.x + 12, ct.y + 152, ct.w - 24, 196);
        let install = Rect::new(card.right() - 20 - 120, card.bottom() - 20 - 36, 120, 36);
        let cancel = Rect::new(install.x - 10 - 110, install.y, 110, 36);
        (field, card, cancel, install)
    }

    /// The rows of the release's other files, under the card.
    fn link_rows(area: Rect, n: usize) -> Vec<Rect> {
        let (_, card, _, _) = Self::link_parts(area);
        (0..n).map(|i| Rect::new(card.x, card.bottom() + 44 + i as i32 * (62 + ROW_GAP), card.w, 62)).collect()
    }

    /// Looks the field's project up, once per project.
    fn check_link(&mut self, again: bool) {
        let Some(repo) = store::parse_repo_link(&self.link.text) else {
            self.looked.clear();
            *LINK.lock() = Link::Idle;
            return;
        };
        if repo == self.looked && !again {
            return;
        }
        self.looked = repo.clone();
        *LINK.lock() = Link::Busy(repo.clone());
        crate::task::spawn("store-link", move || {
            let r = match store::github_compatible(&repo) {
                Ok((p, tag, assets)) => Link::Found(p, tag, assets),
                Err(e) => Link::Failed(e),
            };
            // A newer link may have been pasted meanwhile.
            let mut l = LINK.lock();
            if matches!(&*l, Link::Busy(r) if *r == repo) {
                *l = r;
            }
        });
    }

    /// Forgets the link (Annulla).
    fn clear_link(&mut self) {
        self.link.set("");
        self.looked.clear();
        self.linking = true;
        *LINK.lock() = Link::Idle;
    }

    /// The found project and its first (best) file, as an item.
    fn link_item(&self) -> Option<(GhRepo, Vec<Asset>)> {
        match LINK.lock().clone() {
            Link::Found(p, _, assets) if !assets.is_empty() => Some((p, assets)),
            _ => None,
        }
    }

    fn draw_link(&mut self, c: &mut Canvas, area: Rect, focused: bool) {
        let ct = Self::content(area);
        let k = ui::kit();
        let (field, card, cancel, install) = Self::link_parts(area);
        text::draw(c, Font::Title, ct.x + 14, ct.y + 8, "GitHub", ui::text());
        text::draw(
            c,
            Font::Body,
            ct.x + 14,
            ct.y + 56,
            &text::fit(Font::Body, "Incolla il link di un progetto: justOS trova la versione giusta e ti chiede se installarla.", ct.w - 30),
            ui::text_dim(),
        );
        self.link.draw(c, field, "https://github.com/autore/progetto", self.linking && focused);
        let state = LINK.lock().clone();
        let mid = ct.x + ct.w / 2;
        match state {
            Link::Idle => {
                let w = (ct.w - 24).min(460);
                let (title, about) = if self.link.text.trim().is_empty() {
                    ("Incolla un link con Ctrl+V", "Servono programmi per Linux (statici), Windows x64 o app Android tra i file delle release.")
                } else {
                    ("Questo non sembra un link di GitHub", "Un link è fatto così: github.com/autore/progetto")
                };
                let h = k.empty_height(w, true, title, Some(about));
                k.empty(c, Rect::new(mid - w / 2, card.y + 16, w, h), ui::symbol("git-fork"), title, Some(about));
            }
            Link::Busy(repo) => {
                k.spinner(c, mid, card.y + 50, spin());
                let msg = format!("Cerco una versione di {repo} per justOS…");
                text::draw_centered(c, Font::Body, mid, card.y + 84, &text::fit(Font::Body, &msg, ct.w - 40), ui::text_dim());
            }
            Link::Failed(e) => {
                let w = (ct.w - 24).min(460);
                let h = k.alert_height(w, "danger", None, "GitHub non risponde", Some(&e));
                k.alert(c, Rect::new(mid - w / 2, card.y, w, h), "danger", None, "GitHub non risponde", Some(&e));
            }
            Link::Found(p, tag, assets) if assets.is_empty() => {
                let w = (ct.w - 24).min(500);
                let about = if tag.is_empty() {
                    format!("{} non ha ancora pubblicato release.", p.full_name)
                } else {
                    format!("Nessuna release di {} (l'ultima è {tag}) ha un programma per Linux statico, Windows x64 o Android.", p.full_name)
                };
                let h = k.alert_height(w, "warning", None, "Nessuna versione per justOS", Some(&about));
                k.alert(c, Rect::new(mid - w / 2, card.y, w, h), "warning", None, "Nessuna versione per justOS", Some(&about));
            }
            Link::Found(p, tag, assets) => {
                k.modular(c, card, [CARD_RAD; 4], false);
                let name = p.full_name.rsplit('/').next().unwrap_or("");
                draw_tile(c, Rect::new(card.x + 20, card.y + 20, 58, 58), name, 0xFF3B_4252);
                let tx = card.x + 96;
                text::draw(c, Font::Strong20, tx, card.y + 20, &text::fit(Font::Strong20, &p.full_name, card.right() - tx - 120), ui::text());
                let stars = format!("{}", p.stars);
                let sw = text::width(Font::Small, &stars);
                k.text_mid(c, Font::Small, card.right() - 20 - sw, card.y + 32, &stars, ui::text_dim());
                k.icon(c, "star", 14, card.right() - 20 - sw - 20, card.y + 25, ui::text_dim());
                let about = if p.description.is_empty() { "Nessuna descrizione" } else { p.description.as_str() };
                text::draw(c, Font::Small, tx, card.y + 50, &text::fit(Font::Small, about, card.right() - tx - 20), ui::text_dim());
                k.tag(c, tx, card.y + 74, &format!("Versione {tag}"), ui::symbol("tag"), "info");
                let a = &assets[0];
                platform_chip(c, card.x + 20, card.y + 112, a.platform);
                text::draw(
                    c,
                    Font::Body,
                    card.x + 100,
                    card.y + 112,
                    &text::fit(Font::Body, &if a.platform == Platform::Script { format!("{} · app per justOS", a.name) } else { format!("{} · {}", a.name, Size(a.size)) }, card.w - 120),
                    ui::text(),
                );
                let it = Item::Remote(self.asset_app(&p, a));
                let fresh = self.button_state(&it).0 == "Ottieni";
                let question = if fresh { "Vuoi installarla?" } else if it.installed().is_some() { "È installata." } else { "La sto installando…" };
                k.text_mid(c, Font::Strong16, card.x + 20, install.y + install.h / 2, question, ui::text());
                if fresh {
                    ui::button(c, cancel, "Annulla", false, self.hover == Some(cancel));
                    ui::button(c, install, "Installa", true, self.hover == Some(install));
                } else {
                    self.draw_button(c, install, &it);
                }
                if assets.len() > 1 {
                    k.caps(c, Font::Caps, card.x + 4, card.bottom() + 18, "Altri file di questa versione", 1, ui::text_faint());
                    let n = assets.len() - 1;
                    for (i, (r, a)) in Self::link_rows(area, n).into_iter().zip(assets[1..].iter()).enumerate() {
                        if r.bottom() > ct.bottom() - 34 {
                            break;
                        }
                        k.row_box(c, r, justkit::corners(i, n, ROW_RAD, 6, false), false, false);
                        platform_chip(c, r.x + 16, r.y + 20, a.platform);
                        text::draw(c, Font::Strong16, r.x + 96, r.y + 12, &text::fit(Font::Strong16, &a.name, r.w - 240), ui::text());
                        text::draw(c, Font::Small, r.x + 96, r.y + 34, &if a.platform == Platform::Script { String::from("app per justOS") } else { format!("{}", Size(a.size)) }, ui::text_dim());
                        let it = Item::Remote(self.asset_app(&p, a));
                        self.draw_button(c, Self::get_btn(r), &it);
                    }
                }
                text::draw(
                    c,
                    Font::Small,
                    ct.x + 14,
                    ct.bottom() - 26,
                    "Le app di GitHub non sono verificate da justOS: installa solo progetti di cui ti fidi.",
                    ui::text_faint(),
                );
            }
        }
    }

    fn link_targets(&self, area: Rect) -> Vec<Rect> {
        let (field, _, cancel, install) = Self::link_parts(area);
        let mut v = vec![field];
        if let Some((_, assets)) = self.link_item() {
            v.push(cancel);
            v.push(install);
            v.extend(Self::link_rows(area, assets.len() - 1).into_iter().map(Self::get_btn));
        }
        v
    }

    fn press_link(&mut self, area: Rect, ax: i32, ay: i32, double: bool) -> Action {
        let (field, _, cancel, install) = Self::link_parts(area);
        if field.contains(ax, ay) {
            self.linking = true;
            self.link.press(field, ax, double);
            return Action::Redraw;
        }
        self.linking = false;
        if let Some((p, assets)) = self.link_item() {
            let first = Item::Remote(self.asset_app(&p, &assets[0]));
            let fresh = self.button_state(&first).0 == "Ottieni";
            if install.contains(ax, ay) {
                return self.act(&first);
            }
            if fresh && cancel.contains(ax, ay) {
                self.clear_link();
                return Action::Redraw;
            }
            let ct = Self::content(area);
            for (r, a) in Self::link_rows(area, assets.len() - 1).into_iter().zip(assets[1..].iter()) {
                if r.bottom() <= ct.bottom() - 34 && Self::get_btn(r).contains(ax, ay) {
                    let it = Item::Remote(self.asset_app(&p, a));
                    return self.act(&it);
                }
            }
        }
        Action::Redraw
    }

    /// Keys on the GitHub page: the field's while it has the keyboard;
    /// Invio installs what was found. None: not handled here.
    fn key_link(&mut self, ev: &KeyEvent) -> Option<Action> {
        if ev.key == Key::Enter {
            if let Some((p, assets)) = self.link_item() {
                let it = Item::Remote(self.asset_app(&p, &assets[0]));
                return Some(self.act(&it));
            }
            self.check_link(true);
            return Some(Action::Redraw);
        }
        // Typing on the page writes in the field.
        if !self.linking && !ev.ctrl && matches!(ev.key, Key::Char(c) if !c.is_control()) {
            self.linking = true;
        }
        if !self.linking {
            return None;
        }
        if ev.key == Key::Escape {
            self.linking = false;
            return Some(Action::Redraw);
        }
        if self.link.key(ev) {
            self.check_link(false);
            return Some(Action::Redraw);
        }
        // Ctrl+1…0, Ctrl+F and the rest still work.
        if ev.ctrl {
            return None;
        }
        Some(Action::None)
    }

    /// A catalog entry for one file of a GitHub release.
    fn asset_app(&self, repo: &GhRepo, a: &Asset) -> CatalogApp {
        let mut app = store::app_from_repo(repo, a.platform);
        app.asset = a.name.clone();
        if a.platform == Platform::Windows {
            app.id = format!("{}-win", app.id);
            app.command = format!("{}w", app.command);
            app.open = format!("{} --help", app.command);
        }
        app
    }

    fn draw_page(&mut self, c: &mut Canvas, area: Rect, it: &Item) {
        let ct = Self::content(area);
        let back = Self::back_btn(area);
        ui::icon_button(c, back, "chevron-left", self.hover == Some(back));
        Self::draw_icon(c, it, 128, ct.x + 20, ct.y + 58);
        text::draw(c, Font::Title, ct.x + 170, ct.y + 60, &text::fit(Font::Title, it.name(), ct.w - 190), ui::text());
        text::draw(
            c,
            Font::Body,
            ct.x + 170,
            ct.y + 102,
            &text::fit(
                Font::Body,
                &match it {
                    Item::Remote(a) if !a.size.is_empty() => format!("{} · {} · {}", it.developer(), it.category(), a.size),
                    _ => format!("{} · {}", it.developer(), it.category()),
                },
                ct.w - 300,
            ),
            ui::text_dim(),
        );
        item_chip(c, ct.x + 170, ct.y + 126, it);
        let [get, remove] = Self::page_btns(area);
        self.draw_button(c, get, it);
        if it.installed().is_some() && store::job(it.id()).is_none_or(|j| j.result.is_some()) {
            ui::button_danger(c, remove, "Rimuovi", self.hover == Some(remove));
        }
        if let Some(j) = store::job(it.id()).filter(|j| j.result.is_none()) {
            let what = match j.total {
                Some(_) if j.permille => format!("{} · {} %", j.phase, j.done / 10),
                Some(t) => format!("{} · {} di {}", j.phase, Size(j.done), Size(t)),
                None if j.done > 0 => format!("{} · {}", j.phase, Size(j.done)),
                None => String::from(j.phase),
            };
            text::draw(c, Font::Small, get.right() + 16, get.y + 10, &what, ui::text_dim());
        }
        c.fill(Rect::new(ct.x + 16, ct.y + 206, ct.w - 32, 1), ui::line());
        let installed = it.installed();
        let (version, size, license, kind) = match it {
            Item::Local(p) => (
                installed.as_ref().map(|i| i.version.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| p.version.clone()),
                format!("{}", Size(p.size)),
                String::from("—"),
                String::from(if p.gui { "App" } else { "Terminale" }),
            ),
            Item::Remote(a) => (
                installed.as_ref().map(|p| p.version.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| String::from("Ultima")),
                String::from(if a.github.is_empty() { "—" } else { "GitHub" }),
                if a.license.is_empty() { String::from("—") } else { a.license.clone() },
                // Programs with a window: justScript's, Windows' and Android's,
                // and Linux's that come with a .desktop file.
                String::from(match a.platform {
                    Platform::Script | Platform::Windows | Platform::Android => "App",
                    _ if !a.desktop.is_empty() || installed.as_ref().is_some_and(|p| p.gui) => "App",
                    _ => "Terminale",
                }),
            ),
        };
        let from = String::from(match it.origin() {
            Some(Origin::Windows) => "Windows",
            Some(Origin::Linux) => "Linux",
            Some(Origin::Android) => "Android",
            None => "justOS",
        });
        let facts = [("Versione", version), ("Provenienza", from), ("Fonte", size), ("Licenza", license), ("Tipo", kind)];
        let fw = (ct.w - 32) / facts.len() as i32;
        for (k, (label, value)) in facts.iter().enumerate() {
            let x = ct.x + 16 + k as i32 * fw + fw / 2;
            let lw = ui::caps_width(label);
            ui::caps(c, x - lw / 2, ct.y + 222, label, ui::text_faint());
            text::draw_centered(c, Font::Strong, x, ct.y + 242, &text::fit(Font::Strong, value, fw - 10), ui::text_dim());
            if k > 0 {
                c.fill(Rect::new(ct.x + 16 + k as i32 * fw, ct.y + 222, 1, 36), ui::line());
            }
        }
        c.fill(Rect::new(ct.x + 16, ct.y + 276, ct.w - 32, 1), ui::line());
        // Below the facts the page scrolls: pictures, what is new, the
        // description.
        let lower = Self::page_lower(area);
        let saved = c.clip();
        c.set_clip(saved.intersect(&lower));
        let top = lower.y - self.page_scroll;
        let mut y = top + 16;
        let (shots, news) = media(it);
        self.shot_rects.clear();
        if !shots.is_empty() {
            let mut x = ct.x + 16;
            for src in &shots {
                let img = shot(src);
                let w = img.as_ref().map_or(SHOT_H * 16 / 10, |i| i.w);
                let r = Rect::new(x, y, w, SHOT_H);
                if r.x < lower.right() {
                    match &img {
                        Some(i) => c.with_round_corners(r, [12; 4], |c| c.draw_scaled(i, r, 255)),
                        None => {
                            c.fill_round(r, 12, ui::cell());
                            if SHOTS.lock().get(src).is_some_and(|s| matches!(s, Shot::Loading)) {
                                c.arc(r.x + r.w / 2, r.y + r.h / 2, 12, 3, 250, ui::text_faint());
                            }
                        }
                    }
                    c.stroke_round(r, 12, 1, ui::line());
                    if img.is_some() && r.intersect(&lower) == r {
                        self.shot_rects.push((r, src.clone()));
                    }
                }
                x += w + 12;
            }
            y += SHOT_H + 24;
        }
        if !news.trim().is_empty() {
            ui::kit().caps(c, Font::Caps, ct.x + 16, y, "Novità", 1, ui::text_faint());
            let version = match it {
                Item::Local(p) => p.version.clone(),
                Item::Remote(a) => a.version.clone(),
            };
            if !version.is_empty() {
                let label = format!("Versione {version}");
                let lw = text::width(Font::Small, &label);
                text::draw(c, Font::Small, ct.right() - 16 - lw, y - 2, &label, ui::text_faint());
            }
            y += 30;
            for para in news.lines().map(|l| l.trim_end()).filter(|l| !l.starts_with('#')) {
                // A list in Markdown reads as dots.
                let (dot, para) = match para.trim_start().strip_prefix("- ").or_else(|| para.trim_start().strip_prefix("* ")) {
                    Some(rest) => (true, rest),
                    None => (false, para),
                };
                let indent = if dot { 18 } else { 0 };
                for (k, line) in text::wrap(Font::Body, para, ct.w - 40 - indent).iter().enumerate() {
                    if dot && k == 0 {
                        c.fill_round(Rect::new(ct.x + 20, y + 8, 6, 6), 3, ui::accent());
                    }
                    text::draw(c, Font::Body, ct.x + 16 + indent, y, line, ui::text_dim());
                    y += 22;
                }
                if para.is_empty() {
                    y += 4;
                }
            }
            y += 18;
            c.fill(Rect::new(ct.x + 16, y - 10, ct.w - 32, 1), ui::line());
        }
        ui::kit().caps(c, Font::Caps, ct.x + 16, y, "Descrizione", 1, ui::text_faint());
        let details = match it {
            Item::Local(p) => p.details.replace("\\n", "\n"),
            Item::Remote(a) => a.details.clone(),
        };
        let mut body = String::from(it.about());
        if !details.is_empty() {
            body.push_str("\n\n");
            body.push_str(&details);
        }
        let declared = match it {
            Item::Local(p) => p.permissions.clone(),
            Item::Remote(_) => Vec::new(),
        };
        if !declared.is_empty() {
            let what: Vec<String> = declared.iter().map(|p| crate::sandbox::describe(p)).collect();
            body.push_str(&format!("\n\nPermessi: può chiederti di usare {}. Lo decidi tu la prima volta, e puoi cambiarlo in Impostazioni, alla voce Privacy delle app.", what.join(", ")));
        }
        if let Some(u) = update_for(it.id()) {
            body.push_str(&format!("\n\nÈ disponibile la versione {} (hai la {}).", u.version, u.current));
        }
        if let Item::Remote(a) = it {
            body.push_str(&format!("\n\nSi usa nel Terminale con il comando «{}».", a.command));
            if a.platform == Platform::Windows {
                body.push_str(" È un programma per Windows: justOS lo avvia con winrun, che conosce una parte delle funzioni di Windows.");
            }
        }
        y += 32;
        for para in body.split('\n') {
            for line in text::wrap(Font::Body, para, ct.w - 40) {
                if y > lower.y - 30 && y < lower.bottom() + 30 {
                    text::draw(c, Font::Body, ct.x + 16, y, &line, ui::text_dim());
                }
                y += 22;
            }
            if para.is_empty() {
                y += 4;
            }
        }
        self.page_h = y + 16 - top;
        // A thin bar says how much more there is.
        if self.page_h > lower.h && lower.h > 40 {
            let bh = (lower.h * lower.h / self.page_h).max(24);
            let by = lower.y + 4 + (lower.h - 8 - bh) * self.page_scroll / (self.page_h - lower.h).max(1);
            c.fill_round(Rect::new(lower.right() - 6, by, 3, bh - 8), 2, ui::text_faint());
        }
        c.set_clip(saved);
    }

    /// The part of an app's page that scrolls, below its facts.
    fn page_lower(area: Rect) -> Rect {
        let ct = Self::content(area);
        Rect::new(ct.x, ct.y + 277, ct.w, (ct.h - 277).max(0))
    }

    /// A picture large over the window; a click or Esc closes it.
    fn draw_zoom(&self, c: &mut Canvas, area: Rect, src: &str) {
        c.fill(area, 0xC000_0000);
        let Some(img) = shot(src) else { return };
        let (mw, mh) = (area.w - 80, area.h - 80);
        let (mut w, mut h) = (mw, mw * img.h / img.w.max(1));
        if h > mh {
            h = mh;
            w = mh * img.w / img.h.max(1);
        }
        let r = Rect::new(area.x + (area.w - w) / 2, area.y + (area.h - h) / 2, w, h);
        c.with_round_corners(r, [14; 4], |c| c.draw_scaled(&img, r, 255));
    }
}

/// The ring that fills as a download goes, in place of a button.
fn draw_ring(c: &mut Canvas, r: Rect, done: u64, total: Option<u64>) {
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    let frac = match total {
        Some(t) if t > 0 => (done * 1000 / t) as u32,
        _ => ((crate::time::uptime_ms() / 3) % 1000) as u32,
    };
    c.arc(cx, cy, 14, 3, 1000, ui::cell());
    c.arc(cx, cy, 14, 3, frac.max(30), ui::text());
    c.fill_round(Rect::new(cx - 4, cy - 4, 8, 8), 2, ui::text());
}

/// Where a Spinner is in its turn now.
fn spin() -> u32 {
    ((crate::time::uptime_ms() * 1000 / 800) % 1000) as u32
}

/// A tile in a colour with initials (an app with no picture yet).
fn draw_tile(c: &mut Canvas, r: Rect, name: &str, color: u32) {
    let rad = r.w * 30 / 128;
    c.fill_round_grad(r, rad, color, crate::gui::gfx::mix(color, 0xFF10_0C10, 110));
    let mut initials: String = name.chars().filter(|ch| ch.is_alphanumeric()).take(2).collect();
    if let Some(f) = initials.chars().next() {
        initials = f.to_uppercase().chain(initials.chars().skip(1)).collect();
    }
    let font = if r.w >= 96 {
        Font::Title
    } else if r.w >= 56 {
        Font::Display
    } else {
        Font::Strong
    };
    let (lh, _) = text::metrics(font);
    text::draw_centered(c, font, r.x + r.w / 2, r.y + (r.h - lh) / 2 - r.h / 16, &initials, 0xFFFF_FFFF);
}

/// Where an app comes from, shown as a dot on its icon.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Windows,
    Linux,
    Android,
}

impl Origin {
    /// Its colour and the symbol inside the dot.
    fn look(self) -> (u32, &'static str) {
        match self {
            Origin::Windows => (0xFF00_78D4, "app-window"),
            Origin::Linux => (0xFFE8_A317, "terminal"),
            Origin::Android => (0xFF3D_DC84, "smartphone"),
        }
    }
}

/// The dot in the top-right corner of an icon in `r`: the colour of where
/// the app comes from, its symbol inside, a ring of the window round it.
fn origin_dot(c: &mut Canvas, r: Rect, o: Origin) {
    let (color, sym) = o.look();
    let d = (r.w * 30 / 100).clamp(14, 34);
    let (cx, cy) = (r.right() - d / 2 + d / 8, r.y + d / 2 - d / 8);
    c.fill_circle(cx, cy, d / 2 + 2, justkit::color::DOT_RING);
    c.fill_circle(cx, cy, d / 2, color);
    if d >= 20 {
        ui::kit().icon_mid(c, sym, d * 6 / 10, cx, cy, 0xFFFF_FFFF);
    }
}

/// An item's platform chip; Android apps say so.
fn item_chip(c: &mut Canvas, x: i32, y: i32, it: &Item) {
    if it.origin() == Some(Origin::Android) {
        ui::kit().tag(c, x, y, "Android", ui::symbol("smartphone"), "neutral");
    } else {
        platform_chip(c, x, y, it.platform());
    }
}

/// The platform, as just UI's Tag with its symbol: justOS's own apps
/// white ("info"), the others grey.
fn platform_chip(c: &mut Canvas, x: i32, y: i32, p: Platform) {
    let (icon, tone) = match p {
        Platform::Justos => ("sparkles", "info"),
        Platform::Windows => ("app-window", "neutral"),
        Platform::Linux => ("terminal", "neutral"),
        Platform::Android => ("smartphone", "neutral"),
        Platform::Script => ("code", "info"),
    };
    ui::kit().tag(c, x, y, p.name(), ui::symbol(icon), tone);
}

impl App for Store {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new(
                "Negozio",
                alloc::vec![
                    m::item("Cerca", "search", m::ctrl(K::Char('f'))),
                    m::item("Controlla gli aggiornamenti", "refresh-cw", m::ctrl(K::Char('r'))),
                    m::line(),
                    m::item("Indietro", "chevron-left", m::key(K::Backspace))
                ]
            ),
            m::Menu::new(
                "Categorie",
                alloc::vec![
                    m::item("Scopri", "compass", m::ctrl(K::Char('1'))),
                    m::item("Ufficio", "file-text", m::ctrl(K::Char('2'))),
                    m::item("Multimedia", "music", m::ctrl(K::Char('3'))),
                    m::item("Giochi", "gamepad-2", m::ctrl(K::Char('4'))),
                    m::item("Creatività", "palette", m::ctrl(K::Char('5'))),
                    m::item("Sviluppatori", "code", m::ctrl(K::Char('6'))),
                    m::item("Strumenti", "wrench", m::ctrl(K::Char('7'))),
                    m::item("Internet", "globe", m::ctrl(K::Char('8'))),
                    m::item("Windows", "app-window", m::ctrl(K::Char('9'))),
                    m::item("Installate", "download", m::ctrl(K::Char('0'))),
                    m::item("Aggiornamenti", "refresh-cw", m::ctrl(K::Char('u')))
                ]
            ),
            m::Menu::new(
                "Provenienza",
                alloc::vec![
                    m::command("Tutte", if self.origin == 0 { "check" } else { "layout-grid" }),
                    m::line(),
                    m::command("Windows", if self.origin == 1 { "check" } else { "app-window" }),
                    m::command("Linux", if self.origin == 2 { "check" } else { "terminal" }),
                    m::command("Android", if self.origin == 3 { "check" } else { "smartphone" }),
                    m::command("justOS e justScript", if self.origin == 4 { "check" } else { "sparkles" })
                ]
            )
        ]
    }

    fn command(&mut self, menu: usize, item: usize) -> Action {
        match (menu, item) {
            (2, 0) => self.set_origin(0),
            (2, i @ 2..=5) => self.set_origin(i - 1),
            _ => Action::None,
        }
    }

    fn title(&self) -> String {
        String::from("Negozio")
    }

    fn icon(&self) -> &str {
        "store"
    }

    fn kind(&self) -> &'static str {
        "store"
    }

    fn size(&self) -> (i32, i32) {
        (960, 620)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        self.last = area;
        ui::search_field(c, Self::search_rect(area), &self.search, "Cerca app", self.searching && focused);
        let k = ui::kit();
        k.caps(c, Font::Caps, area.x + 22, area.y + 70, "Categorie", 2, ui::text_faint());
        // The categories: a ButtonGroup, the one shown a pill.
        let chosen = (self.search.is_empty() && matches!(self.view, View::List)).then_some(self.section);
        for (i, (name, icon, tint)) in SECTIONS.iter().enumerate() {
            let r = Self::place(area, i);
            let radii = justkit::group_corners(i, SECTIONS.len(), chosen, 20, 6, false);
            let n = if i == UPDATES { appupdate::pending_count() } else { 0 };
            ui::nav_row(c, r, radii, icon, *tint, name, chosen == Some(i), self.hover == Some(r), if n > 0 { 36 } else { 0 });
            if n > 0 {
                // How many updates wait: a small white pill at the end.
                let label = format!("{n}");
                let w = text::width(Font::Small, &label) + 14;
                let badge = Rect::new(r.right() - w - 10, r.y + (r.h - 20) / 2, w, 20);
                let on = chosen == Some(i);
                c.fill_round(badge, 10, if on { ui::ink() } else { ui::accent() });
                k.text_center(c, Font::Small, badge.x + w / 2, badge.y + 10, &label, if on { ui::accent() } else { ui::ink() });
            }
        }
        let ct = Self::content(area);
        // Another page: it fades in.
        let key = self.shown_key();
        if key != self.page_key {
            self.page_key = key;
            self.page_at = crate::gui::anim_ms();
            self.page_scroll = 0;
            self.zoom = None;
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&ct));
        let veil = ui::page_veil(c, ct, self.page_at);
        self.draw_content(c, area, focused);
        ui::page_unveil(c, ct, veil, self.page_at);
        c.set_clip(saved);
        if let Some(src) = self.zoom.clone() {
            self.draw_zoom(c, area, &src);
        }
    }

    fn press(&mut self, x: i32, y: i32, _double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        if self.zoom.take().is_some() {
            return Action::Redraw;
        }
        if Self::search_rect(area).contains(ax, ay) {
            self.searching = true;
            self.view = View::List;
            return Action::Redraw;
        }
        self.searching = false;
        for i in 0..SECTIONS.len() {
            if Self::place(area, i).contains(ax, ay) {
                return self.go(i);
            }
        }
        match self.view.clone() {
            View::Page(it) => {
                if Self::back_btn(area).contains(ax, ay) {
                    self.view = View::List;
                    return Action::Redraw;
                }
                let [get, remove] = Self::page_btns(area);
                if get.contains(ax, ay) {
                    return self.act(&it);
                }
                if remove.contains(ax, ay) && it.installed().is_some() {
                    return self.remove(&it);
                }
                if let Some((_, src)) = self.shot_rects.iter().find(|(r, _)| r.contains(ax, ay)) {
                    self.zoom = Some(src.clone());
                    return Action::Redraw;
                }
                return Action::None;
            }
            View::GitHub => {
                if Self::back_btn(area).contains(ax, ay) {
                    let st = REMOTE.lock().clone();
                    match st {
                        Remote::Release(..) if !self.search.is_empty() => self.start_github_search(),
                        _ => self.view = View::List,
                    }
                    return Action::Redraw;
                }
                let st = REMOTE.lock().clone();
                match st {
                    Remote::Repos(_, repos) => {
                        for (r, repo) in Self::repo_rows(area, repos.len(), self.scroll).into_iter().zip(repos) {
                            if r.contains(ax, ay) {
                                self.open_repo(repo);
                                return Action::Redraw;
                            }
                        }
                    }
                    Remote::Release(repo, _, assets) => {
                        for (r, a) in Self::repo_rows(area, assets.len(), 0).into_iter().map(|r| r.offset(0, 64)).zip(assets.iter()) {
                            if Self::get_btn(r).contains(ax, ay) {
                                let it = Item::Remote(self.asset_app(&repo, a));
                                return self.act(&it);
                            }
                        }
                    }
                    _ => {}
                }
                return Action::Redraw;
            }
            View::List => {}
        }
        if self.section == UPDATES && self.search.is_empty() {
            return self.press_updates(area, ax, ay);
        }
        if self.on_link_page() {
            return self.press_link(area, ax, ay, _double);
        }
        if let Some(f) = Self::origin_rect(area) {
            if let Some(o) = ui::segments(f, ORIGINS.len()).iter().position(|s| s.contains(ax, ay)) {
                return self.set_origin(o);
            }
        }
        if self.show_banner() {
            let b = self.banner_at(area);
            if let Some(fi) = self.featured() {
                let it = self.items[fi].clone();
                if Rect::new(b.x + 28, b.bottom() - 52, 104, 36).contains(ax, ay) {
                    return self.act(&it);
                }
                if b.contains(ax, ay) {
                    self.view = View::Page(it);
                    return Action::Redraw;
                }
            }
        }
        for (k, &i) in self.shown().iter().enumerate() {
            let r = self.card(area, k);
            let it = self.items[i].clone();
            if Self::get_btn(r).contains(ax, ay) {
                return self.act(&it);
            }
            if r.contains(ax, ay) {
                self.view = View::Page(it);
                return Action::Redraw;
            }
        }
        if !self.search.is_empty() && self.github_row(area).contains(ax, ay) {
            self.start_github_search();
        }
        Action::Redraw
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let mut targets: Vec<Rect> = (0..SECTIONS.len()).map(|i| Self::place(area, i)).collect();
        match &self.view {
            View::Page(_) => {
                targets.push(Self::back_btn(area));
                targets.extend(Self::page_btns(area));
                targets.extend(self.shot_rects.iter().map(|(r, _)| *r));
            }
            View::GitHub => {
                targets.push(Self::back_btn(area));
                if let Remote::Repos(_, r) = &*REMOTE.lock() {
                    targets.extend(Self::repo_rows(area, r.len(), self.scroll));
                }
            }
            View::List if self.on_link_page() => targets.extend(self.link_targets(area)),
            View::List if self.section == UPDATES && self.search.is_empty() => {
                targets.push(Self::check_btn(area));
                targets.push(Self::all_btn(area));
                targets.push(Self::auto_row(area));
                for r in self.update_rows(area, appupdate::list().len()) {
                    targets.push(Self::get_btn(r));
                }
            }
            View::List => {
                if let Some(f) = Self::origin_rect(area) {
                    targets.extend(ui::segments(f, ORIGINS.len()));
                }
                if self.show_banner() {
                    let b = self.banner_at(area);
                    targets.push(Rect::new(b.x + 28, b.bottom() - 52, 104, 36));
                    targets.push(b);
                }
                for k in 0..self.shown().len() {
                    let r = self.card(area, k);
                    targets.push(Self::get_btn(r));
                    targets.push(r);
                }
                if !self.search.is_empty() {
                    targets.push(self.github_row(area));
                }
            }
        }
        let h = at.and_then(|(x, y)| targets.into_iter().find(|r| r.contains(area.x + x, area.y + y)));
        let changed = h != self.hover;
        self.hover = h;
        changed
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        if self.on_link_page() {
            if let Some(a) = self.key_link(&ev) {
                return a;
            }
        }
        if ev.ctrl {
            return match ev.key {
                // Ctrl+1…9 and 0: the categories down the sidebar.
                Key::Char(c @ '1'..='9') => self.go(c as usize - '1' as usize),
                Key::Char('0') => self.go(INSTALLED),
                Key::Char('g' | 'G') => self.go(GITHUB),
                Key::Char('u' | 'U') => self.go(UPDATES),
                Key::Char('f' | 'F' | 'k' | 'K') => {
                    self.searching = true;
                    self.view = View::List;
                    Action::Redraw
                }
                // Ctrl+R: look for new versions now.
                Key::Char('r' | 'R') => {
                    if !crate::net::online() {
                        return Action::Notify(String::from("Aggiornamenti"), String::from("Serve una connessione a internet."), "store");
                    }
                    if !appupdate::checking() {
                        appupdate::check_in_background();
                    }
                    self.go(UPDATES)
                }
                Key::Up => self.go((self.section + SECTIONS.len() - 1) % SECTIONS.len()),
                Key::Down => self.go((self.section + 1) % SECTIONS.len()),
                _ => Action::None,
            };
        }
        // The picture made big goes first, whatever the key.
        if self.zoom.is_some() && matches!(ev.key, Key::Escape | Key::Enter | Key::Backspace) {
            self.zoom = None;
            return Action::Redraw;
        }
        if ev.key == Key::Escape {
            if self.searching && !self.search.is_empty() {
                self.search.clear();
                self.sel = None;
            } else if !matches!(self.view, View::List) {
                self.view = View::List;
            } else {
                self.searching = false;
                self.sel = None;
            }
            return Action::Redraw;
        }
        // An app's page: Invio gets or opens it, Canc removes it.
        if let View::Page(it) = self.view.clone() {
            return match ev.key {
                Key::Enter => self.act(&it),
                Key::Delete if it.installed().is_some() => self.remove(&it),
                Key::Backspace | Key::Left => {
                    self.view = View::List;
                    Action::Redraw
                }
                _ => Action::None,
            };
        }
        if matches!(self.view, View::GitHub) {
            if ev.key == Key::Backspace {
                self.view = View::List;
                return Action::Redraw;
            }
            return Action::None;
        }
        let cols = Self::cols(self.last) as i32;
        let list = self.section != UPDATES || !self.search.is_empty();
        if !list && ev.key == Key::Enter && !self.searching {
            let left = appupdate::list()
                .iter()
                .filter(|u| u.state != appupdate::State::Installed && !matches!(u.state, appupdate::State::Downloading { .. }))
                .count();
            return if left > 0 { self.update("all") } else { Action::None };
        }
        match ev.key {
            Key::Down if list => {
                self.step(if self.sel.is_none() { 0 } else { cols });
                return Action::Redraw;
            }
            Key::Up if list => {
                self.step(-cols);
                return Action::Redraw;
            }
            Key::Right if list && !self.searching => {
                self.step(1);
                return Action::Redraw;
            }
            Key::Left if list && !self.searching => {
                self.step(-1);
                return Action::Redraw;
            }
            Key::Home if list && !self.searching => {
                self.sel = None;
                self.step(0);
                self.scroll = 0;
                return Action::Redraw;
            }
            Key::End if list && !self.searching => {
                self.sel = None;
                self.step(i32::MAX / 2);
                return Action::Redraw;
            }
            Key::Enter => {
                let shown = self.shown();
                if let Some(&i) = self.sel.and_then(|k| shown.get(k)) {
                    self.view = View::Page(self.items[i].clone());
                    return Action::Redraw;
                }
                if !self.search.trim().is_empty() && shown.is_empty() {
                    self.start_github_search();
                    return Action::Redraw;
                }
                if !self.search.is_empty() && !shown.is_empty() {
                    self.sel = Some(0);
                    self.view = View::Page(self.items[shown[0]].clone());
                    return Action::Redraw;
                }
                return Action::None;
            }
            // Spazio gets the chosen app without opening its page.
            Key::Char(' ') if !self.searching => {
                let shown = self.shown();
                if let Some(&i) = self.sel.and_then(|k| shown.get(k)) {
                    let it = self.items[i].clone();
                    return self.act(&it);
                }
                return Action::None;
            }
            _ => {}
        }
        // Typing anywhere searches.
        if !self.searching && matches!(ev.key, Key::Char(c) if c.is_alphanumeric()) {
            self.searching = true;
        }
        if self.searching && ui::edit_text(&mut self.search, &ev, 40) {
            self.scroll = 0;
            self.sel = None;
            self.view = View::List;
            return Action::Redraw;
        }
        Action::None
    }

    fn scroll(&mut self, lines: i32) -> bool {
        if matches!(self.view, View::Page(_)) {
            let old = self.page_scroll;
            let room = (Self::page_lower(self.last).h - self.page_h).min(0);
            self.page_scroll = (self.page_scroll + lines * 40).clamp(0, -room);
            return self.page_scroll != old;
        }
        let old = self.scroll;
        let n = match &self.view {
            View::GitHub => match &*REMOTE.lock() {
                Remote::Repos(_, r) => r.len() as i32 * 70,
                _ => 0,
            },
            _ if self.section == UPDATES && self.search.is_empty() => appupdate::list().len() as i32 * (CARD_H + 10) + 160,
            _ => (self.shown().len() as i32 + 1) / 2 * (CARD_H + 12) + 300,
        };
        self.scroll = (self.scroll + lines * 40).clamp(0, (n - 300).max(0));
        old != self.scroll
    }

    fn animating(&self) -> bool {
        self.watching.iter().any(|id| store::job(id).is_some())
            || matches!(self.view, View::GitHub) && matches!(*REMOTE.lock(), Remote::Busy)
            || self.on_link_page() && matches!(*LINK.lock(), Link::Busy(_))
            || appupdate::checking()
            || appupdate::list().iter().any(|u| matches!(u.state, appupdate::State::Downloading { .. }))
    }

    fn frame(&mut self) -> bool {
        // Finished installations: tell, and forget them.
        let mut done = Vec::new();
        for id in &self.watching {
            if let Some(Some(r)) = store::job(id).map(|j| j.result) {
                done.push((id.clone(), r));
            }
        }
        for (id, r) in done {
            let removing = store::job(&id).is_some_and(|j| j.removing);
            store::clear_job(&id);
            self.watching.retain(|w| *w != id);
            let installed = store::installed(&id);
            let name = installed
                .as_ref()
                .map(|p| p.name.clone())
                .or_else(|| self.items.iter().find(|i| i.id() == id).map(|i| i.name().to_string()))
                .unwrap_or_else(|| id.clone());
            let how = if installed.as_ref().is_some_and(|p| p.gui) { "La trovi tra le applicazioni." } else { "Si usa nel Terminale." };
            match (r, removing) {
                (Ok(()), false) => crate::gui::notify(&format!("{name} installata"), how, "store"),
                (Ok(()), true) => crate::gui::notify(&format!("{name} rimossa"), "Puoi installarla di nuovo quando vuoi.", "store"),
                (Err(e), false) => crate::gui::notify(&name, &format!("Installazione non riuscita: {e}"), "store"),
                (Err(e), true) => crate::gui::notify(&name, &format!("Non si è potuta rimuovere: {e}"), "store"),
            }
        }
        true
    }

    fn tick(&mut self) -> bool {
        if core::mem::take(&mut *CATALOG_READY.lock()) {
            self.items = load_items();
            self.note.clear();
            return true;
        }
        // Updates change from the service's thread; a page fades in.
        ui::page_moving(self.page_at) || (matches!(self.view, View::Page(_)) && shots_loading()) || matches!(self.view, View::GitHub) || self.section == UPDATES || self.on_link_page() || appupdate::pending_count() > 0
    }
}
