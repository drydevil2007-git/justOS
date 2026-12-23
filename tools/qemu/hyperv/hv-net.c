/*
 * Hyper-V's synthetic network card (NetVSP), strict about the order of the
 * setup and about what it is sent.
 *
 *   -device hv-net,instanceid=...,netdev=...,mac=...
 *
 * "nvs" is the newest NVS version accepted. The monitor's set_link becomes
 * RNDIS media status indications. Mistakes are reported on stderr with a
 * "hyperv:" prefix.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */
#include "qemu/osdep.h"
#include "qemu/bswap.h"
#include "qemu/error-report.h"
#include "qemu/iov.h"
#include "qemu/module.h"
#include "qapi/error.h"
#include "hw/hyperv/vmbus.h"
#include "hw/hyperv/vmbus-proto.h"
#include "hw/qdev-properties.h"
#include "net/net.h"
#include "net/eth.h"

#define TYPE_HV_NET "hv-net"
OBJECT_DECLARE_SIMPLE_TYPE(HvNet, HV_NET)

enum {
    NVS_INIT = 1, NVS_INIT_RESP = 2, NVS_NDIS_INIT = 100, NVS_RXBUF_CONN = 101,
    NVS_RXBUF_RESP = 102, NVS_RXBUF_DISCONN = 103, NVS_CHIM_CONN = 104,
    NVS_CHIM_RESP = 105, NVS_CHIM_DISCONN = 106, NVS_RNDIS = 107,
    NVS_RNDIS_ACK = 108, NVS_NDIS_CONF = 125,
};
enum {
    RNDIS_PACKET = 1, RNDIS_INIT = 2, RNDIS_HALT = 3, RNDIS_QUERY = 4,
    RNDIS_SET = 5, RNDIS_STATUS = 7, RNDIS_KEEPALIVE = 8,
};

#define SLOT 1728
#define SLOTS_MAX 4096
/* The number of the receive buffer in transfer page packets. */
#define RXBUF_ID 0xCAFE

struct HvNet {
    VMBusDevice parent;
    NICState *nic;
    NICConf conf;
    uint32_t newest;

    VMBusChannel *chan;
    uint32_t nvs;
    bool ndis, conf_done, rndis;
    VMBusGpadl *rxbuf;
    uint32_t slots, next;
    bool busy[SLOTS_MAX];
    uint32_t filter;
};

static void answer(VMBusChanReq *r, void *msg, size_t len)
{
    if (vmbus_channel_reserve(r->chan, 0, len)) {
        error_report("hyperv: network: no room for an answer");
        return;
    }
    vmbus_channel_send_completion(r, msg, len);
}

/* An RNDIS message for the guest, through the receive buffer. */
static bool to_guest(HvNet *s, bool control, const struct iovec *iov, int cnt)
{
    size_t len = iov_size(iov, cnt);
    uint32_t need = DIV_ROUND_UP(len, SLOT), at, i;
    struct QEMU_PACKED {
        uint16_t id;
        uint8_t owned, rsvd;
        uint32_t ranges, len, offset;
    } desc = { .id = RXBUF_ID, .ranges = 1, .len = len };
    uint32_t nvs[8] = { NVS_RNDIS, control, 0xFFFFFFFF, 0 };

    if (!s->rxbuf || !vmbus_channel_is_open(s->chan)) {
        return false;
    }
    at = s->next + need > s->slots ? 0 : s->next;
    for (i = 0; i < need; i++) {
        if (s->busy[at + i]) {
            return false;
        }
    }
    if (vmbus_channel_reserve(s->chan, sizeof(desc), sizeof(nvs))) {
        return false;
    }
    desc.offset = at * SLOT;
    if (vmbus_iov_to_gpadl(s->chan, s->rxbuf, desc.offset, iov, cnt) < 0) {
        error_report("hyperv: network: the receive buffer can't be written");
        return false;
    }
    /* The slots are free again once the guest completes the packet. */
    for (i = 0; i < need; i++) {
        s->busy[at + i] = true;
    }
    s->next = at + need;
    vmbus_channel_send(s->chan, VMBUS_PACKET_DATA_USING_XFER_PAGES, &desc, sizeof(desc), nvs,
                       sizeof(nvs), true, (uint64_t)need << 32 | at | 0xA5ull << 56);
    return true;
}

static void acked(HvNet *s, VMBusChanReq *r)
{
    uint32_t at = r->transaction_id, need = (r->transaction_id >> 32) & 0xFFFFFF, i;
    uint32_t *m = r->msg;

    if (r->transaction_id >> 56 != 0xA5 || at + need > s->slots || !need || !s->busy[at]) {
        error_report("hyperv: network: completion of a packet never sent: %" PRIx64,
                     r->transaction_id);
        return;
    }
    if (r->msglen < 8 || m[0] != NVS_RNDIS_ACK || m[1] != 1) {
        error_report("hyperv: network: a completion without its RNDIS_ACK");
    }
    for (i = 0; i < need; i++) {
        s->busy[at + i] = false;
    }
    qemu_flush_queued_packets(qemu_get_queue(s->nic));
}

static void control_reply(HvNet *s, const void *msg, size_t len)
{
    struct iovec iov = { .iov_base = (void *)msg, .iov_len = len };

    if (!to_guest(s, true, &iov, 1)) {
        error_report("hyperv: network: a control message was lost");
    }
}

static void media_status(HvNet *s, bool up)
{
    uint32_t m[5] = { RNDIS_STATUS, sizeof(m), up ? 0x4001000B : 0x4001000C };

    control_reply(s, m, sizeof(m));
}

static void control(HvNet *s, uint32_t *m, size_t len)
{
    uint32_t r[32] = { 0 };
    uint32_t info = 0;

    if (len < 12 || m[1] > len || m[1] < 12) {
        error_report("hyperv: network: bad length of a control message");
        return;
    }
    if (m[0] != RNDIS_INIT && !s->rndis) {
        error_report("hyperv: network: RNDIS message %u before the initialization", m[0]);
        return;
    }
    r[0] = m[0] | 0x80000000;
    r[2] = m[2];
    switch (m[0]) {
    case RNDIS_INIT:
        if (m[1] < 24 || m[3] != 1) {
            error_report("hyperv: network: bad RNDIS initialization");
        }
        s->rndis = true;
        r[1] = 52;
        r[4] = 1;            /* version 1.0 */
        r[6] = 1;            /* connectionless */
        r[8] = 8;            /* packets per transfer */
        r[9] = 0xEFFFFFFF;   /* largest transfer */
        r[10] = 3;           /* alignment */
        break;
    case RNDIS_HALT:
        s->rndis = false;
        return;
    case RNDIS_QUERY:
        switch (m[3]) {
        case 0x01010101: /* permanent address */
        case 0x01010102:
            memcpy(&r[6], s->conf.macaddr.a, 6);
            info = 6;
            break;
        case 0x00010106: /* largest frame */
            r[6] = 1500;
            info = 4;
            break;
        case 0x00010114: /* link: 0 is connected */
            r[6] = qemu_get_queue(s->nic)->link_down;
            info = 4;
            break;
        default:
            r[3] = 0xC00000BB;
            break;
        }
        r[1] = 24 + info;
        r[4] = info;
        r[5] = info ? 16 : 0;
        break;
    case RNDIS_SET:
        r[1] = 16;
        if (m[1] < 28 || m[4] + m[5] + 8 > m[1]) {
            r[3] = 0xC0010015;
        } else if (m[3] == 0x0001010E) {
            s->filter = ldl_le_p((uint8_t *)m + 8 + m[5]);
            qemu_flush_queued_packets(qemu_get_queue(s->nic));
        } else {
            r[3] = 0xC00000BB;
        }
        break;
    case RNDIS_KEEPALIVE:
        r[1] = 16;
        break;
    default:
        error_report("hyperv: network: unknown RNDIS message %x", m[0]);
        return;
    }
    control_reply(s, r, r[1]);
}

static bool data(HvNet *s, uint8_t *b, size_t len)
{
    uint32_t *m = (uint32_t *)b;

    if (!s->rndis) {
        error_report("hyperv: network: a frame before the RNDIS initialization");
        return false;
    }
    if (len < 44 || m[0] != RNDIS_PACKET || m[1] != len) {
        error_report("hyperv: network: bad header of a frame: type %u, %u of %zu bytes", m[0], m[1],
                     len);
        return false;
    }
    if (m[2] < 36 || (uint64_t)m[2] + 8 + m[3] > len || m[3] < 14 || m[3] > 1518) {
        error_report("hyperv: network: a frame outside its message: %u at %u", m[3], m[2]);
        return false;
    }
    qemu_send_packet(qemu_get_queue(s->nic), b + 8 + m[2], m[3]);
    return true;
}

static void rndis(HvNet *s, VMBusChanReq *r)
{
    uint32_t *m = r->msg;
    uint32_t ack[8] = { NVS_RNDIS_ACK, 2 };
    g_autofree uint32_t *buf = NULL;
    size_t len;

    if (r->pkt_type != VMBUS_PACKET_DATA_USING_GPA_DIRECT) {
        error_report("hyperv: network: an RNDIS message without pages");
        return;
    }
    if (m[2] != 0xFFFFFFFF || m[3] || m[1] > 1) {
        error_report("hyperv: network: there is no send buffer");
        goto out;
    }
    if (!s->rxbuf || !s->ndis) {
        error_report("hyperv: network: an RNDIS message before the setup");
        goto out;
    }
    len = r->sgl.size;
    if (len > 64 * 1024) {
        error_report("hyperv: network: an RNDIS message of %zu bytes", len);
        goto out;
    }
    buf = g_malloc0(ROUND_UP(len, 4) + 64);
    if (dma_buf_write(buf, len, NULL, &r->sgl, MEMTXATTRS_UNSPECIFIED)) {
        error_report("hyperv: network: a message can't be read");
        goto out;
    }
    ack[1] = 1;
    if (m[1]) {
        control(s, buf, len);
    } else if (!data(s, (uint8_t *)buf, len)) {
        ack[1] = 2;
    }
out:
    if (r->need_comp) {
        answer(r, ack, sizeof(ack));
    }
}

static void request(HvNet *s, VMBusChanReq *r)
{
    uint32_t *m = r->msg;
    uint32_t a[10] = { 0 };

    if (r->pkt_type == VMBUS_PACKET_COMP) {
        return acked(s, r);
    }
    if (r->msglen < 32) {
        error_report("hyperv: network: a message of %u bytes gets no answer", r->msglen);
        return;
    }
    if (m[0] != NVS_INIT && !s->nvs) {
        error_report("hyperv: network: message %u before the version", m[0]);
        return;
    }
    switch (m[0]) {
    case NVS_INIT:
        a[0] = NVS_INIT_RESP;
        if (m[1] <= s->newest && m[2] >= m[1]) {
            s->nvs = m[1];
            a[1] = m[1];
            a[3] = 1;
        } else {
            a[3] = 2;
        }
        return answer(r, a, 32);
    case NVS_NDIS_CONF:
        if (s->nvs < 0x30002) {
            error_report("hyperv: network: NDIS_CONF needs NVS version 2 or later");
        }
        if (m[1] < 1500 || m[1] > 65536) {
            error_report("hyperv: network: bad MTU %u", m[1]);
        }
        s->conf_done = true;
        break;
    case NVS_NDIS_INIT:
        if (m[1] != 6 || (m[2] != 1 && m[2] != 30)) {
            error_report("hyperv: network: NDIS version %u.%u", m[1], m[2]);
        }
        s->ndis = true;
        break;
    case NVS_RXBUF_CONN:
        a[0] = NVS_RXBUF_RESP;
        a[1] = 4;
        if (!s->ndis || (s->nvs >= 0x30002 && !s->conf_done)) {
            error_report("hyperv: network: the receive buffer comes before the NDIS version");
        } else if ((m[2] & 0xFFFF) != 0x2409 || s->rxbuf) {
            error_report("hyperv: network: bad receive buffer");
        } else {
            s->rxbuf = vmbus_get_gpadl(r->chan, m[1]);
            if (s->rxbuf) {
                s->slots = MIN(vmbus_gpadl_len(s->rxbuf) / SLOT, SLOTS_MAX);
                s->next = 0;
                memset(s->busy, 0, sizeof(s->busy));
                a[1] = 1;
                a[2] = 1;
                a[4] = SLOT;
                a[5] = s->slots;
                a[6] = s->slots * SLOT;
            } else {
                error_report("hyperv: network: unknown GPADL %x", m[1]);
            }
        }
        return answer(r, a, 40);
    case NVS_RXBUF_DISCONN:
        vmbus_put_gpadl(s->rxbuf);
        s->rxbuf = NULL;
        break;
    case NVS_RNDIS:
        return rndis(s, r);
    default:
        error_report("hyperv: network: unknown message %u", m[0]);
        break;
    }
    if (r->need_comp && m[0] != NVS_RXBUF_DISCONN) {
        /* The host has no answer to these; a guest that waits, waits forever. */
        error_report("hyperv: network: message %u gets no completion", m[0]);
    }
}

static void notify(VMBusChannel *chan)
{
    HvNet *s = HV_NET(vmbus_channel_device(chan));
    VMBusChanReq *r;

    /*
     * The guest does not signal while the read index it sees shows that the
     * host still reads: look again once the new index is out.
     */
    while (!vmbus_channel_recv_start(chan)) {
        while ((r = vmbus_channel_recv_peek(chan, sizeof(*r)))) {
            vmbus_channel_recv_pop(chan);
            request(s, r);
            vmbus_free_req(r);
        }
        if (vmbus_channel_recv_done(chan) <= 0) {
            break;
        }
    }
}

static bool can_receive(NetClientState *nc)
{
    HvNet *s = qemu_get_nic_opaque(nc);

    return s->rndis && s->filter;
}

static ssize_t receive(NetClientState *nc, const uint8_t *buf, size_t size)
{
    HvNet *s = qemu_get_nic_opaque(nc);
    /* As Hyper-V does, some per-packet info between header and frame. */
    uint32_t m[15] = { RNDIS_PACKET, 0, 52, size, 0, 0, 0, 36, 16 };
    uint8_t pad[60] = { 0 };
    struct iovec iov[3] = {
        { m, sizeof(m) }, { (void *)buf, size }, { pad, size < 60 ? 60 - size : 0 },
    };

    m[11] = 16;
    m[12] = 0;
    m[13] = 12;
    m[3] = MAX(size, 60);
    m[1] = sizeof(m) + m[3];
    return to_guest(s, false, iov, 3) ? size : 0;
}

static void link_changed(NetClientState *nc)
{
    HvNet *s = qemu_get_nic_opaque(nc);

    if (s->rndis) {
        media_status(s, !nc->link_down);
    }
}

static NetClientInfo net_info = {
    .type = NET_CLIENT_DRIVER_NIC,
    .size = sizeof(NICState),
    .can_receive = can_receive,
    .receive = receive,
    .link_status_changed = link_changed,
};

static int opened(VMBusChannel *chan)
{
    HvNet *s = HV_NET(vmbus_channel_device(chan));

    s->chan = chan;
    s->nvs = s->filter = 0;
    s->ndis = s->conf_done = s->rndis = false;
    return 0;
}

static void closed(VMBusChannel *chan)
{
    HvNet *s = HV_NET(vmbus_channel_device(chan));

    vmbus_put_gpadl(s->rxbuf);
    s->rxbuf = NULL;
    s->rndis = false;
}

static void realize(VMBusDevice *vdev, Error **errp)
{
    HvNet *s = HV_NET(vdev);

    qemu_macaddr_default_if_unset(&s->conf.macaddr);
    s->nic = qemu_new_nic(&net_info, &s->conf, object_get_typename(OBJECT(s)), DEVICE(s)->id,
                          &DEVICE(s)->mem_reentrancy_guard, s);
    qemu_format_nic_info_str(qemu_get_queue(s->nic), s->conf.macaddr.a);
}

static uint16_t channels(VMBusDevice *vdev)
{
    return 1;
}

static Property props[] = {
    DEFINE_NIC_PROPERTIES(HvNet, conf),
    DEFINE_PROP_UINT32("nvs", HvNet, newest, 0x60001),
    DEFINE_PROP_END_OF_LIST()
};

static void class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    VMBusDeviceClass *vdc = VMBUS_DEVICE_CLASS(klass);

    device_class_set_props(dc, props);
    set_bit(DEVICE_CATEGORY_NETWORK, dc->categories);
    qemu_uuid_parse("f8615163-df3e-46c5-913f-f2d2f965ed0e", &vdc->classid);
    vdc->vmdev_realize = realize;
    vdc->num_channels = channels;
    vdc->open_channel = opened;
    vdc->close_channel = closed;
    vdc->chan_notify_cb = notify;
}

static const TypeInfo types[] = { {
    .name = TYPE_HV_NET,
    .parent = TYPE_VMBUS_DEVICE,
    .instance_size = sizeof(HvNet),
    .class_init = class_init,
} };
DEFINE_TYPES(types)
