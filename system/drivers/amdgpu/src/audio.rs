//! Sound through the monitor's cable: what the display engine does so that
//! the GPU's own HD Audio function (the `hda` driver's part) is heard.
//!
//! Each front end takes its samples from an endpoint, the codec's pin as the
//! display engine sees it. Here the endpoint gets the monitor's description,
//! which the codec then hands to `hda`, the front end gets the clocks and the
//! packets, and one of two dividers (DTO) makes the codec's 24 MHz.
//!
//! The sequence follows Linux's amdgpu display code (`dce_audio.c`,
//! `dce_stream_encoder.c`, `dcn30_afmt.c`, MIT licensed). It has never run on
//! a real card. Not here: waking the audio function through the power
//! controller, which Linux does on some Ryzen, and cutting the rates a short
//! blanking has no room for.

use crate::atom::Card;
use crate::dcn::{has, rd, set, wr, Dcn};
use crate::dcn_out::Sink;
use crate::monitor::Timing;
use alloc::format;

// The endpoint's own registers, behind an index: the same in every version.
const SPEAKERS: u32 = 0x25;
const DESCRIPTOR: u32 = 0x28;
const LIPSYNC: u32 = 0x37;
const HIGH_BIT_RATE: u32 = 0x38;
const SINK_INFO: u32 = 0x3a;
const HOT_PLUG: u32 = 0x54;
const CONFIGURATION: u32 = 0x56;

const UNGATED: u32 = 1;
const ENABLED: u32 = 1 << 31;

/// The endpoints an engine can have.
const ENDPOINTS: usize = 8;
/// 24 MHz in the dividers' unit, 100 Hz.
const CODEC_CLOCK: u32 = 240_000;

/// N and CTS for 32, 44.1 and 48 kHz at a pixel clock (HDMI 1.4b, 7.2.3).
pub(crate) fn regeneration(khz: u32) -> [(u32, u32); 3] {
    /// Pixel clocks in 10 kHz from-to, and the pairs that suit them.
    const TABLE: [(u32, u32, [(u32, u32); 3]); 9] = [
        (2517, 2518, [(4576, 28125), (7007, 31250), (6864, 28125)]),
        (7417, 7417, [(11648, 210_937), (17836, 234_375), (11648, 140_625)]),
        (14835, 14835, [(11648, 421_875), (8918, 234_375), (5824, 140_625)]),
        (29670, 29670, [(5824, 421_875), (4459, 234_375), (5824, 281_250)]),
        (29700, 29700, [(3072, 222_750), (4704, 247_500), (5120, 247_500)]),
        (59340, 59340, [(5824, 843_750), (8918, 937_500), (5824, 562_500)]),
        (59400, 59400, [(3072, 445_500), (9408, 990_000), (6144, 594_000)]),
        // 27 and 54 MHz times 1.001, of which the clock below loses the end.
        (2702, 2703, [(4096, 27027), (6272, 30030), (6144, 27027)]),
        (5405, 5405, [(4096, 54054), (6272, 60060), (6144, 54054)]),
    ];
    if let Some(l) = TABLE.iter().find(|l| (l.0..=l.1).contains(&(khz / 10))) {
        return l.2;
    }
    // CTS = clock * N / (128 * rate).
    [(4096, khz), (6272, (khz as u64 * 10 / 9) as u32), (6144, khz)]
}

/// The channels the speakers of a CTA speaker allocation take.
pub(crate) fn channels(speakers: u8) -> u32 {
    let has = |b: u32| speakers >> b & 1 != 0;
    let mut c = 0;
    if has(0) {
        c |= 3;
    }
    if has(1) {
        c |= 1 << 2;
    }
    if has(2) {
        c |= 1 << 3;
    }
    // The one in the middle behind moves up if there are two at its sides.
    match (has(3), has(4)) {
        (true, rc) => c |= 3 << 4 | (rc as u32) << 6,
        (false, true) => c |= 1 << 4,
        _ => {}
    }
    if has(5) || has(6) {
        c |= 3 << 6;
    }
    c
}

impl<C: Card> Dcn<C> {
    fn endpoint(&mut self, e: usize, index: u32) -> u32 {
        wr!(self, AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_INDEX[e], index);
        rd!(self, AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_DATA[e])
    }

    fn set_endpoint(&mut self, e: usize, index: u32, v: u32) {
        // The first engine wants to hear that it is a write.
        let write = (self.oldest() as u32) << 8;
        wr!(self, AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_INDEX[e], index | write);
        wr!(self, AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_DATA[e], v);
    }

    /// The endpoint of the front end's number, or else a free one that is
    /// wired to something.
    fn free_endpoint(&mut self, f: usize) -> Option<usize> {
        core::iter::once(f).chain(0..ENDPOINTS).find(|&e| {
            has!(self, AZF0ENDPOINT0_AZALIA_F0_CODEC_ENDPOINT_INDEX[e])
                && !self.sound.iter().any(|s| s.1 == e)
                && self.endpoint(e, CONFIGURATION) >> 30 != 1
        })
    }

    /// Everything about output `o`'s sound that comes before its link.
    pub(crate) fn sound_ready(&mut self, o: usize, t: &Timing) {
        let f = self.outs[o].front;
        let dp = matches!(self.outs[o].sink, Some(Sink::Dp(_)));
        let Some(m) = self.outs[o].monitor().filter(|m| m.eld.len() >= 20 && (dp || m.hdmi)) else { return };
        let eld = m.eld.clone();
        let Some(e) = self.free_endpoint(f) else {
            self.note(format!("{}: no free endpoint for its sound", self.outs[o].name()));
            return;
        };
        self.sound.push((o, e));

        // Once for all of them, but it does no harm.
        set!(self, AZALIA_F0_CODEC_FUNCTION_PARAMETER_SUPPORTED_SIZE_RATES[0], AUDIO_RATE_CAPABILITIES: 0x70);
        set!(self, AZALIA_F0_CODEC_FUNCTION_PARAMETER_POWER_STATES[0], CLKSTOP: 1, EPSS: 1);
        self.describe(e, &eld, dp);

        set!(self, DIG0_AFMT_CNTL[f], AFMT_AUDIO_CLOCK_EN: 1);
        set!(self, DIG0_AFMT_MEM_PWR[f], AFMT_MEM_PWR_FORCE: 0);
        set!(self, DIG0_AFMT_AUDIO_SRC_CONTROL[f], AFMT_AUDIO_SRC_SELECT: e);
        set!(self, DIG0_AFMT_AUDIO_PACKET_CONTROL[f], AFMT_60958_CS_UPDATE: 1);
        set!(
            self,
            DIG0_AFMT_AUDIO_PACKET_CONTROL2[f],
            AFMT_AUDIO_LAYOUT_OVRD: 0,
            AFMT_60958_OSF_OVRD: 0,
            AFMT_AUDIO_CHANNEL_ENABLE: channels(eld[7]),
        );
        set!(self, DIG0_AFMT_60958_0[f], AFMT_60958_CS_CLOCK_ACCURACY: 0);
        if dp {
            set!(self, DIG0_AFMT_INFOFRAME_CONTROL0[f], AFMT_AUDIO_INFO_UPDATE: 1);
            return;
        }
        // What fits in the blanking, after its own preamble and guard bands.
        let room = (t.h[3] - t.h[0]).saturating_sub(58 + 16) / 32;
        set!(self, DIG0_HDMI_AUDIO_PACKET_CONTROL[f], HDMI_AUDIO_PACKETS_PER_LINE: room.min(31), HDMI_AUDIO_DELAY_EN: 1);
        set!(self, DIG0_HDMI_ACR_PACKET_CONTROL[f], HDMI_ACR_AUTO_SEND: 1, HDMI_ACR_SOURCE: 0, HDMI_ACR_AUDIO_PRIORITY: 0);
        let [a, b, c] = regeneration(t.clock_khz);
        set!(self, DIG0_HDMI_ACR_32_0[f], HDMI_ACR_CTS_32: a.1);
        set!(self, DIG0_HDMI_ACR_32_1[f], HDMI_ACR_N_32: a.0);
        set!(self, DIG0_HDMI_ACR_44_0[f], HDMI_ACR_CTS_44: b.1);
        set!(self, DIG0_HDMI_ACR_44_1[f], HDMI_ACR_N_44: b.0);
        set!(self, DIG0_HDMI_ACR_48_0[f], HDMI_ACR_CTS_48: c.1);
        set!(self, DIG0_HDMI_ACR_48_1[f], HDMI_ACR_N_48: c.0);
        set!(self, DIG0_AFMT_60958_0[f], AFMT_60958_CS_CHANNEL_NUMBER_L: 1);
        set!(self, DIG0_AFMT_60958_1[f], AFMT_60958_CS_CHANNEL_NUMBER_R: 2);
        set!(
            self,
            DIG0_AFMT_60958_2[f],
            AFMT_60958_CS_CHANNEL_NUMBER_2: 3,
            AFMT_60958_CS_CHANNEL_NUMBER_3: 4,
            AFMT_60958_CS_CHANNEL_NUMBER_4: 5,
            AFMT_60958_CS_CHANNEL_NUMBER_5: 6,
            AFMT_60958_CS_CHANNEL_NUMBER_6: 7,
            AFMT_60958_CS_CHANNEL_NUMBER_7: 8,
        );
    }

    /// The monitor's description, where the codec looks for it.
    fn describe(&mut self, e: usize, eld: &[u8], dp: bool) {
        let v = self.endpoint(e, HOT_PLUG);
        self.set_endpoint(e, HOT_PLUG, v | UNGATED);
        let v = self.endpoint(e, SPEAKERS) & !(0x7f | 0b11 << 16 | 1 << 18);
        self.set_endpoint(e, SPEAKERS, v | (eld[7] & 0x7f) as u32 | if dp { 1 << 17 } else { 1 << 16 });

        let name = &eld[20..][..(eld[4] & 0x1f) as usize];
        let formats = &eld[20 + name.len()..][..(eld[5] >> 4) as usize * 3];
        for code in 1..=14u8 {
            // One bit audio and DST have no place here.
            let known = formats.chunks_exact(3).filter(|d| d[0] >> 3 & 0xf == code && code != 9 && code != 13);
            let v = known.max_by_key(|d| d[0] & 7).map_or(0, |d| {
                let stereo = if code == 1 { d[1] as u32 } else { 0 };
                (d[0] & 7) as u32 | (d[1] as u32) << 8 | (d[2] as u32) << 16 | stereo << 24
            });
            self.set_endpoint(e, DESCRIPTOR + code as u32 - 1, v);
        }
        self.set_endpoint(e, LIPSYNC, 0);
        self.set_endpoint(e, HIGH_BIT_RATE, 0);

        let word = |a: &[u8]| (0..4).fold(0, |v, i| v | (a.get(i).copied().unwrap_or(0) as u32) << (8 * i));
        self.set_endpoint(e, SINK_INFO, word(&eld[16..20]));
        self.set_endpoint(e, SINK_INFO + 1, name.len() as u32 + 1);
        // The port, any number that tells it from the others.
        self.set_endpoint(e, SINK_INFO + 2, e as u32 + 1);
        self.set_endpoint(e, SINK_INFO + 3, 0);
        for i in 0..5 {
            self.set_endpoint(e, SINK_INFO + 4 + i, word(name.get(i as usize * 4..).unwrap_or(&[])));
        }
        let v = self.endpoint(e, HOT_PLUG);
        self.set_endpoint(e, HOT_PLUG, v & !UNGATED);
    }

    /// Tells the codec whether there is a monitor.
    fn plug(&mut self, e: usize, on: bool) {
        let v = self.endpoint(e, HOT_PLUG) & !ENABLED | UNGATED;
        let v = v | if on { ENABLED } else { 0 };
        self.set_endpoint(e, HOT_PLUG, v);
        self.set_endpoint(e, HOT_PLUG, v & !UNGATED);
    }

    /// Output `o`'s picture is up: the samples may go.
    pub(crate) fn sound_on(&mut self, o: usize) {
        let Some(&(_, e)) = self.sound.iter().find(|s| s.0 == o) else { return };
        let f = self.outs[o].front;
        self.codec_clock();
        self.plug(e, true);
        if matches!(self.outs[o].sink, Some(Sink::Dp(_))) {
            set!(self, DP0_DP_SEC_AUD_N[f], DP_SEC_AUD_N: 0x8000);
            // The hardware measures the audio clock.
            set!(self, DP0_DP_SEC_TIMESTAMP[f], DP_SEC_TIMESTAMP_MODE: 1);
            set!(self, DP0_DP_SEC_CNTL[f], DP_SEC_ASP_ENABLE: 1);
            set!(self, DP0_DP_SEC_CNTL[f], DP_SEC_ATP_ENABLE: 1, DP_SEC_AIP_ENABLE: 1);
            set!(self, DP0_DP_SEC_CNTL[f], DP_SEC_STREAM_ENABLE: 1);
        }
        set!(self, DIG0_AFMT_AUDIO_PACKET_CONTROL[f], AFMT_AUDIO_SAMPLE_SEND: 1);
    }

    /// Before output `o`'s picture goes.
    pub(crate) fn sound_off(&mut self, o: usize) {
        let Some(k) = self.sound.iter().position(|s| s.0 == o) else { return };
        let (_, e) = self.sound.remove(k);
        let f = self.outs[o].front;
        set!(self, DIG0_AFMT_AUDIO_PACKET_CONTROL[f], AFMT_AUDIO_SAMPLE_SEND: 0);
        // Nothing else of ours goes in DisplayPort's secondary packets.
        wr!(self, DP0_DP_SEC_CNTL[f], 0);
        self.plug(e, false);
        set!(self, DIG0_AFMT_CNTL[f], AFMT_AUDIO_CLOCK_EN: 0);
        self.codec_clock();
    }

    /// The codec has one clock for all: from an HDMI monitor's pixels if there
    /// is one with sound, or else from DisplayPort's reference.
    fn codec_clock(&mut self) {
        let hdmi = self.lit.iter().find(|l| self.sound.iter().any(|s| s.0 == l.output) && matches!(self.outs[l.output].sink, Some(Sink::Tmds(_))));
        if let Some((pipe, khz)) = hdmi.map(|l| (l.pipe, l.timing.clock_khz)) {
            // The source comes first, or old cards stay silent.
            set!(self, DCCG_AUDIO_DTO_SOURCE[0], DCCG_AUDIO_DTO0_SOURCE_SEL: pipe, DCCG_AUDIO_DTO_SEL: 0);
            set!(self, DCCG_AUDIO_DTO0_MODULE[0], DCCG_AUDIO_DTO0_MODULE: khz * 10);
            set!(self, DCCG_AUDIO_DTO0_PHASE[0], DCCG_AUDIO_DTO0_PHASE: CODEC_CLOCK);
        } else if !self.sound.is_empty() {
            set!(self, DCCG_AUDIO_DTO_SOURCE[0], DCCG_AUDIO_DTO_SEL: 1, DCCG_AUDIO_DTO2_USE_512FBR_DTO: 1);
            // The second divider, after the first.
            set!(self, DCCG_AUDIO_DTO0_MODULE[1], DCCG_AUDIO_DTO0_MODULE: self.dp_ref_khz * 10);
            set!(self, DCCG_AUDIO_DTO0_PHASE[1], DCCG_AUDIO_DTO0_PHASE: CODEC_CLOCK);
        }
    }
}
