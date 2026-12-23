//! Apps' own widgets. An app (installed, in its sandbox) describes its
//! widget in `widget.json` in its folder, `sys:/home/.apps/<app_id>`, and
//! writes it again whenever what it shows changes; the desktop draws it as
//! it draws its own widgets, in the gallery as soon as the file is there,
//! and a click on it opens the app. No code of the app runs in the desktop:
//! the file only says what to show (see `docs/widget.md`):
//!
//! ```json
//! { "title": "Meteo", "icon": "cloud-sun", "accent": "#FF9F0A",
//!   "value": "21°", "caption": "Roma, sereno", "progress": 0.4,
//!   "lines": [ { "text": "Domani", "detail": "18°" } ] }
//! ```
//!
//! justrt has `justrt::widget` to write it.

use crate::fs;
use crate::sync::Mutex;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use justjson::Value;

/// Where apps keep their files, one folder each.
const APPS_HOME: &str = "sys:/home/.apps";
const FILE: &str = "widget.json";
/// More than this is not a widget.
const MAX_BYTES: u64 = 16 * 1024;
const MAX_TEXT: usize = 80;
pub const MAX_LINES: usize = 6;

#[derive(Clone, PartialEq, Debug)]
pub struct AppWidget {
    pub app_id: String,
    pub title: String,
    pub icon: String,
    pub accent: u32,
    pub value: String,
    pub caption: String,
    /// 0.0 to 1.0, a bar under the value.
    pub progress: Option<f32>,
    /// (text, detail on the right).
    pub lines: Vec<(String, String)>,
}

/// The widgets found, with the time their file changed.
static FOUND: Mutex<Vec<(u64, AppWidget)>> = Mutex::new(Vec::new());

fn short(s: &str) -> String {
    let s = s.trim();
    match s.char_indices().nth(MAX_TEXT) {
        Some((i, _)) => String::from(&s[..i]),
        None => s.to_string(),
    }
}

/// "#RRGGBB" (or "RRGGBB") as an opaque colour.
fn colour(s: &str) -> Option<u32> {
    let h = s.trim().trim_start_matches('#');
    (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten().map(|c| 0xFF00_0000 | c)
}

/// The installed app that has this id: its name and the program to start.
pub fn app_of(app_id: &str) -> Option<crate::store::PackageInfo> {
    crate::store::installed_all().into_iter().find(|p| p.app_id == app_id)
}

pub fn parse(app_id: &str, text: &str) -> Option<AppWidget> {
    let v = justjson::parse(text)?;
    if !matches!(v, Value::Obj(_)) {
        return None;
    }
    let name = || app_of(app_id).map(|p| p.name).unwrap_or_else(|| app_id.rsplit('.').next().unwrap_or(app_id).to_string());
    let title = match v.get("title").as_str() {
        Some(t) if !t.trim().is_empty() => short(t),
        _ => short(&name()),
    };
    let icon = v.get("icon").as_str().filter(|i| justkit::symbols::icon(i).is_some()).unwrap_or("app-window").to_string();
    let lines = v
        .get("lines")
        .as_array()
        .iter()
        .take(MAX_LINES)
        .map(|l| match l.as_str() {
            Some(t) => (short(t), String::new()),
            None => (short(l.get("text").str()), short(l.get("detail").str())),
        })
        .filter(|(t, d)| !t.is_empty() || !d.is_empty())
        .collect();
    Some(AppWidget {
        app_id: app_id.to_string(),
        title,
        icon,
        accent: v.get("accent").as_str().and_then(colour).unwrap_or(0xFF0A_84FF),
        value: short(v.get("value").str()),
        caption: short(v.get("caption").str()),
        progress: v.get("progress").as_f64().map(|p| p.clamp(0.0, 1.0) as f32),
        lines,
    })
}

/// Looks at the apps' folders again; true if a widget came, went or
/// changed.
pub fn refresh() -> bool {
    let mut now: Vec<(u64, AppWidget)> = Vec::new();
    let old = FOUND.lock().clone();
    if let Ok(dir) = fs::abs(APPS_HOME) {
        for (e, st) in fs::list_dir(&dir).unwrap_or_default() {
            if st.kind != justfs::Kind::Dir || justshell::widgets::Kind::app(&e.name).is_none() {
                continue;
            }
            let Ok(path) = fs::abs(&alloc::format!("{APPS_HOME}/{}/{FILE}", e.name)) else { continue };
            let Ok(st) = fs::stat(&path) else { continue };
            if st.size > MAX_BYTES {
                continue;
            }
            // Unchanged since the last look: kept as it was.
            if let Some(w) = old.iter().find(|(m, w)| *m == st.modified && w.app_id == e.name) {
                now.push(w.clone());
                continue;
            }
            let Ok(bytes) = fs::read_file(&path) else { continue };
            if let Some(w) = parse(&e.name, &String::from_utf8_lossy(&bytes)) {
                now.push((st.modified, w));
            }
        }
    }
    now.sort_by(|a, b| a.1.title.cmp(&b.1.title));
    let changed = now.iter().map(|(_, w)| w).ne(old.iter().map(|(_, w)| w));
    *FOUND.lock() = now;
    changed
}

/// Every app widget there is.
pub fn all() -> Vec<AppWidget> {
    FOUND.lock().iter().map(|(_, w)| w.clone()).collect()
}

pub fn get(app_id: &str) -> Option<AppWidget> {
    FOUND.lock().iter().find(|(_, w)| w.app_id == app_id).map(|(_, w)| w.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_widget_from_its_file() {
        let w = parse(
            "dev.justos.meteo",
            r##"{"title":"Meteo","icon":"cloud-sun","accent":"#FF9F0A","value":"21°","caption":"Roma","progress":1.5,
                "lines":[{"text":"Domani","detail":"18°"},"Vento debole",{"text":""}]}"##,
        )
        .unwrap();
        assert_eq!(w.title, "Meteo");
        assert_eq!(w.accent, 0xFFFF_9F0A);
        assert_eq!(w.progress, Some(1.0));
        assert_eq!(w.lines.len(), 2);
        assert_eq!(w.lines[1].0, "Vento debole");
    }
}
