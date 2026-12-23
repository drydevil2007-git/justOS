//! The GuC on the real card: its memory in the global GTT, its start and
//! its restart (`intel_gt::guc` does the talking).

use alloc::string::String;
use alloc::vec::Vec;

use intel_gt::display::Io;
use intel_gt::guc::{self, Chip, Event, Guc, Shared};
use justdrv::{Dma, Mmio};

use crate::Hw;

/// The global GTT addresses kept for the firmware, below the contexts'.
pub const GUC_GGTT: u64 = 16 << 20;
const CHUNK: usize = 256 << 10;
/// How long a program's context runs while another waits, in microseconds.
const TURN: u32 = 5000;

struct Card {
    mmio: Mmio,
    base: u32,
    chunks: Vec<Dma>,
}

impl Io for Card {
    fn rd(&self, r: usize) -> u32 {
        self.mmio.read32(r)
    }
    fn wr(&self, r: usize, v: u32) {
        self.mmio.write32(r, v);
    }
    fn us(&self, n: u32) {
        if n >= 1000 {
            justdrv::sleep_ms((n as u64).div_ceil(1000));
        } else {
            for _ in 0..n {
                justdrv::port::io_wait();
            }
        }
    }
}

// The firmware's accesses look into the processor's caches: nothing to
// write back by hand.
impl Shared for Card {
    fn peek(&self, at: u32) -> u32 {
        let o = (at - self.base) as usize;
        self.chunks[o / CHUNK].read::<u32>(o % CHUNK)
    }
    fn poke(&self, at: u32, v: u32) {
        let o = (at - self.base) as usize;
        self.chunks[o / CHUNK].write::<u32>(o % CHUNK, v);
    }
}

pub struct Micro {
    card: Card,
    chip: Chip,
    file: Vec<u8>,
    /// None while the firmware does not run.
    guc: Option<Guc>,
    invalidations: u32,
}

// The firmware does not outlive its memory.
impl Drop for Micro {
    fn drop(&mut self) {
        if let Err(e) = self.stop() {
            justdrv::warn!("intelgpu: {e}");
            // It may still write there.
            core::mem::forget(core::mem::take(&mut self.card.chunks));
        }
    }
}

const DEAD: &str = "the GuC does not run";

impl Micro {
    /// Reads the firmware's file and maps its memory at `base`.
    pub fn new(hw: &Hw, chip: Chip, base: u64) -> Result<Micro, String> {
        let file = justdrv::firmware(guc::FILE).ok_or_else(|| alloc::format!("stage 6 failed: no firmware {}", guc::FILE))?;
        let image = guc::image(&file).map_err(|e| alloc::format!("stage 6 failed: {}: {e}", guc::FILE))?;
        let bytes = guc::memory(&image) as u64;
        if bytes > GUC_GGTT {
            return Err(alloc::format!("stage 6 failed: the GuC wants {bytes:#x} bytes"));
        }
        let mut chunks = Vec::new();
        for at in (base..base + bytes).step_by(CHUNK) {
            let b = hw.map_at(at, CHUNK / 4096).ok_or("stage 6 failed: out of memory for the GuC")?;
            b.mem.as_mut_slice().fill(0);
            chunks.push(b.mem);
        }
        let (a, b, c) = image.version;
        justdrv::info!("intelgpu stage 6: GuC firmware {a}.{b}.{c}, {} KiB of memory at GTT {base:#x}", bytes >> 10);
        Ok(Micro { card: Card { mmio: hw.mmio, base: base as u32, chunks }, chip, file, guc: None, invalidations: 0 })
    }

    /// Stops the microcontroller, before the engine is reset.
    pub fn stop(&mut self) -> Result<(), String> {
        self.guc = None;
        guc::reset(&self.card)
    }

    /// Starts it, after `Hw::engine_init`. `config` is given the table of
    /// the hardware's configuration.
    pub fn boot(&mut self, hw: &Hw, config: Option<&dyn Fn(&[u8])>) -> Result<(), String> {
        let unit = hw.first.get();
        let regs = guc::saved(&intel_gt::setup::engine_changes(&hw.plat, unit), unit);
        guc::invalidate_ggtt(&self.card);
        let mut g = Guc::start(&self.card, &self.chip, &self.file, self.card.base, &regs)?;
        if let Some(give) = config {
            match g.hardware_config(&self.card) {
                Ok(t) => give(&t),
                Err(e) => justdrv::warn!("intelgpu: {e}"),
            }
        }
        g.connect(&self.card)?;
        self.guc = Some(g);
        Ok(())
    }

    fn parts(&mut self) -> Result<(&mut Guc, &Card), String> {
        Ok((self.guc.as_mut().ok_or(DEAD)?, &self.card))
    }

    /// New entries in the global GTT: also for the firmware's eyes.
    pub fn flush_ggtt(&mut self) -> Result<(), String> {
        self.invalidations = self.invalidations.wrapping_add(1);
        let n = self.invalidations;
        let (g, io) = self.parts()?;
        let done = g.invalidate(io, n).and_then(|_| g.wait_event(io, Event::Invalidated(n), 1000));
        if done.is_err() {
            self.guc = None;
        }
        done
    }

    /// False after a failure that only a new start can mend.
    pub fn alive(&self) -> bool {
        self.guc.is_some()
    }

    /// A new context, which runs what its ring holds.
    pub fn begin(&mut self, id: u32, descriptor: u64) -> Result<(), String> {
        let (g, io) = self.parts()?;
        g.register(io, id, descriptor, TURN)?;
        self.schedule(id, true)
    }

    /// Always waits for the answer: the one to a start and the one to a stop
    /// look the same.
    fn schedule(&mut self, id: u32, on: bool) -> Result<(), String> {
        let (g, io) = self.parts()?;
        g.schedule(io, id, on)?;
        g.wait_event(io, Event::Scheduled(id), 1000)
    }

    /// A context's ring has more.
    pub fn run(&mut self, id: u32) -> Result<(), String> {
        let (g, io) = self.parts()?;
        g.run(io, id)
    }

    /// Takes a context off the engine, which saves it.
    pub fn pause(&mut self, id: u32) -> Result<(), String> {
        self.schedule(id, false)
    }

    pub fn resume(&mut self, id: u32) -> Result<(), String> {
        self.schedule(id, true)
    }

    /// Forgets a paused context.
    pub fn end(&mut self, id: u32) -> Result<(), String> {
        let (g, io) = self.parts()?;
        g.forget(io, id)?;
        g.wait_event(io, Event::Forgotten(id), 1000)
    }

    /// Looks at what the firmware says meanwhile: an error when the work
    /// cannot go on.
    pub fn watch(&mut self) -> Result<(), String> {
        let (g, io) = self.parts()?;
        while let Some(e) = g.event(io) {
            match e {
                Event::Hung(id) => return Err(alloc::format!("context {id} hung")),
                Event::Broken(what, code) => return Err(alloc::format!("{what} ({code:#x})")),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn fresh_context(&mut self, word: impl Fn(usize) -> u32) -> Result<(), String> {
        let (g, io) = self.parts()?;
        g.fresh_context(io, word);
        Ok(())
    }
}
