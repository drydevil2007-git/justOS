//! PS/2 keyboard driver.
//!
//! The kernel initialises the 8042 controller with scan code set 1
//! translation; this driver turns scan codes into USB HID usages and reports
//! presses, repeats and releases.

#![no_std]
#![no_main]

use justdrv::port;
use justdrv::{DeviceInfo, Status, E_NODEV, KEY_PRESSED, KEY_RELEASED, KEY_REPEAT, OK};
use core::ffi::c_void;

justdrv::driver! {
    name: "ps2kbd",
    version: "1.1.0",
    probe: probe,
    remove: remove,
}

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;

struct State {
    device: u32,
    prefix: bool,
    pressed: [u64; 4],
}

static STATE: justdrv::IrqLock<State> = justdrv::IrqLock::new(State { device: 0, prefix: false, pressed: [0; 4] });

fn handle(code: u8) {
    let mut s = STATE.lock();
    if code == 0xE0 {
        s.prefix = true;
        return;
    }
    if code == 0xE1 || code == 0xFA || code == 0xFE || code == 0x00 || code == 0xFF {
        return; // Pause prefix, acknowledgements, errors
    }
    let release = code & 0x80 != 0;
    let make = code & 0x7F;
    let usage = justdrv::hid::from_scancode(make, core::mem::replace(&mut s.prefix, false));
    if usage == 0 {
        return;
    }
    let (word, bit) = ((usage / 64) as usize, 1u64 << (usage % 64));
    let value = if release {
        s.pressed[word] &= !bit;
        KEY_RELEASED
    } else if s.pressed[word] & bit != 0 {
        KEY_REPEAT
    } else {
        s.pressed[word] |= bit;
        KEY_PRESSED
    };
    let device = s.device;
    drop(s);
    justdrv::input_event(device, justdrv::INPUT_KEY, usage as u32, value);
}

unsafe extern "C" fn irq(_: *mut c_void) {
    // Read everything the controller holds for the keyboard port.
    for _ in 0..16 {
        let status = port::inb(STATUS);
        if status & 1 == 0 {
            break;
        }
        let data = port::inb(DATA);
        if status & 0x20 == 0 {
            handle(data);
        }
    }
}

fn send(byte: u8) -> bool {
    if !justdrv::wait_until(50, || port::inb(STATUS) & 2 == 0) {
        return false;
    }
    port::outb(DATA, byte);
    justdrv::wait_until(100, || port::inb(STATUS) & 1 != 0) && port::inb(DATA) == 0xFA
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.name() != "ps2-keyboard" {
        return E_NODEV;
    }
    while port::inb(STATUS) & 1 != 0 {
        port::inb(DATA);
    }
    // Enable scanning; a missing acknowledgement is not fatal (some
    // emulated controllers stay silent) but is worth a note.
    if !send(0xF4) {
        justdrv::log(justdrv::LOG_DEBUG, format_args!("no acknowledgement from the keyboard"));
    }
    STATE.lock().device = dev.id;
    let st = justdrv::irq_attach(dev.id, dev.irq, irq, core::ptr::null_mut());
    if st != OK {
        return st;
    }
    justdrv::power_hooks(dev.id, core::ptr::null_mut(), None, resume);
    justdrv::info!("keyboard ready on IRQ {}", dev.irq);
    OK
}

/// After sleep (the kernel has set up the controller again): keys held
/// when the computer went to sleep are let go, and the keyboard scans
/// again.
unsafe extern "C" fn resume(_: *mut c_void) -> Status {
    let (device, held) = {
        let mut s = STATE.lock();
        s.prefix = false;
        (s.device, core::mem::take(&mut s.pressed))
    };
    for (word, bits) in held.iter().enumerate() {
        for bit in 0..64 {
            if bits & (1 << bit) != 0 {
                justdrv::input_event(device, justdrv::INPUT_KEY, (word * 64 + bit) as u32, KEY_RELEASED);
            }
        }
    }
    // The answers must not reach the interrupt handler.
    justdrv::irq_detach(device, 1);
    while port::inb(STATUS) & 1 != 0 {
        port::inb(DATA);
    }
    send(0xF4);
    justdrv::irq_attach(device, 1, irq, core::ptr::null_mut());
    OK
}

fn remove(device: u32) {
    justdrv::irq_detach(device, 1);
}
