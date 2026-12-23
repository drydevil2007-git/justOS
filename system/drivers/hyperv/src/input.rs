//! The virtual machine's keyboard and mouse.

use crate::bus::{child, Channel};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use hyperv_proto::input::{self as proto, Keyboard, Mouse};
use hyperv_proto::{ASKS, INBAND};
use justdrv::hid::{self, Field};
use justdrv::{
    Mutex, Status, ABS_MAX, AXIS_WHEEL, AXIS_X, AXIS_Y, E_IO, E_NOMEM, E_UNSUPPORTED, INPUT_ABS, INPUT_BUTTON, INPUT_KEY, INPUT_REL,
    KEY_PRESSED, KEY_RELEASED, KEY_REPEAT, OK,
};

const HELLO_MS: u64 = 5000;

struct Input {
    channel: &'static Channel,
    device: u32,
    /// Held by whoever reads the channel.
    state: Mutex<State>,
}

enum State {
    /// The keys that are down, by HID usage.
    Keyboard([u64; 4]),
    Mouse { fields: Vec<Field>, buttons: u32 },
}

fn send(channel: &Channel, message: &[u8]) -> Result<(), Status> {
    channel.send((INBAND, ASKS, 1), &[], message, 1000)
}

impl State {
    /// Opens the channel and greets the device.
    fn begin(&mut self, channel: &'static Channel) -> Result<(), Status> {
        channel.open()?;
        let accepted = |yes: bool| if yes { Ok(()) } else { Err(E_UNSUPPORTED) };
        match self {
            State::Keyboard(_) => {
                send(channel, &proto::keyboard_hello())?;
                channel.await_packet(HELLO_MS, |p| match (p.kind, proto::keyboard(&p.data)) {
                    (INBAND, Some(Keyboard::Accepted(yes))) => Some(accepted(yes)),
                    _ => None,
                })?
            }
            State::Mouse { fields, .. } => {
                send(channel, &proto::mouse_hello())?;
                // The description may come right behind the answer.
                let mut found = None;
                channel.await_packet(HELLO_MS, |p| match (p.kind, proto::mouse(&p.data)) {
                    (INBAND, Some(Mouse::Accepted(false))) => Some(accepted(false)),
                    (INBAND, Some(Mouse::Description(d))) => {
                        found = Some(hid::parse(d));
                        Some(Ok(()))
                    }
                    _ => None,
                })??;
                *fields = found.filter(|f| !f.is_empty()).ok_or(E_IO)?;
                send(channel, &proto::mouse_ready())
            }
        }
    }

    fn take(&mut self, device: u32, data: &[u8]) {
        match self {
            State::Keyboard(down) => {
                let Some(Keyboard::Key { code, extended, released }) = proto::keyboard(data) else { return };
                let usage = hid::from_scancode(code & 0x7F, extended);
                if usage == 0 {
                    return;
                }
                let (word, bit) = (&mut down[usage as usize / 64], 1u64 << (usage % 64));
                let value = match (released, *word & bit != 0) {
                    (true, _) => KEY_RELEASED,
                    (false, true) => KEY_REPEAT,
                    (false, false) => KEY_PRESSED,
                };
                *word = if released { *word & !bit } else { *word | bit };
                justdrv::input_event(device, INPUT_KEY, usage as u32, value);
            }
            State::Mouse { fields, buttons } => {
                let Some(Mouse::Report(report)) = proto::mouse(data) else { return };
                let r = hid::decode(fields, report, ABS_MAX);
                if !r.has_pointer {
                    return;
                }
                for (kind, axis, v) in [
                    (INPUT_ABS, AXIS_X, r.abs_x),
                    (INPUT_ABS, AXIS_Y, r.abs_y),
                    (INPUT_REL, AXIS_X, Some(r.dx).filter(|&d| d != 0)),
                    (INPUT_REL, AXIS_Y, Some(r.dy).filter(|&d| d != 0)),
                    // HID wheels count up away from the user.
                    (INPUT_REL, AXIS_WHEEL, Some(-r.wheel).filter(|&d| d != 0)),
                ] {
                    if let Some(v) = v {
                        justdrv::input_event(device, kind, axis, v);
                    }
                }
                let changed = core::mem::replace(buttons, r.buttons as u32) ^ r.buttons as u32;
                for b in (0..3).filter(|b| changed & 1 << b != 0) {
                    justdrv::input_event(device, INPUT_BUTTON, b, (*buttons >> b & 1) as i32);
                }
            }
        }
    }

    /// Lets go of everything that is held.
    fn release(&mut self, device: u32) {
        match self {
            State::Keyboard(down) => {
                let held = core::mem::take(down);
                for usage in (0..256usize).filter(|u| held[u / 64] & 1 << (u % 64) != 0) {
                    justdrv::input_event(device, INPUT_KEY, usage as u32, KEY_RELEASED);
                }
            }
            State::Mouse { buttons, .. } => {
                let held = core::mem::take(buttons);
                for b in (0..3).filter(|b| held & 1 << b != 0) {
                    justdrv::input_event(device, INPUT_BUTTON, b, 0);
                }
            }
        }
    }
}

unsafe extern "C" fn reader(ctx: *mut c_void) {
    // SAFETY: leaked in `start`.
    let i = unsafe { &*(ctx as *const Input) };
    while !i.channel.is_gone() {
        {
            let mut state = i.state.lock();
            while let Some(p) = i.channel.receive() {
                if p.kind == INBAND {
                    state.take(i.device, &p.data);
                }
            }
        }
        i.channel.event.wait(100);
    }
    i.state.lock().release(i.device);
}

unsafe extern "C" fn suspend(ctx: *mut c_void) -> Status {
    // SAFETY: leaked in `start`.
    let i = unsafe { &*(ctx as *const Input) };
    let mut state = i.state.lock();
    i.channel.close();
    state.release(i.device);
    OK
}

unsafe extern "C" fn resume(ctx: *mut c_void) -> Status {
    // SAFETY: leaked in `start`.
    let i = unsafe { &*(ctx as *const Input) };
    match i.state.lock().begin(i.channel) {
        Ok(()) => OK,
        Err(e) => e,
    }
}

fn start(channel: &'static Channel, mut state: State, name: &str, description: &str) -> Status {
    if let Err(e) = state.begin(channel) {
        return e;
    }
    let Some(info) = child(name, description) else { return E_NOMEM };
    let i: &'static Input = Box::leak(Box::new(Input { channel, device: info.id, state: Mutex::new(state) }));
    let ctx = i as *const Input as *mut c_void;
    justdrv::power_hooks(info.id, ctx, Some(suspend), resume);
    justdrv::info!("{} ready", description);
    justdrv::spawn(name, reader, ctx).min(OK)
}

pub fn start_keyboard(channel: &'static Channel) -> Status {
    start(channel, State::Keyboard([0; 4]), "vmbus-keyboard", "Hyper-V keyboard")
}

pub fn start_mouse(channel: &'static Channel) -> Status {
    start(channel, State::Mouse { fields: Vec::new(), buttons: 0 }, "vmbus-mouse", "Hyper-V mouse")
}
