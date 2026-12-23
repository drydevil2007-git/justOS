//! The display microcontroller (DMUB) of the engines from DCN 3.1 on (Ryzen
//! 6000 and later, Radeon RX 7000). There the driver no longer runs the video
//! BIOS's programs for the transmitters and the pixel clocks: this controller
//! does, on commands left in a ring in video memory.
//!
//! The security processor loads the controller's firmware (see `main.rs`);
//! here it is stopped, given its memory and started again. The order and the
//! numbers are those of AMD's `dmub_srv.c` and `dmub_dcn31.c`/`dmub_dcn32.c`
//! (MIT).

use crate::atom::Card;
use crate::dcn::{get, set, wait, wr, Dcn};
use crate::{fw_header, u32_at};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// The video memory the controller shares with the driver.
pub trait Ram {
    fn put(&mut self, at: u64, bytes: &[u8]);
    fn zero(&mut self, at: u64, len: u64);
    fn get32(&mut self, at: u64) -> u32;
    /// What was written is in memory when this returns.
    fn flush(&mut self);
}

/// The most memory `Dmub` uses.
pub const MEMORY: u64 = 2 << 20;

/// One direction of the mailbox.
const RING: u32 = 0x2000;
const ENTRY: u32 = 64;
/// Where the controller sees its windows.
const BIOS: u32 = 0x6300_0000;
const MAIL: u32 = 0x6400_0000;
const TRACE: u32 = 0x6500_0000;
const STATE: u32 = 0x6600_0000;
const TRACE_RING: u32 = 0xa000_0000;

const STOP_FW: u32 = 2;
const STOPPED: u32 = 0xdead_dead;

/// Commands of the type "video BIOS".
const VBIOS: u32 = 128;
pub(crate) const DIG1_TRANSMITTER: u32 = 1;
pub(crate) const SET_PIXEL_CLOCK: u32 = 2;
pub(crate) const PANEL: u32 = 15;
pub(crate) const QUERY_DP_ALT: u32 = 26;

/// The parts of a `*_dmcub.bin` file.
#[derive(Debug, PartialEq)]
pub struct Firmware {
    /// What the security processor loads, signature included.
    pub image: Vec<u8>,
    /// The memory it wants for its state and for its trace.
    pub state: u32,
    pub trace: u32,
}

impl Firmware {
    pub fn parse(f: &[u8]) -> Option<Firmware> {
        const MAGIC: u32 = 0x444d_5542;
        // The signature's header and footer around the code.
        const WRAP: usize = 0x100;
        let h = fw_header(f)?;
        let (code, data) = (u32_at(f, 32)? as usize, u32_at(f, 36)? as usize);
        let at = h.array_offset as usize;
        let image = f.get(at..at.checked_add(code)?)?.to_vec();
        // The sizes are in a block of 64 bytes, 0x24 before the end of the
        // data, or at the end of the code when there is no data; there up to
        // 15 bytes of padding may follow.
        let (part, pads) = match data {
            0 => (image.get(WRAP..code.checked_sub(WRAP)?)?, 0..16),
            _ => (f.get(at + code..(at + code).checked_add(data)?)?, 0x24..0x25),
        };
        let found = { pads }.find_map(|pad| {
            let meta = part.len().checked_sub(64 + pad)?;
            (u32_at(part, meta)? == MAGIC).then(|| Some((u32_at(part, meta + 4)?, u32_at(part, meta + 8)?)))?
        });
        let (state, trace) = found.unwrap_or((0x1_0000, 0x1_0000));
        let fits = (64..=0x8_0000).contains(&state) && (64..=0x8_0000).contains(&trace);
        fits.then_some(Firmware { image, state, trace })
    }
}

pub struct Dmub {
    ram: Box<dyn Ram + Send>,
    /// The memory's address as the GPU sees it.
    address: u64,
    state: u32,
    trace: u32,
    /// PHYs C and D sit behind the clocks of F and G (Ryzen 6000, stepping B).
    pub(crate) muxed: bool,
    mail: u64,
    tail: u32,
}

impl Dmub {
    /// `ram` has `MEMORY` bytes at `address`.
    pub fn new(ram: Box<dyn Ram + Send>, address: u64, f: &Firmware, muxed: bool) -> Dmub {
        Dmub { ram, address, state: f.state, trace: f.trace, muxed, mail: 0, tail: 0 }
    }
}

impl<C: Card> Dcn<C> {
    /// Stops the controller the firmware may have left running, and starts it
    /// on this driver's memory.
    pub(crate) fn start_dmub(&mut self) -> Result<(), String> {
        let Some(mut d) = self.dmub.take() else { return Ok(()) };
        if get!(self, CC_DC_PIPE_DIS[0], DC_DMCUB_ENABLE) == 0 {
            return Err("the display microcontroller is fused off".to_string());
        }
        let align = |v: u64| (v + 255) & !255;
        let bios = self.atom.bios();
        let mail = align(bios.len() as u64);
        let trace = mail + 2 * RING as u64;
        let state = align(trace + d.trace as u64);
        let end = state + d.state as u64;
        if end > MEMORY {
            return Err("the display microcontroller wants too much memory".to_string());
        }
        let bios_size = bios.len() as u32;
        d.ram.put(0, bios);
        d.ram.zero(mail, end - mail);
        d.ram.flush();
        self.stop_dmub();

        let a = |at: u64| ((d.address + at) as u32, ((d.address + at) >> 32) as u32);
        for (n, at, base, size) in [(3, 0, BIOS, bios_size), (4, mail, MAIL, 2 * RING), (5, trace, TRACE, d.trace), (6, state, STATE, d.state)] {
            wr!(self, DMCUB_REGION3_CW0_OFFSET[n], a(at).0);
            wr!(self, DMCUB_REGION3_CW0_OFFSET_HIGH[n], a(at).1);
            wr!(self, DMCUB_REGION3_CW0_BASE_ADDRESS[n], base);
            wr!(self, DMCUB_REGION3_CW0_TOP_ADDRESS[n], (base + size) | 1 << 31);
        }
        wr!(self, DMCUB_REGION5_OFFSET[0], a(trace).0);
        wr!(self, DMCUB_REGION5_OFFSET_HIGH[0], a(trace).1);
        wr!(self, DMCUB_REGION5_TOP_ADDRESS[0], (d.trace - 1) | 1 << 31);
        wr!(self, DMCUB_OUTBOX0_BASE_ADDRESS[0], TRACE_RING + 16);
        wr!(self, DMCUB_OUTBOX0_SIZE[0], d.trace - 16);
        wr!(self, DMCUB_INBOX1_BASE_ADDRESS[0], MAIL);
        wr!(self, DMCUB_INBOX1_SIZE[0], RING);
        wr!(self, DMCUB_OUTBOX0_BASE_ADDRESS[1], MAIL + RING);
        wr!(self, DMCUB_OUTBOX0_SIZE[1], RING);

        // Never the deep idle state (Z10): nobody would restore the engine.
        // Nor, since DCN 3.5, those the firmware enters by itself (IPS).
        let idle = if self.split() { 1 << 6 | 1 << 20 } else { 1 << 6 };
        wr!(self, DMCUB_SCRATCH14[0], idle | (d.muxed as u32) << 10);
        set!(self, DMU_CLK_CNTL[0], LONO_DISPCLK_GATE_DISABLE: 1, LONO_SOCCLK_GATE_DISABLE: 1, LONO_DMCUBCLK_GATE_DISABLE: 1);
        set!(self, MMHUBBUB_SOFT_RESET[0], DMUIF_SOFT_RESET: 0);
        wr!(self, DMCUB_SCRATCH15[0], 0);
        set!(self, DMCUB_CNTL[0], DMCUB_ENABLE: 1, DMCUB_TRACEPORT_EN: 1);
        set!(self, DMCUB_CNTL2[0], DMCUB_SOFT_RESET: 0);
        d.mail = mail;
        d.tail = 0;
        // The firmware runs, and its mailbox answers.
        let mut status = 0;
        for _ in 0..1000 {
            status = get!(self, DMCUB_SCRATCH0[0], DMCUB_SCRATCH0);
            if status & 3 == 3 {
                self.dmub = Some(d);
                return Ok(());
            }
            self.us(100);
        }
        Err(format!("the display microcontroller does not start (status {status:#x})"))
    }

    fn stop_dmub(&mut self) {
        if get!(self, DMCUB_CNTL2[0], DMCUB_SOFT_RESET) == 0 && get!(self, DMCUB_CNTL[0], DMCUB_ENABLE) == 1 {
            wr!(self, DMCUB_GPINT_DATAIN1[0], 1 << 28 | STOP_FW << 16);
            let stopped = wait!(self, DMCUB_GPINT_DATAIN1[0], DMCUB_GPINT_DATAIN1 == STOP_FW << 16, 100_000)
                && wait!(self, DMCUB_SCRATCH0[7], DMCUB_SCRATCH0 == STOPPED, 100_000);
            if stopped {
                for _ in 0..1000 {
                    if get!(self, DMCUB_CNTL[0], DMCUB_PWAIT_MODE_STATUS) & 1 == 1 {
                        break;
                    }
                    self.us(100);
                }
            }
            // One that does not answer hangs: the reset is for it too.
        }
        set!(self, DMCUB_CNTL2[0], DMCUB_SOFT_RESET: 1);
        self.us(1);
        set!(self, DMCUB_CNTL[0], DMCUB_ENABLE: 0);
        if !self.split() {
            set!(self, MMHUBBUB_SOFT_RESET[0], DMUIF_SOFT_RESET: 1);
        }
        wr!(self, DMCUB_INBOX1_RPTR[0], 0);
        wr!(self, DMCUB_INBOX1_WPTR[0], 0);
        wr!(self, DMCUB_OUTBOX0_RPTR[1], 0);
        wr!(self, DMCUB_OUTBOX0_WPTR[1], 0);
        wr!(self, DMCUB_OUTBOX0_RPTR[0], 0);
        wr!(self, DMCUB_OUTBOX0_WPTR[0], 0);
        wr!(self, DMCUB_SCRATCH0[0], 0);
        wr!(self, DMCUB_GPINT_DATAIN1[0], 0);
    }

    /// A video BIOS command: sent, and carried out when this returns.
    /// `bytes` is the size of the command's own structure. Returns its first
    /// word, where some commands answer.
    pub(crate) fn dmub_send(&mut self, sub: u32, bytes: u32, args: &[u32]) -> Result<u32, String> {
        let Some(d) = self.dmub.as_mut() else { return Err("no display microcontroller".to_string()) };
        let mut entry = [0u8; ENTRY as usize];
        entry[..4].copy_from_slice(&(VBIOS | sub << 8 | bytes << 24).to_le_bytes());
        for (b, v) in entry[4..].chunks_exact_mut(4).zip(args) {
            b.copy_from_slice(&v.to_le_bytes());
        }
        let at = d.mail + d.tail as u64;
        d.ram.put(at, &entry);
        d.ram.flush();
        d.tail = (d.tail + ENTRY) % RING;
        let tail = d.tail;
        wr!(self, DMCUB_INBOX1_WPTR[0], tail);
        if wait!(self, DMCUB_INBOX1_RPTR[0], DMCUB_INBOX1_RPTR == tail, 500_000) {
            return Ok(self.dmub.as_mut().map_or(0, |d| d.ram.get32(at + 4)));
        }
        Err(format!("the display microcontroller does not carry out command {sub}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A firmware file: 0x400 bytes of code, `data` bytes of data.
    pub fn file(data: usize, state: u32) -> Vec<u8> {
        let mut f = vec![0u8; 0x100 + 0x400 + data];
        let size = f.len() as u32;
        let mut put = |at: usize, v: u32| f[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0, size);
        put(4, 40);
        put(8, 1);
        put(20, 0x400 + data as u32);
        put(24, 0x100);
        put(32, 0x400);
        put(36, data as u32);
        // With 4 bytes of padding, before the signature's footer.
        let meta = if data == 0 { 0x100 + 0x300 - 64 - 4 } else { 0x500 + data - 0x24 - 64 };
        put(meta, 0x444d_5542);
        put(meta + 4, state);
        put(meta + 8, 0x4000);
        f
    }

    #[test]
    fn firmware_files() {
        for data in [0, 0x80] {
            let f = Firmware::parse(&file(data, 0x2000)).unwrap();
            assert_eq!((f.image.len(), f.state, f.trace), (0x400, 0x2000, 0x4000));
        }
        // An absurd size, a short file.
        assert_eq!(Firmware::parse(&file(0, 0x7fff_ffff)), None);
        assert_eq!(Firmware::parse(&file(0, 0x2000)[..0x300]), None);
    }
}
