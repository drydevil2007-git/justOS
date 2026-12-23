//! What Meteor Lake's power controller is told of the display's needs. It
//! replaces the mailbox of the chips before it: two registers to fill and a
//! bit that sends them. Asked for before something grows, and again after
//! something stops.
//!
//! After the Linux i915 driver (MIT licensed): intel_pmdemand.c and
//! skl_watermark.c.

use super::*;

const NEEDS: [usize; 2] = [0x4_5230, 0x4_5234];
const SEND: u32 = 1 << 31;
/// A request still on its way.
const STATE: usize = 0x4_6440;
const IN_FLIGHT: u32 = 1 << 26;

/// (register, shift, bits)
type Field = (usize, u32, u32);
const VOLTAGE: Field = (0, 12, 3);
const PIPES: Field = (0, 6, 2);
const SLICES: Field = (0, 4, 2);
const PHYS: Field = (0, 0, 3);
const CORE: Field = (1, 20, 11);
const PORT: Field = (1, 8, 11);
const SCALERS: Field = (1, 4, 3);
const PLLS: Field = (1, 0, 3);
/// The memory's speed is left to stay at its highest.
const MEMORY: Field = (0, 16, 16);

/// A pipe's credits on the memory bus, but for how many it may use at once.
pub(super) const DBOX: u32 = 2 << 5 | 16 << 20 | 1 << 17 | 1 << 16 | 10 << 8 | 8;

impl<I: Io> Display<I> {
    /// Asks for what the lit pipes need and for `more`: a port about to
    /// start, with its clock in kHz; `core` 0: the core clock stays. Nothing
    /// goes down while something is about to grow, or beside a picture of
    /// the firmware, whose needs are not all known.
    pub(super) fn demand(&self, core: u32, more: Option<(usize, u32)>) {
        let io = &self.io;
        let mut ports: Vec<usize> = self.lit.iter().filter_map(|l| l.port).map(|p| self.root(p)).collect();
        ports.extend(more.map(|m| m.0));
        ports.sort_unstable();
        ports.dedup();
        let wired = ports.iter().filter(|&&p| self.ports[p].tc.is_none()).count() as u32;
        let pipes = (self.lit.len() + more.is_some() as usize) as u32;
        let clock = self.lit.iter().map(|l| l.rate.max(l.clock_khz)).chain(more.map(|m| m.1)).max().unwrap_or(0);
        let slices = BUFFER_SLICES.iter().filter(|&&r| io.rd(r) & ON != 0).count() as u32;
        // The clock reads back in halves of a megahertz.
        let near = self.rates().iter().map(|r| r.0).find(|r| r.abs_diff(self.cdclk_khz) <= 500);
        let khz = core.max(near.unwrap_or(self.cdclk_khz));
        let mut want = [0u32; 2];
        for ((r, shift, bits), v) in [
            (MEMORY, 0xFFFF),
            (VOLTAGE, [312_000, 480_000, 556_800].iter().filter(|m| khz > **m).count() as u32),
            (PIPES, pipes),
            // Up to two for each pipe that lights.
            (SLICES, slices.max(pipes * 2)),
            (PHYS, wired),
            (CORE, khz.div_ceil(1000)),
            (PORT, clock.div_ceil(1000)),
            (SCALERS, 7),
            (PLLS, ports.len() as u32 + 1),
        ] {
            let most = (1 << bits) - 1;
            let mut v = v.min(most);
            if core != 0 || more.is_some() || self.lit.iter().any(|l| !l.ours) {
                v = v.max(io.rd(NEEDS[r]) >> shift & most);
            }
            want[r] |= v << shift;
        }
        if want[0] == io.rd(NEEDS[0]) && want[1] == io.rd(NEEDS[1]) {
            return;
        }
        // A firmware that left one hanging gets the next all the same.
        io.wait(NEEDS[1], SEND, 0, 10_000);
        io.wait(STATE, IN_FLIGHT, 0, 10_000);
        io.wr(NEEDS[0], want[0]);
        io.wr(NEEDS[1], want[1]);
        io.rmw(NEEDS[1], 0, SEND);
        io.wait(NEEDS[1], SEND, 0, 10_000);
    }

    /// Two pipes share each half of the memory bus: A with D, B with C.
    /// One that has it alone may use more.
    pub(super) fn dboxes(&self) {
        if self.io.rd(MBUS_CTL) & ON != 0 {
            // Joined for the firmware's only pipe.
            return;
        }
        let lit = |p: u8| self.lit.iter().any(|l| l.pipe == p);
        for l in &self.lit {
            let some = if lit(3 - l.pipe) { 2 } else { 3 };
            self.io.wr(pi(l.pipe, PIPE_MBUS_DBOX), DBOX | some << 14);
        }
    }
}
