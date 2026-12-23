//! VMware paravirtual SCSI controller driver.
//!
//! A ring of requests and a ring of completions, one page each, and a page
//! with their indices. One request at a time through a bounce buffer,
//! completions polled (interrupts stay masked); the disks themselves are
//! `justscsi`'s work.

#![no_std]
#![no_main]

use core::sync::atomic::{fence, Ordering};
use justdrv::{DeviceInfo, Dma, Mmio, Status, E_IO, E_NODEV, E_NOMEM, E_TIMEOUT, OK, RES_MEMORY};
use justscsi::{Address, Answer, Data, Transport};

justdrv::driver! {
    name: "pvscsi",
    version: "1.0.0",
    probe: probe,
}

// Registers.
const COMMAND: usize = 0x0000;
const COMMAND_DATA: usize = 0x0004;
const INTR_STATUS: usize = 0x100C;
const INTR_MASK: usize = 0x2010;
const KICK_NON_RW: usize = 0x3014;
const REGS: usize = 0x8000;

const CMD_ADAPTER_RESET: u32 = 1;
const CMD_SETUP_RINGS: u32 = 3;
/// The dwords that go with CMD_SETUP_RINGS: two page counts, the state
/// page, and room for 32 pages of each ring.
const SETUP_DWORDS: usize = 132;

// The state page.
const REQ_PROD: usize = 0;
const REQ_SIZE_LOG2: usize = 8;
const CMP_PROD: usize = 12;
const CMP_CONS: usize = 16;
const CMP_SIZE_LOG2: usize = 20;

const REQ_BYTES: usize = 128;
const CMP_BYTES: usize = 32;

const FLAG_NO_DATA: u32 = 1 << 2;
const FLAG_TO_HOST: u32 = 1 << 3;
const FLAG_TO_DEVICE: u32 = 1 << 4;

// What the controller itself says of a request.
const HOST_OK: u16 = 0x00;
const HOST_OK_LINKED: u16 = 0x0A;
const HOST_OK_LINKED_FLAG: u16 = 0x0B;
/// Less data than asked for (or more).
const HOST_UNDERRUN: u16 = 0x0C;
const HOST_DATA_RUN: u16 = 0x12;
const HOST_BUS_RESET: u16 = 0x25;

const SENSE: usize = 96;
const BOUNCE: usize = 64 * 1024;
/// Targets 0 to 64, but 7 is the controller.
const LAST_TARGET: u8 = 64;

struct Host {
    regs: Mmio,
    state: Dma,
    req: Dma,
    cmp: Dma,
    sense: Dma,
    bounce: Dma,
}

impl Transport for Host {
    fn send(&mut self, at: Address, cdb: &[u8], data: Data) -> Result<Answer, Status> {
        if at.lun > 255 {
            return Ok(Answer::Failed);
        }
        let prod = self.state.read::<u32>(REQ_PROD);
        let slot = prod as usize % (1 << self.state.read::<u32>(REQ_SIZE_LOG2).min(5)) * REQ_BYTES;
        let bytes = data.bytes();
        self.sense.as_mut_slice()[..SENSE].fill(0);
        self.req.as_mut_slice()[slot..slot + REQ_BYTES].fill(0);
        self.req.write::<u64>(slot, prod as u64 + 1);
        if bytes > 0 {
            self.req.write::<u64>(slot + 8, self.bounce.phys());
            self.req.write::<u64>(slot + 16, bytes as u64);
        }
        self.req.write::<u64>(slot + 24, self.sense.phys());
        self.req.write::<u32>(slot + 32, SENSE as u32);
        self.req.write::<u32>(
            slot + 36,
            match data {
                Data::None => FLAG_NO_DATA,
                Data::In(_) => FLAG_TO_HOST,
                Data::Out(_) => FLAG_TO_DEVICE,
            },
        );
        let r = &mut self.req.as_mut_slice()[slot..slot + REQ_BYTES];
        r[40..40 + cdb.len()].copy_from_slice(cdb);
        r[56] = cdb.len() as u8;
        r[58] = at.lun as u8;
        r[65] = 0x20; // simple queue tag
        r[67] = at.target;
        fence(Ordering::SeqCst);
        self.state.write::<u32>(REQ_PROD, prod.wrapping_add(1));
        fence(Ordering::SeqCst);
        // This kick makes the controller look at once, for any command.
        self.regs.write32(KICK_NON_RW, 0);

        let cons = self.state.read::<u32>(CMP_CONS);
        if !justdrv::wait_until(30_000, || self.state.read::<u32>(CMP_PROD) != cons) {
            justdrv::warn!("target {}: command {:#x} lost, the controller restarts", at.target, cdb[0]);
            self.restart();
            return Err(E_TIMEOUT);
        }
        fence(Ordering::SeqCst);
        let c = cons as usize % (1 << self.state.read::<u32>(CMP_SIZE_LOG2).min(7)) * CMP_BYTES;
        let moved = self.cmp.read::<u64>(c + 8) as usize;
        let host = self.cmp.read::<u16>(c + 20);
        let status = self.cmp.read::<u16>(c + 22) as u8;
        fence(Ordering::SeqCst);
        self.state.write::<u32>(CMP_CONS, cons.wrapping_add(1));
        self.regs.write32(INTR_STATUS, self.regs.read32(INTR_STATUS));
        Ok(match host {
            // Some versions leave 0 here when everything moved.
            HOST_OK | HOST_OK_LINKED | HOST_OK_LINKED_FLAG => {
                Answer::Unit { status, left: if moved == 0 { 0 } else { bytes.saturating_sub(moved) } }
            }
            // QEMU leaves 0 here: nothing counts as moved.
            HOST_UNDERRUN | HOST_DATA_RUN => Answer::Unit { status, left: bytes.saturating_sub(moved) },
            HOST_BUS_RESET => Answer::Busy,
            // A unit's "check condition" can come with an error here too.
            _ if status == 2 => Answer::Unit { status, left: bytes },
            _ => Answer::Failed,
        })
    }

    fn bounce(&mut self) -> &mut [u8] {
        self.bounce.as_mut_slice()
    }

    fn sense(&self) -> &[u8] {
        self.sense.as_slice()
    }

    fn stop(&mut self) {
        self.regs.write32(COMMAND, CMD_ADAPTER_RESET);
        self.regs.read32(INTR_STATUS);
    }

    fn restart(&mut self) -> bool {
        self.stop();
        self.regs.write32(INTR_MASK, 0);
        for d in [&mut self.state, &mut self.req, &mut self.cmp] {
            d.as_mut_slice().fill(0);
        }
        let mut words = [0u32; SETUP_DWORDS];
        let mut put = |at: usize, phys: u64| {
            words[at] = (phys >> 12) as u32;
            words[at + 1] = (phys >> 44) as u32;
        };
        put(2, self.state.phys());
        put(4, self.req.phys());
        put(4 + 64, self.cmp.phys());
        words[0] = 1;
        words[1] = 1;
        self.regs.write32(COMMAND, CMD_SETUP_RINGS);
        for w in words {
            self.regs.write32(COMMAND_DATA, w);
        }
        // The controller writes the sizes of the rings it took.
        self.state.read::<u32>(REQ_SIZE_LOG2) != 0 && self.state.read::<u32>(CMP_SIZE_LOG2) != 0
    }
}

fn probe(dev: &DeviceInfo) -> Status {
    if dev.vendor != 0x15AD || dev.device != 0x07C0 {
        return E_NODEV;
    }
    let Some(bar) = dev.resources.iter().find(|r| r.kind == RES_MEMORY && r.base != 0 && r.size as usize >= REGS) else { return E_IO };
    justdrv::Pci(dev.id).enable(false, true, true);
    let Some(regs) = Mmio::map(bar.base, REGS) else { return E_NOMEM };
    let (Some(state), Some(req), Some(cmp), Some(sense), Some(bounce)) =
        (Dma::new(4096), Dma::new(4096), Dma::new(4096), Dma::new(4096), Dma::new(BOUNCE))
    else {
        return E_NOMEM;
    };
    let mut host = Host { regs, state, req, cmp, sense, bounce };
    if !host.restart() {
        justdrv::warn!("the controller does not take its rings");
        host.stop();
        return E_IO;
    }
    justdrv::info!("{} disks", justscsi::attach(dev, host, LAST_TARGET, BOUNCE));
    OK
}
