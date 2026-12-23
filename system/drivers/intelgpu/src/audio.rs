//! Sound in the picture's signal: the transcoder takes the samples from the
//! codec that the `hda` driver plays to, and tells that codec what monitor is
//! there (the ELD).
//!
//! After Linux 6.8's intel_audio.c (MIT); the ELD goes through the hardware's
//! buffer, as it did there before the two Linux drivers talked to each other.

use super::*;

const CFG: usize = 0x6_5000;
const M_CTS: usize = 0x6_5028;
const EDID_DATA: usize = 0x6_5050;
const ELD_CTRL: usize = 0x6_50B4;
const PIN_ELD: usize = 0x6_50C0;
const TS_M: usize = 0x6_5EA0;
const TS_N: usize = 0x6_5EA4;
const CONFIG_BE: usize = 0x6_5EF0;
const FREQ_CNTRL: usize = 0x6_5900;
const CHICKEN: usize = 0x6_5F10;
const PIN_BUF: usize = 0x4_8414;

const N_INDEX: u32 = 1 << 29;
const N_PROG: u32 = 1 << 28;
const N_MASK: u32 = 0xFF << 20 | 0xFFF << 4;
const PIXEL_CLOCK: u32 = 15 << 16;
/// The words of the codec's buffer.
const ELD_WORDS: usize = 21;

/// The code of an HDMI pixel clock, and the N of 48 kHz when the hardware
/// does not work it out.
fn hdmi_clock(khz: u32, ver: u32) -> (u32, u32) {
    const CLOCKS: [u32; 14] =
        [25_175, 25_200, 27_000, 27_027, 54_000, 54_054, 74_176, 74_250, 148_352, 148_500, 296_703, 297_000, 593_407, 594_000];
    // Timings are kept in steps of 10 kHz.
    let near = CLOCKS.iter().position(|c| c.abs_diff(khz) < 10).filter(|&i| i < 10 || ver >= 12);
    let n = match khz / 100 {
        2967 | 5934 => 5824,
        2970 => 5120,
        5940 => 6144,
        _ => 0,
    };
    // The specification's default for the others is 25.2 MHz.
    (near.unwrap_or(1) as u32, n)
}

impl<I: Io> Display<I> {
    /// Once the display's power is on: the codec wakes up and shows itself on
    /// the sound's link.
    pub(super) fn sound_init(&self, gen: Gen) {
        let (io, ver) = (&self.io, gen.ver());
        if ver < 9 {
            return;
        }
        if ver >= 11 {
            io.rmw(PIN_BUF, 0, ON);
        }
        // Tiger and Rocket Lake keep what the firmware chose, unless it is a
        // value known to be wrong.
        if ver >= 12 && (!matches!(gen, Gen::Tgl | Gen::Rkl) || io.rd(FREQ_CNTRL) == 0x9010) {
            io.wr(FREQ_CNTRL, 0x8010);
        }
        self.sound_clock(gen, true);
        io.rmw(CHICKEN, 1 << 15, 0);
        io.us(1000);
        io.rmw(CHICKEN, 0, 1 << 15);
        io.us(1000);
    }

    /// Alder Lake-P's time stamps count the core clock: off while it changes.
    pub(super) fn sound_clock(&self, gen: Gen, on: bool) {
        if gen != Gen::Adlp {
            return;
        }
        if on {
            self.io.wr(TS_N, (self.cdclk_khz as u64 * 60 / 24_000) as u32);
        }
        self.io.wr(TS_M, if on { ON | 60 } else { 0 });
    }

    /// The core clock that sound over a link needs, in kHz.
    pub(super) fn sound_needs(&self, rate: u32, lanes: u32) -> u32 {
        match self.chip.ver {
            8 | 9 if rate >= 540_000 && lanes == 4 => 432_000,
            0..=8 => 0,
            _ => 192_000,
        }
    }

    /// Like that, for the first way to show `t` on `port`; in pixels, as
    /// `raise_clock` wants it.
    pub(super) fn sound_pixels(&self, port: usize, t: &Timing) -> u32 {
        let Some((sink, m)) = &self.ports[port].plugged else { return 0 };
        if m.eld.is_empty() {
            return 0;
        }
        let (rate, lanes) = match *sink {
            Sink::Dp { rate, lanes, .. } if self.ports[port].behind.is_some() => (rate, lanes),
            Sink::Dp { rate, lanes, .. } => clocks::link_choices(t.clock_khz, rate, lanes).first().copied().unwrap_or((0, 4)),
            Sink::Tmds => (0, 4),
        };
        self.sound_needs(rate, lanes) * if self.chip.ver >= 11 { 2 } else { 1 }
    }

    /// The picture on `port` runs: sound joins it if the monitor plays any.
    pub(super) fn sound_on(&mut self, port: usize) {
        let Some(gen) = self.chip.gen else { return };
        let Some(k) = self.lit.iter().position(|l| l.port == Some(port)) else { return };
        let Some((_, m)) = &self.ports[port].plugged else { return };
        let (l, io) = (&self.lit[k], &self.io);
        if m.eld.is_empty() || l.sound || l.trans == EDP {
            return;
        }
        let func = io.rd(tr(l.trans, TRANS_FUNC));
        let name = self.ports[port].name(gen);
        // Mode 1 is DVI, which has no room for sound; 3 a hub's link, where
        // the codec tells the monitors apart by their pipe.
        let mode = func >> 24 & 7;
        if func & ON == 0 || !matches!(mode, 0 | 2 | 3) {
            return self.note(format!("{name}: no sound, the monitor is driven as DVI"));
        }
        let mut khz = l.clock_khz;
        if !l.ours && mode == 0 {
            // The firmware's picture: which of the monitor's timings it is.
            let same = |t: &&Timing| (t.width(), t.height(), t.h[3]) == (l.width, l.height, l.htotal);
            let Some(t) = m.timings.iter().find(same) else { return self.note(format!("{name}: no sound, the firmware's timing is not known")) };
            khz = t.clock_khz;
        }
        let rate = if !l.dp {
            0
        } else if l.ours {
            l.rate
        } else {
            // The firmware's link, from how much faster than the pixels it is.
            let (m, n) = (io.rd(tr(l.trans, TRANS_LINK_M)) & 0xFF_FFFF, io.rd(tr(l.trans, TRANS_LINK_N)) & 0xFF_FFFF);
            let rate = l.clock_khz as u64 * n as u64 / m.max(1) as u64;
            if rate < 400_000 { 270_000 } else { 540_000 }
        };
        let need = self.sound_needs(rate, l.lanes);
        if self.cdclk_khz < need {
            return self.note(format!("{name}: no sound, the core clock is {} MHz of the {} it needs", self.cdclk_khz / 1000, need / 1000));
        }
        let (at, bits) = (l.trans as usize * 0x100, l.trans as u32 * 4);
        if l.dp && gen.ver() >= 11 {
            io.rmw(CONFIG_BE, 0, if gen.ver() == 11 { 1 << (20 - l.trans) } else { 1 << (24 + l.trans) });
        }
        io.rmw(PIN_ELD, 0, 4 << bits);
        io.us(20_000);
        io.rmw(PIN_ELD, 1 << bits, 0);
        if l.dp {
            io.rmw(CFG + at, N_INDEX | PIXEL_CLOCK | N_MASK | N_PROG | 1 << 3, N_INDEX);
        } else {
            let (code, n) = hdmi_clock(khz, gen.ver());
            let n = if n != 0 { N_PROG | (n >> 12) << 20 | (n & 0xFFF) << 4 } else { 0 };
            io.rmw(CFG + at, N_INDEX | PIXEL_CLOCK | N_MASK | N_PROG | 1 << 3, code << 16 | n);
            io.rmw(M_CTS + at, 1 << 21 | 1 << 20, 0);
        }
        // The address goes on by itself.
        io.rmw(ELD_CTRL + at, 0x1F << 5, 0);
        for i in 0..ELD_WORDS {
            let mut b: [u8; 4] = core::array::from_fn(|j| m.eld.get(i * 4 + j).copied().unwrap_or(0));
            if i == 1 {
                b[1] |= (l.dp as u8) << 2;
            }
            io.wr(EDID_DATA + at, u32::from_le_bytes(b));
        }
        io.rmw(PIN_ELD, 0, 1 << bits);
        self.lit[k].sound = true;
        self.note(format!("{name}: with sound"));
    }

    /// Before the picture of `l` stops.
    pub(super) fn sound_off(&self, l: &Lit) {
        if !l.sound {
            return;
        }
        let (io, at, bits) = (&self.io, l.trans as usize * 0x100, l.trans as u32 * 4);
        io.rmw(CFG + at, N_INDEX | N_MASK, N_PROG | if l.dp { N_INDEX } else { 0 });
        io.rmw(PIN_ELD, 1 << bits, 0);
        io.us(40_000);
        io.rmw(PIN_ELD, 4 << bits, 0);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hdmi_clocks() {
        use super::hdmi_clock;
        assert_eq!(hdmi_clock(148_500, 9), (9, 0));
        assert_eq!(hdmi_clock(74_180, 9), (6, 0));
        assert_eq!(hdmi_clock(297_000, 9), (1, 5120));
        assert_eq!(hdmi_clock(297_000, 12), (11, 5120));
        assert_eq!(hdmi_clock(594_000, 12), (13, 6144));
        assert_eq!(hdmi_clock(593_400, 13), (12, 5824));
        assert_eq!(hdmi_clock(154_000, 12), (1, 0));
    }
}
