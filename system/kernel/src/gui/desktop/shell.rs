//! The dynamic bar (docs/design/dynamic-bar): one surface at the bottom of
//! the primary monitor. At rest it is the dock (the justOS mark, the apps,
//! the song playing, the status with the battery round it); in place it
//! becomes the launchpad's search, the lock screen's keypad, the control
//! centre with its Wi-Fi and Bluetooth pages, the volume and the
//! brightness, a notification, the music player, the power questions and
//! the charge. Its states, shapes and timers are `justshell::bar`'s; this
//! draws them and routes the input to them.
//!
//! Each state has a view of its own size, anchored at the bar's bottom
//! middle and clipped by the bar while it changes shape; the view going out
//! fades, the one coming in fades in and grows from 97% (drawn into a layer
//! then, at rest straight onto the screen).

use super::*;
use crate::gui::apps::prompt;
use crate::gui::icons;
use crate::sandbox::Choice;
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicU32, Ordering};
use justgfx::gfx::even;
use justshell::anim::{Drop, Tween, DROP_MS, EASE, LINEAR, SPRING};
use justshell::bar::{self as jbar, Bar, BarState, Geometry, ViewFade, CHARGE_MS, DOWNLOAD_MS, HUD_MS, NOTIFY_MS, SILENT_MS};
use justshell::launchpad;
use justshell::round;
use justshell::wm::Fullscreen;
use justwifi::frame::Security;
use justwifi::sta::State as WifiState;

// just UI's colours: text at full, .71 and .63 white; fills of .07 and
// .11 white; lines of .12 white; the brand violet, its green and red;
// glass of rgba(16,18,26,.82) over the blurred wallpaper (as clear as
// the text on it allows: `justkit::color`).

/// The bar's colours: just UI's dark ones, turned over where the light
/// theme reaches (the dock and the bar, when it is chosen: see
/// `justkit::color::themed`). The lock screen and the launchpad, over the
/// wallpaper, stay dark.
pub(super) mod th {
    use justkit::color::{self, light};

    /// One of a (dark, light) pair.
    #[inline]
    fn pick(c: (u32, u32)) -> u32 {
        if light() {
            c.1
        } else {
            c.0
        }
    }

    /// A white at alpha `a` in the dark theme; black (a little weaker) in
    /// the light.
    #[inline]
    fn fg(dark: u32) -> u32 {
        if light() {
            let a = dark >> 24;
            if a == 0xFF {
                0xFF1D_1D1F
            } else {
                (a * 3 / 4) << 24
            }
        } else {
            dark
        }
    }

    /// A dark well in the glass (black at alpha `a`); a faint grey one in
    /// the light.
    #[inline]
    pub fn well(dark: u32) -> u32 {
        if light() {
            ((dark >> 24) / 5) << 24
        } else {
            dark
        }
    }
    /// Any of just UI's whites, turned over as the others are.
    #[inline]
    pub fn w(dark: u32) -> u32 {
        fg(dark)
    }
    /// Text and icons.
    #[inline]
    pub fn white() -> u32 {
        fg(0xFFFF_FFFF)
    }
    /// Secondary text.
    #[inline]
    pub fn t2() -> u32 {
        pick(color::BAR_TEXT_2)
    }
    /// Faint text.
    #[inline]
    pub fn t3() -> u32 {
        pick(color::BAR_TEXT_3)
    }
    /// A surface on the glass.
    #[inline]
    pub fn fill() -> u32 {
        fg(0x12FF_FFFF)
    }
    /// A surface under the pointer.
    #[inline]
    pub fn fill_h() -> u32 {
        fg(0x1CFF_FFFF)
    }
    /// The glass's edge.
    #[inline]
    pub fn line() -> u32 {
        fg(0x1FFF_FFFF)
    }
    /// A separator.
    #[inline]
    pub fn sep() -> u32 {
        fg(0x29FF_FFFF)
    }
    /// A track (a ring, a slider) under its value.
    #[inline]
    pub fn track() -> u32 {
        fg(0x26FF_FFFF)
    }
    /// What goes on a white pill (black), or on a black one (white).
    #[inline]
    pub fn ink() -> u32 {
        if light() {
            0xFFFF_FFFF
        } else {
            0xFF00_0000
        }
    }
    /// The bar's glass over the blurred wallpaper.
    #[inline]
    pub fn glass() -> u32 {
        pick(color::BAR_GLASS)
    }
    /// The bar's glass over a window (no blur there).
    #[inline]
    pub fn glass_solid() -> u32 {
        if light() {
            0xEBF4_F4F7
        } else {
            0xE610_121A
        }
    }
}

const BRAND: u32 = 0xFF86_52FF;
const GREEN: u32 = 0xFF4A_DE80;
/// The charge's green (iOS's).
const CHARGE_GREEN: u32 = 0xFF30_D158;
const RED: u32 = 0xFFF8_7171;
/// Red as just UI's danger: a soft fill and its text.
const RED_SOFT: u32 = 0x29FF_453A;
const RED_TEXT: u32 = 0xFFFF_6B61;
/// A paused program (App Freeze): ice blue.
const FREEZE_BLUE: u32 = 0xFF64_D2FF;
/// The programs the "Attività" page shows, and its buttons' width.
const APPS_ROWS: usize = 4;
const APPS_BTN_W: i32 = 112;
/// The clipboard's view: its size, the rows it shows, their height.
const CLIP_W: i32 = 520;
const CLIP_H: i32 = 404;
const CLIP_ROWS: usize = 5;
const CLIP_ROW_H: i32 = 46;
const CLIP_FIELD: Rect = Rect::new(12, 64, CLIP_W - 24, 40);
/// The Drop Zone's view: its size and its three tiles.
const DROP_W: i32 = 560;
const DROP_H: i32 = 116;
/// justOS's orange (the Just button, the notification's countdown).
const ORANGE: u32 = 0xFFFF_5A14;
/// rgba(16,18,26,.68) over the blurred wallpaper.
/// Over a window (which the blurred wallpaper does not hold): the opaque
/// fallback, rgba(16,18,26,.9).
/// The music player: the accent at 20% over rgba(16,16,20,.8).
const GLASS_MUSIC: u32 = 0xD629_1D43;
const DARK: u32 = 0xFF0B_0B0F;
/// The desktop under the control centre, the player, the power question.
const DIM: u32 = 0x3800_0000;
/// The launchpad's veil over the blurred wallpaper.
const LP_VEIL: u32 = 0x4D0C_0C10;
const VOLUME_STEP: u32 = 6;
/// The justOS symbol at boot.
const MARK_H: i32 = 44;
/// The volume before muting, to unmute to.
static UNMUTE: AtomicU32 = AtomicU32::new(50);

const PIN_OK_MS: u64 = 600;
/// Unlocking with no key for this long goes back to the lock screen.
const UNLOCK_IDLE_MS: u64 = 30_000;
/// The field of the unlocking bar, in its view's units.
const UNLOCK_FIELD_X: i32 = 168;
const UNLOCK_FIELD_W: i32 = 322;
const PIN_BAD_MS: u64 = 550;
const POWER_OFF_MS: u64 = 1600;
const RESTART_MS: u64 = 1500;
/// How long the dark screen stays before the machine goes.
const LAST_MS: u64 = 800;
/// The pairs of colours of a song's picture (chosen by its title).
const ARTS: [(u32, u32); 6] = [
    (0xFFFF_7A59, 0xFF8C_52FF),
    (0xFF34_C7A9, 0xFF2B_59C3),
    (0xFFFF_C247, 0xFFFF_5A1F),
    (0xFFC7_A8FF, 0xFF3E_1C9C),
    (0xFF5A_C8FA, 0xFF34_C759),
    (0xFFFF_6B9A, 0xFF6D_3FE0),
];

/// The mini notification starts back into the bar this long after it
/// came (it is in again at NOTIFY_MS).
const NOTE_STAY_MS: u32 = NOTIFY_MS - DROP_MS;
/// The mini notification over the dock: its height, the app's icon in it
/// (8 from the edge: its corner is the icon's 7 plus 8), its widest.
const PILL_H: i32 = 44;
const PILL_PAD: i32 = 8;
const PILL_ICON: i32 = 28;
const PILL_R: i32 = 15;
const PILL_MAX_W: i32 = 380;
/// How much the dock and what leaves it (the pill, the capsule) give, in
/// units: closer than about half of it, a neck of glass joins them.
const GOO: f32 = 18.0;

/// The dock: tiles of 50 with the icons' own corner (215 of 824: 13), 9
/// from the dock's edge, whose corner is that plus 9 (see `jbar::DOCK_R`).
const TILE: i32 = 50;
const TILE_R: i32 = 13;
const DOCK_PAD: i32 = 9;
const TILE_GAP: i32 = 10;
/// Round the lines between the Just button, the apps and the status.
const SEP_GAP: i32 = 12;
/// The status button: a wide squircle as tall as the tiles, with the
/// battery round its edge.
const STATUS_W: i32 = 96;
const RING_W: i32 = 3;
/// The lines between the dock's groups, white at 16%.
/// The rings' track, white at 15%.
/// The control centre: 712 x 316, 12 inside, boxes 6 apart, their corners
/// 16 at the panel's corners (its 28 less the 12) and 8 elsewhere.
const CC_H: i32 = 316;
const CC_PAD: i32 = 12;
const CC_GAP: i32 = 6;
const CC_OUT: i32 = 16;
const CC_IN: i32 = 8;
/// Its columns and rows: (start, size).
/// A segment of the group that swaps the control centre's pages.
const TAB_W: i32 = 124;
/// The notification centre: rows of this height, three at a time.
const NOTE_ROW_H: i32 = 74;
const NOTE_ROWS: usize = 3;
/// Where the list starts: the month takes the control centre's first column.
const NOTE_LIST_X: i32 = 250;
const CC_COLS: [(i32, i32); 4] = [(12, 232), (250, 96), (352, 96), (454, 246)];
const CC_ROWS: [(i32, i32); 3] = [(12, 94), (112, 92), (210, 94)];
/// The full notification: the icon 21 from the edge (the bar's 34 is its
/// 13 plus 21), the countdown with its X on the right.
const NOTE_ICON: Rect = Rect { x: 21, y: 21, w: 50, h: 50 };
const NOTE_CLOSE: Rect = Rect { x: 490 - 21 - 34, y: 29, w: 34, h: 34 };
/// The player (520 x 200, 16 inside): the cover, the heart and the cast
/// buttons, the position, the volume.
const MUSIC_COVER: Rect = Rect { x: 16, y: 16, w: 84, h: 84 };
const MUSIC_LIKE: Rect = Rect { x: 520 - 16 - 34 - 8 - 34, y: 41, w: 34, h: 34 };
const MUSIC_CAST: Rect = Rect { x: 520 - 16 - 34, y: 41, w: 34, h: 34 };
const MUSIC_SEEK: Rect = Rect { x: 16 + 40, y: 120, w: 520 - 32 - 80, h: 5 };
const MUSIC_BTN_H: i32 = 44;
const MUSIC_BTN_Y: i32 = 200 - 16 - 44;
const MUSIC_VOL: Rect = Rect { x: 16 + 278 + 14 + 26, y: 200 - 16 - 22 - 2, w: 520 - 16 - (16 + 278 + 14 + 26), h: 4 };
/// The capsule's joined buttons: pause (a pill) and skip.
const CAP_BTN_H: i32 = 36;
const CAP_PLAY_W: i32 = 46;
const CAP_NEXT_W: i32 = 38;

fn ms() -> u64 {
    crate::gui::anim_ms()
}

/// What a drop holds coming into focus (`a` 0..1): out of focus by up to
/// 6 units while it is not all there.
fn focus(layer: &mut Canvas, a: f32) {
    let blur = round((1.0 - a.clamp(0.0, 1.0)) * 6.0);
    if blur >= 1 {
        layer.blur(blur);
    }
}

fn at(o: (i32, i32), r: Rect) -> Rect {
    r.offset(o.0, o.1)
}

/// `c` with its alpha times `a`/255.
fn fade(c: u32, a: u32) -> u32 {
    ((((c >> 24) * a.min(255)) / 255) << 24) | (c & 0xFF_FFFF)
}

fn mmss(s: u32) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// "AR" for "Alex Rossi".
fn initials(name: &str) -> String {
    let mut s: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    if s.is_empty() {
        s.push('?');
    }
    s.to_uppercase()
}

fn art_of(title: &str) -> (u32, u32) {
    let h = title.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    ARTS[h as usize % ARTS.len()]
}

fn vol_icon(v: u32) -> &'static str {
    match v {
        0 => "vol-mute",
        1..=49 => "vol-low",
        _ => "vol",
    }
}

/// The network's symbol (the Wi-Fi's strength, or a cable), and whether
/// there is a connection.
fn wifi_icon() -> (&'static str, bool) {
    match crate::net::wifi::status() {
        Some(s) if s.state == WifiState::Connected => {
            let icon = if s.rssi > -60 {
                "wifi"
            } else if s.rssi > -72 {
                "wifi-mid"
            } else {
                "wifi-low"
            };
            (icon, true)
        }
        s => match crate::net::wired() {
            Some(w) if w.address.is_some() => ("ethernet", true),
            Some(_) if s.is_none() => ("ethernet", false),
            _ => ("wifi", false),
        },
    }
}

/// Which slider a drag moves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Level {
    Volume,
    Brightness,
    /// The keyboard's backlight (shown when a key changes it).
    Keyboard,
}

/// What can be pressed on the bar (in its view's units) and round it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    Logo,
    App(usize),
    NowPlaying,
    Status,
    /// The arrow that sends the password.
    Submit,
    Field,
    Wifi,
    WifiMore,
    Bt,
    BtMore,
    Quiet,
    Volume,
    Brightness,
    Art,
    Play,
    Next,
    Lock,
    Restart,
    PowerOff,
    Battery,
    /// The battery's arrow: the "Attività" page (the programs, App Freeze).
    AppsMore,
    /// A program's Pausa / Riprendi on the "Attività" page.
    Freeze(usize),
    /// The clipboard's view: a text that matches (pasted), its X, the
    /// button that empties the history.
    Clip(usize),
    ClipDel(usize),
    ClipClear,
    /// One of the Drop Zone's tiles.
    DropAct(usize),
    Account,
    Gear,
    Back,
    Switch,
    Row(usize),
    More,
    Hud,
    Note,
    /// The full notification's countdown with its X.
    NoteClose,
    /// The player's heart and its button to send the sound elsewhere.
    Like,
    Cast,
    /// The player's volume.
    MVol,
    Shuffle,
    Prev,
    MPlay,
    MNext,
    Repeat,
    Seek,
    Cancel,
    Confirm,
    /// A permission's answers, left to right: no, only this time, yes.
    Choice(usize),
    /// An alarm's buttons: postpone (or the timer again), stop.
    Bell(usize),
    /// The control centre's two pages, in the group over it: the controls,
    /// the notifications.
    Tab(usize),
    /// The notification centre: the month (opens Calendar), a
    /// notification's X (newest first), the button that clears them all.
    Month,
    NoteDel(usize),
    ClearAll,
    Cell(usize),
    Found(usize),
    Dot(usize),
    /// The app library: a folder's card (opens it), the open folder's
    /// panel, and round it (closes it).
    Folder(usize),
    FolderBg,
    FolderOut,
    /// The open folder's "on the desktop" button.
    FolderPin,
}

pub(super) struct Note {
    title: String,
    body: String,
    icon: String,
    /// The app it is from ("justOS" when it is not an app's).
    app: String,
}

/// The song loaded in a window (see [`wm::Live::Music`]).
#[derive(Clone, PartialEq)]
pub(super) struct Song {
    id: u32,
    title: String,
    album: String,
    pos: u32,
    len: u32,
    playing: bool,
    shuffle: bool,
    repeat: bool,
}

/// The dock at rest: where its parts are, in the view's units.
pub(super) struct IdleLayout {
    logo: Rect,
    /// The lines after the Just button and before the status.
    seps: [i32; 2],
    apps: Vec<Rect>,
    np: Option<Rect>,
    status: Rect,
    icons: Vec<(&'static str, i32, u32)>,
    /// What the content needs (the bar is never narrower than its shape).
    need: i32,
}

/// The dock's wave, as in ArcBase desktop: the icons near the pointer grow
/// (up to `ZOOM`, over `RANGE` places each side, on a cosine's curve) and push the
/// others apart, the dock widening with them. The wave is reckoned on the
/// places the icons have at rest, so it holds still under the pointer.
const ZOOM: f32 = 1.6;
const RANGE: f32 = 2.6;
/// How fast the wave follows the pointer and how fast it rises and sinks:
/// the time constants, in ms, of an exponential approach (smoother than a
/// fixed animation, and it never jumps when the pointer turns back).
const WAVE_FOLLOW_MS: f32 = 38.0;
const WAVE_RISE_MS: f32 = 70.0;

/// The wave now: the pointer as followed (in the dock's units), where it
/// really is, how high the wave stands (0 to 1) and when this was.
#[derive(Clone, Copy, Default)]
pub(super) struct Wave {
    px: f32,
    target: Option<f32>,
    amount: f32,
    at: u64,
}

/// An icon of the dock as the wave leaves it: its place moved by `shift`
/// and its size times `zoom`.
#[derive(Clone, Copy)]
struct Swell {
    zoom: f32,
    shift: f32,
}

pub(super) struct Shell {
    pub bar: Bar,
    /// The dock's wave (moved on as it is drawn).
    wave: Cell<Wave>,
    /// The dim over the desktop, the launchpad's veil, the dark screen of
    /// the power flow (0..1).
    dim: Tween,
    lp: Tween,
    black: Tween,
    /// Where the bar (and its head) was painted since its area was last
    /// damaged.
    painted: Cell<Rect>,
    /// The views fading in or out, each drawn once for its change of state
    /// (the state, when it changed, the picture), so that a frame of the
    /// fade only scales and blends a picture.
    view_pics: core::cell::RefCell<Vec<(BarState, u64, Canvas)>>,
    /// The control centre was drawn once, unseen, while nothing happened:
    /// the first drawing of its icons and letters is slow, and opening it
    /// the first time stalled.
    warm: bool,
    /// Something moved on the last frame: one more, to paint where it
    /// stopped (a slow frame may have skipped the end).
    busy: bool,
    queue: VecDeque<Note>,
    note: Option<Note>,
    /// When the notification over the bar came (0: none showing)...
    note_at: u64,
    /// ...and when it started back in, sooner than it would (0: it did not).
    note_back: u64,
    /// When the mini pill, clicked, began to fall back into the bar as it
    /// grows into the whole notification (0: it is not), and where it was.
    merge_at: u64,
    merge_from: Drop,
    level: Level,
    /// The volume and the brightness last seen.
    pub levels: (u32, u32),
    pub battery: Option<(u8, bool)>,
    battery_at: u64,
    /// The computer is locked: the bar is the keypad, the windows hide.
    pub locked: bool,
    /// The digits of the PIN (0: a password), the account's name.
    pin_len: u32,
    name: String,
    typed: String,
    wrong_at: u64,
    ok_at: u64,
    /// Unlocking since the last key (back to the lock screen after a while).
    typed_at: u64,
    /// The wallpaper blurred under the password (0 at rest, 1 unlocking).
    veil: Tween,
    /// The notifications there were when the computer locked, the next
    /// event of the calendar and when it was read, and what the lock screen
    /// last showed (notifications, the song).
    seen_notes: usize,
    event: Option<(String, String)>,
    event_at: u64,
    lock_shown: (usize, Option<(u32, bool)>),
    // The launchpad: the query, the apps, the page, the files found.
    query: String,
    entries: Vec<apps::Entry>,
    /// The app library: the folders (name, entries), the apps opened from
    /// the launchpad lately (for "Suggerite"), the folder open, the card it
    /// came out of, how far open (0..1) and its first row shown.
    groups: Vec<(String, Vec<usize>)>,
    recent: Vec<String>,
    folder: Option<usize>,
    folder_from: Rect,
    fold: Tween,
    folder_top: usize,
    /// A folder's card pressed (the folder, where): let go, it opens;
    /// dragged, it goes onto the desktop as a widget.
    card_press: Option<(usize, i32, i32)>,
    /// The folder whose menu is open (a right click on its card).
    menu_folder: Option<String>,
    page: usize,
    found: Vec<apps::search::Found>,
    index: apps::search::Index,
    wheel_at: u64,
    pub fs: Fullscreen,
    /// The bar steps aside under a window (`bar=autohide` in the settings).
    pub autohide: bool,
    hover: Option<Part>,
    song: Option<Song>,
    /// The last song, while its capsule goes back into the dock.
    song_was: Option<Song>,
    /// The songs given a heart in the player (by title).
    liked: Vec<String>,
    /// A seek being dragged (thousandths).
    seek: Option<u32>,
    nets: Vec<crate::net::wifi::Network>,
    devs: Vec<crate::bt::DeviceView>,
    /// The programs on the "Attività" page, the busiest first.
    apps: Vec<crate::freeze::AppUse>,
    lists_at: u64,
    /// The clipboard's view: what is typed in its field, the texts that
    /// match (their place in the history, the text), the one chosen with
    /// the arrows, the first shown.
    clip_query: String,
    clips: Vec<(usize, String)>,
    clip_sel: usize,
    clip_top: usize,
    /// The Drop Zone: the files carried over the bar and what it offers.
    drop_paths: Vec<String>,
    drop_offers: Vec<crate::dropzone::Offer>,
    /// The network or device being joined, and since when.
    joining: Option<(String, u64)>,
    /// Powering off or restarting, since when.
    pub ending: Option<(Ending, u64)>,
    /// Wine's preparation: put away by the user, last seen failed, and
    /// its bar as drawn (gliding to the target) with when.
    prep_hidden: bool,
    prep_failed: bool,
    prep_shown: Cell<(u32, u64)>,
    /// The permission question in the bar, and the answer the keyboard
    /// is on.
    question: Option<prompt::Question>,
    /// The alarm or timer ringing, shown in the bar ([`apps::clock::bell`]).
    bell: Option<crate::gui::apps::clock::Bell>,
    bell_focus: usize,
    /// The installation shown in the bar: its name, how far (thousandths,
    /// none when the size is not known) and whether it is over; and the
    /// installations already shown starting (false) or ending (true).
    download: Option<(String, Option<u32>, bool)>,
    downloads_seen: Vec<(String, bool)>,
    /// The file moving over Link shown in the bar: the phone, the file,
    /// how far (thousandths) and whether it goes to the phone; and which
    /// transfer it is (the phone's session and the file), so that one sent
    /// away with Esc does not come back.
    link: Option<(String, String, u32, bool)>,
    link_key: Option<(u32, String)>,
    ask_focus: usize,
    /// The notification centre: the first one shown (the wheel scrolls),
    /// and how many came since it was last open.
    notes_top: usize,
    pub(super) unseen: usize,
}

impl Shell {
    /// A launchpad folder's menu is open (it is drawn over the launchpad).
    pub(super) fn menu_folder_open(&self) -> bool {
        self.menu_folder.is_some() && self.bar.state == BarState::Launch
    }

    pub fn new(locked: bool, w: i32, h: i32) -> Shell {
        let state = if locked { BarState::Lock } else { BarState::Idle };
        let s = settings::get();
        Shell {
            bar: Bar::new(state, w as f32, h as f32),
            dim: Tween::at(0.0, 300, EASE),
            lp: Tween::at(0.0, LP_MS, LINEAR),
            fold: Tween::at(0.0, 260, EASE),
            groups: Vec::new(),
            recent: Vec::new(),
            folder: None,
            folder_from: Rect::EMPTY,
            folder_top: 0,
            card_press: None,
            menu_folder: None,
            black: Tween::at(0.0, 500, LINEAR),
            painted: Cell::new(Rect::EMPTY),
            view_pics: core::cell::RefCell::new(Vec::new()),
            warm: false,
            busy: false,
            queue: VecDeque::new(),
            note: None,
            note_at: 0,
            note_back: 0,
            merge_at: 0,
            merge_from: Drop::IN,
            level: Level::Volume,
            levels: (crate::dev::audio::volume(), crate::gui::brightness()),
            battery: crate::acpi::power::battery(),
            battery_at: 0,
            locked,
            pin_len: s.pin,
            name: s.name.clone(),
            typed: String::new(),
            wrong_at: 0,
            ok_at: 0,
            typed_at: 0,
            veil: Tween::at(0.0, 320, EASE),
            seen_notes: 0,
            event: None,
            event_at: 0,
            lock_shown: (0, None),
            query: String::new(),
            entries: Vec::new(),
            page: 0,
            found: Vec::new(),
            index: Default::default(),
            wheel_at: 0,
            fs: Fullscreen::default(),
            autohide: settings::get().bar_autohide,
            hover: None,
            song: None,
            song_was: None,
            liked: Vec::new(),
            seek: None,
            nets: Vec::new(),
            devs: Vec::new(),
            apps: Vec::new(),
            lists_at: 0,
            clip_query: String::new(),
            clips: Vec::new(),
            clip_sel: 0,
            clip_top: 0,
            drop_paths: Vec::new(),
            drop_offers: Vec::new(),
            joining: None,
            prep_hidden: false,
            prep_failed: false,
            prep_shown: Cell::new((0, 0)),
            question: None,
            bell: None,
            download: None,
            downloads_seen: Vec::new(),
            link: None,
            link_key: None,
            bell_focus: 1,
            ask_focus: 0,
            notes_top: 0,
            unseen: 0,
            wave: Cell::new(Wave::default()),
            ending: None,
        }
    }
}

impl Desktop {
    // ------------------------------------------------------------------
    // Geometry

    /// The bar's scale at rest on the primary monitor.
    fn bar_scale(&self) -> f32 {
        let m = self.main_mon();
        jbar::scale(m.w as f32, m.h as f32)
    }

    /// The bar at geometry `g`, on the screen.
    fn geom_rect(&self, g: Geometry) -> Rect {
        let m = self.main_mon();
        let (x, y) = (round(g.x), round(g.y));
        Rect::new(m.x + x, m.y + y, (round(g.x + g.w) - x).max(1), (round(g.y + g.h) - y).max(1))
    }

    /// The bar where it is going.
    pub(super) fn bar_rest(&self) -> Rect {
        self.geom_rect(self.sh.bar.final_geometry())
    }

    fn view_size(&self, s: BarState) -> (i32, i32) {
        let shp = self.sh.bar.shape_of(s);
        (round(shp.w), round(shp.h))
    }

    /// Where state `s`'s view goes when the bar is at `g`, grown by
    /// `scale`: its top left corner and its scale.
    fn view_place(&self, s: BarState, g: Geometry, scale: f32) -> (f32, f32, f32) {
        let m = self.main_mon();
        let (vw, vh) = self.view_size(s);
        let k = g.k * scale;
        let cx = m.x as f32 + g.x + g.w / 2.0;
        let bottom = m.y as f32 + g.y + g.h;
        (cx - vw as f32 * k / 2.0, bottom - vh as f32 * k, k)
    }

    /// The head over the control centre (the account, the settings): its
    /// top left corner, its size, its scale.
    fn head_place(&self, s: BarState, g: Geometry) -> (f32, f32, i32, f32) {
        let m = self.main_mon();
        let (vw, _) = self.view_size(s);
        let cx = m.x as f32 + g.x + g.w / 2.0;
        (cx - vw as f32 * g.k / 2.0, m.y as f32 + g.y - 70.0 * g.k, vw, g.k)
    }

    /// The items of the dock at rest (the mark opens the launchpad: the
    /// launcher's own icon is not shown).
    pub(super) fn bar_items(&self) -> Vec<DockItem> {
        self.dock_items().into_iter().filter(|d| d.id != "launcher").collect()
    }

    fn status_icons(&self) -> Vec<(&'static str, i32, u32)> {
        let mut v = Vec::new();
        if self.sh.battery.is_some_and(|b| b.1) {
            v.push(("bolt", 15, th::white()));
        }
        if self.quiet {
            v.push(("moon", 17, th::white()));
        }
        let (wi, on) = wifi_icon();
        v.push((wi, 19, if on { th::white() } else { fade(th::white(), 77) }));
        v.push((vol_icon(self.sh.levels.0), 19, th::white()));
        v
    }

    pub(super) fn idle_layout(&self) -> IdleLayout {
        let items = self.bar_items();
        let icons = self.status_icons();
        let icons_w = icons.iter().map(|i| i.1).sum::<i32>() + 12 * (icons.len() as i32 - 1);
        let status_w = STATUS_W.max(icons_w + 36);
        // The Just button, a line, the apps, a line, the status.
        let fixed = DOCK_PAD + TILE + 2 * (SEP_GAP * 2 + 1) + status_w + DOCK_PAD;
        let m = self.main_mon();
        // Beside the song's capsule the two shrink to fit (the bar's
        // scale): the dock keeps all its icons.
        let room = ((m.w - 32) as f32 / self.bar_scale()) as i32;
        let step = TILE + TILE_GAP;
        let n = items.len().min(((room - fixed + TILE_GAP) / step).max(0) as usize);
        let apps_w = if n > 0 { n as i32 * step - TILE_GAP } else { 0 };
        let need = fixed + apps_w;
        let w = need.max(round(BarState::Idle.shape(false).w));
        let logo = Rect::new(DOCK_PAD, DOCK_PAD, TILE, TILE);
        let x0 = logo.right() + SEP_GAP * 2 + 1;
        let apps = (0..n).map(|i| Rect::new(x0 + i as i32 * step, DOCK_PAD, TILE, TILE)).collect();
        let status = Rect::new(w - DOCK_PAD - status_w, DOCK_PAD, status_w, TILE);
        let seps = [logo.right() + SEP_GAP, status.x - SEP_GAP - 1];
        IdleLayout { logo, seps, apps, np: None, status, icons, need }
    }

    /// The dock icon of window kind `kind` at rest, on the screen (the
    /// middle of the dock for one it does not show): where a window
    /// shrinks to.
    pub(super) fn dock_icon_of(&self, kind: &str) -> Rect {
        let m = self.main_mon();
        // Beside the song's capsule the dock is smaller if it must be, and
        // left of the middle.
        let out = self.capsule_out();
        let k = self.bar_scale() * if out { self.sh.bar.fit() } else { 1.0 };
        let lay = self.idle_layout();
        let w = lay.need.max(round(BarState::Idle.shape(false).w)) as f32 * k;
        let shift = if out { (jbar::SPLIT_GAP + jbar::SPLIT_W) * k / 2.0 } else { 0.0 };
        let (x, y) = (m.x as f32 + (m.w as f32 - w) / 2.0 - shift, m.y as f32 + m.h as f32 - jbar::BOTTOM - jbar::IDLE_H * k);
        let items = self.bar_items();
        let r = items.iter().position(|d| d.kind == kind).and_then(|i| lay.apps.get(i).copied()).unwrap_or(Rect::new(
            round(w / k) / 2 - TILE / 2,
            DOCK_PAD,
            TILE,
            TILE,
        ));
        Rect::new(round(x + r.x as f32 * k), round(y + r.y as f32 * k), round(r.w as f32 * k), round(r.h as f32 * k))
    }

    /// Dock icon `i` at rest, on the screen.
    pub(super) fn bar_app_rect(&self, i: usize) -> Rect {
        let items = self.bar_items();
        items.get(i).map_or(self.bar_rest(), |d| self.dock_icon_of(&d.kind.clone()))
    }

    /// What the bar may paint now and where it goes: its damage.
    pub(super) fn dock_zone(&self) -> Rect {
        let b = &self.sh.bar;
        let cur = self.geom_rect(b.geometry(ms()));
        let mut r = cur.union(&self.bar_rest()).union(&self.sh.painted.get());
        if let Some(cap) = self.capsule_rect() {
            r = r.union(&cap);
        }
        if self.sh.note_at != 0 {
            r = r.union(&self.toast_rect(Drop { lift: 1.05, widen: 1.05, show: 1.0 }).grow(8));
        }
        if self.sh.merge_at != 0 {
            r = r.union(&self.toast_rect(self.sh.merge_from).grow(8));
        }
        Rect::new(r.x - 48, r.y - 110, r.w + 96, r.h + 180)
    }

    pub(super) fn damage_bar(&self, l: &mut Looper) {
        l.damage_over(self.dock_zone());
        self.sh.painted.set(Rect::EMPTY);
    }

    // ------------------------------------------------------------------
    // The parts of each view

    fn parts(&self, s: BarState) -> Vec<(Part, Rect)> {
        let mut v = Vec::new();
        match s {
            BarState::Idle => {
                // Where the wave has the icons now.
                let lay = self.idle_layout();
                let (sw, _) = self.swells(&lay, self.sh.wave.get());
                let at = |r: Rect, i: usize| {
                    let (x, y, size) = Self::swollen(r, sw[i]);
                    Rect::new(x >> 8, y >> 8, size >> 8, size >> 8)
                };
                v.push((Part::Logo, at(lay.logo, 0)));
                for (i, r) in lay.apps.iter().enumerate() {
                    v.push((Part::App(i), at(*r, i + 1).grow(4)));
                }
                if let Some(np) = lay.np {
                    v.push((Part::NowPlaying, np));
                }
                let st = round(sw[sw.len() - 1].shift);
                v.push((Part::Status, lay.status.offset(st, 0)));
            }
            BarState::Lock => v.push((Part::Field, Rect::new(0, 0, jbar::LOCK_W as i32, 64))),
            BarState::Unlock => {
                let pin = self.sh.pin_len > 0;
                v.push((Part::Field, Rect::new(UNLOCK_FIELD_X, 10, if pin { UNLOCK_FIELD_W + 52 } else { UNLOCK_FIELD_W }, 44)));
                if !pin {
                    v.push((Part::Submit, Rect::new(UNLOCK_FIELD_X + UNLOCK_FIELD_W + 8, 10, 44, 44)));
                }
            }
            BarState::Control => {
                let [c0, c1, c2, c3] = CC_COLS;
                let [r0, r1, r2] = CC_ROWS;
                v.push((Part::WifiMore, Rect::new(c0.0 + c0.1 - 40, r0.0, 40, r0.1)));
                v.push((Part::Wifi, Rect::new(c0.0, r0.0, c0.1, r0.1)));
                v.push((Part::BtMore, Rect::new(c0.0 + c0.1 - 40, r1.0, 40, r1.1)));
                v.push((Part::Bt, Rect::new(c0.0, r1.0, c0.1, r1.1)));
                v.push((Part::Quiet, Rect::new(c0.0, r2.0, c0.1, r2.1)));
                v.push((Part::Volume, Rect::new(c1.0, r0.0, c1.1, CC_H - 2 * CC_PAD)));
                v.push((Part::Brightness, Rect::new(c2.0, r0.0, c2.1, CC_H - 2 * CC_PAD)));
                let [play, next] = Self::cc_buttons();
                v.push((Part::Play, play));
                v.push((Part::Next, next));
                v.push((Part::Art, Rect::new(c3.0, r0.0, c3.1, r0.1)));
                let w = (c3.1 - 2 * CC_GAP) / 3;
                for (i, p) in [Part::Lock, Part::Restart, Part::PowerOff].iter().enumerate() {
                    let x = c3.0 + i as i32 * (w + CC_GAP);
                    let ww = if i == 2 { c3.0 + c3.1 - x } else { w };
                    v.push((*p, Rect::new(x, r1.0, ww, r1.1)));
                }
                v.push((Part::AppsMore, Rect::new(c3.0 + c3.1 - 44, r2.0, 44, r2.1)));
                v.push((Part::Battery, Rect::new(c3.0, r2.0, c3.1, r2.1)));
            }
            BarState::Notes => {
                v.push((Part::Month, Rect::new(CC_PAD, CC_PAD, NOTE_LIST_X - CC_GAP - CC_PAD, CC_H - 2 * CC_PAD)));
                for (j, r) in Self::note_rows().iter().enumerate() {
                    let i = self.sh.notes_top + j;
                    if i < self.history.len() {
                        v.push((Part::NoteDel(i), Rect::new(r.right() - 12 - 30, r.y + (r.h - 30) / 2, 30, 30)));
                    }
                }
                if !self.history.is_empty() {
                    let f = Self::note_foot();
                    v.push((Part::ClearAll, Rect::new(f.right() - 10 - 140, f.y + (f.h - 36) / 2, 140, 36)));
                }
            }
            BarState::CcWifi | BarState::CcBt => {
                v.push((Part::Back, Rect::new(12, 16, 36, 36)));
                v.push((Part::Switch, Rect::new(440 - 12 - 46, 20, 46, 28)));
                let n = if s == BarState::CcWifi { self.sh.nets.len() } else { self.sh.devs.len() };
                for i in 0..n.min(4) {
                    v.push((Part::Row(i), Rect::new(12, 84 + i as i32 * 56, 416, 54)));
                }
                v.push((Part::More, Rect::new(12, 384 - 12 - 48, 416, 48)));
            }
            BarState::CcApps => {
                v.push((Part::Back, Rect::new(12, 16, 36, 36)));
                for i in 0..self.sh.apps.len().min(APPS_ROWS) {
                    let row = Self::apps_row(i);
                    v.push((Part::Freeze(i), Rect::new(row.right() - 12 - APPS_BTN_W, row.y + (row.h - 32) / 2, APPS_BTN_W, 32)));
                }
                v.push((Part::More, Rect::new(12, 384 - 12 - 48, 416, 48)));
            }
            BarState::Clips => {
                if !ui::clip_history().is_empty() {
                    v.push((Part::ClipClear, Self::clip_clear_rect()));
                }
                for j in 0..CLIP_ROWS {
                    let i = self.sh.clip_top + j;
                    if i >= self.sh.clips.len() {
                        break;
                    }
                    let r = Self::clip_row(j);
                    v.push((Part::ClipDel(i), Rect::new(r.right() - 8 - 30, r.y + (r.h - 30) / 2, 30, 30)));
                    v.push((Part::Clip(i), r));
                }
            }
            BarState::Drop => {
                for i in 0..crate::dropzone::ACTIONS.len() {
                    v.push((Part::DropAct(i), Self::drop_tile(i)));
                }
            }
            BarState::Hud => v.push((Part::Hud, Rect::new(52, 10, 288, 48))),
            BarState::Notify => {
                v.push((Part::NoteClose, NOTE_CLOSE.grow(4)));
                v.push((Part::Note, Rect::new(0, 0, 490, 92)));
            }
            BarState::Music => {
                v.push((Part::Like, MUSIC_LIKE));
                v.push((Part::Cast, MUSIC_CAST));
                v.push((Part::Seek, Rect::new(MUSIC_SEEK.x, MUSIC_SEEK.y - 8, MUSIC_SEEK.w, 22)));
                for (p, r) in Self::music_buttons() {
                    v.push((p, r));
                }
                v.push((Part::MVol, Rect::new(MUSIC_VOL.x - 4, MUSIC_VOL.y - 10, MUSIC_VOL.w + 8, 24)));
            }
            BarState::Power => {
                let w = (420 - 2 * 12 - 4) / 2;
                v.push((Part::Cancel, Rect::new(12, 146 - 12 - 46, w, 46)));
                v.push((Part::Confirm, Rect::new(12 + w + 4, 146 - 12 - 46, w, 46)));
            }
            BarState::Ask => {
                for (i, r) in ASK_BTNS.iter().enumerate() {
                    v.push((Part::Choice(i), *r));
                }
            }
            BarState::Alarm => {
                for (i, r) in BELL_BTNS.iter().enumerate() {
                    v.push((Part::Bell(i), *r));
                }
            }
            BarState::Prep => {
                for (p, r) in Self::prep_buttons(crate::gui::apps::winprep::view().is_some_and(|v| v.failed)) {
                    v.push((p, r));
                }
            }
            _ => {}
        }
        v
    }

    /// The head's parts (in its own units: the chip and the gear).
    /// With the control centre's two pages, the group that swaps them,
    /// next to the gear.
    fn head_parts(&self, s: BarState, w: i32) -> Vec<(Part, Rect)> {
        let name = self.account_name();
        let tw = justlang::raw(|| text::width(Font::Strong16, &name)).max(text::width(Font::Small, "Account di questo computer"));
        let mut v = alloc::vec![(Part::Account, Rect::new(0, 0, 6 + 44 + 12 + tw + 20, 56)), (Part::Gear, Rect::new(w - 56, 0, 56, 56))];
        if matches!(s, BarState::Control | BarState::Notes) {
            let g = Self::tabs_rect(w);
            for i in 0..2 {
                v.push((Part::Tab(i), Rect::new(g.x + 6 + i as i32 * TAB_W, 6, TAB_W, 44)));
            }
        }
        v
    }

    /// The group of the two pages: glass round two segments.
    fn tabs_rect(w: i32) -> Rect {
        let gw = 2 * TAB_W + 12;
        Rect::new(w - 56 - 10 - gw, 0, gw, 56)
    }

    fn account_name(&self) -> String {
        let n = String::from(self.sh.name.trim());
        if n.is_empty() {
            String::from("Utente")
        } else {
            n
        }
    }

    /// A part's rectangle on the screen, at rest.
    fn part_rect(&self, p: Part) -> Option<Rect> {
        let s = self.sh.bar.state;
        let g = self.sh.bar.final_geometry();
        let (ox, oy, k) = self.view_place(s, g, 1.0);
        let r = self.parts(s).into_iter().find(|(q, _)| *q == p)?.1;
        Some(Rect::new(round(ox + r.x as f32 * k), round(oy + r.y as f32 * k), round(r.w as f32 * k), round(r.h as f32 * k)))
    }

    /// The part of the bar (or of the launchpad, or of the head) under
    /// (`x`, `y`).
    pub(super) fn part_at(&self, x: i32, y: i32) -> Option<Part> {
        let b = &self.sh.bar;
        let s = b.state;
        let g = b.final_geometry();
        if self.bar_hidden() {
            return None;
        }
        let bar = self.geom_rect(g);
        if s == BarState::Launch && !bar.contains(x, y) {
            return self.launch_part(x, y);
        }
        if s == BarState::Idle {
            if self.note_drop().is_some_and(|d| self.toast_rect(d).contains(x, y)) {
                return Some(Part::Note);
            }
            if let Some(cap) = self.capsule_rect() {
                if cap.contains(x, y) {
                    return Some(self.capsule_part(cap, g.k, x, y));
                }
            }
        }
        if s.is_cc() {
            let (hx, hy, hw, k) = self.head_place(s, g);
            let (lx, ly) = (((x as f32 - hx) / k) as i32, ((y as f32 - hy) / k) as i32);
            if let Some((p, _)) = self.head_parts(s, hw).into_iter().find(|(_, r)| r.contains(lx, ly)) {
                return Some(p);
            }
        }
        // The dock is wider with the wave, and its icons rise above it.
        let bar = if s == BarState::Idle {
            let e = (self.wave_extra() * g.k) as i32;
            let up = (TILE as f32 * (ZOOM - 1.0) * g.k) as i32;
            Rect::new(bar.x - e / 2, bar.y - up, bar.w + e, bar.h + up)
        } else {
            bar
        };
        if !bar.contains(x, y) {
            return None;
        }
        let (ox, oy, k) = self.view_place(s, g, 1.0);
        let (lx, ly) = (((x as f32 - ox) / k) as i32, ((y as f32 - oy) / k) as i32);
        self.parts(s).into_iter().find(|(_, r)| r.contains(lx, ly)).map(|(p, _)| p)
    }

    /// The bar is down below the screen (over a full-screen window).
    pub(super) fn bar_hidden(&self) -> bool {
        self.sh.bar.hidden()
    }

    // ------------------------------------------------------------------
    // States

    pub(super) fn go(&mut self, l: &mut Looper, s: BarState) {
        let now = ms();
        self.damage_bar(l);
        let was = self.sh.bar.state;
        self.sh.bar.go(s, now);
        self.after_go(l, was, now);
    }

    /// A transient state (see [`Bar::transient`]); whether it showed.
    fn transient(&mut self, l: &mut Looper, s: BarState, ms_: u32) -> bool {
        let now = ms();
        let was = self.sh.bar.state;
        self.damage_bar(l);
        let shown = self.sh.bar.transient(s, ms_, now);
        if shown {
            self.after_go(l, was, now);
        }
        shown
    }

    fn after_go(&mut self, l: &mut Looper, was: BarState, now: u64) {
        let s = self.sh.bar.state;
        if self.sh.dim.set(now, if s.dims_desktop() { 1.0 } else { 0.0 }) {
            l.damage_over(self.screen());
        }
        if self.sh.lp.set(now, if s == BarState::Launch { 1.0 } else { 0.0 }) {
            l.damage_over(self.screen());
        }
        if s.hides_windows() != was.hides_windows() || s.is_cc() != was.is_cc() {
            l.damage_over(self.screen());
        }
        self.sh.hover = None;
        if s == BarState::Idle {
            self.next_note(l);
        }
        self.sync_hidden(l);
        self.damage_bar(l);
    }

    /// The bar goes down over a full-screen window (and comes back for a
    /// peek, or when it has something to show).
    pub(super) fn sync_hidden(&mut self, l: &mut Looper) {
        let id = if self.full_screen() || self.covers_bar() { self.focused() } else { None };
        if id != self.sh.fs.window {
            match id {
                Some(id) => {
                    self.sh.fs.enter(id);
                }
                None => self.sh.fs.exit(),
            }
        }
        let hidden = !self.sh.locked && self.sh.fs.bar_hidden(self.bar_quiet());
        if self.sh.bar.set_hidden(hidden, ms()) {
            self.damage_bar(l);
        }
    }

    /// The bar has nothing to say now: at rest, or only showing work that
    /// goes on by itself (a download, a file to the phone, Wine's C:
    /// drive). Over a full-screen window it then stays down, as the Dock
    /// does on macOS; the pointer at the edge or the Just key shows it.
    fn bar_quiet(&self) -> bool {
        matches!(self.sh.bar.state, BarState::Idle | BarState::Download | BarState::Transfer | BarState::Prep)
    }

    /// With the bar set to step aside: the window in front reaches down
    /// into the bar's place on the primary monitor. Then the bar goes down
    /// as over a full-screen window, and the pointer at the bottom edge
    /// brings it back.
    fn covers_bar(&self) -> bool {
        if !self.sh.autohide || self.sh.bar.state == BarState::Launch {
            return false;
        }
        let m = self.main_mon();
        // Where the bar sits when it is shown, whatever it does now.
        let band = (96.0 * self.bar_scale()) as i32;
        let place = Rect::new(m.x, m.bottom() - band, m.w, band);
        self.focused().and_then(|id| self.window(id)).is_some_and(|w| self.monitor_of(w.rect) == m && w.rect.overlaps(&place))
    }

    /// The dock at its width at once (at the start).
    pub(super) fn sync_idle_now(&mut self) {
        let need = self.idle_layout().need as f32;
        self.sh.bar.set_idle_width(need, ms());
        self.sh.bar.settle();
    }

    /// A right click: true if the bar took it (an app's icon has its menu,
    /// the mark the system's).
    pub(super) fn shell_menu(&mut self, l: &mut Looper, x: i32, y: i32) -> bool {
        if self.sh.locked || self.sh.ending.is_some() {
            return true;
        }
        match self.part_at(x, y) {
            Some(Part::App(i)) => {
                let items = self.bar_items();
                if i < items.len() {
                    self.dock_menu(l, &items, i);
                }
                true
            }
            Some(Part::Logo) => {
                self.system_menu(l);
                true
            }
            Some(Part::Folder(g)) => {
                self.folder_menu(l, g, x, y);
                true
            }
            Some(_) => true,
            None => self.sh.bar.state == BarState::Launch || self.bar_rest().contains(x, y),
        }
    }

    /// A folder's menu (a right click on its card): open it, put it on the
    /// desktop or take it off.
    fn folder_menu(&mut self, l: &mut Looper, g: usize, x: i32, y: i32) {
        let Some(name) = self.sh.groups.get(g).map(|g| g.0.clone()) else { return };
        self.sh.card_press = None;
        let pin = if self.folder_pinned(&name) {
            ("Togli dalla scrivania", Some(MenuAct::FolderUnpin))
        } else {
            ("Aggiungi alla scrivania", Some(MenuAct::FolderPin))
        };
        let items = alloc::vec![("Apri", Some(MenuAct::FolderOpen)), ("", None), pin];
        self.sh.menu_folder = Some(name);
        let p = Popup::menu(x, y, items, self.main_mon());
        self.show_popup(l, p);
    }

    /// What the folder's menu chose.
    pub(super) fn folder_menu_act(&mut self, l: &mut Looper, act: MenuAct) {
        let Some(name) = self.sh.menu_folder.take() else { return };
        match act {
            MenuAct::FolderOpen => {
                if let Some(g) = self.sh.groups.iter().position(|g| g.0 == name) {
                    self.open_folder(l, g);
                }
            }
            MenuAct::FolderPin => {
                self.pin_folder(l, &name);
            }
            MenuAct::FolderUnpin => self.unpin_folder(l, &name),
            _ => {}
        }
        l.damage_over(self.screen());
    }

    /// The system's menu, over the mark.
    fn system_menu(&mut self, l: &mut Looper) {
        let mut items = alloc::vec![
            ("Info su justOS", Some(MenuAct::About)),
            ("", None),
            ("Impostazioni di sistema…", Some(MenuAct::Settings)),
            ("Negozio…", Some(MenuAct::Store)),
            ("Gestione attività", Some(MenuAct::Activity)),
            ("Desktop e finestre (F3)", Some(MenuAct::Overview)),
            ("Schermata", Some(MenuAct::Screenshot)),
            ("", None),
            ("Blocca schermo", Some(MenuAct::Lock)),
        ];
        if crate::sleep::available().is_ok() {
            items.push(("Sospendi", Some(MenuAct::Sleep)));
        }
        items.push(("Riavvia…", Some(MenuAct::Restart)));
        if crate::efi::windows_entry().is_some() {
            items.push(("Riavvia in Windows", Some(MenuAct::RestartWindows)));
        }
        items.push(("Spegni…", Some(MenuAct::PowerOff)));
        let logo = self.part_rect(Part::Logo).unwrap_or(self.bar_rest());
        let p = Popup::menu(logo.x, 0, items, self.main_mon()).above(self.bar_rest().y, 12);
        self.show_popup(l, p);
    }

    /// The dock icon under carried files (lit up), if any.
    pub(super) fn carry_hover(&mut self, l: &mut Looper, x: i32, y: i32) -> Option<usize> {
        let s = self.sh.bar.state;
        let p = if matches!(s, BarState::Idle | BarState::Drop) { self.part_at(x, y) } else { None };
        if p != self.sh.hover {
            self.sh.hover = p;
            self.damage_bar(l);
        }
        // The Drop Zone: files over the bar, not on an app's icon, open
        // it; they leave it (with some room round it) and it closes.
        if s == BarState::Idle && !self.sh.locked && self.bar_rest().contains(x, y) && !matches!(p, Some(Part::App(_))) {
            self.open_drop(l);
            return None;
        }
        if s == BarState::Drop {
            if !self.bar_rest().grow(24).contains(x, y) {
                self.go(l, BarState::Idle);
            }
            return None;
        }
        match p {
            Some(Part::App(i)) => Some(i),
            _ => None,
        }
    }

    // ------------------------------------------------------------------
    // The Drop Zone

    fn open_drop(&mut self, l: &mut Looper) {
        self.close_popup(l);
        self.sh.drop_paths.clear();
        // What the files allow is known once the carry is seen (each frame
        // and tick, below); until then every tile is offered.
        self.sh.drop_offers = crate::dropzone::offers(&[]);
        for o in self.sh.drop_offers.iter_mut() {
            o.refused = None;
        }
        self.go(l, BarState::Drop);
    }

    /// The tile of action `i`.
    fn drop_tile(i: usize) -> Rect {
        let n = crate::dropzone::ACTIONS.len() as i32;
        let w = (DROP_W - 2 * 12 - (n - 1) * 8) / n;
        Rect::new(12 + i as i32 * (w + 8), 12, w, DROP_H - 24)
    }

    /// Each frame and tick with the Drop Zone open: the files carried are
    /// read (to know what can be done with them); once they are let go,
    /// the tile under them acts.
    fn drop_watch(&mut self, l: &mut Looper) {
        if self.sh.bar.state != BarState::Drop {
            return;
        }
        if let Some(c) = &self.carry {
            if c.paths != self.sh.drop_paths {
                self.sh.drop_paths = c.paths.clone();
                self.sh.drop_offers = crate::dropzone::offers(&self.sh.drop_paths);
                self.damage_bar(l);
            }
            return;
        }
        // Let go: on a tile that can act, it does; anywhere else nothing.
        let (x, y) = self.mouse;
        let paths = core::mem::take(&mut self.sh.drop_paths);
        if let Some(Part::DropAct(i)) = self.part_at(x, y) {
            if let Some(o) = self.sh.drop_offers.get(i).filter(|o| o.refused.is_none()) {
                if !paths.is_empty() {
                    crate::dropzone::run(o.action, paths);
                }
            }
        }
        self.go(l, BarState::Idle);
    }

    fn draw_drop(&self, c: &mut Canvas, o: (i32, i32)) {
        let hover = self.sh.hover;
        let (lh, _) = text::metrics(Font::Strong15);
        let (sh_, _) = text::metrics(Font::Small);
        let n = self.sh.drop_offers.len();
        for (i, off) in self.sh.drop_offers.iter().enumerate() {
            let r = at(o, Self::drop_tile(i));
            let ok = off.refused.is_none();
            let hot = ok && hover == Some(Part::DropAct(i));
            let (out, inn) = (20, 8);
            let corners = match i {
                0 => [out, inn, inn, out],
                i if i + 1 == n => [inn, out, out, inn],
                _ => [inn; 4],
            };
            c.fill_squircle(r, corners, if hot { th::white() } else if ok { th::fill_h() } else { th::fill() });
            let ink = if hot { th::ink() } else if ok { th::white() } else { th::t3() };
            let cy = r.y + r.h / 2 - (lh + 2 + sh_) / 2 - 2;
            icons::centered(c, off.icon, 22, r.x + r.w / 2, cy - 4, ink);
            text::draw_centered(c, Font::Strong15, r.x + r.w / 2, cy + 14, off.label, ink);
            let sub = match off.refused {
                Some(why) => why,
                None if hot => "Rilascia qui",
                None => match off.action {
                    crate::dropzone::Action::Phone => "Con JustOS Link",
                    crate::dropzone::Action::Compress => "Zip accanto al file",
                    crate::dropzone::Action::Text => "Negli appunti",
                },
            };
            text::draw_centered(c, Font::Small, r.x + r.w / 2, cy + 16 + lh, sub, if hot { th::ink() } else { th::t3() });
        }
    }

    // ------------------------------------------------------------------
    // The clipboard's history (Just+V)

    /// Opens the clipboard's view, or closes it.
    pub(super) fn toggle_clips(&mut self, l: &mut Looper) {
        if self.sh.bar.state == BarState::Clips {
            return self.go(l, BarState::Idle);
        }
        if self.sh.locked || self.sh.ending.is_some() {
            return;
        }
        self.close_popup(l);
        self.sh.clip_query.clear();
        self.filter_clips();
        self.go(l, BarState::Clips);
    }

    /// The texts that match what is typed (all of them with nothing typed):
    /// each word typed must be in the text, in any case.
    fn filter_clips(&mut self) {
        let words: Vec<String> = self.sh.clip_query.split_whitespace().map(|w| w.to_lowercase()).collect();
        self.sh.clips = ui::clip_history()
            .into_iter()
            .enumerate()
            .filter(|(_, t)| {
                if words.is_empty() {
                    return true;
                }
                let low = t.to_lowercase();
                words.iter().all(|w| low.contains(w.as_str()))
            })
            .collect();
        self.sh.clip_sel = self.sh.clip_sel.min(self.sh.clips.len().saturating_sub(1));
        let max = self.sh.clips.len().saturating_sub(CLIP_ROWS);
        self.sh.clip_top = self.sh.clip_top.min(max);
    }

    /// Text `i` of the matches goes on the clipboard and into the window
    /// in front; the bar goes back to the dock.
    fn clip_paste(&mut self, l: &mut Looper, i: usize) {
        let Some((_, t)) = self.sh.clips.get(i).cloned() else { return };
        self.go(l, BarState::Idle);
        apps::paste_text(&t);
    }

    fn clips_key(&mut self, l: &mut Looper, k: KeyEvent) {
        let n = self.sh.clips.len();
        match k.key {
            Key::Escape => return self.go(l, BarState::Idle),
            Key::Enter => return self.clip_paste(l, self.sh.clip_sel),
            Key::Up => self.sh.clip_sel = self.sh.clip_sel.saturating_sub(1),
            Key::Down => self.sh.clip_sel = (self.sh.clip_sel + 1).min(n.saturating_sub(1)),
            Key::Delete if n > 0 => {
                if let Some(&(h, _)) = self.sh.clips.get(self.sh.clip_sel) {
                    ui::forget_clip(Some(h));
                }
                self.filter_clips();
            }
            _ => {
                if ui::edit_text(&mut self.sh.clip_query, &k, 60) {
                    self.sh.clip_sel = 0;
                    self.sh.clip_top = 0;
                    self.filter_clips();
                }
            }
        }
        // The chosen text stays in sight.
        if self.sh.clip_sel < self.sh.clip_top {
            self.sh.clip_top = self.sh.clip_sel;
        } else if self.sh.clip_sel >= self.sh.clip_top + CLIP_ROWS {
            self.sh.clip_top = self.sh.clip_sel + 1 - CLIP_ROWS;
        }
        self.damage_bar(l);
    }

    fn clip_row(j: usize) -> Rect {
        Rect::new(12, CLIP_FIELD.bottom() + 12 + j as i32 * (CLIP_ROW_H + 4), CLIP_W - 24, CLIP_ROW_H)
    }

    fn clip_clear_rect() -> Rect {
        Rect::new(CLIP_W - 12 - 132, 18, 132, 32)
    }

    fn draw_clips(&self, c: &mut Canvas, o: (i32, i32)) {
        let hover = self.sh.hover;
        let hot = |p: Part| hover == Some(p);
        let icon = at(o, Rect::new(12, 16, 36, 36));
        c.fill_circle(icon.x + 18, icon.y + 18, 18, th::fill_h());
        icons::centered(c, "clipboard", 18, icon.x + 18, icon.y + 18, th::white());
        let (hh, _) = text::metrics(Font::Strong18);
        text::draw(c, Font::Strong18, icon.right() + 12, icon.y + (36 - hh) / 2, "Appunti", th::white());
        let all = ui::clip_history().len();
        if all > 0 {
            let b = at(o, Self::clip_clear_rect());
            c.fill_squircle(b, even(16), if hot(Part::ClipClear) { 0x3DFF_453A } else { RED_SOFT });
            let (bh, _) = text::metrics(Font::Label13);
            text::draw_centered(c, Font::Label13, b.x + b.w / 2, b.y + (b.h - bh) / 2, "Cancella tutto", RED_TEXT);
        }
        // The field: a search over the history as it is typed.
        let f = at(o, CLIP_FIELD);
        c.fill_squircle(f, even(14), th::fill());
        icons::centered(c, "search", 16, f.x + 14 + 8, f.y + f.h / 2, th::t2());
        let (bh, _) = text::metrics(Font::Body);
        let tx = f.x + 14 + 16 + 10;
        let ty = f.y + (f.h - bh) / 2;
        if self.sh.clip_query.is_empty() {
            text::draw(c, Font::Body, tx, ty, "Cerca negli appunti", th::t3());
            c.fill(Rect::new(tx - 1, f.y + 11, 2, f.h - 22), BRAND);
        } else {
            let q = text::fit(Font::Body, &self.sh.clip_query, f.right() - 14 - tx);
            text::draw(c, Font::Body, tx, ty, &q, th::white());
            c.fill(Rect::new(tx + text::width(Font::Body, &q) + 1, f.y + 11, 2, f.h - 22), BRAND);
        }
        if self.sh.clips.is_empty() {
            let cy = f.bottom() + (CLIP_H - CLIP_FIELD.bottom() - 40) / 2;
            icons::centered(c, "clipboard", 28, o.0 + CLIP_W / 2, cy - 22, th::t3());
            let (msg, sub) = if all == 0 {
                ("Niente negli appunti", "Quello che copi resta qui, anche dal telefono con Link.")
            } else {
                ("Nessun risultato", "Prova con altre parole.")
            };
            text::draw_centered(c, Font::Body, o.0 + CLIP_W / 2, cy + 6, msg, th::t2());
            text::draw_centered(c, Font::Small, o.0 + CLIP_W / 2, cy + 30, sub, th::t3());
        }
        let (nh, _) = text::metrics(Font::Body);
        for j in 0..CLIP_ROWS {
            let i = self.sh.clip_top + j;
            let Some((_, t)) = self.sh.clips.get(i) else { break };
            let r = at(o, Self::clip_row(j));
            let chosen = i == self.sh.clip_sel;
            let top = if j == 0 { 14 } else { 6 };
            let bottom = if j + 1 == CLIP_ROWS || i + 1 == self.sh.clips.len() { 14 } else { 6 };
            c.fill_squircle(r, [top, top, bottom, bottom], if chosen || hot(Part::Clip(i)) { th::fill_h() } else { th::fill() });
            // One line: the text's lines joined, its spaces folded.
            let line: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
            let lines = t.lines().count();
            let del = Rect::new(r.right() - 8 - 30, r.y + (r.h - 30) / 2, 30, 30);
            let w = del.x - 8 - (r.x + 14);
            let tail = if lines > 1 { format!("{lines} righe") } else { String::new() };
            let tw = if tail.is_empty() { 0 } else { text::width(Font::Small, &tail) + 10 };
            text::draw(c, Font::Body, r.x + 14, r.y + (r.h - nh) / 2, &text::fit(Font::Body, &line, w - tw), th::white());
            if !tail.is_empty() {
                let (sh_, _) = text::metrics(Font::Small);
                text::draw_right(c, Font::Small, del.x - 8, r.y + (r.h - sh_) / 2, &tail, th::t3());
            }
            if hot(Part::ClipDel(i)) {
                c.fill_circle(del.x + 15, del.y + 15, 15, th::fill_h());
            }
            icons::centered(c, "x", 14, del.x + 15, del.y + 15, if hot(Part::ClipDel(i)) { th::white() } else { th::t3() });
        }
        // How it works, and the sync with the phone.
        let (sh_, _) = text::metrics(Font::Small);
        let link = crate::connect::enabled() && !crate::connect::paired().is_empty();
        let foot = if link { "Invio incolla · Canc toglie · in sync con Link" } else { "Invio incolla · Canc toglie" };
        text::draw_centered(c, Font::Small, o.0 + CLIP_W / 2, o.1 + CLIP_H - 12 - sh_, foot, th::t3());
    }

    /// The dock's width follows its content.
    pub(super) fn sync_idle(&mut self, l: &mut Looper) {
        let need = self.idle_layout().need as f32;
        let before = self.sh.bar.final_geometry();
        self.sh.bar.set_idle_width(need, ms());
        if self.sh.bar.final_geometry() != before {
            self.damage_bar(l);
        }
    }

    /// Opens the launchpad, or closes it.
    pub(super) fn toggle_launcher(&mut self, l: &mut Looper) {
        if self.sh.locked || self.sh.ending.is_some() {
            return;
        }
        if self.sh.bar.state == BarState::Launch {
            self.go(l, BarState::Idle);
            return;
        }
        self.close_popup(l);
        self.sh.query.clear();
        self.sh.entries = apps::catalog();
        self.lp_groups();
        self.sh.card_press = None;
        self.sh.folder = None;
        self.sh.fold = Tween::at(0.0, 260, EASE);
        self.sh.page = 0;
        self.sh.found.clear();
        self.sh.index = Default::default();
        self.go(l, BarState::Launch);
    }

    /// Locks the computer: the bar becomes the keypad over the blurred
    /// wallpaper.
    pub(super) fn lock_screen(&mut self, l: &mut Looper) {
        if self.sh.locked {
            return;
        }
        self.close_popup(l);
        self.drag = None;
        let s = settings::get();
        self.sh.pin_len = if s.password.is_empty() { 0 } else { s.pin };
        self.sh.name = s.name.clone();
        self.sh.typed.clear();
        self.sh.ok_at = 0;
        self.sh.wrong_at = 0;
        self.sh.locked = true;
        self.sh.seen_notes = self.history.len();
        // The keys that locked it (Ctrl Shift L) must not wake it again.
        self.sh.typed_at = ms();
        self.sh.event = crate::gui::apps::calendar::next_event();
        self.sh.event_at = ms();
        self.sh.veil.set(ms(), 0.0);
        self.go(l, BarState::Lock);
        l.damage(self.screen());
    }

    /// From the lock screen to the password or the PIN (an account with
    /// no password just unlocks).
    fn open_unlock(&mut self, l: &mut Looper) {
        if !settings::has_password() {
            self.unlock(l);
            return;
        }
        let s = settings::get();
        self.sh.pin_len = if s.password.is_empty() { 0 } else { s.pin };
        self.sh.typed.clear();
        self.sh.wrong_at = 0;
        self.sh.typed_at = ms();
        self.sh.veil.set(ms(), 1.0);
        self.go(l, BarState::Unlock);
        l.damage(self.screen());
    }

    /// Back to the lock screen at rest (Esc, or no key for a while).
    fn back_to_lock(&mut self, l: &mut Looper) {
        self.sh.typed.clear();
        self.sh.wrong_at = 0;
        self.sh.event = crate::gui::apps::calendar::next_event();
        self.sh.event_at = ms();
        self.sh.veil.set(ms(), 0.0);
        self.go(l, BarState::Lock);
        l.damage(self.screen());
    }

    fn unlock(&mut self, l: &mut Looper) {
        self.sh.locked = false;
        self.sh.veil.set(ms(), 0.0);
        self.sh.typed.clear();
        self.sh.ok_at = 0;
        self.sh.wrong_at = 0;
        self.last_input = ms();
        self.minute = u64::MAX;
        self.go(l, BarState::Idle);
        l.damage(self.screen());
    }

    fn try_unlock(&mut self, l: &mut Looper) {
        if settings::check_password(&self.sh.typed) {
            self.sh.ok_at = ms();
        } else {
            self.sh.wrong_at = ms();
        }
        self.damage_bar(l);
    }

    fn pin_digit(&mut self, l: &mut Looper, d: Option<u8>) {
        if self.sh.ok_at != 0 || self.sh.wrong_at != 0 {
            return;
        }
        match d {
            Some(d) if (self.sh.typed.len() as u32) < self.sh.pin_len => self.sh.typed.push((b'0' + d) as char),
            None => {
                self.sh.typed.pop();
            }
            _ => {}
        }
        if self.sh.pin_len > 0 && self.sh.typed.len() as u32 == self.sh.pin_len {
            self.try_unlock(l);
        }
        self.damage_bar(l);
    }

    fn lock_key(&mut self, l: &mut Looper, k: KeyEvent) {
        if self.sh.bar.state == BarState::Lock {
            let settling = ms().saturating_sub(self.sh.typed_at) < 600;
            if settling || k.key == Key::Escape || k.key == Key::Lock || k.ctrl || k.alt {
                return;
            }
            self.open_unlock(l);
            // The key that woke it is the first of the PIN or the password.
            if self.sh.bar.state != BarState::Unlock || !matches!(k.key, Key::Char(_)) {
                return;
            }
        }
        self.sh.typed_at = ms();
        if k.key == Key::Escape {
            if self.sh.typed.is_empty() {
                self.back_to_lock(l);
            } else {
                self.sh.typed.clear();
                self.damage_bar(l);
            }
            return;
        }
        if self.sh.pin_len > 0 {
            match k.key {
                Key::Char(c) if c.is_ascii_digit() => self.pin_digit(l, Some(c as u8 - b'0')),
                Key::Backspace => self.pin_digit(l, None),
                _ => {}
            }
            return;
        }
        if self.sh.ok_at != 0 || self.sh.wrong_at != 0 {
            return;
        }
        match k.key {
            Key::Enter => self.try_unlock(l),
            _ => {
                ui::edit_text(&mut self.sh.typed, &k, 64);
            }
        }
        self.damage_bar(l);
    }

    /// Powers off or restarts after the bar's animation (the apps close
    /// at once).
    pub(super) fn start_ending(&mut self, l: &mut Looper, how: Ending) {
        if self.sh.ending.is_some() {
            return;
        }
        crate::fs::sync_all();
        for w in self.windows.iter_mut() {
            w.app.close();
        }
        self.close_popup(l);
        self.drag = None;
        self.sh.ending = Some((how, ms()));
        self.go(l, BarState::Spin);
        self.sh.black.set(ms(), 0.78);
        l.damage(self.screen());
    }

    fn ending_step(&mut self, l: &mut Looper) {
        let Some((how, since)) = self.sh.ending else { return };
        let t = ms().saturating_sub(since);
        let (step, last) = match how {
            Ending::PowerOff => (POWER_OFF_MS, BarState::Off),
            Ending::Restart => (RESTART_MS, BarState::Boot),
        };
        if t >= step && self.sh.bar.state == BarState::Spin {
            self.go(l, last);
            self.sh.black.set(ms(), 1.0);
            l.damage(self.screen());
        }
        if t >= step + LAST_MS {
            match how {
                Ending::Restart => crate::acpi::reboot(),
                Ending::PowerOff => crate::acpi::power_off(),
            }
        }
    }

    // ------------------------------------------------------------------
    // Notifications, levels, charge

    /// A notification: it comes out of the bar (or waits for it), or with
    /// "Non disturbare" the bar only says that one came.
    pub(super) fn shell_notify(&mut self, l: &mut Looper, title: String, body: String, icon: String) {
        if self.quiet {
            self.transient(l, BarState::Silent, SILENT_MS);
            return;
        }
        let app = apps::BUILT_IN.iter().find(|(_, _, i)| *i == icon).map_or("justOS", |(_, n, _)| justlang::app_name(n));
        if self.sh.queue.len() >= 5 {
            self.sh.queue.pop_front();
        }
        self.sh.queue.push_back(Note { title, body, icon, app: String::from(app) });
        self.next_note(l);
    }

    /// The next notification out of the bar, when the dock is at rest and
    /// none is showing: it rises over the bar, which stays the dock.
    fn next_note(&mut self, l: &mut Looper) {
        if self.sh.queue.is_empty() || self.sh.bar.state != BarState::Idle || self.sh.note_at != 0 || self.sh.locked {
            return;
        }
        self.sh.note = self.sh.queue.pop_front();
        self.sh.note_at = ms();
        self.sh.note_back = 0;
        self.damage_bar(l);
    }

    /// The mini pill goes back into the bar now (the bar leaving the dock).
    fn dismiss_note(&mut self, l: &mut Looper) {
        if self.sh.note_at == 0 {
            return;
        }
        let now = ms();
        if self.sh.note_back == 0 && now < self.sh.note_at + NOTE_STAY_MS as u64 {
            // Back in from where it is.
            self.sh.note_back = now.max(self.sh.note_at);
        }
        self.damage_bar(l);
    }

    /// The mini pill clicked: the bar grows into the whole notification
    /// (icon, app, title, text) for a while, then goes back to the dock.
    fn expand_note(&mut self, l: &mut Looper) {
        if self.sh.note.is_none() {
            return;
        }
        // At once, on the same spring: the pill goes back into the bar, a
        // drop into water, while the bar grows up into the notification.
        if let Some(d) = self.note_drop() {
            self.sh.merge_from = d;
            self.sh.merge_at = ms().max(1);
        }
        self.sh.note_at = 0;
        self.transient(l, BarState::Notify, NOTIFY_MS);
        self.damage_bar(l);
    }

    /// The clicked pill on its way back into the bar; None once it is in.
    fn merge_drop(&self) -> Option<Drop> {
        if self.sh.merge_at == 0 {
            return None;
        }
        let t = ms().saturating_sub(self.sh.merge_at).min(u32::MAX as u64) as u32;
        let from = self.sh.merge_from;
        (t < DROP_MS).then(|| Drop::back(t, from))
    }

    /// The mini notification's drop: out of the bar, then (after a while,
    /// or sooner) back in from where it is. None while there is none.
    fn note_drop(&self) -> Option<Drop> {
        if self.sh.note_at == 0 {
            return None;
        }
        let (now, at) = (ms(), self.sh.note_at);
        let back = if self.sh.note_back != 0 { self.sh.note_back } else { at + NOTE_STAY_MS as u64 };
        let out = |t: u64| Drop::out(t.saturating_sub(at).min(u32::MAX as u64) as u32);
        if now < back {
            return Some(out(now));
        }
        let from = out(back);
        let t = (now - back).min(u32::MAX as u64) as u32;
        (t < DROP_MS).then(|| Drop::back(t, from))
    }

    /// The mini pill's width in units: the app's icon and the title.
    fn pill_w(&self) -> i32 {
        let title = self.sh.note.as_ref().map_or("", |n| n.title.as_str());
        (PILL_PAD + PILL_ICON + 12 + text::width(Font::Strong15, title) + 18 + text::width(Font::Label13, "ora") + 16).min(PILL_MAX_W)
    }

    /// The notification's mini pill as the drop `d`, like a drop of water:
    /// a round drop rises out of the top of the dock and parts from it and,
    /// while it still rises, widens into the pill.
    fn toast_rect(&self, d: Drop) -> Rect {
        self.toast_shape(d).0
    }

    /// [`toast_rect`](Self::toast_rect), its corner, and how far it has
    /// widened (0..1).
    fn toast_shape(&self, d: Drop) -> (Rect, i32, f32) {
        let m = self.main_mon();
        let g = self.sh.bar.geometry(ms());
        let k = g.k;
        let cx = m.x as f32 + g.x + g.w / 2.0;
        let top = m.y as f32 + g.y;
        let (w1, h1) = (self.pill_w() as f32 * k, PILL_H as f32 * k);
        let y1 = top - 10.0 * k - h1;
        // A drop that grows as it rises, from inside the dock's top, and
        // widens as it goes.
        let lift = d.lift.max(0.0);
        let h = 24.0 * k + (h1 - 24.0 * k) * lift.min(1.0);
        let mid = (top + 4.0 * k + h / 2.0) + (y1 + h1 / 2.0 - top - 4.0 * k - h / 2.0) * lift;
        let w = h + (w1 - h) * d.widen;
        let wide = d.widen.clamp(0.0, 1.0);
        let rad = (h / 2.0 + (PILL_R as f32 * k - h / 2.0) * wide).min(w / 2.0).min(h / 2.0);
        (Rect::new(round(cx - w / 2.0), round(mid - h / 2.0), round(w), round(h)), round(rad), wide)
    }

    /// The song's capsule beside the dock where it is going, on the screen
    /// (None while it is in).
    fn capsule_rect(&self) -> Option<Rect> {
        let (mut cg, _) = self.sh.bar.split_geometry(u64::MAX / 2)?;
        cg.x += self.wave_extra() * cg.k / 2.0;
        Some(self.geom_rect(cg))
    }

    /// The capsule's pause (or play) and skip, joined, in its view's
    /// units: pause is the group's active item, a white pill.
    fn capsule_buttons() -> [Rect; 2] {
        let (vw, vh) = (jbar::SPLIT_W as i32, jbar::IDLE_H as i32);
        let next = Rect::new(vw - 16 - CAP_NEXT_W, (vh - CAP_BTN_H) / 2, CAP_NEXT_W, CAP_BTN_H);
        let play = Rect::new(next.x - 3 - CAP_PLAY_W, next.y, CAP_PLAY_W, CAP_BTN_H);
        [play, next]
    }

    /// The control centre's pause (or play) and skip, joined, in the
    /// box of what plays.
    fn cc_buttons() -> [Rect; 2] {
        let (c3, r0) = (CC_COLS[3], CC_ROWS[0]);
        let h = 34;
        let y = r0.0 + (r0.1 - h) / 2;
        let next = Rect::new(c3.0 + c3.1 - 12 - 34, y, 34, h);
        let play = Rect::new(next.x - 3 - 42, y, 42, h);
        [play, next]
    }

    /// The player's ButtonGroup: shuffle, back, pause (the active pill),
    /// skip, repeat.
    fn music_buttons() -> [(Part, Rect); 5] {
        let ws = [(Part::Shuffle, 46), (Part::Prev, 52), (Part::MPlay, 70), (Part::MNext, 52), (Part::Repeat, 46)];
        let mut x = 16;
        ws.map(|(p, w)| {
            let r = Rect::new(x, MUSIC_BTN_Y, w, MUSIC_BTN_H);
            x += w + 3;
            (p, r)
        })
    }

    /// The capsule's button under (`x`, `y`) on the screen.
    fn capsule_part(&self, cap: Rect, k: f32, x: i32, y: i32) -> Part {
        let (lx, ly) = (((x - cap.x) as f32 / k) as i32, ((y - cap.y) as f32 / k) as i32);
        let [play, next] = Self::capsule_buttons();
        if play.contains(lx, ly) {
            Part::Play
        } else if next.contains(lx, ly) {
            Part::Next
        } else {
            Part::NowPlaying
        }
    }

    pub(super) fn volume_key(&mut self, l: &mut Looper, key: Key) {
        let v = crate::dev::audio::volume();
        let next = match key {
            Key::VolumeUp => (v + VOLUME_STEP).min(100),
            Key::VolumeDown => v.saturating_sub(VOLUME_STEP),
            _ if v > 0 => {
                UNMUTE.store(v, Ordering::Relaxed);
                0
            }
            _ => UNMUTE.load(Ordering::Relaxed).max(VOLUME_STEP),
        };
        crate::gui::change_volume(next);
        self.sh.levels = (crate::dev::audio::volume(), crate::gui::brightness());
        self.show_hud(l, Level::Volume);
    }

    fn show_hud(&mut self, l: &mut Looper, lv: Level) {
        self.sh.level = lv;
        if !self.transient(l, BarState::Hud, HUD_MS) {
            self.damage_bar(l);
        }
    }

    fn set_level(&mut self, l: &mut Looper, lv: Level, v: u32) {
        match lv {
            Level::Volume => crate::gui::change_volume(v.min(100)),
            Level::Brightness => {
                crate::gui::set_brightness(v.clamp(20, 100));
                l.damage_over(self.screen());
            }
            Level::Keyboard => crate::acpi::kbdlight::set_percent(v),
        }
        self.sh.levels = (crate::dev::audio::volume(), crate::gui::brightness());
        self.sh.level = lv;
        self.damage_bar(l);
    }

    /// The pointer at (`x`, `y`) while dragging a slider of the bar.
    pub(super) fn slide(&mut self, l: &mut Looper, x: i32, y: i32) {
        match self.drag {
            Some(Drag::Volume) | Some(Drag::Brightness) => {
                let (p, lv) = if matches!(self.drag, Some(Drag::Volume)) {
                    (Part::Volume, Level::Volume)
                } else {
                    (Part::Brightness, Level::Brightness)
                };
                if let Some(r) = self.part_rect(p) {
                    let v = ((r.bottom() - y) * 100 / r.h.max(1)).clamp(0, 100) as u32;
                    self.set_level(l, lv, v);
                }
            }
            Some(Drag::Hud) => {
                if let Some(r) = self.part_rect(Part::Hud) {
                    let k = self.sh.bar.final_geometry().k;
                    let (x0, w) = (r.x + round(6.0 * k), round(276.0 * k).max(1));
                    let v = ((x - x0) * 100 / w).clamp(0, 100) as u32;
                    let lv = self.sh.level;
                    self.set_level(l, lv, v);
                    // Still being moved: it stays.
                    self.transient(l, BarState::Hud, HUD_MS);
                }
            }
            Some(Drag::MVol) => {
                let k = self.sh.bar.final_geometry().k;
                if let Some(r) = self.part_rect(Part::MVol) {
                    let (x0, w) = (r.x + round(4.0 * k), (r.w - round(8.0 * k)).max(1));
                    let v = ((x - x0) * 100 / w).clamp(0, 100) as u32;
                    self.set_level(l, Level::Volume, v);
                }
            }
            Some(Drag::Seek) => {
                if let Some(r) = self.part_rect(Part::Seek) {
                    self.sh.seek = Some(((x - r.x) * 1000 / r.w.max(1)).clamp(0, 1000) as u32);
                    self.damage_bar(l);
                }
            }
            _ => {}
        }
    }

    /// The button went up: true if it was a drag of the bar's.
    pub(super) fn shell_release(&mut self, l: &mut Looper) -> bool {
        if let Some((g, _, _)) = self.sh.card_press.take() {
            if self.sh.bar.state == BarState::Launch {
                self.open_folder(l, g);
            }
            return true;
        }
        match self.drag {
            Some(Drag::Volume) | Some(Drag::Brightness) | Some(Drag::Hud) | Some(Drag::MVol) => {
                self.drag = None;
                true
            }
            Some(Drag::Seek) => {
                self.drag = None;
                if let Some(v) = self.sh.seek.take() {
                    self.media(l, wm::Media::Seek(v));
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn media(&mut self, l: &mut Looper, m: wm::Media) {
        let Some(id) = self.sh.song.as_ref().map(|s| s.id) else { return };
        if let Some(w) = self.window_mut(id) {
            if w.app.media(m) {
                l.damage(w.bounds());
            }
        }
        self.refresh_song(l);
    }

    /// The song loaded, for the desktop's widget: its title, its album,
    /// whether it plays, where it is and how long it is (seconds), and its
    /// window.
    pub(super) fn playing(&self) -> Option<(&str, &str, bool, u32, u32, u32)> {
        self.sh.song.as_ref().map(|s| (s.title.as_str(), s.album.as_str(), s.playing, s.pos, s.len, s.id))
    }

    /// Whether the song's capsule is beside the dock, or on its way back
    /// into it.
    fn capsule_out(&self) -> bool {
        self.sh.song.is_some() || self.sh.song_was.is_some()
    }

    fn refresh_song(&mut self, l: &mut Looper) {
        let mut song = None;
        for w in &self.windows {
            if let Some(wm::Live::Music { title, album, pos, len, playing, shuffle, repeat }) = w.app.activity() {
                song = Some(Song { id: w.id, title, album, pos, len, playing, shuffle, repeat });
                break;
            }
        }
        if song != self.sh.song {
            let shape = song.is_some() != self.sh.song.is_some();
            self.sh.song_was = if song.is_none() { self.sh.song.take() } else { None };
            self.sh.song = song;
            self.sh.bar.set_music(self.sh.song.is_some(), ms());
            if shape {
                self.sync_idle(l);
            }
            self.damage_bar(l);
        }
    }

    fn refresh_lists(&mut self) {
        self.sh.nets = crate::net::wifi::networks();
        self.sh.nets.sort_by_key(|n| (!n.connected, !n.saved, -(n.rssi as i32)));
        self.sh.devs = crate::bt::devices();
        self.sh.lists_at = ms();
    }

    fn open_sub(&mut self, l: &mut Looper, s: BarState) {
        if s == BarState::CcWifi {
            crate::net::wifi::scan();
        }
        self.refresh_lists();
        self.go(l, s);
    }

    fn refresh_apps(&mut self) {
        self.sh.apps = crate::freeze::apps();
        self.sh.lists_at = ms();
    }

    /// The "Attività" page. The first look only marks where the programs'
    /// processor time stands: the shares come from the next one.
    fn open_apps(&mut self, l: &mut Looper) {
        self.refresh_apps();
        self.go(l, BarState::CcApps);
    }

    /// The row of program `i` on the "Attività" page.
    fn apps_row(i: usize) -> Rect {
        Rect::new(12, 84 + i as i32 * 56, 416, 54)
    }

    fn freeze_press(&mut self, l: &mut Looper, i: usize) {
        let Some(a) = self.sh.apps.get(i).cloned() else { return };
        if a.frozen {
            crate::freeze::thaw(a.pid);
        } else if let Err(e) = crate::freeze::freeze(a.pid) {
            crate::println!("freeze: {}: {e}", a.name);
        }
        let frozen = crate::freeze::is_frozen(a.pid);
        for x in self.sh.apps.iter_mut().filter(|x| x.pid == a.pid) {
            x.frozen = frozen;
        }
        self.damage_bar(l);
    }

    fn row_press(&mut self, l: &mut Looper, i: usize) {
        if self.sh.bar.state == BarState::CcWifi {
            let Some(n) = self.sh.nets.get(i).cloned() else { return };
            if n.connected {
                return;
            }
            if n.saved || n.security == Security::Open {
                if crate::net::wifi::connect(&n.name, None).is_ok() {
                    self.sh.joining = Some((n.name.clone(), ms()));
                }
            } else {
                // A password is needed: Settings asks for it.
                self.go(l, BarState::Idle);
                apps::settings_at_wifi();
                self.open_id(l, "settings");
            }
        } else {
            let Some(d) = self.sh.devs.get(i).cloned() else { return };
            let addr = d.addr.clone();
            let what = (d.paired, d.connected);
            self.sh.joining = Some((d.name.clone(), ms()));
            crate::task::spawn("bar-bt", move || {
                let _ = match what {
                    (false, _) => crate::bt::pair(&addr),
                    (true, false) => crate::bt::parse_addr(&addr).map_or(Ok(()), |a| crate::bt::connect(&a)),
                    (true, true) => {
                        if let Some(a) = crate::bt::parse_addr(&addr) {
                            crate::bt::disconnect(&a);
                        }
                        Ok(())
                    }
                };
                crate::dev::input::wake_gui_soon();
            });
        }
        self.damage_bar(l);
    }

    fn wifi_connected() -> bool {
        crate::net::wifi::status().is_some_and(|s| s.state == WifiState::Connected)
    }

    // ------------------------------------------------------------------
    // Input

    /// A press: true if the bar (or what it opened) took it.
    pub(super) fn shell_press(&mut self, l: &mut Looper, x: i32, y: i32) -> bool {
        if self.sh.ending.is_some() {
            return true;
        }
        let s = self.sh.bar.state;
        if self.sh.locked && s == BarState::Lock {
            self.open_unlock(l);
            return true;
        }
        if self.sh.locked && s == BarState::Unlock && self.part_at(x, y).is_none() && !self.bar_rest().contains(x, y) {
            // A click on the picture: back to the lock screen.
            if self.sh.typed.is_empty() {
                self.back_to_lock(l);
            }
            return true;
        }
        if let Some(p) = self.part_at(x, y) {
            self.press_part(l, p, x, y);
            return true;
        }
        if self.bar_hidden() {
            return false;
        }
        if self.bar_rest().contains(x, y) {
            return true;
        }
        match s {
            BarState::Launch => {
                self.go(l, BarState::Idle);
                true
            }
            // The question waits for an answer, the alarm too.
            BarState::Ask | BarState::Alarm => true,
            s if s.dims_desktop() => {
                self.go(l, BarState::Idle);
                true
            }
            BarState::Prep => {
                // Put away: the click goes on to what is under it.
                self.sh.prep_hidden = true;
                self.go(l, BarState::Idle);
                false
            }
            BarState::Lock | BarState::Unlock | BarState::Spin | BarState::Boot | BarState::Off => true,
            _ => false,
        }
    }

    fn press_part(&mut self, l: &mut Looper, p: Part, x: i32, y: i32) {
        let lists = matches!(self.sh.bar.state, BarState::CcWifi | BarState::CcBt);
        match p {
            Part::Logo => self.toggle_launcher(l),
            Part::App(i) => {
                if let Some(item) = self.bar_items().get(i).cloned() {
                    self.bounce_icon(&item.kind);
                    self.dock_press(l, &item);
                }
            }
            Part::NowPlaying => self.go(l, BarState::Music),
            Part::Status => {
                self.refresh_lists();
                self.go(l, BarState::Control);
            }
            Part::Submit => {
                if self.sh.ok_at == 0 && self.sh.wrong_at == 0 {
                    self.sh.typed_at = ms();
                    self.try_unlock(l);
                }
            }
            Part::Field => {}
            // The cable has nothing to choose here: its page in Settings.
            Part::Wifi | Part::WifiMore if crate::net::wifi::status().is_none() && crate::net::wired().is_some() => {
                self.go(l, BarState::Idle);
                apps::settings_at_wifi();
                self.open_id(l, "settings");
            }
            Part::Wifi => {
                if Self::wifi_connected() {
                    crate::net::wifi::disconnect();
                } else {
                    self.open_sub(l, BarState::CcWifi);
                }
            }
            Part::WifiMore => self.open_sub(l, BarState::CcWifi),
            Part::Bt => {
                if crate::bt::present() {
                    let on = crate::bt::powered();
                    crate::task::spawn("bar-bt", move || {
                        crate::bt::set_powered(!on);
                        crate::dev::input::wake_gui_soon();
                    });
                }
            }
            Part::BtMore => self.open_sub(l, BarState::CcBt),
            Part::Quiet => self.quiet = !self.quiet,
            Part::Volume => {
                self.drag = Some(Drag::Volume);
                self.slide(l, x, y);
            }
            Part::Brightness => {
                self.drag = Some(Drag::Brightness);
                self.slide(l, x, y);
            }
            Part::Art => {
                if self.sh.song.is_some() {
                    self.go(l, BarState::Music);
                } else {
                    self.go(l, BarState::Idle);
                    self.open_id(l, "music");
                }
            }
            Part::Play => {
                if self.sh.song.is_some() {
                    self.media(l, wm::Media::Toggle);
                } else {
                    self.go(l, BarState::Idle);
                    self.open_id(l, "music");
                }
            }
            Part::Next => self.media(l, wm::Media::Next),
            Part::Lock => self.lock_screen(l),
            Part::Restart => self.start_ending(l, Ending::Restart),
            Part::PowerOff => self.go(l, BarState::Power),
            Part::Battery | Part::AppsMore => self.open_apps(l),
            Part::Freeze(i) => self.freeze_press(l, i),
            Part::Clip(i) => self.clip_paste(l, i),
            Part::ClipDel(i) => {
                if let Some(&(h, _)) = self.sh.clips.get(i) {
                    ui::forget_clip(Some(h));
                }
                self.filter_clips();
                self.damage_bar(l);
            }
            Part::ClipClear => {
                ui::forget_clip(None);
                self.filter_clips();
                self.damage_bar(l);
            }
            // The tiles act when the files are let go on them.
            Part::DropAct(_) => {}
            Part::Account => {
                self.go(l, BarState::Idle);
                self.open_id(l, "settings");
            }
            Part::Gear => {
                self.go(l, BarState::Idle);
                self.open_id(l, "settings");
            }
            Part::Back => self.go(l, BarState::Control),
            Part::Tab(0) => {
                self.refresh_lists();
                self.go(l, BarState::Control);
            }
            Part::Tab(_) => self.open_notes(l),
            Part::Month => {
                self.go(l, BarState::Idle);
                self.open_id(l, "calendar");
            }
            Part::NoteDel(i) => {
                // Newest first on the screen, newest last in the list.
                if i < self.history.len() {
                    let at = self.history.len() - 1 - i;
                    self.history.remove(at);
                }
                self.clamp_notes();
                self.damage_bar(l);
            }
            Part::ClearAll => {
                self.history.clear();
                self.sh.notes_top = 0;
                self.damage_bar(l);
            }
            Part::Switch => {
                if self.sh.bar.state == BarState::CcWifi {
                    if Self::wifi_connected() {
                        crate::net::wifi::disconnect();
                    } else {
                        crate::net::wifi::scan();
                    }
                } else if let Some((_, _, on)) = crate::bt::adapter() {
                    crate::task::spawn("bar-bt", move || {
                        crate::bt::set_powered(!on);
                        crate::dev::input::wake_gui_soon();
                    });
                }
            }
            Part::Row(i) => self.row_press(l, i),
            Part::More if self.sh.bar.state == BarState::CcApps => {
                self.go(l, BarState::Idle);
                self.open_id(l, "monitor");
            }
            Part::More => {
                let wifi = self.sh.bar.state == BarState::CcWifi;
                self.go(l, BarState::Idle);
                if wifi {
                    apps::settings_at_wifi();
                } else {
                    apps::settings_at_bluetooth();
                }
                self.open_id(l, "settings");
            }
            Part::Hud => {
                self.drag = Some(Drag::Hud);
                self.slide(l, x, y);
            }
            // The mini pill: the bar takes it in and becomes the
            // notification; a click on that puts it away.
            Part::Note | Part::NoteClose if self.sh.bar.state == BarState::Notify => self.go(l, BarState::Idle),
            Part::NoteClose => {}
            Part::Like => {
                if let Some(t) = self.sh.song.as_ref().map(|s| s.title.clone()) {
                    match self.sh.liked.iter().position(|x| *x == t) {
                        Some(i) => {
                            self.sh.liked.remove(i);
                        }
                        None => self.sh.liked.push(t),
                    }
                }
            }
            // Where the sound goes: the Bluetooth devices.
            Part::Cast => self.open_sub(l, BarState::CcBt),
            Part::MVol => {
                self.drag = Some(Drag::MVol);
                self.slide(l, x, y);
            }
            Part::Note => self.expand_note(l),
            Part::Shuffle => self.media(l, wm::Media::Shuffle),
            Part::Prev => self.media(l, wm::Media::Prev),
            Part::MPlay => self.media(l, wm::Media::Toggle),
            Part::MNext => self.media(l, wm::Media::Next),
            Part::Repeat => self.media(l, wm::Media::Repeat),
            Part::Seek => {
                self.drag = Some(Drag::Seek);
                self.slide(l, x, y);
            }
            Part::Cancel if self.sh.bar.state == BarState::Prep => crate::gui::apps::winprep::stop(),
            Part::Confirm if self.sh.bar.state == BarState::Prep => crate::gui::apps::winprep::again(),
            Part::Cancel => self.go(l, BarState::Control),
            Part::Confirm => self.start_ending(l, Ending::PowerOff),
            Part::Choice(i) => self.answer_ask(l, i),
            Part::Bell(i) => self.answer_bell(l, i),
            Part::Cell(i) => self.lp_open(l, i),
            Part::Found(i) => self.choose_found(l, i),
            Part::Dot(p) => {
                self.sh.page = p;
                l.damage_over(self.screen());
            }
            // It opens when let go: dragged, it goes onto the desktop.
            Part::Folder(g) => self.sh.card_press = Some((g, x, y)),
            Part::FolderBg => {}
            Part::FolderOut => self.close_folder(l),
            Part::FolderPin => {
                if let Some(name) = self.sh.folder.and_then(|g| self.sh.groups.get(g)).map(|g| g.0.clone()) {
                    if self.folder_pinned(&name) {
                        self.unpin_folder(l, &name);
                    } else {
                        self.pin_folder(l, &name);
                    }
                    l.damage_over(self.screen());
                }
            }
        }
        if lists {
            self.refresh_lists();
        }
        self.damage_bar(l);
    }

    /// A key: true if the bar took it.
    pub(super) fn shell_key(&mut self, l: &mut Looper, k: KeyEvent) -> bool {
        if self.sh.ending.is_some() {
            return true;
        }
        if self.sh.locked {
            self.lock_key(l, k);
            return true;
        }
        let s = self.sh.bar.state;
        if k.key == Key::Super {
            if self.sh.fs.super_alone() {
                self.sync_hidden(l);
            }
            return true;
        }
        if s == BarState::Launch {
            self.launch_key(l, k);
            return true;
        }
        if s == BarState::Ask {
            self.ask_key(l, k);
            return true;
        }
        if s == BarState::Alarm {
            self.bell_key(l, k);
            return true;
        }
        if s == BarState::Clips {
            self.clips_key(l, k);
            return true;
        }
        if k.key == Key::Escape {
            if s != BarState::Idle && s != BarState::Lock {
                if s == BarState::Prep {
                    self.sh.prep_hidden = true;
                }
                let back = s.back().unwrap_or(BarState::Idle);
                self.go(l, back);
                return true;
            }
            if self.sh.fs.esc_exits(true) {
                if let Some(id) = self.sh.fs.window {
                    self.full(l, id);
                }
                return true;
            }
        }
        false
    }

    fn launch_key(&mut self, l: &mut Looper, k: KeyEvent) {
        if k.key == Key::Escape && self.sh.folder.is_some() && self.sh.fold.target() > 0.0 {
            return self.close_folder(l);
        }
        match k.key {
            Key::Escape => return self.go(l, BarState::Idle),
            Key::Enter => {
                let list = self.lp_list();
                if let Some(&i) = list.first() {
                    self.lp_open(l, i);
                } else if !self.sh.found.is_empty() {
                    self.choose_found(l, 0);
                }
                return;
            }
            Key::Left | Key::PageUp if self.sh.query.is_empty() => self.sh.page = self.sh.page.saturating_sub(1),
            Key::Right | Key::PageDown if self.sh.query.is_empty() => self.sh.page += 1,
            _ => {
                if ui::edit_text(&mut self.sh.query, &k, 40) {
                    self.sh.page = 0;
                    // A search takes the place of the folders.
                    self.sh.folder = None;
                    self.sh.fold = Tween::at(0.0, 260, EASE);
                    self.sh.found =
                        if self.sh.query.trim().is_empty() { Vec::new() } else { apps::search::find(&self.sh.query, &mut self.sh.index) };
                }
            }
        }
        self.clamp_page();
        l.damage_over(self.screen());
    }

    fn clamp_page(&mut self) {
        let pages = self.lp_pages();
        self.sh.page = self.sh.page.min(pages - 1);
    }

    /// The wheel: true if the bar took it.
    pub(super) fn shell_wheel(&mut self, l: &mut Looper, lines: i32) -> bool {
        let (x, y) = self.mouse;
        match self.sh.bar.state {
            BarState::Launch if self.sh.folder.is_some() => {
                let rows = self.sh.folder.and_then(|g| self.sh.groups.get(g)).map_or(0, |g| g.1.len());
                let f = self.folder_layout();
                let max = rows.div_ceil(f.cols).saturating_sub(f.rows);
                let top = self.sh.folder_top as i32 + lines.signum();
                self.sh.folder_top = (top.max(0) as usize).min(max);
                l.damage_over(self.screen());
                true
            }
            BarState::Launch => {
                let now = ms();
                if now.saturating_sub(self.sh.wheel_at) >= 450 && self.sh.query.is_empty() {
                    self.sh.wheel_at = now;
                    self.sh.page = if lines > 0 { self.sh.page + 1 } else { self.sh.page.saturating_sub(1) };
                    self.clamp_page();
                    l.damage_over(self.screen());
                }
                true
            }
            BarState::Idle if self.part_at(x, y) == Some(Part::Status) => {
                let v = self.sh.levels.0 as i32 - lines * 5;
                self.set_level(l, Level::Volume, v.clamp(0, 100) as u32);
                self.show_hud(l, Level::Volume);
                true
            }
            BarState::Clips => {
                let max = self.sh.clips.len().saturating_sub(CLIP_ROWS);
                let top = self.sh.clip_top as i32 + lines.signum();
                self.sh.clip_top = (top.max(0) as usize).min(max);
                self.damage_bar(l);
                self.bar_rest().contains(x, y)
            }
            BarState::Notes => {
                let top = self.sh.notes_top as i32 + lines.signum();
                self.sh.notes_top = top.max(0) as usize;
                self.clamp_notes();
                self.damage_bar(l);
                self.bar_rest().contains(x, y)
            }
            BarState::Control => match self.part_at(x, y) {
                Some(Part::Volume) => {
                    let v = self.sh.levels.0 as i32 - lines * 5;
                    self.set_level(l, Level::Volume, v.clamp(0, 100) as u32);
                    true
                }
                Some(Part::Brightness) => {
                    let v = self.sh.levels.1 as i32 - lines * 5;
                    self.set_level(l, Level::Brightness, v.clamp(0, 100) as u32);
                    true
                }
                _ => self.bar_rest().contains(x, y),
            },
            _ => self.bar_rest().contains(x, y),
        }
    }

    /// The pointer moved (no button held, or not on a slider): the parts
    /// light up, the bar peeks over a full-screen window.
    pub(super) fn shell_move(&mut self, l: &mut Looper, _x: i32, y: i32) {
        let (x, _) = self.mouse;
        let m = self.main_mon();
        let k = self.bar_scale();
        if self.sh.fs.pointer(y - m.y, m.h, k, ms()) {
            self.sync_hidden(l);
        }
        self.wave_pointer(l, x, y);
        let p = self.part_at(x, y);
        if p != self.sh.hover {
            self.sh.hover = p;
            self.damage_bar(l);
            if self.sh.bar.state == BarState::Launch {
                l.damage_over(self.screen());
            }
        }
    }

    /// A click in a window closes a peek the logo key opened.
    pub(super) fn shell_window_click(&mut self, l: &mut Looper) {
        if self.sh.fs.click_in_window() {
            self.sync_hidden(l);
        }
    }

    // ------------------------------------------------------------------
    // The launchpad

    /// The apps the query matches (indices into the entries).
    fn lp_list(&self) -> Vec<usize> {
        let q = self.sh.query.trim();
        // The app's name as shown (in the system's language) or as it is.
        let name = |i: usize| &self.sh.entries[i].name;
        let by_name = |i: usize| q.is_empty() || launchpad::matches(name(i), q) || launchpad::matches(&justlang::tr(name(i)), q);
        let by_word =
            |i: usize| matches!(self.sh.entries[i].launch, Launch::App(id) if apps::keyword_matches(id, &q.to_lowercase()));
        // Those found by their name first: Enter opens the first.
        let mut out: Vec<usize> = (0..self.sh.entries.len()).filter(|&i| by_name(i)).collect();
        out.extend((0..self.sh.entries.len()).filter(|&i| !by_name(i) && by_word(i)));
        out
    }

    fn lp_open(&mut self, l: &mut Looper, i: usize) {
        let Some(e) = self.sh.entries.get(i).map(|e| e.launch.clone()) else { return };
        let name = self.sh.entries[i].name.clone();
        self.sh.recent.retain(|n| *n != name);
        self.sh.recent.insert(0, name);
        self.sh.recent.truncate(4);
        self.launched_from = self.cell_icon(i).map(|r| (r, ms()));
        self.go(l, BarState::Idle);
        self.launch(l, e);
    }

    /// Where the launchpad shows app `i`'s icon now.
    fn cell_icon(&self, i: usize) -> Option<Rect> {
        let top_square = |r: Rect, size: i32| Rect::new(r.x + (r.w - size) / 2, r.y, size, size);
        if self.sh.folder.is_some() {
            let size = launchpad::ICON.min(launchpad::FOLDER_CELL_W);
            return self.folder_cells().into_iter().find(|(j, _)| *j == i).map(|(_, r)| top_square(r, size));
        }
        for (g, card) in self.lp_cards() {
            if let Some((_, r)) = self.card_icons(g, card).0.into_iter().find(|(j, _)| *j == i) {
                return Some(Rect::new(r.x, r.y, r.w, r.w));
            }
        }
        self.lp_cells().into_iter().find(|(j, _)| *j == i).map(|(_, r)| top_square(r, launchpad::ICON))
    }

    /// Does what a search result is for: copies a result, opens the rest.
    fn choose_found(&mut self, l: &mut Looper, i: usize) {
        let Some(f) = self.sh.found.get(i) else { return };
        let (copy, launch) = (f.copy.clone(), f.launch.clone());
        self.go(l, BarState::Idle);
        if let Some(v) = copy {
            ui::copy(&v);
            self.notify(l, String::from("Calcolo"), format!("{v} copiato negli appunti."), String::from("calculator"));
            return;
        }
        if let Some(e) = launch {
            self.launch(l, e);
        }
    }

    /// The cells of the page shown: (entry, rectangle on the screen).
    fn lp_cells(&self) -> Vec<(usize, Rect)> {
        if self.lp_library() {
            return Vec::new();
        }
        let m = self.main_mon();
        let lay = launchpad::layout(m.w, m.h);
        let list = self.lp_list();
        let per = lay.per_page();
        let page = self.sh.page.min(lay.pages(list.len()) - 1);
        list.iter()
            .skip(page * per)
            .take(per)
            .enumerate()
            .map(|(j, &i)| {
                let (x, y, cw) = lay.cell(j);
                (i, Rect::new(m.x + x, m.y + y, cw, launchpad::ROW_H))
            })
            .collect()
    }

    /// The rows of files and settings found, under the apps found.
    fn lp_found_rows(&self) -> Vec<Rect> {
        if self.sh.query.trim().is_empty() || self.sh.found.is_empty() {
            return Vec::new();
        }
        let m = self.main_mon();
        let lay = launchpad::layout(m.w, m.h);
        let n = self.lp_list().len().min(lay.per_page());
        let rows = n.div_ceil(lay.cols) as i32;
        let w = 560.min(m.w - 32);
        let mut y = m.y + lay.y + rows * (launchpad::ROW_H + launchpad::ROW_GAP);
        let bottom = m.bottom() - 140;
        let mut v = Vec::new();
        for _ in 0..self.sh.found.len().min(6) {
            if y + 44 > bottom {
                break;
            }
            v.push(Rect::new(m.x + (m.w - w) / 2, y, w, 44));
            y += 50;
        }
        v
    }

    fn lp_dots(&self) -> Vec<Rect> {
        let m = self.main_mon();
        let pages = self.lp_pages();
        if pages < 2 {
            return Vec::new();
        }
        let dy = if self.lp_library() { launchpad::library(m.w, m.h).dots_y() } else { launchpad::layout(m.w, m.h).dots_y() };
        let w = pages as i32 * 8 + (pages as i32 - 1) * 10;
        let x0 = m.x + (m.w - w) / 2;
        (0..pages).map(|i| Rect::new(x0 + i as i32 * 18, m.y + dy, 8, 8)).collect()
    }

    // The app library: with nothing typed the launchpad shows folders.

    /// The folders: "Suggerite" (the apps opened lately, then a few to
    /// start with), then one per kind of app, in `launchpad::GROUPS`' order.
    fn lp_groups(&mut self) {
        self.sh.groups = library(&self.sh.entries, &self.sh.recent);
    }

    /// A card held and moved: the launchpad goes and the folder follows the
    /// pointer onto the desktop, as a widget. True while a card is held.
    pub(super) fn card_drag(&mut self, l: &mut Looper, x: i32, y: i32) -> bool {
        let Some((g, px, py)) = self.sh.card_press else { return false };
        if (x - px).abs() + (y - py).abs() < 10 {
            return true;
        }
        self.sh.card_press = None;
        let Some(name) = self.sh.groups.get(g).map(|g| g.0.clone()) else { return true };
        let from = self.lp_cards().into_iter().find(|(h, _)| *h == g).map_or(Rect::new(x - 40, y - 40, 80, 80), |(_, r)| r);
        self.go(l, BarState::Idle);
        self.desk_carry_in(l, &name, from, x, y);
        true
    }

    /// Opens an app of the launchpad (from a folder on the desktop too).
    pub(super) fn launch_entry(&mut self, l: &mut Looper, e: &apps::Entry) {
        self.sh.recent.retain(|n| *n != e.name);
        self.sh.recent.insert(0, e.name.clone());
        self.sh.recent.truncate(4);
        if self.sh.bar.state == BarState::Launch {
            self.go(l, BarState::Idle);
        }
        self.launch(l, e.launch.clone());
    }

    /// The folders of the launchpad now, with their apps.
    pub(super) fn library_now(&self) -> Vec<(String, Vec<apps::Entry>)> {
        let entries = apps::catalog();
        library(&entries, &self.sh.recent).into_iter().map(|(n, v)| (n, v.into_iter().map(|i| entries[i].clone()).collect())).collect()
    }

    /// Opens the launchpad with folder `name` open, growing out of `from`
    /// (its widget on the desktop).
    pub(super) fn open_folder_named(&mut self, l: &mut Looper, name: &str, from: Rect) {
        if self.sh.bar.state != BarState::Launch {
            self.toggle_launcher(l);
        }
        if let Some(g) = self.sh.groups.iter().position(|g| g.0 == name) {
            self.open_folder(l, g);
            self.sh.folder_from = from;
        }
    }

    /// The open folder's "on the desktop" button.
    fn folder_pin_rect(&self) -> Rect {
        let to = self.folder_rect();
        let w = self.folder_pin_w();
        Rect::new(to.right() - launchpad::FOLDER_PAD - w, to.y + (launchpad::FOLDER_HEAD - 34) / 2 + 2, w, 34)
    }

    fn folder_pin_w(&self) -> i32 {
        text::width(Font::Label13, "Sulla scrivania").max(text::width(Font::Label13, "Aggiungi alla scrivania")) + 46
    }
}

/// The folders of the launchpad: "Suggerite" (the apps opened lately, then
/// a few to start with), then one per kind of app, in `launchpad::GROUPS`'
/// order (indices into `entries`).
pub(super) fn library(entries: &[apps::Entry], recent: &[String]) -> Vec<(String, Vec<usize>)> {
    {
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            match groups.iter_mut().find(|g| g.0 == e.group) {
                Some(g) => g.1.push(i),
                None => groups.push((e.group.clone(), alloc::vec![i])),
            }
        }
        // A folder of one app is no folder: those apps go together in
        // "Altre" (and one left alone there stands on its own).
        let lone: Vec<usize> = groups.iter().filter(|g| g.1.len() == 1).map(|g| g.1[0]).collect();
        groups.retain(|g| g.1.len() > 1 && g.0 != "Altre");
        let mut rest: Vec<usize> = entries.iter().enumerate().filter(|(_, e)| e.group == "Altre").map(|(i, _)| i).collect();
        for i in lone {
            if !rest.contains(&i) {
                rest.push(i);
            }
        }
        if !rest.is_empty() {
            groups.push((String::from("Altre"), rest));
        }
        groups.sort_by(|a, b| launchpad::group_rank(&a.0).cmp(&launchpad::group_rank(&b.0)).then(a.0.cmp(&b.0)));
        let mut suggested: Vec<usize> = Vec::new();
        let names = recent.iter().map(String::as_str).chain([justlang::app_name("File"), "Note", "Musica", "Foto", "Impostazioni"]);
        for n in names {
            if let Some(i) = entries.iter().position(|e| e.name == n) {
                if !suggested.contains(&i) && suggested.len() < 4 {
                    suggested.push(i);
                }
            }
        }
        if suggested.len() > 1 {
            groups.insert(0, (String::from("Suggerite"), suggested));
        }
        groups
    }
}

impl Desktop {
    /// The folders are shown (nothing typed).
    fn lp_library(&self) -> bool {
        self.sh.query.trim().is_empty()
    }

    fn lp_pages(&self) -> usize {
        let m = self.main_mon();
        if self.lp_library() {
            launchpad::library(m.w, m.h).pages(self.sh.groups.len())
        } else {
            launchpad::layout(m.w, m.h).pages(self.lp_list().len())
        }
    }

    /// The cards of the page shown: (folder, card on the screen).
    fn lp_cards(&self) -> Vec<(usize, Rect)> {
        if !self.lp_library() {
            return Vec::new();
        }
        let m = self.main_mon();
        let lib = launchpad::library(m.w, m.h);
        let per = lib.per_page();
        let page = self.sh.page.min(lib.pages(self.sh.groups.len()) - 1);
        let end = (page * per + per).min(self.sh.groups.len());
        // A page with fewer rows sits in the middle of the room.
        let rows = (end - page * per).div_ceil(lib.cols) as i32;
        let row = launchpad::LIB_CARD_H + launchpad::LIB_TITLE_H + launchpad::LIB_ROW_GAP;
        let down = if lib.pages(self.sh.groups.len()) == 1 { (lib.page_h + launchpad::LIB_ROW_GAP - rows * row) / 2 } else { 0 };
        (page * per..end)
            .map(|g| {
                let (x, y) = lib.card(g);
                (g, Rect::new(m.x + x, m.y + y + down, launchpad::LIB_CARD_W, launchpad::LIB_CARD_H))
            })
            .collect()
    }

    /// A card's big icons (entry, place) and its cluster's place.
    fn card_icons(&self, g: usize, card: Rect) -> (Vec<(usize, Rect)>, Option<Rect>) {
        let apps = &self.sh.groups[g].1;
        if apps.len() == 1 {
            // An app on its own: where a card's first icon is, in line
            // with the icons of the cards above and below.
            let n = launchpad::LIB_ICON;
            return (alloc::vec![(apps[0], Rect::new(card.x + launchpad::LIB_PAD, card.y + launchpad::LIB_PAD, n, n))], None);
        }
        let (big, cluster) = launchpad::card_slots(apps.len());
        let slot = |k: usize| {
            Rect::new(
                card.x + launchpad::LIB_PAD + k as i32 * (launchpad::LIB_ICON + launchpad::LIB_GAP),
                card.y + launchpad::LIB_PAD,
                launchpad::LIB_ICON,
                launchpad::LIB_ICON,
            )
        };
        let icons = apps.iter().take(big).enumerate().map(|(k, &i)| (i, slot(k))).collect();
        (icons, cluster.then(|| slot(3)))
    }

    fn folder_layout(&self) -> launchpad::Folder {
        let m = self.main_mon();
        let n = self.sh.folder.and_then(|g| self.sh.groups.get(g)).map_or(0, |g| g.1.len());
        let mut f = launchpad::folder(m.w, m.h, n);
        // Wide enough for its name, how many apps, and the desktop's button.
        let name = self.sh.folder.and_then(|g| self.sh.groups.get(g)).map_or("", |g| g.0.as_str());
        let need = 2 * launchpad::FOLDER_PAD
            + text::width(Font::Strong22, name)
            + 12
            + text::width(Font::Small, "00 app")
            + 24
            + self.folder_pin_w();
        if f.w < need {
            let d = (need - f.w).min(m.w - 32 - f.w).max(0);
            f.x -= d / 2;
            f.w += d;
        }
        f.x += m.x;
        f.y += m.y;
        f
    }

    fn folder_rect(&self) -> Rect {
        let f = self.folder_layout();
        Rect::new(f.x, f.y, f.w, f.h)
    }

    /// The open folder's apps shown: (entry, cell on the screen).
    fn folder_cells(&self) -> Vec<(usize, Rect)> {
        let Some(apps) = self.sh.folder.and_then(|g| self.sh.groups.get(g)) else { return Vec::new() };
        let f = self.folder_layout();
        let first = self.sh.folder_top * f.cols;
        apps.1
            .iter()
            .skip(first)
            .take(f.cols * f.rows)
            .enumerate()
            .map(|(j, &i)| {
                let (x, y) = f.cell(j);
                (i, Rect::new(x, y, launchpad::FOLDER_CELL_W, launchpad::FOLDER_CELL_H - 8))
            })
            .collect()
    }

    fn open_folder(&mut self, l: &mut Looper, g: usize) {
        let from = self.lp_cards().into_iter().find(|(h, _)| *h == g).map_or(Rect::EMPTY, |(_, r)| r);
        self.sh.folder = Some(g);
        self.sh.folder_from = from;
        self.sh.folder_top = 0;
        self.sh.fold.set(ms(), 1.0);
        l.damage_over(self.screen());
    }

    fn close_folder(&mut self, l: &mut Looper) {
        self.sh.fold.set(ms(), 0.0);
        l.damage_over(self.screen());
    }

    fn launch_part(&self, x: i32, y: i32) -> Option<Part> {
        if self.sh.folder.is_some() {
            if self.sh.fold.target() <= 0.0 {
                return Some(Part::FolderBg);
            }
            if let Some((i, _)) = self.folder_cells().into_iter().find(|(_, r)| r.contains(x, y)) {
                return Some(Part::Cell(i));
            }
            if self.folder_pin_rect().contains(x, y) {
                return Some(Part::FolderPin);
            }
            return Some(if self.folder_rect().contains(x, y) { Part::FolderBg } else { Part::FolderOut });
        }
        for (g, card) in self.lp_cards() {
            if !card.contains(x, y) {
                continue;
            }
            let (icons, _) = self.card_icons(g, card);
            if let Some((i, _)) = icons.iter().find(|(_, r)| r.contains(x, y)) {
                return Some(Part::Cell(*i));
            }
            if self.sh.groups[g].1.len() == 1 {
                return None;
            }
            return Some(Part::Folder(g));
        }
        if let Some((i, _)) = self.lp_cells().into_iter().find(|(_, r)| r.contains(x, y)) {
            return Some(Part::Cell(i));
        }
        if let Some(i) = self.lp_found_rows().iter().position(|r| r.contains(x, y)) {
            return Some(Part::Found(i));
        }
        self.lp_dots().iter().position(|r| r.grow(5).contains(x, y)).map(Part::Dot)
    }

    // ------------------------------------------------------------------
    // Time

    pub(super) fn shell_tick(&mut self, l: &mut Looper) {
        self.drop_watch(l);
        if crate::acpi::kbdlight::take_changed() {
            self.show_hud(l, Level::Keyboard);
        }
        let now = ms();
        if self.sh.merge_at != 0 && self.merge_drop().is_none() {
            self.sh.merge_at = 0;
            self.damage_bar(l);
        }
        // The capsule is back in the dock: the dock takes its room again.
        if self.sh.song_was.is_some() && self.sh.bar.split_geometry(now).is_none() {
            self.sh.song_was = None;
            self.sync_idle(l);
            self.damage_bar(l);
        }
        if self.sh.locked {
            let shown = (self.history.len(), self.sh.song.as_ref().map(|s| (s.id, s.playing)));
            if shown != self.sh.lock_shown {
                self.sh.lock_shown = shown;
                l.damage(self.screen());
            }
            if now.saturating_sub(self.sh.event_at) >= 60_000 {
                self.sh.event_at = now;
                let e = crate::gui::apps::calendar::next_event();
                if e != self.sh.event {
                    self.sh.event = e;
                    l.damage(self.screen());
                }
            }
        }
        if self.sh.bar.tick(now) {
            let was = self.sh.bar.prev;
            self.after_go(l, was, now);
        }
        if self.sh.note_at != 0 {
            if self.sh.bar.state != BarState::Idle || self.sh.locked {
                self.dismiss_note(l);
            }
            if now > self.sh.note_at && self.note_drop().is_none() {
                self.sh.note_at = 0;
                self.sh.note = None;
                self.damage_bar(l);
            }
        }
        self.next_note(l);
        if now.saturating_sub(self.sh.battery_at) >= 5000 {
            self.sh.battery_at = now;
            let battery = crate::acpi::power::battery();
            if battery != self.sh.battery {
                let plugged = battery.is_some_and(|b| b.1) && !self.sh.battery.is_some_and(|b| b.1);
                self.sh.battery = battery;
                self.sync_idle(l);
                self.damage_bar(l);
                if plugged {
                    self.transient(l, BarState::Charge, CHARGE_MS);
                }
            }
        }
        let levels = (crate::dev::audio::volume(), crate::gui::brightness());
        if levels != self.sh.levels {
            self.sh.levels = levels;
            self.damage_bar(l);
        }
        self.refresh_song(l);
        // The equaliser and the song's progress move while it plays.
        if self.sh.song.as_ref().is_some_and(|s| s.playing)
            && matches!(self.sh.bar.state, BarState::Idle | BarState::Music | BarState::Control)
            && !self.bar_hidden()
        {
            self.damage_bar(l);
        }
        if matches!(self.sh.bar.state, BarState::CcWifi | BarState::CcBt) && now.saturating_sub(self.sh.lists_at) >= 1500 {
            self.refresh_lists();
            self.damage_bar(l);
        }
        if self.sh.bar.state == BarState::CcApps && now.saturating_sub(self.sh.lists_at) >= 1500 {
            self.refresh_apps();
            self.damage_bar(l);
        }
        if self.sh.joining.as_ref().is_some_and(|j| now.saturating_sub(j.1) > 8000) {
            self.sh.joining = None;
            self.damage_bar(l);
        }
        if self.sh.fs.tick(now, self.bar_quiet()) {
            self.sync_hidden(l);
        }
        self.prep_step(l);
        self.ask_step(l);
        // The alarms ring with Orologio closed too.
        crate::gui::apps::clock::system_tick();
        self.bell_step(l);
        self.download_step(l);
        self.transfer_step(l);
        if self.wave_moving() {
            self.damage_bar(l);
        }
        self.pin_timers(l);
        self.ending_step(l);
    }

    fn pin_timers(&mut self, l: &mut Looper) {
        let now = ms();
        if self.sh.locked
            && self.sh.bar.state == BarState::Unlock
            && self.sh.ok_at == 0
            && now.saturating_sub(self.sh.typed_at) >= UNLOCK_IDLE_MS
        {
            self.back_to_lock(l);
        }
        if self.sh.ok_at != 0 && now.saturating_sub(self.sh.ok_at) >= PIN_OK_MS {
            self.unlock(l);
        }
        if self.sh.wrong_at != 0 && now.saturating_sub(self.sh.wrong_at) >= PIN_BAD_MS {
            self.sh.wrong_at = 0;
            self.sh.typed.clear();
            self.damage_bar(l);
        }
    }

    pub(super) fn shell_frame(&mut self, l: &mut Looper) {
        self.drop_watch(l);
        let now = ms();
        let busy = self.shell_moving();
        if self.sh.busy && !busy {
            l.damage_over(self.screen());
        }
        self.sh.busy = busy;
        if self.sh.bar.moving(now)
            || self.sh.note_at != 0
            || matches!(self.sh.bar.state, BarState::Spin | BarState::Boot | BarState::Notify | BarState::Prep)
        {
            self.damage_bar(l);
        }
        if self.sh.ok_at != 0 || self.sh.wrong_at != 0 {
            self.damage_bar(l);
        }
        if self.sh.dim.moving(now)
            || self.sh.lp.moving(now)
            || self.sh.black.moving(now)
            || self.sh.veil.moving(now)
            || self.sh.fold.moving(now)
        {
            l.damage_over(self.screen());
        }
        // The folder shut: gone.
        if self.sh.folder.is_some() && self.sh.fold.target() <= 0.0 && !self.sh.fold.moving(now) {
            self.sh.folder = None;
            l.damage_over(self.screen());
        }
        if self.sh.bar.state == BarState::Launch && apps::search::searching(&self.sh.index) {
            let more = apps::search::step(&mut self.sh.index);
            if !more.is_empty() || !apps::search::searching(&self.sh.index) {
                self.sh.found.extend(more);
                l.damage_over(self.screen());
            }
        }
        self.pin_timers(l);
        self.ending_step(l);
    }

    pub(super) fn shell_animating(&self) -> bool {
        self.sh.busy || self.shell_moving()
    }

    fn shell_moving(&self) -> bool {
        let now = ms();
        let s = self.sh.bar.state;
        self.sh.bar.moving(now)
            || self.sh.dim.moving(now)
            || self.sh.lp.moving(now)
            || self.sh.fold.moving(now)
            || self.sh.black.moving(now)
            || self.sh.veil.moving(now)
            || matches!(s, BarState::Spin | BarState::Boot | BarState::Notify | BarState::Prep)
            || self.sh.note_at != 0
            || self.merge_drop().is_some()
            || self.sh.ok_at != 0
            || self.sh.wrong_at != 0
            || self.sh.ending.is_some()
            || (s == BarState::Launch && apps::search::searching(&self.sh.index))
    }

    // ------------------------------------------------------------------
    // Drawing round the bar

    /// The dim over the desktop (under the control centre and the
    /// player).
    pub(super) fn draw_dim(&self, c: &mut Canvas) {
        let a = self.sh.dim.value(ms());
        if a > 0.0 {
            c.fill(self.screen(), fade(DIM, (a * 255.0) as u32));
        }
    }

    /// The launchpad: the blurred wallpaper, its veil, the apps.
    pub(super) fn draw_launchpad(&self, c: &mut Canvas) {
        let t = self.sh.lp.value(ms());
        if t <= 0.0 {
            return;
        }
        let a = EASE.eval(t);
        let a8 = (a * 255.0) as u32;
        let m = self.main_mon();
        let wave = LpIn::new(t, m);
        let screen = self.screen();
        c.blit_faded(&self.blur, screen.x, screen.y, screen, a8);
        c.fill(screen, fade(LP_VEIL, a8));
        let hover = self.sh.hover;
        let first = (!self.sh.query.trim().is_empty()).then(|| self.lp_list().first().copied()).flatten();
        let (lh, _) = text::metrics(Font::Label13);
        for (i, r) in self.lp_cells() {
            let e = &self.sh.entries[i];
            let p = wave.progress(r);
            let o8 = wave.opacity(p);
            if o8 == 0 {
                continue;
            }
            let ix = r.x + (r.w - launchpad::ICON) / 2;
            let lift = if hover == Some(Part::Cell(i)) { -3 } else { 0 };
            let icon = Rect::new(ix, r.y + lift, launchpad::ICON, launchpad::ICON);
            let (x, y, w, _) = wave.place(icon, p);
            if first == Some(i) {
                c.stroke_round(Rect::new(x >> 8, y >> 8, w >> 8, w >> 8).grow(5), 23, 3, fade(BRAND, o8));
            }
            res::draw_icon_resampled_faded(c, &e.icon, launchpad::ICON, x, y, w, o8);
            let name = text::fit(Font::Label13, &e.name, r.w - 8);
            let (mid, ty) = ((x + w / 2) >> 8, ((y + w) >> 8) + 9);
            text::draw_centered(c, Font::Label13, mid, ty + 1, &name, fade(0x8C00_0000, o8));
            text::draw_centered(c, Font::Label13, mid, ty, &name, fade(th::white(), o8));
            let _ = lh;
        }
        self.draw_library(c, &wave);
        let (bh, _) = text::metrics(Font::Strong);
        let (sh, _) = text::metrics(Font::Small);
        for (i, r) in self.lp_found_rows().into_iter().enumerate() {
            let f = &self.sh.found[i];
            let section = justlang::tr(f.section).into_owned();
            // Files: the user's names and words, drawn as they are.
            let _raw = matches!(f.section, "File" | "Contenuto").then(justlang::Raw::begin);
            let bg = if hover == Some(Part::Found(i)) { 0x40FF_FFFF } else { 0x26FF_FFFF };
            c.fill_round(r, 14, fade(bg, a8));
            res::draw_icon_faded(c, f.icon, 26, r.x + 12, r.y + 9, a8);
            let x = r.x + 50;
            let name = text::fit(Font::Strong, &f.name, r.w / 2);
            let ny = r.y + (r.h - bh) / 2;
            let nw = text::width(Font::Strong, &name);
            match f.mark {
                // The words found, brighter.
                Some(mark) => draw_marked(c, Font::Strong, (x, ny), &name, mark, fade(th::t2(), a8), fade(th::white(), a8)),
                None => {
                    text::draw(c, Font::Strong, x, ny, &name, fade(th::white(), a8));
                }
            }
            let detail = text::fit(Font::Small, &f.detail, r.right() - 14 - (x + nw + 12) - text::width(Font::Small, &section) - 12);
            text::draw(c, Font::Small, x + nw + 12, r.y + (r.h - sh) / 2, &detail, fade(th::t2(), a8));
            text::draw_right(c, Font::Small, r.right() - 14, r.y + (r.h - sh) / 2, &section, fade(th::t3(), a8));
        }
        let page = self.sh.page;
        for (i, d) in self.lp_dots().into_iter().enumerate() {
            c.fill_circle(d.x + 4, d.y + 4, 4, fade(if i == page { th::white() } else { 0x59FF_FFFF }, a8));
        }
        if !self.lp_library() && self.lp_cells().is_empty() && self.lp_found_rows().is_empty() {
            let m = self.main_mon();
            let msg = format!("Nessun risultato per “{}”", self.sh.query.trim());
            text::draw_centered(c, Font::Text17, m.x + m.w / 2, m.y + m.h / 2 - 60, &msg, fade(th::t2(), a8));
        }
        self.draw_folder(c, a8);
    }

    /// The folders' cards: four big icons in a row (three and a cluster of
    /// small ones when there are more), the folder's name under the card.
    fn draw_library(&self, c: &mut Canvas, wave: &LpIn) {
        let hover = self.sh.hover;
        let (th, _) = text::metrics(Font::Strong13);
        for (g, home) in self.lp_cards() {
            let open = self.sh.folder == Some(g);
            let hot = hover == Some(Part::Folder(g));
            let lone = self.sh.groups[g].1.len() == 1;
            // Each card comes in on its own, with what it holds.
            let p = wave.progress(home);
            let a8 = wave.opacity(p);
            if a8 == 0 {
                continue;
            }
            let (cx, cy, cw, ch) = wave.place(home, p);
            let card = Rect::new(cx >> 8, cy >> 8, cw >> 8, ch >> 8);
            let rr = even(launchpad::LIB_CARD_R * card.w / home.w.max(1));
            if !lone {
                c.fill_squircle(card, rr, fade(if hot { 0x2EFF_FFFF } else { 0x1FFF_FFFF }, a8));
                c.stroke_squircle(card, rr, 1, fade(th::line(), a8));
            }
            if open && self.sh.fold.value(ms()) > 0.0 {
                // It grows into the open folder.
                continue;
            }
            let (icons, cluster) = self.card_icons(g, home);
            for (i, r) in &icons {
                let lift = if hover == Some(Part::Cell(*i)) { -2 } else { 0 };
                let (x, y, w, _) = wave.place(Rect::new(r.x, r.y + lift, r.w, r.w), p);
                res::draw_icon_resampled_faded(c, &self.sh.entries[*i].icon, r.w, x, y, w, a8);
            }
            if let Some(r) = cluster {
                let apps = &self.sh.groups[g].1;
                let ms_ = launchpad::LIB_MINI;
                for (k, &i) in apps.iter().skip(3).take(4).enumerate() {
                    let (kx, ky) = ((k % 2) as i32, (k / 2) as i32);
                    let x = r.x + kx * (ms_ + launchpad::LIB_MINI_GAP);
                    let y = r.y + ky * (ms_ + launchpad::LIB_MINI_GAP);
                    let (x, y, w, _) = wave.place(Rect::new(x, y, ms_, ms_), p);
                    res::draw_icon_resampled_faded(c, &self.sh.entries[i].icon, ms_, x, y, w, a8);
                }
            }
            // An app on its own goes by its name, a folder by the folder's.
            let name = if lone { &self.sh.entries[self.sh.groups[g].1[0]].name } else { &self.sh.groups[g].0 };
            let ty = card.bottom() + (launchpad::LIB_TITLE_H - th) / 2;
            // A folder's name under the middle of its card, an app's under
            // its icon.
            let (mid, room) = if lone {
                let (x, _, w, _) = wave.place(self.card_icons(g, home).0[0].1, p);
                let i = Rect::new(x >> 8, 0, w >> 8, 0);
                (i.x + i.w / 2, card.w / 2)
            } else {
                (card.x + card.w / 2, card.w)
            };
            let name = text::fit(Font::Strong13, name, room);
            text::draw_centered(c, Font::Strong13, mid, ty + 1, &name, fade(0x8C00_0000, a8));
            text::draw_centered(c, Font::Strong13, mid, ty, &name, fade(th::white(), a8));
        }
    }

    /// The open folder: it grows out of its card into a panel of glass
    /// with the folder's name and all its apps.
    fn draw_folder(&self, c: &mut Canvas, a8: u32) {
        let Some(g) = self.sh.folder else { return };
        let Some((name, apps)) = self.sh.groups.get(g) else { return };
        let t = self.sh.fold.value(ms());
        if t <= 0.0 {
            return;
        }
        c.fill(self.screen(), fade(0x4D00_0000, (t * a8 as f32) as u32));
        let to = self.folder_rect();
        let from = if self.sh.folder_from.w > 0 { self.sh.folder_from } else { to };
        let mix = |a: i32, b: i32| a + round((b - a) as f32 * t);
        let r = Rect::new(mix(from.x, to.x), mix(from.y, to.y), mix(from.w, to.w), mix(from.h, to.h));
        let rad = mix(launchpad::LIB_CARD_R, 34);
        c.shadow(r, rad, 40, (110.0 * t) as u32);
        c.blit_squircle(&self.blur, r, even(rad), fade(th::glass(), a8));
        c.stroke_squircle(r, even(rad), 1, fade(th::line(), a8));
        // The content comes in once the panel is mostly open.
        let k = ((t - 0.45) / 0.55).clamp(0.0, 1.0);
        let ca = (k * a8 as f32) as u32;
        if ca == 0 {
            return;
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&r));
        let f = self.folder_layout();
        let (hh, _) = text::metrics(Font::Strong22);
        let pin = self.folder_pin_rect();
        let nx = to.x + launchpad::FOLDER_PAD;
        let count = if apps.len() == 1 { String::from("1 app") } else { format!("{} app", apps.len()) };
        let shown = text::fit(Font::Strong22, name, pin.x - 24 - 12 - text::width(Font::Small, &count) - nx);
        text::draw(c, Font::Strong22, nx, to.y + (launchpad::FOLDER_HEAD - hh) / 2, &shown, fade(th::white(), ca));
        let (sh, _) = text::metrics(Font::Small);
        let cx = nx + text::width(Font::Strong22, &shown) + 12;
        text::draw(c, Font::Small, cx, to.y + (launchpad::FOLDER_HEAD - sh) / 2 + 2, &count, fade(th::t3(), ca));
        // On the desktop or not: a pill, filled when it is.
        let hover = self.sh.hover;
        let on = self.folder_pinned(name);
        let lit = hover == Some(Part::FolderPin);
        let pr = even(pin.h / 2);
        let fill = match (on, lit) {
            (true, _) => 0xF2FF_FFFF,
            (false, true) => 0x33FF_FFFF,
            (false, false) => 0x1FFF_FFFF,
        };
        c.fill_squircle(pin, pr, fade(fill, ca));
        if !on {
            c.stroke_squircle(pin, pr, 1, fade(th::line(), ca));
        }
        let ink = if on { 0xFF10_121A } else { th::white() };
        let label = if on { "Sulla scrivania" } else { "Aggiungi alla scrivania" };
        let lw = text::width(Font::Label13, label);
        let lx = pin.x + (pin.w - lw - 22) / 2;
        ui::kit().icon(c, if on { "check" } else { "pin" }, 16, lx, pin.y + (pin.h - 16) / 2, fade(ink, ca));
        let (lh, _) = text::metrics(Font::Label13);
        text::draw(c, Font::Label13, lx + 22, pin.y + (pin.h - lh) / 2, label, fade(ink, ca));
        let icon = launchpad::FOLDER_ICON;
        for (i, cell) in self.folder_cells() {
            let e = &self.sh.entries[i];
            let lift = if hover == Some(Part::Cell(i)) { -3 } else { 0 };
            res::draw_icon_faded(c, &e.icon, icon, cell.x + (cell.w - icon) / 2, cell.y + lift, ca);
            let label = text::fit(Font::Label13, &e.name, cell.w - 8);
            text::draw_centered(c, Font::Label13, cell.x + cell.w / 2, cell.y + icon + 8, &label, fade(th::white(), ca));
        }
        // More rows than fit: where the ones shown are.
        let rows = apps.len().div_ceil(f.cols);
        if rows > f.rows {
            let track = Rect::new(to.right() - 10, to.y + launchpad::FOLDER_HEAD, 4, f.rows as i32 * launchpad::FOLDER_CELL_H - 12);
            c.fill_round(track, 2, fade(0x1AFF_FFFF, ca));
            let h = track.h * f.rows as i32 / rows as i32;
            let y = track.y + (track.h - h) * self.sh.folder_top as i32 / (rows - f.rows) as i32;
            c.fill_round(Rect::new(track.x, y, 4, h), 2, fade(0x80FF_FFFF, ca));
        }
        c.set_clip(saved);
    }

    /// The dark screen of the power flow.
    pub(super) fn draw_black(&self, c: &mut Canvas) {
        let a = self.sh.black.value(ms());
        if a > 0.0 {
            c.fill(self.screen(), fade(0xFF00_0000, (a * 255.0) as u32));
        }
    }

    /// The lock screen behind the bar: the wallpaper (blurred while
    /// unlocking), the big clock, and at rest what is new: the next event,
    /// the song, the notifications that came.
    pub(super) fn draw_lock_screen(&self, c: &mut Canvas, r: Rect) {
        let v = self.sh.veil.value(ms());
        c.blit(&self.sharp, r.x, r.y, r);
        if v > 0.0 {
            c.blit_faded(&self.blur, r.x, r.y, r, (v * 255.0) as u32);
        }
        c.fill(r, fade(0x4D00_0000, (90.0 + 110.0 * v) as u32));
        let m = self.main_mon();
        let d = now();
        let clock = format!("{}:{:02}", d.hour, d.min);
        let top = m.y + m.h * 7 / 100;
        text::draw_centered(c, Font::LockClock, m.x + m.w / 2, top, &clock, th::white());
        // The date right under the digits' baseline.
        let (_, ascent) = text::metrics(Font::LockClock);
        let date = format!("{} {} {}", WEEKDAYS[d.weekday as usize % 7], d.day, MONTHS[(d.month as usize + 11) % 12]);
        text::draw_centered(c, Font::Text20, m.x + m.w / 2, top + ascent + 10, &date, 0xD9FF_FFFF);
        let a = ((1.0 - v) * 255.0) as u32;
        if a > 8 {
            self.draw_lock_widgets(c, m, a);
        }
    }

    /// The cards under the clock and the notifications over the bar, at
    /// opacity `a` (they go while unlocking).
    fn draw_lock_widgets(&self, c: &mut Canvas, m: Rect, a: u32) {
        const CARD_W: i32 = 320;
        const CARD_H: i32 = 68;
        let glass = |c: &mut Canvas, r: Rect, rad: i32| {
            c.fill_round(r, rad, fade(0x8C14_1620, a));
            c.stroke_round(r, rad, 1, fade(0x24FF_FFFF, a));
        };
        let mut cards: Vec<(u32, u32, &'static str, String, String, bool)> = Vec::new();
        if let Some((when, what)) = &self.sh.event {
            cards.push((0x40FF_5A1F, 0x40FF_5A1F, "calendar", what.clone(), when.clone(), false));
        }
        if let Some(song) = &self.sh.song {
            let (g0, g1) = art_of(&song.title);
            let sub = if song.playing { song.album.clone() } else { String::from("In pausa") };
            cards.push((g0, g1, "note", song.title.clone(), sub, song.playing));
        }
        let n = cards.len() as i32;
        if n > 0 {
            let total = n * CARD_W + (n - 1) * 12;
            let y = m.y + jbar::clock_bottom(m.h as f32) as i32 + 18;
            let mut x = m.x + (m.w - total) / 2;
            let (th, _) = text::metrics(Font::Strong15);
            for (g0, g1, icon, title, sub, playing) in cards {
                let r = Rect::new(x, y, CARD_W, CARD_H);
                glass(c, r, 22);
                let t = Rect::new(r.x + 14, r.y + 14, 40, 40);
                if icon == "calendar" {
                    c.fill_round(t, 12, fade(g0, a));
                    icons::centered(c, icon, 20, t.x + 20, t.y + 20, fade(0xFFFF_7A45, a));
                } else {
                    c.fill_round_grad(t, 12, fade(g0, a), fade(g1, a));
                    icons::centered(c, icon, 18, t.x + 20, t.y + 20, fade(th::white(), a));
                }
                let tx = t.right() + 14;
                let tw = r.right() - 16 - tx - if icon == "note" { 26 } else { 0 };
                text::draw(c, Font::Strong15, tx, r.y + 14, &text::fit(Font::Strong15, &title, tw), fade(th::white(), a));
                text::draw(c, Font::Label13, tx, r.y + 18 + th, &text::fit(Font::Label13, &sub, tw), fade(0xB3FF_FFFF, a));
                if icon == "note" && a > 200 {
                    self.draw_eq(c, r.right() - 34, r.y + 27, playing);
                }
                x += CARD_W + 12;
            }
        }
        // What came while it was locked, over the bar.
        let new = self.history.len().saturating_sub(self.sh.seen_notes);
        if new > 0 {
            let last = self.history.last().map(|h| h.0.clone()).unwrap_or_default();
            let label = if new == 1 { format!("1 notifica · {last}") } else { format!("{new} notifiche · {last}") };
            let label = text::fit(Font::Label13, &label, 420);
            let w = 16 + 16 + 8 + text::width(Font::Label13, &label) + 16;
            let bar = self.bar_rest();
            let r = Rect::new(m.x + (m.w - w) / 2, bar.y - 16 - 36, w, 36);
            glass(c, r, 18);
            icons::draw(c, "bell", 16, r.x + 16, r.y + 10, fade(th::white(), a));
            let (h, _) = text::metrics(Font::Label13);
            text::draw(c, Font::Label13, r.x + 40, r.y + (36 - h) / 2, &label, fade(th::white(), a));
        }
    }

    /// Draws the control centre once where nobody sees it, a moment
    /// after the desktop has gone quiet: what its first drawing makes
    /// (icons, letters at its sizes) is ready before it is first opened.
    pub(super) fn shell_warm(&mut self) {
        let quiet = time::uptime_ms().saturating_sub(self.last_input) > 1500;
        if self.sh.warm || !quiet || self.sh.locked || self.sh.bar.state != BarState::Idle || !self.fx.is_empty() {
            return;
        }
        self.sh.warm = true;
        let k = self.blur.scale();
        let (vw, vh) = self.view_size(BarState::Control);
        let mut layer = Canvas::new_layer_at(vw, vh, k);
        self.draw_view(&mut layer, BarState::Control, (0, 0));
        let g = self.sh.bar.geometry(ms());
        let mut scratch = Canvas::new_layer_at(self.w, self.h, k);
        self.draw_head(&mut scratch, BarState::Control, g, 1.0);
    }

    /// The bar, its head over the control centre, and what they show: in
    /// the light theme too, as windows are.
    pub(super) fn draw_bar(&self, c: &mut Canvas) {
        let was = justkit::color::themed(true);
        self.draw_bar_themed(c);
        justkit::color::themed(was);
    }

    fn draw_bar_themed(&self, c: &mut Canvas) {
        let now = ms();
        let b = &self.sh.bar;
        let g = b.geometry(now);
        // The wave widens the dock round its middle.
        self.wave();
        let extra = self.wave_extra() * g.k;
        let mut r = self.geom_rect(g);
        if extra > 0.0 {
            let e = round(extra);
            r = Rect::new(r.x - e / 2, r.y, r.w + e, r.h);
        }
        // The notification's drop snapping off (or falling back in): the
        // dock's top gives a little, like water.
        let give = self
            .note_drop()
            .filter(|_| self.sh.note.is_some())
            .or_else(|| self.merge_drop())
            .map_or(0.0, |d| ((d.lift - 0.15) / 0.5).clamp(0.0, 1.0));
        let dip = round(4.0 * give * (1.0 - give) * 3.0 * g.k);
        r = Rect::new(r.x, r.y + dip, r.w, r.h - dip);
        let rad = round(g.r);
        let mut painted = r.grow(48).offset(0, 24);
        let (inn, out) = b.views(now);
        // The head fades with the control centre's views.
        let head_alpha = match (inn.state.is_cc(), out.map(|o| o.state.is_cc())) {
            (true, Some(true)) | (true, None) => inn.alpha.max(if out.is_some() { 1.0 } else { 0.0 }),
            (true, Some(false)) => inn.alpha,
            (false, Some(true)) => out.map_or(0.0, |o| o.alpha),
            _ => 0.0,
        };
        if head_alpha > 0.0 {
            let s = if inn.state.is_cc() { inn.state } else { out.map_or(inn.state, |o| o.state) };
            painted = painted.union(&self.draw_head(c, s, g, head_alpha));
        }
        // The dock's shadow under what leaves it too: over them it would
        // darken their glass where they still touch the dock.
        c.shadow(r, rad, 40, 110);
        // Out of the bar, under it: the notification and the song's capsule.
        if self.sh.note_at != 0 {
            painted = painted.union(&self.draw_toast(c));
        }
        if let Some(d) = self.merge_drop() {
            // What it says goes first: a drop falls.
            let (t, trad, _) = self.toast_shape(d);
            painted = painted.union(&self.draw_pill(c, t, trad, d.show));
        }
        let split = b.split_geometry(now).map(|(mut cg, d)| {
            cg.x += extra / 2.0;
            (cg, d)
        });
        if let Some((cg, d)) = split {
            painted = painted.union(&self.draw_capsule(c, cg, d.show.min((d.widen - 0.75) / 0.2)));
        }
        let over_window = !self.sh.locked && self.windows.iter().any(|w| w.shown(self.space) && w.rect.overlaps(&r));
        let tint = if b.state == BarState::Music { GLASS_MUSIC } else { th::glass() };
        let rr = even(rad);
        if over_window {
            c.fill_squircle(r, rr, if b.state == BarState::Music { GLASS_MUSIC | 0xFF00_0000 } else { th::glass_solid() });
        } else {
            c.blit_squircle(&self.blur, r, rr, tint);
        }
        let dark = b.darkness(now);
        if dark > 0.0 {
            c.fill_squircle(r, rr, fade(DARK, (dark * 255.0) as u32));
        }
        c.stroke_squircle(r, rr, 1, th::line());
        let saved = c.clip();
        // The icons the wave grows stand out over the dock.
        let up = if inn.state == BarState::Idle && out.is_none() { round(TILE as f32 * (ZOOM - 1.0) * g.k) + 4 } else { 0 };
        c.set_clip(saved.intersect(&Rect::new(r.x, r.y - up, r.w, r.h + up)));
        if let Some(o) = out {
            self.paint_view(c, o, g);
        }
        self.paint_view(c, inn, g);
        c.set_clip(saved);
        // Like drops of water: the notification's pill and the song's
        // capsule leave the dock (and come back to it) through a neck that
        // thins until it snaps.
        // The give is there only on the way: at rest, beside the dock,
        // they are two shapes, without a neck pulling them together.
        let give = |d: Drop| round(GOO * g.k * ((1.0 - d.lift) / 0.3).clamp(0.0, 1.0));
        let src = (!over_window).then_some(&self.blur);
        let drop = self.note_drop().filter(|_| self.sh.note.is_some()).or_else(|| self.merge_drop());
        if let Some(d) = drop {
            let (t, prad, _) = self.toast_shape(d);
            c.goo(src, r, rad, t, prad.min(t.h / 2), give(d), th::glass(), th::glass_solid(), th::line(), 255);
        }
        if let Some((cg, d)) = split {
            if self.capsule_out() {
                c.goo(src, r, rad, self.geom_rect(cg), round(cg.r), give(d), th::glass(), th::glass_solid(), th::line(), 255);
            }
        }
        self.sh.painted.set(self.sh.painted.get().union(&painted));
    }

    /// Glass like the bar's, on its own (the notification, the capsule).
    pub(super) fn bar_glass(&self, c: &mut Canvas, r: Rect, rad: i32, a: u32) {
        c.shadow(r, rad, 30, a * 100 / 255);
        let over_window = self.windows.iter().any(|w| w.shown(self.space) && w.rect.overlaps(&r));
        let rr = even(rad);
        if over_window {
            c.fill_squircle(r, rr, fade(th::glass_solid(), a));
        } else {
            c.blit_squircle(&self.blur, r, rr, fade(th::glass(), a));
        }
        c.stroke_squircle(r, rr, 1, fade(th::line(), a));
    }

    /// The notification rising out of the bar; returns what it covers.
    fn draw_toast(&self, c: &mut Canvas) -> Rect {
        let Some(d) = self.note_drop() else { return Rect::EMPTY };
        let (r, rad, _) = self.toast_shape(d);
        self.draw_pill(c, r, rad.min(r.h / 2), d.show)
    }

    /// The mini pill's glass at `r` and what it holds at `a` (0..1); what
    /// it covers.
    fn draw_pill(&self, c: &mut Canvas, r: Rect, rad: i32, a: f32) -> Rect {
        let Some(n) = &self.sh.note else { return Rect::EMPTY };
        self.bar_glass(c, r, rad, 255);
        if a > 0.0 {
            let (w, h) = (self.pill_w(), PILL_H);
            let mut layer = Canvas::new_layer_at(w, h, c.scale());
            if self.sh.hover == Some(Part::Note) {
                layer.fill_squircle(Rect::new(0, 0, w, h), even(PILL_R), th::fill());
            }
            res::draw_icon(&mut layer, &n.icon, PILL_ICON, PILL_PAD, (h - PILL_ICON) / 2);
            let tx = PILL_PAD + PILL_ICON + 12;
            let ow = text::width(Font::Label13, "ora");
            let (th, _) = text::metrics(Font::Strong15);
            let (oh, _) = text::metrics(Font::Label13);
            let title = text::fit(Font::Strong15, &n.title, w - tx - 18 - ow - 16);
            text::draw(&mut layer, Font::Strong15, tx, (h - th) / 2, &title, th::white());
            text::draw_right(&mut layer, Font::Label13, w - 16, (h - oh) / 2, "ora", th::t3());
            focus(&mut layer, a);
            // At its full size, round the middle, cut to the pill as it is.
            let k = self.sh.bar.geometry(ms()).k;
            let fw = round(w as f32 * k);
            let fh = round(h as f32 * k);
            let full = Rect::new(r.x + r.w / 2 - fw / 2, r.y + r.h / 2 - fh / 2, fw, fh);
            let saved = c.clip();
            c.set_clip(saved.intersect(&r));
            c.draw_scaled(&layer, full, (a * 255.0) as u32);
            c.set_clip(saved);
        }
        r.grow(40).offset(0, 14)
    }

    /// The song's capsule, `t` of the way out of the dock: the cover, the
    /// title and the artist, pause and skip joined, and how far the song is
    /// as a ring round its edge.
    fn draw_capsule(&self, c: &mut Canvas, cg: Geometry, show: f32) -> Rect {
        let Some(song) = self.sh.song.as_ref().or(self.sh.song_was.as_ref()) else { return Rect::EMPTY };
        let r = self.geom_rect(cg);
        let rad = round(cg.r);
        self.bar_glass(c, r, rad, 255);
        // What it holds comes into focus once it has nearly its shape (the
        // drop is empty).
        let a = show.clamp(0.0, 1.0);
        if a > 0.0 {
            let (vw, vh) = (jbar::SPLIT_W as i32, jbar::IDLE_H as i32);
            let mut layer = Canvas::new_layer_at(vw, vh, c.scale());
            let hot = |p: Part| self.sh.hover == Some(p);
            let art = Rect::new(DOCK_PAD, DOCK_PAD, TILE, TILE);
            Self::cover(&mut layer, art, &song.title);
            let [play, next] = Self::capsule_buttons();
            let tx = art.right() + 12;
            let tw = play.x - 12 - tx;
            let (h1, _) = text::metrics(Font::Strong15);
            let (h2, _) = text::metrics(Font::Label13);
            let ty = (vh - h1 - 3 - h2) / 2;
            text::draw(
                &mut layer,
                Font::Strong15,
                tx,
                ty,
                &text::fit(Font::Strong15, &song.title, tw),
                if hot(Part::NowPlaying) { th::white() } else { th::w(0xF2FF_FFFF) },
            );
            let artist = if song.album.is_empty() { String::from("Musica") } else { song.album.clone() };
            text::draw(&mut layer, Font::Label13, tx, ty + h1 + 3, &text::fit(Font::Label13, &artist, tw), th::t2());
            // A ButtonGroup: pause is the active pill, skip turns its
            // corners towards it.
            layer.fill_squircle(play, even(CAP_BTN_H / 2), if hot(Part::Play) { 0xFFE6_E6EA } else { th::white() });
            icons::centered(&mut layer, if song.playing { "pause" } else { "play" }, 16, play.x + play.w / 2, play.y + play.h / 2, th::ink());
            let nc = justkit::kit::group_corners(1, 2, Some(0), CAP_BTN_H / 2, justkit::kit::size::SEGMENT_RADIUS, true);
            layer.fill_squircle(next, nc, if hot(Part::Next) { th::fill_h() } else { th::fill() });
            icons::centered(&mut layer, "next", 15, next.x + next.w / 2, next.y + next.h / 2, th::white());
            focus(&mut layer, a);
            // At its full width from its left end, cut to it as it is.
            let fh = round(jbar::IDLE_H * cg.k);
            let full = Rect::new(r.x, r.y + r.h / 2 - fh / 2, round(jbar::SPLIT_W * cg.k), fh);
            // Cut short of its round right end, so that pause and skip never
            // stand out of it while it narrows.
            let saved = c.clip();
            c.set_clip(saved.intersect(&Rect::new(r.x, r.y, (r.w - rad / 2).max(0), r.h)));
            c.draw_scaled(&layer, full, (a * 255.0) as u32);
            c.set_clip(saved);
            let rr = even(rad);
            let ring = (round(RING_W as f32 * cg.k)).max(1);
            c.ring_squircle(r, rr, ring, 0, 1000, fade(th::track(), (a * 255.0) as u32));
            if song.len > 0 {
                let p = (song.pos.min(song.len) as u64 * 1000 / song.len as u64) as u32;
                c.ring_squircle(r, rr, ring, 0, p, fade(th::white(), (a * 255.0) as u32));
            }
        }
        r.grow(40).offset(0, 14)
    }

    /// A song's cover: its two colours in a tile with the icons' corner.
    pub(super) fn cover(c: &mut Canvas, r: Rect, title: &str) {
        let (g0, g1) = art_of(title);
        let rr = even(r.w * 215 / 824);
        c.fill_squircle_grad(r, rr, g0, g1);
        c.glow_round(r, r.w / 4, r.x + r.w * 7 / 10, r.y + r.h * 3 / 10, r.w * 2 / 3, 0xFFFF_D27A, 150);
    }

    fn paint_view(&self, c: &mut Canvas, f: ViewFade, g: Geometry) {
        let a = (f.alpha * 255.0) as u32;
        if a == 0 {
            return;
        }
        let (ox, oy, k) = self.view_place(f.state, g, f.scale);
        let (vw, vh) = self.view_size(f.state);
        if a >= 255 && (k - 1.0).abs() < 0.002 {
            // At rest: the pictures of the fade are not needed any more.
            if let Ok(mut p) = self.sh.view_pics.try_borrow_mut() {
                p.clear();
            }
            self.draw_view(c, f.state, (round(ox), round(oy)));
            return;
        }
        let dst = Rect::new(round(ox), round(oy), round(vw as f32 * k), round(vh as f32 * k));
        // The dock and the control centre's pages are drawn once for the
        // fade, and only scaled and blended on each frame (drawing them
        // again every frame, and blurring them, made opening slow). The
        // search and the others are drawn every frame: what is typed shows
        // at once.
        let keep = f.state == BarState::Idle || f.state.is_cc();
        if !keep {
            let mut layer = Canvas::new_layer_at(vw, vh, c.scale());
            self.draw_view(&mut layer, f.state, (0, 0));
            c.draw_scaled(&layer, dst, a);
            return;
        }
        let when = self.sh.bar.changed_at;
        let mut pics = self.sh.view_pics.borrow_mut();
        pics.retain(|p| p.1 == when);
        let i = match pics.iter().position(|p| p.0 == f.state) {
            Some(i) => i,
            None => {
                let mut layer = Canvas::new_layer_at(vw, vh, c.scale());
                self.draw_view(&mut layer, f.state, (0, 0));
                pics.push((f.state, when, layer));
                pics.len() - 1
            }
        };
        c.draw_scaled(&pics[i].2, dst, a);
    }

    fn draw_head(&self, c: &mut Canvas, s: BarState, g: Geometry, alpha: f32) -> Rect {
        let (hx, hy, hw, k) = self.head_place(s, g);
        let dst = Rect::new(round(hx), round(hy), round(hw as f32 * k), round(56.0 * k));
        let a = (alpha * 255.0) as u32;
        let parts = self.head_parts(s, hw);
        let find = |p: Part| parts.iter().find(|(q, _)| *q == p).map(|(_, r)| *r);
        let (chip, gear) = (find(Part::Account).unwrap_or_default(), find(Part::Gear).unwrap_or_default());
        let tabs = find(Part::Tab(0)).map(|_| Self::tabs_rect(hw));
        let on_screen =
            |r: Rect| Rect::new(dst.x + round(r.x as f32 * k), dst.y + round(r.y as f32 * k), round(r.w as f32 * k), round(r.h as f32 * k));
        // Glass of its own, under the content.
        let mut glass = alloc::vec![on_screen(chip), on_screen(gear)];
        glass.extend(tabs.map(on_screen));
        for r in glass {
            let rad = r.h / 2;
            c.shadow(r, rad, 18, a * 70 / 255);
            c.blit_round_faded(&self.blur, r, rad, th::glass(), a);
            c.stroke_round(r, rad, 1, fade(th::line(), a));
        }
        let mut layer = Canvas::new_layer_at(hw, 56, c.scale());
        let name = self.account_name();
        let av = Rect::new(chip.x + 6, 6, 44, 44);
        Self::avatar(&mut layer, av, &name, Font::Strong16);
        layer.fill_circle(av.right() - 5, av.bottom() - 5, 8, 0xFF16_161A);
        layer.fill_circle(av.right() - 5, av.bottom() - 5, 6, GREEN);
        let tx = av.right() + 12;
        justlang::raw(|| text::draw(&mut layer, Font::Strong16, tx, 9, &name, th::white()));
        text::draw(&mut layer, Font::Small, tx, 31, "Account di questo computer", th::t2());
        let hot = |p: Part| self.sh.hover == Some(p);
        if hot(Part::Gear) {
            layer.fill_circle(gear.x + 28, gear.y + 28, 28, th::w(0x33FF_FFFF));
        }
        icons::centered(&mut layer, "gear", 22, gear.x + 28, gear.y + 28, th::white());
        if hot(Part::Account) {
            layer.fill_round(chip, 28, th::w(0x14FF_FFFF));
        }
        // The two pages: the one shown white with dark ink, the count of
        // the notifications not seen yet in orange.
        if tabs.is_some() {
            let (lh, _) = text::metrics(Font::Strong15);
            for (i, (icon, label)) in [("sliders", "Controlli"), ("bell", "Notifiche")].into_iter().enumerate() {
                let Some(r) = find(Part::Tab(i)) else { continue };
                let on = (i == 0) == (s == BarState::Control);
                if on {
                    layer.fill_squircle(r, even(r.h / 2), th::white());
                } else if hot(Part::Tab(i)) {
                    layer.fill_squircle(r, even(r.h / 2), th::fill_h());
                }
                let ink = if on { th::ink() } else { th::white() };
                let n = if i == 1 && !on { self.sh.unseen } else { 0 };
                let badge = if n > 0 { format!("{}", n.min(99)) } else { String::new() };
                let bw = if n > 0 { (text::width(Font::Label13, &badge) + 10).max(18) + 6 } else { 0 };
                let w = 16 + 7 + text::width(Font::Strong15, label) + bw;
                let x = r.x + (r.w - w) / 2;
                let my = r.y + r.h / 2;
                icons::centered(&mut layer, icon, 16, x + 8, my, ink);
                text::draw(&mut layer, Font::Strong15, x + 23, my - lh / 2, label, ink);
                if n > 0 {
                    let b = Rect::new(x + w - bw + 6, my - 9, bw - 6, 18);
                    layer.fill_round(b, 9, ORANGE);
                    let (bh, _) = text::metrics(Font::Label13);
                    text::draw_centered(&mut layer, Font::Label13, b.x + b.w / 2, my - bh / 2, &badge, th::white());
                }
            }
        }
        c.draw_scaled(&layer, dst, a);
        dst.grow(30)
    }

    /// The account's picture: initials on violet.
    fn avatar(c: &mut Canvas, r: Rect, name: &str, font: Font) {
        c.fill_round_grad(r, r.w / 2, 0xFFC7_A8FF, 0xFF3E_1C9C);
        c.glow_round(r, r.w / 2, r.x + r.w * 3 / 10, r.y + r.h / 6, r.w, 0xFFC7_A8FF, 150);
        c.stroke_round(r, r.w / 2, 1, th::w(0x2EFF_FFFF));
        let (h, _) = text::metrics(font);
        text::draw_centered(c, font, r.x + r.w / 2, r.y + (r.h - h) / 2, &initials(name), th::white());
    }

    fn draw_view(&self, c: &mut Canvas, s: BarState, o: (i32, i32)) {
        match s {
            BarState::Idle => self.draw_idle(c, o),
            BarState::Launch => self.draw_search(c, o),
            BarState::Lock => self.draw_lock(c, o),
            BarState::Unlock => self.draw_unlock(c, o),
            BarState::Control => self.draw_control(c, o),
            BarState::Notes => self.draw_notes(c, o),
            BarState::CcWifi | BarState::CcBt => self.draw_sub(c, o, s == BarState::CcWifi),
            BarState::CcApps => self.draw_apps(c, o),
            BarState::Clips => self.draw_clips(c, o),
            BarState::Drop => self.draw_drop(c, o),
            BarState::Hud => self.draw_hud(c, o),
            BarState::Notify => self.draw_note(c, o),
            BarState::Silent => {
                let (h, _) = text::metrics(Font::Title15);
                let w = 30 + 10 + text::width(Font::Title15, "Notifica silenziata");
                let x = o.0 + (300 - w) / 2;
                c.fill_circle(x + 15, o.1 + 28, 15, th::white());
                icons::centered(c, "moon", 16, x + 15, o.1 + 28, th::ink());
                text::draw(c, Font::Title15, x + 40, o.1 + (56 - h) / 2, "Notifica silenziata", th::white());
            }
            BarState::Music => {
                // On its own dark violet, whatever the theme.
                let was = justkit::color::themed(false);
                self.draw_music(c, o);
                justkit::color::themed(was);
            }
            BarState::Power => self.draw_power(c, o),
            BarState::Spin => {
                let turn = (ms() % 900 * 1000 / 900) as u32;
                icons::spinner(c, o.0 + 21, o.1 + 21, 30, 1000, 3, th::w(0x33FF_FFFF));
                icons::spinner(c, o.0 + 21, o.1 + 21, 30, turn, 3, th::white());
            }
            BarState::Boot => {
                // The symbol, breathing.
                let p = (ms() % 1800) as i32;
                let tri = if p < 900 { p } else { 1800 - p };
                let a = (130 + tri * 125 / 900) as u32;
                crate::gui::splash::draw_mark(c, o.0 + 75, o.1 + 48, MARK_H, fade(th::white(), a));
            }
            BarState::Off => {}
            BarState::Charge => self.draw_charge(c, o),
            BarState::Download => self.draw_download(c, o),
            BarState::Transfer => self.draw_transfer(c, o),
            BarState::Prep => self.draw_prep(c, o),
            BarState::Ask => self.draw_ask(c, o),
            BarState::Alarm => self.draw_bell(c, o),
        }
    }

    fn draw_idle(&self, c: &mut Canvas, o: (i32, i32)) {
        let lay = self.idle_layout();
        let hover = self.sh.hover;
        // The wave: each icon grown and moved, its bottom on the dock's.
        let (sw, _) = self.swells(&lay, self.sh.wave.get());
        let big = round(TILE as f32 * ZOOM);
        let icon = |c: &mut Canvas, name: &str, r: Rect, s: Swell, dy: i32| {
            let (x, y, size) = Self::swollen(r, s);
            let (x, y) = (x + o.0 * 256, y + (o.1 + dy) * 256);
            if size == TILE * 256 && x & 255 == 0 && y & 255 == 0 {
                res::draw_icon(c, name, TILE, x >> 8, y >> 8);
            } else {
                res::draw_icon_resampled(c, name, big, x, y, size);
            }
        };
        let dot_x = |r: Rect, s: Swell| o.0 + r.x + TILE / 2 - 2 + round(s.shift);
        // The Just button: the launchpad's tile, orange with the mark.
        icon(c, "launcher", lay.logo, sw[0], 0);
        if self.sh.bar.state == BarState::Launch {
            c.fill_round(Rect::new(dot_x(lay.logo, sw[0]), o.1 + DOCK_PAD + TILE + 3, 4, 4), 2, th::white());
        }
        // The lines move with the icons on either side of them.
        let n = sw.len();
        for (x, s) in lay.seps.iter().zip([(sw[0].shift + TILE as f32 * (sw[0].zoom - 1.0) / 2.0), (sw[n - 1].shift)]) {
            c.fill(Rect::new(o.0 + x + round(s), o.1 + 16, 1, 36), th::sep());
        }
        let items = self.bar_items();
        for (i, r) in lay.apps.iter().enumerate() {
            let Some(item) = items.get(i) else { break };
            let mut dy = 0;
            if let Some((kind, a)) = &self.bounce {
                if *kind == item.kind {
                    let t = a.t() as i32;
                    dy = if t < 350 { -7 * t / 350 } else { -7 * (1000 - t) / 650 };
                }
            }
            // A program on its way hops until its first window comes.
            if self.starting.iter().any(|s| s.kind == item.kind) {
                let t = (ms() % 650 * 1000 / 650) as i32;
                dy = if t < 350 { -7 * t / 350 } else { -7 * (1000 - t) / 650 };
            }
            icon(c, &item.icon, *r, sw[i + 1], dy);
            let open = item.kind != "trash" && self.windows.iter().any(|w| w.app.kind() == item.kind);
            if open {
                c.fill_round(Rect::new(dot_x(*r, sw[i + 1]), o.1 + DOCK_PAD + TILE + 3, 4, 4), 2, th::white());
            }
        }
        // The status: Wi-Fi and the volume in a wide squircle, the battery
        // round its edge (white, red when low, green charging).
        let sr = at(o, lay.status).offset(round(sw[n - 1].shift), 0);
        let rr = even(TILE_R);
        let bg = if self.sh.bar.state.is_cc() {
            th::w(0x2EFF_FFFF)
        } else if hover == Some(Part::Status) {
            th::well(0x6600_0000)
        } else {
            th::well(0x4D00_0000)
        };
        c.fill_squircle(sr, rr, bg);
        match self.sh.battery {
            Some((pct, charging)) => {
                let col = if charging {
                    GREEN
                } else if pct <= 20 {
                    RED
                } else {
                    th::white()
                };
                c.ring_squircle(sr, rr, RING_W, 0, 1000, th::track());
                c.ring_squircle(sr, rr, RING_W, 0, pct.min(100) as u32 * 10, col);
            }
            None => c.stroke_squircle(sr, rr, 1, th::line()),
        }
        let icons_w = lay.icons.iter().map(|i| i.1).sum::<i32>() + 12 * (lay.icons.len() as i32 - 1);
        let mut x = sr.x + (sr.w - icons_w) / 2;
        for (name, size, col) in &lay.icons {
            icons::draw(c, name, *size, x, sr.y + (sr.h - size) / 2, *col);
            x += size + 12;
        }
    }

    /// Four bars going up and down while the song plays.
    fn draw_eq(&self, c: &mut Canvas, x: i32, y: i32, playing: bool) {
        let now = ms();
        for (i, off) in [0u64, 600, 300, 750].iter().enumerate() {
            let h = if playing {
                let p = ((now + off) % 900) as i32;
                let tri = if p < 450 { p } else { 900 - p };
                4 + 10 * tri / 450
            } else {
                4
            };
            c.fill_round(Rect::new(x + i as i32 * 5, y + (14 - h) / 2, 3, h), 1, BRAND);
        }
    }

    fn draw_search(&self, c: &mut Canvas, o: (i32, i32)) {
        icons::draw(c, "search", 20, o.0 + 20, o.1 + 20, th::t2());
        let (h, _) = text::metrics(Font::Text17);
        let x = o.0 + 52;
        let y = o.1 + (60 - h) / 2;
        let kw = text::width(Font::Small, "esc") + 16;
        let max = 540 - 52 - 14 - kw - 16;
        let q = &self.sh.query;
        let w = if q.is_empty() {
            text::draw(c, Font::Text17, x + 3, y, "Cerca app", th::t3());
            0
        } else {
            // What was typed, as it is.
            justlang::raw(|| text::draw(c, Font::Text17, x, y, &text::fit(Font::Text17, q, max), th::white()))
        };
        c.fill(Rect::new(x + w + 1, o.1 + 20, 2, 20), th::white());
        let kr = Rect::new(o.0 + 540 - 18 - kw, o.1 + 18, kw, 24);
        c.fill_round(kr, 12, th::fill_h());
        let (sh, _) = text::metrics(Font::Small);
        text::draw_centered(c, Font::Small, kr.x + kr.w / 2, kr.y + (kr.h - sh) / 2, "esc", th::t2());
    }

    /// The lock screen's bar at rest: the account, a hint, the status.
    fn draw_lock(&self, c: &mut Canvas, o: (i32, i32)) {
        let name = self.account_name();
        let w = jbar::LOCK_W as i32;
        Self::avatar(c, Rect::new(o.0 + 10, o.1 + 10, 44, 44), &name, Font::Strong18);
        icons::draw(c, "lock", 18, o.0 + 68, o.1 + 23, th::white());
        let hint = justlang::tr(if settings::has_password() { "premi un tasto per sbloccare" } else { "premi un tasto per entrare" });
        let sep = self.draw_lock_status(c, o, w);
        let (h, _) = text::metrics(Font::Text17);
        let line = format!("{name} · {hint}");
        // The name as written, the hint already in the language.
        let _raw = justlang::Raw::begin();
        let shown = text::fit(Font::Text17, &line, sep - 96 - 16);
        text::draw(c, Font::Text17, o.0 + 96, o.1 + (64 - h) / 2, &shown, th::white());
    }

    /// The Wi-Fi and the battery at the right end of a lock bar `w` wide,
    /// after a separator; returns where the separator is (view units).
    fn draw_lock_status(&self, c: &mut Canvas, o: (i32, i32), w: i32) -> i32 {
        let (wifi, on) = wifi_icon();
        let pct = self.sh.battery.map(|b| format!("{}%", b.0));
        let pw = pct.as_ref().map_or(0, |p| 6 + text::width(Font::Label13, p));
        let right = w - 22;
        let x = right - 18 - pw;
        icons::draw(c, if on || wifi != "wifi" { wifi } else { "wifi-off" }, 18, o.0 + x, o.1 + 23, if on { th::white() } else { th::t2() });
        if let Some(p) = &pct {
            let (h, _) = text::metrics(Font::Label13);
            text::draw(c, Font::Label13, o.0 + x + 24, o.1 + (64 - h) / 2, p, th::t2());
        }
        let sep = x - 14;
        c.fill(Rect::new(o.0 + sep, o.1 + 18, 1, 28), th::w(0x29FF_FFFF));
        sep
    }

    /// Unlocking: the account, the password field (or the PIN's dots), the
    /// arrow, the status.
    fn draw_unlock(&self, c: &mut Canvas, o: (i32, i32)) {
        let now = ms();
        let pin = self.sh.pin_len > 0;
        let name = self.account_name();
        let w = jbar::UNLOCK_W as i32;
        Self::avatar(c, Rect::new(o.0 + 10, o.1 + 10, 44, 44), &name, Font::Strong18);
        let (msg, col) = if self.sh.ok_at != 0 {
            ("Bentornato", GREEN)
        } else if self.sh.wrong_at != 0 {
            (if pin { "PIN errato" } else { "Password errata" }, RED)
        } else if pin {
            ("PIN", th::t2())
        } else {
            ("Password", th::t2())
        };
        let nx = o.0 + 66;
        let nw = UNLOCK_FIELD_X - 66 - 10;
        justlang::raw(|| text::draw(c, Font::Strong15, nx, o.1 + 13, &text::fit(Font::Strong15, &name, nw), th::white()));
        text::draw(c, Font::Label13, nx, o.1 + 34, &text::fit(Font::Label13, msg, nw), col);
        self.draw_lock_status(c, o, w);
        // The shake of a wrong PIN or password.
        let shake = if self.sh.wrong_at != 0 {
            let t = now.saturating_sub(self.sh.wrong_at) as i32;
            if t < 400 {
                let p = t % 100;
                let tri = if p < 50 { p } else { 100 - p } - 25;
                tri * 8 * (400 - t) / 400 / 25
            } else {
                0
            }
        } else {
            0
        };
        let fw = if pin { UNLOCK_FIELD_W + 52 } else { UNLOCK_FIELD_W };
        let f = Rect::new(o.0 + UNLOCK_FIELD_X + shake, o.1 + 10, fw, 44);
        c.fill_round(f, 22, 0x5900_0000);
        let edge = if self.sh.wrong_at != 0 { fade(RED, 200) } else { th::w(0x73FF_FFFF) };
        c.stroke_round(f, 22, 1, edge);
        if pin {
            let n = self.sh.pin_len as i32;
            let dw = n * 12 + (n - 1) * 14;
            let x0 = f.x + (f.w - dw) / 2;
            let dot_col = if self.sh.ok_at != 0 {
                GREEN
            } else if self.sh.wrong_at != 0 {
                RED
            } else {
                th::white()
            };
            for i in 0..n {
                let (cx, cy) = (x0 + i * 26 + 6, f.y + 22);
                let filled = (i as usize) < self.sh.typed.len() || self.sh.ok_at != 0 || self.sh.wrong_at != 0;
                if filled {
                    c.fill_circle(cx, cy, 6, dot_col);
                } else {
                    c.stroke_round(Rect::new(cx - 6, cy - 6, 12, 12), 6, 1, fade(th::white(), 140));
                }
            }
            return;
        }
        let dots: String = self.sh.typed.chars().map(|_| '•').collect();
        let (h, _) = text::metrics(Font::Text17);
        let tx = f.x + 20;
        let w = if dots.is_empty() {
            text::draw(c, Font::Body, tx, f.y + (f.h - text::metrics(Font::Body).0) / 2, "Scrivi la password", th::t3());
            0
        } else {
            let shown = text::fit(Font::Text17, &dots, f.w - 40);
            text::draw(c, Font::Text17, tx, f.y + (f.h - h) / 2, &shown, th::white())
        };
        if self.sh.ok_at == 0 {
            c.fill(Rect::new(tx + w + if w > 0 { 2 } else { -2 }, f.y + 12, 2, 20), th::white());
        }
        // The arrow.
        let a = Rect::new(o.0 + UNLOCK_FIELD_X + UNLOCK_FIELD_W + 8, o.1 + 10, 44, 44);
        let hot = self.sh.hover == Some(Part::Submit);
        c.fill_circle(a.x + 22, a.y + 22, 22, if hot { 0xFFE6_E6EA } else { th::white() });
        icons::centered(c, "arrow-r", 20, a.x + 22, a.y + 22, th::ink());
    }

    /// A box of the control centre: corners of 8, 16 at the panel's own
    /// (its 28 less the 12 round the boxes).
    fn cc_box(c: &mut Canvas, r: Rect, corners: [i32; 4], col: u32) {
        c.fill_squircle(r, corners, col);
    }

    fn draw_control(&self, c: &mut Canvas, o: (i32, i32)) {
        let hover = self.sh.hover;
        let hot = |p: Part| hover == Some(p);
        let (o_, i_) = (CC_OUT, CC_IN);
        let [c0, c1, c2, c3] = CC_COLS;
        let [r0, r1, r2] = CC_ROWS;
        // The three switches: a round badge, white with a dark symbol when on.
        let wifi = crate::net::wifi::status();
        // Without a Wi-Fi adapter the tile is the cable's, if there is one.
        let wired = if wifi.is_none() { crate::net::wired() } else { None };
        let wifi_on = match &wired {
            Some(w) => w.address.is_some(),
            None => wifi.as_ref().is_some_and(|s| s.state == WifiState::Connected),
        };
        let wired_sub = wired.as_ref().map(|w| match w.address {
            Some(a) => format!("{a}"),
            None if w.link => String::from("Connessione…"),
            None => String::from("Cavo scollegato"),
        });
        let (net_icon, net_name) = if wired.is_some() { ("ethernet", "Ethernet") } else { ("wifi", "Wi-Fi") };
        let wifi_sub = match &wifi {
            Some(s) if s.state == WifiState::Connected => s.ssid.clone(),
            Some(s) if s.state != WifiState::Idle => s.text(),
            Some(_) => String::from("Non connesso"),
            None => String::from("Nessun adattatore"),
        };
        let wifi_sub = wired_sub.unwrap_or(wifi_sub);
        let bt = crate::bt::adapter();
        let bt_on = bt.as_ref().is_some_and(|b| b.2);
        let bt_sub = match &bt {
            None => String::from("Nessun adattatore"),
            Some((_, _, false)) => String::from("Disattivato"),
            Some(_) => self.sh.devs.iter().find(|d| d.connected).map_or(String::from("Attivo"), |d| d.name.clone()),
        };
        let quiet_sub = String::from(if self.quiet { "Attivo" } else { "Spento" });
        let tiles = [
            (Part::Wifi, Rect::new(c0.0, r0.0, c0.1, r0.1), [o_, i_, i_, i_], net_icon, net_name, wifi_sub, wifi_on, Some(Part::WifiMore)),
            (Part::Bt, Rect::new(c0.0, r1.0, c0.1, r1.1), [i_; 4], "bt", "Bluetooth", bt_sub, bt_on, Some(Part::BtMore)),
            (Part::Quiet, Rect::new(c0.0, r2.0, c0.1, r2.1), [i_, i_, i_, o_], "moon", "Non disturbare", quiet_sub, self.quiet, None),
        ];
        let (bh, _) = text::metrics(Font::Strong15);
        for (p, r, corners, icon, name, sub, on, more) in tiles {
            let r = at(o, r);
            Self::cc_box(c, r, corners, if hot(p) { th::fill_h() } else { th::fill() });
            let (bx, by) = (r.x + 12 + 18, r.y + r.h / 2);
            c.fill_circle(bx, by, 18, if on { th::white() } else { th::w(0x1AFF_FFFF) });
            icons::centered(c, icon, 18, bx, by, if on { th::ink() } else { th::white() });
            let tx = r.x + 12 + 36 + 10;
            let tw = r.right() - tx - if more.is_some() { 36 } else { 12 };
            text::draw(c, Font::Strong15, tx, by - bh + 1, &text::fit(Font::Strong15, name, tw), th::white());
            text::draw(c, Font::Small, tx, by + 3, &text::fit(Font::Small, &sub, tw), th::t2());
            if let Some(m) = more {
                icons::centered(c, "chev-r", 16, r.right() - 12 - 8, by, if hot(m) { th::white() } else { th::t3() });
            }
        }
        // The sliders: white from the bottom, the value at the top, the
        // symbol at the bottom (dark where the white is).
        let (v, b) = self.sh.levels;
        let (ph, _) = text::metrics(Font::Strong13);
        let full = CC_H - 2 * CC_PAD;
        for (col, value, icon) in [(c1, v, vol_icon(v)), (c2, b, "sun")] {
            let r = at(o, Rect::new(col.0, r0.0, col.1, full));
            Self::cc_box(c, r, [i_; 4], th::fill());
            let fh = r.h * value.min(100) as i32 / 100;
            if fh > 0 {
                let saved = c.clip();
                c.set_clip(saved.intersect(&Rect::new(r.x, r.bottom() - fh, r.w, fh)));
                c.fill_squircle(r, [i_; 4], th::white());
                c.set_clip(saved);
            }
            let fill_top = r.bottom() - fh;
            let ink = |y: i32| if y >= fill_top { th::ink() } else { th::t2() };
            text::draw_centered(c, Font::Strong13, r.x + r.w / 2, r.y + 14, &format!("{value}"), ink(r.y + 14 + ph / 2));
            icons::centered(c, icon, 22, r.x + r.w / 2, r.bottom() - 14 - 11, if fill_top <= r.bottom() - 25 { th::ink() } else { th::white() });
        }
        // What plays: the cover, the title, pause and skip joined.
        let np = at(o, Rect::new(c3.0, r0.0, c3.1, r0.1));
        Self::cc_box(c, np, [i_, o_, i_, i_], if hot(Part::Art) { th::fill_h() } else { th::fill() });
        let art = Rect::new(np.x + 12, np.y + (np.h - 44) / 2, 44, 44);
        let (title, artist, playing) = match &self.sh.song {
            Some(s) => (s.title.clone(), if s.album.is_empty() { String::from("Musica") } else { s.album.clone() }, s.playing),
            None => (String::from("Nessuna musica"), String::from("Apri Musica"), false),
        };
        if self.sh.song.is_some() {
            Self::cover(c, art, &title);
        } else {
            c.fill_squircle(art, even(44 * 215 / 824), th::fill_h());
            icons::centered(c, "note", 20, art.x + 22, art.y + 22, th::t2());
        }
        let [play, next] = Self::cc_buttons();
        let (play, next) = (at(o, play), at(o, next));
        let tx = art.right() + 10;
        let tw = play.x - 8 - tx;
        let (th, _) = text::metrics(Font::Strong15);
        text::draw(c, Font::Strong15, tx, np.y + np.h / 2 - th, &text::fit(Font::Strong15, &title, tw), th::white());
        text::draw(c, Font::Small, tx, np.y + np.h / 2 + 2, &text::fit(Font::Small, &artist, tw), th::t2());
        c.fill_squircle(play, even(play.h / 2), if hot(Part::Play) { 0xFFE6_E6EA } else { th::white() });
        icons::centered(c, if playing { "pause" } else { "play" }, 15, play.x + play.w / 2, play.y + play.h / 2, th::ink());
        let nc = justkit::kit::group_corners(1, 2, Some(0), next.h / 2, justkit::kit::size::SEGMENT_RADIUS, true);
        c.fill_squircle(next, nc, if hot(Part::Next) { th::fill_h() } else { th::fill() });
        icons::centered(c, "next", 14, next.x + next.w / 2, next.y + next.h / 2, th::white());
        // Lock, restart, power off (in just UI's danger red).
        let (lh, _) = text::metrics(Font::Small);
        for (p, r) in self.parts(BarState::Control) {
            let (icon, label) = match p {
                Part::Lock => ("lock", "Blocca"),
                Part::Restart => ("restart", "Riavvia"),
                Part::PowerOff => ("power", "Spegni"),
                _ => continue,
            };
            let r = at(o, r);
            let danger = p == Part::PowerOff;
            let bg = match (danger, hot(p)) {
                (true, false) => RED_SOFT,
                (true, true) => 0x3DFF_453A,
                (false, false) => th::fill(),
                (false, true) => th::fill_h(),
            };
            let ink = if danger { RED_TEXT } else { th::white() };
            Self::cc_box(c, r, [i_; 4], bg);
            let top = r.y + (r.h - 18 - 6 - lh) / 2;
            icons::centered(c, icon, 18, r.x + r.w / 2, top + 9, ink);
            text::draw_centered(c, Font::Small, r.x + r.w / 2, top + 24, label, ink);
        }
        // The battery (or the mains).
        let br = at(o, Rect::new(c3.0, r2.0, c3.1, r2.1));
        Self::cc_box(c, br, [i_, i_, o_, i_], if hot(Part::Battery) || hot(Part::AppsMore) { th::fill_h() } else { th::fill() });
        let (x0, x1) = (br.x + 14, br.right() - 44);
        match self.sh.battery {
            Some((pct, charging)) => {
                let sub = if charging {
                    "In carica"
                } else if pct <= 20 {
                    "Carica bassa"
                } else {
                    "In uso"
                };
                text::draw(c, Font::Small, x0, br.y + 12, "Batteria", th::t3());
                text::draw_right(c, Font::Small, x1, br.y + 12, sub, th::t3());
                let mut x = x0;
                if charging {
                    icons::draw(c, "bolt", 18, x, br.y + 36, CHARGE_GREEN);
                    x += 22;
                }
                text::draw(c, Font::Strong22, x, br.y + 31, &format!("{pct} %"), th::white());
                let bar = Rect::new(x0, br.bottom() - 14 - 5, x1 - x0, 5);
                c.fill_round(bar, 3, th::w(0x1AFF_FFFF));
                let col = if charging {
                    CHARGE_GREEN
                } else if pct <= 20 {
                    RED_TEXT
                } else {
                    th::white()
                };
                c.fill_round(Rect::new(bar.x, bar.y, (bar.w * pct.min(100) as i32 / 100).max(5), 5), 3, col);
            }
            None => {
                text::draw(c, Font::Small, x0, br.y + 12, "Alimentazione", th::t3());
                icons::draw(c, "bolt", 16, x0, br.y + 37, CHARGE_GREEN);
                text::draw(c, Font::Strong18, x0 + 22, br.y + 34, "Corrente", th::white());
                text::draw(c, Font::Small, x0, br.y + 66, "Nessuna batteria", th::t3());
            }
        }
        // The arrow to the "Attività" page, with the snowflake when a
        // program is paused.
        let more = at(o, Rect::new(c3.0 + c3.1 - 44, r2.0, 44, r2.1));
        let cy = more.y + more.h / 2 + 2;
        icons::centered(c, "chev-r", 16, more.x + 44 - 14 - 8, cy, if hot(Part::AppsMore) { th::white() } else { th::t3() });
        if crate::freeze::count() > 0 {
            icons::centered(c, "snowflake", 14, more.x + 44 - 14 - 8, cy - 22, FREEZE_BLUE);
        }
    }

    fn draw_apps(&self, c: &mut Canvas, o: (i32, i32)) {
        let hover = self.sh.hover;
        let hot = |p: Part| hover == Some(p);
        let back = at(o, Rect::new(12, 16, 36, 36));
        c.fill_circle(back.x + 18, back.y + 18, 18, if hot(Part::Back) { th::w(0x29FF_FFFF) } else { th::fill_h() });
        icons::centered(c, "chev-l", 18, back.x + 18, back.y + 18, th::white());
        let (hh, _) = text::metrics(Font::Strong18);
        text::draw(c, Font::Strong18, back.right() + 12, back.y + (36 - hh) / 2, "Attività", th::white());
        let paused = self.sh.apps.iter().filter(|a| a.frozen).count();
        if paused > 0 {
            let t = if paused == 1 { String::from("1 in pausa") } else { format!("{paused} in pausa") };
            let (sh_, _) = text::metrics(Font::Small);
            let x = o.0 + 440 - 16 - text::width(Font::Small, &t);
            icons::centered(c, "snowflake", 14, x - 12, back.y + 18, FREEZE_BLUE);
            text::draw(c, Font::Small, x, back.y + (36 - sh_) / 2, &t, th::t2());
        }
        text::draw(c, Font::Small, o.0 + 16, o.1 + 64, "Programmi aperti · metti in pausa quelli che non usi", th::t3());
        let (nh, _) = text::metrics(Font::Strong);
        let (sh_, _) = text::metrics(Font::Small);
        if self.sh.apps.is_empty() {
            let cy = o.1 + 84 + 116;
            icons::centered(c, "snowflake", 28, o.0 + 220, cy - 22, th::t3());
            text::draw_centered(c, Font::Body, o.0 + 220, cy + 6, "Nessun programma in esecuzione", th::t2());
            text::draw_centered(c, Font::Small, o.0 + 220, cy + 30, "Le app di sistema non si mettono in pausa.", th::t3());
        }
        for (i, a) in self.sh.apps.iter().take(APPS_ROWS).enumerate() {
            let r = at(o, Self::apps_row(i));
            let top = if i == 0 { 14 } else { 6 };
            c.fill_squircle(r, [top, top, 6, 6], th::fill());
            let (cx, cy) = (r.x + 12 + 15, r.y + 27);
            c.fill_circle(cx, cy, 15, if a.frozen { FREEZE_BLUE } else { th::fill_h() });
            match a.frozen {
                true => icons::centered(c, "snowflake", 16, cx, cy, th::white()),
                false => {
                    let ch: String = a.name.chars().next().map_or(String::from("?"), |ch| ch.to_uppercase().collect());
                    let (h, _) = text::metrics(Font::Strong);
                    text::draw_centered(c, Font::Strong, cx, cy - h / 2, &ch, th::white());
                }
            }
            let btn = Rect::new(r.right() - 12 - APPS_BTN_W, r.y + (r.h - 32) / 2, APPS_BTN_W, 32);
            let tx = r.x + 12 + 30 + 12;
            let tw = btn.x - 10 - tx;
            let ty = r.y + (54 - nh - 2 - sh_) / 2;
            text::draw(c, Font::Strong, tx, ty, &text::fit(Font::Strong, &a.name, tw), th::white());
            let sub = if a.frozen {
                format!("In pausa · {}", crate::freeze::memory_text(a.memory))
            } else {
                format!("{} · {}", crate::freeze::share_text(a.cpu), crate::freeze::memory_text(a.memory))
            };
            text::draw(c, Font::Small, tx, ty + nh + 2, &text::fit(Font::Small, &sub, tw), if a.frozen { FREEZE_BLUE } else { th::t2() });
            let on = hot(Part::Freeze(i));
            let bg = match (a.frozen, on) {
                (true, false) => th::white(),
                (true, true) => 0xFFE6_E6EA,
                (false, false) => th::fill_h(),
                (false, true) => th::w(0x29FF_FFFF),
            };
            let ink = if a.frozen { th::ink() } else { th::white() };
            c.fill_squircle(btn, even(16), bg);
            let label = if a.frozen { "Riprendi" } else { "Pausa" };
            let (bh, _) = text::metrics(Font::Label13);
            let lw = 14 + 6 + text::width(Font::Label13, label);
            let lx = btn.x + (btn.w - lw) / 2;
            icons::centered(c, if a.frozen { "play" } else { "pause" }, 14, lx + 7, btn.y + 16, ink);
            text::draw(c, Font::Label13, lx + 20, btn.y + (32 - bh) / 2, label, ink);
        }
        let more = at(o, Rect::new(12, 384 - 12 - 48, 416, 48));
        c.fill_squircle(more, [6, 6, 16, 16], if hot(Part::More) { th::fill_h() } else { th::fill() });
        let (bh, _) = text::metrics(Font::Body);
        text::draw(c, Font::Body, more.x + 16, more.y + (48 - bh) / 2, "Gestione attività…", th::white());
        icons::centered(c, "chev-r", 16, more.right() - 16 - 8, more.y + 24, th::t2());
    }

    /// The notification centre: the control centre's other page.
    pub(super) fn open_notes(&mut self, l: &mut Looper) {
        self.sh.unseen = 0;
        self.sh.notes_top = 0;
        self.go(l, BarState::Notes);
    }

    fn clamp_notes(&mut self) {
        let max = self.history.len().saturating_sub(NOTE_ROWS);
        self.sh.notes_top = self.sh.notes_top.min(max);
    }

    /// The rows of the notification centre, top to bottom, and the strip
    /// under them (the count, the button that clears them all).
    fn note_rows() -> [Rect; NOTE_ROWS] {
        let w = 712 - CC_PAD - NOTE_LIST_X;
        core::array::from_fn(|j| Rect::new(NOTE_LIST_X, CC_PAD + j as i32 * (NOTE_ROW_H + CC_GAP), w, NOTE_ROW_H))
    }

    fn note_foot() -> Rect {
        let y = CC_PAD + NOTE_ROWS as i32 * (NOTE_ROW_H + CC_GAP);
        Rect::new(NOTE_LIST_X, y, 712 - CC_PAD - NOTE_LIST_X, CC_H - CC_PAD - y)
    }

    fn draw_notes(&self, c: &mut Canvas, o: (i32, i32)) {
        let hot = |p: Part| self.sh.hover == Some(p);
        let (o_, i_) = (CC_OUT, CC_IN);
        // The month, like the clock's old panel (a click opens Calendar).
        let m = at(o, Rect::new(CC_PAD, CC_PAD, NOTE_LIST_X - CC_GAP - CC_PAD, CC_H - 2 * CC_PAD));
        Self::cc_box(c, m, [o_, i_, i_, o_], if hot(Part::Month) { th::fill_h() } else { th::fill() });
        super::draw_month(c, Rect::new(m.x - 4, m.y - 2, m.w + 8, m.h), &super::now(), th::white(), th::t3());
        let rows = Self::note_rows();
        let foot = at(o, Self::note_foot());
        let n = self.history.len();
        if n == 0 {
            let r = at(o, Rect::new(rows[0].x, rows[0].y, rows[0].w, foot.bottom() - o.1 - rows[0].y));
            Self::cc_box(c, r, [i_, o_, o_, i_], th::fill());
            let (lh, _) = text::metrics(Font::Strong15);
            let cy = r.y + r.h / 2;
            c.fill_circle(r.x + r.w / 2, cy - 34, 24, th::fill_h());
            icons::centered(c, "bell", 22, r.x + r.w / 2, cy - 34, th::t2());
            text::draw_centered(c, Font::Strong15, r.x + r.w / 2, cy + 2, "Nessuna notifica", th::white());
            text::draw_centered(c, Font::Small, r.x + r.w / 2, cy + 6 + lh, "Le notifiche che arrivano restano qui.", th::t3());
            return;
        }
        let (th, _) = text::metrics(Font::Strong15);
        let (sh, _) = text::metrics(Font::Small);
        for (j, r) in rows.iter().enumerate() {
            let i = self.sh.notes_top + j;
            let r = at(o, *r);
            let corners = if j == 0 { [i_, o_, i_, i_] } else { [i_; 4] };
            let Some((title, body, icon, when)) = (i < n).then(|| &self.history[n - 1 - i]) else {
                Self::cc_box(c, r, corners, th::w(0x08FF_FFFF));
                continue;
            };
            Self::cc_box(c, r, corners, th::fill());
            res::draw_icon(c, icon, 40, r.x + 14, r.y + (r.h - 40) / 2);
            let x = r.x + 14 + 40 + 12;
            let close = Rect::new(r.right() - 12 - 30, r.y + (r.h - 30) / 2, 30, 30);
            let right = close.x - 10;
            let ww = text::width(Font::Small, when);
            let top = r.y + (r.h - th - 3 - 2 * sh) / 2;
            text::draw(c, Font::Strong15, x, top, &text::fit(Font::Strong15, title, right - x - ww - 10), th::white());
            text::draw_right(c, Font::Small, right, top + 2, when, th::t3());
            for (k, line) in text::wrap(Font::Small, body, right - x).iter().take(2).enumerate() {
                text::draw(c, Font::Small, x, top + th + 3 + k as i32 * sh, line, th::t2());
            }
            c.fill_circle(close.x + 15, close.y + 15, 15, if hot(Part::NoteDel(i)) { th::w(0x29FF_FFFF) } else { th::w(0x14FF_FFFF) });
            icons::draw_stroke(c, "x", 14, close.x + 8, close.y + 8, 260, th::white());
        }
        // How many, which are shown, and the button that clears them.
        Self::cc_box(c, foot, [i_, i_, o_, i_], th::fill());
        let what = if n == 1 { String::from("1 notifica") } else { format!("{n} notifiche") };
        let shown = if n > NOTE_ROWS {
            format!("{what} · {}–{} (rotella per le altre)", self.sh.notes_top + 1, (self.sh.notes_top + NOTE_ROWS).min(n))
        } else {
            what
        };
        let b = at(o, Rect::new(Self::note_foot().right() - 10 - 140, Self::note_foot().y + (Self::note_foot().h - 36) / 2, 140, 36));
        text::draw(c, Font::Small, foot.x + 16, foot.y + (foot.h - sh) / 2, &text::fit(Font::Small, &shown, b.x - foot.x - 26), th::t2());
        c.fill_squircle(b, even(b.h / 2), if hot(Part::ClearAll) { th::w(0x29FF_FFFF) } else { th::fill_h() });
        let (bh, _) = text::metrics(Font::Strong13);
        text::draw_centered(c, Font::Strong13, b.x + b.w / 2, b.y + (b.h - bh) / 2, "Cancella tutto", th::white());
    }

    fn draw_sub(&self, c: &mut Canvas, o: (i32, i32), wifi: bool) {
        let hover = self.sh.hover;
        let hot = |p: Part| hover == Some(p);
        let back = at(o, Rect::new(12, 16, 36, 36));
        c.fill_circle(back.x + 18, back.y + 18, 18, if hot(Part::Back) { th::w(0x29FF_FFFF) } else { th::fill_h() });
        icons::centered(c, "chev-l", 18, back.x + 18, back.y + 18, th::white());
        let (hh, _) = text::metrics(Font::Strong18);
        text::draw(c, Font::Strong18, back.right() + 12, back.y + (36 - hh) / 2, if wifi { "Wi-Fi" } else { "Bluetooth" }, th::white());
        let on = if wifi { Self::wifi_connected() } else { crate::bt::adapter().is_some_and(|b| b.2) };
        let present = if wifi { crate::net::wifi::present() } else { crate::bt::present() };
        if present {
            let sw = at(o, Rect::new(440 - 12 - 46, 20, 46, 28));
            c.fill_round(sw, 14, if on { BRAND } else { th::w(0x33FF_FFFF) });
            let kx = if on { sw.right() - 14 } else { sw.x + 14 };
            c.fill_circle(kx, sw.y + 14, 11, th::white());
        }
        text::draw(c, Font::Small, o.0 + 16, o.1 + 64, if wifi { "Reti disponibili" } else { "I miei dispositivi" }, th::t3());
        let (nh, _) = text::metrics(Font::Strong);
        let joining = self.sh.joining.as_ref().map(|j| j.0.clone());
        let rows: Vec<(String, &'static str, bool, &'static str)> = if wifi {
            self.sh
                .nets
                .iter()
                .take(4)
                .map(|n| {
                    let icon = match n.bars {
                        0 | 1 => "wifi-low",
                        2 => "wifi-mid",
                        _ => "wifi",
                    };
                    let trail = if joining.as_deref() == Some(n.name.as_str()) && !n.connected {
                        "spin"
                    } else if n.connected {
                        "check"
                    } else if n.security != Security::Open && !n.saved {
                        "lock"
                    } else {
                        ""
                    };
                    (n.name.clone(), icon, n.connected, trail)
                })
                .collect()
        } else {
            self.sh
                .devs
                .iter()
                .take(4)
                .map(|d| {
                    let icon = match d.kind {
                        crate::bt::Kind::Keyboard => "keyboard",
                        crate::bt::Kind::Mouse => "mouse",
                        crate::bt::Kind::Combo => "keyboard",
                        crate::bt::Kind::Audio | crate::bt::Kind::Other => "headphones",
                    };
                    let trail = if joining.as_deref() == Some(d.name.as_str()) && crate::bt::scanning() {
                        "spin"
                    } else if d.connected {
                        "check"
                    } else {
                        ""
                    };
                    (if d.name.is_empty() { d.addr.clone() } else { d.name.clone() }, icon, d.connected, trail)
                })
                .collect()
        };
        if rows.is_empty() {
            let msg = if !present {
                if wifi {
                    "Nessun adattatore Wi-Fi"
                } else {
                    "Nessun adattatore Bluetooth"
                }
            } else if wifi {
                "Nessuna rete trovata"
            } else if !on {
                "Il Bluetooth è disattivato"
            } else {
                "Nessun dispositivo"
            };
            let cy = o.1 + 84 + 116;
            icons::centered(c, if wifi { "wifi" } else { "bt" }, 28, o.0 + 220, cy - 22, th::t3());
            text::draw_centered(c, Font::Body, o.0 + 220, cy + 6, msg, th::t2());
        }
        for (i, (name, icon, current, trail)) in rows.iter().enumerate() {
            let r = at(o, Rect::new(12, 84 + i as i32 * 56, 416, 54));
            let top = if i == 0 { 14 } else { 6 };
            c.fill_squircle(r, [top, top, 6, 6], if hot(Part::Row(i)) { th::fill_h() } else { th::fill() });
            let (cx, cy) = (r.x + 12 + 15, r.y + 27);
            c.fill_circle(cx, cy, 15, if *current { BRAND } else { th::fill_h() });
            icons::centered(c, icon, 16, cx, cy, th::white());
            text::draw(c, Font::Strong, r.x + 12 + 30 + 12, r.y + (54 - nh) / 2, &text::fit(Font::Strong, name, 300), th::white());
            match *trail {
                "spin" => icons::spinner(c, r.right() - 16 - 18, r.y + 18, 18, (ms() % 900 * 1000 / 900) as u32, 2, th::white()),
                "" => {}
                t => icons::centered(c, t, 18, r.right() - 16 - 9, cy, if t == "check" { th::white() } else { th::t3() }),
            }
        }
        let more = at(o, Rect::new(12, 384 - 12 - 48, 416, 48));
        c.fill_squircle(more, [6, 6, 16, 16], if hot(Part::More) { th::fill_h() } else { th::fill() });
        let (bh, _) = text::metrics(Font::Body);
        text::draw(
            c,
            Font::Body,
            more.x + 16,
            more.y + (48 - bh) / 2,
            if wifi { "Impostazioni Wi-Fi…" } else { "Impostazioni Bluetooth…" },
            th::white(),
        );
        icons::centered(c, "chev-r", 16, more.right() - 16 - 8, more.y + 24, th::t2());
    }

    fn draw_hud(&self, c: &mut Canvas, o: (i32, i32)) {
        let (v, b) = self.sh.levels;
        let (value, icon) = match self.sh.level {
            Level::Volume => (v, vol_icon(v)),
            Level::Brightness => (b, "sun"),
            Level::Keyboard => (crate::acpi::kbdlight::percent(), "keyboard"),
        };
        icons::draw(c, icon, 20, o.0 + 24, o.1 + 24, th::white());
        // just UI's slider: white on a track of white at 10%.
        let track = Rect::new(o.0 + 58, o.1 + 31, 276, 6);
        c.fill_round(track, 3, th::w(0x1AFF_FFFF));
        let fw = track.w * value.min(100) as i32 / 100;
        if fw > 0 {
            c.fill_round(Rect::new(track.x, track.y, fw.max(6), 6), 3, th::white());
        }
        let (h, _) = text::metrics(Font::Strong15);
        text::draw_right(c, Font::Strong15, o.0 + 400 - 24, o.1 + (68 - h) / 2, &format!("{value}"), th::t2());
    }

    fn draw_note(&self, c: &mut Canvas, o: (i32, i32)) {
        let Some(n) = &self.sh.note else { return };
        let ic = at(o, NOTE_ICON);
        res::draw_icon(c, &n.icon, ic.w, ic.x, ic.y);
        let x = ic.right() + 14;
        let close = at(o, NOTE_CLOSE);
        let w = close.x - 12 - x;
        let (h1, _) = text::metrics(Font::Label13);
        let (h2, _) = text::metrics(Font::Strong16);
        let (h3, _) = text::metrics(Font::Body);
        let y = o.1 + (92 - h1 - 2 - h2 - 2 - h3) / 2;
        text::draw(c, Font::Label13, x, y, &text::fit(Font::Label13, &n.app, w), th::t3());
        text::draw(c, Font::Strong16, x, y + h1 + 2, &text::fit(Font::Strong16, &n.title, w), th::white());
        text::draw(c, Font::Body, x, y + h1 + h2 + 4, &text::fit(Font::Body, &n.body, w), th::t2());
        // How long it stays: a ring round the X that empties.
        let t = ms().saturating_sub(self.sh.bar.changed_at);
        let left = 1000 - (t.min(NOTIFY_MS as u64) * 1000 / NOTIFY_MS as u64) as u32;
        let round_ = even(close.w / 2);
        c.fill_squircle(close, round_, if self.sh.hover == Some(Part::NoteClose) { th::fill_h() } else { th::w(0x14FF_FFFF) });
        c.ring_squircle(close, round_, 3, 0, 1000, th::track());
        c.ring_squircle(close, round_, 3, 0, left, ORANGE);
        icons::draw_stroke(c, "x", 14, close.x + 10, close.y + 10, 260, th::white());
    }

    fn draw_music(&self, c: &mut Canvas, o: (i32, i32)) {
        let hover = self.sh.hover;
        let hot = |p: Part| hover == Some(p);
        let Some(s) = &self.sh.song else {
            text::draw_centered(c, Font::Body, o.0 + 260, o.1 + 92, "Nessuna musica", th::t2());
            return;
        };
        let cover = at(o, MUSIC_COVER);
        Self::cover(c, cover, &s.title);
        // What plays, with the heart and where the sound goes.
        let like = at(o, MUSIC_LIKE);
        let x = cover.right() + 14;
        let tw = like.x - 12 - x;
        let (h1, _) = text::metrics(Font::Label13);
        let (h2, _) = text::metrics(Font::Strong20);
        let (h3, _) = text::metrics(Font::Body);
        let y = cover.y + (cover.h - h1 - 3 - h2 - 2 - h3) / 2;
        text::draw(c, Font::Label13, x, y, "In riproduzione", th::t3());
        text::draw(c, Font::Strong20, x, y + h1 + 3, &text::fit(Font::Strong20, &s.title, tw), th::white());
        let album = if s.album.is_empty() { "Musica" } else { s.album.as_str() };
        text::draw(c, Font::Body, x, y + h1 + h2 + 5, &text::fit(Font::Body, album, tw), th::t2());
        let liked = self.sh.liked.iter().any(|t| *t == s.title);
        for (p, r, icon, on) in
            [(Part::Like, like, if liked { "heart-on" } else { "heart" }, liked), (Part::Cast, at(o, MUSIC_CAST), "cast", false)]
        {
            c.fill_circle(r.x + r.w / 2, r.y + r.h / 2, r.w / 2, if hot(p) { th::fill_h() } else { th::fill() });
            icons::centered(c, icon, 16, r.x + r.w / 2, r.y + r.h / 2, if on || hot(p) { th::white() } else { th::t2() });
        }
        // The position: just UI's slider, the times at its ends.
        let pos = match self.sh.seek {
            Some(v) => s.len * v / 1000,
            None => s.pos,
        };
        let track = at(o, MUSIC_SEEK);
        let (sh, _) = text::metrics(Font::Small);
        let ty = track.y + track.h / 2 - sh / 2;
        text::draw(c, Font::Small, o.0 + 16, ty, &mmss(pos), th::t3());
        text::draw_right(c, Font::Small, o.0 + 520 - 16, ty, &mmss(s.len), th::t3());
        c.fill_round(track, 3, th::w(0x1AFF_FFFF));
        let fw = if s.len > 0 { track.w * pos.min(s.len) as i32 / s.len as i32 } else { 0 };
        if fw > 0 {
            c.fill_round(Rect::new(track.x, track.y, fw.max(5), track.h), 3, th::white());
        }
        if hot(Part::Seek) || self.sh.seek.is_some() {
            c.fill_circle(track.x + fw, track.y + track.h / 2, 7, th::white());
        }
        // The controls: a ButtonGroup whose active item, pause, is a white
        // pill, its neighbours' corners turned towards it; its ends follow
        // the player's corner (38 less the 16 round it: half the height).
        let buttons = Self::music_buttons();
        let n = buttons.len();
        for (i, (p, r)) in buttons.iter().enumerate() {
            let r = at(o, *r);
            let corners = justkit::kit::group_corners(i, n, Some(2), MUSIC_BTN_H / 2, justkit::kit::size::SEGMENT_RADIUS, true);
            let active = *p == Part::MPlay;
            let bg = match (active, hot(*p)) {
                (true, false) => th::white(),
                (true, true) => 0xFFE6_E6EA,
                (false, false) => th::fill(),
                (false, true) => th::fill_h(),
            };
            c.fill_squircle(r, corners.map(|v| v.min(r.h / 2)), bg);
            let (icon, size, col) = match p {
                Part::Shuffle => ("shuffle", 17, if s.shuffle { th::white() } else { th::t2() }),
                Part::Prev => ("prev", 19, th::white()),
                Part::MPlay => (if s.playing { "pause" } else { "play" }, 20, th::ink()),
                Part::MNext => ("next", 19, th::white()),
                _ => ("repeat", 17, if s.repeat { th::white() } else { th::t2() }),
            };
            icons::centered(c, icon, size, r.x + r.w / 2, r.y + r.h / 2, col);
        }
        // The volume.
        let vol = at(o, MUSIC_VOL);
        let v = self.sh.levels.0;
        icons::centered(c, vol_icon(v), 16, vol.x - 18, vol.y + vol.h / 2, th::t2());
        c.fill_round(vol, 2, th::w(0x1AFF_FFFF));
        let vw = vol.w * v.min(100) as i32 / 100;
        if vw > 0 {
            c.fill_round(Rect::new(vol.x, vol.y, vw.max(4), vol.h), 2, th::white());
        }
        if hot(Part::MVol) || matches!(self.drag, Some(Drag::MVol)) {
            c.fill_circle(vol.x + vw, vol.y + vol.h / 2, 6, th::white());
        }
    }

    fn draw_power(&self, c: &mut Canvas, o: (i32, i32)) {
        let hover = self.sh.hover;
        let badge = Rect::new(o.0 + 18, o.1 + 18, 40, 40);
        c.fill_circle(badge.x + 20, badge.y + 20, 20, RED_SOFT);
        icons::centered(c, "power", 20, badge.x + 20, badge.y + 20, RED_TEXT);
        let (h1, _) = text::metrics(Font::Strong18);
        let (h2, _) = text::metrics(Font::Body);
        let ty = badge.y + (40 - h1 - 2 - h2) / 2;
        text::draw(c, Font::Strong18, badge.right() + 12, ty, "Spegnere il computer?", th::white());
        text::draw(c, Font::Body, badge.right() + 12, ty + h1 + 2, "Le app aperte verranno chiuse.", th::t2());
        let (bh, _) = text::metrics(Font::Strong15);
        let parts = self.parts(BarState::Power);
        let n = parts.len();
        // The buttons follow the box: 30 less the 12 round them outside,
        // 6 where they meet.
        for (i, (p, r)) in parts.into_iter().enumerate() {
            let r = at(o, r);
            let corners = justkit::corners(i, n, 30 - 12, 6, true);
            let (bg, ink) = match (p, hover == Some(p)) {
                (Part::Confirm, false) => (RED_SOFT, RED_TEXT),
                (Part::Confirm, true) => (0x3DFF_453A, RED_TEXT),
                (_, false) => (th::fill(), th::white()),
                (_, true) => (th::fill_h(), th::white()),
            };
            c.fill_squircle(r, corners, bg);
            let label = if p == Part::Confirm { "Spegni" } else { "Annulla" };
            text::draw_centered(c, Font::Strong15, r.x + r.w / 2, r.y + (r.h - bh) / 2, label, ink);
        }
    }

    /// A Windows program was opened and Wine must be prepared first: the
    /// bar turns into the preparation.
    pub(super) fn show_prep(&mut self, l: &mut Looper) {
        self.sh.prep_hidden = false;
        if self.sh.bar.state != BarState::Prep {
            self.sh.prep_shown.set((0, ms()));
        }
        if !self.sh.locked && self.sh.ending.is_none() {
            self.go(l, BarState::Prep);
        }
    }

    /// The bar follows the preparation: back to the dock when it ends,
    /// shown again when it fails.
    fn prep_step(&mut self, l: &mut Looper) {
        let v = crate::gui::apps::winprep::view();
        let failed = v.as_ref().is_some_and(|v| v.failed);
        if failed && !self.sh.prep_failed {
            self.sh.prep_hidden = false;
        }
        self.sh.prep_failed = failed;
        let s = self.sh.bar.state;
        match v {
            None if s == BarState::Prep => {
                self.sh.prep_hidden = false;
                self.go(l, BarState::Idle);
            }
            Some(_) if s == BarState::Idle && !self.sh.prep_hidden && !self.sh.locked => self.go(l, BarState::Prep),
            _ => {}
        }
    }

    /// The preparation's buttons: Annulla; after a failure Chiudi and
    /// Riprova.
    fn prep_buttons(failed: bool) -> Vec<(Part, Rect)> {
        if failed {
            alloc::vec![(Part::Cancel, Rect::new(520 - 22 - 212, 60, 100, 30)), (Part::Confirm, Rect::new(520 - 22 - 100, 60, 100, 30))]
        } else {
            alloc::vec![(Part::Cancel, Rect::new(520 - 22 - 100, 20, 100, 32))]
        }
    }

    fn draw_prep(&self, c: &mut Canvas, o: (i32, i32)) {
        let Some(v) = crate::gui::apps::winprep::view() else { return };
        // The Windows logo in an orange tile.
        // The bar's 38 is the tile's 16 plus the 22 round it.
        let tile = Rect::new(o.0 + 22, o.1 + 22, 60, 60);
        let (top, bottom) = if v.failed { (0xFF55_5260, 0xFF3A_3844) } else { ui::ORANGE_GRAD };
        c.fill_squircle_grad(tile, even(60 * 215 / 824), top, bottom);
        let squares = if v.failed { th::white() } else { ui::INK };
        for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            c.fill_round(Rect::new(tile.x + 17 + i * 15, tile.y + 17 + j * 15, 12, 12), 3, squares);
        }
        let x = o.0 + 98;
        let buttons = Self::prep_buttons(v.failed);
        let room = if v.failed { 520 - 98 - 22 } else { 520 - 98 - 22 - 112 };
        let heading = match (v.failed, v.update) {
            (true, _) => "Windows non è pronto",
            (false, true) => "Aggiorno i programmi Windows",
            (false, false) => "Preparo i programmi Windows",
        };
        text::draw(c, Font::Strong16, x, o.1 + 20, &text::fit(Font::Strong16, heading, room), th::white());
        let who = if v.more > 0 { format!("«{}» e altri {}", v.name, v.more) } else { format!("«{}»", v.name) };
        if v.failed {
            text::draw(c, Font::Small, x, o.1 + 42, &text::fit(Font::Small, &format!("Puoi riprovare ({})", v.why), 520 - 98 - 22), th::t2());
        } else {
            text::draw(c, Font::Small, x, o.1 + 42, &text::fit(Font::Small, &format!("{who} si apre da solo"), room), th::t2());
            // The bar glides to the target, never backwards.
            let now = ms();
            let (mut shown, last) = self.sh.prep_shown.get();
            if v.target < shown && v.target < 50 {
                shown = v.target;
            }
            let dt = now.saturating_sub(last).min(500);
            if v.target > shown {
                let step = ((v.target - shown) as u64 * dt / (dt + 450)).max(u64::from(dt > 0)) as u32;
                shown = (shown + step).min(v.target);
            }
            self.sh.prep_shown.set((shown, now));
            let track = Rect::new(x, o.1 + 72, 520 - 98 - 22, 6);
            c.fill_round(track, 3, th::w(0x29FF_FFFF));
            let fw = (track.w as i64 * shown.min(1000) as i64 / 1000) as i32;
            if fw > 0 {
                c.fill_round_grad(Rect::new(track.x, track.y, fw.max(6), 6), 3, ui::ORANGE_GRAD.0, ui::ORANGE_GRAD.1);
            }
            let elapsed = now.saturating_sub(v.began) / 1000;
            let note = if v.cancelling {
                String::from("Annullo…")
            } else if v.settling {
                String::from("Ultimi ritocchi…")
            } else if elapsed >= 12 && shown >= 40 {
                let left = elapsed * (1000 - u64::from(shown.min(999))) / u64::from(shown);
                format!("{} rimasti", crate::gui::apps::winprep::how_long(left))
            } else {
                String::from("Calcolo il tempo che manca…")
            };
            text::draw(c, Font::Small, x, o.1 + 82, &format!("{}%", shown / 10), th::t3());
            text::draw_right(c, Font::Small, track.right(), o.1 + 82, &note, th::t3());
        }
        if v.cancelling {
            return;
        }
        let (bh, _) = text::metrics(Font::Strong15);
        for (p, r) in buttons {
            let r = at(o, r);
            let hot = self.sh.hover == Some(p);
            let (bg, label) = match p {
                Part::Confirm => (if hot { th::w(0xF2FF_FFFF) } else { th::white() }, "Riprova"),
                _ => (if hot { th::w(0x29FF_FFFF) } else { th::fill_h() }, if v.failed { "Chiudi" } else { "Annulla" }),
            };
            c.fill_squircle(r, even(r.h / 2), bg);
            let ink = if matches!(p, Part::Confirm) { ui::INK } else { th::white() };
            text::draw_centered(c, Font::Strong15, r.x + r.w / 2, r.y + (r.h - bh) / 2, label, ink);
        }
    }

    /// The Negozio's installations: the bar shows one when it starts and
    /// when it is over, and follows it while it is shown.
    fn download_step(&mut self, l: &mut Looper) {
        let jobs = crate::store::jobs();
        self.sh.downloads_seen.retain(|(id, _)| jobs.iter().any(|(j, _)| j == id));
        for (id, j) in &jobs {
            if j.removing || j.name.is_empty() {
                continue;
            }
            let over = matches!(j.result, Some(Ok(())));
            let failed = matches!(j.result, Some(Err(_)));
            let far = match j.total {
                Some(t) if t > 0 => Some((j.done.min(t) * 1000 / t) as u32),
                _ => None,
            };
            // Shown already: only how far it is, while it is on the bar.
            let seen = self.sh.downloads_seen.iter().any(|(s, end)| s == id && *end == over);
            if seen || failed {
                if self.sh.bar.state == BarState::Download && self.sh.download.as_ref().is_some_and(|d| d.0 == j.name) {
                    let now = Some((j.name.clone(), if over { Some(1000) } else { far }, over));
                    if now != self.sh.download {
                        self.sh.download = now;
                        self.damage_bar(l);
                    }
                }
                continue;
            }
            if !matches!(self.sh.bar.state, BarState::Idle | BarState::Download) || self.sh.locked {
                continue;
            }
            self.sh.downloads_seen.retain(|(s, _)| s != id);
            self.sh.downloads_seen.push((id.clone(), over));
            self.sh.download = Some((j.name.clone(), if over { Some(1000) } else { far }, over));
            self.transient(l, BarState::Download, DOWNLOAD_MS);
            break;
        }
        // The piece that moves while the size is not known.
        if self.sh.bar.state == BarState::Download && self.sh.download.as_ref().is_some_and(|d| d.1.is_none()) {
            self.damage_bar(l);
        }
    }

    /// Files going to or coming from a phone over Link: the bar shows the
    /// file while it moves, then goes back to the dock (Link's own
    /// notification says it arrived). Only Link's public state is read.
    fn transfer_step(&mut self, l: &mut Looper) {
        if !crate::connect::enabled() {
            return;
        }
        let now = crate::connect::phones().into_iter().find_map(|p| {
            let (file, done, size, to) = p.transfer?;
            let far = if size > 0 { (done.min(size) * 1000 / size) as u32 } else { 0 };
            Some((p.sid, p.name, file, far, to))
        });
        let state = self.sh.bar.state;
        match now {
            Some((sid, phone, file, far, to)) => {
                let key = (sid, file.clone());
                if self.sh.link_key.as_ref() == Some(&key) {
                    if self.sh.link.as_ref().is_some_and(|t| t.2 != far) {
                        if let Some(t) = self.sh.link.as_mut() {
                            t.2 = far;
                        }
                        if state == BarState::Transfer {
                            self.damage_bar(l);
                        }
                    }
                } else if state == BarState::Idle && !self.sh.locked {
                    self.sh.link_key = Some(key);
                    self.sh.link = Some((phone, file, far, to));
                    self.go(l, BarState::Transfer);
                }
            }
            None => {
                self.sh.link_key = None;
                if state == BarState::Transfer {
                    self.go(l, BarState::Idle);
                }
            }
        }
    }

    fn draw_transfer(&self, c: &mut Canvas, o: (i32, i32)) {
        let Some((phone, file, far, to)) = &self.sh.link else { return };
        let (h, _) = text::metrics(Font::Strong15);
        let (sh, _) = text::metrics(Font::Small);
        // The same rules as the download: a circle of 18 at 16 from the
        // edges, concentric with the bar's corners (34).
        let (cx, cy) = (o.0 + 16 + 18, o.1 + 34);
        c.fill_circle(cx, cy, 18, 0xFF0A_84FF);
        icons::centered(c, if *to { "upload" } else { "download" }, 18, cx, cy, th::white());
        let x = o.0 + 16 + 36 + 12;
        let bar = Rect::new(o.0 + 440 - 18 - 90, o.1 + 31, 90, 6);
        let pct = format!("{} %", far / 10);
        let room = bar.x - 10 - text::width(Font::Small, &pct) - 12 - x;
        text::draw(c, Font::Strong15, x, o.1 + 34 - h, &text::fit(Font::Strong15, file, room), th::white());
        let what = if *to { format!("Verso {phone}") } else { format!("Da {phone}") };
        text::draw(c, Font::Small, x, o.1 + 36, &text::fit(Font::Small, &what, room), th::t2());
        c.fill_round(bar, 3, th::w(0x1AFF_FFFF));
        c.fill_round(Rect::new(bar.x, bar.y, (bar.w * *far as i32 / 1000).max(6), 6), 3, 0xFF0A_84FF);
        text::draw_right(c, Font::Small, bar.x - 10, o.1 + (68 - sh) / 2, &pct, th::t2());
    }

    fn draw_download(&self, c: &mut Canvas, o: (i32, i32)) {
        let Some((name, far, over)) = &self.sh.download else { return };
        let (h, _) = text::metrics(Font::Strong15);
        let (sh, _) = text::metrics(Font::Small);
        let (cx, cy) = (o.0 + 16 + 18, o.1 + 34);
        c.fill_circle(cx, cy, 18, if *over { CHARGE_GREEN } else { 0xFF0A_84FF });
        icons::centered(c, if *over { "check" } else { "download" }, 18, cx, cy, if *over { th::ink() } else { th::white() });
        let x = o.0 + 16 + 36 + 12;
        let what = if *over { "Installata" } else { "Download in corso" };
        text::draw(c, Font::Strong15, x, o.1 + 34 - h, &text::fit(Font::Strong15, name, 200), th::white());
        text::draw(c, Font::Small, x, o.1 + 36, what, th::t2());
        let bar = Rect::new(o.0 + 440 - 18 - 90, o.1 + 31, 90, 6);
        c.fill_round(bar, 3, th::w(0x1AFF_FFFF));
        match far {
            Some(p) => {
                c.fill_round(
                    Rect::new(bar.x, bar.y, (bar.w * *p as i32 / 1000).max(6), 6),
                    3,
                    if *over { CHARGE_GREEN } else { 0xFF0A_84FF },
                );
                let pct = format!("{} %", p / 10);
                text::draw_right(c, Font::Small, bar.x - 10, o.1 + (68 - sh) / 2, &pct, th::t2());
            }
            // The size is not known yet: a piece that moves.
            None => {
                let t = (ms() % 1200) as i32;
                let x = bar.x + (bar.w - 24) * t / 1200;
                c.fill_round(Rect::new(x, bar.y, 24, 6), 3, 0xFF0A_84FF);
            }
        }
    }

    fn draw_charge(&self, c: &mut Canvas, o: (i32, i32)) {
        let pct = self.sh.battery.map_or(100, |b| b.0) as i32;
        let (h, _) = text::metrics(Font::Strong15);
        c.fill_circle(o.0 + 16 + 18, o.1 + 34, 18, CHARGE_GREEN);
        icons::centered(c, "bolt", 18, o.0 + 16 + 18, o.1 + 34, th::ink());
        text::draw(c, Font::Strong15, o.0 + 16 + 36 + 12, o.1 + (68 - h) / 2, "In carica", th::white());
        let bar = Rect::new(o.0 + 330 - 18 - 56, o.1 + 31, 56, 6);
        c.fill_round(bar, 3, th::w(0x1AFF_FFFF));
        c.fill_round(Rect::new(bar.x, bar.y, (bar.w * pct.clamp(0, 100) / 100).max(6), 6), 3, CHARGE_GREEN);
        text::draw_right(c, Font::Strong15, bar.x - 12, o.1 + (68 - h) / 2, &format!("{pct} %"), th::t2());
    }
}

/// The question's buttons in the bar's units: three equal ones in a row,
/// 16 from the edges and 8 apart.
const ASK_BTNS: [Rect; 3] = [Rect::new(16, 88, 170, 48), Rect::new(194, 88, 172, 48), Rect::new(374, 88, 170, 48)];
/// What each button answers, and its label.
const ASK_CHOICES: [(Choice, &str); 3] =
    [(Choice::Deny, "Non consentire"), (Choice::Once, "Solo questa volta"), (Choice::Allow, "Consenti")];

impl Desktop {
    /// The bar follows the permission questions: it shows the first that
    /// waits when it is free, and goes back to the dock when it is answered
    /// (or the program that asked has gone).
    fn ask_step(&mut self, l: &mut Looper) {
        let q = prompt::question();
        if q != self.sh.question {
            if q.as_ref().map(|q| q.key) != self.sh.question.as_ref().map(|q| q.key) {
                self.sh.ask_focus = 0;
            }
            self.sh.question = q;
            self.damage_bar(l);
        }
        let s = self.sh.bar.state;
        match self.sh.question {
            None if s == BarState::Ask => self.go(l, BarState::Idle),
            Some(_)
                if s != BarState::Ask && !self.sh.locked && self.sh.ending.is_none() && !matches!(s, BarState::Launch | BarState::Prep) =>
            {
                self.go(l, BarState::Ask)
            }
            _ => {}
        }
    }

    /// Answer `i` of [`ASK_CHOICES`] to the question in the bar.
    fn answer_ask(&mut self, l: &mut Looper, i: usize) {
        if let Some(q) = self.sh.question.take() {
            prompt::answer_question(q.key, ASK_CHOICES[i.min(2)].0);
        }
        self.sh.ask_focus = 0;
        self.go(l, BarState::Idle);
    }

    /// Keys on the question: Esc says no, the arrows and Tab move between
    /// the answers, Enter and space give the one they are on.
    fn ask_key(&mut self, l: &mut Looper, k: KeyEvent) {
        match k.key {
            Key::Escape => self.answer_ask(l, 0),
            Key::Enter | Key::Char(' ') => self.answer_ask(l, self.sh.ask_focus),
            Key::Left => self.sh.ask_focus = self.sh.ask_focus.saturating_sub(1),
            Key::Right | Key::Tab => self.sh.ask_focus = (self.sh.ask_focus + 1) % 3,
            _ => return,
        }
        self.damage_bar(l);
    }

    fn draw_ask(&self, c: &mut Canvas, o: (i32, i32)) {
        let Some(q) = &self.sh.question else { return };
        // The app's icon and the permission's symbol on a white tile, both
        // 56: the bar's 31 is their 15 plus the 16 round them.
        res::draw_icon(c, &q.icon, 56, o.0 + 16, o.1 + 16);
        let tile = Rect::new(o.0 + 80, o.1 + 16, 56, 56);
        c.fill_squircle(tile, even(15), th::white());
        icons::centered(c, prompt::symbol(&q.perm), 26, tile.x + 28, tile.y + 28, ui::INK);
        let x = o.0 + 152;
        let room = 560 - 152 - 16;
        // The question on one line with what yes means under it; a long
        // one on two lines alone.
        if text::width(Font::Strong18, &q.text) <= room {
            let (h1, _) = text::metrics(Font::Strong18);
            let (h2, _) = text::metrics(Font::Label13);
            let ty = o.1 + 16 + (56 - h1 - 4 - h2) / 2;
            text::draw(c, Font::Strong18, x, ty, &q.text, th::white());
            text::draw(c, Font::Label13, x, ty + h1 + 4, &text::fit(Font::Label13, &q.detail, room), th::t2());
        } else {
            let lines = text::wrap(Font::Strong16, &q.text, room);
            let (h1, _) = text::metrics(Font::Strong16);
            let n = lines.len().min(2) as i32;
            let ty = o.1 + 16 + (56 - n * h1 - (n - 1) * 2) / 2;
            for (i, line) in lines.iter().take(2).enumerate() {
                let line = if i == 1 && lines.len() > 2 {
                    text::fit(Font::Strong16, &format!("{line} {}", lines[2..].join(" ")), room)
                } else {
                    line.clone()
                };
                text::draw(c, Font::Strong16, x, ty + i as i32 * (h1 + 2), &line, th::white());
            }
        }
        let (bh, _) = text::metrics(Font::Strong15);
        for (i, (r, (choice, label))) in ASK_BTNS.iter().zip(ASK_CHOICES).enumerate() {
            let r = at(o, *r);
            let lit = self.sh.hover == Some(Part::Choice(i)) || self.sh.ask_focus == i;
            let (bg, ink) = match (choice, lit) {
                (Choice::Allow, false) => (th::white(), ui::INK),
                (Choice::Allow, true) => (0xFFE6_E8EC, ui::INK),
                (_, false) => (0x17FF_FFFF, th::white()),
                (_, true) => (0x29FF_FFFF, th::white()),
            };
            c.fill_squircle(r, justkit::corners(i, 3, 15, 6, true), bg);
            text::draw_centered(c, Font::Strong15, r.x + r.w / 2, r.y + (r.h - bh) / 2, label, ink);
        }
    }
}

/// The alarm's buttons: "Posticipa" (or "Ancora" for the timer), "Ferma".
const BELL_BTNS: [Rect; 2] = [Rect::new(16, 88, 260, 48), Rect::new(284, 88, 260, 48)];

impl Desktop {
    /// The bar follows the clock: an alarm or a timer ringing takes it
    /// (after a permission question), and it goes back to the dock once
    /// answered, here or in the window.
    fn bell_step(&mut self, l: &mut Looper) {
        let b = crate::gui::apps::clock::bell();
        if b != self.sh.bell {
            if b.is_some() && self.sh.bell.is_none() {
                self.sh.bell_focus = 1;
            }
            self.sh.bell = b;
            self.damage_bar(l);
        }
        let s = self.sh.bar.state;
        match self.sh.bell {
            None if s == BarState::Alarm => self.go(l, BarState::Idle),
            Some(_)
                if s != BarState::Alarm
                    && self.sh.question.is_none()
                    && !self.sh.locked
                    && self.sh.ending.is_none()
                    && !matches!(s, BarState::Launch | BarState::Prep | BarState::Ask | BarState::Power) =>
            {
                self.go(l, BarState::Alarm)
            }
            _ => {}
        }
    }

    /// Button `i` of [`BELL_BTNS`]: 0 postpones, 1 stops.
    fn answer_bell(&mut self, l: &mut Looper, i: usize) {
        crate::gui::apps::clock::answer_bell(i == 0);
        self.sh.bell = None;
        self.sh.bell_focus = 1;
        self.go(l, BarState::Idle);
    }

    /// Keys on the alarm: Esc and Enter stop it (Enter gives the button it
    /// is on), P postpones, the arrows and Tab move between the two.
    fn bell_key(&mut self, l: &mut Looper, k: KeyEvent) {
        match k.key {
            Key::Escape => self.answer_bell(l, 1),
            Key::Enter | Key::Char(' ') => self.answer_bell(l, self.sh.bell_focus),
            Key::Char('p' | 'P') => self.answer_bell(l, 0),
            Key::Left => self.sh.bell_focus = 0,
            Key::Right => self.sh.bell_focus = 1,
            Key::Tab => self.sh.bell_focus ^= 1,
            _ => return,
        }
        self.damage_bar(l);
    }

    fn draw_bell(&self, c: &mut Canvas, o: (i32, i32)) {
        let Some(b) = &self.sh.bell else { return };
        // The clock's symbol on an amber tile, swinging a little as it
        // rings.
        let tile = Rect::new(o.0 + 16, o.1 + 16, 56, 56);
        c.fill_squircle(tile, even(15), ui::ORANGE);
        let swing = if (ms() / 120).is_multiple_of(2) { -2 } else { 2 };
        icons::centered(c, "alarm-clock", 30, tile.x + 28 + swing, tile.y + 28, ui::INK);
        let x = o.0 + 88;
        let room = 560 - 88 - 16;
        let (h1, _) = text::metrics(Font::Title);
        let (h2, _) = text::metrics(Font::Label13);
        let ty = o.1 + 16 + (56 - h1 - 2 - h2) / 2;
        let title = if b.alarm { b.time.clone() } else { String::from("Il tempo è scaduto") };
        let font = if b.alarm { Font::Title } else { Font::Strong18 };
        let (fh, _) = text::metrics(font);
        text::draw(c, font, x, ty + (h1 - fh) / 2, &title, th::white());
        let sub = if b.alarm { format!("Sveglia · {}", b.label) } else { String::from("Timer") };
        text::draw(c, Font::Label13, x, ty + h1 + 2, &text::fit(Font::Label13, &sub, room), th::t2());
        let (bh, _) = text::metrics(Font::Strong15);
        let labels = [if b.alarm { "Posticipa (9 min)" } else { "Ancora" }, "Ferma"];
        for (i, (r, label)) in BELL_BTNS.iter().zip(labels).enumerate() {
            let r = at(o, *r);
            let lit = self.sh.hover == Some(Part::Bell(i)) || self.sh.bell_focus == i;
            let (bg, ink) = match (i, lit) {
                (1, false) => (ui::ORANGE, ui::INK),
                (1, true) => (0xFFFD_E08A, ui::INK),
                (_, false) => (0x17FF_FFFF, th::white()),
                (_, true) => (0x40FF_FFFF, th::white()),
            };
            c.fill_squircle(r, justkit::corners(i, 2, 15, 6, true), bg);
            text::draw_centered(c, Font::Strong15, r.x + r.w / 2, r.y + (r.h - bh) / 2, label, ink);
        }
    }
}

impl Desktop {
    /// Moves the wave on to now and returns it.
    fn wave(&self) -> Wave {
        let mut w = self.sh.wave.get();
        let now = ms();
        let dt = now.saturating_sub(w.at).min(100) as f32;
        w.at = now;
        let goal = if w.target.is_some() && self.sh.bar.state == BarState::Idle { 1.0 } else { 0.0 };
        if let Some(t) = w.target {
            if w.amount < 0.02 {
                w.px = t;
            } else {
                w.px += (t - w.px) * dt / (WAVE_FOLLOW_MS + dt);
            }
        }
        w.amount += (goal - w.amount) * dt / (WAVE_RISE_MS + dt);
        if (goal - w.amount).abs() < 0.003 {
            w.amount = goal;
        }
        if let Some(t) = w.target {
            if (t - w.px).abs() < 0.05 {
                w.px = t;
            }
        }
        self.sh.wave.set(w);
        w
    }

    /// The wave still moving (to draw again).
    fn wave_moving(&self) -> bool {
        let w = self.sh.wave.get();
        let goal = if w.target.is_some() && self.sh.bar.state == BarState::Idle { 1.0 } else { 0.0 };
        w.amount != goal || w.target.is_some_and(|t| t != w.px && w.amount > 0.0)
    }

    /// The pointer over the dock (or above it, where the icons grow) gives
    /// the wave its place; elsewhere the wave sinks.
    fn wave_pointer(&mut self, l: &mut Looper, x: i32, y: i32) {
        let mut w = self.sh.wave.get();
        let target = if self.sh.bar.state == BarState::Idle && !self.bar_hidden() && self.carry.is_none() {
            let g = self.sh.bar.final_geometry();
            let bar = self.geom_rect(g);
            let grow = (TILE as f32 * (ZOOM - 1.0) * g.k) as i32;
            let band = Rect::new(bar.x - grow * 2, bar.y - grow, bar.w + grow * 4, bar.h + grow);
            band.contains(x, y).then(|| {
                let (ox, _, k) = self.view_place(BarState::Idle, g, 1.0);
                (x as f32 - ox) / k
            })
        } else {
            None
        };
        if target != w.target {
            // Bring the clock up to now before the goal changes.
            w = self.wave();
            w.target = target;
            self.sh.wave.set(w);
            self.damage_bar(l);
        }
    }

    /// The swell of each of the dock's places: the Just button, the apps,
    /// then the status (which does not grow); and the width all of them
    /// add.
    fn swells(&self, lay: &IdleLayout, w: Wave) -> (Vec<Swell>, f32) {
        let step = (TILE + TILE_GAP) as f32;
        let zoom_at = |c: f32| {
            if w.amount <= 0.0 {
                return 1.0;
            }
            let d = (w.px - c).abs() / step;
            if d >= RANGE {
                1.0
            } else {
                {
                    // (cos(pi t) + 1) / 2 as its cubic twin, smoothstep.
                    let t = d / RANGE;
                    1.0 + w.amount * (ZOOM - 1.0) * (1.0 - t * t * (3.0 - 2.0 * t))
                }
            }
        };
        let centre = |r: &Rect| r.x as f32 + r.w as f32 / 2.0;
        let mut zooms: Vec<f32> = core::iter::once(&lay.logo).chain(lay.apps.iter()).map(|r| zoom_at(centre(r))).collect();
        zooms.push(1.0);
        let extra: Vec<f32> = zooms.iter().map(|z| TILE as f32 * (z - 1.0)).collect();
        let total: f32 = extra.iter().sum();
        let mut before = 0.0;
        let swells = zooms
            .iter()
            .zip(&extra)
            .map(|(&zoom, &e)| {
                let shift = before + e / 2.0 - total / 2.0;
                before += e;
                Swell { zoom, shift }
            })
            .collect();
        (swells, total)
    }

    /// The width the wave adds to the dock now, in its units.
    fn wave_extra(&self) -> f32 {
        if self.sh.bar.state != BarState::Idle {
            return 0.0;
        }
        let w = self.sh.wave.get();
        if w.amount <= 0.0 {
            return 0.0;
        }
        self.swells(&self.idle_layout(), w).1
    }

    /// An icon's place at rest moved and grown by its swell (bottom
    /// centre fixed), in 1/256 of a unit: x, y, size.
    fn swollen(r: Rect, sw: Swell) -> (i32, i32, i32) {
        let size = TILE as f32 * sw.zoom;
        let cx = r.x as f32 + r.w as f32 / 2.0 + sw.shift;
        let x = cx - size / 2.0;
        let y = r.bottom() as f32 - size;
        ((x * 256.0) as i32, (y * 256.0) as i32, (size * 256.0) as i32)
    }
}

/// How long the launchpad takes to come in (or go), its wave included.
const LP_MS: u32 = 460;

/// The launchpad coming in: a wave from the middle of the screen out. Each
/// icon and card has its own share of the way, later the farther it is
/// from the middle; it starts a little bigger and farther out, and springs
/// into its place (just past it, and back). Going, the same backwards: the
/// outer ones leave first.
struct LpIn {
    t: f32,
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
}

impl LpIn {
    /// The share of the run the wave takes to reach the corners.
    const WAVE: f32 = 0.4;
    /// How much bigger (and farther out) a thing starts.
    const GROW: f32 = 0.16;

    fn new(t: f32, m: Rect) -> LpIn {
        LpIn {
            t,
            cx: m.x as f32 + m.w as f32 / 2.0,
            cy: m.y as f32 + m.h as f32 / 2.0,
            hw: (m.w as f32 / 2.0).max(1.0),
            hh: (m.h as f32 / 2.0).max(1.0),
        }
    }

    /// How far the thing at `r` has come, 0..1.
    fn progress(&self, r: Rect) -> f32 {
        let nx = (r.x as f32 + r.w as f32 / 2.0 - self.cx) / self.hw;
        let ny = (r.y as f32 + r.h as f32 / 2.0 - self.cy) / self.hh;
        let d = root((nx * nx + ny * ny) / 2.0).min(1.0);
        ((self.t - Self::WAVE * d) / (1.0 - Self::WAVE)).clamp(0.0, 1.0)
    }

    /// Its opacity, 0..255: there well before it has settled.
    fn opacity(&self, p: f32) -> u32 {
        ((p * 2.2).min(1.0) * 255.0) as u32
    }

    /// Where `r` is drawn at `p`, in 1/256 of a unit: x, y, w, h.
    fn place(&self, r: Rect, p: f32) -> (i32, i32, i32, i32) {
        let s = 1.0 + Self::GROW * (1.0 - SPRING.eval(p));
        let (w, h) = (r.w as f32 * s, r.h as f32 * s);
        let mx = self.cx + (r.x as f32 + r.w as f32 / 2.0 - self.cx) * s;
        let my = self.cy + (r.y as f32 + r.h as f32 / 2.0 - self.cy) * s;
        let q = |v: f32| (v * 256.0) as i32;
        (q(mx - w / 2.0), q(my - h / 2.0), q(w), q(h))
    }
}

/// The square root of `v` in 0..1 (a few steps of Newton's).
fn root(v: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    let mut x = if v < 0.25 { 0.5 } else { 1.0 };
    for _ in 0..6 {
        x = 0.5 * (x + v / x);
    }
    x
}
