//! Orologio: l'ora qui e nelle città che scegli, le sveglie, il cronometro
//! con i giri e il timer.
//!
//! On the left the four parts, each with what it is doing (the next alarm,
//! the stopwatch or the timer running), and a clock face with the time
//! here. On the right the part chosen:
//!
//! - Ora del mondo: the time here, big, and a row for each city (added
//!   from the zones justOS knows, removed with the cross or Canc).
//! - Sveglie: alarms with a time, a name and the days they repeat on; a
//!   switch turns one off. They ring also with Orologio closed: then the
//!   desktop looks at them every minute ([`system_tick`]) and the dynamic
//!   bar rings; "Posticipa" rings again in 9 minutes.
//! - Cronometro: hundredths, laps (the best in green, the worst in red).
//! - Timer: a ring that empties, the lengths most used and any other
//!   ("7:30", "90", "1:15:00"); +1 and +5 minutes while it runs.
//!
//! Keys: Ctrl+1..4 the parts (Tab the next). Spazio starts and stops the
//! stopwatch and the timer; L or Invio a lap, Canc resets; Su and Giù
//! choose a city or an alarm, Invio opens the alarm, Spazio switches it,
//! Ctrl+N adds a city or an alarm.
//!
//! The cities are kept in `sys:/home/.cache/clock-cities` (one zone a
//! line), the alarms in `sys:/home/.cache/clock-alarms` ("7:30", on or
//! off, the days as seven 0/1 from Monday, the name; tab between).

use crate::dev::input::{Key, KeyEvent};
use crate::fs;
use crate::gui::gfx::{Canvas, Rect};
use crate::gui::text::{self, Font};
use crate::gui::ui::{self, LineEdit};
use crate::gui::wm::{self, Action, App, Live};
use crate::time;
use crate::tz;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// What rings, for the dynamic bar: shown there over everything until it
/// is answered there or in the window.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Bell {
    /// An alarm (false: the timer).
    pub alarm: bool,
    /// Its time ("7:30"), or "00:00" for the timer.
    pub time: String,
    /// Its name ("Sveglia" when it has none, "Timer").
    pub label: String,
}

static BELL: crate::sync::IrqLock<Option<Bell>> = crate::sync::IrqLock::new(None);
/// The bar's answer, for the window to act on: true postpones the alarm
/// (or starts the timer again), false stops it.
static ANSWER: crate::sync::IrqLock<Option<bool>> = crate::sync::IrqLock::new(None);

/// What rings now, if anything.
pub fn bell() -> Option<Bell> {
    BELL.lock().clone()
}

/// The bar's answer: postpone (`again`) or stop.
pub fn answer_bell(again: bool) {
    *ANSWER.lock() = Some(again);
    *BELL.lock() = None;
}

/// How many Orologio windows are open: with none, [`system_tick`] keeps
/// the alarms.
static OPEN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The alarms kept by the system while Orologio is closed: the minute
/// last looked at, an alarm postponed (minute it rings, time, name) and
/// the one ringing (time, name, since, last chime).
struct System {
    checked_min: u64,
    snooze: Option<(u64, String, String)>,
    ringing: Option<Ringing>,
}

static SYSTEM: crate::sync::IrqLock<System> = crate::sync::IrqLock::new(System { checked_min: 0, snooze: None, ringing: None });

/// The alarms saved in the file: (minute of the day, on, days, name).
fn saved_alarms() -> Vec<Alarm> {
    read(ALARMS_FILE)
        .lines()
        .filter_map(|l| {
            let mut it = l.splitn(4, '\t');
            let min = parse_time(it.next()?)?;
            let on = it.next()? == "on";
            let days = it.next()?.chars().take(7).enumerate().fold(0u8, |d, (i, ch)| if ch == '1' { d | 1 << i } else { d });
            Some(Alarm { min, on, days, label: String::from(it.next().unwrap_or("").trim()) })
        })
        .collect()
}

fn write_alarms(alarms: &[Alarm]) {
    let mut out = String::new();
    for a in alarms {
        let days: String = (0..7).map(|i| if a.days & (1 << i) != 0 { '1' } else { '0' }).collect();
        out.push_str(&format!("{}\t{}\t{days}\t{}\n", fmt_hm(a.min), if a.on { "on" } else { "off" }, a.label));
    }
    write(ALARMS_FILE, &out);
}

/// The alarms of minute `m` on weekday `wd` (and those once, turned off):
/// what rings, if anything, and whether the list changed.
fn due(alarms: &mut [Alarm], m: u32, wd: u8) -> (Option<(u32, String)>, bool) {
    let mut hit = None;
    let mut changed = false;
    for a in alarms {
        if a.on && a.min == m && (a.days == 0 || a.days & (1 << wd) != 0) {
            hit = Some((a.min, a.label.clone()));
            if a.days == 0 {
                a.on = false;
                changed = true;
            }
        }
    }
    (hit, changed)
}

fn alarm_body(min: u32, label: &str) -> String {
    if label.is_empty() {
        format!("Sono le {}.", fmt_hm(min))
    } else {
        format!("{} · {}", fmt_hm(min), label)
    }
}

/// From the desktop, ten times a second: with Orologio closed, the saved
/// alarms ring in the dynamic bar (and are answered there). True when
/// something changed.
pub fn system_tick() -> bool {
    if OPEN.load(core::sync::atomic::Ordering::Relaxed) > 0 {
        return false;
    }
    let now = time::now();
    let minute = now / 60;
    let mut sys = SYSTEM.lock();
    let mut changed = false;
    if let Some(again) = ANSWER.lock().take() {
        if let Some(r) = sys.ringing.take() {
            if again {
                sys.snooze = Some((minute + SNOOZE_MIN, r.time, r.label));
            }
        }
        changed = true;
    }
    if sys.checked_min == 0 {
        sys.checked_min = minute;
    }
    if minute != sys.checked_min {
        sys.checked_min = minute;
        let d = time::from_epoch(now);
        let m = (d.hour * 60 + d.min) as u32;
        let mut alarms = saved_alarms();
        let (mut hit, list_changed) = due(&mut alarms, m, d.weekday as u8);
        if list_changed {
            write_alarms(&alarms);
        }
        if hit.is_none() {
            if let Some((at, t, l)) = sys.snooze.take() {
                if minute >= at {
                    hit = Some((parse_time(&t).unwrap_or(m), l));
                } else {
                    sys.snooze = Some((at, t, l));
                }
            }
        }
        if let Some((min, label)) = hit {
            let up = time::uptime_ms();
            sys.ringing = Some(Ringing { time: fmt_hm(min), label: label.clone(), since: up, beeped: up });
            chime(&[988, 1319, 988, 1319]);
            super::super::notify("Sveglia", &alarm_body(min, &label), "clock");
            changed = true;
        }
    }
    if let Some(r) = &mut sys.ringing {
        let up = time::uptime_ms();
        if up - r.since < ALARM_SOUND_MS && up - r.beeped >= ALARM_EVERY_MS {
            r.beeped = up;
            chime(&[988, 1319, 988, 1319]);
        }
    }
    let b = sys.ringing.as_ref().map(|r| Bell {
        alarm: true,
        time: r.time.clone(),
        label: if r.label.is_empty() { String::from("Sveglia") } else { r.label.clone() },
    });
    let mut cur = BELL.lock();
    if *cur != b {
        *cur = b;
        changed = true;
    }
    changed
}

/// sin of 0, 6, 12... 90 degrees, in 1/1000.
const SIN: [i32; 16] = [0, 105, 208, 309, 407, 500, 588, 669, 743, 809, 866, 914, 951, 978, 995, 1000];

/// sin and cos of `step` sixtieths of a turn, clockwise from 12 o'clock
/// (screen coordinates): (x, y) in 1/1000.
pub fn dial(step: i32) -> (i32, i32) {
    let s = step.rem_euclid(60);
    let q = s / 15;
    let i = (s % 15) as usize;
    let (a, b) = (SIN[i], SIN[15 - i]);
    match q {
        0 => (a, -b),
        1 => (b, a),
        2 => (-a, b),
        _ => (-b, -a),
    }
}

/// How long the dock shows a timer that rang.
const RING_SHOWN_MS: u64 = 30_000;
/// How long an alarm keeps sounding, and how often.
const ALARM_SOUND_MS: u64 = 60_000;
const ALARM_EVERY_MS: u64 = 4_000;
/// "Posticipa": minutes.
const SNOOZE_MIN: u64 = 9;

const CITIES_FILE: &str = "sys:/home/.cache/clock-cities";
const ALARMS_FILE: &str = "sys:/home/.cache/clock-alarms";
const DEFAULT_CITIES: [&str; 4] = ["Europe/London", "America/New_York", "Asia/Tokyo", "Australia/Sydney"];

const SIDEBAR: i32 = 230;
const HEADER: i32 = 70;
const VIEW_STEP: i32 = 43;
const CITY_ROW: i32 = 62;
const ALARM_ROW: i32 = 76;
const PICK_ROW: i32 = 42;
const LAP_ROW: i32 = 34;
const PRESETS: [u64; 6] = [1, 3, 5, 10, 15, 30];

const VIEWS: [(&str, &str, u32); 4] = [
    ("Ora del mondo", "globe", 0xFF60_A5FA),
    ("Sveglie", "alarm-clock", 0xFFFB_923C),
    ("Cronometro", "timer", 0xFF4A_DE80),
    ("Timer", "hourglass", 0xFFA7_8BFA),
];
const DAY_SHORT: [&str; 7] = ["lun", "mar", "mer", "gio", "ven", "sab", "dom"];
const WEEKDAYS: [&str; 7] = ["lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato", "domenica"];
const MONTHS: [&str; 12] =
    ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    World,
    Alarms,
    Stopwatch,
    Timer,
}

const ALL_VIEWS: [View; 4] = [View::World, View::Alarms, View::Stopwatch, View::Timer];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hot {
    View(usize),
    Add,
    City(usize),
    CityRemove(usize),
    Pick(usize),
    PickSearch,
    PickClose,
    Alarm(usize),
    AlarmSwitch(usize),
    EditTime,
    EditLabel,
    EditDay(usize),
    EditDelete,
    EditCancel,
    EditSave,
    Left,
    Right,
    Preset(usize),
    Custom,
    Plus(u64),
    RingStop,
    RingSnooze,
}

struct Alarm {
    /// Minutes from midnight.
    min: u32,
    on: bool,
    /// Bit 0 Monday ... bit 6 Sunday; none: once.
    days: u8,
    label: String,
}

/// The card that adds or changes an alarm.
struct Edit {
    index: Option<usize>,
    time: LineEdit,
    label: LineEdit,
    days: u8,
    /// 0 the time, 1 the name.
    field: u8,
    bad: bool,
}

/// The list of zones to add a city from.
struct Picker {
    search: LineEdit,
    sel: usize,
    scroll: i32,
}

/// An alarm ringing now: its time, its name, since when (uptime) and
/// the last chime.
struct Ringing {
    time: String,
    label: String,
    since: u64,
    beeped: u64,
}

pub struct Clock {
    view: View,
    hot: Option<Hot>,
    last: Rect,
    last_sec: u64,
    // Ora del mondo.
    cities: Vec<&'static str>,
    city_sel: Option<usize>,
    city_scroll: i32,
    picker: Option<Picker>,
    // Sveglie.
    alarms: Vec<Alarm>,
    alarm_sel: Option<usize>,
    alarm_scroll: i32,
    edit: Option<Edit>,
    checked_min: u64,
    snooze: Option<(u64, String, String)>,
    ringing_alarm: Option<Ringing>,
    // Cronometro: time counted before the current run, and when it started.
    sw_acc: u64,
    sw_start: Option<u64>,
    laps: Vec<u64>,
    lap_scroll: i32,
    // Timer: the length chosen, and when it ends (if running) or the time
    // left (if paused).
    timer_len: u64,
    timer_end: Option<u64>,
    timer_left: Option<u64>,
    ringing: bool,
    rang_at: u64,
    custom: LineEdit,
    typing_custom: bool,
    custom_bad: bool,
}

// ---- Times and words ---------------------------------------------------

fn fmt_ms(ms: u64) -> String {
    if ms >= 3_600_000 {
        format!("{}:{:02}:{:02},{:02}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms / 10 % 100)
    } else {
        format!("{:02}:{:02},{:02}", ms / 60_000, ms / 1000 % 60, ms / 10 % 100)
    }
}

fn fmt_left(ms: u64) -> String {
    let s = ms.div_ceil(1000);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn fmt_hm(min: u32) -> String {
    format!("{}:{:02}", min / 60, min % 60)
}

/// "9", "9:30", "9.30", "930" as minutes from midnight.
fn parse_time(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (h, m) = match s.split_once([':', '.']) {
        Some((h, m)) => (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?),
        None if s.len() >= 3 && s.chars().all(|c| c.is_ascii_digit()) => {
            let (h, m) = s.split_at(s.len() - 2);
            (h.parse().ok()?, m.parse().ok()?)
        }
        None => (s.parse::<u32>().ok()?, 0),
    };
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// A timer's length: "90" minutes, "7:30" minutes and seconds, "1:15:00".
fn parse_length(s: &str) -> Option<u64> {
    let parts: Vec<u64> = s.trim().split([':', '.']).map(|p| p.trim().parse::<u64>().ok()).collect::<Option<Vec<u64>>>()?;
    let secs = match parts.as_slice() {
        [m] => m * 60,
        [m, s] if *s < 60 => m * 60 + s,
        [h, m, s] if *m < 60 && *s < 60 => h * 3600 + m * 60 + s,
        _ => return None,
    };
    (1..=24 * 3600).contains(&secs).then_some(secs * 1000)
}

/// "Ogni giorno", "Giorni feriali", "Fine settimana", "Una volta" or the days.
fn days_label(days: u8) -> String {
    match days {
        0 => String::from("Una volta"),
        0x7F => String::from("Ogni giorno"),
        0x1F => String::from("Giorni feriali"),
        0x60 => String::from("Fine settimana"),
        _ => (0..7).filter(|i| days & (1 << i) != 0).map(|i| DAY_SHORT[i]).collect::<Vec<_>>().join(", "),
    }
}

/// The zone's name for people ("Tokyo"), or its IANA name.
fn city_name(zone: &str) -> &str {
    tz::ZONES.iter().find(|z| z.0 == zone).map_or(zone, |z| z.1)
}

/// The zone's offset from UTC now, in seconds.
fn zone_offset(zone: &str) -> i64 {
    let unix = time::utc() as i64 + 946_684_800;
    tz::rule_of(zone).and_then(tz::Zone::parse).map_or(0, |z| z.offset_at(unix).0)
}

/// The local time (seconds since 2000) in a zone.
fn time_in(zone: &str) -> u64 {
    (time::utc() as i64 + zone_offset(zone)).max(0) as u64
}

/// "+1 h", "-5:30 h", "stessa ora".
fn diff_label(diff: i64) -> String {
    if diff == 0 {
        return String::from("stessa ora");
    }
    let a = diff.abs();
    let hours = if a % 3600 == 0 { format!("{}", a / 3600) } else { format!("{}:{:02}", a / 3600, a % 3600 / 60) };
    format!("{}{hours} h", if diff < 0 { '-' } else { '+' })
}

/// "tra 9 h 12 min", "tra 5 min", "tra meno di un minuto".
fn in_label(secs: u64) -> String {
    let m = secs.div_ceil(60);
    match (m / 60, m % 60) {
        (0, 0) => String::from("tra meno di un minuto"),
        (0, m) => format!("tra {m} min"),
        (h, 0) => format!("tra {h} h"),
        (h, m) => format!("tra {h} h {m} min"),
    }
}

fn chime(notes: &[u32]) {
    if !crate::dev::audio::available() || notes.is_empty() {
        return;
    }
    let mut s = crate::dev::audio::tone(notes[0], 160);
    for &hz in &notes[1..] {
        s.samples.extend(crate::dev::audio::tone(hz, 160).samples);
    }
    let _ = crate::dev::audio::play(s);
}

fn read(path: &str) -> String {
    fs::abs(path).and_then(|p| fs::read_file(&p)).map(|b| String::from(String::from_utf8_lossy(&b))).unwrap_or_default()
}

fn write(path: &str, text: &str) {
    if let Ok(dir) = fs::abs("sys:/home/.cache") {
        if !fs::exists(&dir) {
            let _ = fs::make_dir(&dir);
        }
    }
    if let Ok(p) = fs::abs(path) {
        let _ = fs::write_file(&p, text.as_bytes());
    }
}

/// An analogue face with hands for `h:m:s`; the numbers on a big one.
fn draw_face(c: &mut Canvas, cx: i32, cy: i32, r: i32, (h, m, s): (u64, u64, Option<u64>), night: bool) {
    c.fill_circle(cx, cy, r + 3, ui::shadow_strength(64) << 24);
    c.fill_circle(cx, cy, r + 1, ui::line());
    let (face, ink, dim) = if night { (0xFF1C_1D22, 0xFFF4_F4F5, 0xFF71_717A) } else { (ui::well(), ui::text(), ui::text_dim()) };
    c.fill_circle(cx, cy, r, face);
    for i in 0..60 {
        if r < 40 && i % 5 != 0 {
            continue;
        }
        let (dx, dy) = dial(i);
        let (r0, w, col) = if i % 5 == 0 { (r - r / 7 - 2, if r < 40 { 1 } else { 3 }, ink) } else { (r - 7, 1, dim) };
        let (x0, y0) = (cx + dx * r0 / 1000, cy + dy * r0 / 1000);
        let (x1, y1) = (cx + dx * (r - 3) / 1000, cy + dy * (r - 3) / 1000);
        c.line(x0, y0, x1, y1, w, col);
    }
    if r > 90 {
        for n in 1..=12 {
            let (dx, dy) = dial(n * 5);
            let (lh, _) = text::metrics(Font::Strong);
            let rr = r - 30;
            text::draw_centered(c, Font::Strong, cx + dx * rr / 1000, cy + dy * rr / 1000 - lh / 2, &format!("{n}"), ink);
        }
    }
    let hand = |c: &mut Canvas, step: i32, len: i32, w: i32, col: u32| {
        let (dx, dy) = dial(step);
        c.line(cx, cy, cx + dx * len / 1000, cy + dy * len / 1000, w, col);
    };
    hand(c, ((h % 12) * 5 + m / 12) as i32, r * 50 / 100, (r / 20).max(2), ink);
    hand(c, m as i32, r * 75 / 100, (r / 28).max(1), ink);
    if let Some(s) = s {
        hand(c, s as i32, r * 85 / 100, 1, ui::ORANGE);
    }
    c.fill_circle(cx, cy, (r / 22).max(2), ui::ORANGE);
}

fn is_night(hour: u64) -> bool {
    !(7..19).contains(&hour)
}

impl Clock {
    pub fn new() -> Clock {
        let mut cities: Vec<&'static str> =
            read(CITIES_FILE).lines().filter_map(|l| tz::ZONES.iter().find(|z| z.0 == l.trim()).map(|z| z.0)).collect();
        if cities.is_empty() && read(CITIES_FILE).is_empty() {
            cities = DEFAULT_CITIES.to_vec();
        }
        let alarms = saved_alarms();
        // What the system kept while the window was closed is the window's
        // now.
        OPEN.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let (snooze, ringing_alarm) = {
            let mut sys = SYSTEM.lock();
            (sys.snooze.take(), sys.ringing.take())
        };
        Clock {
            view: View::World,
            hot: None,
            last: Rect::new(0, 0, 0, 0),
            last_sec: 0,
            cities,
            city_sel: None,
            city_scroll: 0,
            picker: None,
            alarms,
            alarm_sel: None,
            alarm_scroll: 0,
            edit: None,
            checked_min: time::now() / 60,
            snooze,
            ringing_alarm,
            sw_acc: 0,
            sw_start: None,
            laps: Vec::new(),
            lap_scroll: 0,
            timer_len: 5 * 60_000,
            timer_end: None,
            timer_left: None,
            ringing: false,
            rang_at: 0,
            custom: LineEdit::new("", 10),
            typing_custom: false,
            custom_bad: false,
        }
    }

    // ---- State ---------------------------------------------------------

    fn save_cities(&self) {
        let mut out = String::new();
        for c in &self.cities {
            out.push_str(c);
            out.push('\n');
        }
        // An empty list stays empty (not the cities at first).
        if out.is_empty() {
            out.push('\n');
        }
        write(CITIES_FILE, &out);
    }

    fn save_alarms(&self) {
        write_alarms(&self.alarms);
    }

    fn sort_alarms(&mut self) {
        let chosen = self.alarm_sel.and_then(|i| self.alarms.get(i)).map(|a| (a.min, a.label.clone()));
        self.alarms.sort_by_key(|a| a.min);
        if let Some((m, l)) = chosen {
            self.alarm_sel = self.alarms.iter().position(|a| a.min == m && a.label == l);
        }
    }

    fn stopwatch(&self) -> u64 {
        self.sw_acc + self.sw_start.map_or(0, |s| time::uptime_ms() - s)
    }

    fn sw_toggle(&mut self) {
        let now = time::uptime_ms();
        match self.sw_start.take() {
            Some(s) => self.sw_acc += now - s,
            None => self.sw_start = Some(now),
        }
    }

    fn sw_left(&mut self) {
        if self.sw_start.is_some() {
            self.laps.push(self.stopwatch());
            self.lap_scroll = 0;
        } else {
            self.sw_acc = 0;
            self.laps.clear();
            self.lap_scroll = 0;
        }
    }

    fn timer_idle(&self) -> bool {
        self.timer_end.is_none() && self.timer_left.is_none()
    }

    fn timer_remaining(&self) -> u64 {
        match (self.timer_end, self.timer_left) {
            (Some(end), _) => end.saturating_sub(time::uptime_ms()),
            (None, Some(left)) => left,
            _ => self.timer_len,
        }
    }

    fn timer_toggle(&mut self) {
        self.ringing = false;
        let now = time::uptime_ms();
        if let Some(end) = self.timer_end.take() {
            self.timer_left = Some(end.saturating_sub(now));
        } else {
            let left = self.timer_left.take().unwrap_or(self.timer_len);
            self.timer_end = Some(now + left);
        }
        self.typing_custom = false;
    }

    fn timer_cancel(&mut self) {
        self.ringing = false;
        self.timer_end = None;
        self.timer_left = None;
    }

    fn timer_add(&mut self, ms: u64) {
        if let Some(e) = &mut self.timer_end {
            *e += ms;
        } else if let Some(l) = &mut self.timer_left {
            *l += ms;
        }
        self.timer_len += ms;
    }

    fn apply_custom(&mut self) {
        match parse_length(&self.custom.text) {
            Some(ms) => {
                self.timer_len = ms;
                self.custom_bad = false;
                self.typing_custom = false;
                self.custom.set("");
            }
            None => self.custom_bad = true,
        }
    }

    /// Tells the bar what rings now.
    fn publish_bell(&self) {
        let now = time::uptime_ms();
        let b = if let Some(r) = &self.ringing_alarm {
            Some(Bell {
                alarm: true,
                time: r.time.clone(),
                label: if r.label.is_empty() { String::from("Sveglia") } else { r.label.clone() },
            })
        } else if self.ringing && now.saturating_sub(self.rang_at) < RING_SHOWN_MS {
            Some(Bell { alarm: false, time: fmt_left(0), label: String::from("Timer") })
        } else {
            None
        };
        let mut cur = BELL.lock();
        if *cur != b {
            *cur = b;
        }
    }

    fn ring_timer(&mut self) {
        self.ringing = true;
        self.rang_at = time::uptime_ms();
        self.timer_end = None;
        self.timer_left = None;
        chime(&[880, 1175, 1568]);
        super::super::notify("Timer", "Il tempo è scaduto.", "clock");
    }

    fn ring_alarm(&mut self, min: u32, label: &str) {
        let now = time::uptime_ms();
        self.ringing_alarm = Some(Ringing { time: fmt_hm(min), label: String::from(label), since: now, beeped: now });
        chime(&[988, 1319, 988, 1319]);
        super::super::notify("Sveglia", &alarm_body(min, label), "clock");
    }

    /// The alarms of this minute (and a postponed one) ring.
    fn check_alarms(&mut self) -> bool {
        let now = time::now();
        let minute = now / 60;
        if minute == self.checked_min {
            return false;
        }
        self.checked_min = minute;
        let d = time::from_epoch(now);
        let m = (d.hour * 60 + d.min) as u32;
        let wd = d.weekday as u8;
        let (mut hit, changed) = due(&mut self.alarms, m, wd);
        if changed {
            self.save_alarms();
        }
        if hit.is_none() {
            if let Some((at, t, l)) = self.snooze.take() {
                if minute >= at {
                    hit = Some((parse_time(&t).unwrap_or(m), l));
                } else {
                    self.snooze = Some((at, t, l));
                }
            }
        }
        match hit {
            Some((min, label)) => {
                self.ring_alarm(min, &label);
                true
            }
            None => changed,
        }
    }

    /// When the next alarm rings: seconds from now, and its minute of the day.
    fn next_alarm(&self) -> Option<(u64, u32)> {
        let now = time::now();
        let d = time::from_epoch(now);
        let into = d.hour * 3600 + d.min * 60 + d.sec;
        let mut best: Option<(u64, u32)> = None;
        for a in self.alarms.iter().filter(|a| a.on) {
            for k in 0..8u64 {
                let wd = ((d.weekday + k) % 7) as u8;
                let at = k * 86400 + a.min as u64 * 60;
                if at <= into || (a.days != 0 && a.days & (1 << wd) == 0) {
                    continue;
                }
                let secs = at - into;
                if best.is_none_or(|b| secs < b.0) {
                    best = Some((secs, a.min));
                }
                break;
            }
        }
        if let Some((at, _, _)) = self.snooze {
            let secs = (at * 60).saturating_sub(now);
            if best.is_none_or(|b| secs < b.0) {
                best = Some((secs, (at % 1440) as u32));
            }
        }
        best
    }

    fn open_edit(&mut self, index: Option<usize>) {
        let (t, l, days) = match index.and_then(|i| self.alarms.get(i)) {
            Some(a) => (fmt_hm(a.min), a.label.clone(), a.days),
            None => {
                let d = time::from_epoch(time::now() + 3600);
                (format!("{}:00", d.hour), String::new(), 0)
            }
        };
        let mut time = LineEdit::new(&t, 5);
        time.select_all();
        self.edit = Some(Edit { index, time, label: LineEdit::new(&l, 40), days, field: 0, bad: false });
    }

    fn save_edit(&mut self) {
        let Some(e) = &mut self.edit else { return };
        let Some(min) = parse_time(&e.time.text) else {
            e.bad = true;
            return;
        };
        let a = Alarm { min, on: true, days: e.days, label: String::from(e.label.text.trim()) };
        let label = a.label.clone();
        match e.index {
            Some(i) if i < self.alarms.len() => self.alarms[i] = a,
            _ => self.alarms.push(a),
        }
        self.edit = None;
        self.alarms.sort_by_key(|a| a.min);
        self.alarm_sel = self.alarms.iter().position(|a| a.min == min && a.label == label);
        self.save_alarms();
    }

    fn delete_alarm(&mut self, i: usize) {
        if i < self.alarms.len() {
            self.alarms.remove(i);
            self.save_alarms();
        }
        let n = self.alarms.len();
        self.alarm_sel = if n == 0 { None } else { self.alarm_sel.map(|k| k.min(n - 1)) };
    }

    fn pick_rows(&self) -> Vec<usize> {
        let q = self.picker.as_ref().map(|p| p.search.text.to_lowercase()).unwrap_or_default();
        let here = time::zone_name();
        tz::ZONES
            .iter()
            .enumerate()
            .filter(|(_, z)| z.0 != here && !self.cities.contains(&z.0))
            .filter(|(_, z)| q.is_empty() || z.1.to_lowercase().contains(&q) || z.0.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    }

    fn add_city(&mut self, zone_index: usize) {
        let z = tz::ZONES[zone_index].0;
        if !self.cities.contains(&z) {
            self.cities.push(z);
            self.save_cities();
        }
        self.city_sel = Some(self.cities.len() - 1);
        self.picker = None;
        self.reveal_city();
    }

    fn remove_city(&mut self, i: usize) {
        if i < self.cities.len() {
            self.cities.remove(i);
            self.save_cities();
        }
        let n = self.cities.len();
        self.city_sel = if n == 0 { None } else { self.city_sel.map(|k| k.min(n - 1)) };
    }

    fn show(&mut self, v: View) {
        self.view = v;
        self.picker = None;
        self.edit = None;
        self.typing_custom = false;
    }

    // ---- Where things are ---------------------------------------------

    fn main(area: Rect) -> Rect {
        Rect::new(area.x + SIDEBAR + wm::GAP, area.y, area.w - SIDEBAR - wm::GAP, area.h)
    }

    fn view_rect(area: Rect, i: usize) -> Rect {
        Rect::new(area.x + 12, area.y + 14 + i as i32 * VIEW_STEP, SIDEBAR - 24, 40)
    }

    fn add_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.right() - 16 - 36, m.y + 18, 36, 36)
    }

    fn here_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 16, m.y + HEADER, m.w - 32, 150)
    }

    fn cities_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        let top = Self::here_rect(area).bottom() + 12;
        Rect::new(m.x + 12, top, m.w - 24, m.bottom() - 12 - top)
    }

    fn city_rect(&self, area: Rect, k: usize) -> Rect {
        let r = Self::cities_rect(area);
        Rect::new(r.x, r.y + k as i32 * CITY_ROW - self.city_scroll, r.w, CITY_ROW - 2)
    }

    fn city_remove(r: Rect) -> Rect {
        Rect::new(r.right() - 12 - 30, r.y + (r.h - 30) / 2, 30, 30)
    }

    fn picker_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        let h = (m.h - 40).min(440);
        Rect::new(m.x + (m.w - 380) / 2, m.y + (m.h - h) / 2, 380, h)
    }

    fn picker_parts(area: Rect) -> (Rect, Rect, Rect) {
        let p = Self::picker_rect(area);
        let close = Rect::new(p.right() - 14 - 30, p.y + 14, 30, 30);
        let search = Rect::new(p.x + 16, p.y + 56, p.w - 32, 36);
        let list = Rect::new(p.x + 8, p.y + 104, p.w - 16, p.h - 104 - 10);
        (close, search, list)
    }

    fn alarms_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + 12, m.y + HEADER, m.w - 24, m.h - HEADER - 40)
    }

    fn alarm_rect(&self, area: Rect, k: usize) -> Rect {
        let r = Self::alarms_rect(area);
        Rect::new(r.x, r.y + k as i32 * ALARM_ROW - self.alarm_scroll, r.w, ALARM_ROW - 4)
    }

    fn alarm_switch(r: Rect) -> Rect {
        Rect::new(r.right() - 16 - 54, r.y + (r.h - 34) / 2, 54, 34)
    }

    fn edit_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        Rect::new(m.x + (m.w - 420) / 2, m.y + (m.h - 320) / 2, 420, 320)
    }

    /// The card's parts: time, name, the days, delete, cancel, save.
    fn edit_parts(area: Rect) -> (Rect, Rect, [Rect; 7], Rect, Rect, Rect) {
        let p = Self::edit_rect(area);
        let time = Rect::new(p.x + 20, p.y + 84, 130, 40);
        let label = Rect::new(p.x + 162, p.y + 84, p.w - 182, 40);
        let days = core::array::from_fn(|i| Rect::new(p.x + 20 + i as i32 * 46, p.y + 166, 40, 40));
        let by = p.bottom() - 20 - 38;
        let save = Rect::new(p.right() - 20 - 100, by, 100, 38);
        let cancel = Rect::new(save.x - 10 - 100, by, 100, 38);
        let delete = Rect::new(p.x + 20, by, 100, 38);
        (time, label, days, delete, cancel, save)
    }

    fn ring_rect(area: Rect) -> Rect {
        Rect::new(area.x + (area.w - 380) / 2, area.y + (area.h - 250) / 2, 380, 250)
    }

    fn ring_parts(area: Rect) -> (Rect, Rect) {
        let p = Self::ring_rect(area);
        let by = p.bottom() - 20 - 40;
        let w = (p.w - 40 - 12) / 2;
        (Rect::new(p.x + 20, by, w, 40), Rect::new(p.x + 20 + w + 12, by, w, 40))
    }

    /// Stopwatch: the two round buttons and the laps.
    fn sw_controls(area: Rect) -> [Rect; 2] {
        let m = Self::main(area);
        let cx = m.x + m.w / 2;
        let y = m.y + HEADER + 96;
        [Rect::new(cx - 140, y, 80, 80), Rect::new(cx + 60, y, 80, 80)]
    }

    fn laps_rect(area: Rect) -> Rect {
        let m = Self::main(area);
        let top = m.y + HEADER + 196;
        Rect::new(m.x + 16, top, m.w - 32, m.bottom() - 14 - top)
    }

    /// Timer: the ring's centre and size, its buttons.
    fn timer_ring(area: Rect) -> (i32, i32, i32) {
        let m = Self::main(area);
        (m.x + m.w / 2, m.y + HEADER + 112, 100)
    }

    fn timer_controls(area: Rect) -> [Rect; 2] {
        let (cx, cy, _) = Self::timer_ring(area);
        [Rect::new(cx - 240, cy - 40, 80, 80), Rect::new(cx + 160, cy - 40, 80, 80)]
    }

    fn presets(area: Rect) -> Vec<Rect> {
        let (cx, cy, r) = Self::timer_ring(area);
        let n = PRESETS.len() as i32;
        let x0 = cx - (n * 64 + (n - 1) * 8) / 2;
        (0..n).map(|i| Rect::new(x0 + i * 72, cy + r + 30, 64, 34)).collect()
    }

    fn custom_rect(area: Rect) -> Rect {
        let (cx, cy, r) = Self::timer_ring(area);
        Rect::new(cx - 140, cy + r + 78, 280, 36)
    }

    fn plus_rects(area: Rect) -> [Rect; 2] {
        let (cx, cy, r) = Self::timer_ring(area);
        [Rect::new(cx - 100, cy + r + 30, 92, 34), Rect::new(cx + 8, cy + r + 30, 92, 34)]
    }

    fn hot_at(&self, area: Rect, ax: i32, ay: i32) -> Option<Hot> {
        if self.ringing_alarm.is_some() {
            let (snooze, stop) = Self::ring_parts(area);
            return if snooze.contains(ax, ay) {
                Some(Hot::RingSnooze)
            } else if stop.contains(ax, ay) {
                Some(Hot::RingStop)
            } else {
                None
            };
        }
        if let Some(i) = (0..VIEWS.len()).find(|&i| Self::view_rect(area, i).contains(ax, ay)) {
            return Some(Hot::View(i));
        }
        if let Some(e) = &self.edit {
            let (time, label, days, delete, cancel, save) = Self::edit_parts(area);
            return if time.contains(ax, ay) {
                Some(Hot::EditTime)
            } else if label.contains(ax, ay) {
                Some(Hot::EditLabel)
            } else if let Some(i) = days.iter().position(|r| r.contains(ax, ay)) {
                Some(Hot::EditDay(i))
            } else if e.index.is_some() && delete.contains(ax, ay) {
                Some(Hot::EditDelete)
            } else if cancel.contains(ax, ay) {
                Some(Hot::EditCancel)
            } else if save.contains(ax, ay) {
                Some(Hot::EditSave)
            } else {
                None
            };
        }
        if let Some(p) = &self.picker {
            let (close, search, list) = Self::picker_parts(area);
            if close.contains(ax, ay) {
                return Some(Hot::PickClose);
            }
            if search.contains(ax, ay) {
                return Some(Hot::PickSearch);
            }
            if list.contains(ax, ay) {
                let k = ((ay - list.y + p.scroll) / PICK_ROW) as usize;
                return (k < self.pick_rows().len()).then_some(Hot::Pick(k));
            }
            return None;
        }
        match self.view {
            View::World | View::Alarms if Self::add_rect(area).contains(ax, ay) => Some(Hot::Add),
            View::World => {
                let cr = Self::cities_rect(area);
                if !cr.contains(ax, ay) {
                    return None;
                }
                let k = ((ay - cr.y + self.city_scroll) / CITY_ROW) as usize;
                if k >= self.cities.len() {
                    return None;
                }
                let r = self.city_rect(area, k);
                if Self::city_remove(r).contains(ax, ay) {
                    return Some(Hot::CityRemove(k));
                }
                Some(Hot::City(k))
            }
            View::Alarms => {
                let ar = Self::alarms_rect(area);
                if !ar.contains(ax, ay) {
                    return None;
                }
                let k = ((ay - ar.y + self.alarm_scroll) / ALARM_ROW) as usize;
                if k >= self.alarms.len() {
                    return None;
                }
                let r = self.alarm_rect(area, k);
                if Self::alarm_switch(r).contains(ax, ay) {
                    return Some(Hot::AlarmSwitch(k));
                }
                r.contains(ax, ay).then_some(Hot::Alarm(k))
            }
            View::Stopwatch => {
                let [l, r] = Self::sw_controls(area);
                if l.contains(ax, ay) {
                    Some(Hot::Left)
                } else if r.contains(ax, ay) {
                    Some(Hot::Right)
                } else {
                    None
                }
            }
            View::Timer => {
                let [l, r] = Self::timer_controls(area);
                if l.contains(ax, ay) {
                    return Some(Hot::Left);
                }
                if r.contains(ax, ay) {
                    return Some(Hot::Right);
                }
                if self.timer_idle() {
                    if let Some(i) = Self::presets(area).iter().position(|r| r.contains(ax, ay)) {
                        return Some(Hot::Preset(i));
                    }
                    if Self::custom_rect(area).contains(ax, ay) {
                        return Some(Hot::Custom);
                    }
                } else {
                    let [a, b] = Self::plus_rects(area);
                    if a.contains(ax, ay) {
                        return Some(Hot::Plus(1));
                    }
                    if b.contains(ax, ay) {
                        return Some(Hot::Plus(5));
                    }
                }
                None
            }
        }
    }

    fn reveal_city(&mut self) {
        let Some(k) = self.city_sel else { return };
        let h = Self::cities_rect(self.last).h;
        let top = k as i32 * CITY_ROW;
        if top < self.city_scroll {
            self.city_scroll = top;
        } else if top + CITY_ROW > self.city_scroll + h {
            self.city_scroll = top + CITY_ROW - h;
        }
    }

    fn reveal_alarm(&mut self) {
        let Some(k) = self.alarm_sel else { return };
        let h = Self::alarms_rect(self.last).h;
        let top = k as i32 * ALARM_ROW;
        if top < self.alarm_scroll {
            self.alarm_scroll = top;
        } else if top + ALARM_ROW > self.alarm_scroll + h {
            self.alarm_scroll = top + ALARM_ROW - h;
        }
    }

    fn reveal_pick(&mut self) {
        let area = self.last;
        let Some(p) = &mut self.picker else { return };
        let h = Self::picker_parts(area).2.h;
        let top = p.sel as i32 * PICK_ROW;
        if top < p.scroll {
            p.scroll = top;
        } else if top + PICK_ROW > p.scroll + h {
            p.scroll = top + PICK_ROW - h;
        }
    }

    // ---- Drawing ------------------------------------------------------

    /// What a part is doing, beside its name.
    fn view_status(&self, v: View) -> Option<String> {
        match v {
            View::World => Some(format!("{}", self.cities.len())),
            View::Alarms => self.next_alarm().map(|(_, m)| fmt_hm(m)),
            View::Stopwatch => {
                let ms = self.stopwatch();
                (ms > 0).then(|| format!("{:02}:{:02}", ms / 60_000, ms / 1000 % 60))
            }
            View::Timer => (!self.timer_idle()).then(|| fmt_left(self.timer_remaining())),
        }
    }

    fn draw_sidebar(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let cur = ALL_VIEWS.iter().position(|&v| v == self.view);
        for (i, (name, icon, col)) in VIEWS.iter().enumerate() {
            let r = Self::view_rect(area, i);
            let on = cur == Some(i);
            let radii = justkit::group_corners(i, VIEWS.len(), cur, 20, 6, false);
            k.segment(c, r, radii, "", None, on, self.hot == Some(Hot::View(i)), false, false);
            ui::nav_badge(c, r, icon, *col);
            k.text_mid(
                c,
                if on { Font::Strong } else { Font::Body },
                r.x + ui::NAV_TEXT,
                r.y + r.h / 2,
                name,
                if on { ui::text() } else { ui::text_dim() },
            );
            if let Some(s) = self.view_status(ALL_VIEWS[i]) {
                let live = matches!(ALL_VIEWS[i], View::Stopwatch if self.sw_start.is_some())
                    || matches!(ALL_VIEWS[i], View::Timer if self.timer_end.is_some());
                let col = if live {
                    *col
                } else if on {
                    ui::text()
                } else {
                    ui::text_dim()
                };
                text::draw_right(c, Font::Small, r.right() - 14, r.y + r.h / 2 - 8, &s, col);
            }
        }
        // The time here.
        let d = time::from_epoch(time::now());
        let fr = 58;
        let cx = area.x + SIDEBAR / 2;
        let cy = area.bottom() - 112 - fr;
        if cy - fr > Self::view_rect(area, VIEWS.len() - 1).bottom() + 16 {
            draw_face(c, cx, cy, fr, (d.hour, d.min, Some(d.sec)), false);
            text::draw_centered(c, Font::Strong22, cx, cy + fr + 18, &format!("{:02}:{:02}", d.hour, d.min), ui::text());
            let date = format!("{} {} {}", WEEKDAYS[d.weekday as usize % 7], d.day, MONTHS[(d.month as usize + 11) % 12]);
            text::draw_centered(c, Font::Small, cx, cy + fr + 50, &date, ui::text_dim());
            let zone = time::zone_name();
            text::draw_centered(c, Font::Small, cx, cy + fr + 70, city_name(&zone), ui::text_faint());
        }
    }

    fn header(&self, c: &mut Canvas, m: Rect, title: &str, sub: &str) {
        let k = ui::kit();
        k.text_fit(c, Font::Strong22, m.x + 22, m.y + 30, m.w - 100, title, ui::text());
        k.text_fit(c, Font::Small, m.x + 22, m.y + 52, m.w - 100, sub, ui::text_dim());
    }

    fn draw_world(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let n = self.cities.len();
        let sub = match n {
            0 => String::from("Nessuna città"),
            1 => String::from("1 città"),
            n => format!("{n} città"),
        };
        self.header(c, m, "Ora del mondo", &sub);
        ui::icon_button(c, Self::add_rect(area), "plus", self.hot == Some(Hot::Add));
        // Here.
        let h = Self::here_rect(area);
        ui::well_pane(c, h, 20);
        let now = time::now();
        let d = time::from_epoch(now);
        draw_face(c, h.x + 80, h.y + h.h / 2, 56, (d.hour, d.min, Some(d.sec)), false);
        let tx = h.x + 160;
        let zone = time::zone_name();
        k.text_mid(c, Font::Small, tx, h.y + 28, &format!("Qui · {}", justlang::tr(city_name(&zone))), ui::text_dim());
        let w = text::draw(c, Font::Clock, tx - 2, h.y + 36, &format!("{:02}:{:02}", d.hour, d.min), ui::text());
        text::draw(c, Font::Heading, tx + w + 8, h.y + 74, &format!("{:02}", d.sec), ui::text_faint());
        let date = format!("{} {} {} {}", WEEKDAYS[d.weekday as usize % 7], d.day, MONTHS[(d.month as usize + 11) % 12], d.year);
        k.text_mid(c, Font::Body, tx, h.bottom() - 24, &date, ui::text_dim());
        // The cities.
        let cr = Self::cities_rect(area);
        if self.cities.is_empty() {
            k.empty(
                c,
                Rect::new(cr.x + 30, cr.y + 10, cr.w - 60, 150),
                ui::symbol("globe"),
                "Nessuna città",
                Some("Aggiungi una città con il tasto + (o Ctrl+N)."),
            );
            return;
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&cr));
        let here_off = time::offset_at(time::utc());
        let today = (d.year, d.month, d.day);
        for (i, zone) in self.cities.iter().enumerate() {
            let r = self.city_rect(area, i);
            if r.bottom() < cr.y || r.y > cr.bottom() {
                continue;
            }
            let hot = matches!(self.hot, Some(Hot::City(x) | Hot::CityRemove(x)) if x == i);
            if self.city_sel == Some(i) {
                c.fill_round(r, 16, ui::sel());
            } else if hot {
                c.fill_round(r, 16, ui::hover());
            }
            let t = time_in(zone);
            let cd = time::from_epoch(t);
            let night = is_night(cd.hour);
            let cy = r.y + r.h / 2;
            draw_face(c, r.x + 32, cy, 21, (cd.hour, cd.min, None), night);
            k.text_fit(c, Font::Strong, r.x + 66, cy - 10, r.w - 260, city_name(zone), ui::text());
            let theirs = (cd.year, cd.month, cd.day);
            let day = if theirs == today {
                "Oggi"
            } else if theirs > today {
                "Domani"
            } else {
                "Ieri"
            };
            let rel = format!("{}, {}", justlang::tr(day), justlang::tr(&diff_label(zone_offset(zone) - here_off)));
            let w = k.text_mid(c, Font::Small, r.x + 66, cy + 11, &rel, ui::text_dim());
            k.icon_mid(
                c,
                if night { "moon" } else { "sun" },
                13,
                r.x + 66 + w + 14,
                cy + 11,
                if night { 0xFFA7_8BFA } else { 0xFFFB_BF24 },
            );
            let right = if hot || self.city_sel == Some(i) { Self::city_remove(r).x - 14 } else { r.right() - 18 };
            let (lh, _) = text::metrics(Font::Title);
            text::draw_right(c, Font::Title, right, cy - lh / 2, &format!("{:02}:{:02}", cd.hour, cd.min), ui::text());
            if hot || self.city_sel == Some(i) {
                let x = Self::city_remove(r);
                if self.hot == Some(Hot::CityRemove(i)) {
                    c.fill_round(x, x.h / 2, ui::DANGER_FILL);
                    k.icon_mid(c, "x", 14, x.x + x.w / 2, x.y + x.h / 2, ui::DANGER_TEXT);
                } else {
                    k.icon_mid(c, "x", 14, x.x + x.w / 2, x.y + x.h / 2, ui::text_dim());
                }
            }
            if i + 1 < self.cities.len() {
                c.fill(Rect::new(r.x + 66, r.bottom() + 1, r.w - 80, 1), ui::line());
            }
        }
        c.set_clip(saved);
    }

    fn draw_picker(&self, c: &mut Canvas, area: Rect, focused: bool) {
        let Some(p) = &self.picker else { return };
        let k = ui::kit();
        let m = Self::main(area);
        c.fill(m, 0x6600_0000);
        let r = Self::picker_rect(area);
        ui::drop_shadow(c, r, 22, 24, 90);
        ui::panel(c, r, 22);
        let (close, search, list) = Self::picker_parts(area);
        k.text_mid(c, Font::Strong18, r.x + 20, r.y + 29, "Aggiungi una città", ui::text());
        ui::icon_button(c, close, "x", self.hot == Some(Hot::PickClose));
        p.search.draw(c, search, "Cerca una città", focused);
        let rows = self.pick_rows();
        if rows.is_empty() {
            k.text_mid(c, Font::Body, list.x + 12, list.y + 24, "Nessuna città trovata", ui::text_dim());
            return;
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&list));
        let here_off = time::offset_at(time::utc());
        for (n, &zi) in rows.iter().enumerate() {
            let rr = Rect::new(list.x, list.y + n as i32 * PICK_ROW - p.scroll, list.w, PICK_ROW - 2);
            if rr.bottom() < list.y || rr.y > list.bottom() {
                continue;
            }
            if p.sel == n {
                c.fill_round(rr, 12, ui::sel());
            } else if self.hot == Some(Hot::Pick(n)) {
                c.fill_round(rr, 12, ui::hover());
            }
            let (zone, name, _) = tz::ZONES[zi];
            let cy = rr.y + rr.h / 2;
            k.text_mid(c, Font::Strong, rr.x + 14, cy, name, ui::text());
            let cd = time::from_epoch(time_in(zone));
            let info = format!("{}   {:02}:{:02}", diff_label(zone_offset(zone) - here_off), cd.hour, cd.min);
            text::draw_right(c, Font::Small, rr.right() - 14, cy - 8, &info, ui::text_dim());
        }
        c.set_clip(saved);
    }

    fn draw_alarms(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let sub = match self.next_alarm() {
            Some((secs, min)) => format!("La prossima suona alle {}, {}", fmt_hm(min), in_label(secs)),
            None if self.alarms.is_empty() => String::from("Nessuna sveglia"),
            None => String::from("Nessuna sveglia attiva"),
        };
        self.header(c, m, "Sveglie", &sub);
        ui::icon_button(c, Self::add_rect(area), "plus", self.hot == Some(Hot::Add));
        let ar = Self::alarms_rect(area);
        if self.alarms.is_empty() {
            k.empty(
                c,
                Rect::new(ar.x + 30, ar.y + 30, ar.w - 60, 160),
                ui::symbol("alarm-clock"),
                "Nessuna sveglia",
                Some("Aggiungine una con il tasto + (o Ctrl+N)."),
            );
        } else {
            let saved = c.clip();
            c.set_clip(saved.intersect(&ar));
            for (i, a) in self.alarms.iter().enumerate() {
                let r = self.alarm_rect(area, i);
                if r.bottom() < ar.y || r.y > ar.bottom() {
                    continue;
                }
                if self.alarm_sel == Some(i) {
                    c.fill_round(r, 18, ui::sel());
                } else if matches!(self.hot, Some(Hot::Alarm(x)) if x == i) {
                    c.fill_round(r, 18, ui::hover());
                }
                let ink = if a.on { ui::text() } else { ui::text_faint() };
                text::draw(c, Font::Title, r.x + 18, r.y + 8, &fmt_hm(a.min), ink);
                let mut info = days_label(a.days);
                if !a.label.is_empty() {
                    info = format!("{} · {info}", a.label);
                }
                k.text_fit(
                    c,
                    Font::Small,
                    r.x + 20,
                    r.bottom() - 16,
                    r.w - 120,
                    &info,
                    if a.on { ui::text_dim() } else { ui::text_faint() },
                );
                let sw = Self::alarm_switch(r);
                ui::toggle(c, sw, a.on);
                if i + 1 < self.alarms.len() {
                    c.fill(Rect::new(r.x + 18, r.bottom() + 1, r.w - 36, 1), ui::line());
                }
            }
            c.set_clip(saved);
        }
        let note = "Le sveglie suonano con l'Orologio aperto, anche ridotto a icona.";
        k.text_fit(c, Font::Small, m.x + 22, m.bottom() - 22, m.w - 44, note, ui::text_faint());
    }

    fn draw_edit(&self, c: &mut Canvas, area: Rect, focused: bool) {
        let Some(e) = &self.edit else { return };
        let k = ui::kit();
        let m = Self::main(area);
        c.fill(m, 0x6600_0000);
        let p = Self::edit_rect(area);
        ui::drop_shadow(c, p, 22, 24, 90);
        ui::panel(c, p, 22);
        let title = if e.index.is_some() { "Modifica sveglia" } else { "Nuova sveglia" };
        k.text_mid(c, Font::Strong18, p.x + 20, p.y + 30, title, ui::text());
        let (time, label, days, delete, cancel, save) = Self::edit_parts(area);
        k.text_mid(
            c,
            Font::Small,
            time.x + 2,
            time.y - 14,
            if e.bad { "Ora non valida" } else { "Ora" },
            if e.bad { ui::RED } else { ui::text_dim() },
        );
        k.text_mid(c, Font::Small, label.x + 2, label.y - 14, "Nome", ui::text_dim());
        e.time.draw(c, time, "7:30", focused && e.field == 0);
        e.label.draw(c, label, "Sveglia", focused && e.field == 1);
        k.text_mid(c, Font::Small, p.x + 22, days[0].y - 14, "Ripeti", ui::text_dim());
        for (i, r) in days.iter().enumerate() {
            let on = e.days & (1 << i) != 0;
            let hot = self.hot == Some(Hot::EditDay(i));
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            if on {
                c.fill_circle(cx, cy, r.w / 2, VIEWS[1].2);
            } else {
                c.fill_circle(cx, cy, r.w / 2, if hot { ui::hover() } else { ui::cell() });
            }
            text::draw_centered(c, Font::Strong, cx, cy - 9, justlang::weekday_letter(i), if on { ui::WHITE } else { ui::text() });
        }
        k.text_mid(c, Font::Small, p.x + 22, days[0].bottom() + 20, &days_label(e.days), ui::text_faint());
        if e.index.is_some() {
            if self.hot == Some(Hot::EditDelete) {
                ui::button_color(c, delete, "Elimina", 0xFFDC_2626, ui::WHITE);
            } else {
                ui::button_color(c, delete, "Elimina", 0xFFEF_4444, ui::WHITE);
            }
        }
        ui::button(c, cancel, "Annulla", false, self.hot == Some(Hot::EditCancel));
        ui::button(c, save, "Salva", true, self.hot == Some(Hot::EditSave));
    }

    fn draw_ringing(&self, c: &mut Canvas, area: Rect) {
        let Some(r) = &self.ringing_alarm else { return };
        let k = ui::kit();
        c.fill(area, 0x6600_0000);
        let p = Self::ring_rect(area);
        ui::drop_shadow(c, p, 24, 24, 110);
        ui::panel(c, p, 24);
        let cx = p.x + p.w / 2;
        c.fill_circle(cx, p.y + 44, 24, VIEWS[1].2);
        k.icon_mid(c, "bell-ring", 22, cx, p.y + 44, ui::WHITE);
        text::draw_centered(c, Font::Clock, cx, p.y + 76, &r.time, ui::text());
        let label = if r.label.is_empty() { "Sveglia" } else { &r.label };
        text::draw_centered(c, Font::Body, cx, p.y + 152, label, ui::text_dim());
        let (snooze, stop) = Self::ring_parts(area);
        ui::button(c, snooze, &format!("Posticipa ({SNOOZE_MIN} min)"), false, self.hot == Some(Hot::RingSnooze));
        let bg = if self.hot == Some(Hot::RingStop) { 0xFFEA_580C } else { ui::ORANGE };
        ui::button_color(c, stop, "Ferma", bg, ui::WHITE);
    }

    fn draw_stopwatch(&self, c: &mut Canvas, area: Rect) {
        let k = ui::kit();
        let m = Self::main(area);
        let running = self.sw_start.is_some();
        let ms = self.stopwatch();
        let sub = match (running, ms, self.laps.len()) {
            (true, _, 0) => String::from("In corso"),
            (true, _, n) => format!("In corso · {n} giri"),
            (false, 0, _) => String::from("Premi Spazio per partire"),
            (false, _, 0) => String::from("Fermo"),
            (false, _, n) => format!("Fermo · {n} giri"),
        };
        self.header(c, m, "Cronometro", &sub);
        let cx = m.x + m.w / 2;
        text::draw_centered(c, Font::Clock, cx, m.y + HEADER - 4, &fmt_ms(ms), ui::text());
        let [l, r] = Self::sw_controls(area);
        let left = if running { "Giro" } else { "Azzera" };
        let can_left = running || ms > 0;
        c.fill_circle(l.x + 40, l.y + 40, 40, ui::cell());
        if self.hot == Some(Hot::Left) && can_left {
            c.fill_circle(l.x + 40, l.y + 40, 40, ui::hover());
        }
        text::draw_centered(c, Font::Strong, l.x + 40, l.y + 30, left, if can_left { ui::text() } else { ui::text_faint() });
        let (bg, label, fg) = if running { (0x66FF_453A, "Stop", ui::RED) } else { (0x6630_D158, "Avvia", ui::GREEN) };
        c.fill_circle(r.x + 40, r.y + 40, 40, bg);
        if self.hot == Some(Hot::Right) {
            c.fill_circle(r.x + 40, r.y + 40, 40, ui::fg(0x18));
        }
        text::draw_centered(c, Font::Strong, r.x + 40, r.y + 30, label, fg);
        // The laps.
        let lr = Self::laps_rect(area);
        if lr.h < 60 {
            return;
        }
        ui::well_pane(c, lr, 18);
        let cols = [lr.x + 20, lr.x + lr.w / 2, lr.right() - 20];
        k.caps(c, Font::Caps, cols[0], lr.y + 18, "Giro", 2, ui::text_faint());
        let w = text::width(Font::Caps, "TEMPO DEL GIRO") + 12;
        k.caps(c, Font::Caps, cols[1] - w / 2, lr.y + 18, "Tempo del giro", 2, ui::text_faint());
        let tw = text::width(Font::Caps, "TOTALE") + 6;
        k.caps(c, Font::Caps, cols[2] - tw, lr.y + 18, "Totale", 2, ui::text_faint());
        let body = Rect::new(lr.x, lr.y + 34, lr.w, lr.h - 40);
        if ms == 0 {
            k.text_mid(c, Font::Small, cols[0], body.y + 20, "I giri compaiono qui (L o Invio mentre corre).", ui::text_faint());
            return;
        }
        // Each lap's time; the current one on top.
        let lap_time = |i: usize| self.laps[i] - if i > 0 { self.laps[i - 1] } else { 0 };
        let (best, worst) = if self.laps.len() >= 2 {
            let times: Vec<u64> = (0..self.laps.len()).map(lap_time).collect();
            let b = (0..times.len()).min_by_key(|&i| times[i]);
            let w = (0..times.len()).max_by_key(|&i| times[i]);
            (b, w)
        } else {
            (None, None)
        };
        let mut rows: Vec<(usize, u64, u64, u32)> = Vec::new();
        let cur = ms - self.laps.last().copied().unwrap_or(0);
        rows.push((self.laps.len() + 1, cur, ms, ui::text()));
        for i in (0..self.laps.len()).rev() {
            let col = if Some(i) == best {
                ui::GREEN
            } else if Some(i) == worst {
                ui::RED
            } else {
                ui::text()
            };
            rows.push((i + 1, lap_time(i), self.laps[i], col));
        }
        let saved = c.clip();
        c.set_clip(saved.intersect(&body));
        for (n, (num, lap, total, col)) in rows.iter().enumerate() {
            let y = body.y + n as i32 * LAP_ROW - self.lap_scroll;
            if y + LAP_ROW < body.y || y > body.bottom() {
                continue;
            }
            c.fill(Rect::new(lr.x + 16, y, lr.w - 32, 1), ui::line());
            let cy = y + LAP_ROW / 2;
            k.text_mid(c, Font::Body, cols[0], cy, &format!("Giro {num}"), *col);
            text::draw_centered(c, Font::Mono, cols[1], cy - 9, &fmt_ms(*lap), *col);
            text::draw_right(c, Font::Mono, cols[2], cy - 9, &fmt_ms(*total), if n == 0 { ui::text() } else { ui::text_dim() });
        }
        c.set_clip(saved);
    }

    fn draw_timer(&self, c: &mut Canvas, area: Rect, focused: bool) {
        let m = Self::main(area);
        let left = self.timer_remaining();
        let running = self.timer_end.is_some();
        let sub = if self.ringing {
            String::from("Il tempo è scaduto")
        } else if running {
            let end = time::from_epoch(time::now() + left / 1000);
            format!("Suona alle {:02}:{:02}", end.hour, end.min)
        } else if self.timer_left.is_some() {
            String::from("In pausa")
        } else {
            String::from("Scegli quanto e premi Avvia")
        };
        self.header(c, m, "Timer", &sub);
        let (cx, cy, rr) = Self::timer_ring(area);
        c.arc(cx, cy, rr, 8, 1000, ui::cell());
        let total = self.timer_len.max(1);
        let share = (left.min(total) * 1000 / total) as u32;
        if share > 0 && !self.timer_idle() {
            c.arc(cx, cy, rr, 8, share.max(1), VIEWS[3].2);
        }
        let (lh, _) = text::metrics(Font::Clock);
        text::draw_centered(c, Font::Clock, cx, cy - lh / 2 - 8, &fmt_left(left), if self.ringing { ui::ORANGE } else { ui::text() });
        let mins = self.timer_len / 60_000;
        let secs = self.timer_len / 1000 % 60;
        let what = if secs == 0 { format!("{mins} min") } else { format!("{mins} min {secs} s") };
        text::draw_centered(c, Font::Small, cx, cy + lh / 2 - 2, &what, ui::text_dim());
        // The two round buttons.
        let [l, r] = Self::timer_controls(area);
        c.fill_circle(l.x + 40, l.y + 40, 40, ui::cell());
        if self.hot == Some(Hot::Left) {
            c.fill_circle(l.x + 40, l.y + 40, 40, ui::hover());
        }
        let idle = self.timer_idle();
        text::draw_centered(
            c,
            Font::Strong,
            l.x + 40,
            l.y + 30,
            "Annulla",
            if idle && !self.ringing { ui::text_faint() } else { ui::text() },
        );
        let (bg, label, fg) = if running {
            (0x66FF_9F0A, "Pausa", ui::WARNING)
        } else if self.timer_left.is_some() {
            (0x6630_D158, "Riprendi", ui::GREEN)
        } else {
            (0x6630_D158, "Avvia", ui::GREEN)
        };
        c.fill_circle(r.x + 40, r.y + 40, 40, bg);
        if self.hot == Some(Hot::Right) {
            c.fill_circle(r.x + 40, r.y + 40, 40, ui::fg(0x18));
        }
        text::draw_centered(c, Font::Strong, r.x + 40, r.y + 30, label, fg);
        if idle {
            for (i, (pr, mins)) in Self::presets(area).iter().zip(PRESETS).enumerate() {
                let sel = mins * 60_000 == self.timer_len;
                let bg = if sel {
                    VIEWS[3].2
                } else if self.hot == Some(Hot::Preset(i)) {
                    ui::sel()
                } else {
                    ui::cell()
                };
                c.fill_round(*pr, 17, bg);
                text::draw_centered(
                    c,
                    Font::Strong,
                    pr.x + pr.w / 2,
                    pr.y + 8,
                    &format!("{mins} min"),
                    if sel { ui::WHITE } else { ui::text() },
                );
            }
            let cr = Self::custom_rect(area);
            let ph = if self.custom_bad { "Non valido: prova 7:30 o 90" } else { "Altro: 7:30, 90 o 1:15:00" };
            self.custom.draw(c, cr, ph, focused && self.typing_custom);
        } else {
            let [a, b] = Self::plus_rects(area);
            ui::button(c, a, "+1 min", false, self.hot == Some(Hot::Plus(1)));
            ui::button(c, b, "+5 min", false, self.hot == Some(Hot::Plus(5)));
        }
    }
}

/// The window closed: nothing of it rings any more.
impl Drop for Clock {
    /// The system keeps the alarm postponed or ringing, and goes on from
    /// this minute (it is not looked at twice).
    fn drop(&mut self) {
        let mut sys = SYSTEM.lock();
        sys.checked_min = self.checked_min;
        sys.snooze = self.snooze.take();
        sys.ringing = self.ringing_alarm.take();
        if sys.ringing.is_none() {
            *BELL.lock() = None;
        }
        *ANSWER.lock() = None;
        OPEN.fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
    }
}

impl App for Clock {
    fn menus(&self) -> alloc::vec::Vec<crate::gui::wm::Menu> {
        use crate::dev::input::Key as K;
        use crate::gui::wm as m;
        alloc::vec![
            m::Menu::new("File", alloc::vec![m::item("Aggiungi una città o una sveglia", "plus", m::ctrl(K::Char('n')))]),
            m::Menu::new(
                "Vista",
                alloc::vec![
                    m::item("Ora del mondo", "globe", m::ctrl(K::Char('1'))),
                    m::item("Sveglie", "alarm-clock", m::ctrl(K::Char('2'))),
                    m::item("Cronometro", "timer", m::ctrl(K::Char('3'))),
                    m::item("Timer", "hourglass", m::ctrl(K::Char('4')))
                ]
            )
        ]
    }

    fn title(&self) -> String {
        String::from("Orologio")
    }

    fn icon(&self) -> &str {
        "clock"
    }

    fn kind(&self) -> &'static str {
        "clock"
    }

    fn size(&self) -> (i32, i32) {
        (860, 580)
    }

    fn resizable(&self) -> bool {
        true
    }

    fn sidebar(&self) -> i32 {
        SIDEBAR
    }

    fn draw(&mut self, c: &mut Canvas, area: Rect, _blur: &Canvas, focused: bool) {
        self.last = area;
        let max_c = (self.cities.len() as i32 * CITY_ROW - Self::cities_rect(area).h).max(0);
        self.city_scroll = self.city_scroll.clamp(0, max_c);
        let max_a = (self.alarms.len() as i32 * ALARM_ROW - Self::alarms_rect(area).h).max(0);
        self.alarm_scroll = self.alarm_scroll.clamp(0, max_a);
        self.draw_sidebar(c, area);
        match self.view {
            View::World => {
                self.draw_world(c, area);
                self.draw_picker(c, area, focused);
            }
            View::Alarms => {
                self.draw_alarms(c, area);
                self.draw_edit(c, area, focused);
            }
            View::Stopwatch => self.draw_stopwatch(c, area),
            View::Timer => self.draw_timer(c, area, focused),
        }
        self.draw_ringing(c, area);
    }

    fn press(&mut self, x: i32, y: i32, double: bool, area: Rect) -> Action {
        let (ax, ay) = (area.x + x, area.y + y);
        let hot = self.hot_at(area, ax, ay);
        if hot != Some(Hot::Custom) && self.view == View::Timer {
            self.typing_custom = false;
        }
        match hot {
            Some(Hot::RingStop) => self.ringing_alarm = None,
            Some(Hot::RingSnooze) => {
                if let Some(r) = self.ringing_alarm.take() {
                    self.snooze = Some((time::now() / 60 + SNOOZE_MIN, r.time, r.label));
                }
            }
            Some(Hot::View(i)) => self.show(ALL_VIEWS[i]),
            Some(Hot::Add) => match self.view {
                View::World => self.picker = Some(Picker { search: LineEdit::new("", 30), sel: 0, scroll: 0 }),
                _ => self.open_edit(None),
            },
            Some(Hot::City(k)) => self.city_sel = Some(k),
            Some(Hot::CityRemove(k)) => self.remove_city(k),
            Some(Hot::PickClose) => self.picker = None,
            Some(Hot::PickSearch) => {
                let (_, s, _) = Self::picker_parts(area);
                if let Some(p) = &mut self.picker {
                    p.search.press(s, ax, double);
                }
            }
            Some(Hot::Pick(k)) => {
                if let Some(&zi) = self.pick_rows().get(k) {
                    self.add_city(zi);
                }
            }
            Some(Hot::Alarm(k)) => {
                if self.alarm_sel == Some(k) || double {
                    self.open_edit(Some(k));
                }
                self.alarm_sel = Some(k);
            }
            Some(Hot::AlarmSwitch(k)) => {
                if let Some(a) = self.alarms.get_mut(k) {
                    a.on = !a.on;
                    self.save_alarms();
                }
                self.alarm_sel = Some(k);
            }
            Some(Hot::EditTime) => {
                let (t, ..) = Self::edit_parts(area);
                if let Some(e) = &mut self.edit {
                    e.field = 0;
                    e.time.press(t, ax, double);
                }
            }
            Some(Hot::EditLabel) => {
                let (_, l, ..) = Self::edit_parts(area);
                if let Some(e) = &mut self.edit {
                    e.field = 1;
                    e.label.press(l, ax, double);
                }
            }
            Some(Hot::EditDay(i)) => {
                if let Some(e) = &mut self.edit {
                    e.days ^= 1 << i;
                }
            }
            Some(Hot::EditDelete) => {
                if let Some(i) = self.edit.take().and_then(|e| e.index) {
                    self.delete_alarm(i);
                }
            }
            Some(Hot::EditCancel) => self.edit = None,
            Some(Hot::EditSave) => self.save_edit(),
            Some(Hot::Left) => match self.view {
                View::Stopwatch => self.sw_left(),
                _ => self.timer_cancel(),
            },
            Some(Hot::Right) => match self.view {
                View::Stopwatch => self.sw_toggle(),
                _ => self.timer_toggle(),
            },
            Some(Hot::Preset(i)) => {
                self.timer_len = PRESETS[i] * 60_000;
                self.ringing = false;
            }
            Some(Hot::Custom) => {
                self.typing_custom = true;
                self.custom.press(Self::custom_rect(area), ax, double);
            }
            Some(Hot::Plus(m)) => self.timer_add(m * 60_000),
            None => {
                // A click outside a card closes it.
                if self.picker.is_some() && !Self::picker_rect(area).contains(ax, ay) {
                    self.picker = None;
                } else if self.edit.is_some() && !Self::edit_rect(area).contains(ax, ay) {
                    self.edit = None;
                } else if self.view == View::World {
                    self.city_sel = None;
                } else if self.view == View::Alarms {
                    self.alarm_sel = None;
                } else {
                    return Action::Redraw;
                }
            }
        }
        Action::Redraw
    }

    fn hover(&mut self, at: Option<(i32, i32)>, area: Rect) -> bool {
        let h = at.and_then(|(x, y)| self.hot_at(area, area.x + x, area.y + y));
        let changed = h != self.hot;
        self.hot = h;
        changed
    }

    fn scroll(&mut self, lines: i32) -> bool {
        let area = self.last;
        if self.picker.is_some() {
            let n = self.pick_rows().len() as i32;
            let max = (n * PICK_ROW - Self::picker_parts(area).2.h).max(0);
            let Some(p) = &mut self.picker else { return false };
            let old = p.scroll;
            p.scroll = (p.scroll + lines * PICK_ROW).clamp(0, max);
            return old != p.scroll;
        }
        match self.view {
            View::World => {
                let old = self.city_scroll;
                let max = (self.cities.len() as i32 * CITY_ROW - Self::cities_rect(area).h).max(0);
                self.city_scroll = (self.city_scroll + lines * CITY_ROW).clamp(0, max);
                old != self.city_scroll
            }
            View::Alarms => {
                let old = self.alarm_scroll;
                let max = (self.alarms.len() as i32 * ALARM_ROW - Self::alarms_rect(area).h).max(0);
                self.alarm_scroll = (self.alarm_scroll + lines * ALARM_ROW).clamp(0, max);
                old != self.alarm_scroll
            }
            View::Stopwatch => {
                let old = self.lap_scroll;
                let rows = self.laps.len() as i32 + 1;
                let max = (rows * LAP_ROW - (Self::laps_rect(area).h - 40)).max(0);
                self.lap_scroll = (self.lap_scroll + lines * LAP_ROW).clamp(0, max);
                old != self.lap_scroll
            }
            View::Timer => false,
        }
    }

    fn key(&mut self, ev: KeyEvent) -> Action {
        // An alarm ringing: Invio or Esc stops it, P postpones it.
        if let Some(r) = &self.ringing_alarm {
            match ev.key {
                Key::Enter | Key::Escape | Key::Char(' ') => self.ringing_alarm = None,
                Key::Char('p' | 'P') => {
                    self.snooze = Some((time::now() / 60 + SNOOZE_MIN, r.time.clone(), r.label.clone()));
                    self.ringing_alarm = None;
                }
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        // The alarm's card.
        if let Some(e) = &mut self.edit {
            match ev.key {
                Key::Escape => self.edit = None,
                Key::Enter => self.save_edit(),
                Key::Tab => e.field ^= 1,
                _ => {
                    let f = if e.field == 0 { &mut e.time } else { &mut e.label };
                    if !f.key(&ev) {
                        return Action::None;
                    }
                    e.bad = false;
                }
            }
            return Action::Redraw;
        }
        // The cities to add.
        if self.picker.is_some() {
            let n = self.pick_rows().len();
            let p = self.picker.as_mut().unwrap();
            match ev.key {
                Key::Escape => self.picker = None,
                Key::Down => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
                Key::Up => p.sel = p.sel.saturating_sub(1),
                Key::Enter => {
                    let sel = p.sel;
                    if let Some(&zi) = self.pick_rows().get(sel) {
                        self.add_city(zi);
                    }
                    return Action::Redraw;
                }
                _ => {
                    if !p.search.key(&ev) {
                        return Action::None;
                    }
                    p.sel = 0;
                    p.scroll = 0;
                }
            }
            self.reveal_pick();
            return Action::Redraw;
        }
        if ev.ctrl {
            match ev.key {
                Key::Char(c @ '1'..='4') => self.show(ALL_VIEWS[c as usize - '1' as usize]),
                Key::Char('n' | 'N') => match self.view {
                    View::World => self.picker = Some(Picker { search: LineEdit::new("", 30), sel: 0, scroll: 0 }),
                    View::Alarms => self.open_edit(None),
                    _ => return Action::None,
                },
                _ if self.typing_custom => {
                    if !self.custom.key(&ev) {
                        return Action::None;
                    }
                }
                _ => return Action::None,
            }
            return Action::Redraw;
        }
        if ev.key == Key::Tab {
            let i = ALL_VIEWS.iter().position(|&v| v == self.view).unwrap_or(0);
            self.show(ALL_VIEWS[(i + 1) % 4]);
            return Action::Redraw;
        }
        // The timer's other length.
        if self.typing_custom {
            match ev.key {
                Key::Enter => self.apply_custom(),
                Key::Escape => {
                    self.typing_custom = false;
                    self.custom.set("");
                    self.custom_bad = false;
                }
                _ => {
                    if !self.custom.key(&ev) {
                        return Action::None;
                    }
                    self.custom_bad = false;
                }
            }
            return Action::Redraw;
        }
        match self.view {
            View::World => {
                let n = self.cities.len();
                match ev.key {
                    Key::Down if n > 0 => self.city_sel = Some(self.city_sel.map_or(0, |k| (k + 1).min(n - 1))),
                    Key::Up if n > 0 => self.city_sel = Some(self.city_sel.map_or(0, |k| k.saturating_sub(1))),
                    Key::Delete | Key::Backspace => match self.city_sel {
                        Some(k) => self.remove_city(k),
                        None => return Action::None,
                    },
                    Key::Escape => self.city_sel = None,
                    _ => return Action::None,
                }
                self.reveal_city();
            }
            View::Alarms => {
                let n = self.alarms.len();
                match ev.key {
                    Key::Down if n > 0 => self.alarm_sel = Some(self.alarm_sel.map_or(0, |k| (k + 1).min(n - 1))),
                    Key::Up if n > 0 => self.alarm_sel = Some(self.alarm_sel.map_or(0, |k| k.saturating_sub(1))),
                    Key::Enter => match self.alarm_sel {
                        Some(k) => self.open_edit(Some(k)),
                        None => self.open_edit(None),
                    },
                    Key::Char(' ') => match self.alarm_sel.and_then(|k| self.alarms.get_mut(k)) {
                        Some(a) => {
                            a.on = !a.on;
                            self.save_alarms();
                        }
                        None => return Action::None,
                    },
                    Key::Delete | Key::Backspace => match self.alarm_sel {
                        Some(k) => self.delete_alarm(k),
                        None => return Action::None,
                    },
                    Key::Escape => self.alarm_sel = None,
                    _ => return Action::None,
                }
                self.sort_alarms();
                self.reveal_alarm();
            }
            View::Stopwatch => match ev.key {
                Key::Char(' ') => self.sw_toggle(),
                Key::Enter | Key::Char('l' | 'L') if self.sw_start.is_some() => self.sw_left(),
                Key::Delete | Key::Backspace | Key::Char('r' | 'R') if self.sw_start.is_none() => self.sw_left(),
                _ => return Action::None,
            },
            View::Timer => match ev.key {
                Key::Char(' ') | Key::Enter => self.timer_toggle(),
                Key::Escape | Key::Delete | Key::Backspace => self.timer_cancel(),
                Key::Up if self.timer_idle() => self.timer_len = (self.timer_len / 60_000 + 1).min(24 * 60) * 60_000,
                Key::Down if self.timer_idle() => self.timer_len = (self.timer_len / 60_000).saturating_sub(1).max(1) * 60_000,
                Key::Up | Key::Char('+') => self.timer_add(60_000),
                Key::Char(c) if c.is_ascii_digit() && self.timer_idle() => {
                    self.typing_custom = true;
                    self.custom.set("");
                    self.custom.key(&ev);
                }
                _ => return Action::None,
            },
        }
        Action::Redraw
    }

    fn tick(&mut self) -> bool {
        let mut redraw = false;
        if let Some(again) = ANSWER.lock().take() {
            if self.ringing_alarm.is_some() {
                if again {
                    if let Some(r) = self.ringing_alarm.take() {
                        self.snooze = Some((time::now() / 60 + SNOOZE_MIN, r.time, r.label));
                    }
                } else {
                    self.ringing_alarm = None;
                }
            } else if self.ringing {
                self.ringing = false;
                if again {
                    self.timer_toggle();
                }
            }
            redraw = true;
        }
        if self.timer_end.is_some_and(|e| time::uptime_ms() >= e) {
            self.ring_timer();
            redraw = true;
        }
        if self.check_alarms() {
            redraw = true;
        }
        if let Some(r) = &mut self.ringing_alarm {
            let now = time::uptime_ms();
            if now - r.since < ALARM_SOUND_MS && now - r.beeped >= ALARM_EVERY_MS {
                r.beeped = now;
                chime(&[988, 1319, 988, 1319]);
            }
        }
        self.publish_bell();
        let sec = time::now();
        let changed = sec != self.last_sec;
        self.last_sec = sec;
        redraw || changed || self.timer_end.is_some()
    }

    /// The stopwatch runs smoothly (hundredths).
    fn animating(&self) -> bool {
        self.view == View::Stopwatch && self.sw_start.is_some()
    }

    fn frame(&mut self) -> bool {
        true
    }

    /// An alarm ringing, a timer running or one that rang in the last half
    /// minute, or the stopwatch running.
    fn activity(&self) -> Option<Live> {
        let now = time::uptime_ms();
        if let Some(r) = &self.ringing_alarm {
            let label = if r.label.is_empty() { String::from("Sveglia") } else { r.label.clone() };
            return Some(Live::Timer { left: r.time.clone(), label, ringing: true });
        }
        let label = String::from("Timer");
        match self.timer_end {
            // Its end passed while the window was minimised: it rings as
            // soon as the window ticks again.
            Some(end) if now >= end => return Some(Live::Timer { left: fmt_left(0), label, ringing: true }),
            Some(end) => return Some(Live::Timer { left: fmt_left(end - now), label, ringing: false }),
            None if self.ringing && now.saturating_sub(self.rang_at) < RING_SHOWN_MS => {
                return Some(Live::Timer { left: fmt_left(0), label, ringing: true })
            }
            None => {}
        }
        if self.sw_start.is_some() {
            let ms = self.stopwatch();
            return Some(Live::Timer {
                left: format!("{:02}:{:02}", ms / 60_000, ms / 1000 % 60),
                label: String::from("Cronometro"),
                ringing: false,
            });
        }
        None
    }
}
