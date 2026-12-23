//! The user's settings, kept in `sys:/system/settings` as `key=value` lines.

use crate::dev::input;
use crate::dev::keymap::Layout;
use crate::fs;
use crate::sync::Mutex;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

const FILE: &str = "sys:/system/settings";
const FILE_TMP: &str = "sys:/system/settings.tmp";

#[derive(Clone)]
pub struct Settings {
    pub name: String,
    pub layout: Layout,
    pub wallpaper: String,
    pub setup_done: bool,
    /// Screen resolution chosen by the user (needs a display driver).
    pub resolution: Option<(u32, u32)>,
    /// Sound volume, 0 to 100.
    pub volume: u32,
    /// Play a sound when the desktop appears.
    pub startup_sound: bool,
    /// The password that unlocks the computer, as "salt:hash" in hex
    /// (empty: no password).
    pub password: String,
    /// The password is a PIN of this many digits (0: it is not): the lock
    /// screen shows a keypad.
    pub pin: u32,
    /// Lock the screen after this many minutes without input (0: never).
    pub lock_after: u32,
    /// The size of the interface: 0 chooses by the screen, 1 or 2 pixels
    /// per unit, or 125, 150 or 175 percent, as the user wants.
    pub scale: u32,
    /// The widgets on the desktop.
    pub widgets: bool,
    /// Which widgets, how big and where (see `justshell::widgets::Layout`);
    /// None: the first ones (the greeting, the month, the system).
    pub desk: Option<String>,
    /// The apps kept in the dock, in order (None: the usual ones): app ids,
    /// "launcher", or "spawn:" and a program's file.
    pub dock: Option<alloc::vec::Vec<String>>,
    /// The most frames a second ("Fluidità"; 0: automatic).
    pub fluidity: u32,
    /// The computer's name, as the user wrote it (empty: the default);
    /// [`crate::host`] makes the host name from it.
    pub device_name: String,
    /// Several monitors: their outputs from left to right (None: in the
    /// controller's order).
    pub monitors: Option<alloc::vec::Vec<u32>>,
    /// The output of the primary monitor, with the clock and the dock
    /// (None: the first output's).
    pub primary: Option<u32>,
    /// Every monitor shows the same picture ("Duplica").
    pub mirror: bool,
    /// The resolution chosen for each monitor side by side: (output,
    /// width, height). One not named shows its own (the primary
    /// [`Settings::resolution`]).
    pub sizes: alloc::vec::Vec<(u32, u32, u32)>,
    /// The time zone, an IANA name of [`crate::tz::ZONES`].
    pub timezone: String,
    /// Take the time from the network (SNTP) when there is one.
    pub auto_time: bool,
    /// The CMOS clock keeps UTC (off: local time, as Windows keeps it).
    pub rtc_utc: bool,
    /// The address by hand, "192.168.1.50/24" (empty: from DHCP), its
    /// router and DNS server.
    pub ip_manual: String,
    pub ip_gateway: String,
    pub ip_dns: String,
    /// The light theme, in windows, the dock and the bar.
    pub light: bool,
    /// The accent (`0xRRGGBB`; 0: just UI's white, black in the light
    /// theme): primary buttons, switches that are on, the row selected.
    pub accent: u32,
    /// The theme follows the time of day: light from 7 to 19.
    pub auto_theme: bool,
    /// High contrast: opaque window backgrounds, stronger text and lines.
    pub contrast: bool,
    /// The first start's notification about "Da Windows a justOS" was shown.
    pub welcomed: bool,
    /// The app chosen for a kind of file ([`super::apps::defaults`]): the
    /// kind's key and the app.
    pub open_with: Vec<(String, String)>,
    /// The dynamic bar steps aside while a window covers its place
    /// (`bar=autohide`); otherwise it stays.
    pub bar_autohide: bool,
    /// The profiles chosen in the setup (Base first).
    pub profiles: Vec<String>,
    /// What the profiles turn on: `justsetup`'s feature keys, comma
    /// separated.
    pub features: String,
    /// The language of the interface (and of the programs that follow it).
    pub language: justlang::Lang,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            name: String::new(),
            layout: Layout::It,
            wallpaper: String::from(super::res::WALLPAPERS[0].0),
            setup_done: false,
            resolution: None,
            volume: 70,
            startup_sound: true,
            password: String::new(),
            pin: 0,
            lock_after: 5,
            scale: 0,
            widgets: true,
            desk: None,
            dock: None,
            fluidity: 0,
            device_name: String::new(),
            monitors: None,
            primary: None,
            mirror: false,
            sizes: alloc::vec::Vec::new(),
            timezone: String::from(crate::tz::DEFAULT),
            auto_time: true,
            rtc_utc: false,
            ip_manual: String::new(),
            ip_gateway: String::new(),
            ip_dns: String::new(),
            light: false,
            accent: 0,
            auto_theme: false,
            contrast: false,
            welcomed: false,
            open_with: Vec::new(),
            bar_autohide: false,
            profiles: Vec::new(),
            features: String::new(),
            language: justlang::Lang::En,
        }
    }
}

static CURRENT: Mutex<Option<Settings>> = Mutex::new(None);
static UPDATE_LOCK: Mutex<()> = Mutex::new(());

// What the desktop reads on every frame, without a copy of the settings: a
// count of the changes (it looks again at the rest when it moves).
static CHANGES: AtomicU32 = AtomicU32::new(0);

/// How many times the settings changed since the start.
pub fn changes() -> u32 {
    CHANGES.load(Ordering::Relaxed)
}

/// Whether the theme is light now: the one chosen, or by the hour when
/// it is automatic (light from 7 to 19).
fn light_now(s: &Settings) -> bool {
    if !s.auto_theme {
        return s.light;
    }
    let hour = crate::time::from_epoch(crate::time::now()).hour;
    (7..19).contains(&hour)
}

/// Every minute, from the desktop: an automatic theme turns with the
/// hour. True when it turned.
pub fn turn_theme() -> bool {
    let Some(light) = CURRENT.lock().as_ref().filter(|s| s.auto_theme).map(light_now) else { return false };
    if light == justkit::color::light_chosen() {
        return false;
    }
    justkit::color::set_light(light);
    super::apps::wine_theme(true);
    CHANGES.fetch_add(1, Ordering::Relaxed);
    true
}

/// What takes effect at once outside the settings.
fn apply(s: &Settings) {
    justlang::set(s.language);
    justkit::color::set_light(light_now(s));
    justkit::color::set_accent(s.accent);
    super::apps::wine_theme(true);
    super::ui::set_contrast(s.contrast);
    super::pace::set_choice(s.fluidity);
    crate::host::set(&s.device_name);
    crate::time::set_zone(&s.timezone, s.rtc_utc);
    crate::net::sntp::set_auto(s.auto_time);
    crate::net::set_manual(manual_config(s));
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

/// The address by hand of the settings, when it is complete and right.
pub fn manual_config(s: &Settings) -> Option<crate::net::Config> {
    use crate::net::Ip;
    if s.ip_manual.is_empty() {
        return None;
    }
    let (ip, mask) = crate::net::parse_cidr(&s.ip_manual)?;
    let gateway = Ip::parse(s.ip_gateway.trim())?;
    // The router must be on the same network.
    if gateway.0.iter().zip(mask.0).map(|(g, m)| g & m).ne(ip.0.iter().zip(mask.0).map(|(a, m)| a & m)) || gateway == ip {
        return None;
    }
    let dns = if s.ip_dns.trim().is_empty() { gateway } else { Ip::parse(s.ip_dns.trim())? };
    Some(crate::net::Config { ip, mask, gateway, dns, dns2: Ip::ANY, lease_s: 0 })
}

fn load() -> Settings {
    let mut s = Settings::default();
    let bytes = fs::abs(FILE)
        .and_then(|p| fs::read_file(&p))
        .or_else(|_| fs::abs(FILE_TMP).and_then(|p| fs::read_file(&p)));
    let Ok(bytes) = bytes else { return s };
    let mut language = None;
    for line in String::from_utf8_lossy(&bytes).lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "name" => s.name = String::from(v),
            "layout" => s.layout = Layout::from_name(v).unwrap_or(Layout::It),
            "wallpaper" => s.wallpaper = String::from(v),
            "setup" => s.setup_done = v == "done",
            "resolution" => {
                s.resolution = v.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            }
            "volume" => s.volume = v.parse::<u32>().unwrap_or(70).min(100),
            "startup-sound" => s.startup_sound = v != "off",
            "password" => s.password = String::from(v),
            "pin" => s.pin = v.parse::<u32>().unwrap_or(0).min(8),
            "lock-after" => s.lock_after = v.parse().unwrap_or(5),
            "scale" => s.scale = v.parse::<u32>().ok().filter(|v| matches!(v, 0 | 1 | 2 | 125 | 150 | 175)).unwrap_or(0),
            "widgets" => s.widgets = v == "on",
            "desk" => s.desk = Some(String::from(v)),
            "dock" => s.dock = Some(v.split(';').filter(|e| !e.is_empty()).map(String::from).collect()),
            "fluidity" => s.fluidity = v.parse().unwrap_or(0),
            "device-name" => s.device_name = String::from(v),
            "monitors" => s.monitors = Some(v.split(',').filter_map(|o| o.trim().parse().ok()).collect()),
            "primary" => s.primary = v.parse().ok(),
            "mirror" => s.mirror = v == "on",
            "monitor-sizes" => {
                s.sizes = v
                    .split(',')
                    .filter_map(|e| {
                        let (o, m) = e.split_once(':')?;
                        let (w, h) = m.split_once('x')?;
                        Some((o.trim().parse().ok()?, w.parse().ok()?, h.parse().ok()?))
                    })
                    .collect()
            }
            "timezone" if crate::tz::rule_of(v).is_some() => s.timezone = String::from(v),
            "auto-time" => s.auto_time = v != "off",
            "rtc" => s.rtc_utc = v == "utc",
            "ip" => s.ip_manual = String::from(v),
            "ip-gateway" => s.ip_gateway = String::from(v),
            "ip-dns" => s.ip_dns = String::from(v),
            "contrast" => s.contrast = v == "on",
            "welcomed" => s.welcomed = v == "yes",
            "bar" => s.bar_autohide = v == "autohide",
            "profiles" => s.profiles = v.split(',').map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect(),
            "features" => s.features = String::from(v),
            "language" => language = justlang::Lang::from_code(v),
            k if k.starts_with("open-") => s.open_with.push((String::from(&k[5..]), String::from(v.trim()))),
            "accent" => s.accent = u32::from_str_radix(v.trim_start_matches('#'), 16).unwrap_or(0) & 0x00FF_FFFF,
            "theme" => {
                s.light = v == "light";
                s.auto_theme = v == "auto";
            }
            _ => {}
        }
    }
    // A computer set up before there was a choice speaks Italian, as it did.
    s.language = language.unwrap_or(if s.setup_done { justlang::Lang::It } else { justlang::Lang::En });
    s
}

/// Strips line breaks from a setting value so it cannot inject another key.
fn clean(s: &str) -> String {
    s.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

/// The current settings (read from disk the first time).
pub fn get() -> Settings {
    let mut cur = CURRENT.lock();
    if cur.is_none() {
        let s = load();
        if s.setup_done {
            input::set_layout(s.layout);
        }
        crate::dev::audio::set_volume(s.volume);
        apply(&s);
        *cur = Some(s);
    }
    cur.clone().unwrap()
}

/// Changes the settings, applies them and writes them to disk.
pub fn update(f: impl FnOnce(&mut Settings)) {
    let _guard = UPDATE_LOCK.lock();
    let mut s = get();
    f(&mut s);
    input::set_layout(s.layout);
    crate::dev::audio::set_volume(s.volume);
    let mut text = format!(
        "name={}\nlanguage={}\nlayout={}\nwallpaper={}\nsetup={}\nvolume={}\nstartup-sound={}\nlock-after={}\n",
        clean(&s.name),
        s.language.code(),
        s.layout.name(),
        clean(&s.wallpaper),
        if s.setup_done { "done" } else { "no" },
        s.volume,
        if s.startup_sound { "on" } else { "off" },
        s.lock_after
    );
    if !s.password.is_empty() {
        text.push_str(&format!("password={}\n", clean(&s.password)));
    }
    if s.pin != 0 {
        text.push_str(&format!("pin={}\n", s.pin));
    }
    if let Some((w, h)) = s.resolution {
        text.push_str(&format!("resolution={w}x{h}\n"));
    }
    if s.scale != 0 {
        text.push_str(&format!("scale={}\n", s.scale));
    }
    text.push_str(if s.widgets { "widgets=on\n" } else { "widgets=off\n" });
    if let Some(desk) = &s.desk {
        text.push_str(&format!("desk={}\n", clean(desk)));
    }
    if let Some(dock) = &s.dock {
        text.push_str(&format!("dock={}\n", clean(&dock.join(";"))));
    }
    if s.fluidity != 0 {
        text.push_str(&format!("fluidity={}\n", s.fluidity));
    }
    if !s.device_name.is_empty() {
        text.push_str(&format!("device-name={}\n", clean(&s.device_name)));
    }
    if let Some(order) = &s.monitors {
        let list: alloc::vec::Vec<String> = order.iter().map(|o| format!("{o}")).collect();
        text.push_str(&format!("monitors={}\n", list.join(",")));
    }
    if let Some(p) = s.primary {
        text.push_str(&format!("primary={p}\n"));
    }
    if !s.sizes.is_empty() {
        let list: alloc::vec::Vec<String> = s.sizes.iter().map(|(o, w, h)| format!("{o}:{w}x{h}")).collect();
        text.push_str(&format!("monitor-sizes={}\n", list.join(",")));
    }
    if s.auto_theme {
        text.push_str("theme=auto\n");
    } else if s.light {
        text.push_str("theme=light\n");
    }
    if s.accent != 0 {
        text.push_str(&format!("accent=#{:06X}\n", s.accent));
    }
    if s.contrast {
        text.push_str("contrast=on\n");
    }
    if s.welcomed {
        text.push_str("welcomed=yes\n");
    }
    if s.bar_autohide {
        text.push_str("bar=autohide\n");
    }
    if !s.profiles.is_empty() {
        text.push_str(&format!("profiles={}\n", clean(&s.profiles.join(","))));
    }
    if !s.features.is_empty() {
        text.push_str(&format!("features={}\n", clean(&s.features)));
    }
    for (k, v) in &s.open_with {
        text.push_str(&format!("open-{}={}\n", clean(k), clean(v)));
    }
    if s.mirror {
        text.push_str("mirror=on\n");
    }
    text.push_str(&format!("timezone={}\n", clean(&s.timezone)));
    if !s.auto_time {
        text.push_str("auto-time=off\n");
    }
    if s.rtc_utc {
        text.push_str("rtc=utc\n");
    }
    for (k, v) in [("ip", &s.ip_manual), ("ip-gateway", &s.ip_gateway), ("ip-dns", &s.ip_dns)] {
        if !v.is_empty() {
            text.push_str(&format!("{k}={}\n", clean(v)));
        }
    }
    if let (Ok(p), Ok(tmp)) = (fs::abs(FILE), fs::abs(FILE_TMP)) {
        let saved = fs::write_file(&tmp, text.as_bytes()).and_then(|()| match fs::rename(&tmp, &p) {
            Ok(()) => Ok(()),
            Err(fs::Error::Exists) => {
                let _ = fs::remove(&p);
                fs::rename(&tmp, &p)
            }
            Err(e) => Err(e),
        });
        if let Err(e) = saved {
            let _ = fs::remove(&tmp);
            if let Err(e2) = fs::write_file(&p, text.as_bytes()) {
                crate::warn!("gui", "cannot save the settings: {e} ({e2})");
            }
        }
    }
    // Kept before the count of changes moves: whoever sees it sees these.
    *CURRENT.lock() = Some(s.clone());
    apply(&s);
}

/// Rounds of SHA-256 over the password: slow enough to make guessing
/// costly, quick enough to unlock without a wait.
const ROUNDS: u32 = 20_000;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn stretch(salt: &str, password: &str) -> String {
    let mut h = justtls::sha2::Sha256::new();
    h.update(salt.as_bytes());
    h.update(password.as_bytes());
    let mut d = h.finish();
    for _ in 0..ROUNDS {
        let mut h = justtls::sha2::Sha256::new();
        h.update(&d);
        h.update(password.as_bytes());
        d = h.finish();
    }
    hex(&d)
}

/// What the settings keep of `password`: "salt:hash" in hex (empty for
/// none).
pub fn password_hash(password: &str) -> String {
    if password.is_empty() {
        return String::new();
    }
    let mut salt = [0u8; 16];
    crate::rand::fill(&mut salt);
    let salt = hex(&salt);
    let hash = stretch(&salt, password);
    format!("{salt}:{hash}")
}

/// Sets the password that unlocks the computer (empty removes it). Four
/// to eight digits make a PIN: the lock screen then shows a keypad.
pub fn set_password(password: &str) {
    let stored = password_hash(password);
    let pin = pin_len(password);
    update(|s| {
        s.password = stored;
        s.pin = pin;
    });
}

/// The digits of a password that is a PIN (four to eight digits), else 0.
pub fn pin_len(password: &str) -> u32 {
    let n = password.len();
    if (4..=8).contains(&n) && password.bytes().all(|b| b.is_ascii_digit()) {
        n as u32
    } else {
        0
    }
}

/// A password is set.
pub fn has_password() -> bool {
    !get().password.is_empty()
}

/// Whether `password` is the one set (true when none is).
pub fn check_password(password: &str) -> bool {
    let s = get();
    let Some((salt, hash)) = s.password.split_once(':') else { return s.password.is_empty() };
    // Compare every byte, however early they differ.
    let given = stretch(salt, password);
    given.len() == hash.len() && given.bytes().zip(hash.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}
