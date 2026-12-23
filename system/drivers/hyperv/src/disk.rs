//! Virtual SCSI controllers.

use crate::bus::{child, Channel};
use hyperv_proto::storage::{self, Direction, End};
use hyperv_proto::{direct, u32_at, ASKS, COMPLETION, DIRECT, INBAND, PAGE};
use justdrv::{Dma, Status, E_IO, E_NODEV, E_NOMEM, OK};
use justscsi::{Address, Answer, Data, Transport};

const BOUNCE: usize = 64 * 1024;
/// The host's own storage may be slow, or busy with a backup.
const COMMAND_MS: u64 = 60_000;
const REPORT_LUNS: u8 = 0xA0;
const ILLEGAL_REQUEST: u8 = 5;
/// Places on a controller.
const UNITS: usize = 64;

struct Disks {
    channel: &'static Channel,
    bounce: Dma,
    sense: [u8; 32],
    tid: u64,
    /// The controller's own address.
    path: u8,
    initiator: u8,
    most: usize,
}

impl Disks {
    /// Sends a packet, with `bytes` of the bounce buffer, and waits for it
    /// to come back.
    fn exchange(&mut self, packet: &storage::Packet, bytes: usize, ms: u64) -> Result<storage::Packet, Status> {
        self.tid += 1;
        let tid = self.tid;
        if bytes == 0 {
            self.channel.send((INBAND, ASKS, tid), &[], packet, 1000)?;
        } else {
            self.channel.send((DIRECT, ASKS, tid), &direct(self.bounce.phys(), bytes), packet, 1000)?;
        }
        self.channel.await_packet(ms, |p| {
            // The host also says that units came or went.
            (p.kind == COMPLETION && p.tid == tid).then(|| p.data.get(..storage::BYTES)?.try_into().ok()).flatten()
        })
    }

    /// An exchange of the setup; the host's status has to be 0.
    fn ask(&mut self, packet: storage::Packet) -> Result<storage::Packet, Status> {
        let p = self.exchange(&packet, 0, 5000)?;
        if u32_at(&p, 0) != Some(storage::DONE) || u32_at(&p, 8) != Some(0) {
            return Err(E_IO);
        }
        Ok(p)
    }

    fn begin(&mut self) -> Result<(), Status> {
        self.channel.open()?;
        self.ask(storage::packet(storage::BEGIN))?;
        if !storage::VERSIONS.iter().any(|&v| self.ask(storage::version(v)).is_ok()) {
            return Err(E_NODEV);
        }
        let p = self.ask(storage::packet(storage::PROPERTIES))?;
        (self.path, self.initiator) = (p[14], p[15]);
        self.most = u32_at(&p, 24).map_or(PAGE, |n| (n as usize).clamp(PAGE, BOUNCE));
        self.ask(storage::packet(storage::END))?;
        Ok(())
    }
}

impl Transport for Disks {
    fn send(&mut self, at: Address, cdb: &[u8], data: Data) -> Result<Answer, Status> {
        if at.lun >= 256 {
            return Ok(Answer::Failed);
        }
        let bytes = data.bytes();
        let direction = match data {
            Data::None => Direction::None,
            Data::In(_) => Direction::FromDisk,
            Data::Out(_) => Direction::ToDisk,
        };
        let mut packet = storage::command(at.target, at.lun as u8, cdb, direction, bytes);
        (packet[16], packet[17]) = (self.initiator, self.path);
        let p = match self.exchange(&packet, bytes, COMMAND_MS) {
            Ok(p) => p,
            Err(e) => {
                if !self.channel.is_gone() {
                    justdrv::warn!("unit {}: command {:#x} lost, the channel restarts", at.lun, cdb[0]);
                    self.restart();
                }
                return Err(e);
            }
        };
        let end = storage::end(&p);
        // Nothing at place 0 to ask for the others: they are tried one by
        // one.
        let no_list = match &end {
            End::Undelivered => true,
            End::Unit { status: 2, sense, .. } => sense.get(2).is_some_and(|k| k & 0xF == ILLEGAL_REQUEST),
            _ => false,
        };
        if cdb[0] == REPORT_LUNS && at.target == 0 && no_list && bytes >= 8 + UNITS * 8 {
            let b = self.bounce.as_mut_slice();
            b[..bytes].fill(0);
            b[..4].copy_from_slice(&(UNITS as u32 * 8).to_be_bytes());
            for i in 0..UNITS {
                b[8 + i * 8 + 1] = i as u8;
            }
            return Ok(Answer::Unit { status: 0, left: 0 });
        }
        Ok(match end {
            End::Undelivered => Answer::Failed,
            // Busy, or its queue is full.
            End::Unit { status: 0x08 | 0x28, .. } => Answer::Busy,
            End::Unit { status, moved, sense } => {
                self.sense.fill(0);
                self.sense[..sense.len()].copy_from_slice(sense);
                Answer::Unit { status, left: bytes.saturating_sub(moved) }
            }
        })
    }

    fn bounce(&mut self) -> &mut [u8] {
        self.bounce.as_mut_slice()
    }

    fn sense(&self) -> &[u8] {
        &self.sense
    }

    fn stop(&mut self) {
        self.channel.close();
    }

    fn restart(&mut self) -> bool {
        self.begin().is_ok()
    }
}

pub fn start(channel: &'static Channel) -> Status {
    let Some(bounce) = Dma::new(BOUNCE) else { return E_NOMEM };
    let mut disks = Disks { channel, bounce, sense: [0; 32], tid: 0, path: 0, initiator: 0, most: BOUNCE };
    if let Err(e) = disks.begin() {
        return e;
    }
    let Some(info) = child("vmbus-scsi", "Hyper-V SCSI controller") else { return E_NOMEM };
    let most = disks.most;
    justdrv::info!("SCSI controller: {} disks", justscsi::attach(&info, disks, 1, most));
    OK
}
