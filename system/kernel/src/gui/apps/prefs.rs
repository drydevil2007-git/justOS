//! Impostazioni: the settings, in sections, as other systems have them,
//! drawn in just UI. At the left a search field and the sections, a
//! ButtonGroup with a Lucide symbol each (the chosen one a pill); at the
//! right the section chosen, as groups of list rows joined by their corners:
//! a label (with a line that explains it) on the left, its control on the
//! right. Privacy says what each app may use
//! outside its sandbox ([`crate::sandbox`]): a row per permission, which
//! opens the apps that asked for it ("Fotocamera: le app che la usano"),
//! then a card per app with a switch for each of its permissions. Wi-Fi
//! lists the networks around ([`crate::net::wifi`]): a click joins one,
//! asking for its password in a field under it when it has one and justOS
//! does not know it yet; the known networks can be forgotten.
//!
//! A section is a list of cards, each a list of [`Row`]s
//! ([`Prefs::cards`]); [`Prefs::page`] lays them out, and drawing, clicks,
//! the pointer and the search all work from that layout. A new setting is a
//! row there, plus what its [`Ctl`] draws ([`Prefs::draw_ctl`]), where its
//! parts are ([`Prefs::parts`]) and what a click does ([`Prefs::act`]).

use crate::dev::input::{Key, KeyEvent};
use crate::dev::keymap::Layout;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::res;
use crate::gui::settings;
use crate::gui::text::{self, Font};
use crate::gui::ui;
use crate::gui::wm::{Action, App, GAP};
use crate::sandbox::Answer;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};
use justdk::DisplayMode;

/// Resolutions offered when the display has them, in this order.
const COMMON_MODES: &[(u32, u32)] = &[
    (1024, 768),
    (1280, 720),
    (1280, 800),
    (1366, 768),
    (1440, 900),
    (1600, 900),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (2560, 1600),
    (3840, 2160),
    (5120, 2880),
];

/// The sidebar's width.
const SIDEBAR: i32 = 240;
/// Where the list of sections starts (under the search field), the height
/// of a section's row and the step from one to the next.
const SIDE_TOP: i32 = 66;
const SIDE_ROW: i32 = 36;
const SIDE_STEP: i32 = 39;
/// The margin round the content, and its widest column.
const MARGIN: i32 = 28;
const COLUMN: i32 = 720;
/// The margin inside a row, left and right (just UI's).
const INSET: i32 = justkit::kit::size::ROW_PAD_X;
/// A group of rows: its outer corners, the corners where two rows meet and
/// the gap between them (just UI's List).
const CARD_RAD: i32 = justkit::kit::size::CARD_RADIUS;
const ROW_RAD: i32 = justkit::kit::size::SEGMENT_RADIUS;
const ROW_GAP: i32 = 4;
const CARD_GAP: i32 = 22;
/// The lowest row.
const ROW_MIN: i32 = 57;
/// The label of a row (just UI's row title), the height of its buttons and
/// the size of the chevron of a row that opens something.
const LABEL: Font = Font::Strong16;
const BUTTON_H: i32 = 36;
const CHEVRON: i32 = 18;
/// The header above a card of search results (the section's symbol and name).
const HEAD_H: i32 = 30;
/// How long a row stays lit after a search led to it.
const FLASH_MS: u64 = 1400;

/// The choices for locking after a while without input (minutes; 0: never).
const LOCK_AFTER: [(u32, &str); 4] = [(0, "Mai"), (2, "2 min"), (5, "5 min"), (15, "15 min")];

/// The sizes of the interface (pixels per unit; 0: by the screen).
/// The interface sizes this screen allows (see `gui::scale_choices`).
fn sizes() -> Vec<u32> {
    let (w, h) = crate::dev::display::monitor_size().unwrap_or((0, 0));
    crate::gui::scale_choices(w, h)
}

fn size_label(choice: u32) -> &'static str {
    match choice {
        0 => "Auto",
        1 => "100%",
        2 => "200%",
        125 => "125%",
        150 => "150%",
        _ => "175%",
    }
}

/// The choices of "Fluidità", as `pace::CHOICES` (0: automatic).
const FLUIDITY: [&str; 5] = ["Automatica", "60 Hz", "120 Hz", "144 Hz", "240 Hz"];

/// A section another part of the system asked to show (0: none; 1 + the
/// section's place in [`SECTIONS`]): the next window opened, or the one
/// open at its next tick, shows it.
static REQUESTED: AtomicU8 = AtomicU8::new(0);

fn request(s: Section) {
    let n = SECTIONS.iter().position(|x| *x == s).unwrap_or(0) + 1;
    REQUESTED.store(n as u8, Ordering::Relaxed);
    crate::dev::input::wake_gui_soon();
}

/// The settings open at Aspetto (the dock's menu).
pub fn request_look() {
    request(Section::Look);
}

/// The settings open at Schermo (the desktop's menu).
pub fn request_screen() {
    request(Section::Screen);
}

/// The settings open at Wi-Fi (the control centre's network tile).
pub fn request_wifi() {
    request(Section::Wifi);
}

/// The settings open at Bluetooth (the control centre's tile).
pub fn request_bluetooth() {
    request(Section::Bluetooth);
}

/// What a Bluetooth action started from here (a thread of its own: scans
/// and pairings take seconds) is doing, and how the last one ended.
static BT_WORKING: crate::sync::IrqLock<Option<&'static str>> = crate::sync::IrqLock::new(None);
static BT_RESULT: crate::sync::IrqLock<Option<String>> = crate::sync::IrqLock::new(None);

/// Runs a Bluetooth action in the background, `doing` saying what it is.
fn bt_start(doing: &'static str, f: impl FnOnce() -> Result<String, String> + Send + 'static) {
    {
        let mut w = BT_WORKING.lock();
        if w.is_some() {
            return;
        }
        *w = Some(doing);
    }
    *BT_RESULT.lock() = None;
    let started = crate::task::spawn("settings-bt", move || {
        let r = f();
        *BT_RESULT.lock() = Some(match r {
            Ok(s) => s,
            Err(e) => format!("Non riuscito: {e}"),
        });
        *BT_WORKING.lock() = None;
        crate::dev::input::wake_gui_soon();
    });
    if started.is_none() {
        *BT_WORKING.lock() = None;
    }
}

/// What the Bluetooth and Sound sections show, to see when it changed
/// (headphones that connect become a sound output).
fn bt_snapshot() -> String {
    let mut s = format!("{:?}", crate::dev::audio::current());
    for o in crate::dev::audio::list() {
        s += &format!("{}{}", o.index, o.name);
    }
    s += &format!("{:?}{:?}{:?}", crate::bt::adapter(), *BT_WORKING.lock(), BT_RESULT.lock().as_deref());
    for d in crate::bt::devices() {
        s += &format!("{}{}{}{}", d.addr, d.name, d.paired, d.connected);
    }
    s
}

/// Its kind with a capital letter.
fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn take_requested() -> Option<Section> {
    match REQUESTED.swap(0, Ordering::Relaxed) {
        0 => None,
        n => SECTIONS.get(n as usize - 1).copied(),
    }
}

/// The keyboard layouts.
const LAYOUTS: [(Layout, &str); 4] =
    [(Layout::It, "Italiano"), (Layout::Us, "English (US)"), (Layout::De, "Deutsch"), (Layout::Fa, "Persian")];

// The labels of the rows a note can appear under.
const L_NAME: &str = "Il tuo nome";
const L_DEVICE: &str = "Nome del dispositivo";
const L_SETUP: &str = "Configurazione iniziale";
const L_MODES: &str = "Risoluzione";
const L_ZONE: &str = "Fuso orario";
const L_IP: &str = "Indirizzo automatico";
const L_IP_ADDR: &str = "Indirizzo IP";
const L_IP_GW: &str = "Router";
const L_IP_DNS: &str = "DNS";

/// The fields of the address by hand: the one saved, else the one the
/// router gave (a start to change), else empty.
fn ip_fields_now() -> [String; 3] {
    let s = settings::get();
    if !s.ip_manual.is_empty() {
        return [s.ip_manual, s.ip_gateway, s.ip_dns];
    }
    match crate::net::interfaces().into_iter().find_map(|(_, c)| c) {
        Some(c) => [format!("{}/{}", c.ip, crate::net::prefix_len(c.mask)), format!("{}", c.gateway), format!("{}", c.dns)],
        None => [String::new(), String::new(), String::new()],
    }
}
const L_MONITORS: &str = "Monitor";
const L_SWAP: &str = "Disposizione";
const L_MIRROR: &str = "Duplica";

/// The height of a monitor's picture.
const MON_H: i32 = 96;
const L_SCALE: &str = "Dimensione interfaccia";
const L_LAYOUT: &str = "Disposizione dei tasti";
const L_LANG: &str = "Lingua";
const L_PASSWORD: &str = "Password";

/// The sections, in the order of the sidebar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    General,
    Wifi,
    Look,
    Screen,
    Sound,
    Bluetooth,
    Keyboard,
    Time,
    Lock,
    Privacy,
    Access,
    Apps,
    Updates,
}

const SECTIONS: [Section; 13] = [
    Section::General,
    Section::Wifi,
    Section::Look,
    Section::Screen,
    Section::Sound,
    Section::Bluetooth,
    Section::Keyboard,
    Section::Time,
    Section::Lock,
    Section::Privacy,
    Section::Access,
    Section::Apps,
    Section::Updates,
];

impl Section {
    fn name(self) -> &'static str {
        match self {
            Section::General => "Generale",
            Section::Wifi => "Rete e Wi-Fi",
            Section::Look => "Aspetto",
            Section::Screen => "Schermo",
            Section::Sound => "Suono",
            Section::Bluetooth => "Bluetooth",
            Section::Keyboard => "Tastiera",
            Section::Time => "Data e ora",
            Section::Lock => "Blocco e password",
            Section::Privacy => "Privacy",
            Section::Access => "Accessibilità",
            Section::Apps => "App predefinite",
            Section::Updates => "Aggiornamenti",
        }
    }

    /// Its symbol, a name of lucide.dev.
    fn icon(self) -> &'static str {
        match self {
            Section::General => "settings",
            Section::Wifi => "wifi",
            Section::Look => "palette",
            Section::Screen => "monitor",
            Section::Sound => "volume-2",
            Section::Bluetooth => "bluetooth",
            Section::Keyboard => "keyboard",
            Section::Time => "clock",
            Section::Lock => "lock",
            Section::Privacy => "hand",
            Section::Access => "accessibility",
            Section::Apps => "app-window",
            Section::Updates => "refresh-cw",
        }
    }

    /// The colour of its badge in the sidebar.
    fn tint(self) -> u32 {
        use ui::tint::*;
        match self {
            Section::General => GREY,
            Section::Wifi => BLUE,
            Section::Look => PINK,
            Section::Screen => INDIGO,
            Section::Sound => RED,
            Section::Bluetooth => BLUE,
            Section::Keyboard => GREY,
            Section::Time => ORANGE,
            Section::Lock => YELLOW,
            Section::Privacy => TEAL,
            Section::Access => INDIGO,
            Section::Apps => PURPLE,
            Section::Updates => GREEN,
        }
    }

    /// A few words under the title, if any.
    fn intro(self) -> &'static str {
        match self {
            Section::Bluetooth => "Tastiere e mouse senza filo. Cerca il dispositivo dopo averlo messo in associazione (di solito tenendo premuto un tasto).",
            Section::Privacy => "Le app non hanno nessun permesso finché non lo consenti tu: la prima volta che ne serve uno, te lo chiedono. Qui cambi idea.",
            Section::Time => "L'ora resta giusta da sola quando c'è la rete, anche al cambio dell'ora legale.",
            Section::Access => "Per vedere meglio lo schermo e usare justOS senza tastiera fisica.",
            Section::Updates => "Un aggiornamento si scrive nell'altra copia di justOS: quella in uso resta com'è finché non riavvii, e se la nuova non parte si torna indietro da soli.",
            Section::Apps => "L'app che apre ogni tipo di file con un doppio clic. Per una volta sola: in File, tasto destro › Apri con.",
            Section::Wifi => "Le password delle reti a cui ti colleghi restano su questo computer, dove le app non arrivano. Senza connessione, justOS si collega da solo alla rete conosciuta più forte.",
            _ => "",
        }
    }
}

/// The control of a row: what it shows and what it changes.
#[derive(Clone, PartialEq)]
enum Ctl {
    /// A value to read, at the right.
    Info(String),
    /// Nothing: the row is a line of text.
    Text,
    /// The name field and "Salva".
    Name,
    /// The computer's name, its field and "Salva".
    Device,
    /// The first-start setup again, at the next start.
    Setup,
    /// The wallpapers, a grid of previews.
    Wallpapers,
    /// The resolutions the display offers.
    Modes,
    /// Several monitors: a picture of each, left to right as they stand; a
    /// click makes one the primary.
    Monitors,
    /// The monitors left and right swapped.
    Swap,
    /// Every monitor showing the same ("Duplica").
    Mirror,
    /// The size of the interface.
    Scale,
    /// The volume: cells that fill up.
    Volume,
    /// A short tone.
    Test,
    /// The sound when the desktop appears.
    Chime,
    /// A sound output (number, in use): "Usa" plays on it.
    Output(usize, bool),
    /// The dock small at rest, and its icons growing under the pointer.
    /// The most frames a second.
    Fluidity,
    /// The keyboard layout.
    Layout,
    /// The language of the interface.
    Language,
    /// The password field and its button.
    Password,
    /// When the screen locks by itself.
    LockAfter,
    /// The theme: dark or light.
    Theme,
    /// The accent: a dot for each colour.
    Accent,
    /// The dynamic bar: always there, or aside under a window.
    Bar,
    /// The address from DHCP (on) or by hand.
    IpAuto,
    /// Field `i` of the address by hand and "Salva".
    IpField(usize),
    /// The time from the network, on or off.
    AutoTime,
    /// The time zones, a grid of buttons.
    Zones,
    /// The CMOS clock in UTC (off: local time, as Windows keeps it).
    RtcUtc,
    /// What app `i` was allowed, asked again.
    Forget(usize),
    /// Permission `j` of app `i`, on or off.
    Perm(usize, usize),
    /// A permission: the apps that asked for it, on a page of their own.
    PermView(String),
    /// Back from that page to all of Privacy.
    Back,
    /// A search result: the section it is in, and the row's label.
    Go(Section, String),
    /// Bluetooth on or off.
    BtPower,
    /// Look for devices.
    BtScan,
    /// A device (its address, paired, connected): "Associa", or
    /// "Collega"/"Scollega" and "Dimentica".
    BtDevice(String, bool, bool),
    /// The Wi-Fi connection: what it is doing, and "Cerca" or "Disconnetti".
    WifiState,
    /// High contrast, on or off.
    Contrast,
    /// The magnifier: off, 2×, 3×, 4×.
    Lens,
    /// Open the on-screen keyboard.
    Osk,
    /// The app for kind of file `i` ([`super::defaults::KINDS`]).
    OpenKind(usize),
    /// justOS's update: "Cerca aggiornamenti", "Installa", "Riavvia ora".
    SysUpdate,
    /// The apps' updates: "Apri il Negozio".
    AppUpdates,
    /// Network `i` heard: its signal and "Connetti".
    Net(usize),
    /// The user name for an Enterprise (802.1X) network being joined.
    NetUser,
    /// The password of the network being joined, and "Connetti".
    NetPassword,
    /// Known network `i`: "Dimentica".
    Known(usize),
}

/// The buttons of a device's row.
fn bt_buttons(paired: bool, connected: bool) -> &'static [&'static str] {
    match (paired, connected) {
        (false, _) => &["Associa"],
        (true, false) => &["Collega", "Dimentica"],
        (true, true) => &["Scollega", "Dimentica"],
    }
}

fn bt_button_rects(r: Rect, labels: &[&str]) -> Vec<Rect> {
    let mut x = r.x;
    labels
        .iter()
        .map(|l| {
            let b = Rect::new(x, r.y, button_w(l), r.h);
            x += b.w + 8;
            b
        })
        .collect()
}

/// The accents to choose from (`0xRRGGBB`; 0: just UI's white).
const ACCENTS: [(u32, &str); 8] = [
    (0, "Neutro"),
    (0x8652FF, "Viola"),
    (0x0A84FF, "Blu"),
    (0x30B0C7, "Turchese"),
    (0x30D158, "Verde"),
    (0xFFB020, "Giallo"),
    (0xFF6A14, "Arancione"),
    (0xFF375F, "Rosa"),
];
/// An accent's dot, and the room between two.
const DOT: i32 = 22;
const DOT_GAP: i32 = 12;

impl Ctl {
    /// Laid out under its label, the whole width of the card.
    fn block(&self) -> bool {
        matches!(self, Ctl::Wallpapers | Ctl::Modes | Ctl::Monitors | Ctl::Zones)
    }
}

/// A row of a card: a label, a line under it (may be empty) and a control.
#[derive(Clone)]
struct Row {
    label: String,
    desc: String,
    ctl: Ctl,
}

fn row(label: &str, desc: &str, ctl: Ctl) -> Row {
    Row { label: String::from(label), desc: String::from(desc), ctl }
}

/// A card of rows; search results have their section above them.
struct Card {
    head: Option<Section>,
    rows: Vec<Row>,
}

fn card(rows: Vec<Row>) -> Card {
    Card { head: None, rows }
}

/// A row where it is drawn.
struct Placed {
    r: Rect,
    ctl_r: Rect,
    /// The top-left corner of the label, and how wide it and its line may be.
    text_x: i32,
    text_y: i32,
    text_w: i32,
    /// Its corners in the group of rows of its card.
    radii: [i32; 4],
    row: Row,
}

/// The content pane laid out.
struct Page {
    title: String,
    title_y: i32,
    intro: Vec<String>,
    intro_y: i32,
    cards: Vec<(Rect, Option<Section>)>,
    rows: Vec<Placed>,
    /// The left edge and width of the column.
    x: i32,
    w: i32,
    /// Everything from the top, margins included.
    height: i32,
}

/// What is under a point of the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Search,
    Side(Section),
    /// Part `k` of the control of row `i` of the page (a segment, a
    /// wallpaper, a field or the button beside it...).
    Ctl(usize, usize),
    /// Search result row `i` of the page.
    Result(usize),
}

pub struct Prefs {
    section: Section,
    /// The control chosen with Tab: row `i` of the page, its part `k`.
    focus: Option<(usize, usize)>,
    /// The area of the last drawing, for the keys.
    last: Rect,
    /// When the section shown was opened (anim_ms): it fades in.
    page_at: u64,
    /// What is typed in the search field, and whether keys go there.
    query: String,
    searching: bool,
    /// The search result the keyboard is on.
    pick: usize,
    name: String,
    editing: bool,
    /// The computer's name being typed.
    device: String,
    editing_device: bool,
    /// A new password being typed.
    password: String,
    editing_password: bool,
    /// The address by hand being written: address/prefix, router, DNS;
    /// and the field being typed in.
    ip_fields: [String; 3],
    editing_ip: Option<usize>,
    /// A word in place of a row's line after a change: the row's label and
    /// the word.
    note: (&'static str, &'static str),
    /// The wallpaper previews.
    thumbs: Vec<Canvas>,
    /// The wallpaper in the pictures of the monitors.
    screens: Option<(String, Canvas)>,
    /// Resolutions the display driver offers (empty without one).
    modes: Vec<DisplayMode>,
    /// The volume is being dragged.
    sliding: bool,
    /// The apps and their permissions, and the permission whose apps are
    /// shown (None: all of Privacy).
    privacy: Vec<AppPerms>,
    privacy_view: Option<String>,
    scroll: i32,
    max_scroll: i32,
    /// The content pane's height at the last drawing.
    view_h: i32,
    /// What is under the pointer (only things that light up).
    hot: Option<Target>,
    /// A row lit for a moment after a search led to it: its label and
    /// until when; `reveal`: scroll to it at the next drawing.
    flash: Option<(String, u64)>,
    reveal: bool,
    /// The Bluetooth section as last drawn ([`bt_snapshot`]).
    bt_seen: String,
    /// Wi-Fi: the networks heard, the known ones, the station's state (and
    /// when they were last looked at); the network whose password is being
    /// asked for, and the password typed.
    nets: Vec<crate::net::wifi::Network>,
    known: Vec<String>,
    wifi: Option<crate::net::wifi::Status>,
    wifi_seen: u64,
    /// The update's state last drawn (Aggiornamenti follows it).
    update_seen: Option<crate::update::State>,
    asking: Option<usize>,
    net_password: String,
    editing_net: bool,
    /// The user name typed for an Enterprise network.
    net_user: String,
    editing_user: bool,
}

/// An app as Privacy shows it: its permissions with what the user said
/// (None: not asked yet, but its manifest says it may ask).
#[derive(Clone)]
struct AppPerms {
    id: String,
    name: String,
    perms: Vec<(String, Option<Answer>)>,
}

/// The apps the user answered something about, and the installed apps
/// whose manifest lists permissions, by name.
fn privacy_apps() -> Vec<AppPerms> {
    let mut v: Vec<AppPerms> = crate::sandbox::all()
        .into_iter()
        .map(|g| AppPerms { id: g.id, name: g.name, perms: g.perms.into_iter().map(|(p, a)| (p, Some(a))).collect() })
        .collect();
    for p in crate::store::installed_all().into_iter().filter(|p| p.native && !p.permissions.is_empty()) {
        let i = match v.iter().position(|a| a.id == p.app_id) {
            Some(i) => i,
            None => {
                v.push(AppPerms { id: p.app_id.clone(), name: p.name.clone(), perms: Vec::new() });
                v.len() - 1
            }
        };
        for perm in p.permissions {
            if !v[i].perms.iter().any(|q| q.0 == perm) {
                v[i].perms.push((perm, None));
            }
        }
    }
    v.sort_by_key(|a| fold(if a.name.is_empty() { &a.id } else { &a.name }));
    v
}

/// What the user said about a permission, as its row says it.
fn state_word(answer: Option<Answer>) -> &'static str {
    match answer {
        Some(Answer::Allow) => "Consentito",
        Some(Answer::DeniedOnce) => "Negato una volta: lo chiederà ancora una volta",
        Some(Answer::Deny) => "Negato",
        None => "Non ancora chiesto: lo chiederà quando serve",
    }
}

/// `s` in lower case without accents, for the search.
fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|ch| match ch {
            'à' | 'á' | 'â' | 'ä' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            ch => ch,
        })
        .collect()
}

/// The width of a button with `label`.
/// The words on Aggiornamenti's button, as in Info sistema.
fn update_label() -> String {
    use crate::update::State;
    match crate::update::state() {
        State::Checking => String::from("Controllo…"),
        State::Available(v) => format!("Installa {v}"),
        State::Downloading { done, total, .. } => format!("Scarico… {}%", done * 100 / total.max(1)),
        State::Installing { done, total, .. } => format!("Installo… {}%", done * 100 / total.max(1)),
        State::Staged(_) => String::from("Riavvia ora"),
        _ => String::from("Cerca aggiornamenti"),
    }
}

fn button_w(label: &str) -> i32 {
    (text::width(Font::Strong, label) + 40).max(92)
}

/// The width of a segmented control with `labels`.
fn segmented_w(labels: &[&str]) -> i32 {
    let widest = labels.iter().map(|l| text::width(Font::Strong, l)).max().unwrap_or(0);
    (widest + 32).max(68) * labels.len() as i32 + 3 * (labels.len() as i32 - 1)
}

/// The wallpapers in a row `inner` wide: columns, and each one's size.
fn thumb_grid(inner: i32) -> (i32, i32, i32) {
    let cols = ((inner + 12) / (96 + 12)).clamp(1, 4);
    let w = ((inner - (cols - 1) * 12) / cols).min(160);
    (cols, w, w * 5 / 8)
}

/// The time zones in a row `inner` wide: columns and the buttons' width.
fn zone_grid(inner: i32) -> (i32, i32) {
    let cols = ((inner + 8) / (120 + 8)).clamp(1, 4);
    (cols, ((inner - (cols - 1) * 8) / cols).min(170))
}

/// The local time now, as Data e ora shows it ("giovedì 4 dicembre, 14:05").
fn clock_line() -> String {
    const MONTHS: [&str; 12] =
        ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];
    const DAYS: [&str; 7] = ["lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato", "domenica"];
    let t = crate::time::from_epoch(crate::time::now());
    let off = crate::time::offset_at(crate::time::utc());
    let utc = if off % 3600 == 0 {
        format!("UTC{:+}", off / 3600)
    } else {
        format!("UTC{}{}:{:02}", if off < 0 { '-' } else { '+' }, off.abs() / 3600, off.abs() % 3600 / 60)
    };
    format!(
        "{} {} {}, {:02}:{:02} ({utc})",
        DAYS[t.weekday as usize % 7],
        t.day,
        MONTHS[(t.month as usize).clamp(1, 12) - 1],
        t.hour,
        t.min
    )
}

/// The resolutions in a row `inner` wide: columns and the buttons' width.
fn mode_grid(inner: i32) -> (i32, i32) {
    let cols = ((inner + 8) / (112 + 8)).clamp(1, 4);
    (cols, ((inner - (cols - 1) * 8) / cols).min(150))
}

/// The pictures of the monitors in a control at `r`, left to right as they
/// stand: each one's output and place. In their shapes and to scale with
/// each other, tops in a line, as big as fits.
fn monitor_tiles(r: Rect) -> Vec<(u32, Rect)> {
    let order = crate::dev::display::order();
    let (mw, mh) = crate::dev::display::monitor_size().unwrap_or((16, 10));
    let shown = crate::dev::display::monitors();
    let size = |o: u32| shown.iter().find(|m| m.output == o).map_or((mw as i32, mh as i32), |m| (m.w, m.h));
    let sizes: Vec<(i32, i32)> = order.iter().map(|&o| size(o)).collect();
    let n = order.len().max(1) as i32;
    let gap = 16;
    let tall = sizes.iter().map(|s| s.1).max().unwrap_or(1).max(1);
    let wide: i32 = sizes.iter().map(|s| s.0).sum::<i32>().max(1);
    // Pixels of the tiles per 1000 of the monitors': the tallest MON_H
    // high, less if they do not fit across.
    let k = (MON_H * 1000 / tall).min(((r.w - (n - 1) * gap).max(n) * 1000 / wide).max(1));
    let tw: Vec<(i32, i32)> = sizes.iter().map(|s| ((s.0 * k / 1000).max(8), (s.1 * k / 1000).max(6))).collect();
    let total: i32 = tw.iter().map(|t| t.0).sum::<i32>() + (n - 1) * gap;
    let mut x = r.x + (r.w - total) / 2;
    order
        .iter()
        .zip(tw)
        .map(|(&o, (w, h))| {
            let t = (o, Rect::new(x, r.y, w, h));
            x += w + gap;
            t
        })
        .collect()
}

/// A text field with its button at the right.
fn field_and_button(r: Rect, label: &str) -> (Rect, Rect) {
    let bw = button_w(label).min(100);
    (Rect::new(r.x, r.y, r.w - bw - 10, r.h), Rect::new(r.right() - bw, r.y + 2, bw, r.h - 4))
}

/// The cells of the volume, right of its loudspeaker.
fn volume_bar(r: Rect) -> Rect {
    Rect::new(r.x + 30, r.y, r.w - 30, r.h)
}

impl Prefs {
    pub fn new() -> Prefs {
        let offered = crate::dev::display::modes();
        let modes =
            COMMON_MODES.iter().map(|&(width, height)| DisplayMode { width, height }).filter(|m| offered.contains(m)).take(12).collect();
        Prefs {
            section: take_requested().unwrap_or(Section::General),
            query: String::new(),
            searching: false,
            pick: 0,
            name: settings::get().name,
            editing: false,
            device: crate::host::name(),
            editing_device: false,
            password: String::new(),
            editing_password: false,
            ip_fields: ip_fields_now(),
            editing_ip: None,
            note: ("", ""),
            thumbs: Vec::new(),
            screens: None,
            modes,
            sliding: false,
            privacy: privacy_apps(),
            privacy_view: None,
            scroll: 0,
            max_scroll: 0,
            view_h: 0,
            hot: None,
            focus: None,
            last: Rect::new(0, 0, 900, 620),
            page_at: 0,
            flash: None,
            reveal: false,
            bt_seen: String::new(),
            nets: Vec::new(),
            known: Vec::new(),
            wifi: None,
            wifi_seen: 0,
            update_seen: None,
            asking: None,
            net_password: String::new(),
            editing_net: false,
            net_user: String::new(),
            editing_user: false,
        }
    }

    /// Looks at the Wi-Fi station again: true if something changed.
    fn refresh_wifi(&mut self) -> bool {
        use crate::net::wifi;
        self.wifi_seen = crate::time::uptime_ms();
        let nets = wifi::networks();
        let known: Vec<String> = wifi::saved().iter().map(|k| String::from_utf8_lossy(&k.ssid).into_owned()).collect();
        let status = wifi::status();
        let sig = |n: &[wifi::Network]| n.iter().map(|n| (n.name.clone(), n.bars, n.saved, n.connected)).collect::<Vec<_>>();
        let st = |s: &Option<wifi::Status>| s.as_ref().map(|s| (s.text(), s.ssid.clone(), s.scanning));
        let changed = sig(&nets) != sig(&self.nets) || known != self.known || st(&status) != st(&self.wifi);
        if let Some(i) = self.asking {
            // Keep asking for the same network if the list moved.
            let name = self.nets.get(i).map(|n| n.ssid.clone());
            self.asking = name.and_then(|ssid| nets.iter().position(|n| n.ssid == ssid));
        }
        // A wrong password: ask for it again.
        let wrong = |s: &Option<wifi::Status>| {
            s.as_ref().filter(|s| s.failure == Some(justwifi::sta::Failure::WrongPassword)).map(|s| s.ssid.clone())
        };
        if let Some(name) = wrong(&status).filter(|_| wrong(&self.wifi).is_none()) {
            if let Some(i) = nets.iter().position(|n| n.name == name) {
                self.asking = Some(i);
                self.editing_net = true;
                self.net_password.clear();
            }
        }
        self.nets = nets;
        self.known = known;
        self.wifi = status;
        changed
    }

    /// The cards of Wi-Fi.
    fn wifi_cards(&self) -> Vec<Card> {
        let Some(st) = &self.wifi else {
            return vec![card(vec![row(
                "Nessuna scheda Wi-Fi trovata.",
                "justOS ha il driver delle Realtek RTL8852BE; le altre schede non ancora.",
                Ctl::Text,
            )])];
        };
        let addr = crate::net::config(st.iface).filter(|c| c.1).map(|c| format!("{}", c.0.ip));
        let state = match (st.state, addr) {
            (justwifi::sta::State::Connected, Some(a)) => format!("{} a {} · {a}", st.text(), st.ssid),
            (justwifi::sta::State::Connected, None) => format!("{} a {} · in attesa di un indirizzo", st.text(), st.ssid),
            _ if st.scanning => String::from("Ricerca delle reti…"),
            _ => st.text(),
        };
        let mut cards = vec![card(vec![row("Wi-Fi", &state, Ctl::WifiState)])];
        let mut rows = Vec::new();
        for (i, n) in self.nets.iter().enumerate() {
            let mut desc = String::from(n.security.name());
            if n.connected {
                desc = format!("Connessa · {desc}");
            } else if n.saved {
                desc = format!("{desc} · conosciuta");
            }
            rows.push(row(&n.name, &desc, Ctl::Net(i)));
            if self.asking == Some(i) {
                if n.security.needs_username() {
                    rows.push(row("", "", Ctl::NetUser));
                }
                rows.push(row("", "", Ctl::NetPassword));
            }
        }
        if rows.is_empty() {
            rows.push(row(if st.scanning { "Ricerca delle reti…" } else { "Nessuna rete trovata." }, "", Ctl::Text));
        }
        cards.push(card(rows));
        if !self.known.is_empty() {
            cards.push(card(self.known.iter().enumerate().map(|(i, k)| row(k, "Rete conosciuta", Ctl::Known(i))).collect()));
        }
        cards
    }

    /// Joins network `i` of the list (its password typed, or known).
    fn join(&mut self, i: usize, password: Option<String>) {
        let Some(n) = self.nets.get(i).cloned() else { return };
        let name = String::from_utf8_lossy(&n.ssid).into_owned();
        let enterprise = n.security.needs_username();
        if (password.is_none() && n.security.needs_password() && !n.saved) || (enterprise && password.is_some() && self.net_user.trim().is_empty() && !n.saved) {
            self.asking = Some(i);
            self.editing_user = enterprise && self.net_user.trim().is_empty();
            self.editing_net = !self.editing_user;
            if password.is_none() {
                self.net_password.clear();
            }
            return;
        }
        self.asking = None;
        self.editing_net = false;
        self.editing_user = false;
        let user = Some(self.net_user.trim()).filter(|u| enterprise && !u.is_empty());
        let _ = crate::net::wifi::connect_as(&name, user, password.as_deref());
        self.net_password.clear();
        self.refresh_wifi();
    }

    /// The address: from DHCP, or written by hand.
    fn ip_card(&self) -> Card {
        let s = settings::get();
        let now = crate::net::interfaces().into_iter().find_map(|(_, c)| c);
        let desc = match (now, s.ip_manual.is_empty()) {
            (Some(c), true) => format!("Dal router: {}/{}", c.ip, crate::net::prefix_len(c.mask)),
            (None, true) => String::from("Lo chiede al router appena c'è la rete"),
            (_, false) => String::from("Scritto a mano qui sotto"),
        };
        let mut rows = vec![row(L_IP, &desc, Ctl::IpAuto)];
        if !s.ip_manual.is_empty() || self.editing_ip.is_some() {
            rows.push(row(L_IP_ADDR, "Con il prefisso: 192.168.1.50/24", Ctl::IpField(0)));
            rows.push(row(L_IP_GW, "Il router della rete", Ctl::IpField(1)));
            rows.push(row(L_IP_DNS, "Vuoto: il router", Ctl::IpField(2)));
        }
        card(rows)
    }

    /// Saves the address by hand, if it is right.
    fn save_ip(&mut self) {
        let mut cand = settings::get();
        cand.ip_manual = String::from(self.ip_fields[0].trim());
        cand.ip_gateway = String::from(self.ip_fields[1].trim());
        cand.ip_dns = String::from(self.ip_fields[2].trim());
        let label = [L_IP_ADDR, L_IP_GW, L_IP_DNS][self.editing_ip.unwrap_or(0).min(2)];
        if crate::net::parse_cidr(&cand.ip_manual).is_none() {
            self.note = (L_IP_ADDR, "Indirizzo non valido: per esempio 192.168.1.50/24");
            return;
        }
        if settings::manual_config(&cand).is_none() {
            self.note = (if crate::net::Ip::parse(&cand.ip_gateway).is_none() { L_IP_GW } else { label }, "Non va con l'indirizzo scritto");
            return;
        }
        settings::update(|s| (s.ip_manual, s.ip_gateway, s.ip_dns) = (cand.ip_manual, cand.ip_gateway, cand.ip_dns));
        self.editing_ip = None;
        self.note = (L_IP, "Indirizzo salvato");
    }

    // ------------------------------------------------------------------
    // What the sections hold

    /// The cards of section `s`.
    fn cards(&self, s: Section) -> Vec<Card> {
        match s {
            Section::General => vec![
                card(vec![
                    row(L_LANG, "Menu, finestre e app di justOS", Ctl::Language),
                    row(L_NAME, "Come ti saluta justOS", Ctl::Name),
                    row(L_DEVICE, &format!("In rete: {}", crate::host::hostname()), Ctl::Device),
                ]),
                card(vec![
                    row(L_SETUP, "La rifai al prossimo avvio", Ctl::Setup),
                    row("Versione", "", Ctl::Info(format!("justOS {}", crate::VERSION))),
                ]),
            ],
            Section::Look => vec![
                card(vec![
                    row("Tema", "Le finestre, il dock e la barra. Automatico: chiaro dalle 7 alle 19", Ctl::Theme),
                    row("Colore d'accento", "Pulsanti, interruttori e ciò che è selezionato", Ctl::Accent),
                ]),
                card(vec![row("Barra", "Si nasconde: sotto una finestra si fa da parte; torna col puntatore in basso", Ctl::Bar)]),
                card(vec![row("Sfondo", "Dietro le finestre e nella schermata di blocco", Ctl::Wallpapers)]),
            ],
            Section::Screen => {
                let modes = if self.modes.is_empty() {
                    let (w, h) = crate::dev::display::monitor_size().unwrap_or((0, 0));
                    row(L_MODES, "Scelta dal firmware: nessun driver video la può cambiare.", Ctl::Info(format!("{w} × {h}")))
                } else {
                    let side = crate::dev::display::monitors().len() > 1;
                    let what = if side {
                        String::from("Del monitor principale: gli altri usano la loro")
                    } else {
                        crate::dev::display::controller().unwrap_or_default()
                    };
                    row(L_MODES, &what, Ctl::Modes)
                };
                let scale = if sizes().len() > 2 {
                    row(L_SCALE, "Testo e finestre più grandi", Ctl::Scale)
                } else {
                    row(L_SCALE, "Il 125% vuole uno schermo di almeno 1000 × 750", Ctl::Info(String::from("100%")))
                };
                // The display does not say its refresh rate: automatic is 60.
                let auto = crate::gui::pace::display_hz().unwrap_or(60);
                let fluid = row("Fluidità", &format!("Fotogrammi al secondo al massimo (Automatica: {auto} Hz)"), Ctl::Fluidity);
                let mut cards = vec![card(vec![modes]), card(vec![scale]), card(vec![fluid])];
                if crate::dev::display::outputs().len() > 1 {
                    let mirror = crate::gui::monitor_choice().2;
                    let mut rows = vec![if mirror {
                        row(L_MONITORS, "Tutti mostrano la stessa scrivania", Ctl::Monitors)
                    } else {
                        row(L_MONITORS, "Tocca un monitor per renderlo principale: lì stanno orologio e dock", Ctl::Monitors)
                    }];
                    if !mirror {
                        rows.push(row(L_SWAP, "Il monitor a sinistra passa a destra", Ctl::Swap));
                    }
                    rows.push(row(L_MIRROR, "Tutti i monitor mostrano la stessa cosa", Ctl::Mirror));
                    cards.insert(1, card(rows));
                }
                cards
            }
            Section::Sound => {
                if crate::dev::audio::available() {
                    let mut cards = vec![
                        card(vec![row("Volume", "", Ctl::Volume), row("Suono di prova", "Un breve tono al volume scelto", Ctl::Test)]),
                        card(vec![row("Suono all'avvio", "Quando compare la scrivania", Ctl::Chime)]),
                    ];
                    // Where the sound goes, when there is a choice.
                    let outs = crate::dev::audio::list();
                    if outs.len() > 1 {
                        let current = crate::dev::audio::current();
                        let rows = outs
                            .iter()
                            .map(|o| {
                                let sub = if o.wireless { "Bluetooth" } else { "Scheda audio" };
                                row(&o.name, sub, Ctl::Output(o.index, current == Some(o.index)))
                            })
                            .collect();
                        cards.insert(1, card(rows));
                    }
                    cards
                } else {
                    vec![card(vec![row("Nessuna scheda audio trovata.", "Volume e suoni compaiono quando ce n'è una.", Ctl::Text)])]
                }
            }
            Section::Access => {
                let scale = if sizes().len() > 2 {
                    row(L_SCALE, "Testo e finestre più grandi", Ctl::Scale)
                } else {
                    row(L_SCALE, "Il 125% vuole uno schermo di almeno 1000 × 750", Ctl::Info(String::from("100%")))
                };
                vec![
                    card(vec![
                        row("Contrasto elevato", "Finestre opache, testo e bordi più netti", Ctl::Contrast),
                        scale,
                    ]),
                    card(vec![row("Lente d'ingrandimento", "Segue il puntatore. Anche con Just + e Just -", Ctl::Lens)]),
                    card(vec![row("Tastiera su schermo", "Scrivi con il mouse o con il tocco", Ctl::Osk)]),
                ]
            }
            Section::Updates => {
                use crate::update::State;
                let (title, line) = match crate::update::state() {
                    State::NotChecked => (String::from("Non ancora controllato"), String::from("Cerca se c'è una versione nuova di justOS")),
                    State::Checking => (String::from("Controllo…"), String::from("Chiedo l'ultima versione")),
                    State::UpToDate => (String::from("justOS è aggiornato"), format!("La {} è l'ultima versione", crate::VERSION)),
                    State::Available(v) => (String::from("C'è una versione nuova"), format!("justOS {v} è pronto da installare")),
                    State::Released(v) => (String::from("C'è una versione nuova"), format!("justOS {v} è nelle release su GitHub")),
                    State::Downloading { version, done, total } => {
                        (format!("Scarico justOS {version}"), format!("{}%", done * 100 / total.max(1)))
                    }
                    State::Installing { version, done, total } => {
                        (format!("Installo justOS {version}"), format!("{}%, accanto a questo sistema", done * 100 / total.max(1)))
                    }
                    State::Staged(v) => (String::from("Pronto al riavvio"), format!("justOS {v} parte al prossimo riavvio")),
                    State::Failed(e) => (String::from("Non riuscito"), e),
                };
                let slots = crate::sysupdate::slots();
                let other = slots.previous.as_ref().map_or(String::from("vuota"), |p| format!("justOS {p}"));
                let apps = crate::appupdate::pending_count();
                let apps_line = match apps {
                    0 => String::from("Le app del Negozio sono aggiornate"),
                    1 => String::from("1 app da aggiornare"),
                    n => format!("{n} app da aggiornare"),
                };
                vec![
                    card(vec![row(&title, &line, Ctl::SysUpdate)]),
                    card(vec![
                        row("Copia in uso", "Quella che parte adesso", Ctl::Info(format!("justOS {}", crate::VERSION))),
                        row("L'altra copia", "Per tornare indietro: Info sistema › Aggiornamenti", Ctl::Info(other)),
                    ]),
                    card(vec![row("App", &apps_line, Ctl::AppUpdates)]),
                ]
            }
            Section::Apps => {
                let rows = (0..super::defaults::KINDS.len())
                    .map(|i| {
                        let k = &super::defaults::KINDS[i];
                        let sub = if k.key == "web" && !super::firefox_installed() {
                            "Per riavere Firefox: deb get firefox-esr nel Terminale"
                        } else {
                            "Si aprono con un doppio clic in File"
                        };
                        row(k.name, sub, Ctl::OpenKind(i))
                    })
                    .collect();
                vec![card(rows)]
            }
            Section::Bluetooth => self.bt_cards(),
            Section::Keyboard => vec![card(vec![row(L_LAYOUT, "Le lettere e i simboli dei tasti", Ctl::Layout)])],
            Section::Time => {
                let s = settings::get();
                let auto = match crate::net::sntp::since_last() {
                    Some(_) => "Presa dalla rete",
                    None if s.auto_time => "Dalla rete, appena c'è la connessione",
                    None => "Dall'orologio del computer",
                };
                vec![
                    card(vec![row("Ora", "", Ctl::Info(clock_line())), row("Ora automatica", auto, Ctl::AutoTime)]),
                    card(vec![row(L_ZONE, "Con l'ora legale dove c'è", Ctl::Zones)]),
                    card(vec![row("Orologio del computer in UTC", "Lascialo spento se sul computer c'è anche Windows", Ctl::RtcUtc)]),
                ]
            }
            Section::Lock => {
                let pw =
                    if settings::has_password() { "Chiesta per sbloccare il computer" } else { "Nessuna: il computer si sblocca senza" };
                vec![card(vec![row(L_PASSWORD, pw, Ctl::Password), row("Blocca dopo", "Senza usare il computer", Ctl::LockAfter)])]
            }
            Section::Privacy => match &self.privacy_view {
                Some(perm) => self.perm_cards(perm),
                None => self.privacy_cards(),
            },
            Section::Wifi => {
                let mut cards = self.wifi_cards();
                cards.push(self.ip_card());
                cards
            }
        }
    }

    /// Bluetooth: the adapter and its switch, the search, the devices.
    fn bt_cards(&self) -> Vec<Card> {
        let Some((name, addr, on)) = crate::bt::adapter() else {
            return vec![card(vec![row(
                "Nessun adattatore Bluetooth trovato.",
                "Compare qui quando ce n'è uno: per ora i Realtek USB (come l'RTL8852BE) e gli adattatori USB standard.",
                Ctl::Text,
            )])];
        };
        let mut cards = vec![card(vec![row("Bluetooth", &format!("{name} · {addr}"), Ctl::BtPower)])];
        if !on {
            return cards;
        }
        let working = *BT_WORKING.lock();
        let desc = match (working, BT_RESULT.lock().clone()) {
            (Some(w), _) => String::from(w),
            (None, Some(r)) => r,
            (None, None) => String::from("Per qualche secondo: tastiere, mouse e altri dispositivi vicini"),
        };
        cards.push(card(vec![row("Cerca dispositivi", &desc, Ctl::BtScan)]));
        let devices = crate::bt::devices();
        let mut rows = Vec::new();
        for d in &devices {
            let state = match (d.paired, d.connected) {
                (true, true) => "collegato",
                (true, false) => "associato",
                (false, _) => "non associato",
            };
            let radio = if d.le { "Bluetooth LE" } else { "Bluetooth" };
            rows.push(row(
                &d.name,
                &format!("{} · {radio} · {state}", capital(d.kind.name())),
                Ctl::BtDevice(d.addr.clone(), d.paired, d.connected),
            ));
        }
        if rows.is_empty() {
            rows.push(row("Nessun dispositivo.", "Quelli associati e quelli trovati compaiono qui.", Ctl::Text));
        }
        cards.push(card(rows));
        cards
    }

    /// All of Privacy: a card of the permissions, each opening the apps
    /// that asked for it, then a card per app with its switches.
    fn privacy_cards(&self) -> Vec<Card> {
        let mut kinds: Vec<String> = crate::sandbox::DEVICES.iter().map(|d| String::from(d.0)).collect();
        for a in &self.privacy {
            for (p, _) in &a.perms {
                if !kinds.contains(p) {
                    kinds.push(p.clone());
                }
            }
        }
        let mut cards =
            vec![card(kinds.iter().map(|p| row(&crate::sandbox::title(p), &self.summary(p), Ctl::PermView(p.clone()))).collect())];
        if self.privacy.is_empty() {
            cards.push(card(vec![row("Nessuna app ha ancora chiesto qualcosa.", "", Ctl::Text)]));
        }
        for (i, a) in self.privacy.iter().enumerate() {
            let name = if a.name.is_empty() { a.id.as_str() } else { a.name.as_str() };
            let mut rows = vec![row(name, &a.id, Ctl::Forget(i))];
            for (j, (perm, answer)) in a.perms.iter().enumerate() {
                rows.push(row(&crate::sandbox::title(perm), state_word(*answer), Ctl::Perm(i, j)));
            }
            cards.push(card(rows));
        }
        cards
    }

    /// The page of one permission: the apps that asked for it (or may),
    /// each with its switch.
    fn perm_cards(&self, perm: &str) -> Vec<Card> {
        let mut rows = Vec::new();
        for (i, a) in self.privacy.iter().enumerate() {
            if let Some(j) = a.perms.iter().position(|(p, _)| p == perm) {
                let name = if a.name.is_empty() { a.id.as_str() } else { a.name.as_str() };
                rows.push(row(name, state_word(a.perms[j].1), Ctl::Perm(i, j)));
            }
        }
        if rows.is_empty() {
            rows.push(row("Nessuna app l'ha chiesto.", "Quando un'app lo chiederà, la troverai qui.", Ctl::Text));
        }
        vec![card(vec![row("Tutti i permessi", "Torna a Privacy", Ctl::Back)]), card(rows)]
    }

    /// How many apps were allowed permission `perm`, and how many denied.
    fn summary(&self, perm: &str) -> String {
        let answers: Vec<Option<Answer>> = self.privacy.iter().filter_map(|a| a.perms.iter().find(|p| p.0 == perm).map(|p| p.1)).collect();
        if answers.is_empty() {
            return String::from("Nessuna app l'ha chiesto");
        }
        let allowed = answers.iter().filter(|a| **a == Some(Answer::Allow)).count();
        let denied = answers.iter().filter(|a| matches!(a, Some(Answer::Deny | Answer::DeniedOnce))).count();
        let mut parts = Vec::new();
        if allowed > 0 {
            parts.push(format!("{allowed} app {}", if allowed == 1 { "consentita" } else { "consentite" }));
        }
        if denied > 0 {
            parts.push(format!("{denied} {}", if denied == 1 { "negata" } else { "negate" }));
        }
        if parts.is_empty() {
            return format!("{} app, non ancora chiesto", answers.len());
        }
        parts.join(", ")
    }

    /// The rows whose label (or section) has what is typed in the search
    /// field, a card per section. A line of text ("no audio card") is no
    /// setting: it is found only by its section's name.
    fn results(&self) -> Vec<Card> {
        let q = fold(self.query.trim());
        let mut out = Vec::new();
        for s in SECTIONS {
            let all = fold(s.name()).contains(q.as_str());
            let rows: Vec<Row> = self
                .cards(s)
                .into_iter()
                .flat_map(|c| c.rows)
                .filter(|r| !r.label.is_empty() && (all || (r.ctl != Ctl::Text && fold(&r.label).contains(q.as_str()))))
                .map(|r| row(&r.label, &r.desc, Ctl::Go(s, r.label.clone())))
                .collect();
            if !rows.is_empty() {
                out.push(Card { head: Some(s), rows });
            }
        }
        out
    }

    /// The sections in the sidebar: those with results while searching.
    fn visible(&self) -> Vec<Section> {
        if self.query.trim().is_empty() {
            return SECTIONS.to_vec();
        }
        self.results().iter().filter_map(|c| c.head).collect()
    }

    // ------------------------------------------------------------------
    // Layout

    fn search_rect(area: Rect) -> Rect {
        Rect::new(area.x + 12, area.y + 14, SIDEBAR - 24, 38)
    }

    fn side_rect(area: Rect, k: usize) -> Rect {
        Rect::new(area.x + 12, area.y + SIDE_TOP + k as i32 * SIDE_STEP, SIDEBAR - 24, SIDE_ROW)
    }

    /// The content pane, right of the sidebar.
    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + GAP, area.y, area.w - SIDEBAR - GAP, area.h)
    }

    /// The choices of a segmented control, and the one chosen.
    fn choices(ctl: &Ctl) -> (Vec<&'static str>, usize) {
        let s = settings::get();
        match ctl {
            Ctl::Scale => {
                let v = sizes();
                (v.iter().map(|&c| size_label(c)).collect(), v.iter().position(|&c| c == s.scale).unwrap_or(0))
            }
            Ctl::Layout => (LAYOUTS.iter().map(|(_, l)| *l).collect(), LAYOUTS.iter().position(|(k, _)| *k == s.layout).unwrap_or(0)),
            // Each language by its own name.
            Ctl::Language => (justlang::Lang::ALL.iter().map(|l| l.name()).collect(), justlang::Lang::ALL.iter().position(|l| *l == s.language).unwrap_or(0)),
            Ctl::LockAfter => {
                (LOCK_AFTER.iter().map(|(_, l)| *l).collect(), LOCK_AFTER.iter().position(|(m, _)| *m == s.lock_after).unwrap_or(2))
            }
            Ctl::Theme => (vec!["Scuro", "Chiaro", "Automatico"], if s.auto_theme { 2 } else { s.light as usize }),
            Ctl::Bar => (vec!["Sempre visibile", "Si nasconde"], usize::from(s.bar_autohide)),
            Ctl::OpenKind(i) => {
                let k = &super::defaults::KINDS[*i];
                let now = super::defaults::chosen(k);
                (k.apps.iter().map(|(_, n)| *n).collect(), k.apps.iter().position(|(id, _)| *id == now).unwrap_or(0))
            }
            Ctl::Lens => {
                let z = crate::gui::magnifier::zoom() as usize;
                (vec!["Spenta", "2×", "3×", "4×"], if z < 2 { 0 } else { (z - 1).min(3) })
            }
            Ctl::Fluidity => {
                let now = crate::gui::pace::choice();
                (FLUIDITY.to_vec(), crate::gui::pace::CHOICES.iter().position(|&hz| hz == now).unwrap_or(0))
            }
            _ => (Vec::new(), 0),
        }
    }

    /// The size of a control in a card `inner` wide.
    fn ctl_size(&self, ctl: &Ctl, inner: i32) -> (i32, i32) {
        let (bh, _) = text::metrics(Font::Body);
        let (sh, _) = text::metrics(Font::Small);
        let (tw, th) = (justkit::kit::size::TOGGLE_W, justkit::kit::size::TOGGLE_H);
        match ctl {
            Ctl::Info(s) => (text::width(Font::Body, s).min(inner), bh),
            Ctl::Text => (0, 0),
            Ctl::Name | Ctl::Device | Ctl::Password | Ctl::IpField(_) => (inner.min(340), 40),
            Ctl::Setup => (button_w("Ripeti"), BUTTON_H),
            Ctl::Test => (button_w("Prova"), BUTTON_H),
            Ctl::Output(..) => (button_w("In uso"), BUTTON_H),
            Ctl::Forget(_) => (button_w("Chiedi di nuovo"), BUTTON_H),
            Ctl::Back => (button_w("Indietro"), BUTTON_H),
            Ctl::PermView(_) => (CHEVRON, CHEVRON),
            Ctl::Chime | Ctl::Contrast | Ctl::Perm(..) | Ctl::Mirror | Ctl::AutoTime | Ctl::RtcUtc | Ctl::IpAuto => (tw, th),
            Ctl::Osk => (button_w("Apri"), BUTTON_H),
            Ctl::SysUpdate => (button_w(&update_label()), BUTTON_H),
            Ctl::AppUpdates => (button_w("Apri il Negozio"), BUTTON_H),
            Ctl::Swap => (button_w("Scambia"), BUTTON_H),
            Ctl::BtPower => (tw, th),
            Ctl::BtScan => (button_w("Cerca"), BUTTON_H),
            Ctl::BtDevice(_, paired, connected) => {
                let labels = bt_buttons(*paired, *connected);
                (labels.iter().map(|l| button_w(l)).sum::<i32>() + 8 * (labels.len() as i32 - 1), BUTTON_H)
            }
            Ctl::Monitors => {
                let th = monitor_tiles(Rect::new(0, 0, inner, 0)).first().map_or(MON_H, |t| t.1.h);
                (inner, th + 10 + bh)
            }
            Ctl::Volume => (inner.min(300), 26),
            Ctl::Accent => (ACCENTS.len() as i32 * (DOT + DOT_GAP) - DOT_GAP, DOT + 8),
            Ctl::Scale | Ctl::Layout | Ctl::Language | Ctl::LockAfter | Ctl::Fluidity | Ctl::Theme | Ctl::Bar | Ctl::Lens | Ctl::OpenKind(_) => (segmented_w(&Self::choices(ctl).0).min(inner), 36),
            Ctl::Go(..) => (CHEVRON, CHEVRON),
            Ctl::WifiState => {
                let connected = self.wifi.as_ref().is_some_and(|s| s.state != justwifi::sta::State::Idle);
                (button_w(if connected { "Disconnetti" } else { "Cerca" }), BUTTON_H)
            }
            Ctl::Net(_) => (BARS_W + 12 + button_w("Connetti"), BUTTON_H),
            Ctl::NetPassword => (inner.min(380), 40),
            Ctl::NetUser => (inner.min(380) - button_w("Connetti") - 10, 40),
            Ctl::Known(_) => (button_w("Dimentica"), BUTTON_H),
            Ctl::Wallpapers => {
                let (cols, _, th) = thumb_grid(inner);
                let rows = (res::WALLPAPERS.len() as i32 + cols - 1) / cols;
                (inner, rows * (th + 6 + sh) + (rows - 1) * 14)
            }
            Ctl::Modes => {
                let (cols, _) = mode_grid(inner);
                let rows = (self.modes.len() as i32 + cols - 1) / cols;
                (inner, rows * BUTTON_H + (rows - 1).max(0) * 8)
            }
            Ctl::Zones => {
                let (cols, _) = zone_grid(inner);
                let rows = (crate::tz::ZONES.len() as i32 + cols - 1) / cols;
                (inner, rows * BUTTON_H + (rows - 1).max(0) * 8)
            }
        }
    }

    /// Places a row at `y` in a card at `x`, `w` wide: the control at the
    /// right of the label when both fit, else under it.
    fn place(&self, row: Row, x: i32, y: i32, w: i32, radii: [i32; 4]) -> Placed {
        let inner = w - 2 * INSET;
        let (bh, _) = text::metrics(LABEL);
        let (sh, _) = text::metrics(Font::Small);
        let text_h = match (row.label.is_empty(), row.desc.is_empty()) {
            (true, _) => 0,
            (false, true) => bh,
            (false, false) => bh + 2 + sh,
        };
        let (cw, ch) = self.ctl_size(&row.ctl, inner);
        let tx = x + INSET;
        let label_w = text::width(LABEL, &row.label).max(text::width(Font::Small, &row.desc).min(150));
        if !row.ctl.block() && (cw == 0 || label_w + 24 + cw <= inner) {
            let h = (text_h.max(ch) + 36).max(ROW_MIN);
            let ctl_r = Rect::new(x + w - INSET - cw, y + (h - ch) / 2, cw, ch);
            let text_w = if cw > 0 { ctl_r.x - 16 - tx } else { inner };
            // Beside a tall control the label stays at the top.
            let text_y = if ch > 48 { ctl_r.y + 4 } else { y + (h - text_h) / 2 };
            return Placed { r: Rect::new(x, y, w, h), ctl_r, text_x: tx, text_y, text_w, radii, row };
        }
        let pad = justkit::kit::size::ROW_PAD_Y;
        let gap = if text_h > 0 { 14 } else { 0 };
        let h = pad + text_h + gap + ch + pad;
        let ctl_r = Rect::new(tx, y + pad + text_h + gap, cw.min(inner), ch);
        Placed { r: Rect::new(x, y, w, h), ctl_r, text_x: tx, text_y: y + pad, text_w: inner, radii, row }
    }

    /// The content pane laid out: the section, or the search results.
    fn page(&self, area: Rect) -> Page {
        let main = Self::main(area);
        let margin = if main.w >= 480 { MARGIN } else { 16 };
        let w = (main.w - 2 * margin).clamp(120, COLUMN);
        let x = main.x + (main.w - w) / 2;
        let top = main.y - self.scroll;
        let searching = !self.query.trim().is_empty();
        let view = self.privacy_view.as_deref().filter(|_| self.section == Section::Privacy && !searching);
        let (title, cards) = if searching {
            (format!("Risultati per “{}”", self.query.trim()), self.results())
        } else if let Some(perm) = view {
            (crate::sandbox::title(perm), self.cards(self.section))
        } else {
            (String::from(self.section.name()), self.cards(self.section))
        };
        let (dh, _) = text::metrics(Font::Display);
        let (bh, _) = text::metrics(Font::Body);
        let title_y = top + 22;
        let mut y = title_y + dh + 16;
        let intro = match (view, self.section.intro()) {
            (Some(perm), _) => {
                let s = format!("Le app che possono chiedere di {}. Spento: negato, senza più domande.", crate::sandbox::describe(perm));
                text::wrap(Font::Body, &s, w - 8)
            }
            (None, s) if !searching && !s.is_empty() => text::wrap(Font::Body, s, w - 8),
            _ => Vec::new(),
        };
        let intro_y = y - 4;
        if !intro.is_empty() {
            y += intro.len() as i32 * (bh + 3) + 12;
        }
        let mut rows = Vec::new();
        let mut boxes = Vec::new();
        for card in cards {
            if card.head.is_some() {
                y += HEAD_H;
            }
            let start = y;
            let count = card.rows.len();
            for (i, r) in card.rows.into_iter().enumerate() {
                let radii = justkit::corners(i, count, CARD_RAD, ROW_RAD, false);
                let p = self.place(r, x, y, w, radii);
                y = p.r.bottom() + ROW_GAP;
                rows.push(p);
            }
            y -= ROW_GAP;
            boxes.push((Rect::new(x, start, w, y - start), card.head));
            y += CARD_GAP;
        }
        Page { title, title_y, intro, intro_y, cards: boxes, rows, x, w, height: y - CARD_GAP + MARGIN - top }
    }

    /// Where the parts of a row's control are (what a click can hit).
    fn parts(&self, p: &Placed) -> Vec<Rect> {
        let r = p.ctl_r;
        match &p.row.ctl {
            Ctl::Name | Ctl::Device | Ctl::IpField(_) => {
                let (f, b) = field_and_button(r, "Salva");
                vec![f, b]
            }
            Ctl::Password => {
                let (f, b) = field_and_button(r, "Imposta");
                vec![f, b]
            }
            Ctl::Setup | Ctl::Test | Ctl::Output(..) | Ctl::Forget(_) | Ctl::Chime | Ctl::Perm(..) | Ctl::Back => vec![r],
            Ctl::Contrast | Ctl::Osk | Ctl::SysUpdate | Ctl::AppUpdates => vec![r],
            // The whole row opens the permission's page.
            Ctl::PermView(_) => vec![p.r],
            Ctl::Swap | Ctl::Mirror | Ctl::BtPower | Ctl::BtScan | Ctl::AutoTime | Ctl::RtcUtc | Ctl::IpAuto => vec![r],
            Ctl::BtDevice(_, paired, connected) => bt_button_rects(r, bt_buttons(*paired, *connected)),
            // Mirrored, no monitor is the primary: nothing to click.
            Ctl::Monitors if crate::gui::monitor_choice().2 => Vec::new(),
            Ctl::Monitors => monitor_tiles(r).iter().map(|t| t.1).collect(),
            Ctl::Volume => vec![volume_bar(r).grow(8)],
            Ctl::Accent => (0..ACCENTS.len() as i32).map(|i| Rect::new(r.x + i * (DOT + DOT_GAP), r.y + (r.h - DOT) / 2, DOT, DOT)).collect(),
            Ctl::Scale | Ctl::Layout | Ctl::Language | Ctl::LockAfter | Ctl::Fluidity | Ctl::Theme | Ctl::Bar | Ctl::Lens | Ctl::OpenKind(_) => ui::segments(r, Self::choices(&p.row.ctl).0.len()),
            Ctl::Wallpapers => {
                let (sh, _) = text::metrics(Font::Small);
                let (cols, tw, th) = thumb_grid(r.w);
                (0..res::WALLPAPERS.len() as i32)
                    .map(|i| Rect::new(r.x + (i % cols) * (tw + 12), r.y + (i / cols) * (th + 6 + sh + 14), tw, th))
                    .collect()
            }
            Ctl::Modes => {
                let (cols, bw) = mode_grid(r.w);
                (0..self.modes.len() as i32)
                    .map(|i| Rect::new(r.x + (i % cols) * (bw + 8), r.y + (i / cols) * (BUTTON_H + 8), bw, BUTTON_H))
                    .collect()
            }
            Ctl::Zones => {
                let (cols, bw) = zone_grid(r.w);
                (0..crate::tz::ZONES.len() as i32)
                    .map(|i| Rect::new(r.x + (i % cols) * (bw + 8), r.y + (i / cols) * (BUTTON_H + 8), bw, BUTTON_H))
                    .collect()
            }
            Ctl::Info(_) | Ctl::Text | Ctl::Go(..) => Vec::new(),
            Ctl::WifiState | Ctl::Known(_) => vec![r],
            // The connected network has no button.
            Ctl::Net(i) if self.nets.get(*i).is_some_and(|n| n.connected) => Vec::new(),
            Ctl::Net(_) => vec![Rect::new(r.x + BARS_W + 12, r.y, r.w - BARS_W - 12, r.h)],
            Ctl::NetPassword => {
                let (f, b) = field_and_button(r, "Connetti");
                vec![f, b]
            }
            Ctl::NetUser => vec![r],
        }
    }

    /// What is at (`ax`, `ay`).
    fn hit(&self, page: &Page, area: Rect, ax: i32, ay: i32) -> Option<Target> {
        if Self::search_rect(area).contains(ax, ay) {
            return Some(Target::Search);
        }
        if let Some((_, s)) = self.visible().into_iter().enumerate().find(|(k, _)| Self::side_rect(area, *k).contains(ax, ay)) {
            return Some(Target::Side(s));
        }
        if !Self::main(area).contains(ax, ay) {
            return None;
        }
        for (i, p) in page.rows.iter().enumerate() {
            if matches!(p.row.ctl, Ctl::Go(..)) {
                if p.r.contains(ax, ay) {
                    return Some(Target::Result(i));
                }
                continue;
            }
            if let Some(k) = self.parts(p).iter().position(|r| r.contains(ax, ay)) {
                return Some(Target::Ctl(i, k));
            }
        }
        None
    }

    // ------------------------------------------------------------------
    // The keyboard

    /// Every control part of the page, in order: what Tab goes through.
    fn stops(&self, page: &Page) -> Vec<(usize, usize, Rect)> {
        let mut v = Vec::new();
        for (i, p) in page.rows.iter().enumerate() {
            if matches!(p.row.ctl, Ctl::Go(..)) {
                v.push((i, 0, p.r));
                continue;
            }
            for (k, r) in self.parts(p).into_iter().enumerate() {
                v.push((i, k, r));
            }
        }
        v
    }

    /// Moves the focus `d` stops on (or to the first part of the next row
    /// with `rows`), and scrolls it into sight.
    fn move_focus(&mut self, d: i32, rows: bool) -> bool {
        let page = self.page(self.last);
        let stops = self.stops(&page);
        if stops.is_empty() {
            return false;
        }
        let at = self.focus.and_then(|f| stops.iter().position(|s| (s.0, s.1) == f));
        let n = stops.len() as i32;
        let next = match (at, rows) {
            (None, _) => {
                if d < 0 {
                    n - 1
                } else {
                    0
                }
            }
            (Some(a), false) => (a as i32 + d).rem_euclid(n),
            (Some(a), true) => {
                let row = stops[a].0 as i32;
                let want = row + d.signum();
                // The first stop of the row before or after.
                match stops.iter().position(|s| s.0 as i32 == want) {
                    Some(j) => j as i32,
                    None if d > 0 => match stops.iter().position(|s| s.0 as i32 > row) {
                        Some(j) => j as i32,
                        None => return false,
                    },
                    None => match stops.iter().rposition(|s| (s.0 as i32) < row) {
                        Some(j) => stops.iter().position(|s| s.0 == stops[j].0).unwrap_or(j) as i32,
                        None => return false,
                    },
                }
            }
        } as usize;
        let (i, k, r) = stops[next];
        self.focus = Some((i, k));
        // Into sight, the scroll as the page is now.
        let main = Self::main(self.last);
        let top = main.y + 12;
        let bottom = main.bottom() - 16;
        if r.y < top {
            self.scroll = (self.scroll - (top - r.y)).max(0);
        } else if r.bottom() > bottom {
            self.scroll += r.bottom() - bottom;
        }
        true
    }

    /// Invio or Spazio on the focused control: what a click on it does.
    fn press_focus(&mut self) -> Action {
        let Some((i, k)) = self.focus else {
            return Action::None;
        };
        let page = self.page(self.last);
        let Some(p) = page.rows.get(i) else {
            self.focus = None;
            return Action::Redraw;
        };
        if let Ctl::Go(s, label) = &p.row.ctl {
            let (s, label) = (*s, label.clone());
            self.go(s, &label);
            self.focus = None;
            return Action::Redraw;
        }
        let parts = self.parts(p);
        let Some(r) = parts.get(k) else {
            return Action::None;
        };
        if p.row.ctl == Ctl::Volume {
            return Action::None;
        }
        let ax = r.x + r.w / 2;
        let before = (self.section, self.privacy_view.clone());
        let a = self.act(p, k, ax);
        self.sliding = false;
        if (self.section, self.privacy_view.clone()) != before {
            self.focus = None;
        }
        a
    }

    // ------------------------------------------------------------------
    // Drawing

    /// The search field and the sections: a ButtonGroup down the sidebar,
    /// the chosen section a pill and its neighbours' corners turned to it.
    fn draw_sidebar(&self, c: &mut Canvas, area: Rect) {
        ui::search_field(c, Self::search_rect(area), &self.query, "Cerca", self.searching);
        let searching = !self.query.trim().is_empty();
        let list = self.visible();
        let n = list.len();
        let chosen = if searching { None } else { list.iter().position(|s| *s == self.section) };
        for (i, s) in list.iter().enumerate() {
            let r = Self::side_rect(area, i);
            let radii = justkit::group_corners(i, n, chosen, 20, ROW_RAD, false);
            ui::nav_row(c, r, radii, s.icon(), s.tint(), s.name(), chosen == Some(i), self.hot == Some(Target::Side(*s)), 0);
        }
    }

    /// The label of a placed row and the line under it (or the note about
    /// the last change there).
    fn draw_label(&self, c: &mut Canvas, p: &Placed) {
        let (bh, _) = text::metrics(LABEL);
        let fg = if p.row.ctl == Ctl::Text { ui::text_dim() } else { ui::text() };
        let label = text::fit(LABEL, &p.row.label, p.text_w);
        text::draw(c, LABEL, p.text_x, p.text_y, &label, fg);
        let (desc, color) = if !self.note.0.is_empty() && self.note.0 == p.row.label {
            (self.note.1, ui::WARNING)
        } else {
            (p.row.desc.as_str(), ui::text_dim())
        };
        if !desc.is_empty() {
            let desc = text::fit(Font::Small, desc, p.text_w);
            text::draw(c, Font::Small, p.text_x, p.text_y + bh + 2, &desc, color);
        }
    }

    /// The control of placed row `i`.
    fn draw_ctl(&mut self, c: &mut Canvas, i: usize, p: &Placed) {
        let r = p.ctl_r;
        let hot = |k: usize| self.hot == Some(Target::Ctl(i, k));
        match &p.row.ctl {
            Ctl::Info(s) => {
                let s = text::fit(Font::Body, s, r.w + 2);
                text::draw_right(c, Font::Body, r.right(), r.y, &s, ui::text_dim());
            }
            Ctl::PermView(_) | Ctl::Go(..) => {
                // just UI's chevron at the end of a row that opens something.
                let on = hot(0) || self.hot == Some(Target::Result(i));
                let dx = if on { 2 } else { 0 };
                ui::kit().icon(c, "chevron-right", CHEVRON, r.x + dx, r.y, if on { ui::text() } else { ui::text_faint() });
            }
            Ctl::Text => {}
            Ctl::Name => {
                let (f, b) = field_and_button(r, "Salva");
                ui::text_field(c, f, &self.name, "Nome", self.editing);
                ui::button(c, b, "Salva", true, hot(1));
            }
            Ctl::Device => {
                let (f, b) = field_and_button(r, "Salva");
                ui::text_field(c, f, &self.device, crate::host::DEFAULT, self.editing_device);
                ui::button(c, b, "Salva", true, hot(1));
            }
            Ctl::Password => {
                let has = settings::has_password();
                let dots: String = self.password.chars().map(|_| '•').collect();
                let (f, b) = field_and_button(r, "Imposta");
                ui::text_field(c, f, &dots, if has { "Nuova password" } else { "Nessuna" }, self.editing_password);
                let label = if self.editing_password || !has { "Imposta" } else { "Togli" };
                ui::button(c, b, label, self.editing_password, hot(1));
            }
            Ctl::Setup => ui::button(c, r, "Ripeti", false, hot(0)),
            Ctl::Test => ui::button(c, r, "Prova", false, hot(0)),
            Ctl::Output(_, used) => ui::button(c, r, if *used { "In uso" } else { "Usa" }, *used, hot(0) && !*used),
            Ctl::Forget(_) => ui::button(c, r, "Chiedi di nuovo", false, hot(0)),
            Ctl::Back => ui::button(c, r, "Indietro", false, hot(0)),
            Ctl::WifiState => {
                let connected = self.wifi.as_ref().is_some_and(|s| s.state != justwifi::sta::State::Idle);
                ui::button(c, r, if connected { "Disconnetti" } else { "Cerca" }, false, hot(0));
            }
            Ctl::Known(_) => ui::button(c, r, "Dimentica", false, hot(0)),
            Ctl::Net(i) => {
                let Some(n) = self.nets.get(*i) else { return };
                draw_bars(c, Rect::new(r.x, r.y + (r.h - 18) / 2, BARS_W, 18), n.bars);
                let b = Rect::new(r.x + BARS_W + 12, r.y, r.w - BARS_W - 12, r.h);
                if n.connected {
                    // just UI's StatusPill, green.
                    let k = ui::kit();
                    let pw = k.pill_width("Connessa", true);
                    k.pill(c, b.right() - pw, b.y + (b.h - 26) / 2, "Connessa", ui::symbol("check"), true);
                } else {
                    ui::button(c, b, "Connetti", self.asking == Some(*i), hot(0));
                }
            }
            Ctl::NetPassword => {
                let (f, b) = field_and_button(r, "Connetti");
                let dots: String = self.net_password.chars().map(|_| '•').collect();
                ui::text_field(c, f, &dots, "Password della rete", self.editing_net);
                ui::button(c, b, "Connetti", true, hot(1));
            }
            Ctl::NetUser => {
                ui::text_field(c, r, &self.net_user, "Nome utente (mario.rossi@uni.it)", self.editing_user);
            }
            Ctl::Chime => ui::toggle(c, r, settings::get().startup_sound),
            Ctl::Contrast => ui::toggle(c, r, settings::get().contrast),
            Ctl::Osk => ui::button(c, r, "Apri", false, hot(0)),
            Ctl::SysUpdate => {
                use crate::update::State;
                let primary = matches!(crate::update::state(), State::Available(_) | State::Staged(_));
                ui::button(c, r, &update_label(), primary, hot(0));
            }
            Ctl::AppUpdates => ui::button(c, r, "Apri il Negozio", false, hot(0)),
            Ctl::BtPower => ui::toggle(c, r, crate::bt::adapter().is_some_and(|a| a.2)),
            Ctl::BtScan => {
                let busy = BT_WORKING.lock().is_some();
                ui::button(c, r, "Cerca", !busy, hot(0) && !busy);
            }
            Ctl::BtDevice(_, paired, connected) => {
                let labels = bt_buttons(*paired, *connected);
                for (k, (b, l)) in bt_button_rects(r, labels).into_iter().zip(labels).enumerate() {
                    ui::button(c, b, l, !*paired && k == 0, hot(k));
                }
            }
            Ctl::Perm(a, j) => {
                let on = self.privacy.get(*a).and_then(|g| g.perms.get(*j)).is_some_and(|(_, answer)| *answer == Some(Answer::Allow));
                ui::toggle(c, r, on);
            }
            Ctl::Volume => {
                let v = crate::dev::audio::volume();
                let icon = if v == 0 { "volume-x" } else { "volume-2" };
                ui::kit().icon(c, icon, 18, r.x, r.y + (r.h - 18) / 2, ui::text_dim());
                ui::slider(c, volume_bar(r), v * 10);
            }
            Ctl::Scale | Ctl::Layout | Ctl::Language | Ctl::LockAfter | Ctl::Fluidity | Ctl::Theme | Ctl::Bar | Ctl::Lens | Ctl::OpenKind(_) => {
                let (labels, sel) = Self::choices(&p.row.ctl);
                ui::segmented(c, r, &labels, sel);
            }
            Ctl::Accent => {
                let current = settings::get().accent;
                for (k, d) in self.parts(p).iter().enumerate() {
                    let (rgb, _) = ACCENTS[k];
                    // None: just UI's own, white (black in the light theme).
                    let col = if rgb == 0 { if ui::is_light() { 0xFF1D_1D1F } else { 0xFFFF_FFFF } } else { 0xFF00_0000 | rgb };
                    let m = d.w / 2;
                    if rgb == current {
                        c.stroke_round(d.grow(4), m + 4, 2, col);
                    } else if hot(k) {
                        c.stroke_round(d.grow(4), m + 4, 2, ui::fg(0x3D));
                    }
                    c.fill_circle(d.x + m, d.y + m, m, col);
                    if rgb == 0 {
                        c.stroke_round(*d, m, 1, ui::fg(0x33));
                    }
                }
            }
            Ctl::Wallpapers => {
                let (_, tw, th) = thumb_grid(r.w);
                if self.thumbs.first().is_none_or(|t| t.w != tw || t.h != th || t.scale() != c.scale()) {
                    // A new size, or the interface changed size: sharper (or
                    // smaller) previews.
                    self.thumbs = res::WALLPAPERS.iter().map(|(n, _)| res::wallpaper_thumb(n, tw, th)).collect();
                }
                let current = settings::get().wallpaper;
                for (k, t) in self.parts(p).iter().enumerate() {
                    let (name, label) = res::WALLPAPERS[k];
                    if name == current {
                        c.stroke_round(t.grow(4), 15, 2, ui::accent());
                    } else if hot(k) {
                        c.stroke_round(t.grow(4), 15, 2, ui::fg(0x3D));
                    }
                    c.blit_round_from(&self.thumbs[k], 0, 0, *t, 11, 0);
                    let color = if name == current { ui::text() } else { ui::text_dim() };
                    text::draw_centered(c, Font::Small, t.x + t.w / 2, t.bottom() + 6, label, color);
                }
            }
            Ctl::Swap => ui::button(c, r, "Scambia", false, hot(0)),
            Ctl::Mirror => ui::toggle(c, r, crate::gui::monitor_choice().2),
            Ctl::AutoTime => ui::toggle(c, r, settings::get().auto_time),
            Ctl::IpAuto => ui::toggle(c, r, settings::get().ip_manual.is_empty() && self.editing_ip.is_none()),
            Ctl::IpField(n) => {
                let (f, b) = field_and_button(r, "Salva");
                let hint = ["192.168.1.50/24", "192.168.1.1", "1.1.1.1"][*n];
                ui::text_field(c, f, &self.ip_fields[*n], hint, self.editing_ip == Some(*n));
                ui::button(c, b, "Salva", true, hot(1));
            }
            Ctl::RtcUtc => ui::toggle(c, r, settings::get().rtc_utc),
            Ctl::Zones => {
                let current = settings::get().timezone;
                for (k, b) in self.parts(p).iter().enumerate() {
                    let (name, label, _) = crate::tz::ZONES[k];
                    ui::button(c, *b, label, name == current, hot(k));
                }
            }
            Ctl::Monitors => self.draw_monitors(c, r, i),
            Ctl::Modes => {
                let (w, h) = crate::dev::display::monitor_size().unwrap_or((0, 0));
                let current = DisplayMode { width: w as u32, height: h as u32 };
                for (k, b) in self.parts(p).iter().enumerate() {
                    let m = self.modes[k];
                    ui::button(c, *b, &format!("{}×{}", m.width, m.height), m == current, hot(k));
                }
            }
        }
    }

    /// The pictures of the monitors (the control of placed row `i` at `r`):
    /// the wallpaper on each, the clock and the dock on the primary, and
    /// its number.
    fn draw_monitors(&mut self, c: &mut Canvas, r: Rect, i: usize) {
        let tiles = monitor_tiles(r);
        let Some(&(_, first)) = tiles.first() else { return };
        let wallpaper = settings::get().wallpaper;
        let stale = match &self.screens {
            Some((n, b)) => *n != wallpaper || b.w != first.w || b.h != first.h || b.scale() != c.scale(),
            None => true,
        };
        if stale {
            let pic = res::wallpaper_thumb(&wallpaper, first.w, first.h);
            self.screens = Some((wallpaper, pic));
        }
        let mirror = crate::gui::monitor_choice().2;
        let main = crate::gui::monitors().get(crate::gui::primary()).map(|m| m.0);
        let (hh, _) = text::metrics(Font::Heading);
        for (k, &(output, t)) in tiles.iter().enumerate() {
            let primary = mirror || Some(output) == main;
            if primary && !mirror {
                c.stroke_round(t.grow(4), 15, 2, ui::accent());
            } else if self.hot == Some(Target::Ctl(i, k)) {
                c.stroke_round(t.grow(4), 15, 2, ui::fg(0x3D));
            }
            match &self.screens {
                Some((_, pic)) => c.blit_round_from(pic, 0, 0, t, 11, 0),
                None => c.fill_round_grad(t, 11, 0xFF3B_2E5A, 0xFFE0_8F6E),
            }
            let cx = t.x + t.w / 2;
            if primary {
                // The clock at the top and the dock at the bottom.
                c.fill_round(Rect::new(cx - t.w / 10, t.y + 7, t.w / 5, 6), 3, ui::fg(0xB3));
                c.fill_round(Rect::new(cx - t.w / 4, t.bottom() - 14, t.w / 2, 8), 4, ui::fg(0x8C));
            }
            // Its number on a dark badge, clear over any wallpaper.
            let number = format!("{}", output + 1);
            c.fill_circle(cx, t.y + t.h / 2, hh * 3 / 4, 0x9910_0C0A);
            text::draw_centered(c, Font::Heading, cx, t.y + (t.h - hh) / 2, &number, ui::WHITE);
            c.stroke_round(t, 11, 1, ui::line());
            if primary && !mirror {
                text::draw_centered(c, Font::Strong, cx, t.bottom() + 10, "Principale", ui::text());
            } else {
                text::draw_centered(c, Font::Body, cx, t.bottom() + 10, &format!("Monitor {}", output + 1), ui::text_dim());
            }
        }
    }

    /// The monitors arranged anew (`order` left to right, the primary's
    /// output, all the same or not); the row `label` says if it cannot be.
    fn arrange(&mut self, order: Vec<u32>, primary: u32, mirror: bool, label: &'static str, done: &'static str) {
        self.note = match crate::gui::change_monitors(order, primary, mirror) {
            Ok(()) => (label, done),
            Err(_) => (label, "Non si può cambiare ora"),
        };
    }

    // ------------------------------------------------------------------
    // Doing

    /// Shows section `s`.
    fn open(&mut self, s: Section) {
        if s != self.section {
            self.page_at = crate::gui::anim_ms();
        }
        self.section = s;
        self.query.clear();
        self.searching = false;
        self.pick = 0;
        self.scroll = 0;
        self.hot = None;
        self.focus = None;
        if s == Section::Privacy {
            self.privacy = privacy_apps();
            self.privacy_view = None;
        }
        if s == Section::Wifi {
            crate::net::wifi::scan();
            self.asking = None;
            self.refresh_wifi();
        }
    }

    /// Shows the row a search result stands for, lit for a moment.
    fn go(&mut self, s: Section, label: &str) {
        self.open(s);
        self.flash = Some((String::from(label), crate::time::uptime_ms() + FLASH_MS));
        self.reveal = true;
    }

    /// The search result the keyboard is on: its section and label.
    fn picked(&self) -> Option<(Section, String)> {
        self.results().into_iter().flat_map(|c| c.rows).nth(self.pick).and_then(|r| match r.ctl {
            Ctl::Go(s, label) => Some((s, label)),
            _ => None,
        })
    }

    fn set_volume(v: i32) {
        crate::gui::change_volume(v.clamp(0, 100) as u32);
    }

    fn save_password(&mut self) {
        let removing = self.password.is_empty();
        if removing && !settings::has_password() {
            self.editing_password = true; // nothing to remove: type one
            return;
        }
        settings::set_password(&self.password);
        self.password.clear();
        self.editing_password = false;
        self.note = (L_PASSWORD, if removing { "Password tolta" } else { "Password impostata" });
    }

    fn save_device(&mut self) {
        if let Some(problem) = crate::host::problem(&self.device) {
            self.note = (L_DEVICE, problem);
            return;
        }
        let device = self.device.clone();
        settings::update(|s| s.device_name = device);
        self.editing_device = false;
        self.note = (L_DEVICE, "Nome salvato");
    }

    fn save_name(&mut self) {
        let name = String::from(self.name.trim());
        settings::update(|s| s.name = name);
        self.editing = false;
        self.note = (L_NAME, "Nome salvato");
    }

    /// A click on part `k` of the control of placed row `p`, at `ax`.
    fn act(&mut self, p: &Placed, k: usize, ax: i32) -> Action {
        match &p.row.ctl {
            Ctl::Name => {
                if k == 0 {
                    self.editing = true;
                } else {
                    self.save_name();
                }
            }
            Ctl::Device => {
                if k == 0 {
                    self.editing_device = true;
                } else {
                    self.save_device();
                }
            }
            Ctl::Password => {
                if k == 0 {
                    self.editing_password = true;
                } else {
                    // "Togli" with an empty field removes the password.
                    self.save_password();
                }
            }
            Ctl::Setup => {
                settings::update(|s| s.setup_done = false);
                self.note = (L_SETUP, "Al prossimo avvio");
            }
            Ctl::Wallpapers => {
                settings::update(|s| s.wallpaper = String::from(res::WALLPAPERS[k].0));
                return Action::Wallpaper;
            }
            // Every window is drawn again in the new colour.
            Ctl::Accent => {
                settings::update(|s| s.accent = ACCENTS[k].0);
                return Action::Wallpaper;
            }
            Ctl::Monitors | Ctl::Swap | Ctl::Mirror => {
                let mut order = crate::dev::display::order();
                let (_, chosen, mirror) = crate::gui::monitor_choice();
                let primary = crate::gui::monitors().get(crate::gui::primary()).map(|m| m.0).or(chosen).unwrap_or(0);
                match &p.row.ctl {
                    Ctl::Monitors => {
                        let Some(&(output, _)) = monitor_tiles(p.ctl_r).get(k) else { return Action::None };
                        self.arrange(order, output, mirror, L_MONITORS, "Monitor principale cambiato");
                    }
                    Ctl::Swap => {
                        order.rotate_right(1);
                        self.arrange(order, primary, mirror, L_SWAP, "Monitor scambiati");
                    }
                    _ => self.arrange(order, primary, !mirror, L_MIRROR, if mirror { "Monitor affiancati" } else { "Monitor duplicati" }),
                }
            }
            Ctl::Modes => {
                if crate::gui::change_resolution(self.modes[k]).is_err() {
                    self.note = (L_MODES, "Risoluzione non disponibile");
                }
            }
            Ctl::Scale => {
                if sizes().get(k).is_none_or(|&c| crate::gui::change_scale(c).is_err()) {
                    self.note = (L_SCALE, "Dimensione non disponibile");
                }
            }
            Ctl::Volume => {
                self.sliding = true;
                Self::set_volume((ui::slider_value(volume_bar(p.ctl_r), ax) / 10) as i32);
            }
            Ctl::Test => {
                let _ = crate::dev::audio::play(crate::dev::audio::tone(660, 300));
                return Action::None;
            }
            Ctl::Chime => settings::update(|s| s.startup_sound = !s.startup_sound),
            // Every window is drawn again in the new colours.
            Ctl::Contrast => {
                settings::update(|s| s.contrast = !s.contrast);
                return Action::Wallpaper;
            }
            Ctl::Lens => {
                crate::gui::magnifier::set(if k == 0 { 0 } else { k as u32 + 1 });
            }
            Ctl::OpenKind(i) => {
                let kind = &super::defaults::KINDS[*i];
                if let Some((id, _)) = kind.apps.get(k) {
                    super::defaults::choose(kind, id);
                }
            }
            Ctl::Osk => return Action::Open("osk"),
            // The same as Info sistema's button.
            Ctl::SysUpdate => {
                use crate::update::State;
                match crate::update::state() {
                    State::Available(_) => crate::update::install_in_background(),
                    State::Staged(_) => crate::acpi::reboot(),
                    State::Checking | State::Downloading { .. } | State::Installing { .. } => {}
                    _ => crate::update::check(false),
                }
            }
            Ctl::AppUpdates => return Action::Open("store"),
            Ctl::Output(i, _) => {
                crate::dev::audio::choose(*i);
            }
            Ctl::AutoTime => settings::update(|s| s.auto_time = !s.auto_time),
            Ctl::IpAuto => {
                if settings::get().ip_manual.is_empty() && self.editing_ip.is_none() {
                    // By hand: the fields start from the address in use.
                    self.ip_fields = ip_fields_now();
                    self.editing_ip = Some(0);
                } else {
                    settings::update(|s| s.ip_manual.clear());
                    self.editing_ip = None;
                    self.note = (L_IP, "Di nuovo dal router");
                }
            }
            Ctl::IpField(n) => {
                if k == 0 {
                    self.editing_ip = Some(*n);
                } else {
                    self.editing_ip = Some(*n);
                    self.save_ip();
                }
            }
            Ctl::RtcUtc => settings::update(|s| s.rtc_utc = !s.rtc_utc),
            Ctl::Zones => {
                let Some(&(name, _, _)) = crate::tz::ZONES.get(k) else { return Action::None };
                settings::update(|s| s.timezone = String::from(name));
                self.note = (L_ZONE, "Fuso orario cambiato");
            }
            // The desktop sees the change at its next tick.
            Ctl::Fluidity => {
                let _ = crate::gui::set_fluidity(crate::gui::pace::CHOICES[k.min(crate::gui::pace::CHOICES.len() - 1)]);
            }
            // Every window is drawn again in the new language.
            Ctl::Language => {
                settings::update(|s| s.language = justlang::Lang::ALL[k.min(justlang::Lang::ALL.len() - 1)]);
                self.note = (L_LANG, "Lingua cambiata");
                return Action::Wallpaper;
            }
            Ctl::Layout => {
                settings::update(|s| s.layout = LAYOUTS[k].0);
                self.note = (L_LAYOUT, "Tastiera cambiata");
            }
            Ctl::LockAfter => settings::update(|s| s.lock_after = LOCK_AFTER[k].0),
            Ctl::Bar => settings::update(|s| s.bar_autohide = k == 1),
            // Every window is drawn again in the new theme.
            Ctl::Theme => {
                settings::update(|s| {
                    s.light = k == 1;
                    s.auto_theme = k == 2;
                });
                return Action::Wallpaper;
            }
            Ctl::Forget(i) => {
                if let Some(g) = self.privacy.get(*i) {
                    crate::sandbox::forget(&g.id);
                }
                self.privacy = privacy_apps();
            }
            Ctl::Perm(i, j) => {
                // On is "Consenti"; off is denied for good, without
                // questions, until it is switched on again.
                if let Some(g) = self.privacy.get(*i) {
                    if let Some((perm, answer)) = g.perms.get(*j) {
                        let next = if *answer == Some(Answer::Allow) { Answer::Deny } else { Answer::Allow };
                        crate::sandbox::set(&g.id, &g.name, perm, Some(next));
                    }
                }
                self.privacy = privacy_apps();
            }
            Ctl::PermView(perm) => {
                self.privacy_view = Some(perm.clone());
                self.scroll = 0;
                self.hot = None;
            }
            Ctl::Back => {
                self.privacy_view = None;
                self.scroll = 0;
                self.hot = None;
            }
            Ctl::BtPower => {
                let on = crate::bt::adapter().is_some_and(|a| a.2);
                bt_start(if on { "Spengo…" } else { "Accendo…" }, move || {
                    crate::bt::set_powered(!on);
                    Ok(String::from(if on { "Bluetooth spento" } else { "Bluetooth acceso" }))
                });
            }
            Ctl::BtScan => bt_start("Cerco…", || {
                let n = crate::bt::scan(8)?;
                Ok(match n {
                    0 => String::from("Nessun dispositivo trovato"),
                    1 => String::from("Trovato un dispositivo"),
                    n => format!("Trovati {n} dispositivi"),
                })
            }),
            Ctl::BtDevice(addr, paired, connected) => {
                let Some(a) = crate::bt::parse_addr(addr) else { return Action::None };
                let addr = addr.clone();
                match (*paired, *connected, k) {
                    (false, _, _) => bt_start("Associo…", move || crate::bt::pair(&addr).map(|()| String::from("Associato e collegato"))),
                    (true, false, 0) => bt_start("Collego…", move || crate::bt::connect(&a).map(|()| String::from("Collegato"))),
                    (true, true, 0) => bt_start("Scollego…", move || {
                        crate::bt::disconnect(&a);
                        Ok(String::from("Scollegato"))
                    }),
                    _ => bt_start("Dimentico…", move || {
                        crate::bt::forget(&a);
                        Ok(String::from("Dimenticato: per usarlo di nuovo va associato"))
                    }),
                }
            }
            Ctl::WifiState => {
                let connected = self.wifi.as_ref().is_some_and(|s| s.state != justwifi::sta::State::Idle);
                if connected {
                    crate::net::wifi::disconnect();
                } else {
                    crate::net::wifi::resume_auto();
                    crate::net::wifi::scan();
                }
                self.refresh_wifi();
            }
            Ctl::Net(i) => {
                let i = *i;
                self.join(i, None);
            }
            Ctl::NetUser => {
                self.editing_user = true;
            }
            Ctl::NetPassword => {
                if k == 0 {
                    self.editing_net = true;
                } else if let Some(i) = self.asking {
                    let pw = self.net_password.clone();
                    self.join(i, Some(pw));
                }
            }
            Ctl::Known(i) => {
                if let Some(name) = self.known.get(*i).cloned() {
                    crate::net::wifi::forget(&name);
                }
                self.refresh_wifi();
            }
            Ctl::Info(_) | Ctl::Text | Ctl::Go(..) => {}
        }
        Action::Redraw
    }
}

/// The width of a network's signal.
const BARS_W: i32 = 26;

/// A network's signal: four bars, `bars` of them lit.
fn draw_bars(c: &mut Canvas, r: Rect, bars: u8) {
    let w = (r.w - 3 * 2) / 4;
    for k in 0..4 {
        let h = r.h * (k + 1) / 4;
        let b = Rect::new(r.x + k * (w + 2), r.bottom() - h, w, h);
        c.fill_round(b, 1, if (k as u8) < bars { ui::text() } else { ui::text_faint() });
    }
}

impl App for Prefs {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        let sections = SECTIONS.iter().map(|s| m::command(s.name(), s.icon())).collect();
        alloc::vec![
            m::Menu::new("Vista", sections),
            m::Menu::new(
                "Modifica",
                alloc::vec![
                    m::item("Cerca", "search", m::ctrl(K::Char('f'))),
                    m::line(),
                    m::item("Sezione precedente", "chevron-up", m::ctrl(K::Up)),
                    m::item("Sezione successiva", "chevron-down", m::ctrl(K::Down))
                ]
            )
        ]
    }

    fn command(&mut self, menu: usize, item: usize) -> Action {
        if menu == 0 {
            if let Some(&s) = SECTIONS.get(item) {
                self.open(s);
                return Action::Redraw;
            }
        }
        Action::None
    }

    fn title(&self) -> String {
        String::from("Impostazioni")
    }

    fn icon(&self) -> &str {
        "settings"
    }

    fn kind(&self) -> &'static str {
        "settings"
    }

    fn size(&self) -> (i32, i32) {
        (940, 620)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        self.last = area;
        self.draw_sidebar(c, area);
        let main = Self::main(area);
        let mut page = self.page(area);
        self.view_h = main.h;
        self.max_scroll = (page.height - main.h).max(0);
        let mut scroll = self.scroll.clamp(0, self.max_scroll);
        if self.reveal {
            // Scroll to the row a search led to, when it is out of sight.
            self.reveal = false;
            let label = self.flash.as_ref().map(|(l, _)| l.as_str()).unwrap_or("");
            if let Some(p) = page.rows.iter().find(|p| p.row.label == label) {
                if p.r.bottom() > main.bottom() - 16 {
                    scroll = (p.r.y - main.y - 90).clamp(0, self.max_scroll);
                }
            }
        }
        if scroll != self.scroll {
            self.scroll = scroll;
            page = self.page(area);
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&main.grow(-1)));
        let veil = ui::page_veil(c, main, self.page_at);
        let (bh, _) = text::metrics(Font::Body);
        let title = text::fit(Font::Display, &page.title, page.w);
        text::draw(c, Font::Display, page.x + 2, page.title_y, &title, ui::text());
        for (k, line) in page.intro.iter().enumerate() {
            text::draw(c, Font::Body, page.x + 2, page.intro_y + k as i32 * (bh + 3), line, ui::text_dim());
        }
        if page.rows.is_empty() && !self.query.trim().is_empty() {
            text::draw(c, Font::Body, page.x + 2, page.intro_y + 6, "Nessuna impostazione trovata.", ui::text_dim());
        }
        let k = ui::kit();
        for (r, head) in &page.cards {
            if let Some(s) = head {
                // A search result's section above its rows, as just UI's
                // section titles: its symbol and its name in capitals.
                let y = r.y - HEAD_H + 4;
                k.icon(c, s.icon(), 16, r.x + 4, y, ui::text_dim());
                k.caps(c, Font::Caps, r.x + 28, y + 2, s.name(), 1, ui::text_dim());
            }
        }
        let searching = !self.query.trim().is_empty();
        for (i, p) in page.rows.iter().enumerate() {
            if p.r.bottom() < main.y || p.r.y > main.bottom() {
                continue;
            }
            // A list row: white 3.5 % with a thin line; lit after a search
            // led to it, lighter under the pointer when it opens something.
            let lit = if searching { i == self.pick } else { self.flash.as_ref().is_some_and(|(l, _)| *l == p.row.label) };
            let opens = matches!(p.row.ctl, Ctl::Go(..) | Ctl::PermView(_));
            let hover = opens && (self.hot == Some(Target::Result(i)) || self.hot == Some(Target::Ctl(i, 0)));
            k.row_box(c, p.r, p.radii, hover, lit);
            c.sheen_round(p.r, p.radii[0].min(p.radii[1]), 1, ui::fg(0x0F));
            self.draw_label(c, p);
            self.draw_ctl(c, i, p);
        }
        // The control Tab chose: a ring around it.
        if let Some((fi, fk)) = self.focus.filter(|_| focused) {
            if let Some(p) = page.rows.get(fi) {
                let r = if matches!(p.row.ctl, Ctl::Go(..)) { Some(p.r) } else { self.parts(p).get(fk).copied() };
                if let Some(r) = r {
                    let r = r.grow(3);
                    c.stroke_round(r, (r.h / 2).min(16), 2, ui::accent());
                }
            }
        }
        if self.max_scroll > 0 {
            // Where the view is in the page.
            let track = main.h - 24;
            let h = (track * main.h / page.height.max(1)).max(28);
            let y = main.y + 12 + (track - h) * self.scroll / self.max_scroll;
            c.fill_round(Rect::new(main.right() - 9, y, 4, h), 2, ui::text_faint());
        }
        ui::page_unveil(c, main, veil, self.page_at);
        c.set_clip(saved);
    }

    fn press(&mut self, x: i32, y: i32, _double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        let page = self.page(area);
        let target = self.hit(&page, area, ax, ay);
        self.note = ("", "");
        self.flash = None;
        self.focus = None;
        // A click anywhere else leaves the fields.
        self.editing = false;
        self.editing_device = false;
        self.editing_password = false;
        self.editing_net = false;
        self.editing_user = false;
        self.editing_ip = None;
        self.searching = false;
        match target {
            None => Action::Redraw,
            Some(Target::Search) => {
                self.searching = true;
                Action::Redraw
            }
            Some(Target::Side(s)) => {
                self.open(s);
                Action::Redraw
            }
            Some(Target::Result(i)) => {
                if let Ctl::Go(s, label) = &page.rows[i].row.ctl {
                    self.go(*s, label);
                }
                Action::Redraw
            }
            Some(Target::Ctl(i, k)) => self.act(&page.rows[i], k, ax),
        }
    }

    fn drag(&mut self, x: i32, _y: i32, area: Rect) -> bool {
        if self.sliding {
            let page = self.page(area);
            if let Some(p) = page.rows.iter().find(|p| p.row.ctl == Ctl::Volume) {
                Self::set_volume((ui::slider_value(volume_bar(p.ctl_r), area.x + x) / 10) as i32);
            }
        }
        self.sliding
    }

    fn release(&mut self, _area: Rect) -> Action {
        self.sliding = false;
        Action::None
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let t = at.and_then(|(x, y)| {
            let page = self.page(area);
            let t = self.hit(&page, area, area.x + x, area.y + y)?;
            // Only what lights up under the pointer.
            let lights = match t {
                Target::Side(_) | Target::Result(_) => true,
                Target::Ctl(i, k) => match page.rows[i].row.ctl {
                    Ctl::Name | Ctl::Device | Ctl::Password | Ctl::NetPassword | Ctl::IpField(_) => k == 1,
                    Ctl::WifiState | Ctl::Net(_) | Ctl::Known(_) => true,
                    Ctl::Setup
                    | Ctl::Test
                    | Ctl::Output(..)
                    | Ctl::Forget(_)
                    | Ctl::Modes
                    | Ctl::Zones
                    | Ctl::Swap
                    | Ctl::Monitors
                    | Ctl::Back
                    | Ctl::PermView(_) => true,
                    Ctl::BtScan | Ctl::BtDevice(..) => true,
                    _ => false,
                },
                Target::Search => false,
            };
            lights.then_some(t)
        });
        let changed = t != self.hot;
        self.hot = t;
        changed
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let old = self.scroll;
        self.scroll = (self.scroll + lines * 40).clamp(0, self.max_scroll);
        old != self.scroll
    }

    fn tick(&mut self) -> bool {
        // Opened again from somewhere that wants a section shown.
        if let Some(s) = take_requested() {
            self.open(s);
            return true;
        }
        // A page coming in; and once more when it is in.
        if self.page_at != 0 {
            if !ui::page_moving(self.page_at) {
                self.page_at = 0;
            }
            return true;
        }
        if self.section == Section::Bluetooth || self.section == Section::Sound {
            let now = bt_snapshot();
            if now != self.bt_seen {
                self.bt_seen = now;
                return true;
            }
        }
        if self.flash.as_ref().is_some_and(|(_, until)| crate::time::uptime_ms() >= *until) {
            self.flash = None;
            return true;
        }
        // Aggiornamenti follows the search, the download, the install.
        if self.section == Section::Updates {
            let now = crate::update::state();
            if self.update_seen.as_ref() != Some(&now) {
                self.update_seen = Some(now);
                return true;
            }
        }
        // Wi-Fi: networks come and go, a connection is made.
        if self.section == Section::Wifi && crate::time::uptime_ms() >= self.wifi_seen + 700 {
            return self.refresh_wifi();
        }
        false
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        if self.editing_user {
            match ev.key {
                Key::Enter | Key::Tab => {
                    self.editing_user = false;
                    self.editing_net = true;
                }
                Key::Escape => {
                    self.net_user.clear();
                    self.net_password.clear();
                    self.editing_user = false;
                    self.asking = None;
                }
                _ => {
                    ui::edit_text(&mut self.net_user, &ev, 128);
                }
            }
            return Action::Redraw;
        }
        if self.editing_net {
            match ev.key {
                Key::Enter => {
                    if let Some(i) = self.asking {
                        let pw = self.net_password.clone();
                        self.join(i, Some(pw));
                    }
                }
                Key::Escape => {
                    self.net_password.clear();
                    self.editing_net = false;
                    self.asking = None;
                }
                _ => {
                    ui::edit_text(&mut self.net_password, &ev, 63);
                }
            }
            return Action::Redraw;
        }
        if let Some(n) = self.editing_ip {
            match ev.key {
                Key::Enter => self.save_ip(),
                Key::Escape => {
                    self.ip_fields = ip_fields_now();
                    self.editing_ip = None;
                }
                Key::Tab => self.editing_ip = Some((n + 1) % 3),
                Key::Char(ch) if !ev.ctrl && !(ch.is_ascii_digit() || ch == '.' || ch == '/') => {}
                _ => {
                    ui::edit_text(&mut self.ip_fields[n], &ev, 31);
                }
            }
            return Action::Redraw;
        }
        if self.editing_password {
            match ev.key {
                Key::Enter => self.save_password(),
                Key::Escape => {
                    self.password.clear();
                    self.editing_password = false;
                }
                _ => {
                    ui::edit_text(&mut self.password, &ev, 64);
                }
            }
            return Action::Redraw;
        }
        if self.editing_device {
            match ev.key {
                Key::Enter => self.save_device(),
                Key::Escape => {
                    self.device = crate::host::name();
                    self.editing_device = false;
                }
                Key::Backspace => {
                    self.device.pop();
                }
                Key::Char(ch) if !ev.ctrl && self.device.len() < crate::host::MAX => {
                    if let Some(ch) = crate::host::name_char(ch) {
                        self.device.push(ch);
                    }
                }
                _ => {}
            }
            return Action::Redraw;
        }
        if self.editing {
            match ev.key {
                Key::Enter => self.save_name(),
                Key::Escape => {
                    self.name = settings::get().name;
                    self.editing = false;
                }
                _ => {
                    ui::edit_text(&mut self.name, &ev, 32);
                }
            }
            return Action::Redraw;
        }
        let searching = !self.query.trim().is_empty();
        // Ctrl+F searches; Ctrl+↑↓ change the section whatever is chosen.
        if ev.ctrl {
            match ev.key {
                Key::Char('f' | 'F') => {
                    self.searching = true;
                    self.focus = None;
                    return Action::Redraw;
                }
                Key::Up | Key::Down => {
                    let i = SECTIONS.iter().position(|s| *s == self.section).unwrap_or(0);
                    let j = if ev.key == Key::Up { i.saturating_sub(1) } else { (i + 1).min(SECTIONS.len() - 1) };
                    if i != j {
                        self.open(SECTIONS[j]);
                    }
                    return Action::Redraw;
                }
                _ => {}
            }
        }
        // Tab goes through the controls; with one chosen the arrows move
        // among them, Invio and Spazio press it, ←→ slide the volume.
        if ev.key == Key::Tab && !searching {
            self.searching = false;
            return if self.move_focus(if ev.shift { -1 } else { 1 }, false) { Action::Redraw } else { Action::None };
        }
        if let Some((fi, _)) = self.focus.filter(|_| !searching) {
            let volume = self.page(self.last).rows.get(fi).is_some_and(|p| p.row.ctl == Ctl::Volume);
            match ev.key {
                Key::Escape => {
                    self.focus = None;
                    return Action::Redraw;
                }
                Key::Enter | Key::Char(' ') => return self.press_focus(),
                Key::Left | Key::Right if volume => {
                    let d = if ev.key == Key::Left { -5 } else { 5 };
                    Self::set_volume(crate::dev::audio::volume() as i32 + d);
                    return Action::Redraw;
                }
                Key::Left | Key::Right => {
                    let d = if ev.key == Key::Left { -1 } else { 1 };
                    self.move_focus(d, false);
                    return Action::Redraw;
                }
                Key::Up | Key::Down => {
                    let d = if ev.key == Key::Up { -1 } else { 1 };
                    self.move_focus(d, true);
                    return Action::Redraw;
                }
                _ => {}
            }
        }
        match ev.key {
            Key::Escape if self.searching || !self.query.is_empty() => {
                self.query.clear();
                self.searching = false;
                self.pick = 0;
                self.scroll = 0;
            }
            Key::Up | Key::Down if searching => {
                let n = self.results().iter().map(|c| c.rows.len()).sum::<usize>();
                self.pick = if ev.key == Key::Up { self.pick.saturating_sub(1) } else { (self.pick + 1).min(n.saturating_sub(1)) };
            }
            Key::Up | Key::Down => {
                let i = SECTIONS.iter().position(|s| *s == self.section).unwrap_or(0);
                let j = if ev.key == Key::Up { i.saturating_sub(1) } else { (i + 1).min(SECTIONS.len() - 1) };
                if i == j {
                    return Action::None;
                }
                self.open(SECTIONS[j]);
            }
            Key::Enter if searching => match self.picked() {
                Some((s, label)) => self.go(s, &label),
                None => return Action::None,
            },
            Key::PageUp | Key::PageDown => {
                let step = (self.view_h - 60).max(40);
                let d = if ev.key == Key::PageUp { -step } else { step };
                let old = self.scroll;
                self.scroll = (self.scroll + d).clamp(0, self.max_scroll);
                if old == self.scroll {
                    return Action::None;
                }
            }
            Key::Backspace if self.searching => {
                self.query.pop();
                self.pick = 0;
                self.scroll = 0;
            }
            // Typing with nothing else to type into searches.
            Key::Char(ch) if !ev.ctrl && !ev.alt && !ch.is_control() && self.query.chars().count() < 40 => {
                self.searching = true;
                self.query.push(ch);
                self.pick = 0;
                self.scroll = 0;
            }
            _ => return Action::None,
        }
        Action::Redraw
    }
}
