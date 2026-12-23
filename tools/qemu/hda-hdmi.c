/*
 * The HD Audio codec of a graphics card, for the tests of justOS's hda
 * driver: one converter and two HDMI/DisplayPort pins, the first with a
 * monitor that plays sound. QEMU has analog codecs only.
 *
 * -device hda-hdmi,audiodev=X[,plug-after=MS][,unplug-after=MS][,vendor=N]
 *
 * What the converter plays goes to the audiodev only while the pin is on, the
 * monitor there, and an audio info frame is being sent, as on a real card.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */
#include "qemu/osdep.h"
#include "qemu/module.h"
#include "qemu/timer.h"
#include "qapi/error.h"
#include "hw/qdev-properties.h"
#include "audio/audio.h"
#include "../audio/intel-hda.h"

#define TYPE_HDA_HDMI "hda-hdmi"
OBJECT_DECLARE_SIMPLE_TYPE(HDAHdmiState, HDA_HDMI)

enum { ROOT, AFG, CONVERTER, PIN, EMPTY_PIN, LAST = EMPTY_PIN };

struct HDAHdmiState {
    HDACodecDevice hda;
    QEMUSoundCard card;
    SWVoiceOut *voice;
    uint32_t vendor, plug_after, unplug_after;
    uint32_t stream, format, digital, control, channels;
    uint32_t dip_index, dip_xmit;
    uint8_t dip[32];
    bool running[16];
    uint8_t buf[512];
    uint32_t left;
};

static const char monitor[] = "TEST MONITOR";

static bool plugged(HDAHdmiState *s)
{
    int64_t ms = qemu_clock_get_ms(QEMU_CLOCK_VIRTUAL);
    return ms >= s->plug_after && (!s->unplug_after || ms < s->unplug_after);
}

/* A frame for sound: its header, and a checksum that comes out right. */
static bool frame_ok(HDAHdmiState *s)
{
    uint8_t sum = 0;
    for (int i = 0; i < 14; i++) {
        sum += s->dip[i];
    }
    return s->dip_xmit == 0xC0 && s->dip[0] == 0x84 && s->dip[1] == 1 && s->dip[2] == 10 && sum == 0;
}

static bool sounding(HDAHdmiState *s)
{
    return s->stream && s->running[s->stream] && s->digital & 1 && s->control & 0x40 &&
           s->channels == 1 && s->format == 0x11 && plugged(s) && frame_ok(s);
}

static void update(HDAHdmiState *s)
{
    AUD_set_active_out(s->voice, s->stream && s->running[s->stream]);
}

static void out_cb(void *opaque, int avail)
{
    HDAHdmiState *s = opaque;

    while (avail > 0) {
        if (!s->left) {
            if (!hda_codec_xfer(&s->hda, s->stream, true, s->buf, sizeof(s->buf))) {
                return;
            }
            if (!sounding(s)) {
                memset(s->buf, 0, sizeof(s->buf));
            }
            s->left = sizeof(s->buf);
        }
        int n = AUD_write(s->voice, s->buf + sizeof(s->buf) - s->left, MIN(s->left, avail));
        if (!n) {
            return;
        }
        s->left -= n;
        avail -= n;
    }
}

static uint32_t eld(uint32_t i)
{
    uint8_t b[128] = { 2 << 3, 0, 8, 0, sizeof(monitor) - 1, 1 << 4, 0, 1 };

    memcpy(b + 20, monitor, sizeof(monitor) - 1);
    memcpy(b + 20 + sizeof(monitor) - 1, "\x09\x07\x07", 3);
    return 1u << 31 | b[i & 127];
}

static uint32_t parameter(HDAHdmiState *s, uint32_t nid, uint32_t p)
{
    bool pin = nid == PIN || nid == EMPTY_PIN;

    switch (p) {
    case 0x00:
        return nid == ROOT ? s->vendor : 0;
    case 0x02:
        return nid == ROOT ? 0x100000 : 0;
    case 0x04:
        return nid == ROOT ? AFG << 16 | 1 : nid == AFG ? CONVERTER << 16 | (LAST - CONVERTER + 1) : 0;
    case 0x05:
        return nid == AFG ? 1 : 0;
    case 0x09:
        return nid == CONVERTER ? 0x211 : pin ? 4 << 20 | 0x301 : 0;
    case 0x0A:
        return 1 << 17 | 1 << 6;
    case 0x0B:
        return 1;
    case 0x0C:
        return pin ? 1 << 7 | 1 << 4 | 1 << 2 : 0;
    case 0x0E:
        return pin;
    }
    return 0;
}

static void hdmi_command(HDACodecDevice *hda, uint32_t nid, uint32_t data)
{
    HDAHdmiState *s = HDA_HDMI(hda);
    uint32_t verb = data >> 8 & 0xFFF, p = data & 0xFF, r = 0;

    if (data >> 16 < 7) {
        if (data >> 16 == 2 && nid == CONVERTER) {
            s->format = data & 0xFFFF;
        }
    } else if (verb == 0xF00) {
        r = parameter(s, nid, p);
    } else if (nid == CONVERTER && verb == 0x706) {
        s->stream = p >> 4;
        update(s);
    } else if (nid == CONVERTER && verb == 0x70D) {
        s->digital = p;
    } else if (nid == CONVERTER && verb == 0x72D) {
        s->channels = p;
    } else if (verb == 0xF02) {
        r = CONVERTER;
    } else if (verb == 0xF1C) {
        r = 0x18560010;
    } else if (nid == PIN) {
        switch (verb) {
        case 0x707:
            s->control = p;
            break;
        case 0xF09:
            r = plugged(s) ? 3u << 30 : 0;
            break;
        case 0xF2E:
            r = p == 8 ? 128 : 0;
            break;
        case 0xF2F:
            r = plugged(s) ? eld(p) : 0;
            break;
        case 0x730:
            s->dip_index = p & 31;
            break;
        case 0x731:
            s->dip[s->dip_index] = p;
            s->dip_index = (s->dip_index + 1) & 31;
            break;
        case 0x732:
            s->dip_xmit = p;
            break;
        }
    }
    hda_codec_response(hda, true, r);
}

static void hdmi_stream(HDACodecDevice *hda, uint32_t stnr, bool running, bool output)
{
    HDAHdmiState *s = HDA_HDMI(hda);

    if (output) {
        s->running[stnr & 15] = running;
        update(s);
    }
}

static void hdmi_init(HDACodecDevice *hda, Error **errp)
{
    HDAHdmiState *s = HDA_HDMI(hda);
    struct audsettings as = { 48000, 2, AUDIO_FORMAT_S16, 0 };

    if (!AUD_register_card("hda-hdmi", &s->card, errp)) {
        return;
    }
    s->voice = AUD_open_out(&s->card, NULL, "hdmi", s, out_cb, &as);
}

static void hdmi_exit(HDACodecDevice *hda)
{
    HDAHdmiState *s = HDA_HDMI(hda);

    AUD_close_out(&s->card, s->voice);
    AUD_remove_card(&s->card);
}

static void hdmi_reset(DeviceState *dev)
{
    HDAHdmiState *s = HDA_HDMI(dev);

    s->stream = s->format = s->digital = s->control = s->channels = 0;
    s->dip_index = s->dip_xmit = s->left = 0;
    memset(s->dip, 0, sizeof(s->dip));
    memset(s->running, 0, sizeof(s->running));
    update(s);
}

static Property hdmi_properties[] = {
    DEFINE_AUDIO_PROPERTIES(HDAHdmiState, card),
    DEFINE_PROP_UINT32("vendor", HDAHdmiState, vendor, 0x80862809),
    DEFINE_PROP_UINT32("plug-after", HDAHdmiState, plug_after, 0),
    DEFINE_PROP_UINT32("unplug-after", HDAHdmiState, unplug_after, 0),
    DEFINE_PROP_END_OF_LIST(),
};

static void hdmi_class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    HDACodecDeviceClass *k = HDA_CODEC_DEVICE_CLASS(klass);

    k->init = hdmi_init;
    k->exit = hdmi_exit;
    k->command = hdmi_command;
    k->stream = hdmi_stream;
    dc->desc = "HDA codec of a graphics card (HDMI)";
    set_bit(DEVICE_CATEGORY_SOUND, dc->categories);
    dc->reset = hdmi_reset;
    device_class_set_props(dc, hdmi_properties);
}

static const TypeInfo hdmi_info = {
    .name = TYPE_HDA_HDMI,
    .parent = TYPE_HDA_CODEC_DEVICE,
    .instance_size = sizeof(HDAHdmiState),
    .class_init = hdmi_class_init,
};

static void hdmi_register(void)
{
    type_register_static(&hdmi_info);
}
type_init(hdmi_register)
