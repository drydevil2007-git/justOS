//! Input: keyboard and pointer events from drivers, characters from the
//! serial console, turned into a queue of [`Key`]s for the console.

use super::keymap::{self, Layout};
use crate::sync::IrqLock;
use crate::task::WaitQueue;
use alloc::collections::VecDeque;
use justdk::{INPUT_BUTTON, INPUT_KEY, INPUT_REL, KEY_RELEASED};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    F(u8),
    /// Print Screen: a picture of the screen.
    PrintScreen,
    /// Ctrl and Shift with L: lock the computer.
    Lock,
    /// The logo key with Tab: all the windows and desktops at a glance.
    Overview,
    /// The logo key with Ctrl and Left or Right: the desktop beside.
    PrevDesktop,
    NextDesktop,
    /// The sound keys of a keyboard: louder, softer, off and on.
    VolumeUp,
    VolumeDown,
    Mute,
    /// The media keys (and the buttons of Bluetooth headphones): play or
    /// pause, the next song, the one before.
    PlayPause,
    NextTrack,
    PrevTrack,
    /// The logo key pressed and released alone (no other key or click in
    /// between): the bar comes up over a full-screen window.
    Super,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// A swipe of three fingers on a touchpad, as the desktop follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swipe {
    /// The fingers went this far (µm, right and down positive) since
    /// they began.
    Move(i32, i32),
    /// They lifted.
    End,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    pub buttons: u8,
    pub wheel: i32,
    /// The horizontal wheel, counting up to the right.
    pub hwheel: i32,
    /// The position is absolute (a tablet), not a sum of movements.
    pub absolute: bool,
    /// The last touch came from a finger or a pen on the screen (not a
    /// mouse): a long touch is the right button.
    pub touch: bool,
}

struct State {
    layout: Layout,
    lshift: bool,
    rshift: bool,
    lctrl: bool,
    rctrl: bool,
    alt: bool,
    altgr: bool,
    /// The logo key (left or right).
    logo: bool,
    /// Whether the logo key went down and up alone.
    super_key: justshell::wm::SuperKey,
    caps: bool,
    queue: VecDeque<KeyEvent>,
    /// While the graphical interface runs, keyboard keys go here; it passes
    /// them on (with [`inject`]) to the focused terminal.
    capture: bool,
    /// With each key, whether the logo key was held (a system shortcut:
    /// Just+Q, Just+W...).
    gui_queue: VecDeque<(KeyEvent, bool)>,
    /// When the logo key went down (uptime in ms), 0 while it is up, and
    /// whether another key or a click came while it was held.
    logo_since: u64,
    logo_used: bool,
    pointer: Pointer,
    pointer_seen: bool,
    /// Button presses and releases in order (button, down, x, y), so a quick
    /// click is not lost between two looks at the pointer.
    clicks: VecDeque<(u8, bool, i32, i32)>,
    /// A touchpad's swipe of three fingers: how far it went (µm), and what
    /// the interface has yet to see of it.
    swipe: (i32, i32),
    swipes: VecDeque<Swipe>,
    serial: [u8; 8],
    serial_len: usize,
    /// The queue filled up with serial input: the console stopped reading
    /// the chip (the sender waits) until the reader takes keys.
    serial_held: bool,
}

static STATE: IrqLock<State> = IrqLock::new(State {
    layout: Layout::Us,
    lshift: false,
    rshift: false,
    lctrl: false,
    rctrl: false,
    alt: false,
    altgr: false,
    logo: false,
    super_key: justshell::wm::SuperKey::new(),
    caps: false,
    queue: VecDeque::new(),
    capture: false,
    gui_queue: VecDeque::new(),
    logo_since: 0,
    logo_used: false,
    pointer: Pointer { x: 0, y: 0, buttons: 0, wheel: 0, hwheel: 0, absolute: false, touch: false },
    pointer_seen: false,
    clicks: VecDeque::new(),
    swipe: (0, 0),
    swipes: VecDeque::new(),
    serial: [0; 8],
    serial_len: 0,
    serial_held: false,
});

static WAITERS: WaitQueue = WaitQueue::new();

/// Set by every event of the pointer and the keyboard (and by windows with
/// a new picture): the graphical interface's loop rests on it while
/// nothing moves.
static GUI_WAKE: crate::task::Event = crate::task::Event::new();

/// Wakes the graphical interface's loop.
pub fn wake_gui() {
    GUI_WAKE.signal();
}

/// Set by [`wake_gui_soon`], taken by the timer interrupt.
static GUI_SOON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Wakes the graphical interface's loop at the next timer tick (within a
/// millisecond): one atomic store, no lock, so it can be called from
/// anywhere, with any lock held (the terminal's text, a window opened by
/// another thread, a request to the interface).
pub fn wake_gui_soon() {
    GUI_SOON.store(true, core::sync::atomic::Ordering::Release);
}

/// From the timer interrupt of the first processor.
pub fn tick() {
    if GUI_SOON.load(core::sync::atomic::Ordering::Relaxed) && GUI_SOON.swap(false, core::sync::atomic::Ordering::AcqRel) {
        GUI_WAKE.signal();
    }
}

/// Waits at most `ms` for input or another [`wake_gui`]; whether it came.
pub fn wait_gui(ms: u64) -> bool {
    GUI_WAKE.wait(Some(ms))
}

const QUEUE_MAX: usize = 256;

fn push(s: &mut State, ev: KeyEvent) {
    if s.queue.len() < QUEUE_MAX {
        s.queue.push_back(ev);
    }
}

/// The modifier keys held now: (ctrl, alt, shift).
pub fn mods() -> (bool, bool, bool) {
    let s = STATE.lock();
    (s.lctrl || s.rctrl, s.alt || s.altgr, s.lshift || s.rshift)
}

/// A key event from a driver (HID usage, press/release/repeat).
fn key(usage: u32, value: i32) {
    let pressed = value != KEY_RELEASED;
    let usage = usage as u8;
    {
        let mut s = STATE.lock();
        match usage {
            0xE0 => s.lctrl = pressed,
            0xE4 => s.rctrl = pressed,
            0xE1 => s.lshift = pressed,
            0xE5 => s.rshift = pressed,
            0xE2 => s.alt = pressed,
            0xE6 => s.altgr = pressed,
            0xE3 | 0xE7 => {
                if pressed && !s.logo {
                    s.logo_since = crate::time::uptime_ms().max(1);
                    s.logo_used = false;
                } else if !pressed {
                    s.logo_since = 0;
                }
                s.logo = pressed;
            }
            0x39 if value == justdk::KEY_PRESSED => s.caps = !s.caps,
            _ => {}
        }
        // Alt+Shift cycles the keyboard layout. It lives here, below the
        // GUI capture queue, so it also works in first-time setup and on
        // the login screen: choosing Persian there can no longer lock the
        // user out of Latin letters for a username, password or command.
        // Left Alt only, so AltGr+Shift still types the layouts' symbols,
        // and not with Ctrl or the logo key, which belong to other
        // shortcuts (Ctrl+Alt+Shift+arrows moves windows). Only the press
        // that completes the pair counts, so holding it does not spin.
        if value == justdk::KEY_PRESSED && !s.logo && !s.lctrl && !s.rctrl {
            let completes = (usage == 0xE2 && (s.lshift || s.rshift)) || (matches!(usage, 0xE1 | 0xE5) && s.alt);
            if completes {
                s.layout = s.layout.next();
            }
        }
        let alone = s.super_key.key(matches!(usage, 0xE3 | 0xE7), pressed);
        if alone && s.capture && s.gui_queue.len() < QUEUE_MAX {
            let ev = KeyEvent { key: Key::Super, ctrl: false, alt: false, shift: false };
            s.gui_queue.push_back((ev, false));
        }
        if pressed && s.logo && !matches!(usage, 0xE3 | 0xE7) {
            s.logo_used = true;
        }
        if !pressed || (0xE0..=0xE7).contains(&usage) {
            return;
        }
        let shift = s.lshift || s.rshift;
        let ctrl = s.lctrl || s.rctrl;
        let key = match usage {
            0x28 | 0x58 => Some(Key::Enter),
            0x29 => Some(Key::Escape),
            0x2A => Some(Key::Backspace),
            0x2B if s.logo => Some(Key::Overview),
            0x2B => Some(Key::Tab),
            0x50 if s.logo && ctrl => Some(Key::PrevDesktop),
            0x4F if s.logo && ctrl => Some(Key::NextDesktop),
            0x3A..=0x45 => Some(Key::F(usage - 0x3A + 1)),
            0x46 => Some(Key::PrintScreen),
            // L, wherever the layout puts it. Not the logo key with L: in a
            // virtual machine on Windows the host takes that for itself and
            // the guest never sees the logo key come up again, so that every
            // L after it locked the screen.
            0x0F if ctrl && shift => Some(Key::Lock),
            0x49 => Some(Key::Insert),
            0x4A => Some(Key::Home),
            0x4B => Some(Key::PageUp),
            0x4C => Some(Key::Delete),
            0x4D => Some(Key::End),
            0x4E => Some(Key::PageDown),
            0x4F => Some(Key::Right),
            0x50 => Some(Key::Left),
            0x51 => Some(Key::Down),
            0x52 => Some(Key::Up),
            0x7F => Some(Key::Mute),
            0x80 => Some(Key::VolumeUp),
            0x81 => Some(Key::VolumeDown),
            _ => keymap::translate(s.layout, usage, shift, s.altgr, s.caps).map(Key::Char),
        };
        if s.capture {
            if let Some(key) = key {
                let ev = KeyEvent { key, ctrl, alt: s.alt, shift };
                if s.gui_queue.len() < QUEUE_MAX {
                    let logo = s.logo;
                    s.gui_queue.push_back((ev, logo));
                }
            }
            return;
        }
        if key == Some(Key::Char('c')) && ctrl && crate::user::interrupt_foreground() {
            return; // Ctrl+C stops the running program
        }
        if key == Some(Key::Char('z')) && ctrl && crate::user::suspend_foreground() {
            return; // Ctrl+Z suspends it (a Linux program)
        }
        if let Some(key) = key {
            let ev = KeyEvent { key, ctrl, alt: s.alt, shift };
            push(&mut s, ev);
        }
    }
    WAITERS.notify_all();
}

/// A key from elsewhere (a phone with JustOS Connect): to the interface
/// when it has the keyboard, to the console otherwise.
pub fn remote_key(ev: KeyEvent) {
    {
        let mut s = STATE.lock();
        if s.capture {
            if s.gui_queue.len() < QUEUE_MAX {
                s.gui_queue.push_back((ev, false));
            }
        } else {
            push(&mut s, ev);
        }
    }
    WAITERS.notify_all();
    GUI_WAKE.signal();
}

/// An event reported by a driver through the ABI.
pub fn driver_event(_device: u32, kind: u32, code: u32, value: i32) {
    match kind {
        INPUT_KEY => key(code, value),
        INPUT_REL => {
            let mut s = STATE.lock();
            s.pointer_seen = true;
            // A mouse moved: the pointer is no finger any more.
            s.pointer.touch = false;
            match code {
                justdk::AXIS_X => s.pointer.x = s.pointer.x.saturating_add(value),
                justdk::AXIS_Y => s.pointer.y = s.pointer.y.saturating_add(value),
                justdk::AXIS_WHEEL => s.pointer.wheel = s.pointer.wheel.saturating_add(value),
                justdk::AXIS_HWHEEL => s.pointer.hwheel = s.pointer.hwheel.saturating_add(value),
                _ => {}
            }
        }
        justdk::INPUT_ABS if code == justdk::AXIS_TOUCH => {
            let mut s = STATE.lock();
            s.pointer_seen = true;
            s.pointer.touch = true;
        }
        justdk::INPUT_ABS => {
            // Absolute positions are scaled to the screen.
            let full = justdk::ABS_MAX as i64 + 1;
            let (w, h) = crate::console::pixel_size().map(|(w, h)| (w as i64, h as i64)).unwrap_or((full, full));
            let v = value.clamp(0, justdk::ABS_MAX) as i64;
            let mut s = STATE.lock();
            s.pointer_seen = true;
            s.pointer.absolute = true;
            match code {
                justdk::AXIS_X => s.pointer.x = (v * w / full) as i32,
                justdk::AXIS_Y => s.pointer.y = (v * h / full) as i32,
                _ => {}
            }
        }
        justdk::INPUT_GESTURE => {
            let mut s = STATE.lock();
            match code {
                justdk::GESTURE_X => s.swipe.0 = value,
                // The motion is whole with its second half.
                justdk::GESTURE_Y => {
                    s.swipe.1 = value;
                    let at = Swipe::Move(s.swipe.0, s.swipe.1);
                    push_swipe(&mut s, at);
                }
                justdk::GESTURE_END => {
                    s.swipe = (0, 0);
                    push_swipe(&mut s, Swipe::End);
                }
                _ => return,
            }
        }
        INPUT_BUTTON if code < 8 => {
            let mut s = STATE.lock();
            s.pointer_seen = true;
            if s.clicks.len() >= 32 {
                s.clicks.pop_front();
            }
            let (x, y) = (s.pointer.x, s.pointer.y);
            s.clicks.push_back((code as u8, value != 0, x, y));
            if value != 0 {
                s.pointer.buttons |= 1 << code;
                s.super_key.other();
                if s.logo {
                    s.logo_used = true;
                }
            } else {
                s.pointer.buttons &= !(1 << code);
            }
        }
        _ => return,
    }
    GUI_WAKE.signal();
}

/// Room for another byte from the serial console. Text pasted there comes
/// faster than the shell takes it: rather than dropping keys, the console
/// stops listening (the byte stays in the chip, the sender waits) until the
/// reader has taken half the queue.
pub fn serial_room() -> bool {
    let mut s = STATE.lock();
    if s.queue.len() < QUEUE_MAX {
        return true;
    }
    s.serial_held = true;
    crate::console::serial::listen(false);
    false
}

fn pop(s: &mut State) -> Option<KeyEvent> {
    let ev = s.queue.pop_front();
    if s.serial_held && s.queue.len() <= QUEUE_MAX / 2 {
        s.serial_held = false;
        crate::console::serial::listen(true);
    }
    ev
}

/// A byte typed on the serial console (VT100 keys).
pub fn serial_byte(b: u8) {
    {
        let mut s = STATE.lock();
        let plain = |key| KeyEvent { key, ctrl: false, alt: false, shift: false };
        if s.serial_len > 0 || b == 0x1B {
            let n = s.serial_len;
            if n < s.serial.len() {
                s.serial[n] = b;
                s.serial_len += 1;
            }
            let seq = &s.serial[..s.serial_len];
            let key = match seq {
                [0x1B] | [0x1B, b'['] | [0x1B, b'[', b'0'..=b'9'] => return,
                [0x1B, b'[', b'A'] => Some(Key::Up),
                [0x1B, b'[', b'B'] => Some(Key::Down),
                [0x1B, b'[', b'C'] => Some(Key::Right),
                [0x1B, b'[', b'D'] => Some(Key::Left),
                [0x1B, b'[', b'H'] => Some(Key::Home),
                [0x1B, b'[', b'F'] => Some(Key::End),
                [0x1B, b'[', b'3', b'~'] => Some(Key::Delete),
                [0x1B, b'[', b'1', b'~'] => Some(Key::Home),
                [0x1B, b'[', b'4', b'~'] => Some(Key::End),
                [0x1B, b'[', b'5', b'~'] => Some(Key::PageUp),
                [0x1B, b'[', b'6', b'~'] => Some(Key::PageDown),
                [0x1B, x] if *x != b'[' => Some(Key::Escape),
                _ => None,
            };
            s.serial_len = 0;
            if let Some(k) = key {
                push(&mut s, plain(k));
            }
        } else {
            let ev = match b {
                b'\r' | b'\n' => plain(Key::Enter),
                0x7F | 0x08 => plain(Key::Backspace),
                b'\t' => plain(Key::Tab),
                0x03 if crate::user::interrupt_foreground() => return,
                0x1A if crate::user::suspend_foreground() => return,
                0x01..=0x1A => KeyEvent { key: Key::Char((b'a' + b - 1) as char), ctrl: true, alt: false, shift: false },
                0x20..=0x7E => plain(Key::Char(b as char)),
                _ => return,
            };
            push(&mut s, ev);
        }
    }
    WAITERS.notify_all();
}

/// Waits for the next key.
pub fn read_key() -> KeyEvent {
    WAITERS.wait_for(|| pop(&mut STATE.lock()))
}

/// The next key if one is queued.
pub fn try_read_key() -> Option<KeyEvent> {
    pop(&mut STATE.lock())
}

pub fn layout() -> Layout {
    STATE.lock().layout
}

pub fn set_layout(layout: Layout) {
    STATE.lock().layout = layout;
}

/// Sends keyboard keys to the graphical interface instead of the terminal.
pub fn set_capture(on: bool) {
    STATE.lock().capture = on;
}

/// The next key for the graphical interface, and whether the logo key
/// was held with it.
pub fn gui_key() -> Option<(KeyEvent, bool)> {
    STATE.lock().gui_queue.pop_front()
}

/// The logo key, still held, did something (the panel of shortcuts came):
/// its release is not the key pressed alone.
pub fn cancel_super() {
    STATE.lock().super_key.other();
}

/// How long the logo key has been held alone (no other key, no click), in
/// ms; `None` when it is up or was used in a combination.
pub fn logo_held() -> Option<u64> {
    let s = STATE.lock();
    (s.logo && !s.logo_used && s.logo_since != 0).then(|| crate::time::uptime_ms().saturating_sub(s.logo_since))
}

/// Gives a key to the terminal (and the program in it), as if typed there.
pub fn inject(ev: KeyEvent) {
    if ev.key == Key::Char('c') && ev.ctrl && crate::user::interrupt_foreground() {
        return;
    }
    if ev.key == Key::Char('z') && ev.ctrl && crate::user::suspend_foreground() {
        return;
    }
    push(&mut STATE.lock(), ev);
    WAITERS.notify_all();
}

/// Where the pointing device has moved since boot, once it has reported.
/// The button presses and releases since the last call: (button, down,
/// x, y in the device's units, as [`Pointer`] gives them).
pub fn take_clicks() -> alloc::vec::Vec<(u8, bool, i32, i32)> {
    STATE.lock().clicks.drain(..).collect()
}

fn push_swipe(s: &mut State, at: Swipe) {
    // Only where the fingers are now counts: an older place gives way.
    if let (Swipe::Move(..), Some(Swipe::Move(..))) = (at, s.swipes.back()) {
        s.swipes.pop_back();
    }
    if s.swipes.len() < 32 {
        s.swipes.push_back(at);
    }
}

/// The swipes since the last call, the newest last.
pub fn take_swipes() -> alloc::vec::Vec<Swipe> {
    STATE.lock().swipes.drain(..).collect()
}

/// A swipe from elsewhere (the shell's `gesture`, to try the desktop
/// without a touchpad).
pub fn inject_swipe(at: Swipe) {
    push_swipe(&mut STATE.lock(), at);
    GUI_WAKE.signal();
}

pub fn pointer() -> Option<Pointer> {
    let s = STATE.lock();
    s.pointer_seen.then_some(s.pointer)
}
