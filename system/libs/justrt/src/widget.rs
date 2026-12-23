//! The app's widget on the desktop: what it shows, written to
//! `widget.json` in the app's folder ([`crate::app::data_dir`]). The desktop
//! finds it (it shows in "Modifica i widget", the gallery), draws it in the
//! system's look, and redraws it a moment after the app publishes it again.
//! A click on it opens the app.
//!
//! ```ignore
//! use justrt::widget::Widget;
//!
//! Widget::new("Meteo")
//!     .icon("cloud-sun")          // a Lucide icon name
//!     .accent(0xFF9F0A)           // the app's colour, 0xRRGGBB
//!     .value("21°")               // big
//!     .caption("Roma, sereno")
//!     .progress(0.4)              // a bar, 0.0 to 1.0
//!     .line("Domani", "18°")      // up to 6 rows: text and detail
//!     .line("Dopodomani", "16°")
//!     .publish()?;
//! ```
//!
//! Small widgets show the value and the caption; medium ones the lines on
//! the right; large ones the lines underneath. The format is in
//! `docs/widget.md`. [`remove`] takes it away.

use crate::Result;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The file's name in the app's folder.
pub const FILE: &str = "widget.json";

#[derive(Clone, Debug, Default)]
pub struct Widget {
    title: String,
    icon: String,
    accent: Option<u32>,
    value: String,
    caption: String,
    progress: Option<f32>,
    lines: Vec<(String, String)>,
}

/// `s` as a JSON string.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Widget {
    /// A widget titled `title` (empty: the app's name).
    pub fn new(title: &str) -> Widget {
        Widget { title: title.into(), ..Widget::default() }
    }

    pub fn icon(mut self, name: &str) -> Widget {
        self.icon = name.into();
        self
    }

    pub fn accent(mut self, rgb: u32) -> Widget {
        self.accent = Some(rgb & 0xFF_FFFF);
        self
    }

    pub fn value(mut self, v: &str) -> Widget {
        self.value = v.into();
        self
    }

    pub fn caption(mut self, c: &str) -> Widget {
        self.caption = c.into();
        self
    }

    pub fn progress(mut self, p: f32) -> Widget {
        self.progress = Some(p.clamp(0.0, 1.0));
        self
    }

    pub fn line(mut self, text: &str, detail: &str) -> Widget {
        self.lines.push((text.into(), detail.into()));
        self
    }

    /// The file's text.
    pub fn to_json(&self) -> String {
        let mut f = Vec::new();
        f.push(format!("\"title\":{}", quoted(&self.title)));
        if !self.icon.is_empty() {
            f.push(format!("\"icon\":{}", quoted(&self.icon)));
        }
        if let Some(a) = self.accent {
            f.push(format!("\"accent\":\"#{a:06X}\""));
        }
        f.push(format!("\"value\":{}", quoted(&self.value)));
        f.push(format!("\"caption\":{}", quoted(&self.caption)));
        if let Some(p) = self.progress {
            // Three decimals, without float formatting of its own.
            let m = (p * 1000.0) as u32;
            f.push(format!("\"progress\":{}.{:03}", m / 1000, m % 1000));
        }
        let lines: Vec<String> =
            self.lines.iter().map(|(t, d)| format!("{{\"text\":{},\"detail\":{}}}", quoted(t), quoted(d))).collect();
        f.push(format!("\"lines\":[{}]", lines.join(",")));
        format!("{{{}}}\n", f.join(","))
    }

    /// Writes it: the desktop shows the new one within two seconds.
    pub fn publish(&self) -> Result<()> {
        crate::fs::write(&crate::app::data_file(FILE), self.to_json().as_bytes())
    }
}

/// Takes the app's widget away (from the gallery; one already on the
/// desktop says the app no longer shows it).
pub fn remove() -> Result<()> {
    crate::fs::remove(&crate::app::data_file(FILE))
}
