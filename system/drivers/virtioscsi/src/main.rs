//! virtio SCSI controller driver.
//!
//! One request at a time through a bounce buffer, completion polled on the
//! used ring; the disks themselves are `justscsi`'s work.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use core::ffi::c_void;
use justdrv::{DeviceInfo, Dma, Status, E_IO, E_NODEV, E_NOMEM, E_TIMEOUT, OK};
use justscsi::{Address, Answer, Data, Transport};
use justvirtio::{Queue, Virtio, DESC_NEXT, DESC_WRITE};

justdrv::driver! {
    name: "virtioscsi",
    version: "1.0.0",
    probe: probe,
}

// Device configuration.
const CFG_MAX_SECTORS: usize = 8;
const CFG_MAX_TARGET: usize = 30;

// The request and its answer, in one page.
const REQUEST_LEN: u32 = 51;
const CDB_AT: usize = 19;
const RESPONSE_AT: usize = 512;
const RESPONSE_LEN: u32 = 108;
const SENSE_AT: usize = RESPONSE_AT + 12;

/// Answers of the controller itself, before any SCSI status.
const RESPONSE_OK: u8 = 0;
const RESPONSE_RESET: u8 = 4;
const RESPONSE_BUSY: u8 = 5;

const BOUNCE: usize = 64 * 1024;

struct Host {
    vio: &'static Virtio,
    /// Control and event queues: the device wants them, nothing is sent.
    control: Queue,
    event: Queue,
    requests: Queue,
    cmd: Dma,
    bounce: Dma,
    features: u64,
}

impl Transport for Host {
    fn send(&mut self, at: Address, cdb: &[u8], data: Data) -> Result<Answer, Status> {
        let m = self.cmd.as_mut_slice();
        m.fill(0);
        m[0] = 1;
        m[1] = at.target;
        m[2] = 0x40 | (at.lun >> 8) as u8;
        m[3] = at.lun as u8;
        m[CDB_AT..CDB_AT + cdb.len()].copy_from_slice(cdb);
        // Not a value the device writes.
        m[RESPONSE_AT + 11] = 0xFF;
        let (request, response, bounce) = (self.cmd.phys(), self.cmd.phys() + RESPONSE_AT as u64, self.bounce.phys());
        // What the device reads comes first, then what it writes.
        let q = &mut self.requests;
        q.desc(0, request, REQUEST_LEN, DESC_NEXT, 1);
        match data {
            Data::None => q.desc(1, response, RESPONSE_LEN, DESC_WRITE, 0),
            Data::In(n) => {
                q.desc(1, response, RESPONSE_LEN, DESC_WRITE | DESC_NEXT, 2);
                q.desc(2, bounce, n as u32, DESC_WRITE, 0);
            }
            Data::Out(n) => {
                q.desc(1, bounce, n as u32, DESC_NEXT, 2);
                q.desc(2, response, RESPONSE_LEN, DESC_WRITE, 0);
            }
        }
        q.publish(0);
        self.vio.notify(q);
        if !justdrv::wait_until(30_000, || q.take_used().is_some()) {
            // The device must not write in our memory later on.
            justdrv::warn!("target {}: command {:#x} lost, the controller restarts", at.target, cdb[0]);
            self.restart();
            return Err(E_TIMEOUT);
        }
        // Reading the ISR register acknowledges the interrupt line.
        if !self.vio.uses_msix() {
            self.vio.isr();
        }
        Ok(match self.cmd.read::<u8>(RESPONSE_AT + 11) {
            RESPONSE_OK => {
                Answer::Unit { status: self.cmd.read::<u8>(RESPONSE_AT + 10), left: self.cmd.read::<u32>(RESPONSE_AT + 4) as usize }
            }
            RESPONSE_BUSY | RESPONSE_RESET => Answer::Busy,
            _ => Answer::Failed,
        })
    }

    fn bounce(&mut self) -> &mut [u8] {
        self.bounce.as_mut_slice()
    }

    fn sense(&self) -> &[u8] {
        &self.cmd.as_slice()[SENSE_AT..]
    }

    fn stop(&mut self) {
        self.vio.reset();
    }

    fn restart(&mut self) -> bool {
        if !self.vio.restore(self.features, &mut [&mut self.control, &mut self.event, &mut self.requests]) {
            return false;
        }
        self.control.quiet();
        self.event.quiet();
        self.requests.quiet();
        self.vio.ready();
        true
    }
}

/// Completions are polled; the handler only acknowledges a line that the
/// device raised anyway.
unsafe extern "C" fn irq(ctx: *mut c_void) {
    // SAFETY: ctx is the leaked Virtio.
    let vio = unsafe { &*(ctx as *const Virtio) };
    if !vio.uses_msix() {
        vio.isr();
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.vendor != 0x1AF4 || !(dev.device == 0x1004 || dev.device == 0x1048) {
        return E_NODEV;
    }
    let Some(vio) = Virtio::open(dev) else {
        justdrv::warn!("no usable virtio registers");
        return E_IO;
    };
    let Some(features) = vio.negotiate(0) else { return E_IO };
    let (Some(control), Some(event), Some(requests)) = (vio.queue(0, 16), vio.queue(1, 16), vio.queue(2, 16)) else {
        vio.set_status(justvirtio::STATUS_FAILED);
        return E_IO;
    };
    let (Some(cmd), Some(bounce)) = (Dma::new(4096), Dma::new(BOUNCE)) else {
        vio.reset();
        return E_NOMEM;
    };
    control.quiet();
    event.quiet();
    requests.quiet();
    // In sectors of 512 bytes; 0 is a device that doesn't say.
    let most = match vio.config32(CFG_MAX_SECTORS) {
        0 => BOUNCE,
        n => (n as usize).saturating_mul(512),
    };
    let last_target = vio.config16(CFG_MAX_TARGET).min(255) as u8;
    let vio: &'static Virtio = Box::leak(Box::new(vio));
    vio.attach_irq(dev, irq, vio as *const Virtio as *mut c_void);
    vio.ready();
    let host = Host { vio, control, event, requests, cmd, bounce, features };
    justdrv::info!("{} disks", justscsi::attach(dev, host, last_target, most));
    OK
}
