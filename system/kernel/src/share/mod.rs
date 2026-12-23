//! JustShare, built in: files and text to the computers and phones nearby,
//! as AirDrop. Anyone on the same network with JustShare open (justOS, the
//! JustShare app for Android, `tools/share/justshare.py`) sees this
//! computer, and the other way round; what one sends, the other accepts or
//! declines, and it lands in Scaricati.
//!
//! Devices find each other with datagrams to port 47810: `JUSTSHARE? {json}`
//! (broadcast while someone is looking), answered with `JUSTSHARE {json}`;
//! the JSON says id, name, kind ("pc", "phone") and port. Files go over TCP
//! to port 47811, in frames: a 32-bit big-endian length, then the type (one
//! byte) and the payload. The first frame each way is HELLO, with an X25519
//! public key; from there on every frame is sealed with
//! ChaCha20-Poly1305, a key for each direction. Both devices show a
//! six-digit code from the two keys: the same code means nobody is in the
//! middle. The sender then makes an OFFER (the files' names and sizes, or a
//! text); the receiver ACCEPTs or REJECTs; the files come as DATA frames,
//! one after the other, then END, answered with DONE. The protocol is in
//! docs/share.md.

use crate::net::{self, tcp, Ip};
use crate::sync::{IrqLock, Mutex};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use justjson::Value;
use justtls::sha2::Sha256;

pub const DISCOVERY_PORT: u16 = 47810;
pub const PORT: u16 = 47811;
const VERSION: u32 = 1;
const CONFIG_PATH: &str = "sys:/system/share";
const DOWNLOADS: &str = "sys:/home/Scaricati";
/// File data goes in pieces of this size.
const CHUNK: usize = 64 * 1024;
const MAX_FRAME: usize = 1 << 20;
/// A device not heard of for this long is gone.
const FORGET_MS: u64 = 12_000;
/// How long the receiver has to answer an offer.
const ANSWER_MS: u64 = 120_000;
/// The longest text sent as such.
const MAX_TEXT: usize = 64 * 1024;

// Frame types.
pub const HELLO: u8 = b'H';
pub const OFFER: u8 = b'O';
pub const ACCEPT: u8 = b'A';
pub const REJECT: u8 = b'R';
pub const DATA: u8 = b'F';
pub const END: u8 = b'E';
pub const DONE: u8 = b'D';
pub const CANCEL: u8 = b'C';

// ---------------------------------------------------------------------------
// Settings: this computer's id, whether others see it.

struct Config {
    id: String,
    visible: bool,
}

static CONFIG: Mutex<Option<Config>> = Mutex::new(None);

fn load() -> Config {
    let mut c = Config { id: String::new(), visible: true };
    if let Ok(bytes) = crate::fs::abs(CONFIG_PATH).and_then(|p| crate::fs::read_file(&p)) {
        for line in String::from_utf8_lossy(&bytes).lines() {
            let mut parts = line.splitn(2, ' ');
            match parts.next() {
                Some("id") => c.id = parts.next().unwrap_or("").trim().into(),
                Some("hidden") => c.visible = false,
                _ => {}
            }
        }
    }
    if c.id.is_empty() {
        let mut b = [0u8; 8];
        crate::rand::fill(&mut b);
        c.id = hex(&b);
        save(&c);
    }
    c
}

fn save(c: &Config) {
    let mut s = format!("id {}\n", c.id);
    if !c.visible {
        s.push_str("hidden\n");
    }
    if let Ok(p) = crate::fs::abs(CONFIG_PATH) {
        if let Err(e) = crate::fs::write_file(&p, s.as_bytes()) {
            crate::warn!("share", "settings not saved: {e:?}");
        }
    }
}

fn with_config<T>(f: impl FnOnce(&mut Config) -> T) -> T {
    let mut g = CONFIG.lock();
    let c = g.get_or_insert_with(load);
    f(c)
}

// ---------------------------------------------------------------------------
// What the rest of the system sees and asks.

/// A device nearby.
#[derive(Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// "pc" or "phone".
    pub kind: String,
    pub ip: Ip,
    pub port: u16,
    seen: u64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    /// Waiting for the other device to accept (sending), or for the user
    /// (receiving).
    Asking,
    Going,
    Done,
    Declined,
    Failed(&'static str),
}

/// A transfer, either way, while it lasts and a while after.
#[derive(Clone, PartialEq)]
pub struct Transfer {
    pub id: u32,
    /// The other device's name.
    pub peer: String,
    /// What goes: "foto.jpg", "3 file", "Testo".
    pub what: String,
    pub done: u64,
    pub size: u64,
    pub out: bool,
    /// The code both devices show.
    pub code: u32,
    pub state: State,
    ended: u64,
}

/// What a device offers to send here, for the popup.
#[derive(Clone)]
pub struct Offer {
    pub id: u32,
    pub from: String,
    pub files: Vec<(String, u64)>,
    pub text: Option<String>,
    pub code: u32,
}

static DEVICES: IrqLock<Vec<Device>> = IrqLock::new(Vec::new());
static TRANSFERS: IrqLock<Vec<Transfer>> = IrqLock::new(Vec::new());
/// Offers waiting for the user, with the answer once given.
static OFFERS: IrqLock<Vec<(Offer, Option<bool>)>> = IrqLock::new(Vec::new());
/// Files chosen to share (Files' "Condividi"), for the window.
static STAGED: IrqLock<Vec<String>> = IrqLock::new(Vec::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Connections being received now; more wait for one to end (a peer
/// that opens hundreds cannot fill the system with tasks).
static RECEIVING: AtomicUsize = AtomicUsize::new(0);
const MAX_RECEIVING: usize = 4;
/// Offers waiting for an answer at once; more are refused (no wall of popups).
const MAX_ASKING: usize = 3;
/// Room left in the disk after a transfer.
const SPARE: u64 = 64 << 20;
/// Transfers the user stopped (either way); each loop looks here.
static CANCELLED: IrqLock<Vec<u32>> = IrqLock::new(Vec::new());
/// Where the files of a transfer cut short wait for the rest
/// (`<key>.part`, the key from the sender, the name and the size).
const PARTS: &str = "sys:/system/share-parts";
/// At most this many files a folder sends.
const MAX_FILES: usize = 1000;
/// When the window last looked for devices: it asks around while open.
static LOOKING: AtomicU64 = AtomicU64::new(0);

/// Whether the devices nearby see this computer (and may send to it).
pub fn visible() -> bool {
    with_config(|c| c.visible)
}

pub fn set_visible(on: bool) {
    with_config(|c| {
        c.visible = on;
        save(c);
    });
}

/// The devices nearby, by name. Asking keeps the search going a while.
pub fn devices() -> Vec<Device> {
    let now = crate::time::uptime_ms();
    if LOOKING.swap(now, Ordering::Relaxed) + 5_000 < now {
        probe();
    }
    let mut d = DEVICES.lock();
    d.retain(|d| d.seen + FORGET_MS > now);
    let mut v = d.clone();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// The transfers going on, and those ended in the last minute.
pub fn transfers() -> Vec<Transfer> {
    let now = crate::time::uptime_ms();
    let mut t = TRANSFERS.lock();
    t.retain(|t| t.ended == 0 || t.ended + 60_000 > now);
    t.clone()
}

/// Puts files aside to share, for the window to send.
pub fn stage(paths: Vec<String>) {
    *STAGED.lock() = paths;
}

pub fn staged() -> Vec<String> {
    STAGED.lock().clone()
}

pub fn unstage() {
    STAGED.lock().clear();
}

/// The first offer the user has not answered.
pub fn offer() -> Option<Offer> {
    OFFERS.lock().iter().find(|(_, a)| a.is_none()).map(|(o, _)| o.clone())
}

/// Stops a transfer that is going (or waiting), either way: the other
/// side is told.
pub fn cancel(id: u32) {
    let mut c = CANCELLED.lock();
    if !c.contains(&id) {
        c.push(id);
    }
}

fn cancelled(id: u32) -> bool {
    CANCELLED.lock().contains(&id)
}

pub fn answer(id: u32, yes: bool) {
    if let Some(o) = OFFERS.lock().iter_mut().find(|(o, a)| o.id == id && a.is_none()) {
        o.1 = Some(yes);
    }
}

/// Sends files to a device nearby (by id or name), in the background.
pub fn send(to: &str, paths: Vec<String>) -> Result<(), &'static str> {
    let d = DEVICES.lock().iter().find(|d| d.id == to || d.name == to).cloned().ok_or("dispositivo non trovato")?;
    send_to(d.ip, d.port, &d.name, paths, None)
}

/// Sends files (or a text) to an address, nearby or not.
pub fn send_to(ip: Ip, port: u16, name: &str, paths: Vec<String>, text: Option<String>) -> Result<(), &'static str> {
    let mut files = Vec::new();
    for p in &paths {
        let abs = crate::fs::abs(p).map_err(|_| "percorso non valido")?;
        let fname = p.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or("file").to_string();
        if crate::fs::is_dir(&abs) {
            // A folder goes with what is in it, each file named by its
            // place in it ("Foto/Mare/1.jpg").
            add_folder(&abs, &fname, &mut files, 0);
            continue;
        }
        let size = crate::fs::stat(&abs).map_err(|_| "file non trovato")?.size;
        files.push((p.clone(), fname, size));
    }
    if files.len() > MAX_FILES {
        return Err("troppi file");
    }
    if files.is_empty() && text.as_deref().is_none_or(str::is_empty) {
        return Err("niente da inviare");
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let size = files.iter().map(|f| f.2).sum();
    let names: Vec<&str> = files.iter().map(|f| f.1.as_str()).collect();
    let what = what_of(&names);
    TRANSFERS.lock().push(Transfer { id, peer: name.into(), what, done: 0, size, out: true, code: 0, state: State::Asking, ended: 0 });
    let peer = String::from(name);
    if crate::task::spawn("share-send", move || outgoing(id, ip, port, peer, files, text)).is_none() {
        end(id, State::Failed("troppi processi"));
        return Err("troppi processi");
    }
    Ok(())
}

/// The files of a folder, deeper ones too, named from `rel` (its name).
fn add_folder(dir: &crate::fs::Path, rel: &str, out: &mut Vec<(String, String, u64)>, depth: usize) {
    if depth > 16 || out.len() > MAX_FILES {
        return;
    }
    let Ok(entries) = crate::fs::list_dir(dir) else { return };
    for (e, st) in entries {
        let path = dir.join(&e.name);
        let name = format!("{rel}/{}", e.name);
        if crate::fs::is_dir(&path) {
            add_folder(&path, &name, out, depth + 1);
        } else {
            out.push((format!("{path}"), name, st.size));
        }
    }
}

/// What goes, in a word: "foto.jpg", "Vacanze (12 file)", "3 file", "Testo".
fn what_of(names: &[&str]) -> String {
    let top = |n: &str| String::from(n.split('/').next().unwrap_or(n));
    match names {
        [] => String::from("Testo"),
        [one] if !one.contains('/') => String::from(*one),
        _ if names.iter().all(|n| n.contains('/') && top(n) == top(names[0])) => format!("{} ({} file)", top(names[0]), names.len()),
        _ => format!("{} file", names.len()),
    }
}

fn update(id: u32, f: impl FnOnce(&mut Transfer)) {
    if let Some(t) = TRANSFERS.lock().iter_mut().find(|t| t.id == id) {
        f(t);
    }
}

fn end(id: u32, state: State) {
    CANCELLED.lock().retain(|c| *c != id);
    let now = crate::time::uptime_ms();
    update(id, |t| {
        t.state = state;
        t.ended = now;
    });
}

// ---------------------------------------------------------------------------
// The service: discovery and connections.

pub fn start() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::task::spawn("shared", serve);
}

fn me(port: bool) -> String {
    let (id, visible) = with_config(|c| (c.id.clone(), c.visible));
    let mut fields = vec![
        ("id", Value::string(&id)),
        ("name", Value::string(&crate::host::name())),
        ("kind", Value::string("pc")),
        ("ver", Value::Num(VERSION as f64)),
    ];
    if port {
        fields.push(("port", Value::Num(PORT as f64)));
    }
    if !visible {
        fields.push(("hidden", Value::Bool(true)));
    }
    Value::object(fields).to_string()
}

/// Asks who is there.
fn probe() {
    if net::address().is_none() {
        return;
    }
    let msg = format!("JUSTSHARE? {}", me(visible()));
    let _ = net::send_udp(Ip::BROADCAST, DISCOVERY_PORT, DISCOVERY_PORT, msg.as_bytes());
}

/// A device that said who it is.
fn heard(ip: Ip, v: &Value) {
    let id: String = v.get("id").str().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
    let port = v.get("port").as_i64().unwrap_or(0);
    if id.is_empty() || id == with_config(|c| c.id.clone()) || !(1..=65535).contains(&port) || v.get("hidden").as_bool() == Some(true) {
        return;
    }
    let name: String = v.get("name").str().chars().filter(|c| !c.is_control()).take(40).collect();
    let name = if name.trim().is_empty() { String::from("Dispositivo") } else { String::from(name.trim()) };
    let kind = if v.get("kind").str() == "phone" { "phone" } else { "pc" };
    let now = crate::time::uptime_ms();
    let mut d = DEVICES.lock();
    d.retain(|d| d.id != id);
    d.push(Device { id, name, kind: kind.into(), ip, port: port as u16, seen: now });
}

fn serve() {
    if let Err(e) = net::udp_bind(DISCOVERY_PORT) {
        crate::warn!("share", "discovery port: {e}");
    }
    let listener = match tcp::listen(PORT) {
        Ok(l) => l,
        Err(e) => {
            crate::warn!("share", "port {PORT}: {e}");
            return;
        }
    };
    let mut last_probe = 0;
    loop {
        let on = visible();
        while let Some((ip, port, data)) = net::udp_try_recv(DISCOVERY_PORT) {
            if let Some(rest) = data.strip_prefix(b"JUSTSHARE? ") {
                let v = justjson::parse_bytes(rest).unwrap_or(Value::Null);
                heard(ip, &v);
                if on {
                    let reply = format!("JUSTSHARE {}", me(true));
                    let _ = net::send_udp(ip, DISCOVERY_PORT, port, reply.as_bytes());
                }
            } else if let Some(rest) = data.strip_prefix(b"JUSTSHARE ") {
                heard(ip, &justjson::parse_bytes(rest).unwrap_or(Value::Null));
            }
        }
        while let Some(conn) = tcp::try_accept(listener) {
            if !on || RECEIVING.load(Ordering::Relaxed) >= MAX_RECEIVING {
                tcp::close(conn);
                continue;
            }
            RECEIVING.fetch_add(1, Ordering::Relaxed);
            if crate::task::spawn("share-recv", move || incoming(conn)).is_none() {
                RECEIVING.fetch_sub(1, Ordering::Relaxed);
                tcp::close(conn);
            }
        }
        // While the window is open, ask around every few seconds.
        let now = crate::time::uptime_ms();
        if LOOKING.load(Ordering::Relaxed) + 10_000 > now && last_probe + 3_000 < now {
            last_probe = now;
            probe();
        }
        crate::task::sleep_ms(100);
    }
}

// ---------------------------------------------------------------------------
// Frames on a connection.

struct Link {
    conn: tcp::Conn,
    buf: Vec<u8>,
    eof: bool,
    seal: Option<[u8; 32]>,
    open: Option<[u8; 32]>,
    sent: u64,
    received: u64,
}

fn nonce(n: u64) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[4..].copy_from_slice(&n.to_be_bytes());
    b
}

impl Link {
    fn new(conn: tcp::Conn) -> Link {
        Link { conn, buf: Vec::new(), eof: false, seal: None, open: None, sent: 0, received: 0 }
    }

    fn send(&mut self, ty: u8, payload: &[u8]) -> Result<(), &'static str> {
        let mut body = Vec::with_capacity(payload.len() + 17);
        body.push(ty);
        body.extend_from_slice(payload);
        if let Some(k) = &self.seal {
            justtls::chacha::seal(k, &nonce(self.sent), &[], &mut body);
            self.sent += 1;
        }
        let mut out = Vec::with_capacity(body.len() + 4);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        tcp::send(self.conn, &out, 30_000).map(|_| ())
    }

    fn send_json(&mut self, ty: u8, v: Value) -> Result<(), &'static str> {
        self.send(ty, v.to_string().as_bytes())
    }

    /// A whole frame, waiting at most `wait_ms` for more data.
    fn poll(&mut self, wait_ms: u64) -> Result<Option<(u8, Vec<u8>)>, &'static str> {
        if let Some(f) = self.take()? {
            return Ok(Some(f));
        }
        if self.eof {
            return Err("closed");
        }
        let mut tmp = [0u8; 16384];
        loop {
            match tcp::try_recv(self.conn, &mut tmp)? {
                tcp::Read::Data(n) => self.buf.extend_from_slice(&tmp[..n]),
                tcp::Read::Eof => {
                    self.eof = true;
                    break;
                }
                tcp::Read::Empty => break,
            }
            if self.buf.len() > MAX_FRAME + 64 {
                break;
            }
        }
        if let Some(f) = self.take()? {
            return Ok(Some(f));
        }
        if self.eof {
            return Err("closed");
        }
        if wait_ms > 0 {
            match tcp::recv(self.conn, &mut tmp, wait_ms) {
                Ok(0) => self.eof = true,
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err("timed out") => {}
                Err(e) => return Err(e),
            }
            return self.take();
        }
        Ok(None)
    }

    fn take(&mut self) -> Result<Option<(u8, Vec<u8>)>, &'static str> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len == 0 || len > MAX_FRAME + 32 {
            return Err("bad frame");
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let mut body: Vec<u8> = self.buf[4..4 + len].to_vec();
        self.buf.drain(..4 + len);
        if let Some(k) = &self.open {
            if !justtls::chacha::open(k, &nonce(self.received), &[], &mut body) {
                return Err("bad seal");
            }
            self.received += 1;
        }
        if body.is_empty() {
            return Err("bad frame");
        }
        let ty = body.remove(0);
        Ok(Some((ty, body)))
    }

    /// The next frame, waiting at most `ms` for it.
    fn wait(&mut self, ms: u64) -> Result<(u8, Vec<u8>), &'static str> {
        let end = crate::time::uptime_ms() + ms;
        loop {
            let now = crate::time::uptime_ms();
            if now >= end {
                return Err("timed out");
            }
            if let Some(f) = self.poll((end - now).min(200))? {
                return Ok(f);
            }
        }
    }
}

fn derive(label: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(label);
    for p in parts {
        h.update(p);
    }
    h.finish()
}

/// The code both sides show: six digits from the two public keys.
pub fn code_of(cpub: &[u8; 32], spub: &[u8; 32]) -> u32 {
    let h = derive(b"justshare code", &[cpub, spub]);
    u32::from_be_bytes([h[0], h[1], h[2], h[3]]) % 1_000_000
}

/// Keys both ways; the other device's id, name and kind, and the code.
fn handshake(link: &mut Link, client: bool) -> Result<(String, String, String, u32), &'static str> {
    let mut secret = [0u8; 32];
    crate::rand::fill(&mut secret);
    let mine = justtls::x25519::public(&secret);
    let hello = |link: &mut Link| -> Result<(), &'static str> {
        let id = with_config(|c| c.id.clone());
        link.send_json(
            HELLO,
            Value::object(vec![
                ("id", Value::string(&id)),
                ("name", Value::string(&crate::host::name())),
                ("kind", Value::string("pc")),
                ("ver", Value::Num(VERSION as f64)),
                ("key", Value::string(&hex(&mine))),
            ]),
        )
    };
    if client {
        hello(link)?;
    }
    let (ty, p) = link.wait(15_000)?;
    if ty != HELLO {
        return Err("no hello");
    }
    if !client {
        hello(link)?;
    }
    let v = justjson::parse_bytes(&p).ok_or("bad hello")?;
    let theirs: [u8; 32] = unhex(v.get("key").str()).and_then(|k| k.try_into().ok()).ok_or("bad key")?;
    let id: String = v.get("id").str().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
    let name: String = v.get("name").str().chars().filter(|c| !c.is_control()).take(40).collect();
    let name = if name.trim().is_empty() { String::from("Dispositivo") } else { String::from(name.trim()) };
    let kind = String::from(if v.get("kind").str() == "phone" { "phone" } else { "pc" });
    let shared = justtls::x25519::x25519(&secret, &theirs);
    if shared.iter().all(|b| *b == 0) {
        return Err("bad key");
    }
    let (cpub, spub) = if client { (mine, theirs) } else { (theirs, mine) };
    let c2s = derive(b"justshare c2s", &[&shared, &cpub, &spub]);
    let s2c = derive(b"justshare s2c", &[&shared, &cpub, &spub]);
    if client {
        link.seal = Some(c2s);
        link.open = Some(s2c);
    } else {
        link.seal = Some(s2c);
        link.open = Some(c2s);
    }
    Ok((id, name, kind, code_of(&cpub, &spub)))
}

// ---------------------------------------------------------------------------
// Receiving.

fn incoming(conn: tcp::Conn) {
    let addr = tcp::endpoints(conn).map(|(_, ip, _)| format!("{ip}")).unwrap_or_default();
    let mut link = Link::new(conn);
    if let Err(e) = receive(&mut link) {
        if e != "closed" {
            crate::info!("share", "from {addr}: {e}");
        }
    }
    tcp::close(conn);
    RECEIVING.fetch_sub(1, Ordering::Relaxed);
}

fn receive(link: &mut Link) -> Result<(), &'static str> {
    let (peer_id, name, _, code) = handshake(link, false)?;
    let (ty, p) = link.wait(30_000)?;
    if ty != OFFER {
        return Err("no offer");
    }
    let v = justjson::parse_bytes(&p).ok_or("bad offer")?;
    let mut files = Vec::new();
    for f in v.get("files").as_array().iter().take(MAX_FILES) {
        let fname = clean_rel(f.get("name").str());
        let size = f.get("size").as_f64().unwrap_or(0.0).max(0.0) as u64;
        files.push((fname, size));
    }
    let text: Option<String> = v.get("text").as_str().map(|t| t.chars().take(MAX_TEXT).collect());
    if files.is_empty() && text.as_deref().is_none_or(str::is_empty) {
        return Err("empty offer");
    }
    if OFFERS.lock().len() >= MAX_ASKING {
        return link.send(REJECT, &[]);
    }
    let size: u64 = files.iter().fold(0u64, |a, f| a.saturating_add(f.1));
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    let what = what_of(&names);
    // A sender that can go on from where it stopped: what came last time.
    let resumable = v.get("resume").as_bool().unwrap_or(false);
    let parts: Vec<(Option<crate::fs::Path>, u64)> = files
        .iter()
        .map(|(n, s)| {
            if !resumable {
                return (None, 0);
            }
            let Ok(p) = crate::fs::abs(&format!("{PARTS}/{}.part", part_key(&peer_id, n, *s))) else { return (None, 0) };
            let have = crate::fs::stat(&p).map(|st| st.size.min(*s)).unwrap_or(0);
            (Some(p), have)
        })
        .collect();
    let have: u64 = parts.iter().map(|p| p.1).sum();
    // What does not fit is refused at once, without asking.
    let free = crate::fs::volume("sys").map_or(u64::MAX, |v| v.space().1);
    if size.saturating_sub(have).saturating_add(SPARE) > free {
        crate::gui::notify("JustShare", &format!("{name} voleva inviarti {what}, ma non c'è abbastanza spazio"), "share");
        return link.send(REJECT, &[]);
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    TRANSFERS.lock().push(Transfer { id, peer: name.clone(), what: what.clone(), done: 0, size, out: false, code, state: State::Asking, ended: 0 });
    OFFERS.lock().push((Offer { id, from: name.clone(), files: files.clone(), text: text.clone(), code }, None));
    crate::dev::input::wake_gui_soon();
    crate::gui::notify("JustShare", &format!("{name} vuole inviarti {what}"), "share");

    // The user's answer; the sender may give up meanwhile.
    let deadline = crate::time::uptime_ms() + ANSWER_MS;
    let yes = loop {
        if let Some(a) = OFFERS.lock().iter().find(|(o, _)| o.id == id).and_then(|(_, a)| *a) {
            break a;
        }
        if crate::time::uptime_ms() > deadline {
            break false;
        }
        match link.poll(150) {
            Ok(Some((CANCEL, _))) | Err(_) => {
                OFFERS.lock().retain(|(o, _)| o.id != id);
                end(id, State::Failed("annullato"));
                return Ok(());
            }
            _ => {}
        }
    };
    OFFERS.lock().retain(|(o, _)| o.id != id);
    if !yes {
        end(id, State::Declined);
        return link.send(REJECT, &[]);
    }
    if resumable {
        // Where each file goes on from.
        let from = parts.iter().map(|p| Value::Num(p.1 as f64)).collect();
        link.send_json(ACCEPT, Value::object(vec![("from", Value::Arr(from))]))?;
    } else {
        link.send(ACCEPT, &[])?;
    }
    update(id, |t| {
        t.state = State::Going;
        t.done = have;
    });

    // The files, one after the other: each into its part, then in place.
    let mut saved: Vec<String> = Vec::new();
    let mut tops: Vec<(String, String)> = Vec::new();
    let result = (|| -> Result<(), &'static str> {
        let mut got_all = have;
        let dir = crate::fs::abs(PARTS).map_err(|_| "percorso non valido")?;
        free_path("x").ok_or("Scaricati pieno")?; // makes Scaricati
        if !crate::fs::exists(&dir) {
            crate::fs::make_dir(&dir).map_err(|_| "spazio esaurito")?;
        }
        for (i, (fname, fsize)) in files.iter().enumerate() {
            let (part, mut got) = match &parts[i] {
                (Some(p), have) => (p.clone(), *have),
                (None, _) => (dir.join(&format!("{}.part", part_key(&peer_id, fname, *fsize))), 0),
            };
            if got == 0 {
                crate::fs::write_file(&part, &[]).map_err(|_| "non si può scrivere in Scaricati")?;
            }
            while got < *fsize {
                if cancelled(id) {
                    return Err("annullato");
                }
                let (ty, p) = link.wait(30_000)?;
                match ty {
                    DATA => {
                        if got + p.len() as u64 > *fsize {
                            return Err("too much data");
                        }
                        crate::fs::write_at(&part, got, &p).map_err(|_| "disco pieno")?;
                        got += p.len() as u64;
                        got_all += p.len() as u64;
                        update(id, |t| t.done = got_all);
                    }
                    CANCEL => return Err("annullato"),
                    _ => return Err("unexpected frame"),
                }
            }
            let path = place(fname, &mut tops).ok_or("Scaricati pieno")?;
            let abs = crate::fs::abs(&path).map_err(|_| "percorso non valido")?;
            crate::fs::rename(&part, &abs).map_err(|_| "non si può scrivere in Scaricati")?;
            saved.push(path);
        }
        let (ty, _) = link.wait(30_000)?;
        if ty != END {
            return Err("no end");
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            link.send_json(DONE, Value::object(vec![("ok", Value::Bool(true))]))?;
            end(id, State::Done);
            if let Some(t) = &text {
                if !t.is_empty() {
                    crate::gui::set_clipboard(t);
                }
            }
            let body = match (saved.len(), tops.first()) {
                (0, _) => format!("Testo da {name} copiato negli appunti"),
                (_, Some((_, top))) if tops.len() == 1 => format!("{} da {name} è in Scaricati", top.rsplit('/').next().unwrap_or("")),
                (1, _) => format!("{} da {name} è in Scaricati", saved[0].rsplit('/').next().unwrap_or("")),
                (n, _) => format!("{n} file da {name} sono in Scaricati"),
            };
            crate::gui::notify("JustShare", &body, "share");
            crate::info!("share", "received {what} from {name}");
            Ok(())
        }
        Err(e) => {
            // What came whole stays; a file cut short stays as its part only
            // if the sender can go on from there, and the user did not stop it.
            if !resumable || e == "annullato" {
                if let Ok(dir) = crate::fs::abs(PARTS) {
                    for (fname, fsize) in &files {
                        let _ = crate::fs::remove(&dir.join(&format!("{}.part", part_key(&peer_id, fname, *fsize))));
                    }
                }
            }
            end(id, State::Failed(if e == "closed" { "interrotto" } else { e }));
            let _ = link.send(CANCEL, &[]);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Sending.

fn outgoing(id: u32, ip: Ip, port: u16, peer: String, files: Vec<(String, String, u64)>, text: Option<String>) {
    let conn = match tcp::connect(ip, port, 8_000) {
        Ok(c) => c,
        Err(_) => {
            end(id, State::Failed("non raggiungibile"));
            return;
        }
    };
    let mut link = Link::new(conn);
    match deliver(id, &mut link, &files, text) {
        Ok(true) => {
            end(id, State::Done);
            crate::info!("share", "sent to {peer}");
        }
        Ok(false) => end(id, State::Declined),
        Err(e) => {
            let _ = link.send(CANCEL, &[]);
            end(id, State::Failed(if e == "closed" { "interrotto" } else { e }));
            crate::info!("share", "to {peer}: {e}");
        }
    }
    tcp::close(conn);
}

/// Whether the other side took it.
fn deliver(id: u32, link: &mut Link, files: &[(String, String, u64)], text: Option<String>) -> Result<bool, &'static str> {
    let (_, name, _, code) = handshake(link, true)?;
    update(id, |t| {
        t.code = code;
        t.peer = name;
    });
    let list = files
        .iter()
        .map(|(_, n, s)| Value::object(vec![("name", Value::string(n)), ("size", Value::Num(*s as f64))]))
        .collect();
    let mut offer = vec![("files", Value::Arr(list)), ("resume", Value::Bool(true))];
    if let Some(t) = &text {
        offer.push(("text", Value::string(t)));
    }
    link.send_json(OFFER, Value::object(offer))?;
    // The answer; the user here may give up meanwhile.
    let deadline = crate::time::uptime_ms() + ANSWER_MS + 10_000;
    let from: Vec<u64> = loop {
        if cancelled(id) {
            return Err("annullato");
        }
        if crate::time::uptime_ms() > deadline {
            return Err("nessuna risposta");
        }
        match link.poll(200)? {
            Some((ACCEPT, p)) => {
                // A receiver that has part of the files already says from where.
                let v = justjson::parse_bytes(&p).unwrap_or(Value::Null);
                break v.get("from").as_array().iter().map(|n| n.as_f64().unwrap_or(0.0).max(0.0) as u64).collect();
            }
            Some((REJECT, _)) => return Ok(false),
            Some(_) => return Err("risposta strana"),
            None => {}
        }
    };
    let mut sent_all: u64 = files.iter().enumerate().map(|(i, f)| from.get(i).copied().unwrap_or(0).min(f.2)).sum();
    update(id, |t| {
        t.state = State::Going;
        t.done = sent_all;
    });
    let mut buf = vec![0u8; CHUNK];
    for (i, (path, _, size)) in files.iter().enumerate() {
        let abs = crate::fs::abs(path).map_err(|_| "percorso non valido")?;
        let mut sent = from.get(i).copied().unwrap_or(0).min(*size);
        while sent < *size {
            if cancelled(id) {
                return Err("annullato");
            }
            let n = ((size - sent) as usize).min(CHUNK);
            let r = crate::fs::read_at(&abs, sent, &mut buf[..n]).map_err(|_| "lettura non riuscita")?;
            if r == 0 {
                return Err("file cambiato");
            }
            link.send(DATA, &buf[..r])?;
            sent += r as u64;
            sent_all += r as u64;
            update(id, |t| t.done = sent_all);
            // A refusal halfway comes as CANCEL.
            if let Some((CANCEL, _)) = link.poll(0)? {
                return Err("annullato");
            }
        }
    }
    link.send(END, &[])?;
    match link.wait(60_000)? {
        (DONE, _) => Ok(true),
        _ => Err("non ricevuto"),
    }
}

// ---------------------------------------------------------------------------
// Helpers.

fn clean_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':')).take(120).collect();
    let n = n.trim().trim_start_matches('.').trim();
    if n.is_empty() {
        String::from("file")
    } else {
        String::from(n)
    }
}

/// A name that may have folders in it ("Foto/Mare/1.jpg"), each part made
/// safe: never above Scaricati, at most 16 deep.
fn clean_rel(name: &str) -> String {
    let parts: Vec<String> = name
        .split(['/', '\\'])
        .filter(|p| !p.trim().is_empty() && *p != "." && *p != "..")
        .take(16)
        .map(clean_name)
        .collect();
    if parts.is_empty() {
        String::from("file")
    } else {
        parts.join("/")
    }
}

/// The name of a file's part: from the sender, the name and the size.
fn part_key(peer: &str, name: &str, size: u64) -> String {
    let mut h = Sha256::new();
    h.update(peer.as_bytes());
    h.update(&[0]);
    h.update(name.as_bytes());
    h.update(&size.to_le_bytes());
    hex(&h.finish()[..12])
}

/// Where a file received goes: a plain name free in Scaricati; one in a
/// folder under that folder, the folder itself free in Scaricati the first
/// time (`tops`: the folders' names and where they went).
fn place(name: &str, tops: &mut Vec<(String, String)>) -> Option<String> {
    let Some((top, rest)) = name.split_once('/') else { return free_path(name) };
    let base = match tops.iter().find(|(t, _)| t == top) {
        Some((_, b)) => b.clone(),
        None => {
            let b = free_path(top)?;
            tops.push((String::from(top), b.clone()));
            b
        }
    };
    // The folders in between, then a name free there.
    let mut dir = base;
    let mut parts: Vec<&str> = rest.split('/').collect();
    let file = parts.pop()?;
    for p in core::iter::once("").chain(parts) {
        if !p.is_empty() {
            dir = format!("{dir}/{p}");
        }
        let d = crate::fs::abs(&dir).ok()?;
        if !crate::fs::exists(&d) {
            crate::fs::make_dir(&d).ok()?;
        }
    }
    let (stem, ext) = match file.rfind('.') {
        Some(i) if i > 0 => (&file[..i], &file[i..]),
        _ => (file, ""),
    };
    (1..1000).map(|n| if n == 1 { format!("{dir}/{file}") } else { format!("{dir}/{stem} ({n}){ext}") }).find(|c| !crate::fs::abs(c).map(|p| crate::fs::exists(&p)).unwrap_or(true))
}

/// A path in Scaricati for `name` not taken yet: `name`, `name (2)`, ...
fn free_path(name: &str) -> Option<String> {
    let dir = crate::fs::abs(DOWNLOADS).ok()?;
    if !crate::fs::exists(&dir) {
        crate::fs::make_dir(&dir).ok()?;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 1..1000 {
        let candidate = if n == 1 { format!("{DOWNLOADS}/{name}") } else { format!("{DOWNLOADS}/{stem} ({n}){ext}") };
        if !crate::fs::abs(&candidate).map(|p| crate::fs::exists(&p)).unwrap_or(true) {
            return Some(candidate);
        }
    }
    None
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_six_digits() {
        assert!(code_of(&[1; 32], &[2; 32]) < 1_000_000);
    }
}
