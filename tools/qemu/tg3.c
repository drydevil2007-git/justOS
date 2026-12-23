/*
 * Broadcom NetXtreme and NetLink on PCI Express, as seen by a driver.
 *
 * Written for testing justOS drivers, after OpenBSD's bge(4). Strict like
 * rtl8169.c: misuse is reported with LOG_GUEST_ERROR.
 *
 *   bcm5751   14e4:1677 gigabit, of the first family (BCM5750)
 *   bcm5755   14e4:167b gigabit
 *   bcm5906   14e4:1712 100 Mbit/s: mailboxes elsewhere, half of its memory
 *             out of reach, its address only in the NVRAM
 *   bcm5720   14e4:165f gigabit for servers, with management firmware on a
 *             second processor
 *   bcm57766  14e4:1686 gigabit, its address only in the NVRAM too
 *
 * What it insists on: a reset asked for with the NVRAM and the management
 * firmware out of the way, then not a word until it is over; PCI commands
 * and byte order set again after it; ring control blocks as each family
 * wants them; every unit a frame goes through on; the MAC at the PHY's
 * speed; the locks shared with the management firmware.
 * Not modelled: jumbo frames, offloads, VLAN tags, statistics, pause
 * frames, more than one ring each way, the delays of interrupts.
 *
 * This work is licensed under the terms of the GNU GPL, version 2 or later.
 */

#include "qemu/osdep.h"
#include <zlib.h>
#include "hw/pci/pci_device.h"
#include "hw/pci/pcie.h"
#include "hw/pci/msi.h"
#include "hw/qdev-properties.h"
#include "net/net.h"
#include "net/eth.h"
#include "qemu/log.h"
#include "qemu/module.h"
#include "qemu/timer.h"
#include "qapi/error.h"
#include "qom/object.h"
#include "phy.h"

#define TYPE_TG3 "tg3-base"
OBJECT_DECLARE_SIMPLE_TYPE(Tg3State, TG3)

#define GERR(...) qemu_log_mask(LOG_GUEST_ERROR, "tg3: " __VA_ARGS__)
#define SRAM 0x48000
#define MAGIC 0x4B657654
#define APE_BITS 0x70000

struct Tg3State {
    PCIDevice parent_obj;
    MemoryRegion mmio, ape_mmio;
    NICState *nic;
    NICConf conf;
    Phy phy;
    uint8_t regs[0x8000];
    uint8_t ape[0x10000];
    uint8_t sram[SRAM];
    uint32_t id;                    /* family from bit 12, then revision */
    bool since5755, since5717, c5906, has_ape;
    bool cold, magic;
    int64_t back_at, ready_at;
    unsigned mi_wait, lock_wait;
    uint16_t rx_get, rx_put, ret_put, ret_get, tx_get, tx_put;
    uint32_t tag;
    bool pending, masked, irq_was;
    unsigned sent;
};

#define R(s, a) ldl_le_p((s)->regs + (a))
#define W(s, a, v) stl_le_p((s)->regs + (a), (v))
#define CFG(s, a) pci_get_long(PCI_DEVICE(s)->config + (a))

static int64_t tg_now(void)
{
    return qemu_clock_get_ms(QEMU_CLOCK_VIRTUAL);
}

/* ---- interrupts and the status block ---- */

static void tg_update(Tg3State *s)
{
    bool now = s->pending && !s->masked && !(CFG(s, 0x68) & 2);
    bool rise = now && !s->irq_was;

    nic_irq(PCI_DEVICE(s), &s->irq_was, now);
    if (rise && msi_enabled(PCI_DEVICE(s)) && s->since5755 && !(R(s, 0x6000) & 0x20)) {
        /* One message, then quiet until the mailbox is written. */
        s->masked = true;
        s->pending = false;
        s->irq_was = false;
    }
}

static void tg_status(Tg3State *s)
{
    uint32_t b[8] = { 0 };

    if (!(R(s, 0x3C00) & 2)) {
        return;
    }
    s->tag = (s->tag + 1) & 0xFF;
    b[0] = cpu_to_le32(1);
    b[1] = cpu_to_le32(s->tag);
    b[2] = cpu_to_le32((uint32_t)s->rx_get << 16);
    b[4] = cpu_to_le32((uint32_t)s->tx_get << 16 | s->ret_put);
    pci_dma_write(PCI_DEVICE(s), R(s, 0x3C3C) | (uint64_t)R(s, 0x3C38) << 32, b, sizeof(b));
    if (!s->masked) {
        s->pending = true;
    }
    tg_update(s);
}

static void tg_irq_mailbox(Tg3State *s, uint32_t v)
{
    bool tagged = CFG(s, 0x68) & 0x200;

    s->pending = false;
    s->masked = v & 0xFFFFFF;
    if (tagged && !s->masked && (v >> 24) != s->tag) {
        s->pending = true;
    }
    s->irq_was = false;
    if (!msi_enabled(PCI_DEVICE(s))) {
        pci_set_irq(PCI_DEVICE(s), 0);
    }
    tg_update(s);
}

/* ---- rings ---- */

static const struct { uint16_t reg; const char *name; } tx_units[] = {
    { 0x0C00, "send data initiator" }, { 0x1000, "send data completion" }, { 0x1400, "send ring selector" },
    { 0x1800, "send descriptor initiator" }, { 0x1C00, "send descriptor completion" }, { 0x4800, "read DMA" },
    { 0x4C00, "write DMA" }, { 0x3C00, "host coalescing" }, { 0x4000, "memory arbiter" }, { 0x4400, "buffer manager" },
}, rx_units[] = {
    { 0x2000, "receive list placement" }, { 0x2400, "receive data initiator" }, { 0x2800, "receive data completion" },
    { 0x2C00, "receive descriptor initiator" }, { 0x3000, "receive descriptor completion" }, { 0x4800, "read DMA" },
    { 0x4C00, "write DMA" }, { 0x3C00, "host coalescing" }, { 0x4000, "memory arbiter" }, { 0x4400, "buffer manager" },
};

static bool tg_common_ok(Tg3State *s, bool tx)
{
    uint32_t mode = R(s, 0x6800), mac = R(s, 0x400), want = tx ? 0x200000 : 0x400000;

    for (int i = 0; i < 10; i++) {
        if (!(R(s, tx ? tx_units[i].reg : rx_units[i].reg) & 2)) {
            GERR("%s with the %s unit off\n", tx ? "sending" : "receiving", tx ? tx_units[i].name : rx_units[i].name);
            return false;
        }
    }
    if ((mode & 0x36) != 0x34) {
        GERR("byte order %02x is not a little endian host's\n", mode & 0x36);
        return false;
    }
    if ((mode & 0x30000) != 0x30000) {
        GERR("no word that a driver is there with its rings: mode %08x\n", mode);
        return false;
    }
    if (R(s, 0x5C00)) {
        GERR("queues still in reset\n");
        return false;
    }
    if ((mac & (want | 0x800000)) != (want | 0x800000)) {
        GERR("MAC mode %08x moves no data\n", mac);
        return false;
    }
    if (s->has_ape && ((mac & 0x18000000) != 0x18000000 || ldl_le_p(s->ape + 0x421C) != 1)) {
        GERR("the management firmware does not know of this driver\n");
        return false;
    }
    if (!phy_speed(&s->phy)) {
        return false;
    }
    if ((mac & 0xC) != (phy_speed(&s->phy) == 1000 ? 8 : 4)) {
        /* The driver has not noticed the link yet. */
        return false;
    }
    if (mac & 2) {
        GERR("MAC at half duplex\n");
        return false;
    }
    return true;
}

/* A ring's control block in the chip's memory: 0 if it is wrong. */
static uint64_t tg_ring(Tg3State *s, uint32_t at, unsigned entries, uint32_t nic, const char *name)
{
    uint32_t flags = ldl_le_p(s->sram + at + 8);

    if (flags != entries << 16 || (nic && ldl_le_p(s->sram + at + 12) != nic)) {
        GERR("%s ring: control %08x, at %x\n", name, flags, ldl_le_p(s->sram + at + 12));
        return 0;
    }
    for (int i = 1; s->since5717 && i < (s->id >> 12 == 0x5720 ? 4 : 2); i++) {
        if (!(ldl_le_p(s->sram + at + i * 16 + 8) & 2)) {
            GERR("%s ring %d is not off\n", name, i);
        }
    }
    return ldl_le_p(s->sram + at + 4) | (uint64_t)ldl_le_p(s->sram + at) << 32;
}

static void tg_transmit(Tg3State *s)
{
    uint64_t ring;
    uint8_t frame[2048];
    bool any = false;

    if (s->tx_get == s->tx_put) {
        return;
    }
    if (!(R(s, 0x45C) & 2)) {
        GERR("sending with the transmitter off\n");
        return;
    }
    if (!tg_common_ok(s, true)) {
        return;
    }
    ring = tg_ring(s, 0x100, 512, 0x4000, "send");
    if (!ring) {
        return;
    }
    while (s->tx_get != s->tx_put) {
        uint32_t d[4];
        unsigned len, flags;

        pci_dma_read(PCI_DEVICE(s), ring + s->tx_get * 16, d, 16);
        len = le32_to_cpu(d[2]) >> 16;
        flags = le32_to_cpu(d[2]) & 0xFFFF;
        if (flags != 4 || len < 14 || len > 1514) {
            GERR("tx descriptor %d: %u bytes, flags %x\n", s->tx_get, len, flags);
        } else {
            pci_dma_read(PCI_DEVICE(s), le32_to_cpu(d[1]) | (uint64_t)le32_to_cpu(d[0]) << 32, frame, len);
            if (len < 60) {
                memset(frame + len, 0, 60 - len);
                len = 60;
            }
            if (s->id >> 12 == 0x5720) {
                bool fix = R(s, 0x4910) & 0x200000;

                /* The length of a channel is nonsense until it has sent. */
                if (s->sent < 4 && !fix) {
                    GERR("frame %u sent with a wrong length\n", s->sent);
                }
                if (s->sent > 12 && fix) {
                    GERR("the fix for the first lengths is still on\n");
                }
            }
            s->sent++;
            qemu_send_packet(qemu_get_queue(s->nic), frame, len);
        }
        s->tx_get = (s->tx_get + 1) & 511;
        any = true;
    }
    if (any) {
        tg_status(s);
    }
}

static unsigned tg_returns(Tg3State *s)
{
    return s->since5717 ? 1024 : 512;
}

static bool tg_can_receive(NetClientState *nc)
{
    Tg3State *s = qemu_get_nic_opaque(nc);

    return (R(s, 0x468) & 2) && s->rx_get != s->rx_put;
}

static bool tg_ours(Tg3State *s, const uint8_t *buf)
{
    uint8_t mac[8];

    if ((R(s, 0x468) & 0x100) || is_broadcast_ether_addr(buf)) {
        return true;
    }
    if (is_multicast_ether_addr(buf)) {
        uint32_t h = net_crc32_le(buf, 6) & 0x7F;
        return R(s, 0x470 + (h >> 5) * 4) >> (h & 31) & 1;
    }
    stl_be_p(mac, R(s, 0x410));
    stl_be_p(mac + 4, R(s, 0x414));
    return !memcmp(mac + 2, buf, 6);
}

static ssize_t tg_receive(NetClientState *nc, const uint8_t *buf, size_t size)
{
    Tg3State *s = qemu_get_nic_opaque(nc);
    uint8_t frame[2048] = { 0 };
    uint32_t bd[8], shape = 512 << 16 | (s->since5717 ? 1518 << 2 : 0);
    uint64_t ring, back;
    unsigned len = MAX(size, 60);

    if (size > 1518 || !tg_ours(s, buf) || !tg_common_ok(s, false)) {
        return size;
    }
    if (R(s, 0x2458) != shape || R(s, 0x245C) != (s->id >> 12 == 0x5720 ? 0x40000 : 0x6000)) {
        GERR("ring of buffers: control %08x, at %x\n", R(s, 0x2458), R(s, 0x245C));
        return size;
    }
    if (s->since5717 && !(R(s, 0x2448) & 2)) {
        GERR("ring of large buffers not off\n");
    }
    back = tg_ring(s, 0x200, tg_returns(s), 0, "return");
    if (!back) {
        return size;
    }
    if (((s->ret_put + 1) & (tg_returns(s) - 1)) == s->ret_get) {
        GERR("return ring full\n");
        return size;
    }
    memcpy(frame, buf, size);
    stl_le_p(frame + len, crc32(0, frame, len));
    len += 4;
    if (len > R(s, 0x43C)) {
        return size;
    }
    ring = R(s, 0x2454) | (uint64_t)R(s, 0x2450) << 32;
    pci_dma_read(PCI_DEVICE(s), ring + s->rx_get * 32, bd, 32);
    if ((le32_to_cpu(bd[2]) & 0xFFFF) < len || le32_to_cpu(bd[2]) >> 16 != s->rx_get || !(le32_to_cpu(bd[3]) & 4)) {
        GERR("rx descriptor %d: %08x %08x\n", s->rx_get, le32_to_cpu(bd[2]), le32_to_cpu(bd[3]));
        return size;
    }
    s->rx_get = (s->rx_get + 1) & 511;
    pci_dma_write(PCI_DEVICE(s), le32_to_cpu(bd[1]) | (uint64_t)le32_to_cpu(bd[0]) << 32, frame, len);
    bd[2] = cpu_to_le32((le32_to_cpu(bd[2]) & 0xFFFF0000) | len);
    pci_dma_write(PCI_DEVICE(s), back + s->ret_put * 32, bd, 32);
    s->ret_put = (s->ret_put + 1) & (tg_returns(s) - 1);
    tg_status(s);
    return size;
}

static void tg_link(NetClientState *nc)
{
    Tg3State *s = qemu_get_nic_opaque(nc);
    phy_cable(&s->phy, nc);
}

/* ---- reset ---- */

static void tg_firmware(Tg3State *s)
{
    const uint8_t *m = s->conf.macaddr.a;

    stl_le_p(s->sram + 0xB54, MAGIC);
    stl_le_p(s->sram + 0xB58, 0x10);    /* copper */
    if (s->id >> 12 != 0x57766 && !s->c5906) {
        stl_le_p(s->sram + 0xC14, 0x484B0000 | m[0] << 8 | m[1]);
        stl_le_p(s->sram + 0xC18, ldl_be_p(m + 2));
    }
}

static void tg_chip_reset(Tg3State *s)
{
    PCIDevice *d = PCI_DEVICE(s);

    memset(s->regs, 0, sizeof(s->regs));
    s->rx_get = s->rx_put = s->ret_put = s->ret_get = s->tx_get = s->tx_put = 0;
    s->tag = s->sent = 0;
    s->pending = s->masked = false;
    s->mi_wait = 0;
    if (s->c5906) {
        W(s, 0x6804, 0x200000);
    }
    if (s->id >> 12 == 0x5720) {
        W(s, 0x4BE0, 0xFFFFFFFF);
        W(s, 0x4BE4, 0xFFFFFFFF);
    }
    pci_set_long(d->config + 0x68, s->id >> 12 > 0xF ? 0xF0000002 : s->id << 16 | 2);
    pci_set_long(d->config + 0x70, 0);
    tg_update(s);
}

static void tg_core_reset(Tg3State *s, uint32_t v)
{
    PCIDevice *d = PCI_DEVICE(s);
    bool vcpu = R(s, 0x5100) & 0x08000000, halted = R(s, 0x6890) & 0x400000;

    if (!s->c5906 && !(R(s, 0x7020) & 0x200)) {
        GERR("reset while the firmware may be reading the NVRAM\n");
    }
    if (s->has_ape && ldl_le_p(s->ape + 0x8420 + 4) != 0x1000) {
        GERR("reset without the management firmware's lock\n");
    }
    if (!(v & 1 << 29)) {
        GERR("reset with the link of PCI Express\n");
    }
    if (!s->has_ape && s->id >> 12 != 0x57766 && !(v & 0x04000000)) {
        GERR("reset with the PHY's power\n");
        phy_reset(&s->phy);
    }
    s->magic = ldl_le_p(s->sram + 0xB50) == MAGIC;
    if (!s->c5906 && !s->magic) {
        GERR("reset without a word to the firmware\n");
    }
    tg_chip_reset(s);
    W(s, 0x5100, s->c5906 && vcpu && !halted ? 1 : 0);
    s->cold = false;
    s->back_at = tg_now() + 2;
    s->ready_at = tg_now() + 150;
    pci_set_long(d->config + 0x7C, 0);
    pci_default_write_config(d, PCI_CACHE_LINE_SIZE, 0, 1);
    pci_default_write_config(d, PCI_COMMAND, 0, 2);
}

static void tg_reset(DeviceState *dev)
{
    Tg3State *s = TG3(dev);
    PCIDevice *d = PCI_DEVICE(dev);

    tg_chip_reset(s);
    memset(s->sram, 0, sizeof(s->sram));
    memset(s->ape, 0, sizeof(s->ape));
    if (s->has_ape) {
        stl_le_p(s->ape + 0x4000, 0x41504521);
        stl_le_p(s->ape + 0x400C, 0x100);
        /* A lock some driver forgot. */
        stl_le_p(s->ape + 0x8420, 0x1000);
    }
    tg_firmware(s);
    phy_reset(&s->phy);
    W(s, 0x4000, 2);
    s->cold = true;
    s->back_at = s->ready_at = 0;
    pci_set_long(d->config + 0xF4, s->id);
    pci_set_long(d->config + 0xFC, s->id);
}

/* ---- the chip's memory ---- */

static uint8_t *tg_sram(Tg3State *s, uint32_t at)
{
    static uint8_t nothing[4];

    if (!(R(s, 0x4000) & 2)) {
        GERR("memory at %x with the arbiter off\n", at);
        return nothing;
    }
    if (at + 4 > SRAM || (at & 3)) {
        GERR("memory at %x\n", at);
        return nothing;
    }
    if (s->c5906 && at >= 0x300 && at < 0x4000) {
        GERR("memory at %x hangs this chip\n", at);
        return nothing;
    }
    if (!s->cold && s->magic && tg_now() >= s->ready_at) {
        s->magic = false;
        tg_firmware(s);
        stl_le_p(s->sram + 0xB50, ~MAGIC);
    }
    return s->sram + at;
}

/* ---- registers ---- */

static bool tg_gone(Tg3State *s, hwaddr a)
{
    if (tg_now() < s->back_at) {
        GERR("access to %04x during a reset\n", (int)a);
        return true;
    }
    return false;
}

static uint64_t tg_read(void *opaque, hwaddr a, unsigned size)
{
    Tg3State *s = opaque;

    if (tg_gone(s, a)) {
        return 0xFFFFFFFF;
    }
    if (size != 4 || (a & 3)) {
        GERR("read of %u bytes at %04x\n", size, (int)a);
        return 0;
    }
    if (a < 0x100) {
        return CFG(s, a);
    }
    if (a >= 0x8000) {
        return ldl_le_p(tg_sram(s, CFG(s, 0x7C) + a - 0x8000));
    }
    switch (a) {
    case 0x44C:
        if (s->mi_wait && !--s->mi_wait) {
            W(s, a, R(s, a) & ~0x20000000);
        }
        break;
    case 0x5100:
        if (R(s, a) == 1 && tg_now() >= s->ready_at) {
            W(s, a, 0x04000000);
        }
        break;
    }
    return R(s, a);
}

static void tg_mdio(Tg3State *s, uint32_t v)
{
    int reg = v >> 16 & 31, phy = v >> 21 & 31;

    if (!(v & 0x20000000)) {
        return;
    }
    if (s->mi_wait) {
        GERR("PHY access while another is under way\n");
        return;
    }
    if (s->has_ape && ldl_le_p(s->ape + 0x8420) != 0x1000) {
        GERR("PHY access without the management firmware's lock\n");
    }
    if (s->c5906 && (R(s, 0x6804) & 0x200000)) {
        GERR("PHY access while it is off\n");
    }
    s->mi_wait = 3;
    if (phy != 1) {
        GERR("no PHY at %d\n", phy);
        W(s, 0x44C, v | 0x10000000);
        return;
    }
    if (v & 0x08000000) {
        W(s, 0x44C, (v & 0xFFFF0000) | phy_read(&s->phy, reg));
    } else {
        if (s->c5906 && (reg == 9 || reg == 0x18)) {
            GERR("write to register %d of this PHY\n", reg);
        }
        phy_write(&s->phy, reg, v);
    }
}

static void tg_mailbox(Tg3State *s, int a, uint32_t v)
{
    switch (a) {
    case 0x204:
        tg_irq_mailbox(s, v);
        break;
    case 0x26C:
        if (v > 511) {
            GERR("rx producer %u\n", v);
            break;
        }
        s->rx_put = v;
        qemu_flush_queued_packets(qemu_get_queue(s->nic));
        break;
    case 0x284:
        if (v >= tg_returns(s)) {
            GERR("return consumer %u\n", v);
            break;
        }
        s->ret_get = v;
        break;
    case 0x304:
        if (v > 511) {
            GERR("tx producer %u\n", v);
            break;
        }
        s->tx_put = v;
        tg_transmit(s);
        break;
    default:
        if (v) {
            GERR("mailbox %04x written with %x\n", a, v);
        }
    }
}

static void tg_write(void *opaque, hwaddr a, uint64_t val, unsigned size)
{
    Tg3State *s = opaque;
    uint32_t v = val;

    if (tg_gone(s, a)) {
        return;
    }
    if (size != 4 || (a & 3) || a < 0x100) {
        GERR("write of %u bytes at %04x\n", size, (int)a);
        return;
    }
    if (a >= 0x8000) {
        stl_le_p(tg_sram(s, CFG(s, 0x7C) + a - 0x8000), v);
        return;
    }
    if (a >= (s->c5906 ? 0x5800 : 0x200) && a < (s->c5906 ? 0x5A00 : 0x400)) {
        tg_mailbox(s, s->c5906 ? a - 0x5600 : a, v);
        return;
    }
    if (a >= 0x200 && a < 0x400) {
        GERR("mailbox %04x is elsewhere on this chip\n", (int)a);
        return;
    }
    if (!(R(s, 0x4000) & 2) && a != 0x4000 && a < 0x5000 && a >= 0x800) {
        GERR("write to %04x before the memory arbiter is on\n", (int)a);
    }
    W(s, a, v);
    switch (a) {
    case 0x400:
        tg_transmit(s);
        qemu_flush_queued_packets(qemu_get_queue(s->nic));
        break;
    case 0x44C:
        tg_mdio(s, v);
        break;
    case 0x468:
        if (v & 2) {
            qemu_flush_queued_packets(qemu_get_queue(s->nic));
        }
        break;
    case 0x3C00:
        if ((v & 2) && (!R(s, 0x3C3C) || (v & 0x180) != 0x100)) {
            GERR("status block at %x, mode %x\n", R(s, 0x3C3C), v);
        }
        break;
    case 0x6000:
        tg_update(s);
        break;
    case 0x6804:
        if (v & 1) {
            if (s->c5906) {
                GERR("reset not through configuration space\n");
            }
            tg_core_reset(s, v);
        }
        break;
    case 0x7000:
        if (!(R(s, 0x7020) & 0x200) || !(R(s, 0x7024) & 1)) {
            GERR("NVRAM read without the lock or the access\n");
        } else if (v & 0x10) {
            uint8_t image[0x100] = { 0 };

            memcpy(image + (s->c5906 ? 0x12 : 0x7E), s->conf.macaddr.a, 6);
            W(s, 0x7010, ldl_be_p(image + (R(s, 0x700C) & 0xFC)));
            W(s, a, 8);
        }
        break;
    case 0x7020:
        W(s, a, v & 2 ? 0x202 : 0);
        break;
    }
}

/* ---- the management processor ---- */

static uint64_t tg_ape_read(void *opaque, hwaddr a, unsigned size)
{
    Tg3State *s = opaque;

    if (a >= 0x8420 && a < 0x8440 && s->lock_wait) {
        s->lock_wait--;
        return 0x2;                     /* somebody else's */
    }
    if (a == 0x4300 && (ldl_le_p(s->ape + 0x0C) & 1)) {
        uint32_t event = ldl_le_p(s->ape + a);

        stl_le_p(s->ape + 0x0C, 0);
        stl_le_p(s->ape + a, event & 0x7FFFFFFF);
    }
    return ldl_le_p(s->ape + a);
}

static void tg_ape_write(void *opaque, hwaddr a, uint64_t val, unsigned size)
{
    Tg3State *s = opaque;
    uint32_t v = val;

    if ((CFG(s, 0x70) & APE_BITS) != APE_BITS) {
        GERR("write to %04x of the management processor, not allowed\n", (int)a);
        return;
    }
    if (a >= 0x8400 && a < 0x8420) {
        if (v != 0x1000) {
            GERR("lock %d asked for as %x\n", (int)(a - 0x8400) / 4, v);
            return;
        }
        if (ldl_le_p(s->ape + a + 0x20)) {
            GERR("lock %d asked for twice\n", (int)(a - 0x8400) / 4);
        }
        stl_le_p(s->ape + a + 0x20, v);
        s->lock_wait = 5;
        return;
    }
    if (a >= 0x8420 && a < 0x8440) {
        if (ldl_le_p(s->ape + a) == v) {
            stl_le_p(s->ape + a, 0);
        }
        return;
    }
    if (a == 0x4300 && ldl_le_p(s->ape + 0x8420 + 16) != 0x1000) {
        GERR("event for the management firmware without its lock\n");
    }
    if (a == 0x0C && ldl_le_p(s->ape + 0x4200) != 0x484F5354) {
        GERR("event from a driver that has not said it is there\n");
    }
    stl_le_p(s->ape + a, v);
}

/* ---- configuration space ---- */

static uint32_t tg_config_read(PCIDevice *d, uint32_t a, int len)
{
    Tg3State *s = TG3(d);

    if (a == 0x84 && len == 4) {
        if (!(CFG(s, 0x68) & 0x80)) {
            GERR("indirect access is off\n");
            return 0;
        }
        return ldl_le_p(tg_sram(s, CFG(s, 0x7C)));
    }
    return pci_default_read_config(d, a, len);
}

static void tg_config_write(PCIDevice *d, uint32_t a, uint32_t v, int len)
{
    Tg3State *s = TG3(d);

    switch (a) {
    case 0x68:
        pci_set_word(d->config + 0x68, v);
        tg_update(s);
        return;
    case 0x6C:
    case 0x70:
    case 0x78:
    case 0x7C:
        pci_set_long(d->config + a, v);
        return;
    case 0x80:
        if (!(CFG(s, 0x68) & 0x80)) {
            GERR("indirect access is off\n");
        } else if (CFG(s, 0x78) == 0x6804 && (v & 1)) {
            tg_core_reset(s, v);
        } else {
            W(s, CFG(s, 0x78) & 0x7FFC, v);
        }
        return;
    case 0x84:
        if (!(CFG(s, 0x68) & 0x80)) {
            GERR("indirect access is off\n");
            return;
        }
        stl_le_p(tg_sram(s, CFG(s, 0x7C)), v);
        return;
    }
    pci_default_write_config(d, a, v, len);
}

static const MemoryRegionOps tg_ops = {
    .read = tg_read,
    .write = tg_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .valid = { .min_access_size = 1, .max_access_size = 4 },
    .impl = { .min_access_size = 1, .max_access_size = 4 },
};

static const MemoryRegionOps tg_ape_ops = {
    .read = tg_ape_read,
    .write = tg_ape_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .valid = { .min_access_size = 4, .max_access_size = 4 },
    .impl = { .min_access_size = 4, .max_access_size = 4 },
};

static NetClientInfo net_tg_info = {
    .type = NET_CLIENT_DRIVER_NIC,
    .size = sizeof(NICState),
    .can_receive = tg_can_receive,
    .receive = tg_receive,
    .link_status_changed = tg_link,
};

static void tg_realize(PCIDevice *dev, Error **errp)
{
    Tg3State *s = TG3(dev);

    switch (pci_get_word(dev->config + PCI_DEVICE_ID)) {
    case 0x1677: s->id = 0x4201; break;
    case 0x167B: s->id = 0xA002; break;
    case 0x1712: s->id = 0xC002; break;
    case 0x165F: s->id = 0x05720000; break;
    default: s->id = 0x57766001; break;
    }
    s->c5906 = s->id >> 12 == 0xC;
    s->since5717 = s->id >> 12 > 0xF;
    s->since5755 = s->since5717 || s->id >> 12 == 0xA;
    s->has_ape = s->id >> 12 == 0x5720;
    s->phy.gigabit = !s->c5906;
    s->phy.cable = true;
    s->phy.id1 = 0x0020;
    s->phy.id2 = 0x6180;
    dev->config[PCI_INTERRUPT_PIN] = 1;
    memory_region_init_io(&s->mmio, OBJECT(s), &tg_ops, s, "tg3-mmio", 0x10000);
    pci_register_bar(dev, 0, PCI_BASE_ADDRESS_SPACE_MEMORY | PCI_BASE_ADDRESS_MEM_TYPE_64, &s->mmio);
    if (s->has_ape) {
        memory_region_init_io(&s->ape_mmio, OBJECT(s), &tg_ape_ops, s, "tg3-ape", 0x10000);
        pci_register_bar(dev, 2, PCI_BASE_ADDRESS_SPACE_MEMORY | PCI_BASE_ADDRESS_MEM_TYPE_64, &s->ape_mmio);
    }
    if (msi_init(dev, 0x58, 1, true, false, errp) < 0 || pcie_endpoint_cap_v1_init(dev, 0xD0) < 0) {
        return;
    }

    qemu_macaddr_default_if_unset(&s->conf.macaddr);
    s->nic = qemu_new_nic(&net_tg_info, &s->conf, object_get_typename(OBJECT(dev)),
                          DEVICE(dev)->id, &DEVICE(dev)->mem_reentrancy_guard, s);
    qemu_format_nic_info_str(qemu_get_queue(s->nic), s->conf.macaddr.a);
}

static void tg_exit(PCIDevice *dev)
{
    pcie_cap_v1_exit(dev);
    msi_uninit(dev);
    qemu_del_nic(TG3(dev)->nic);
}

static Property tg_properties[] = {
    DEFINE_NIC_PROPERTIES(Tg3State, conf),
    DEFINE_PROP_END_OF_LIST(),
};

static void tg_class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    PCIDeviceClass *k = PCI_DEVICE_CLASS(klass);

    k->realize = tg_realize;
    k->exit = tg_exit;
    k->config_read = tg_config_read;
    k->config_write = tg_config_write;
    k->vendor_id = 0x14E4;
    k->device_id = (uintptr_t)data;
    k->class_id = PCI_CLASS_NETWORK_ETHERNET;
    dc->reset = tg_reset;
    dc->desc = "Broadcom NetXtreme Ethernet";
    device_class_set_props(dc, tg_properties);
    set_bit(DEVICE_CATEGORY_NETWORK, dc->categories);
}

#define CHIP(n, id) { .name = n, .parent = TYPE_TG3, .class_init = tg_class_init, .class_data = (void *)(id) }

static const TypeInfo tg_types[] = {
    {
        .name = TYPE_TG3,
        .parent = TYPE_PCI_DEVICE,
        .instance_size = sizeof(Tg3State),
        .abstract = true,
        .interfaces = (InterfaceInfo[]) { { INTERFACE_PCIE_DEVICE }, { } },
    },
    CHIP("bcm5751", 0x1677),
    CHIP("bcm5755", 0x167B),
    CHIP("bcm5906", 0x1712),
    CHIP("bcm5720", 0x165F),
    CHIP("bcm57766", 0x1686),
};

DEFINE_TYPES(tg_types)
