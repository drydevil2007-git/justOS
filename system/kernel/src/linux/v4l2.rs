//! /dev/video0, /dev/video1...: the system's cameras for Linux programs, as
//! Linux's V4L2 shows a webcam (and so to Windows programs through Wine).
//!
//! Each camera of [`crate::dev::camera`] is a capture device with one
//! input. It offers YUYV, YU12 (I420), RGB3 and BGR3 at the camera's own
//! size and a few usual ones (the picture is scaled), at 30 pictures a
//! second as far as the camera goes. Pictures come through buffers mapped
//! into the program (VIDIOC_REQBUFS, QUERYBUF, mmap, QBUF, STREAMON, DQBUF)
//! or with read(). Each queued buffer takes the next new picture; the
//! camera runs while a program streams or reads.
//!
//! Opening a camera asks for the "camera" permission, as the Fotocamera app
//! does.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::shm::Shm;
use super::{err, user_bytes_mut};
use crate::dev::camera;
use crate::sync::Mutex;

/// Character device 81 (video4linux), minor = the camera's index.
pub const MAJOR: u64 = 81;
const MAX_BUFFERS: u32 = 16;
/// Where each buffer's mmap offset starts: index << this.
const OFFSET_SHIFT: u64 = 24;

pub const YUYV: u32 = u32::from_le_bytes(*b"YUYV");
pub const YU12: u32 = u32::from_le_bytes(*b"YU12");
pub const RGB3: u32 = u32::from_le_bytes(*b"RGB3");
pub const BGR3: u32 = u32::from_le_bytes(*b"BGR3");
const FORMATS: [(u32, &str); 4] = [(YUYV, "YUYV 4:2:2"), (YU12, "Planar YUV 4:2:0"), (RGB3, "24-bit RGB 8-8-8"), (BGR3, "24-bit BGR 8-8-8")];
/// Sizes offered besides the camera's own.
const SIZES: [(u32, u32); 4] = [(1280, 720), (640, 480), (352, 288), (320, 240)];

const BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
const MEMORY_MMAP: u32 = 1;
const FIELD_NONE: u32 = 1;
const COLORSPACE_SRGB: u32 = 8;
const BUF_FLAG_MAPPED: u32 = 0x1;
const BUF_FLAG_QUEUED: u32 = 0x2;
const BUF_FLAG_DONE: u32 = 0x4;
const BUF_FLAG_TIMESTAMP_MONOTONIC: u32 = 0x2000;
const CAP_VIDEO_CAPTURE: u32 = 0x1;
const CAP_EXT_PIX_FORMAT: u32 = 0x0020_0000;
const CAP_READWRITE: u32 = 0x0100_0000;
const CAP_STREAMING: u32 = 0x0400_0000;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const CAP_TIMEPERFRAME: u32 = 0x1000;
const PIX_FMT_PRIV_MAGIC: u32 = 0xfeed_cafe;

/// The ioctls, as numbered on x86-64.
mod nr {
    pub const QUERYCAP: u64 = 0x8068_5600;
    pub const ENUM_FMT: u64 = 0xc040_5602;
    pub const G_FMT: u64 = 0xc0d0_5604;
    pub const S_FMT: u64 = 0xc0d0_5605;
    pub const REQBUFS: u64 = 0xc014_5608;
    pub const QUERYBUF: u64 = 0xc058_5609;
    pub const QBUF: u64 = 0xc058_560f;
    pub const DQBUF: u64 = 0xc058_5611;
    pub const STREAMON: u64 = 0x4004_5612;
    pub const STREAMOFF: u64 = 0x4004_5613;
    pub const G_PARM: u64 = 0xc0cc_5615;
    pub const S_PARM: u64 = 0xc0cc_5616;
    pub const ENUMINPUT: u64 = 0xc050_561a;
    pub const G_INPUT: u64 = 0x8004_5626;
    pub const S_INPUT: u64 = 0xc004_5627;
    pub const TRY_FMT: u64 = 0xc0d0_5640;
    pub const ENUM_FRAMESIZES: u64 = 0xc02c_564a;
    pub const ENUM_FRAMEINTERVALS: u64 = 0xc034_564b;
    pub const QUERYCTRL: u64 = 0xc044_5624;
    pub const G_CTRL: u64 = 0xc008_561b;
    pub const S_CTRL: u64 = 0xc008_561c;
    pub const QUERY_EXT_CTRL: u64 = 0xc0e8_5667;
    pub const G_EXT_CTRLS: u64 = 0xc020_5647;
    pub const S_EXT_CTRLS: u64 = 0xc020_5648;
    pub const TRY_EXT_CTRLS: u64 = 0xc020_5649;
    pub const QUERYMENU: u64 = 0xc02c_5625;
    pub const CROPCAP: u64 = 0xc02c_563a;
    pub const G_SELECTION: u64 = 0xc040_565e;
    pub const S_SELECTION: u64 = 0xc040_565f;
    pub const ENUMSTD: u64 = 0xc048_5619;
    pub const G_STD: u64 = 0x8008_5617;
    pub const S_STD: u64 = 0x4008_5618;
    pub const ENUMAUDIO: u64 = 0xc034_5641;
    pub const G_AUDIO: u64 = 0x8034_5621;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub pixel: u32,
}

impl Format {
    pub fn line(&self) -> u32 {
        match self.pixel {
            // Two pixels share their colour: an odd width is filled up.
            YUYV => self.width.div_ceil(2) * 4,
            YU12 => self.width,
            _ => self.width * 3,
        }
    }

    pub fn size(&self) -> u32 {
        match self.pixel {
            YU12 => self.width * self.height + 2 * (self.width.div_ceil(2) * self.height.div_ceil(2)),
            _ => self.line() * self.height,
        }
    }
}

struct Buffer {
    shm: Arc<Shm>,
    bytes: u32,
    queued: bool,
    done: bool,
    sequence: u32,
    stamp_ns: u64,
}

struct State {
    format: Format,
    buffers: Vec<Buffer>,
    queued: VecDeque<usize>,
    done: VecDeque<usize>,
    streaming: bool,
    /// The number of the last picture taken from the camera.
    last: u64,
    sequence: u32,
    /// A picture read() has not given out in full yet, and where it is.
    reading: Option<(Vec<u8>, usize)>,
}

pub struct Video {
    pub index: u32,
    camera: u32,
    name: String,
    native: (u32, u32),
    st: Mutex<State>,
}

/// The camera `/dev/videoN` names, if there is one.
pub fn device(text: &str) -> Option<u32> {
    let n: u32 = text.strip_prefix("/dev/video")?.parse().ok()?;
    ((n as usize) < camera::list().len()).then_some(n)
}

/// The names of the cameras in /dev.
pub fn nodes() -> impl Iterator<Item = String> {
    (0..camera::list().len()).map(|n| format!("video{n}"))
}

/// The rdev of `/dev/videoN`.
pub fn rdev(index: u32) -> u64 {
    MAJOR << 8 | index as u64
}

/// The camera whose sysfs folder `text` is or is in, and the rest of the
/// path: by class, or by device number (v4l2-ctl tells what a node is from
/// `/sys/dev/char/81:N/uevent`).
fn sys_split(text: &str) -> Option<(usize, &str)> {
    let rest = text.strip_prefix("/sys/class/video4linux/video").or_else(|| text.strip_prefix("/sys/dev/char/81:"))?;
    let (n, file) = rest.split_once('/').unwrap_or((rest, ""));
    Some((n.parse().ok()?, file))
}

/// The sysfs files that name the cameras (`/sys/class/video4linux/videoN/name`).
pub fn sys_file(text: &str) -> Option<String> {
    let (n, file) = sys_split(text)?;
    let cam = camera::list().into_iter().nth(n)?;
    match file {
        "name" => Some(format!("{}\n", cam.name)),
        "index" => Some(String::from("0\n")),
        "dev" => Some(format!("{MAJOR}:{n}\n")),
        "uevent" => Some(format!("MAJOR={MAJOR}\nMINOR={n}\nDEVNAME=video{n}\n")),
        _ => None,
    }
}

/// The folder of cameras in sysfs.
pub fn sys_dir(text: &str) -> Option<Vec<(String, bool)>> {
    let text = text.trim_end_matches('/');
    let mut v = alloc::vec![(String::from("."), true), (String::from(".."), true)];
    if text == "/sys/class/video4linux" {
        v.extend((0..camera::list().len()).map(|n| (format!("video{n}"), true)));
        return Some(v);
    }
    let (n, "") = sys_split(text)? else { return None };
    if n >= camera::list().len() {
        return None;
    }
    v.extend(["name", "index", "dev", "uevent"].iter().map(|f| (String::from(*f), false)));
    Some(v)
}

/// Opens camera `index`: asks for the permission, and starts the camera
/// for a moment to learn the size of its pictures.
pub fn open(index: u32) -> Result<Arc<Video>, i64> {
    let cam = camera::list().into_iter().nth(index as usize).ok_or(-err::ENODEV)?;
    if !crate::sandbox::device_allowed(crate::task::current_pid(), "camera") {
        crate::debug!("v4l2", "video{index}: the camera is not allowed");
        return Err(-err::EACCES);
    }
    let mut native = (640, 480);
    let mut last = 0;
    for _ in 0..60 {
        if let Some((w, h, _, n)) = camera::latest(cam.id, 0) {
            native = (w, h);
            last = n;
            break;
        }
        crate::task::sleep_ms(50);
    }
    let format = Format { width: native.0, height: native.1, pixel: YUYV };
    crate::debug!("v4l2", "video{index}: {} at {}x{}", cam.name, native.0, native.1);
    let st = State {
        format,
        buffers: Vec::new(),
        queued: VecDeque::new(),
        done: VecDeque::new(),
        streaming: false,
        last,
        sequence: 0,
        reading: None,
    };
    Ok(Arc::new(Video { index, camera: cam.id, name: cam.name, native, st: Mutex::new(st) }))
}

/// The sizes offered: the camera's own first, then the usual ones.
pub fn sizes(native: (u32, u32)) -> Vec<(u32, u32)> {
    let mut v = alloc::vec![native];
    for s in SIZES {
        if !v.contains(&s) {
            v.push(s);
        }
    }
    v
}

/// The format offered nearest to `want`: a pixel format it has (else
/// YUYV), and the size of the same area or the next bigger.
pub fn nearest(native: (u32, u32), want: Format) -> Format {
    let pixel = if FORMATS.iter().any(|f| f.0 == want.pixel) { want.pixel } else { YUYV };
    let area = |s: (u32, u32)| s.0 as i64 * s.1 as i64;
    let goal = area((want.width.max(1), want.height.max(1)));
    let all = sizes(native);
    let exact = all.iter().copied().find(|&s| s == (want.width, want.height));
    let size = exact.unwrap_or_else(|| all.iter().copied().min_by_key(|&s| (area(s) < goal, (area(s) - goal).abs())).unwrap_or(native));
    Format { width: size.0, height: size.1, pixel }
}

/// `px` (`w` x `h`, 0xAARRGGBB) as `f` wants it, scaled to its size.
pub fn convert(px: &[u32], w: u32, h: u32, f: Format) -> Vec<u8> {
    let (ow, oh) = (f.width as usize, f.height as usize);
    let (w, h) = (w as usize, h as usize);
    let at = |x: usize, y: usize| -> (i32, i32, i32) {
        let sx = if ow == w { x } else { x * w / ow };
        let sy = if oh == h { y } else { y * h / oh };
        let p = px.get(sy * w + sx).copied().unwrap_or(0);
        (((p >> 16) & 0xFF) as i32, ((p >> 8) & 0xFF) as i32, (p & 0xFF) as i32)
    };
    // BT.601, limited range, as webcams send it.
    let luma = |(r, g, b): (i32, i32, i32)| ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let cb = |(r, g, b): (i32, i32, i32)| ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let cr = |(r, g, b): (i32, i32, i32)| ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    let clamp = |v: i32| v.clamp(0, 255) as u8;
    let mut out = Vec::with_capacity(f.size() as usize);
    match f.pixel {
        YUYV => {
            for y in 0..oh {
                for x in (0..ow).step_by(2) {
                    let a = at(x, y);
                    let b = if x + 1 < ow { at(x + 1, y) } else { a };
                    let avg = ((a.0 + b.0) / 2, (a.1 + b.1) / 2, (a.2 + b.2) / 2);
                    out.extend_from_slice(&[clamp(luma(a)), clamp(cb(avg)), clamp(luma(b)), clamp(cr(avg))]);
                }
            }
        }
        YU12 => {
            for y in 0..oh {
                for x in 0..ow {
                    out.push(clamp(luma(at(x, y))));
                }
            }
            for plane in 0..2 {
                for y in (0..oh).step_by(2) {
                    for x in (0..ow).step_by(2) {
                        let p = at(x, y);
                        out.push(clamp(if plane == 0 { cb(p) } else { cr(p) }));
                    }
                }
            }
        }
        _ => {
            for y in 0..oh {
                for x in 0..ow {
                    let (r, g, b) = at(x, y);
                    if f.pixel == RGB3 {
                        out.extend_from_slice(&[r as u8, g as u8, b as u8]);
                    } else {
                        out.extend_from_slice(&[b as u8, g as u8, r as u8]);
                    }
                }
            }
        }
    }
    out
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn put_str(b: &mut [u8], at: usize, len: usize, s: &str) {
    let n = s.len().min(len - 1);
    b[at..at + len].fill(0);
    b[at..at + n].copy_from_slice(&s.as_bytes()[..n]);
}

fn write_pix(b: &mut [u8], f: Format) {
    b[8..208].fill(0);
    for (i, v) in [f.width, f.height, f.pixel, FIELD_NONE, f.line(), f.size(), COLORSPACE_SRGB, PIX_FMT_PRIV_MAGIC].iter().enumerate() {
        put32(b, 8 + i * 4, *v);
    }
}

impl Video {
    /// Whether the camera was unplugged: nothing more comes from it.
    pub fn gone(&self) -> bool {
        !camera::list().iter().any(|c| c.id == self.camera)
    }

    /// Takes the camera's new picture, if any, into the first queued
    /// buffer. Keeps the camera running.
    fn pump(&self, st: &mut State) {
        let Some((w, h, px, n)) = camera::latest(self.camera, st.last) else { return };
        st.last = n;
        let Some(i) = st.queued.pop_front() else { return };
        let data = convert(&px, w, h, st.format);
        let b = &mut st.buffers[i];
        if b.shm.write_at(0, &data).is_err() {
            st.queued.push_front(i);
            return;
        }
        b.bytes = data.len() as u32;
        b.queued = false;
        b.done = true;
        b.sequence = st.sequence;
        b.stamp_ns = crate::time::uptime_ns();
        st.sequence = st.sequence.wrapping_add(1);
        st.done.push_back(i);
    }

    /// Whether a buffer is ready to be taken (or a picture to be read).
    pub fn ready(&self) -> bool {
        let mut st = self.st.lock();
        if st.streaming {
            self.pump(&mut st);
            !st.done.is_empty()
        } else {
            st.reading.is_some() || camera::latest(self.camera, st.last).is_some()
        }
    }

    /// read(): the next picture, in the format set.
    pub fn read(&self, buf: &mut [u8], nonblocking: bool) -> i64 {
        loop {
            {
                let mut st = self.st.lock();
                if st.streaming {
                    return -err::EBUSY;
                }
                if st.reading.is_none() {
                    if let Some((w, h, px, n)) = camera::latest(self.camera, st.last) {
                        st.last = n;
                        let f = st.format;
                        st.reading = Some((convert(&px, w, h, f), 0));
                    }
                }
                if let Some((data, at)) = st.reading.as_mut() {
                    let n = buf.len().min(data.len() - *at);
                    buf[..n].copy_from_slice(&data[*at..*at + n]);
                    *at += n;
                    if *at >= data.len() {
                        st.reading = None;
                    }
                    return n as i64;
                }
            }
            if self.gone() {
                return -err::ENODEV;
            }
            if nonblocking {
                return -err::EAGAIN;
            }
            if let Some(e) = super::signal::interrupted() {
                return e;
            }
            crate::task::sleep_ms(10);
        }
    }

    /// The buffer an mmap at `off` maps: its memory.
    pub fn mmap_target(&self, off: u64, len: u64) -> Result<Arc<Shm>, i64> {
        let st = self.st.lock();
        let i = (off >> OFFSET_SHIFT) as usize;
        let b = st.buffers.get(i).ok_or(-err::EINVAL)?;
        if off & ((1 << OFFSET_SHIFT) - 1) != 0 || len > crate::mem::align_up(b.shm.size(), crate::mem::PAGE_SIZE) {
            return Err(-err::EINVAL);
        }
        Ok(b.shm.clone())
    }

    fn write_buffer(&self, b: &mut [u8], st: &State, i: usize) {
        let buf = &st.buffers[i];
        b.fill(0);
        put32(b, 0, i as u32);
        put32(b, 4, BUF_TYPE_VIDEO_CAPTURE);
        put32(b, 8, buf.bytes);
        let mut flags = BUF_FLAG_MAPPED | BUF_FLAG_TIMESTAMP_MONOTONIC;
        if buf.queued {
            flags |= BUF_FLAG_QUEUED;
        }
        if buf.done {
            flags |= BUF_FLAG_DONE;
        }
        put32(b, 12, flags);
        put32(b, 16, FIELD_NONE);
        b[24..32].copy_from_slice(&(buf.stamp_ns / 1_000_000_000).to_le_bytes());
        b[32..40].copy_from_slice(&(buf.stamp_ns / 1000 % 1_000_000).to_le_bytes());
        put32(b, 56, buf.sequence);
        put32(b, 60, MEMORY_MMAP);
        put32(b, 64, (i as u32) << OFFSET_SHIFT);
        put32(b, 72, buf.shm.size() as u32);
    }

    fn reqbufs(&self, b: &mut [u8]) -> i64 {
        if get32(b, 4) != BUF_TYPE_VIDEO_CAPTURE || get32(b, 8) != MEMORY_MMAP {
            return -err::EINVAL;
        }
        let mut st = self.st.lock();
        if st.streaming {
            return -err::EBUSY;
        }
        let count = get32(b, 0).min(MAX_BUFFERS);
        let count = if count == 0 { 0 } else { count.max(2) };
        let size = crate::mem::align_up(st.format.size() as u64, crate::mem::PAGE_SIZE);
        st.queued.clear();
        st.done.clear();
        st.buffers = (0..count)
            .map(|i| Buffer {
                shm: Shm::new(format!("/dev/video{} buffer {i}", self.index), size, 0),
                bytes: 0,
                queued: false,
                done: false,
                sequence: 0,
                stamp_ns: 0,
            })
            .collect();
        put32(b, 0, count);
        // Capabilities: MMAP buffers.
        put32(b, 12, 1);
        0
    }

    fn streamon(&self, on: bool) -> i64 {
        let mut st = self.st.lock();
        if on && st.buffers.is_empty() {
            return -err::EINVAL;
        }
        if on && !st.streaming {
            crate::debug!("v4l2", "video{}: streaming {}x{} {}", self.index, st.format.width, st.format.height, fourcc(st.format.pixel));
            // Only pictures from now on.
            if let Some((_, _, _, n)) = camera::latest(self.camera, 0) {
                st.last = n;
            }
        }
        if on != st.streaming {
            st.sequence = 0;
        }
        if !on {
            // Every buffer comes back to the program.
            st.queued.clear();
            st.done.clear();
            for b in st.buffers.iter_mut() {
                b.queued = false;
                b.done = false;
            }
        }
        st.streaming = on;
        0
    }

    fn dqbuf(&self, b: &mut [u8], nonblocking: bool) -> i64 {
        loop {
            {
                let mut st = self.st.lock();
                if !st.streaming {
                    return -err::EINVAL;
                }
                self.pump(&mut st);
                if let Some(i) = st.done.pop_front() {
                    st.buffers[i].done = false;
                    self.write_buffer(b, &st, i);
                    // write_buffer saw it not done any more: DONE is set
                    // on what DQBUF hands back.
                    put32(b, 12, get32(b, 12) | BUF_FLAG_DONE);
                    return 0;
                }
            }
            // With no buffer queued this waits too: another thread may
            // queue one, as Linux allows.
            if self.gone() {
                return -err::ENODEV;
            }
            if nonblocking {
                return -err::EAGAIN;
            }
            if let Some(e) = super::signal::interrupted() {
                return e;
            }
            crate::task::sleep_ms(5);
        }
    }
}

pub fn fourcc(v: u32) -> String {
    v.to_le_bytes().iter().map(|&c| if c.is_ascii_graphic() { c as char } else { '?' }).collect()
}

pub fn ioctl(v: &Video, req: u64, arg: u64, nonblocking: bool) -> i64 {
    let size = ((req >> 16) & 0x3fff) as u64;
    if (req >> 8) & 0xff != b'V' as u64 {
        return -err::ENOTTY;
    }
    let b = match user_bytes_mut(arg, size.max(4)) {
        Ok(b) => b,
        Err(e) => return e,
    };
    match req {
        nr::QUERYCAP => {
            b.fill(0);
            put_str(b, 0, 16, "justos");
            put_str(b, 16, 32, &v.name);
            put_str(b, 48, 32, &format!("usb-justos-{}", v.index));
            put32(b, 80, 0x0006_0000);
            let device = CAP_VIDEO_CAPTURE | CAP_STREAMING | CAP_READWRITE | CAP_EXT_PIX_FORMAT;
            put32(b, 84, device | CAP_DEVICE_CAPS);
            put32(b, 88, device);
            0
        }
        nr::ENUM_FMT => {
            let i = get32(b, 0) as usize;
            if get32(b, 4) != BUF_TYPE_VIDEO_CAPTURE || i >= FORMATS.len() {
                return -err::EINVAL;
            }
            b[8..].fill(0);
            put_str(b, 12, 32, FORMATS[i].1);
            put32(b, 44, FORMATS[i].0);
            0
        }
        nr::G_FMT => {
            if get32(b, 0) != BUF_TYPE_VIDEO_CAPTURE {
                return -err::EINVAL;
            }
            let f = v.st.lock().format;
            write_pix(b, f);
            0
        }
        nr::S_FMT | nr::TRY_FMT => {
            if get32(b, 0) != BUF_TYPE_VIDEO_CAPTURE {
                return -err::EINVAL;
            }
            let want = Format { width: get32(b, 8), height: get32(b, 12), pixel: get32(b, 16) };
            let f = nearest(v.native, want);
            if req == nr::S_FMT {
                let mut st = v.st.lock();
                if st.streaming || (!st.buffers.is_empty() && f != st.format) {
                    return -err::EBUSY;
                }
                st.format = f;
                st.reading = None;
            }
            write_pix(b, f);
            0
        }
        nr::REQBUFS => v.reqbufs(b),
        nr::QUERYBUF => {
            let st = v.st.lock();
            let i = get32(b, 0) as usize;
            if get32(b, 4) != BUF_TYPE_VIDEO_CAPTURE || i >= st.buffers.len() {
                return -err::EINVAL;
            }
            v.write_buffer(b, &st, i);
            0
        }
        nr::QBUF => {
            let mut st = v.st.lock();
            let i = get32(b, 0) as usize;
            if get32(b, 4) != BUF_TYPE_VIDEO_CAPTURE || get32(b, 60) != MEMORY_MMAP || i >= st.buffers.len() || st.buffers[i].queued {
                return -err::EINVAL;
            }
            st.buffers[i].queued = true;
            st.buffers[i].done = false;
            st.done.retain(|&d| d != i);
            st.queued.push_back(i);
            v.write_buffer(b, &st, i);
            0
        }
        nr::DQBUF => v.dqbuf(b, nonblocking),
        nr::STREAMON | nr::STREAMOFF => {
            if get32(b, 0) != BUF_TYPE_VIDEO_CAPTURE {
                return -err::EINVAL;
            }
            v.streamon(req == nr::STREAMON)
        }
        nr::G_PARM | nr::S_PARM => {
            if get32(b, 0) != BUF_TYPE_VIDEO_CAPTURE {
                return -err::EINVAL;
            }
            b[4..].fill(0);
            put32(b, 4, CAP_TIMEPERFRAME);
            put32(b, 12, 1);
            put32(b, 16, 30);
            put32(b, 24, 2);
            0
        }
        nr::ENUMINPUT => {
            if get32(b, 0) != 0 {
                return -err::EINVAL;
            }
            b[4..].fill(0);
            put_str(b, 4, 32, "Camera");
            // V4L2_INPUT_TYPE_CAMERA.
            put32(b, 36, 2);
            0
        }
        nr::G_INPUT => {
            put32(b, 0, 0);
            0
        }
        nr::S_INPUT => {
            if get32(b, 0) == 0 {
                0
            } else {
                -err::EINVAL
            }
        }
        nr::ENUM_FRAMESIZES => {
            let (i, pixel) = (get32(b, 0) as usize, get32(b, 4));
            let all = sizes(v.native);
            if !FORMATS.iter().any(|f| f.0 == pixel) || i >= all.len() {
                return -err::EINVAL;
            }
            b[8..].fill(0);
            // V4L2_FRMSIZE_TYPE_DISCRETE.
            put32(b, 8, 1);
            put32(b, 12, all[i].0);
            put32(b, 16, all[i].1);
            0
        }
        nr::ENUM_FRAMEINTERVALS => {
            let (i, pixel, w, h) = (get32(b, 0), get32(b, 4), get32(b, 8), get32(b, 12));
            if i != 0 || !FORMATS.iter().any(|f| f.0 == pixel) || !sizes(v.native).contains(&(w, h)) {
                return -err::EINVAL;
            }
            b[16..].fill(0);
            // V4L2_FRMIVAL_TYPE_DISCRETE, 1/30 s.
            put32(b, 16, 1);
            put32(b, 20, 1);
            put32(b, 24, 30);
            0
        }
        // No controls, crop, standards or audio: what a simple camera says.
        nr::QUERYCTRL | nr::G_CTRL | nr::S_CTRL | nr::QUERY_EXT_CTRL | nr::G_EXT_CTRLS | nr::S_EXT_CTRLS | nr::TRY_EXT_CTRLS | nr::QUERYMENU => -err::EINVAL,
        nr::CROPCAP | nr::G_SELECTION | nr::S_SELECTION | nr::ENUMAUDIO | nr::G_AUDIO => -err::EINVAL,
        nr::ENUMSTD | nr::G_STD | nr::S_STD => -err::ENOTTY,
        _ => -err::ENOTTY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let f = Format { width: 160, height: 120, pixel: YUYV };
        assert_eq!((f.line(), f.size()), (320, 38400));
        // Odd sizes: a line is as long as what convert() writes.
        for pixel in [YUYV, YU12, RGB3, BGR3] {
            let f = Format { width: 3, height: 3, pixel };
            assert_eq!(convert(&[0; 9], 3, 3, f).len(), f.size() as usize);
        }
        let f = Format { width: 160, height: 120, pixel: YU12 };
        assert_eq!(f.size(), 160 * 120 * 3 / 2);
        assert_eq!(nearest((160, 120), Format { width: 640, height: 480, pixel: RGB3 }), Format { width: 640, height: 480, pixel: RGB3 });
        assert_eq!(nearest((160, 120), Format { width: 100, height: 100, pixel: 0 }), Format { width: 160, height: 120, pixel: YUYV });
        assert_eq!(nearest((160, 120), Format { width: 500, height: 400, pixel: BGR3 }).width, 640);
    }

    #[test]
    fn colours() {
        let px = [0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF];
        let rgb = convert(&px, 4, 1, Format { width: 4, height: 1, pixel: RGB3 });
        assert_eq!(rgb, [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        let yuyv = convert(&px, 4, 1, Format { width: 2, height: 1, pixel: YUYV });
        // Scaled to two: red and blue.
        assert_eq!((yuyv[0], yuyv[2]), (82, 41));
    }
}
