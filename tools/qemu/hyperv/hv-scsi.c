/*
 * Hyper-V's synthetic storage (StorVSP): a SCSI controller on the VMBus.
 *
 *   -device hv-scsi,instanceid=...   a SCSI controller, 64 disks on target 0
 *   -device hv-ide,instanceid=...    a "fast" IDE disk: one unit
 *
 * Attach disks with -device scsi-hd,bus=<id>.0,lun=N. Refused requests are
 * reported on stderr with a "hyperv:" prefix.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */
#include "qemu/osdep.h"
#include "qemu/error-report.h"
#include "qemu/module.h"
#include "qapi/error.h"
#include "hw/hyperv/vmbus.h"
#include "hw/hyperv/vmbus-proto.h"
#include "hw/scsi/scsi.h"
#include "scsi/constants.h"
#include "migration/vmstate.h"

#define TYPE_HV_SCSI "hv-scsi"
#define TYPE_HV_IDE "hv-ide"
OBJECT_DECLARE_SIMPLE_TYPE(HvScsi, HV_SCSI)

enum { OP_IODONE = 1, OP_SCSIIO = 3, OP_BEGIN = 7, OP_END, OP_VERSION, OP_PROPS };
enum { ST_CLOSED, ST_BEGUN, ST_VERSION, ST_PROPS, ST_READY };

typedef struct QEMU_PACKED Packet {
    uint32_t op, flags, status;
    union {
        struct QEMU_PACKED {
            uint16_t version, revision;
        } ver;
        struct QEMU_PACKED {
            uint16_t proto;
            uint8_t path, target;
            uint16_t maxchan, port;
            uint32_t flags, maxfer;
            uint64_t chanid;
        } props;
        struct QEMU_PACKED {
            uint16_t reqlen;
            uint8_t iostatus, scsistatus;
            uint8_t initiator, bus, target, lun;
            uint8_t cdblen, senselen, direction, rsvd;
            uint32_t datalen;
            uint8_t data[20];
            uint16_t rsvd2;
            uint8_t qtag, qaction;
            uint32_t srbflags, timeout, qsortkey;
        } io;
        uint8_t pad[52];
    };
} Packet;
QEMU_BUILD_BUG_ON(sizeof(Packet) != 64);

typedef struct Req {
    VMBusChanReq vm;
    HvScsi *s;
    Packet reply;
} Req;

struct HvScsi {
    VMBusDevice parent;
    SCSIBus bus;
    int state;
    uint16_t version;
    /* The newest version offered: 0x602 is Windows 10's. */
    uint16_t newest;
};

static void answer(Req *r)
{
    r->reply.op = OP_IODONE;
    if (vmbus_channel_is_open(r->vm.chan)) {
        if (vmbus_channel_reserve(r->vm.chan, 0, sizeof(r->reply))) {
            error_report("hyperv: storage: no room for an answer");
        } else {
            vmbus_channel_send_completion(&r->vm, &r->reply, sizeof(r->reply));
        }
    }
    vmbus_free_req(r);
}

static void refuse(Req *r, const char *why)
{
    error_report("hyperv: storage: %s", why);
    r->reply.status = 0xC000000D;
    answer(r);
}

static void complete(SCSIRequest *sreq, size_t residual)
{
    Req *r = sreq->hba_private;
    Packet *p = &r->reply;

    p->io.scsistatus = sreq->status;
    p->io.datalen -= MIN(residual, p->io.datalen);
    p->io.iostatus = 1;
    if (sreq->status == CHECK_CONDITION) {
        uint8_t sense[SCSI_SENSE_BUF_SIZE];
        int n = scsi_req_get_sense(sreq, sense, sizeof(sense));

        p->io.iostatus = 4 | 0x80;
        n = MIN(MIN(n, p->io.senselen), 20);
        memset(p->io.data, 0, sizeof(p->io.data));
        memcpy(p->io.data, sense, n);
        p->io.senselen = n;
    } else if (sreq->status) {
        p->io.iostatus = 4;
    }
    sreq->hba_private = NULL;
    scsi_req_unref(sreq);
    answer(r);
}

static void cancelled(SCSIRequest *sreq)
{
    Req *r = sreq->hba_private;

    sreq->hba_private = NULL;
    scsi_req_unref(sreq);
    if (r) {
        r->reply.io.iostatus = 2;
        answer(r);
    }
}

static QEMUSGList *sg_list(SCSIRequest *sreq)
{
    return &((Req *)sreq->hba_private)->vm.sgl;
}

static void scsi_io(HvScsi *s, Req *r)
{
    Packet *p = &r->reply;
    bool ide = object_dynamic_cast(OBJECT(s), TYPE_HV_IDE);
    uint32_t want = p->io.direction == 1 ? 0x40 : p->io.direction == 0 ? 0x80 : 0;
    size_t sg = r->vm.pkt_type == VMBUS_PACKET_DATA_USING_GPA_DIRECT ? r->vm.sgl.size : 0;
    SCSIDevice *d;
    SCSIRequest *sreq;
    int n;

    if (s->state != ST_READY) {
        return refuse(r, "SCSI command before the setup is over");
    }
    if (p->io.reqlen != 52 && s->version >= 0x501) {
        return refuse(r, "wrong length of the SCSI request");
    }
    if (p->io.direction > 2 || (p->io.srbflags & 0xC0) != want) {
        return refuse(r, "the direction and the flags do not agree");
    }
    if (p->io.datalen != sg || (p->io.direction == 2) != !sg) {
        return refuse(r, "the length and the pages do not agree");
    }
    if (!p->io.cdblen || p->io.cdblen > 16 || p->io.senselen > 20) {
        return refuse(r, "bad length of the command or of the sense data");
    }
    d = p->io.target || (ide && p->io.lun) ? NULL : scsi_device_find(&s->bus, 0, 0, p->io.lun);
    if (!d || d->lun != p->io.lun) {
        p->io.iostatus = 0x20;
        p->io.datalen = 0;
        return answer(r);
    }
    sreq = scsi_req_new(d, r->vm.transaction_id, p->io.lun, p->io.data, p->io.cdblen, r);
    if (sreq->cmd.xfer > sg && sreq->cmd.mode != SCSI_XFER_NONE) {
        error_report("hyperv: storage: command %x moves more than its pages", p->io.data[0]);
    }
    n = scsi_req_enqueue(sreq);
    if (n) {
        scsi_req_continue(sreq);
    }
}

static void request(HvScsi *s, Req *r)
{
    Packet *p = &r->reply;

    if (r->vm.pkt_type == VMBUS_PACKET_COMP || !r->vm.need_comp) {
        error_report("hyperv: storage: a packet that asks for no completion");
        vmbus_free_req(r);
        return;
    }
    if (r->vm.msglen < sizeof(*p)) {
        memset(p, 0, sizeof(*p));
        return refuse(r, "packet too short");
    }
    memcpy(p, r->vm.msg, sizeof(*p));
    if (!(p->flags & 1)) {
        return refuse(r, "completion flag missing in the packet");
    }
    switch (p->op) {
    case OP_BEGIN:
        s->state = ST_BEGUN;
        break;
    case OP_VERSION:
        if (s->state != ST_BEGUN) {
            return refuse(r, "version asked at the wrong time");
        }
        if (p->ver.version > s->newest || (p->ver.version != 0x602 && p->ver.version != 0x600 &&
            p->ver.version != 0x501)) {
            p->status = 0xC0000059;
            break;
        }
        s->version = p->ver.version;
        s->state = ST_VERSION;
        break;
    case OP_PROPS:
        if (s->state != ST_VERSION) {
            return refuse(r, "properties asked at the wrong time");
        }
        memset(p->pad, 0, sizeof(p->pad));
        p->props.maxfer = 512 * 1024;
        s->state = ST_PROPS;
        break;
    case OP_END:
        if (s->state != ST_PROPS) {
            return refuse(r, "setup ended at the wrong time");
        }
        s->state = ST_READY;
        break;
    case OP_SCSIIO:
        return scsi_io(s, r);
    default:
        return refuse(r, "unknown operation");
    }
    answer(r);
}

static void notify(VMBusChannel *chan)
{
    HvScsi *s = HV_SCSI(vmbus_channel_device(chan));
    Req *r;

    /*
     * The guest does not signal while the read index it sees shows that the
     * host still reads: look again once the new index is out.
     */
    while (!vmbus_channel_recv_start(chan)) {
        while ((r = vmbus_channel_recv_peek(chan, sizeof(*r)))) {
            vmbus_channel_recv_pop(chan);
            r->s = s;
            request(s, r);
        }
        if (vmbus_channel_recv_done(chan) <= 0) {
            break;
        }
    }
}

static int opened(VMBusChannel *chan)
{
    HV_SCSI(vmbus_channel_device(chan))->state = ST_CLOSED;
    return 0;
}

static void closed(VMBusChannel *chan)
{
    HvScsi *s = HV_SCSI(vmbus_channel_device(chan));

    bus_cold_reset(BUS(&s->bus));
    s->state = ST_CLOSED;
}

static const SCSIBusInfo bus_info = {
    .tcq = true,
    .max_channel = 0,
    .max_target = 0,
    .max_lun = 63,
    .complete = complete,
    .cancel = cancelled,
    .get_sg_list = sg_list,
};

static void realize(VMBusDevice *vdev, Error **errp)
{
    HvScsi *s = HV_SCSI(vdev);

    scsi_bus_init(&s->bus, sizeof(s->bus), DEVICE(s), &bus_info);
}

static uint16_t channels(VMBusDevice *vdev)
{
    return 1;
}

static Property props[] = {
    DEFINE_PROP_UINT16("newest", HvScsi, newest, 0x602),
    DEFINE_PROP_END_OF_LIST()
};

static void class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    VMBusDeviceClass *vdc = VMBUS_DEVICE_CLASS(klass);

    device_class_set_props(dc, props);
    set_bit(DEVICE_CATEGORY_STORAGE, dc->categories);
    qemu_uuid_parse(data, &vdc->classid);
    vdc->vmdev_realize = realize;
    vdc->num_channels = channels;
    vdc->open_channel = opened;
    vdc->close_channel = closed;
    vdc->chan_notify_cb = notify;
}

static void ide_class_init(ObjectClass *klass, void *data)
{
    qemu_uuid_parse(data, &VMBUS_DEVICE_CLASS(klass)->classid);
}

static const TypeInfo types[] = {
    {
        .name = TYPE_HV_SCSI,
        .parent = TYPE_VMBUS_DEVICE,
        .instance_size = sizeof(HvScsi),
        .class_init = class_init,
        .class_data = (void *)"ba6163d9-04a1-4d29-b605-72e2ffb1dc7f",
    }, {
        .name = TYPE_HV_IDE,
        .parent = TYPE_HV_SCSI,
        .class_init = ide_class_init,
        .class_data = (void *)"32412632-86cb-44a2-9b5c-50d1417354f5",
    },
};
DEFINE_TYPES(types)
