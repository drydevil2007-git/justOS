//! `fastfetch` (also `neofetch`): the justOS logo and, beside it, what this
//! computer is, the way the program of the same name shows a Linux system.
//! All of it comes from the kernel, nothing is fetched or installed.

use crate::util::Size;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const RESET: &str = "\x1b[0m";
const LOGO_INK: &str = "\x1b[1;31m";
const KEY_INK: &str = "\x1b[1;31m";

/// The launcher's mark: three squares and a round one, two by two.
const LOGO: [&str; 10] = [
    " ████████  ████████ ",
    " ████████  ████████ ",
    " ████████  ████████ ",
    " ████████  ████████ ",
    "                    ",
    " ████████   ▄████▄  ",
    " ████████  ████████ ",
    " ████████  ████████ ",
    " ████████   ▀████▀  ",
    "                    ",
];

/// How long, as fastfetch says it: "2 hours, 5 mins".
fn uptime() -> String {
    let s = crate::time::uptime_ms() / 1000;
    let (d, h, m) = (s / 86_400, s / 3600 % 24, s / 60 % 60);
    let mut parts = Vec::new();
    let plural = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    if d > 0 {
        parts.push(plural(d, "day", "days"));
    }
    if h > 0 {
        parts.push(plural(h, "hour", "hours"));
    }
    if m > 0 || parts.is_empty() {
        parts.push(plural(m, "min", "mins"));
    }
    parts.join(", ")
}

fn percent(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        0
    } else {
        part * 100 / whole
    }
}

/// The lines beside the logo.
fn info() -> Vec<String> {
    let s = crate::gui::settings::get();
    let user = if s.name.trim().is_empty() { String::from("user") } else { s.name.trim().to_ascii_lowercase().replace(' ', "") };
    let host = crate::host::hostname();
    let title = format!("{KEY_INK}{user}{RESET}@{KEY_INK}{host}{RESET}");
    let mut lines = alloc::vec![title, format!("{}", "-".repeat(user.chars().count() + 1 + host.chars().count()))];
    let mut kv = |k: &str, v: String| lines.push(format!("{KEY_INK}{k}{RESET}: {v}"));

    kv("OS", format!("justOS {} x86_64", crate::VERSION));
    kv("Host", crate::host::name());
    kv("Kernel", format!("just-kernel {}", crate::VERSION));
    kv("Uptime", uptime());
    let debs = crate::apt::installed().len();
    let apps = crate::store::installed_all().len();
    kv("Packages", format!("{debs} (dpkg), {apps} (store)"));
    kv("Shell", String::from("justsh"));
    if let Some((w, h)) = crate::console::pixel_size() {
        kv("Display", format!("{w}x{h}"));
    }
    kv("DE", String::from("just UI"));
    kv("Theme", String::from(if s.light { "just UI Light" } else { "just UI Dark" }));
    kv("Locale", format!("{} ({})", s.language.name(), s.language.locale()));
    let mut brand = [0u8; 48];
    kv("CPU", format!("{} ({})", crate::arch::cpu::brand(&mut brand).trim(), crate::arch::smp::count()));
    let (free, usable) = crate::mem::frame::stats();
    let used = usable.saturating_sub(free + crate::dev::block::cached());
    kv("Memory", format!("{} / {} ({}%)", Size(used), Size(usable), percent(used, usable)));
    if let Some(sys) = crate::fs::volume("sys") {
        let (total, free) = sys.space();
        if total > 0 {
            let used = total.saturating_sub(free);
            kv("Disk (/)", format!("{} / {} ({}%)", Size(used), Size(total), percent(used, total)));
        }
    }
    if let Some((pct, plugged)) = crate::acpi::power::battery() {
        kv("Battery", format!("{pct}%{}", if plugged { " [AC]" } else { "" }));
    }
    lines.push(String::new());
    // The 16 colours, as two rows of blocks.
    let row = |from: u8| (from..from + 8).map(|c| format!("\x1b[{c}m   ")).collect::<String>() + RESET;
    lines.push(row(40));
    lines.push(row(100));
    lines
}

/// Prints the logo and the information side by side.
pub fn print() {
    let info = info();
    let n = LOGO.len().max(info.len());
    for i in 0..n {
        let logo = LOGO.get(i).copied().unwrap_or("                    ");
        let text = info.get(i).map(String::as_str).unwrap_or("");
        crate::println!("{LOGO_INK}{logo}{RESET}  {text}");
    }
}
