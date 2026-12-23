//! The store: programs to install into `sys:/apps`.
//!
//! Two sources:
//!
//! - **On this computer**, `sys:/store/<id>`: the justOS apps and games that
//!   come with the system (`info`, `app`, `icon.qoi`).
//! - **From the internet**: the catalog (`sys:/system/store-catalog.json`,
//!   refreshed from the justOS repository) lists real Linux and Windows
//!   programs by their GitHub project; installing one asks GitHub for its
//!   latest release, downloads the right file over HTTPS, unpacks it (tar.gz,
//!   tar.xz, zip, gz) and checks that justOS can run it (a static x86-64 Linux ELF,
//!   or a 64-bit Windows PE). Any GitHub project can also be searched and
//!   installed the same way.
//!
//! An installed program is `sys:/apps/<command>` (Linux), `<command>.exe`
//! (Windows) or `<id>.app` (justOS), with `<id>.info` (`key=value` lines) and
//! `<id>.qoi` (its icon) next to it.
//!
//! The catalog's programs with a window (GIMP, LibreOffice, Inkscape…) come
//! from Debian's archive instead (`"deb"`: its packages): installing one is
//! `deb get` ([`crate::gui::debinst`]: the signed index, the packages it
//! needs, dpkg), and only its `<id>.info` is in `sys:/apps`, naming the
//! program its `.desktop` file starts, its icon and the packages that came
//! with it (removing it takes those away too, when nothing else needs
//! them).
//!
//! A few programs come as an archive of their makers instead (`"tarball"`:
//! Blender, from blender.org, built with what it needs inside): the store
//! installs the Debian packages it still needs (`"needs"`), downloads the
//! archive straight to disk, checks it against `"sha256"`, unpacks it into
//! its folder under /opt with Linux's `tar` and writes its `.desktop` file.

use crate::fs::{self, Error, Path};
use crate::net::http;
use crate::sync::IrqLock;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use justjson::Value;

const STORE: &str = "sys:/store";
const APPS: &str = "sys:/apps";
const CATALOG_FILE: &str = "sys:/system/store-catalog.json";
pub const CATALOG_URL: &str = "https://raw.githubusercontent.com/justapps-it/justOS/main/rootfs/system/store-catalog.json";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Platform {
    #[default]
    Justos,
    Linux,
    Windows,
    /// An Android app (`.apk`), which the Android Translation Layer opens.
    Android,
    /// A justScript project from a folder of its GitHub repository, kept as
    /// one `.asp` file (a zip of the project) that justscript runs.
    Script,
}

impl Platform {
    pub fn name(self) -> &'static str {
        match self {
            Platform::Justos => "justOS",
            Platform::Linux => "Linux",
            Platform::Windows => "Windows",
            Platform::Android => "Android",
            Platform::Script => "justScript",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Platform::Justos => "native",
            Platform::Linux => "linux",
            Platform::Windows => "windows",
            Platform::Android => "android",
            Platform::Script => "justscript",
        }
    }

    fn parse(s: &str) -> Platform {
        match s {
            "linux" => Platform::Linux,
            "windows" => Platform::Windows,
            "android" => Platform::Android,
            "justscript" => Platform::Script,
            _ => Platform::Justos,
        }
    }
}

/// What a package's `info` says.
#[derive(Clone, Default)]
pub struct PackageInfo {
    pub id: String,
    pub name: String,
    pub category: String,
    pub about: String,
    pub version: String,
    pub developer: String,
    /// More about it, for its page in the store.
    pub details: String,
    pub platform: Platform,
    /// A justOS program (else Linux or Windows).
    pub native: bool,
    /// Has a window (else it runs in the terminal).
    pub gui: bool,
    /// What to type in the terminal to start it (text programs).
    pub command: String,
    /// The program file, when it is not named after the id.
    pub program: String,
    /// Size of the program in bytes.
    pub size: u64,
    /// The icon colour (for generated icons).
    pub color: u32,
    /// Where it was downloaded from.
    pub source: String,
    /// What opening it types in the terminal (text programs).
    pub open: String,
    /// Who the app is to the sandbox (`app_id=`; else `dev.justos.<id>`).
    pub app_id: String,
    /// What it says it will ask for (`permissions=files:Immagini, camera`),
    /// shown on its page; an update that adds one waits for the user.
    pub permissions: Vec<String>,
    /// Debian's packages it was installed as (apart by spaces), and those
    /// that came with them.
    pub deb: String,
    pub extra: String,
    /// Its icon ("@<file>"), when it has one elsewhere than `<id>.qoi`.
    pub icon: String,
    /// The folder under /opt an archive was unpacked into, and the
    /// `.desktop` file written for it (programs from a `"tarball"`).
    pub tree: String,
    pub desktop: String,
    /// What is new in this version (`news=`, lines apart by `\n`) and
    /// pictures of it at work (`screenshots=`, apart by commas), for its
    /// page in the store.
    pub news: String,
    pub screenshots: Vec<String>,
}

impl PackageInfo {
    /// Whether taking it away is a job for the background (dpkg, or a big
    /// folder to empty), see [`start_remove`].
    pub fn removes_slowly(&self) -> bool {
        !self.deb.is_empty() || !self.tree.is_empty()
    }
}

pub fn parse_info(text: &str, id: &str) -> PackageInfo {
    let mut p = PackageInfo { id: id.to_string(), name: id.to_string(), native: true, ..Default::default() };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim().to_string();
        match k.trim() {
            "name" => p.name = v,
            "category" => p.category = v,
            "about" => p.about = v,
            "version" => p.version = v,
            "developer" => p.developer = v,
            "details" => p.details = v,
            "type" => p.platform = Platform::parse(&v),
            "gui" => p.gui = v == "yes",
            "command" => p.command = v,
            "program" => p.program = v,
            "color" => p.color = parse_color(&v),
            "source" => p.source = v,
            "open" => p.open = v,
            "app_id" if crate::sandbox::valid_id(&v) => p.app_id = v.to_ascii_lowercase(),
            "permissions" => p.permissions = v.split(',').map(str::trim).filter(|s| crate::sandbox::known(s)).map(String::from).collect(),
            "deb" => p.deb = v,
            "extra" => p.extra = v,
            "icon" => p.icon = v,
            "tree" => p.tree = v,
            "desktop" => p.desktop = v,
            "news" => p.news = v.replace("\\n", "\n"),
            "screenshots" => p.screenshots = v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect(),
            _ => {}
        }
    }
    if p.app_id.is_empty() {
        p.app_id = crate::sandbox::default_id(id);
    }
    p.native = p.platform == Platform::Justos;
    if p.command.is_empty() {
        p.command = id.to_string();
    }
    if p.open.is_empty() {
        p.open = p.command.clone();
    }
    p
}

fn parse_color(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches('#'), 16).map(|c| 0xFF00_0000 | c).unwrap_or(0xFF5B_5B6B)
}

fn path(s: &str) -> Result<Path, Error> {
    fs::abs(s)
}

fn read_info(file: &str, id: &str) -> Option<PackageInfo> {
    let bytes = fs::read_file(&path(file).ok()?).ok()?;
    Some(parse_info(&String::from_utf8_lossy(&bytes), id))
}

/// The packages on this computer (`sys:/store`).
pub fn available() -> Vec<PackageInfo> {
    let Ok(dir) = path(STORE) else { return Vec::new() };
    let mut v: Vec<PackageInfo> = fs::list_dir(&dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, st)| st.kind == justfs::Kind::Dir)
        .filter_map(|(e, _)| {
            let mut p = read_info(&format!("{STORE}/{}/info", e.name), &e.name)?;
            p.size = fs::stat(&dir.join(&e.name).join("app")).map(|s| s.size).unwrap_or(0);
            Some(p)
        })
        .collect();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    v
}

/// Where an installed package's program is.
pub fn program_path(p: &PackageInfo) -> String {
    if !p.program.is_empty() {
        return p.program.clone();
    }
    match p.platform {
        Platform::Justos => format!("{APPS}/{}.app", p.id),
        Platform::Linux => format!("{APPS}/{}", p.id),
        Platform::Windows => format!("{APPS}/{}.exe", p.id),
        Platform::Android => format!("{APPS}/{}.apk", p.id),
        Platform::Script => format!("{APPS}/{}.asp", p.id),
    }
}

/// The installed package `id`, if it is (a Debian one only while its
/// program is there: `deb remove` in the shell may have taken it away).
pub fn installed(id: &str) -> Option<PackageInfo> {
    let p = read_info(&format!("{APPS}/{id}.info"), id)?;
    if !p.deb.is_empty() && !path(&p.program).is_ok_and(|f| fs::exists(&f)) {
        return None;
    }
    Some(p)
}

/// Every installed package.
pub fn installed_all() -> Vec<PackageInfo> {
    let Ok(dir) = path(APPS) else { return Vec::new() };
    fs::list_dir(&dir).unwrap_or_default().iter().filter_map(|(e, _)| e.name.strip_suffix(".info")).filter_map(installed).collect()
}

/// The icon of a package: "@<file>" if it has a picture of its own.
pub fn icon(id: &str) -> Option<String> {
    if let Some(p) = installed(id).filter(|p| !p.icon.is_empty()) {
        return Some(p.icon);
    }
    let file = format!("{APPS}/{id}.qoi");
    if path(&file).is_ok_and(|p| fs::exists(&p)) {
        return Some(format!("@{file}"));
    }
    // A program of this computer's store, then the pictures justOS carries
    // for the catalog's apps (rootfs/system/store-icons, see its README).
    [format!("{STORE}/{id}/icon.qoi"), format!("{ICONS}/{id}.qoi")]
        .into_iter()
        .find(|file| path(file).is_ok_and(|p| fs::exists(&p)))
        .map(|file| format!("@{file}"))
}

/// The pictures of the catalog's apps, by id.
const ICONS: &str = "sys:/system/store-icons";

/// Installs a package from this computer.
pub fn install(id: &str) -> Result<PackageInfo, Error> {
    let p = read_info(&format!("{STORE}/{id}/info"), id).ok_or(Error::NotFound)?;
    fs::copy_file(&path(&format!("{STORE}/{id}/app"))?, &path(&program_path(&p))?)?;
    fs::copy_file(&path(&format!("{STORE}/{id}/info"))?, &path(&format!("{APPS}/{id}.info"))?)?;
    if let Ok(icon) = path(&format!("{STORE}/{id}/icon.qoi")) {
        if fs::exists(&icon) {
            fs::copy_file(&icon, &path(&format!("{APPS}/{id}.qoi"))?)?;
        }
    }
    Ok(p)
}

pub fn remove(id: &str) -> Result<(), Error> {
    let p = read_info(&format!("{APPS}/{id}.info"), id).ok_or(Error::NotFound)?;
    if p.removes_slowly() {
        let _ = fs::remove(&path(&format!("{APPS}/{id}.info"))?);
        return Ok(());
    }
    for f in [program_path(&p), format!("{APPS}/{id}.info"), format!("{APPS}/{id}.qoi")] {
        if let Ok(f) = path(&f) {
            if fs::exists(&f) {
                fs::remove(&f)?;
            }
        }
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// The online catalog

/// A program the catalog offers.
#[derive(Clone, Default)]
pub struct CatalogApp {
    pub id: String,
    pub name: String,
    pub category: String,
    pub platform: Platform,
    pub developer: String,
    pub about: String,
    pub details: String,
    pub license: String,
    /// "owner/repo" on GitHub.
    pub github: String,
    /// Fragments the release asset's name must contain, in order ("*").
    pub asset: String,
    /// A fixed download address instead of GitHub's latest release.
    pub url: String,
    /// The program inside the archive.
    pub file: String,
    /// Its name once installed (what to type).
    pub command: String,
    /// What "Apri" types in the terminal.
    pub open: String,
    pub color: u32,
    pub tags: Vec<String>,
    pub featured: bool,
    /// Debian's packages to install (apart by spaces; the first is the
    /// program), instead of a download from GitHub.
    pub deb: String,
    /// Its `.desktop` file, which says the program and its icon.
    pub desktop: String,
    /// About how much it takes once installed ("350 MB"), for its page.
    pub size: String,
    /// An archive of the program's makers (`.tar.xz`) to unpack into
    /// `tree` (else /opt/<id>), with its SHA-256 and its size in bytes;
    /// `needs` lists what it needs of Debian's (installed first, when
    /// missing), `file` is the program inside, `version` its version.
    pub tarball: String,
    pub needs: String,
    pub sha256: String,
    pub bytes: u64,
    pub tree: String,
    pub version: String,
    /// Something other programs run with, not a program of its own (the
    /// Android Translation Layer, which opens .apk files): no `.desktop`
    /// file, so the launcher does not list it.
    pub runtime: bool,
    /// For a justScript app: the folder of its repository with the project
    /// (`Arc.toml`, `src/main.as`); "justos" when not said.
    pub folder: String,
    /// Pictures of the program at work for its page: addresses (http(s))
    /// or paths on this computer, PNG, JPEG or QOI.
    pub screenshots: Vec<String>,
    /// What is new in its latest version, for the page's «Novità».
    pub news: String,
}

static CATALOG: IrqLock<Option<Vec<CatalogApp>>> = IrqLock::new(None);

fn parse_catalog(v: &Value) -> Vec<CatalogApp> {
    v.get("apps")
        .as_array()
        .iter()
        .filter_map(|a| {
            let id = a.get("id").as_str()?.to_string();
            let command = a.get("command").as_str().unwrap_or(&id).to_string();
            Some(CatalogApp {
                name: a.get("name").as_str().unwrap_or(&id).to_string(),
                category: a.get("category").str().to_string(),
                platform: Platform::parse(a.get("platform").str()),
                developer: a.get("developer").str().to_string(),
                about: a.get("about").str().to_string(),
                details: a.get("details").str().to_string(),
                license: a.get("license").str().to_string(),
                github: a.get("github").str().to_string(),
                asset: a.get("asset").str().to_string(),
                url: a.get("url").str().to_string(),
                file: a.get("file").str().to_string(),
                open: a.get("open").as_str().unwrap_or(&command).to_string(),
                color: parse_color(a.get("color").str()),
                tags: a.get("tags").as_array().iter().filter_map(|t| t.as_str().map(String::from)).collect(),
                featured: a.get("featured").as_bool().unwrap_or(false),
                deb: a.get("deb").str().to_string(),
                desktop: a.get("desktop").str().to_string(),
                size: a.get("size").str().to_string(),
                tarball: a.get("tarball").str().to_string(),
                needs: a.get("needs").str().to_string(),
                sha256: a.get("sha256").str().to_ascii_lowercase(),
                bytes: a.get("bytes").as_f64().unwrap_or(0.0) as u64,
                tree: a.get("tree").str().to_string(),
                version: a.get("version").str().to_string(),
                runtime: a.get("runtime").as_bool().unwrap_or(false),
                folder: a.get("folder").as_str().unwrap_or(SCRIPT_FOLDER).trim_matches('/').to_string(),
                screenshots: a.get("screenshots").as_array().iter().filter_map(|t| t.as_str().map(String::from)).collect(),
                news: a.get("news").str().to_string(),
                command,
                id,
            })
        })
        .collect()
}

/// The catalog as last saved on this computer.
pub fn catalog() -> Vec<CatalogApp> {
    if let Some(c) = CATALOG.lock().as_ref() {
        return c.clone();
    }
    let c = path(CATALOG_FILE)
        .and_then(|p| fs::read_file(&p))
        .ok()
        .and_then(|b| justjson::parse_bytes(&b))
        .map(|v| parse_catalog(&v))
        .unwrap_or_default();
    *CATALOG.lock() = Some(c.clone());
    c
}

/// Downloads the newest catalog; returns how many programs it lists.
pub fn refresh_catalog() -> Result<usize, String> {
    let r = http::get(CATALOG_URL)?;
    if !r.ok() {
        return Err(format!("il catalogo non è disponibile ({})", r.status));
    }
    let v = justjson::parse_bytes(&r.body).ok_or("il catalogo è danneggiato")?;
    let apps = parse_catalog(&v);
    if apps.is_empty() {
        return Err("il catalogo è vuoto".to_string());
    }
    if let Ok(p) = path(CATALOG_FILE) {
        let _ = fs::write_file(&p, &r.body);
    }
    let n = apps.len();
    *CATALOG.lock() = Some(apps);
    Ok(n)
}

// ----------------------------------------------------------------------------
// GitHub

/// A project found on GitHub.
#[derive(Clone)]
pub struct GhRepo {
    pub full_name: String,
    pub description: String,
    pub stars: u64,
}

fn github_json(url: &str) -> Result<Value, String> {
    let req = http::Request { method: "GET", url, headers: &[("Accept", "application/vnd.github+json")], body: None };
    let r = http::fetch(&req, &mut |_, _| true)?;
    if r.status == 403 || r.status == 429 {
        return Err("GitHub chiede di aspettare un po' prima di cercare di nuovo".to_string());
    }
    if !r.ok() {
        return Err(format!("GitHub ha risposto {}", r.status));
    }
    justjson::parse_bytes(&r.body).ok_or_else(|| "GitHub ha mandato una risposta illeggibile".to_string())
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Searches GitHub for projects (most starred first).
pub fn github_search(query: &str) -> Result<Vec<GhRepo>, String> {
    let url = format!("https://api.github.com/search/repositories?q={}&sort=stars&per_page=12", url_encode(query.trim()));
    let v = github_json(&url)?;
    Ok(v.get("items")
        .as_array()
        .iter()
        .map(|r| GhRepo {
            full_name: r.get("full_name").str().to_string(),
            description: r.get("description").str().to_string(),
            stars: r.get("stargazers_count").as_f64().unwrap_or(0.0) as u64,
        })
        .collect())
}

/// A file of a release.
#[derive(Clone)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub platform: Platform,
}

/// Which platform a release file is for, if justOS can use it.
pub fn asset_platform(name: &str) -> Option<Platform> {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".apk") {
        return Some(Platform::Android);
    }
    let x64 = n.contains("x86_64") || n.contains("amd64") || n.contains("x64") || n.contains("linux64") || n.contains("win64");
    let packed = n.ends_with(".tar.gz")
        || n.ends_with(".tgz")
        || n.ends_with(".tar.xz")
        || n.ends_with(".txz")
        || n.ends_with(".zip")
        || n.ends_with(".gz");
    let skip = [
        ".sha256",
        ".sig",
        ".asc",
        ".deb",
        ".rpm",
        ".msi",
        ".pem",
        ".sbom",
        ".txt",
        ".json",
        ".tar.bz2",
        ".7z",
        ".appimage",
        ".dmg",
        ".pkg",
    ];
    if skip.iter().any(|s| n.ends_with(s)) || n.contains("darwin") || n.contains("macos") || n.contains("android") || n.contains("freebsd")
    {
        return None;
    }
    if !x64 && !(n.contains("linux") && !n.contains("arm") && !n.contains("aarch64") && !n.contains("386") && !n.contains("i686")) {
        return None;
    }
    if n.contains("windows") || n.contains("win64") || n.contains("-win") || n.ends_with(".exe") {
        return Some(Platform::Windows);
    }
    if n.contains("linux") && (packed || !n.contains('.') || n.ends_with("-static")) {
        // musl and static builds run; glibc builds usually need libraries.
        return Some(Platform::Linux);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_linux_x86_64_tar_xz_assets() {
        assert_eq!(asset_platform("tool-x86_64-linux.tar.xz"), Some(Platform::Linux));
    }
}

/// The latest release of `repo`: its tag and the files justOS could use,
/// static Linux builds first.
pub fn github_release(repo: &str) -> Result<(String, Vec<Asset>), String> {
    let v = github_json(&format!("https://api.github.com/repos/{repo}/releases/latest"))?;
    Ok((v.get("tag_name").str().to_string(), release_assets(&v)))
}

/// The project (`owner/repo`) a pasted GitHub link names:
/// `https://github.com/owner/repo`, with or without `https://` or `www.`,
/// a path after it (`/releases`, `/tree/main`…), `.git`, `?…` or `#…`; or a
/// bare `owner/repo`.
pub fn parse_repo_link(link: &str) -> Option<String> {
    let mut s = link.trim();
    for p in ["https://", "http://", "git@github.com:", "www."] {
        if s.len() >= p.len() && s[..p.len()].eq_ignore_ascii_case(p) {
            s = &s[p.len()..];
        }
    }
    let bare = !(s.len() >= 11 && s[..11].eq_ignore_ascii_case("github.com/"));
    if !bare {
        s = &s[11..];
    }
    let s = s.split(['?', '#']).next().unwrap_or("");
    let mut parts = s.split('/').filter(|p| !p.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if bare && parts.next().is_some() {
        return None;
    }
    let ok = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) && p != "." && p != "..";
    (ok(owner) && ok(repo)).then(|| format!("{owner}/{repo}"))
}

/// The files of a release's JSON that justOS could use, the best first.
fn release_assets(v: &Value) -> Vec<Asset> {
    let mut assets: Vec<Asset> = v
        .get("assets")
        .as_array()
        .iter()
        .filter_map(|a| {
            let name = a.get("name").str().to_string();
            let platform = asset_platform(&name)?;
            Some(Asset {
                url: a.get("browser_download_url").str().to_string(),
                size: a.get("size").as_f64().unwrap_or(0.0) as u64,
                platform,
                name,
            })
        })
        .collect();
    let rank = |a: &Asset| {
        let n = a.name.to_ascii_lowercase();
        match a.platform {
            Platform::Linux if n.contains("musl") || n.contains("static") => 0,
            Platform::Linux => 1,
            Platform::Windows if n.contains("gnu") || n.contains("mingw") => 2,
            Platform::Windows => 3,
            _ => 4,
        }
    };
    assets.sort_by_key(rank);
    assets
}

/// A project's newest release that has a file for justOS: the project, the
/// release's tag and its usable files, the best first. Stable releases win
/// over pre-releases; no usable release gives an empty list (the tag is
/// then the newest release's, or "").
pub fn github_compatible(repo: &str) -> Result<(GhRepo, String, Vec<Asset>), String> {
    let info = github_json(&format!("https://api.github.com/repos/{repo}"))
        .map_err(|e| if e.ends_with(" 404") { "Progetto non trovato su GitHub".to_string() } else { e })?;
    let project = GhRepo {
        full_name: match info.get("full_name").str() {
            "" => repo.to_string(),
            n => n.to_string(),
        },
        description: info.get("description").str().to_string(),
        stars: info.get("stargazers_count").as_f64().unwrap_or(0.0) as u64,
    };
    // An app written for justOS, in justScript, in the project's `justos/`
    // folder, comes first: it needs nothing else to run.
    if let Some(toml) = repo_script(&project.full_name) {
        let version = toml_value(&toml, "version").unwrap_or_default();
        let title = toml_value(&toml, "title").unwrap_or_else(|| project.full_name.rsplit('/').next().unwrap_or("").to_string());
        let asset = Asset {
            name: format!("{title} ({SCRIPT_FOLDER}/)"),
            url: format!("https://github.com/{}/tree/HEAD/{SCRIPT_FOLDER}", project.full_name),
            size: 0,
            platform: Platform::Script,
        };
        return Ok((project, version, alloc::vec![asset]));
    }
    let list = github_json(&format!("https://api.github.com/repos/{}/releases?per_page=20", project.full_name))?;
    let releases: Vec<&Value> = list.as_array().iter().filter(|r| !r.get("draft").as_bool().unwrap_or(false)).collect();
    let newest = releases.first().map(|r| r.get("tag_name").str().to_string()).unwrap_or_default();
    for pre in [false, true] {
        for r in releases.iter().filter(|r| r.get("prerelease").as_bool().unwrap_or(false) == pre) {
            let assets = release_assets(r);
            if !assets.is_empty() {
                return Ok((project, r.get("tag_name").str().to_string(), assets));
            }
        }
    }
    Ok((project, newest, Vec::new()))
}

fn matches_pattern(name: &str, pattern: &str) -> bool {
    let mut rest = name;
    for part in pattern.split('*').filter(|p| !p.is_empty()) {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}

// ----------------------------------------------------------------------------
// Installing from the internet

/// How an installation is going (for the store's progress ring).
#[derive(Clone, Default)]
pub struct Job {
    pub done: u64,
    pub total: Option<u64>,
    /// `done` of `total` are thousandths, not bytes.
    pub permille: bool,
    /// Taking the program away, not installing it.
    pub removing: bool,
    pub phase: &'static str,
    /// The app's name, for the dynamic bar.
    pub name: String,
    /// Set when it is over: Ok, or why it failed.
    pub result: Option<Result<(), String>>,
}

static JOBS: IrqLock<BTreeMap<String, Job>> = IrqLock::new(BTreeMap::new());

pub fn job(id: &str) -> Option<Job> {
    JOBS.lock().get(id).cloned()
}

/// Every installation and removal known: (id, how it goes).
pub fn jobs() -> Vec<(String, Job)> {
    JOBS.lock().iter().map(|(k, j)| (k.clone(), j.clone())).collect()
}

pub fn clear_job(id: &str) {
    JOBS.lock().remove(id);
}

fn set_phase(id: &str, phase: &'static str) {
    JOBS.lock().entry(id.to_string()).or_default().phase = phase;
}

/// Starts installing a catalog program in the background.
/// The store's jobs, one at a time and in the order asked: dpkg runs one
/// installation at once, so a second "Installa" pressed meanwhile waits
/// its turn ("In attesa") instead of failing.
static NEXT_TICKET: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static SERVING: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Its turn in the queue: held until dropped.
struct Turn;

impl Turn {
    fn wait() -> Turn {
        use core::sync::atomic::Ordering;
        let mine = NEXT_TICKET.fetch_add(1, Ordering::SeqCst);
        while SERVING.load(Ordering::SeqCst) != mine {
            crate::task::sleep_ms(200);
        }
        Turn
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        SERVING.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    }
}

pub fn start_install(app: CatalogApp) {
    JOBS.lock().insert(app.id.clone(), Job { phase: "In attesa", name: app.name.clone(), ..Default::default() });
    let id = app.id.clone();
    let spawned = crate::task::spawn("store", move || {
        let turn = Turn::wait();
        let r = install_remote(&app);
        drop(turn);
        if let Err(e) = &r {
            crate::warn!("store", "{}: {e}", app.id);
        }
        if let Some(j) = JOBS.lock().get_mut(&app.id) {
            j.result = Some(r);
        }
    });
    if spawned.is_none() {
        if let Some(j) = JOBS.lock().get_mut(&id) {
            j.result = Some(Err("non c'è memoria per avviare il download".to_string()));
        }
    }
}

/// Installs `app` now, waiting its turn in the store's queue, under the
/// store's own job (so the Negozio and the dynamic bar follow it); the bar
/// shows `label`. For the profiles' installation, which runs one program
/// after the other and needs to know how each ended.
pub fn install_queued(app: &CatalogApp, label: String) -> Result<(), String> {
    JOBS.lock().insert(app.id.clone(), Job { phase: "In attesa", name: label, ..Default::default() });
    let turn = Turn::wait();
    let r = install_remote(app);
    drop(turn);
    if let Some(j) = JOBS.lock().get_mut(&app.id) {
        j.result = Some(r.clone());
    }
    r
}

/// Installs the Debian package `name` (with what it needs), as `deb get`
/// does, in the store's queue; the job is "deb:`name`", shown as `label`.
pub fn install_deb_queued(name: &str, label: String) -> Result<(), String> {
    let id = format!("deb:{name}");
    JOBS.lock().insert(id.clone(), Job { phase: "In attesa", name: label, ..Default::default() });
    let turn = Turn::wait();
    let r = install_debs(&id, &[name], &deb_names(), 1000);
    drop(turn);
    if let Some(j) = JOBS.lock().get_mut(&id) {
        j.result = Some(r.clone());
    }
    r
}

/// Whether the Debian package `name` is installed.
pub fn deb_installed(name: &str) -> bool {
    crate::apt::installed().iter().any(|p| p.name == name)
}

/// The catalog entry of the Android Translation Layer, and its program.
const ANDROID_RUNTIME: &str = "android";
const ATL_RUN: &str = "sys:/opt/android/atl-run";

/// Whether Android apps can open (the Android Translation Layer is in).
pub fn android_ready() -> bool {
    path(ATL_RUN).is_ok_and(|p| fs::exists(&p))
}

fn install_remote(app: &CatalogApp) -> Result<(), String> {
    if !app.tarball.is_empty() {
        return install_tarball(app);
    }
    if !app.deb.is_empty() {
        return install_deb(app);
    }
    if app.platform == Platform::Android && !android_ready() {
        // Android apps open with the Android Translation Layer: it comes
        // first, from its own catalog entry.
        set_phase(&app.id, "Installo App Android");
        let rt = catalog().into_iter().find(|a| a.id == ANDROID_RUNTIME).ok_or("il catalogo non ha il runtime App Android")?;
        install_tarball(&rt)?;
    }
    let id = app.id.clone();
    let mut report = |done: u64, total: Option<u64>| {
        if let Some(j) = JOBS.lock().get_mut(&id) {
            j.done = done;
            j.total = total;
        }
        true
    };
    let (version, url, program) = download_release(app, &mut |phase| set_phase(&app.id, phase), &mut report)?;
    save(app, &version, &url, &program)
}

/// Downloads the newest release of a catalog program and takes the program
/// out: (its version, where it came from, the program). `phase` hears what
/// it is doing, `report` how far the download is.
pub fn download_release(
    app: &CatalogApp,
    phase: &mut dyn FnMut(&'static str),
    report: http::Progress<'_>,
) -> Result<(String, String, Vec<u8>), String> {
    phase("Cerco la versione");
    if app.platform == Platform::Script {
        return script_project(app, phase, report);
    }
    let (version, url, asset_name) = if !app.url.is_empty() {
        (String::new(), app.url.clone(), app.url.rsplit('/').next().unwrap_or("").to_string())
    } else {
        let (tag, assets) = github_release(&app.github)?;
        let pick = assets
            .iter()
            .find(|a| !app.asset.is_empty() && matches_pattern(&a.name, &app.asset))
            .or_else(|| if app.asset.is_empty() { assets.iter().find(|a| a.platform == app.platform) } else { None })
            .ok_or_else(|| format!("no {} build in the latest release", app.platform.name()))?;
        (tag, pick.url.clone(), pick.name.clone())
    };
    phase("Scarico");
    let r = http::fetch(&http::Request::get(&url), report)?;
    if !r.ok() {
        return Err(format!("il download non è riuscito ({})", r.status));
    }
    phase("Installo");
    if app.platform == Platform::Android {
        // The app is the .apk itself (a zip).
        if !r.body.starts_with(b"PK\x03\x04") {
            return Err("il download non è un'app Android (.apk)".to_string());
        }
        return Ok((version, url, r.body));
    }
    let (_, program) = unpack(&r.body, &asset_name, &app.file, &app.command, app.platform)?;
    Ok((version, url, program))
}

// ----------------------------------------------------------------------------
// justScript apps: a project in a folder of a GitHub repository

/// The folder of a repository a justScript app is in, when the catalog
/// does not say.
pub const SCRIPT_FOLDER: &str = "justos";
/// How much of a project is downloaded at most: files, folders deep, bytes.
const SCRIPT_FILES: usize = 300;
const SCRIPT_DEPTH: usize = 6;
const SCRIPT_BYTES: u64 = 16 << 20;

/// A file of a project on GitHub: its path in the project, where to
/// download it, its size.
struct ScriptFile {
    name: String,
    url: String,
    size: u64,
}

/// The files under `folder` of `repo` (its default branch), with GitHub's
/// contents API, one request a folder.
fn script_files(repo: &str, folder: &str) -> Result<Vec<ScriptFile>, String> {
    let mut out = Vec::new();
    let mut todo = alloc::vec![(String::from(folder), 0usize)];
    while let Some((dir, depth)) = todo.pop() {
        let v = match github_json(&format!("https://api.github.com/repos/{repo}/contents/{dir}")) {
            Ok(v) => v,
            Err(e) if e.contains("404") && dir == folder => return Err(format!("{repo} non ha la cartella {folder}/ con l'app per justOS")),
            Err(e) => return Err(e),
        };
        for it in v.as_array() {
            let path = it.get("path").str();
            let name = path.strip_prefix(folder).unwrap_or(path).trim_start_matches('/').to_string();
            match it.get("type").str() {
                "dir" if depth + 1 < SCRIPT_DEPTH => todo.push((path.to_string(), depth + 1)),
                "file" => {
                    let url = it.get("download_url").str();
                    if url.is_empty() || name.is_empty() {
                        continue;
                    }
                    out.push(ScriptFile { name, url: url.to_string(), size: it.get("size").as_f64().unwrap_or(0.0) as u64 });
                    if out.len() > SCRIPT_FILES {
                        return Err(String::from("il progetto ha troppi file"));
                    }
                }
                _ => {}
            }
        }
    }
    if out.iter().map(|f| f.size).sum::<u64>() > SCRIPT_BYTES {
        return Err(String::from("il progetto è troppo grande"));
    }
    Ok(out)
}

/// What a justScript project shows of itself on its page, read once from
/// its repository: the pictures in `<folder>/screenshots/` (at most 6, by
/// name) and `<folder>/NEWS.md`. Empty when it has none.
pub fn script_extras(repo: &str, folder: &str) -> (Vec<String>, String) {
    let folder = if folder.is_empty() { SCRIPT_FOLDER } else { folder };
    let mut shots: Vec<String> = github_json(&format!("https://api.github.com/repos/{repo}/contents/{folder}/screenshots"))
        .map(|v| {
            v.as_array()
                .iter()
                .filter(|it| it.get("type").str() == "file")
                .filter(|it| {
                    let n = it.get("name").str().to_ascii_lowercase();
                    n.ends_with(".png") || n.ends_with(".jpg") || n.ends_with(".jpeg") || n.ends_with(".qoi")
                })
                .map(|it| it.get("download_url").str().to_string())
                .filter(|u| !u.is_empty())
                .collect()
        })
        .unwrap_or_default();
    shots.sort();
    shots.truncate(6);
    let news = http::get(&format!("https://raw.githubusercontent.com/{repo}/HEAD/{folder}/NEWS.md"))
        .ok()
        .filter(|r| r.ok())
        .and_then(|r| String::from_utf8(r.body).ok())
        .unwrap_or_default();
    (shots, news)
}

/// A value of `Arc.toml` (`version = "1.2.0"`), in its `[package]`.
pub fn toml_value(toml: &str, key: &str) -> Option<String> {
    toml.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_string())
    })
}

/// Whether a project's files make an app justscript can run.
fn is_project(names: &[&str]) -> bool {
    names.contains(&"Arc.toml") && (names.contains(&"src/main.as") || names.contains(&"main.as"))
}

/// Downloads a justScript project and packs it into one `.asp` (a zip):
/// (its version from `Arc.toml`, where it came from, the zip).
fn script_project(app: &CatalogApp, phase: &mut dyn FnMut(&'static str), report: http::Progress<'_>) -> Result<(String, String, Vec<u8>), String> {
    let folder = if app.folder.is_empty() { SCRIPT_FOLDER } else { &app.folder };
    // The pictures for its page in the Negozio are not part of the app.
    let files: Vec<ScriptFile> = script_files(&app.github, folder)?.into_iter().filter(|f| !f.name.starts_with("screenshots/")).collect();
    if !is_project(&files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>()) {
        return Err(format!("{folder}/ non è un progetto justScript (servono Arc.toml e src/main.as)"));
    }
    phase("Scarico");
    let total: u64 = files.iter().map(|f| f.size).sum();
    let mut done = 0u64;
    let mut got: Vec<(String, Vec<u8>)> = Vec::new();
    for f in &files {
        let base = done;
        let r = http::fetch(&http::Request::get(&f.url), &mut |n, _| report(base + n, Some(total)))?;
        if !r.ok() {
            return Err(format!("{}: il download non è riuscito ({})", f.name, r.status));
        }
        done += r.body.len() as u64;
        got.push((f.name.clone(), r.body));
    }
    phase("Installo");
    let toml = got.iter().find(|(n, _)| n == "Arc.toml").map(|(_, d)| String::from_utf8_lossy(d).into_owned()).unwrap_or_default();
    let version = toml_value(&toml, "version").unwrap_or_default();
    let entries: Vec<justzip::NewEntry<'_>> = got.iter().map(|(n, d)| justzip::NewEntry { name: n, data: d, mode: 0o644 }).collect();
    Ok((version, format!("https://github.com/{}/tree/HEAD/{folder}", app.github), justzip::zip(&entries)))
}

/// The newest version of a catalog program: the tag of its latest release,
/// or for a justScript app the `version` of its project's `Arc.toml`.
pub fn latest_version(app: &CatalogApp) -> Result<String, String> {
    if app.platform == Platform::Script {
        let folder = if app.folder.is_empty() { SCRIPT_FOLDER } else { &app.folder };
        let v = github_json(&format!("https://api.github.com/repos/{}/contents/{folder}/Arc.toml", app.github))?;
        let url = v.get("download_url").str();
        let r = http::get(url)?;
        if !r.ok() {
            return Err(format!("GitHub ha risposto {}", r.status));
        }
        return toml_value(&String::from_utf8_lossy(&r.body), "version").ok_or_else(|| String::from("Arc.toml non dice la versione"));
    }
    Ok(github_release(&app.github)?.0)
}

/// Whether `repo` has a justScript app for justOS in its `justos/` folder:
/// its `Arc.toml`, when it does.
pub fn repo_script(repo: &str) -> Option<String> {
    let v = github_json(&format!("https://api.github.com/repos/{repo}/contents/{SCRIPT_FOLDER}/Arc.toml")).ok()?;
    let r = http::get(v.get("download_url").str()).ok()?;
    r.ok().then(|| String::from_utf8_lossy(&r.body).into_owned())
}

/// Where a catalog program is installed.
pub fn program_file(app: &CatalogApp) -> String {
    match app.platform {
        Platform::Windows => format!("{APPS}/{}.exe", app.command),
        Platform::Android => format!("{APPS}/{}.apk", app.command),
        Platform::Script => format!("{APPS}/{}.asp", app.command),
        _ => format!("{APPS}/{}", app.command),
    }
}

/// The `info` of a catalog program installed from `url`.
pub fn info_text(app: &CatalogApp, version: &str, url: &str) -> String {
    format!(
        "name={}\ncategory={}\nabout={}\nversion={}\ndeveloper={}\ntype={}\ncommand={}\nprogram={}\ncolor={:06x}\nsource={url}\nopen={}\n{}",
        app.name,
        app.category,
        app.about,
        version.trim_start_matches('v'),
        app.developer,
        app.platform.key(),
        app.command,
        program_file(app),
        app.color & 0xFF_FFFF,
        app.open,
        // Android apps and justScript projects have a window of their own.
        if matches!(app.platform, Platform::Android | Platform::Script) { "gui=yes\n" } else { "" },
    )
}

/// How to get a newer release of an installed Linux or Windows program:
/// its catalog entry, or the GitHub project it was downloaded from.
pub fn catalog_app_for(p: &PackageInfo) -> Option<CatalogApp> {
    if p.native {
        return None;
    }
    if let Some(app) = catalog().into_iter().find(|a| a.id == p.id && !a.github.is_empty() && a.url.is_empty()) {
        return Some(app);
    }
    // "https://github.com/<owner>/<repo>/releases/download/<tag>/<file>"
    let rest = p.source.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    if parts.next() != Some("releases") {
        return None;
    }
    Some(CatalogApp {
        id: p.id.clone(),
        name: p.name.clone(),
        category: p.category.clone(),
        platform: p.platform,
        developer: p.developer.clone(),
        about: p.about.clone(),
        github: format!("{owner}/{repo}"),
        command: p.command.clone(),
        open: p.open.clone(),
        color: p.color,
        ..Default::default()
    })
}

/// How far a Debian installation is: `done` thousandths in phase `phase`.
fn report_permille(id: &str, phase: &'static str, done: u64) {
    if let Some(j) = JOBS.lock().get_mut(id) {
        j.phase = phase;
        j.done = done.min(1000);
        j.total = Some(1000);
        j.permille = true;
    }
}

/// The names of the installed Debian packages.
fn deb_names() -> Vec<String> {
    crate::apt::installed().into_iter().map(|p| p.name).collect()
}

/// Installs a program of Debian's archive with what it needs, as `deb get`
/// does, then writes its `info`: the program its `.desktop` file starts.
fn install_deb(app: &CatalogApp) -> Result<(), String> {
    use crate::gui::debinst;
    let id = app.id.as_str();
    let before = deb_names();
    let names: Vec<&str> = app.deb.split_whitespace().collect();
    install_debs(id, &names, &before, 1000)?;
    // A tool without a window (FFmpeg, Pandoc): its `command` in Debian's
    // PATH, which the Terminal and the apps (justScript's `os.run`) find.
    let tool = app.desktop.is_empty();
    let (program, icon) = if tool {
        let command = if app.command.is_empty() { names.first().copied().unwrap_or(id) } else { app.command.as_str() };
        let program = crate::user::find_linux_program(command).ok_or_else(|| format!("{} non ha installato il comando {command}", app.name))?;
        (program.to_string(), String::new())
    } else {
        debinst::desktop_program(&app.desktop).ok_or_else(|| format!("{} non ha una finestra da aprire", app.name))?
    };
    let extra: Vec<String> = deb_names().into_iter().filter(|n| !before.contains(n) && !names.contains(&n.as_str())).collect();
    let version = crate::apt::installed()
        .into_iter()
        .find(|p| Some(p.name.as_str()) == names.first().copied())
        .map(|p| p.version)
        .unwrap_or_default();
    let icon = if icon.starts_with('@') { icon } else { String::new() };
    let gui = if tool { "no" } else { "yes" };
    let mut info = format!(
        "name={}\ncategory={}\nabout={}\nversion={}\ndeveloper={}\ntype=linux\ngui={gui}\nprogram={program}\ncolor={:06x}\nsource=https://packages.debian.org/trixie/{}\ndeb={}\nextra={}\nicon={icon}\n",
        app.name,
        app.category,
        app.about,
        version,
        app.developer,
        app.color & 0xFF_FFFF,
        names.first().copied().unwrap_or(""),
        app.deb,
        extra.join(" "),
    );
    if tool {
        let command = program.rsplit('/').next().unwrap_or(id);
        let open = if app.open.is_empty() { command } else { app.open.as_str() };
        info.push_str(&format!("command={command}\nopen={open}\n"));
    }
    fs::write_file(&path(&format!("{APPS}/{id}.info")).map_err(|e| e.to_string())?, info.as_bytes()).map_err(|e| e.to_string())?;
    Ok(())
}

/// Installs the Debian packages `names` that are not installed yet, as
/// `deb get` does, reporting in the first `share` thousandths of the job.
/// One may come with an earlier one (libice6 with libsm6): what is
/// installed is looked at again before each.
fn install_debs(id: &str, names: &[&str], before: &[String], share: u64) -> Result<(), String> {
    use crate::gui::debinst;
    let parts = names.len().max(1) as u64;
    for (i, name) in names.iter().enumerate() {
        if before.iter().any(|b| b == name) || (i > 0 && deb_names().iter().any(|b| b == name)) {
            continue;
        }
        let base = i as u64 * share / parts;
        report_permille(id, "Preparo", base);
        let prepared = debinst::prepare_name(name, &mut |s| {
            if let crate::apt::Step::Index(_, got, total) = s {
                report_permille(id, "Scarico l'indice", base + got * share * 15 / 100 / total.max(1) / parts);
            }
        })?;
        debinst::install_prepared(&prepared, &mut |done, _| {
            let phase = if done < 400 && prepared.downloads() { "Scarico" } else { "Installo" };
            report_permille(id, phase, base + (share * 15 / 100 + u64::from(done) * share * 85 / 100 / 1000) / parts);
        })
        .map_err(|(why, _)| why)?;
    }
    Ok(())
}

/// Where the store keeps a download while it comes (Linux path too).
const DOWNLOADS: &str = "sys:/home/.cache/store";
const DOWNLOADS_LINUX: &str = "/home/.cache/store";

/// Installs a program its makers give as an archive (`"tarball"`): what it
/// needs of Debian's, the archive (straight to disk, checked against its
/// SHA-256), unpacked into its folder under /opt, and a `.desktop` file
/// for it; then its `info`.
fn install_tarball(app: &CatalogApp) -> Result<(), String> {
    use crate::gui::debinst;
    let id = app.id.as_str();
    let tree = if app.tree.is_empty() { format!("/opt/{id}") } else { app.tree.clone() };
    if app.sha256.len() != 64 {
        return Err(format!("il catalogo non dà la somma SHA-256 di {}: non lo scarico", app.name));
    }
    let before = deb_names();
    let names: Vec<&str> = app.needs.split_whitespace().collect();
    install_debs(id, &names, &before, 150)?;
    // Only what this installation brought goes away with it (the system's
    // own Mesa, which Wine uses too, stays).
    let brought: Vec<String> = deb_names().into_iter().filter(|n| !before.contains(n)).collect();

    // The archive, piece by piece into a file: it is bigger than the
    // memory a small computer has to spare.
    make_dirs(DOWNLOADS);
    let file = format!("{DOWNLOADS}/{id}.tar.xz");
    let fp = path(&file).map_err(|e| e.to_string())?;
    fs::write_file(&fp, &[]).map_err(|e| format!("{file}: {e}"))?;
    let total = app.bytes.max(1);
    let mut hash = justtls::sha2::Sha256::new();
    let (mut got, mut buf, mut failed) = (0u64, Vec::with_capacity(1 << 20), None);
    report_permille(id, "Scarico", 150);
    let r = http::stream(&http::Request::get(&app.tarball), &mut |piece| {
        hash.update(piece);
        got += piece.len() as u64;
        buf.extend_from_slice(piece);
        if buf.len() >= 1 << 20 {
            if let Err(e) = fs::append_file(&fp, &buf) {
                failed = Some(e.to_string());
                return false;
            }
            buf.clear();
        }
        report_permille(id, "Scarico", 150 + got.min(total) * 650 / total);
        true
    });
    let done = (|| {
        let r = r?;
        if !r.ok() {
            return Err(format!("il download non è riuscito ({})", r.status));
        }
        if let Some(e) = failed {
            return Err(format!("non riesco a salvare il download (spazio?): {e}"));
        }
        fs::append_file(&fp, &buf).map_err(|_| String::from("non riesco a salvare il download (spazio?)"))?;
        if (app.bytes != 0 && got != app.bytes) || justdeb::hex(&hash.finish()) != app.sha256 {
            return Err(format!("{} scaricato non corrisponde alla somma del catalogo", app.name));
        }
        report_permille(id, "Installo", 820);
        debinst::unpack_tarball(&format!("{DOWNLOADS_LINUX}/{id}.tar.xz"), &tree)
    })();
    let _ = fs::remove(&fp);
    done?;

    // How the launcher and a double click find it.
    report_permille(id, "Installo", 980);
    let program = if app.file.is_empty() { app.command.as_str() } else { app.file.as_str() };
    let (program, icon, desktop) = if app.runtime {
        // Found by what uses it (user.rs looks for its program), not listed.
        let program = format!("{tree}/{program}");
        let found = path(&format!("sys:{program}")).ok().filter(|p| fs::exists(p));
        found.ok_or_else(|| format!("{} non si è installato in {tree}", app.name))?;
        (program, String::new(), String::new())
    } else {
        let desktop = if app.desktop.is_empty() { format!("{id}.desktop") } else { app.desktop.clone() };
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec={tree}/{program} %f\nIcon={id}\nTerminal=false\n",
            app.name, app.about
        );
        fs::write_file(&path(&format!("sys:/usr/share/applications/{desktop}")).map_err(|e| e.to_string())?, entry.as_bytes())
            .map_err(|e| e.to_string())?;
        let (program, icon) = debinst::desktop_program(&desktop).ok_or_else(|| format!("{} non si è installato in {tree}", app.name))?;
        let icon = if icon.starts_with('@') { icon } else { String::new() };
        (program, icon, desktop)
    };
    let info = format!(
        "name={}\ncategory={}\nabout={}\nversion={}\ndeveloper={}\ntype=linux\ngui={}\nprogram={program}\ncolor={:06x}\nsource={}\nextra={}\nicon={icon}\ntree={tree}\ndesktop={desktop}\n",
        app.name,
        app.category,
        app.about,
        app.version,
        app.developer,
        if app.runtime { "no" } else { "yes" },
        app.color & 0xFF_FFFF,
        app.tarball,
        brought.join(" "),
    );
    fs::write_file(&path(&format!("{APPS}/{id}.info")).map_err(|e| e.to_string())?, info.as_bytes()).map_err(|e| e.to_string())?;
    Ok(())
}

/// Takes a program of Debian's archive away in the background, with the
/// packages that came with it and that nothing else needs any more.
pub fn start_remove(id: &str) {
    let Some(p) = read_info(&format!("{APPS}/{id}.info"), id) else { return };
    JOBS.lock().insert(id.to_string(), Job { phase: "In attesa", removing: true, total: Some(1000), permille: true, ..Default::default() });
    let id = id.to_string();
    let id_copy = id.clone();
    let spawned = crate::task::spawn("store", move || {
        let turn = Turn::wait();
        let r = remove_deb(&id, &p);
        drop(turn);
        if let Err(e) = &r {
            crate::warn!("store", "{id}: {e}");
        }
        if let Some(j) = JOBS.lock().get_mut(&id) {
            j.result = Some(r);
        }
    });
    if spawned.is_none() {
        clear_job(&id_copy);
    }
}

fn remove_deb(id: &str, p: &PackageInfo) -> Result<(), String> {
    use crate::gui::debinst;
    // A program unpacked from an archive: its folder and its .desktop
    // file; then what it needed of Debian's, like a package's.
    if !p.tree.is_empty() {
        report_permille(id, "Rimuovo", 0);
        debinst::remove_tree(&p.tree)?;
        if !p.desktop.is_empty() && !p.desktop.contains('/') {
            if let Ok(f) = path(&format!("sys:/usr/share/applications/{}", p.desktop)) {
                let _ = fs::remove(&f);
            }
        }
    }
    let mut names: Vec<&str> = p.deb.split_whitespace().collect();
    names.extend(p.extra.split_whitespace());
    let total = names.len().max(1) as u64;
    // The program first; what came with it after, the newest first, each
    // only if no other installed package still needs it (dpkg refuses
    // then: it stays).
    let main = names.first().copied().unwrap_or("");
    let mut left: Vec<&str> = names.clone();
    for _round in 0..3 {
        let mut gone = Vec::new();
        for name in left.iter().rev() {
            if debinst::remove(name).is_ok() {
                gone.push(*name);
            }
            report_permille(id, "Rimuovo", ((names.len() - left.len() + gone.len()) as u64 * 1000 / total).min(990));
        }
        left.retain(|n| !gone.contains(n));
        if gone.is_empty() || left.is_empty() {
            break;
        }
    }
    if p.tree.is_empty() && deb_names().iter().any(|n| n == main) {
        return Err(format!("dpkg non ha tolto «{main}»"));
    }
    remove(id).map_err(|e| e.to_string())
}

/// Writes an installed program with its `info` and icon into `sys:/apps`.
fn save(app: &CatalogApp, version: &str, url: &str, program: &[u8]) -> Result<(), String> {
    let file = program_file(app);
    let fp = path(&file).map_err(|e| e.to_string())?;
    fs::write_file(&fp, program).map_err(|e| format!("{file}: {e}"))?;
    let info = info_text(app, version, url);
    fs::write_file(&path(&format!("{APPS}/{}.info", app.id)).map_err(|e| e.to_string())?, info.as_bytes()).map_err(|e| e.to_string())?;
    let icon = own_icon(app, program).unwrap_or_else(|| crate::gui::res::make_icon(&app.name, app.color, app.platform));
    let _ = fs::write_file(&path(&format!("{APPS}/{}.qoi", app.id)).map_err(|e| e.to_string())?, &icon);
    Ok(())
}

/// The picture a program brings for its icon (QOI, 128 x 128): a
/// justScript project's `assets/icon.png`, else the one justOS carries for
/// the catalog's app (`rootfs/system/store-icons`). `None`: make one.
fn own_icon(app: &CatalogApp, program: &[u8]) -> Option<Vec<u8>> {
    let from_project = (app.platform == Platform::Script)
        .then(|| justzip::unzip(program))
        .flatten()
        .and_then(|files| files.into_iter().find(|f| f.name == "assets/icon.png"))
        .and_then(|f| justimage::decode(&f.data))
        .map(|img| crate::gui::qoi::encode(&img.scaled(128, 128)));
    from_project.or_else(|| fs::read_file(&path(&format!("{ICONS}/{}.qoi", app.id)).ok()?).ok())
}

/// A catalog entry for a GitHub project picked from a search.
pub fn app_from_repo(repo: &GhRepo, platform: Platform) -> CatalogApp {
    let name = repo.full_name.rsplit('/').next().unwrap_or(&repo.full_name).to_string();
    let id = name.to_ascii_lowercase().replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-");
    CatalogApp {
        color: color_for(&name),
        command: id.clone(),
        open: format!("{id} --help"),
        id,
        name,
        category: String::from("Da GitHub"),
        platform,
        developer: repo.full_name.split('/').next().unwrap_or("").to_string(),
        about: repo.description.clone(),
        github: repo.full_name.clone(),
        ..Default::default()
    }
}

/// A colour for a generated icon, picked from the name.
fn color_for(name: &str) -> u32 {
    let hash = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let palette = [0xFF3B_82F6, 0xFFE0_662E, 0xFF10_B981, 0xFF8B_5CF6, 0xFFEF_4444, 0xFF0E_A5E9, 0xFFF5_9E0B, 0xFFEC_4899];
    palette[(hash % palette.len() as u32) as usize]
}

/// Whether a file is a package `install_file` understands (by its name).
pub fn is_package(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    [".deb", ".zip", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar", ".gz"].iter().any(|e| l.ends_with(e))
}

/// Installs a package file from this computer (double-clicked in Files):
///
/// a Debian `.deb` or a `.tar.gz`/`.tgz`/`.tar.xz`/`.tar`/`.zip`/`.gz` with a static
/// x86-64 Linux program or a 64-bit Windows program in it, installed into
/// `sys:/apps` like a store program.
///
/// Returns what to tell the user.
pub fn install_file(file: &str) -> Result<String, String> {
    let data = fs::read_file(&path(file).map_err(|e| e.to_string())?).map_err(|e| format!("{file}: {e}"))?;
    let name = file.rsplit('/').next().unwrap_or(file);
    let entries = entries(&data, name)?;
    let platform = if entries.iter().any(|(_, d)| d.starts_with(b"\x7fELF")) {
        Platform::Linux
    } else if entries.iter().any(|(_, d)| d.starts_with(b"MZ")) {
        Platform::Windows
    } else {
        return Err("non contiene programmi Linux o Windows".to_string());
    };
    let stem = package_stem(name);
    let (program_name, program) = pick(&entries, "", &stem, platform)?;
    install_program(&program_name, &program, &stem, platform, file)
}

/// "ripgrep_14.1.0-1_amd64.deb" → "ripgrep"; "tool-1.2-x86_64.tar.gz" → "tool-1.2-x86_64".
fn package_stem(name: &str) -> String {
    let mut s = name;
    for ext in [".deb", ".zip", ".tgz", ".txz", ".gz", ".xz", ".tar"] {
        if s.to_ascii_lowercase().ends_with(ext) {
            s = &s[..s.len() - ext.len()];
        }
    }
    if name.to_ascii_lowercase().ends_with(".deb") {
        s = s.split('_').next().unwrap_or(s);
    }
    s.to_ascii_lowercase().replace(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '.', "-")
}

fn install_program(program_name: &str, program: &[u8], id: &str, platform: Platform, source: &str) -> Result<String, String> {
    let base = program_name.rsplit('/').next().unwrap_or(program_name);
    let command = base.strip_suffix(".exe").unwrap_or(base).to_string();
    let app = CatalogApp {
        id: id.to_string(),
        name: command.clone(),
        category: String::from("Installati"),
        platform,
        developer: String::new(),
        about: format!("Installato da {}", source.rsplit('/').next().unwrap_or(source)),
        open: command.clone(),
        color: color_for(&command),
        command: command.clone(),
        ..Default::default()
    };
    save(&app, "", source, program)?;
    Ok(format!("{command} ({}) è installato: scrivi \"{command}\" nel terminale", platform.name()))
}

/// Makes a directory and those above it (those that exist are kept).
pub fn make_dirs(dir: &str) {
    let mut at = String::new();
    for part in dir.split('/') {
        if !at.is_empty() && !at.ends_with('/') {
            at.push('/');
        }
        at.push_str(part);
        if part.ends_with(':') || part.is_empty() {
            continue;
        }
        if let Ok(p) = path(&at) {
            if !fs::exists(&p) {
                let _ = fs::make_dir(&p);
            }
        }
    }
}

/// The files of a download or package (archives unpacked).
fn entries(data: &[u8], name: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let files = |v: Vec<justzip::Entry>| v.into_iter().filter(|e| !e.dir && e.link.is_none()).map(|e| (e.name, e.data)).collect();
    let lower = name.to_ascii_lowercase();
    Ok(if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let tar = justzip::gunzip(data).ok_or("l'archivio è danneggiato")?;
        files(justzip::untar(&tar).ok_or("l'archivio è danneggiato")?)
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        let tar = justzip::unxz(data).ok_or("l'archivio è danneggiato (o usa un filtro xz che justOS non legge)")?;
        files(justzip::untar(&tar).ok_or("l'archivio è danneggiato")?)
    } else if lower.ends_with(".tar") {
        files(justzip::untar(data).ok_or("l'archivio è danneggiato")?)
    } else if lower.ends_with(".deb") {
        let ar = justzip::unar(data).ok_or("il pacchetto è danneggiato")?;
        let member = ar.iter().find(|e| e.name.starts_with("data.tar")).ok_or("il pacchetto non contiene dati")?;
        let tar = match member.name.as_str() {
            "data.tar" => member.data.clone(),
            "data.tar.gz" => justzip::gunzip(&member.data).ok_or("il pacchetto è danneggiato")?,
            "data.tar.xz" => justzip::unxz(&member.data).ok_or("il pacchetto è danneggiato")?,
            other => return Err(format!("{other}: questa compressione non è ancora supportata (solo gzip e xz)")),
        };
        files(justzip::untar(&tar).ok_or("il pacchetto è danneggiato")?)
    } else if lower.ends_with(".zip") {
        files(justzip::unzip(data).ok_or("l'archivio è danneggiato")?)
    } else if lower.ends_with(".gz") {
        alloc::vec![(name[..name.len() - 3].to_string(), justzip::gunzip(data).ok_or("il file è danneggiato")?)]
    } else {
        alloc::vec![(name.to_string(), data.to_vec())]
    })
}

/// The program inside a download: unpacks archives and checks the result.
fn unpack(data: &[u8], name: &str, want: &str, command: &str, platform: Platform) -> Result<(String, Vec<u8>), String> {
    pick(&entries(data, name)?, want, command, platform)
}

/// Picks the program among the files and checks that justOS can run it.
fn pick(entries: &[(String, Vec<u8>)], want: &str, command: &str, platform: Platform) -> Result<(String, Vec<u8>), String> {
    let base = |n: &str| n.rsplit('/').next().unwrap_or(n).to_string();
    let is_program = |d: &[u8]| match platform {
        Platform::Windows => d.starts_with(b"MZ"),
        _ => d.starts_with(b"\x7fELF"),
    };
    let names = |n: &str| {
        let b = base(n);
        let stem = b.strip_suffix(".exe").unwrap_or(&b).to_string();
        (b, stem)
    };
    let pick = entries
        .iter()
        .find(|(n, d)| !want.is_empty() && (names(n).0 == want || names(n).1 == want) && is_program(d))
        .or_else(|| entries.iter().find(|(n, d)| names(n).1 == command && is_program(d)))
        .or_else(|| entries.iter().find(|(n, d)| is_program(d) && (n.contains("bin/") || n.ends_with(".exe"))))
        .or_else(|| entries.iter().find(|(_, d)| is_program(d)))
        .ok_or("il download non contiene un programma per questo computer")?;
    let d = &pick.1;
    match platform {
        Platform::Windows => {
            let pe = u32::from_le_bytes(d.get(0x3c..0x40).ok_or("non è un programma Windows")?.try_into().unwrap()) as usize;
            let machine = d.get(pe + 4..pe + 6).map(|m| u16::from_le_bytes([m[0], m[1]]));
            if d.get(pe..pe + 4) != Some(b"PE\0\0") || machine != Some(0x8664) {
                return Err("non è un programma Windows a 64 bit".to_string());
            }
        }
        _ => {
            if d.len() < 64 || d[4] != 2 || u16::from_le_bytes([d[18], d[19]]) != 0x3E {
                return Err("non è un programma Linux a 64 bit".to_string());
            }
            let phoff = u64::from_le_bytes(d[32..40].try_into().unwrap()) as usize;
            let phent = u16::from_le_bytes([d[54], d[55]]) as usize;
            let phnum = u16::from_le_bytes([d[56], d[57]]) as usize;
            let dynamic = (0..phnum).any(|i| d.get(phoff + i * phent..phoff + i * phent + 4) == Some(&3u32.to_le_bytes()[..]));
            if dynamic {
                return Err("questa versione richiede librerie Linux (justOS esegue solo programmi statici)".to_string());
            }
        }
    }
    Ok(pick.clone())
}
