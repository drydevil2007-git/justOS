/*
 * Hyper-V's synthetic keyboard and mouse.
 *
 *   -device hv-kbd,instanceid=...    -device hv-mouse,instanceid=...
 *
 * They take the monitor's sendkey, mouse_move and mouse_button. Mistakes are
 * reported on stderr with a "hyperv:" prefix.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */
#include "qemu/osdep.h"
#include "qemu/bswap.h"
#include "qemu/error-report.h"
#include "qemu/module.h"
#include "qapi/error.h"
#include "hw/hyperv/vmbus.h"
#include "hw/hyperv/vmbus-proto.h"
#include "ui/input.h"

#define TYPE_HV_INPUT "hv-input"
#define TYPE_HV_KBD "hv-kbd"
#define TYPE_HV_MOUSE "hv-mouse"
OBJECT_DECLARE_SIMPLE_TYPE(HvInput, HV_INPUT)

enum { MOUSE_REQUEST, MOUSE_RESPONSE, MOUSE_INFO, MOUSE_ACK, MOUSE_REPORT };

struct HvInput {
    VMBusDevice parent;
    VMBusChannel *chan;
    QemuInputHandlerState *hs;
    /* Reports may be sent. */
    bool ready;
    uint8_t buttons;
    uint16_t x, y;
    int8_t wheel;
};

/* The absolute mouse Hyper-V has: buttons, X, Y, wheel. */
static const uint8_t report_desc[] = {
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09,
    0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01,
    0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30,
    0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81,
    0x02, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81,
    0x06, 0xC0, 0xC0,
};

static void to_guest(HvInput *s, void *msg, size_t len)
{
    if (vmbus_channel_reserve(s->chan, 0, len)) {
        error_report("hyperv: input: the ring is full, an event is lost");
        return;
    }
    vmbus_channel_send(s->chan, VMBUS_PACKET_DATA_INBAND, NULL, 0, msg, len, false, 0);
}

static void kbd_request(HvInput *s, VMBusChanReq *r)
{
    uint32_t *m = r->msg;
    uint32_t a[2] = { 2, 1 };

    if (r->msglen < 8 || m[0] != 1) {
        error_report("hyperv: keyboard: unknown message %u", r->msglen ? m[0] : 0);
        return;
    }
    a[1] = m[1] == 0x10000;
    s->ready = a[1];
    to_guest(s, a, sizeof(a));
}

static void mouse_send(HvInput *s, uint32_t type, const void *body, uint32_t len)
{
    uint32_t m[64] = { 1, 8 + len, type, len };

    memcpy(m + 4, body, len);
    to_guest(s, m, 16 + len);
}

static void mouse_request(HvInput *s, VMBusChanReq *r)
{
    uint32_t *m = r->msg;

    if (r->msglen < 16 || m[0] != 1 || m[1] + 8 > r->msglen) {
        error_report("hyperv: mouse: bad pipe header");
        return;
    }
    if (m[2] == MOUSE_REQUEST) {
        uint8_t ok[8] = { 0, 0, 2, 0, 1 };
        uint8_t info[32 + 9 + sizeof(report_desc)] = { 0 };

        if (m[3] != 4 || m[4] != 0x20000) {
            error_report("hyperv: mouse: version %x", m[4]);
            ok[4] = 0;
        }
        mouse_send(s, MOUSE_RESPONSE, ok, 5);
        stl_le_p(info, 32);
        stw_le_p(info + 4, 0x45E);
        stw_le_p(info + 6, 0x621);
        info[32] = 9;
        info[33] = 0x21;
        info[37] = 1;
        info[38] = 0x22;
        stw_le_p(info + 39, sizeof(report_desc));
        memcpy(info + 41, report_desc, sizeof(report_desc));
        mouse_send(s, MOUSE_INFO, info, sizeof(info));
    } else if (m[2] == MOUSE_ACK) {
        s->ready = true;
    } else {
        error_report("hyperv: mouse: unknown message %u", m[2]);
    }
}

static bool is_mouse(HvInput *s)
{
    return object_dynamic_cast(OBJECT(s), TYPE_HV_MOUSE);
}

static void notify(VMBusChannel *chan)
{
    HvInput *s = HV_INPUT(vmbus_channel_device(chan));
    VMBusChanReq *r;

    /*
     * The guest does not signal while the read index it sees shows that the
     * host still reads: look again once the new index is out.
     */
    while (!vmbus_channel_recv_start(chan)) {
        while ((r = vmbus_channel_recv_peek(chan, sizeof(*r)))) {
            vmbus_channel_recv_pop(chan);
            if (r->pkt_type != VMBUS_PACKET_DATA_INBAND) {
                error_report("hyperv: input: packet of type %u", r->pkt_type);
            } else if (is_mouse(s)) {
                mouse_request(s, r);
            } else {
                kbd_request(s, r);
            }
            vmbus_free_req(r);
        }
        if (vmbus_channel_recv_done(chan) <= 0) {
            break;
        }
    }
}

static void key_event(DeviceState *dev, QemuConsole *src, InputEvent *evt)
{
    HvInput *s = HV_INPUT(dev);
    InputKeyEvent *key = evt->u.key.data;
    int codes[8], n = qemu_input_key_value_to_scancode(key->key, key->down, codes);
    uint32_t info = 0;

    if (!s->ready || !vmbus_channel_is_open(s->chan)) {
        return;
    }
    for (int i = 0; i < n; i++) {
        if (codes[i] == 0xE0) {
            info |= 4;
        } else if (codes[i] == 0xE1) {
            info |= 8;
        } else {
            uint32_t m[4] = { 3, codes[i] & 0x7F, info | (codes[i] & 0x80 ? 2 : 0) };

            to_guest(s, m, 12);
        }
    }
}

static void mouse_event(DeviceState *dev, QemuConsole *src, InputEvent *evt)
{
    HvInput *s = HV_INPUT(dev);

    if (evt->type == INPUT_EVENT_KIND_ABS) {
        InputMoveEvent *m = evt->u.abs.data;

        *(m->axis == INPUT_AXIS_X ? &s->x : &s->y) = m->value;
    } else {
        InputBtnEvent *b = evt->u.btn.data;
        int bit = b->button == INPUT_BUTTON_LEFT ? 1 : b->button == INPUT_BUTTON_RIGHT ? 2 :
                  b->button == INPUT_BUTTON_MIDDLE ? 4 : 0;

        if (b->button == INPUT_BUTTON_WHEEL_UP && b->down) {
            s->wheel++;
        } else if (b->button == INPUT_BUTTON_WHEEL_DOWN && b->down) {
            s->wheel--;
        }
        s->buttons = b->down ? s->buttons | bit : s->buttons & ~bit;
    }
}

static void mouse_sync(DeviceState *dev)
{
    HvInput *s = HV_INPUT(dev);
    uint8_t r[6] = { s->buttons, s->x, s->x >> 8, s->y, s->y >> 8, s->wheel };

    s->wheel = 0;
    if (s->ready && vmbus_channel_is_open(s->chan)) {
        mouse_send(s, MOUSE_REPORT, r, sizeof(r));
    }
}

static QemuInputHandler kbd_handler = {
    .name = "Hyper-V keyboard",
    .mask = INPUT_EVENT_MASK_KEY,
    .event = key_event,
};

static QemuInputHandler mouse_handler = {
    .name = "Hyper-V mouse",
    .mask = INPUT_EVENT_MASK_BTN | INPUT_EVENT_MASK_ABS,
    .event = mouse_event,
    .sync = mouse_sync,
};

static int opened(VMBusChannel *chan)
{
    HvInput *s = HV_INPUT(vmbus_channel_device(chan));

    s->chan = chan;
    s->ready = false;
    qemu_input_handler_activate(s->hs);
    return 0;
}

static void closed(VMBusChannel *chan)
{
    HvInput *s = HV_INPUT(vmbus_channel_device(chan));

    s->ready = false;
    qemu_input_handler_deactivate(s->hs);
}

static void realize(VMBusDevice *vdev, Error **errp)
{
    HvInput *s = HV_INPUT(vdev);

    s->hs = qemu_input_handler_register(DEVICE(s), is_mouse(s) ? &mouse_handler : &kbd_handler);
}

static uint16_t channels(VMBusDevice *vdev)
{
    return 1;
}

static void class_init(ObjectClass *klass, void *data)
{
    VMBusDeviceClass *vdc = VMBUS_DEVICE_CLASS(klass);

    set_bit(DEVICE_CATEGORY_INPUT, DEVICE_CLASS(klass)->categories);
    if (data) {
        qemu_uuid_parse(data, &vdc->classid);
    }
    vdc->vmdev_realize = realize;
    vdc->num_channels = channels;
    vdc->open_channel = opened;
    vdc->close_channel = closed;
    vdc->chan_notify_cb = notify;
}

static const TypeInfo types[] = {
    {
        .name = TYPE_HV_INPUT,
        .parent = TYPE_VMBUS_DEVICE,
        .instance_size = sizeof(HvInput),
        .abstract = true,
        .class_init = class_init,
    }, {
        .name = TYPE_HV_KBD,
        .parent = TYPE_HV_INPUT,
        .class_init = class_init,
        .class_data = (void *)"f912ad6d-2b17-48ea-bd65-f927a61c7684",
    }, {
        .name = TYPE_HV_MOUSE,
        .parent = TYPE_HV_INPUT,
        .class_init = class_init,
        .class_data = (void *)"cfa8b69e-5b4a-4cc0-b98b-8ba1a1f3f95a",
    },
};
DEFINE_TYPES(types)
