//! Touchpads, as Windows' precision touchpads work: the device reports
//! where each finger is, and the computer decides what that means.
//!
//! * One finger moves the pointer, faster the faster it moves.
//! * A tap is a click; a tap with two fingers the right button, with
//!   three the middle one. Tap, then touch again and move: drag.
//! * Two fingers scroll — the page follows the fingers.
//! * Three (or four) fingers swipe: how far they went goes to the desktop,
//!   which follows them (another desktop beside, the overview above).
//! * Pressing a clickpad: the left button, or the right one with two
//!   fingers or in the bottom right corner.
//! * Palms (contacts the device does not trust) are left out.

use alloc::vec::Vec;
use justdk::hid::{
    self, Field, FEATURE, INPUT, PAGE_BUTTON, PAGE_DESKTOP, PAGE_DIGITIZER, USAGE_CONFIDENCE, USAGE_CONTACT_COUNT, USAGE_CONTACT_ID,
    USAGE_INPUT_MODE, USAGE_SCAN_TIME, USAGE_TIP_SWITCH, USAGE_TOUCH_PAD, USAGE_X, USAGE_Y,
};

/// One finger's fields in the input report.
#[derive(Clone, Copy, Debug)]
struct Slot {
    tip: At,
    confidence: Option<At>,
    id: Option<At>,
    x: At,
    y: At,
}

/// A value in a report: its field and index in the field.
type At = (usize, u32);

/// Where (page, usage) is among the fields that pass `keep`.
fn locate(fields: &[Field], page: u16, usage: u16, keep: impl Fn(&Field) -> bool) -> Option<At> {
    fields.iter().enumerate().filter(|(_, f)| f.variable && keep(f)).find_map(|(k, f)| {
        (0..f.count as u32).find(|&i| f.usage(i) == (page, usage) && !f.constant).map(|i| (k, i))
    })
}

/// An axis: its logical range and size in micrometres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    pub min: i32,
    pub max: i32,
    pub size_um: i32,
}

impl Axis {
    fn of(f: &Field) -> Axis {
        let (min, max) = (f.logical_min, f.logical_max.max(f.logical_min + 1));
        // Physical size in the field's unit: centimetres (0x11) or inches
        // (0x13), times 10^exponent.
        let span = (f.physical_max - f.physical_min) as i64;
        let mut um = match f.unit & 0xFF {
            0x11 => span * 10_000,
            0x13 => span * 25_400,
            _ => 0,
        };
        let mut e = f.unit_exponent as i32;
        while e < 0 && um != 0 {
            um /= 10;
            e += 1;
        }
        while e > 0 && um != 0 {
            um *= 10;
            e -= 1;
        }
        // No usable size: assume a touchpad of 100 × 60 mm's density
        // (about 40 dots per mm, what most have).
        if um <= 0 || um > 1_000_000 {
            um = (max - min) as i64 * 25;
        }
        Axis { min, max, size_um: um as i32 }
    }

    /// A logical value in micrometres from the edge.
    pub fn um(&self, v: i32) -> i32 {
        ((v.clamp(self.min, self.max) - self.min) as i64 * self.size_um as i64 / (self.max - self.min) as i64) as i32
    }
}

/// Where a touchpad puts things in its reports.
#[derive(Clone, Debug)]
pub struct Layout {
    fields: Vec<Field>,
    slots: Vec<Slot>,
    /// The input report's id (0 without ids).
    pub report_id: u8,
    count: Option<At>,
    scan_time: Option<At>,
    button: Option<At>,
    pub x: Axis,
    pub y: Axis,
    /// The feature that switches the device to touchpad mode: (report id,
    /// report length, field).
    mode: Option<(u8, usize, At)>,
}

/// Value of the input mode feature for touchpad reports.
pub const MODE_TOUCHPAD: i32 = 3;

impl Layout {
    /// The touchpad in a report descriptor, if it has one.
    pub fn find(fields: Vec<Field>) -> Option<Layout> {
        let app = (PAGE_DIGITIZER as u32) << 16 | USAGE_TOUCH_PAD as u32;
        let ours = |f: &Field| f.kind == INPUT && f.app == app;
        let x_at = locate(&fields, PAGE_DESKTOP, USAGE_X, ours)?;
        let report_id = fields[x_at.0].report_id;
        let ours = |f: &Field| f.kind == INPUT && f.app == app && f.report_id == report_id;
        let mut collections: Vec<u16> = Vec::new();
        for (k, f) in fields.iter().enumerate() {
            if ours(f) && locate(&fields[k..k + 1], PAGE_DIGITIZER, USAGE_TIP_SWITCH, |_| true).is_some() && !collections.contains(&f.collection) {
                collections.push(f.collection);
            }
        }
        let mut slots = Vec::new();
        for c in collections {
            let find = |p, u| locate(&fields, p, u, |f| ours(f) && f.collection == c);
            let (Some(tip), Some(x), Some(y)) = (find(PAGE_DIGITIZER, USAGE_TIP_SWITCH), find(PAGE_DESKTOP, USAGE_X), find(PAGE_DESKTOP, USAGE_Y))
            else {
                continue;
            };
            slots.push(Slot { tip, confidence: find(PAGE_DIGITIZER, USAGE_CONFIDENCE), id: find(PAGE_DIGITIZER, USAGE_CONTACT_ID), x, y });
        }
        if slots.is_empty() {
            return None;
        }
        let one = |p, u| locate(&fields, p, u, ours);
        let count = one(PAGE_DIGITIZER, USAGE_CONTACT_COUNT);
        let scan_time = one(PAGE_DIGITIZER, USAGE_SCAN_TIME);
        let button = one(PAGE_BUTTON, 1);
        let mode = locate(&fields, PAGE_DIGITIZER, USAGE_INPUT_MODE, |f| f.kind == FEATURE).map(|at| {
            let id = fields[at.0].report_id;
            (id, hid::report_len(&fields, FEATURE, id), at)
        });
        let x = Axis::of(&fields[slots[0].x.0]);
        let y = Axis::of(&fields[slots[0].y.0]);
        Some(Layout { fields, slots, report_id, count, scan_time, button, x, y, mode })
    }

    /// The SET_REPORT (feature) that puts the device in touchpad mode:
    /// (report id, report without id).
    pub fn touchpad_mode(&self) -> Option<(u8, Vec<u8>)> {
        let (id, len, field) = self.mode?;
        let mut r = alloc::vec![0u8; len];
        self.fields[field.0].set_value(&mut r, field.1, MODE_TOUCHPAD).then_some((id, r))
    }

    /// Fields of the whole descriptor.
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }
}

/// A finger on the pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub id: u32,
    /// Micrometres from the left and top edges.
    pub x: i32,
    pub y: i32,
    /// The device thinks it is a finger (not a palm).
    pub confident: bool,
}

/// Everything on the pad at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub contacts: Vec<Contact>,
    pub button: bool,
    /// The device's scan time (units of 100 µs), when it gives one.
    pub scan_time: Option<u32>,
}

/// Puts frames together from reports: a device with more fingers down
/// than one report holds sends them over several reports ("hybrid mode":
/// the first says how many, the others zero), as many slots each as the
/// report has, the fingers just lifted among them.
#[derive(Default)]
pub struct Assembler {
    pending: Frame,
    expected: usize,
    seen: usize,
    last_scan: Option<u32>,
}

impl Assembler {
    /// One input report (without its id). Returns a frame when one is
    /// complete; `None` while more reports must follow, and when the
    /// report repeats the previous frame (same scan time: the device was
    /// read with nothing new to say).
    pub fn feed(&mut self, layout: &Layout, report: &[u8]) -> Option<Frame> {
        let f = &layout.fields;
        let get = |(k, i): At| f[k].value(report, i);
        let count = layout.count.and_then(get).map(|c| c.max(0) as usize);
        let scan = layout.scan_time.and_then(get).map(|v| v as u32);
        let continuation = count == Some(0) && self.expected > self.seen;
        if continuation && scan.is_some() && scan != self.pending.scan_time {
            // Not the rest of the frame begun: drop that one.
            self.expected = 0;
            self.seen = 0;
        }
        if !(continuation && self.expected > 0) {
            if scan.is_some() && scan == self.last_scan {
                return None;
            }
            self.pending = Frame { contacts: Vec::new(), button: layout.button.and_then(get).unwrap_or(0) != 0, scan_time: scan };
            self.expected = count.unwrap_or(layout.slots.len());
            self.seen = 0;
        }
        let take = layout.slots.len().min(self.expected - self.seen);
        for s in &layout.slots[..take] {
            if get(s.tip).unwrap_or(0) == 0 {
                continue;
            }
            let id = s.id.and_then(get).unwrap_or(self.pending.contacts.len() as i32) as u32;
            let confident = s.confidence.and_then(get).unwrap_or(1) != 0;
            let (Some(x), Some(y)) = (get(s.x), get(s.y)) else { continue };
            if !self.pending.contacts.iter().any(|c| c.id == id) {
                self.pending.contacts.push(Contact { id, x: layout.x.um(x), y: layout.y.um(y), confident });
            }
        }
        self.seen += take;
        if self.seen < self.expected {
            return None;
        }
        self.last_scan = scan;
        self.expected = 0;
        self.seen = 0;
        Some(core::mem::take(&mut self.pending))
    }
}

/// What the touchpad does to the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Pointer motion in pixels.
    Move(i32, i32),
    /// Button 0 (left), 1 (right), 2 (middle) pressed or released.
    Button(u8, bool),
    /// Wheel notches; positive scrolls down.
    Wheel(i32),
    /// Horizontal wheel notches; positive scrolls right.
    HWheel(i32),
    /// Three or more fingers moved this far (µm) since the swipe began.
    Swipe(i32, i32),
    /// The swipe's fingers lifted.
    SwipeEnd,
}

/// Longest touch that is still a tap.
pub const TAP_MS: u64 = 180;
/// How far a tap may move, in µm.
pub const TAP_MOVE_UM: i32 = 1500;
/// How long after a tap a touch makes it a drag (and the click waits).
pub const DRAG_MS: u64 = 200;
/// Finger travel per wheel notch, in µm.
pub const SCROLL_UM: i32 = 2500;
/// How far three fingers go before they are a swipe, in µm.
pub const SWIPE_UM: i32 = 2000;
/// How many times longer along one axis a scroll is to stay on it.
pub const AXIS_RATIO: i32 = 2;
/// Fingers do not lift together: after a scroll the last one moves the
/// pointer only after this long.
pub const SETTLE_MS: u64 = 100;

/// The gesture recognizer.
pub struct Gestures {
    last: Vec<Contact>,
    last_ms: u64,
    /// The touch now on the pad: when it began, the most fingers it had,
    /// how far it went.
    touch_start: Option<u64>,
    touch_fingers: usize,
    touch_travel: i32,
    /// A tap that left the left button down until [`DRAG_MS`] passes.
    tap_up_at: Option<u64>,
    /// Dragging: the button stays down until the finger lifts.
    dragging: bool,
    /// The physical button and which one it pressed.
    clicked: Option<u8>,
    /// Remainders, in 1/256 px and µm.
    rem_x: i32,
    rem_y: i32,
    rem_scroll: i32,
    rem_hscroll: i32,
    /// The way of the scroll under way: (sideways, up and down) travel in µm.
    scroll_travel: (i32, i32),
    /// After a scroll, until when a finger that stays down moves nothing.
    settle_until: u64,
    /// Whether the touch scrolled (it is then no tap).
    scrolled: bool,
    /// Three fingers' travel (µm) since they touched, and whether that is
    /// a swipe yet.
    swipe: (i32, i32),
    swiping: bool,
    pub size: (i32, i32),
}

impl Gestures {
    /// `size`: the pad's width and height in µm (for the corner).
    pub fn new(size: (i32, i32)) -> Gestures {
        Gestures {
            last: Vec::new(),
            last_ms: 0,
            touch_start: None,
            touch_fingers: 0,
            touch_travel: 0,
            tap_up_at: None,
            dragging: false,
            clicked: None,
            rem_x: 0,
            rem_y: 0,
            rem_scroll: 0,
            rem_hscroll: 0,
            scroll_travel: (0, 0),
            settle_until: 0,
            scrolled: false,
            swipe: (0, 0),
            swiping: false,
            size,
        }
    }

    /// Time passes with no frame: a tap's click ends.
    pub fn tick(&mut self, now: u64, out: &mut Vec<Event>) {
        if let Some(t) = self.tap_up_at {
            if now >= t && !self.dragging {
                self.tap_up_at = None;
                out.push(Event::Button(0, false));
            }
        }
    }

    /// One frame at `now` ms.
    pub fn frame(&mut self, frame: &Frame, now: u64, out: &mut Vec<Event>) {
        self.tick(now, out);
        let fingers: Vec<Contact> = frame.contacts.iter().copied().filter(|c| c.confident).collect();
        let dt = now.saturating_sub(self.last_ms).clamp(1, 100);

        // The physical button.
        if frame.button && self.clicked.is_none() {
            let corner = fingers.len() == 1 && fingers[0].x > self.size.0 / 2 && fingers[0].y > self.size.1 * 4 / 5;
            let b = if fingers.len() >= 2 || corner { 1 } else { 0 };
            if b == 0 && (self.tap_up_at.is_some() || self.dragging) {
                // The tap's button is the same one: let go of it first.
                out.push(Event::Button(0, false));
                self.tap_up_at = None;
                self.dragging = false;
            }
            out.push(Event::Button(b, true));
            self.clicked = Some(b);
            self.scrolled = true; // no tap either
        } else if !frame.button {
            if let Some(b) = self.clicked.take() {
                out.push(Event::Button(b, false));
            }
        }

        // A touch begins and ends.
        if !fingers.is_empty() && self.touch_start.is_none() {
            self.touch_start = Some(now);
            self.touch_fingers = 0;
            self.touch_travel = 0;
            self.scrolled = self.clicked.is_some();
            self.rem_scroll = 0;
            self.rem_hscroll = 0;
            self.scroll_travel = (0, 0);
            self.settle_until = 0;
            self.swipe = (0, 0);
            self.swiping = false;
            if self.tap_up_at.take().is_some() {
                // Touched again right after a tap: drag (or a double tap).
                self.dragging = true;
            }
        }
        self.touch_fingers = self.touch_fingers.max(fingers.len());
        if self.dragging && fingers.len() >= 2 && self.clicked.is_none() && self.touch_travel <= TAP_MOVE_UM {
            // A second finger before the first went anywhere: a tap, then a
            // scroll or a two-finger tap, not a drag.
            self.dragging = false;
            out.push(Event::Button(0, false));
        }

        // Motion of the fingers that were down before, too.
        let moved: Vec<(i32, i32)> =
            fingers.iter().filter_map(|c| self.last.iter().find(|l| l.id == c.id && l.confident).map(|l| (c.x - l.x, c.y - l.y))).collect();
        let pointer_fingers = if self.clicked.is_some() || self.dragging { 1 } else { fingers.len() };
        if (fingers.len() >= 3 || self.swiping) && self.clicked.is_none() && !self.dragging {
            // Three fingers: a swipe, once they went far enough; it lasts
            // until they all lift, even if one leaves first.
            if !moved.is_empty() {
                let dx = moved.iter().map(|m| m.0).sum::<i32>() / moved.len() as i32;
                let dy = moved.iter().map(|m| m.1).sum::<i32>() / moved.len() as i32;
                self.touch_travel += dx.abs() + dy.abs();
                self.swipe.0 += dx;
                self.swipe.1 += dy;
                if !self.swiping && self.swipe.0.abs().max(self.swipe.1.abs()) >= SWIPE_UM {
                    self.swiping = true;
                    self.scrolled = true;
                }
                if self.swiping && (dx != 0 || dy != 0) {
                    out.push(Event::Swipe(self.swipe.0, self.swipe.1));
                }
            }
        } else if fingers.len() >= 2 && self.clicked.is_none() && !self.dragging {
            // Scrolling with two (or more) fingers: their average.
            if !moved.is_empty() {
                let dy = moved.iter().map(|m| m.1).sum::<i32>() / moved.len() as i32;
                let dx = moved.iter().map(|m| m.0).sum::<i32>() / moved.len() as i32;
                self.touch_travel += dx.abs() + dy.abs();
                self.settle_until = now + SETTLE_MS;
                self.scroll_travel.0 = self.scroll_travel.0.saturating_add(dx.abs());
                self.scroll_travel.1 = self.scroll_travel.1.saturating_add(dy.abs());
                // A scroll mostly along one axis stays on it: fingers never
                // go perfectly straight.
                let (sx, sy) = self.scroll_travel;
                let (dx, dy) = if sy >= sx.saturating_mul(AXIS_RATIO) {
                    self.rem_hscroll = 0;
                    (0, dy)
                } else if sx >= sy.saturating_mul(AXIS_RATIO) {
                    self.rem_scroll = 0;
                    (dx, 0)
                } else {
                    (dx, dy)
                };
                // The content follows the fingers: down shows what is above.
                self.rem_scroll -= dy;
                let notches = self.rem_scroll / SCROLL_UM;
                if notches != 0 {
                    self.rem_scroll -= notches * SCROLL_UM;
                    self.scrolled = true;
                    out.push(Event::Wheel(notches));
                }
                // Sideways too: fingers moving left show what is right.
                self.rem_hscroll -= dx;
                let cols = self.rem_hscroll / SCROLL_UM;
                if cols != 0 {
                    self.rem_hscroll -= cols * SCROLL_UM;
                    self.scrolled = true;
                    out.push(Event::HWheel(cols));
                }
            }
        } else if pointer_fingers >= 1 && !moved.is_empty() && (now >= self.settle_until || self.clicked.is_some()) {
            // The pointer follows the finger that moved most (with the
            // button pressed, the other one rests on it).
            let (dx, dy) = *moved.iter().max_by_key(|m| m.0.abs() + m.1.abs()).unwrap();
            self.touch_travel += dx.abs() + dy.abs();
            if self.touch_travel > TAP_MOVE_UM || self.clicked.is_some() || self.dragging {
                let (px, py) = self.pixels(dx, dy, dt);
                if px != 0 || py != 0 {
                    out.push(Event::Move(px, py));
                }
            }
        }

        if fingers.is_empty() {
            if self.swiping {
                self.swiping = false;
                out.push(Event::SwipeEnd);
            }
            if let Some(start) = self.touch_start.take() {
                let tap = now.saturating_sub(start) <= TAP_MS && self.touch_travel <= TAP_MOVE_UM && !self.scrolled;
                if self.dragging {
                    self.dragging = false;
                    out.push(Event::Button(0, false));
                    if tap {
                        // A double tap: the second click.
                        out.push(Event::Button(0, true));
                        out.push(Event::Button(0, false));
                    }
                } else if tap {
                    match self.touch_fingers {
                        1 => {
                            out.push(Event::Button(0, true));
                            self.tap_up_at = Some(now + DRAG_MS);
                        }
                        2 => {
                            out.push(Event::Button(1, true));
                            out.push(Event::Button(1, false));
                        }
                        _ => {
                            out.push(Event::Button(2, true));
                            out.push(Event::Button(2, false));
                        }
                    }
                }
            }
            self.rem_x = 0;
            self.rem_y = 0;
        }
        self.last = fingers;
        self.last_ms = now;
    }

    /// Finger motion (µm in `dt` ms) to pointer pixels: from 5 px per mm
    /// when slow up to 25 px per mm when fast, as Windows' curve rises.
    fn pixels(&mut self, dx: i32, dy: i32, dt: u64) -> (i32, i32) {
        let dist = isqrt((dx as i64 * dx as i64 + dy as i64 * dy as i64) as u64) as i64;
        // Speed in mm/s: µm per ms.
        let speed = dist / dt as i64;
        // Gain in 1/256 px per µm: (5 + 0.03 v) px/mm, at most 25.
        let gain = (5 * 256 + speed * 256 * 3 / 100).min(25 * 256);
        let fx = dx as i64 * gain / 1000 + self.rem_x as i64;
        let fy = dy as i64 * gain / 1000 + self.rem_y as i64;
        let (px, py) = (fx / 256, fy / 256);
        self.rem_x = (fx - px * 256) as i32;
        self.rem_y = (fy - py * 256) as i32;
        (px as i32, py as i32)
    }
}

fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    // Newton's method.
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}
