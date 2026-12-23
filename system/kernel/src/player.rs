//! Plays sound files as they are decoded ([`justaudio`]): a thread for each
//! song keeps a couple of seconds queued in a stream of the mixer, so that
//! a song is never whole in memory.

use crate::dev::audio::{self, Stream};
use crate::fs::{self, Path};
use crate::sync::Mutex;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use justaudio::{Decoder, Info, Source};

/// The extensions of the files that can be played.
pub const KINDS: [&str; 3] = ["mp3", "flac", "wav"];

pub fn playable(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| KINDS.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// A file of a volume.
pub struct File {
    path: Path,
    size: u64,
}

impl Source for File {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&mut self, at: u64, buf: &mut [u8]) -> usize {
        let mut n = 0;
        while n < buf.len() {
            match fs::read_at(&self.path, at + n as u64, &mut buf[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        n
    }
}

/// Opens a sound file. The error is for the user.
pub fn open(path: &str) -> Result<Decoder<File>, String> {
    let text = |e: justfs::Error| alloc::format!("{e}");
    let path = fs::abs(path).map_err(text)?;
    let size = fs::stat(&path).map_err(text)?.size;
    Decoder::open(File { path, size }).map_err(|e| String::from(e.as_str()))
}

/// The length and the titles of a file, if it can be played.
pub fn info(path: &str) -> Option<Info> {
    open(path).ok().map(|d| d.info().clone())
}

/// A song playing; it stops when this goes.
pub struct Song {
    stream: Arc<Stream>,
    /// The frame it started from.
    from: u64,
    state: Arc<State>,
}

struct State {
    stop: AtomicBool,
    /// The mixer took the last frame.
    ended: AtomicBool,
}

/// The shell's `play`: the song it plays, in place of the one before.
pub fn console(path: Option<&str>) {
    static SONG: Mutex<Option<Song>> = Mutex::new(None);
    *SONG.lock() = None;
    let Some(path) = path else { return };
    let song = match open(path) {
        Ok(s) => s,
        Err(e) => return crate::println!("{path}: {}", justlang::tr(&e)),
    };
    let i = song.info().clone();
    let tenths = i.frames * 10 / i.rate as u64;
    match play(song, 0) {
        Some(s) => {
            *SONG.lock() = Some(s);
            crate::println!("playing {path}: {} Hz, {} channel(s), {}.{} s", i.rate, i.channels, tenths / 10, tenths % 10);
        }
        None => crate::println!("no sound output"),
    }
}

/// Plays from frame `from`. None: there is no sound output, or no memory
/// for the thread.
pub fn play(mut song: Decoder<File>, from: u64) -> Option<Song> {
    if !audio::available() {
        return None;
    }
    let rate = song.info().rate;
    let stream = audio::open_stream(rate, rate as usize / 10, false);
    let state = Arc::new(State { stop: AtomicBool::new(false), ended: AtomicBool::new(false) });
    let (to, st) = (stream.clone(), state.clone());
    let started = crate::task::spawn("song", move || {
        if from != 0 {
            song.seek(from);
        }
        feed(&mut song, rate as usize, &to, &st);
        st.ended.store(true, Ordering::Release);
        to.close();
    });
    if started.is_none() {
        stream.close();
        return None;
    }
    Some(Song { stream, from, state })
}

/// Decodes into the stream, `rate * 2` frames ahead, until the song ends
/// (and is heard) or is stopped.
fn feed(song: &mut Decoder<File>, rate: usize, to: &Stream, state: &State) {
    let mut out: Vec<[i16; 2]> = Vec::new();
    let mut more = true;
    while !state.stop.load(Ordering::Acquire) {
        let queued = to.queued();
        if more && queued < rate * 2 {
            out.clear();
            more = song.next(&mut out);
            to.push(&out);
            if !more {
                // However short it was, it plays.
                to.trigger();
            }
        } else if queued == 0 {
            return;
        } else {
            to.wq.wait_for_timeout(100, || state.stop.load(Ordering::Acquire).then_some(()));
        }
    }
}

impl Song {
    /// The frame being played.
    pub fn position(&self) -> u64 {
        self.from + self.stream.taken()
    }

    /// It has not come to its end.
    pub fn playing(&self) -> bool {
        !self.state.ended.load(Ordering::Acquire)
    }
}

impl Drop for Song {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        // At once: what is queued must not be heard.
        self.stream.cork(true);
        self.stream.close();
    }
}
