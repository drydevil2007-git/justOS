//! The languages of justOS.
//!
//! The interface is written in Italian. Its texts are translated where they
//! are drawn and measured (`justgfx`'s font atlas calls [`tr`]), from a
//! catalog per language: `en.txt` and `de.txt` next to this file. So every
//! text of the system, in the kernel and in the libraries, follows the
//! language chosen in Settings without a call at each place.
//!
//! A catalog is a list of pairs: the Italian text on one line, its
//! translation on the next, a blank line between pairs. Lines starting
//! with `#` are comments. A line break inside a text is written `\n`, a
//! tab `\t`.
//! `{}` in a text stands for a part that changes ("{} pacchetti" →
//! "{} packages"): the translation takes the parts in the same order, or
//! by number (`{2} … {1}`) when the language puts them otherwise.
//! `tools/lang/check.py` lists the texts of the sources that a catalog
//! lacks.
//!
//! What the owner writes (documents, the terminal) is drawn untranslated:
//! see [`raw`].

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};

/// A language of the interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    It,
    En,
    De,
}

impl Lang {
    pub const ALL: [Lang; 3] = [Lang::En, Lang::It, Lang::De];

    /// Its code in the settings and in Linux's locale names ("en").
    pub fn code(self) -> &'static str {
        match self {
            Lang::It => "it",
            Lang::En => "en",
            Lang::De => "de",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.code() == code)
    }

    /// Its name in itself ("English", "Italiano", "Deutsch").
    pub fn name(self) -> &'static str {
        match self {
            Lang::It => "Italiano",
            Lang::En => "English",
            Lang::De => "Deutsch",
        }
    }

    /// The locale Linux programs get (`LANG`).
    pub fn locale(self) -> &'static str {
        match self {
            Lang::It => "it_IT.UTF-8",
            Lang::En => "en_US.UTF-8",
            Lang::De => "de_DE.UTF-8",
        }
    }

    fn catalog_text(self) -> &'static str {
        match self {
            Lang::It => "",
            Lang::En => include_str!("en.txt"),
            Lang::De => include_str!("de.txt"),
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::It as u8);
static RAW: AtomicBool = AtomicBool::new(false);
static CATALOGS: [AtomicPtr<Catalog>; 3] = [AtomicPtr::new(core::ptr::null_mut()), AtomicPtr::new(core::ptr::null_mut()), AtomicPtr::new(core::ptr::null_mut())];

/// The language of the interface now.
pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::De,
        _ => Lang::It,
    }
}

/// Chooses the language of the interface.
pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// Runs `f` with texts drawn as they are (what the owner wrote: a document,
/// the terminal, a file's name), then translates again.
pub fn raw<T>(f: impl FnOnce() -> T) -> T {
    let before = RAW.swap(true, Ordering::Relaxed);
    let out = f();
    RAW.store(before, Ordering::Relaxed);
    out
}

/// While it lives, texts are drawn as they are ([`raw`] for a stretch of
/// code with early returns).
pub struct Raw(bool);

impl Raw {
    pub fn begin() -> Raw {
        Raw(RAW.swap(true, Ordering::Relaxed))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        RAW.store(self.0, Ordering::Relaxed);
    }
}

/// One text with parts that change: the pieces between the `{}`s, and the
/// translation's pieces with the number of the part after each.
struct Pattern {
    pieces: Vec<&'static str>,
    out: Vec<(&'static str, usize)>,
    tail: &'static str,
}

struct Catalog {
    exact: BTreeMap<&'static str, String>,
    /// By their first piece, longest first.
    patterns: Vec<Pattern>,
}

/// Undoes the catalog's `\n` and `\t`.
fn unescape(s: &'static str) -> Cow<'static, str> {
    if s.contains("\\n") || s.contains("\\t") {
        Cow::Owned(s.replace("\\n", "\n").replace("\\t", "\t"))
    } else {
        Cow::Borrowed(s)
    }
}

fn leak(s: Cow<'static, str>) -> &'static str {
    match s {
        Cow::Borrowed(b) => b,
        Cow::Owned(o) => Box::leak(o.into_boxed_str()),
    }
}

/// The translation's pieces: text, then the number of the part (`{}` the
/// next one, `{2}` the second).
fn parse_out(t: &'static str) -> (Vec<(&'static str, usize)>, &'static str) {
    let mut out = Vec::new();
    let mut rest = t;
    let mut next = 0;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|c| open + c) else { break };
        let inner = &rest[open + 1..close];
        let n = if inner.is_empty() {
            next += 1;
            next
        } else if let Ok(n) = inner.parse::<usize>() {
            n
        } else {
            break;
        };
        out.push((&rest[..open], n));
        rest = &rest[close + 1..];
    }
    (out, rest)
}

fn parse(text: &'static str) -> Catalog {
    let mut exact = BTreeMap::new();
    let mut patterns = Vec::new();
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.starts_with('#'));
    loop {
        let Some(key) = lines.by_ref().find(|l| !l.is_empty()) else { break };
        let Some(value) = lines.next().filter(|l| !l.is_empty()) else { continue };
        let key = leak(unescape(key));
        let value = leak(unescape(value));
        if key.contains("{}") {
            let mut pieces: Vec<&'static str> = key.split("{}").collect();
            let tail = pieces.pop().unwrap_or("");
            let (out, out_tail) = parse_out(value);
            // A text that is only parts would match anything.
            // ("{}: {}"): it needs some words of its own.
            let letters = pieces.iter().chain(core::iter::once(&tail)).flat_map(|p| p.chars()).filter(|c| c.is_alphabetic()).count();
            if letters < 3 {
                continue;
            }
            pieces.push(tail);
            patterns.push(Pattern { pieces, out, tail: out_tail });
        } else {
            exact.insert(key, String::from(value));
        }
    }
    // The most specific first: the longer the fixed text, the earlier.
    patterns.sort_by_key(|p| core::cmp::Reverse(p.pieces.iter().map(|s| s.len()).sum::<usize>()));
    Catalog { exact, patterns }
}

fn catalog(lang: Lang) -> &'static Catalog {
    let slot = &CATALOGS[lang.index()];
    let p = slot.load(Ordering::Acquire);
    if !p.is_null() {
        // SAFETY: set once below from a leaked Box, never freed.
        return unsafe { &*p };
    }
    let new = Box::into_raw(Box::new(parse(lang.catalog_text())));
    match slot.compare_exchange(core::ptr::null_mut(), new, Ordering::AcqRel, Ordering::Acquire) {
        // SAFETY: just leaked.
        Ok(_) => unsafe { &*new },
        Err(other) => {
            // SAFETY: `new` was never shared; `other` is the one kept.
            drop(unsafe { Box::from_raw(new) });
            unsafe { &*other }
        }
    }
}

impl Pattern {
    /// The parts of `s` if it is this text.
    fn matches<'a>(&self, s: &'a str) -> Option<Vec<&'a str>> {
        let first = self.pieces[0];
        let last = self.pieces[self.pieces.len() - 1];
        let mut rest = s.strip_prefix(first)?;
        rest = rest.strip_suffix(last)?;
        let mut parts = Vec::new();
        let middle = &self.pieces[1..self.pieces.len() - 1];
        for piece in middle {
            let at = if piece.is_empty() { return None } else { rest.find(piece)? };
            if at == 0 {
                return None;
            }
            parts.push(&rest[..at]);
            rest = &rest[at + piece.len()..];
        }
        if rest.is_empty() {
            return None;
        }
        parts.push(rest);
        Some(parts)
    }

    fn fill(&self, parts: &[&str]) -> String {
        let mut s = String::new();
        for (text, n) in &self.out {
            s.push_str(text);
            s.push_str(&translate(parts.get(n.wrapping_sub(1)).copied().unwrap_or("")));
        }
        s.push_str(self.tail);
        s
    }
}

/// `s` in the language of `lang`'s catalog, if it has it.
fn lookup(lang: Lang, s: &str) -> Option<String> {
    let c = catalog(lang);
    if let Some(t) = c.exact.get(s) {
        return Some(t.clone());
    }
    c.patterns.iter().find_map(|p| p.matches(s).map(|parts| p.fill(&parts))).or_else(|| dates(lang, s))
}

const IT_DAYS: [&str; 7] = ["lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato", "domenica"];
const IT_MONTHS: [&str; 12] =
    ["gennaio", "febbraio", "marzo", "aprile", "maggio", "giugno", "luglio", "agosto", "settembre", "ottobre", "novembre", "dicembre"];
const EN_DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const EN_MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DE_DAYS: [&str; 7] = ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"];
const DE_MONTHS: [&str; 12] =
    ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"];

/// The name of a day of the week (0 Monday) in the language of the
/// interface, lower case in Italian as the sources write it.
pub fn weekday(i: usize) -> &'static str {
    match current() {
        Lang::It => IT_DAYS[i % 7],
        Lang::En => EN_DAYS[i % 7],
        Lang::De => DE_DAYS[i % 7],
    }
}

/// The initial of a day of the week (0 Monday), capital: "L" in
/// Italian, "M" in English, for the heads of a month's columns.
pub fn weekday_letter(i: usize) -> &'static str {
    let d = weekday(i);
    let end = d.char_indices().nth(1).map_or(d.len(), |(e, _)| e);
    match current() {
        Lang::It => ["L", "M", "M", "G", "V", "S", "D"][i % 7],
        _ => &d[..end],
    }
}

/// The word between a date and a time in file names ("alle", "at", "um").
pub fn at() -> &'static str {
    match current() {
        Lang::It => "alle",
        Lang::En => "at",
        Lang::De => "um",
    }
}

/// The name of a month (0 January) in the language of the interface.
pub fn month(i: usize) -> &'static str {
    match current() {
        Lang::It => IT_MONTHS[i % 12],
        Lang::En => EN_MONTHS[i % 12],
        Lang::De => DE_MONTHS[i % 12],
    }
}

/// Apps whose Italian name is also a word the catalog translates otherwise:
/// "File" is the app (Files, Dateien) and the File menu (File, Datei).
const APP_NAMES: [(&str, &str, &str); 1] = [("File", "Files", "Dateien")];

/// The name of a built-in app in the language of the interface, for the
/// few whose name the catalog would translate as another word; any other
/// name as it is (drawing translates it).
pub fn app_name(it: &str) -> &str {
    match APP_NAMES.iter().find(|a| a.0 == it) {
        Some(a) => match current() {
            Lang::It => a.0,
            Lang::En => a.1,
            Lang::De => a.2,
        },
        None => it,
    }
}

/// The first three letters of a name ("dom", "Sun"), as the short forms.
fn short(s: &str) -> &str {
    s.char_indices().nth(3).map_or(s, |(i, _)| &s[..i])
}

/// A text with Italian names of days and months in it ("Domenica 20
/// dicembre", "Dom 20 Dic", "lun, mar, ven"), which the catalogs cannot
/// list: the names become the language's, keeping their case. A short
/// name ("mar" is both martedì and marzo) is a day before a number, a
/// month after one, and a day in a list of short names only.
fn dates(lang: Lang, s: &str) -> Option<String> {
    let (days, months) = match lang {
        Lang::It => return None,
        Lang::En => (&EN_DAYS, &EN_MONTHS),
        Lang::De => (&DE_DAYS, &DE_MONTHS),
    };
    // The words and what is between them.
    let mut tokens: Vec<(&str, bool)> = Vec::new();
    let mut start = 0;
    let mut word = None;
    for (i, c) in s.char_indices() {
        let w = c.is_alphanumeric();
        if word != Some(w) {
            if i > start {
                tokens.push((&s[start..i], word == Some(true)));
            }
            start = i;
            word = Some(w);
        }
    }
    if start < s.len() {
        tokens.push((&s[start..], word == Some(true)));
    }
    let number = |t: Option<&(&str, bool)>| t.is_some_and(|(w, _)| w.bytes().all(|b| b.is_ascii_digit()));
    let all_short_days = tokens.iter().filter(|t| t.1).all(|(w, _)| IT_DAYS.iter().any(|d| short(d) == w.to_lowercase()));
    let mut out = String::new();
    let mut changed = false;
    let words: Vec<usize> = (0..tokens.len()).filter(|&i| tokens[i].1).collect();
    for (i, &(t, is_word)) in tokens.iter().enumerate() {
        let new = if !is_word {
            None
        } else {
            let lower = t.to_lowercase();
            let prev = words.iter().rev().find(|&&j| j < i).map(|&j| &tokens[j]);
            let next = words.iter().find(|&&j| j > i).map(|&j| &tokens[j]);
            if let Some(d) = IT_DAYS.iter().position(|d| *d == lower) {
                Some(days[d].to_string())
            } else if let Some(m) = IT_MONTHS.iter().position(|m| *m == lower) {
                Some(months[m].to_string())
            } else if let (Some(d), true) = (IT_DAYS.iter().position(|d| short(d) == lower), number(next) || all_short_days) {
                Some(short(days[d]).to_string())
            } else if let (Some(m), true) = (IT_MONTHS.iter().position(|m| short(m) == lower), number(prev)) {
                Some(short(months[m]).to_string())
            } else {
                None
            }
        };
        match new {
            Some(n) => {
                changed = true;
                // The case of the Italian: "DOM", "dom", "Dom".
                if t.chars().all(|c| !c.is_lowercase()) {
                    out.push_str(&n.to_uppercase());
                } else if t.chars().next().is_some_and(char::is_lowercase) && lang == Lang::It {
                    out.push_str(&n.to_lowercase());
                } else {
                    out.push_str(&n);
                }
            }
            None => out.push_str(t),
        }
    }
    changed.then_some(out)
}

/// A part of a text with parts, itself translated if it is a text of the
/// catalog ("3 giorni fa" inside a longer one).
fn translate(part: &str) -> String {
    lookup(current(), part).unwrap_or_else(|| String::from(part))
}

/// `s` in the language of the interface: from the catalog, or as it is
/// (Italian, or text that is not the interface's).
pub fn tr(s: &str) -> Cow<'_, str> {
    let lang = current();
    if lang == Lang::It || RAW.load(Ordering::Relaxed) || s.is_empty() || !s.bytes().any(|b| b.is_ascii_alphabetic() || b >= 0x80) {
        return Cow::Borrowed(s);
    }
    // The same texts are drawn every frame: what a text became is kept,
    // so the patterns are tried once per text.
    if let Some(Some(found)) = CACHE.with(lang, |c| c.get(s).cloned()) {
        return match found {
            Some(t) => Cow::Owned(t),
            None => Cow::Borrowed(s),
        };
    }
    let found = lookup(lang, s);
    if found.is_none() {
        MISSES.with(lang, |m| {
            if m.len() < MISSES_MAX {
                m.insert(String::from(s), None);
            }
        });
    }
    CACHE.with(lang, |c| {
        if c.len() >= CACHE_SIZE {
            c.clear();
        }
        c.insert(String::from(s), found.clone());
    });
    match found {
        Some(t) => Cow::Owned(t),
        None => Cow::Borrowed(s),
    }
}

const CACHE_SIZE: usize = 4096;

/// The texts drawn in this language that the catalog does not have, for
/// the test that looks for Italian left in the interface
/// (`tools/lang/screens.py`): at most this many.
const MISSES_MAX: usize = 4000;
static MISSES: Cache = Cache { busy: AtomicBool::new(false), map: core::cell::UnsafeCell::new(None) };

/// The texts drawn since the start (or [`clear_misses`]) that the catalog
/// of the language of the interface does not have.
pub fn misses() -> Vec<String> {
    MISSES.with(current(), |m| m.keys().cloned().collect()).unwrap_or_default()
}

/// Forgets the texts [`misses`] gives.
pub fn clear_misses() {
    MISSES.with(current(), |m| m.clear());
}

/// What texts became in a language, behind a spin lock (the font atlas is
/// used from any CPU).
struct Cache {
    busy: AtomicBool,
    map: core::cell::UnsafeCell<Option<(Lang, BTreeMap<String, Option<String>>)>>,
}

// SAFETY: `map` is only touched with `busy` held.
unsafe impl Sync for Cache {}

static CACHE: Cache = Cache { busy: AtomicBool::new(false), map: core::cell::UnsafeCell::new(None) };

impl Cache {
    /// `f` on the map of `lang`; None, untouched, if another CPU holds it
    /// (the text is then looked up again, which is only slower).
    fn with<T>(&self, lang: Lang, f: impl FnOnce(&mut BTreeMap<String, Option<String>>) -> T) -> Option<T> {
        if self.busy.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            return None;
        }
        // SAFETY: `busy` is held.
        let slot = unsafe { &mut *self.map.get() };
        if slot.as_ref().map(|(l, _)| *l) != Some(lang) {
            *slot = Some((lang, BTreeMap::new()));
        }
        let r = f(&mut slot.as_mut().unwrap().1);
        self.busy.store(false, Ordering::Release);
        Some(r)
    }
}

/// Like [`tr`], for a text the code needs as a `String` (a title kept
/// in a window's state, a notification).
pub fn tr_string(s: &str) -> String {
    tr(s).into_owned()
}

/// The texts of `lang`'s catalog (for `tools/lang/check.py`'s test and
/// for the shell's `lang` command).
pub fn entries(lang: Lang) -> usize {
    let c = catalog(lang);
    c.exact.len() + c.patterns.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_patterns() {
        let c = parse("# comment\nAnnulla\nCancel\n\nServono anche {} pacchetti, {} da scaricare\n{} more packages, {} to download\n\nDi {} su {}\n{2}: {1}\n\nRiga\\ndue\nLine\\ntwo\n\n{}\n{}\n");
        assert_eq!(c.exact.get("Annulla").map(String::as_str), Some("Cancel"));
        assert_eq!(c.exact.get("Riga\ndue").map(String::as_str), Some("Line\ntwo"));
        assert_eq!(c.patterns.len(), 2);
        let p = c.patterns.iter().find(|p| p.pieces[0] == "Servono anche ").unwrap();
        let parts = p.matches("Servono anche 12 pacchetti, 3,4 MB da scaricare").unwrap();
        assert_eq!(parts, alloc::vec!["12", "3,4 MB"]);
        let q = c.patterns.iter().find(|p| p.pieces[0] == "Di ").unwrap();
        assert_eq!(q.fill(&q.matches("Di Anna su Bob").unwrap()), "Bob: Anna");
        assert!(p.matches("Servono anche pacchetti").is_none());
    }

    #[test]
    fn dates() {
        set(Lang::En);
        assert_eq!(tr("Domenica 20 dicembre"), "Sunday 20 December");
        assert_eq!(tr("Mar 3 Mar"), "Tue 3 Mar");
        assert_eq!(tr("lun, mar, ven"), "Mon, Tue, Fri");
        assert_eq!(tr("DOMENICA"), "SUNDAY");
        assert_eq!(tr("Dicembre 2026"), "December 2026");
        assert_eq!(tr("set di icone"), "set di icone");
        set(Lang::De);
        assert_eq!(tr("domenica 20 dicembre 2026"), "Sonntag 20 Dezember 2026");
        set(Lang::It);
    }

    #[test]
    fn catalogs_parse() {
        for lang in [Lang::En, Lang::De] {
            let c = parse(lang.catalog_text());
            // Every translation keeps the parts of its text.
            for p in &c.patterns {
                let n = p.pieces.len() - 1;
                assert!(p.out.iter().all(|(_, i)| *i >= 1 && *i <= n), "{:?}: {:?}", lang, p.pieces);
            }
        }
    }
}
