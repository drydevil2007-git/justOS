/*
 * Marvell Yukon 2, as seen by a driver.
 *
 * Written for testing justOS drivers, after OpenBSD's msk(4) and the
 * register names of Linux's sky2; no datasheet is public. Strict like
 * rtl8169.c: misuse is reported with LOG_GUEST_ERROR.
 *
 *   yukon-ec   11ab:4362 (88E8053) gigabit, RAM buffer, no working MSI
 *   yukon-ecu  11ab:4364 (88E8056) gigabit, no RAM buffer
 *   yukon-fep  11ab:4354 (88E8040) 100 Mbit/s, revision A0: what it says
 *              of a received frame is at times nonsense
 *   yukon-opt  11ab:4381 (88E8059) gigabit, the first Optima
 *
 * What it insists on: resets left in order; the PHY powered and out of
 * reset, with the MAC, before any access to it; the configuration window
 * unlocked for writing; queues, FIFOs and RAM buffer running before a list
 * is; entries owned by the chip, the upper address half set first; the MAC
 * at the PHY's speed; status entries the driver has cleared.
 * Not modelled: the second port, offloads, VLAN tags, pause frames, the
 * delays of interrupts and of status entries.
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
#include "qapi/error.h"
#include "qom/object.h"
#include "phy.h"

#define TYPE_YUKON2 "yukon2-base"
OBJECT_DECLARE_SIMPLE_TYPE(Yukon2State, YUKON2)

#define GERR(...) qemu_log_mask(LOG_GUEST_ERROR, "yukon2: " __VA_ARGS__)
#define SPACE 0x4000

enum { EC_U = 0xB4, EC = 0xB6, FE_P = 0xB8, OPT = 0xBC };

/* A BMU and the prefetch unit that reads its list. */
typedef struct {
    bool op, fifo, stopped, unreset, on, has_upper;
    uint32_t upper;
    uint16_t get, put;
} Queue;

struct Yukon2State {
    PCIDevice parent_obj;
    MemoryRegion mmio;
    NICState *nic;
    NICConf conf;
    Phy phy;
    uint8_t regs[SPACE];
    uint8_t chip, rev, ram;
    bool sw_reset, master_reset, config_on, phy_reset, mac_reset;
    bool rxf_reset, rxf_on, txf_reset, txf_on;
    bool rx_ram, tx_ram;            /* out of reset and on */
    bool st_reset, st_on, held, irq_was;
    uint16_t st_put;
    uint32_t cause;
    unsigned frames;
    Queue rx, tx;
};

#define R16(s, a) lduw_le_p((s)->regs + (a))
#define R32(s, a) ldl_le_p((s)->regs + (a))

/* Offsets a driver may touch, first and last. */
static const uint16_t known[][2] = {
    { 0x0004, 0x002F }, { 0x0100, 0x0123 }, { 0x0138, 0x0138 }, { 0x0158, 0x015F }, { 0x0168, 0x0173 },
    { 0x0190, 0x01A0 }, { 0x0200, 0x0212 }, { 0x0434, 0x0467 }, { 0x06B4, 0x06E7 }, { 0x0800, 0x0828 },
    { 0x0A28, 0x0A28 }, { 0x0A80, 0x0AA8 }, { 0x0C3C, 0x0C3C }, { 0x0C48, 0x0C5B }, { 0x0D40, 0x0D4B },
    { 0x0E08, 0x0E0B }, { 0x0E18, 0x0E18 }, { 0x0E48, 0x0E4B }, { 0x0E68, 0x0E6B }, { 0x0E80, 0x0E9D },
    { 0x0EAC, 0x0EAD }, { 0x0EB0, 0x0EB8 }, { 0x0EC0, 0x0EC8 }, { 0x0ED0, 0x0ED8 }, { 0x0F00, 0x0F10 },
    { 0x1C00, 0x1DFF }, { 0x2800, 0x2888 },
};

static void yk_update(Yukon2State *s)
{
    bool now = !s->held && (s->cause & R32(s, 0x0C));

    /* The 88E8053 never sends its messages. */
    if (s->chip == EC && msi_enabled(PCI_DEVICE(s))) {
        return;
    }
    nic_irq(PCI_DEVICE(s), &s->irq_was, now);
}

static void yk_raise(Yukon2State *s, uint32_t cause)
{
    s->cause |= cause;
    yk_update(s);
}

static void yk_status(Yukon2State *s, uint32_t value, uint32_t what)
{
    PCIDevice *d = PCI_DEVICE(s);
    uint32_t last = R16(s, 0xE84), e[2];
    uint64_t base = R32(s, 0xE88) | (uint64_t)R32(s, 0xE8C) << 32;

    if (!s->st_on || s->st_reset) {
        GERR("work done with the status unit off\n");
        return;
    }
    pci_dma_read(d, base + s->st_put * 8, e, 8);
    if (le32_to_cpu(e[1]) >> 31) {
        GERR("status ring full: entry %d not cleared\n", s->st_put);
        return;
    }
    e[0] = cpu_to_le32(value);
    e[1] = cpu_to_le32(what | 0x80000000u);
    pci_dma_write(d, base + s->st_put * 8, e, 8);
    s->st_put = s->st_put == last ? 0 : s->st_put + 1;
    stw_le_p(s->regs + 0xE9C, s->st_put);
    yk_raise(s, 1u << 30);
}

/* The next packet entry of a list, or false. */
static bool yk_fetch(Yukon2State *s, Queue *q, int base, bool tx, uint64_t *addr, uint32_t *what)
{
    PCIDevice *d = PCI_DEVICE(s);
    uint32_t last = R16(s, base + 0x54), e[2];
    uint64_t list = R32(s, base + 0x58) | (uint64_t)R32(s, base + 0x5C) << 32;

    if (!q->on || !q->op || !q->fifo || q->stopped) {
        return false;
    }
    while (q->get != q->put) {
        int i = q->get;
        uint32_t op;

        pci_dma_read(d, list + i * 8, e, 8);
        *what = le32_to_cpu(e[1]);
        op = *what >> 24;
        q->get = i == last ? 0 : i + 1;
        stw_le_p(s->regs + base + 0x60, q->get);
        if (!(op & 0x80)) {
            GERR("%s entry %d is not the chip's\n", tx ? "tx" : "rx", i);
            yk_raise(s, tx ? 1 : 4);
            return false;
        }
        if (op == 0xA1) {
            q->upper = le32_to_cpu(e[0]);
            q->has_upper = true;
            continue;
        }
        if (op != 0xC1) {
            GERR("%s entry %d: opcode %02x\n", tx ? "tx" : "rx", i, op);
            yk_raise(s, tx ? 1 : 4);
            return false;
        }
        if (!q->has_upper) {
            GERR("%s entry %d before any upper address half\n", tx ? "tx" : "rx", i);
        }
        *addr = (uint64_t)q->upper << 32 | le32_to_cpu(e[0]);
        return true;
    }
    return false;
}

static bool yk_mac_ok(Yukon2State *s, uint16_t enable)
{
    uint16_t gp = R16(s, 0x2804);
    int speed = phy_speed(&s->phy), mac = gp & 0x80 ? 1000 : gp & 0x08 ? 100 : 10;

    if (s->phy_reset || s->mac_reset || !(gp & enable) || !speed) {
        return false;
    }
    if ((gp & 7) != 7) {
        /* It follows the PHY by itself. */
        return true;
    }
    if (mac != speed || !(gp & 0x20)) {
        GERR("MAC at %d%s, PHY at %d full\n", mac, gp & 0x20 ? "" : " half", speed);
        return false;
    }
    return true;
}

static void yk_transmit(Yukon2State *s)
{
    uint8_t frame[2048];
    uint64_t addr;
    uint32_t what;
    bool sent = false;

    if (!yk_mac_ok(s, 0x1000) || s->txf_reset || !s->txf_on) {
        return;
    }
    if (s->ram && !s->tx_ram && s->tx.get != s->tx.put) {
        GERR("sending without a RAM buffer\n");
        return;
    }
    while (yk_fetch(s, &s->tx, 0x680, true, &addr, &what)) {
        unsigned len = what & 0xFFFF;

        if (!(what & 0x800000) || len < 14 || len > 1518) {
            GERR("tx frame of %u bytes, control %02x\n", len, (what >> 16) & 0xFF);
        } else {
            pci_dma_read(PCI_DEVICE(s), addr, frame, len);
            if (len < 60) {
                memset(frame + len, 0, 60 - len);
                len = 60;
            }
            qemu_send_packet(qemu_get_queue(s->nic), frame, len);
        }
        sent = true;
    }
    if (sent) {
        yk_status(s, s->tx.get, 0x68000000);
    }
}

static bool yk_can_receive(NetClientState *nc)
{
    Yukon2State *s = qemu_get_nic_opaque(nc);

    return !s->rxf_reset && s->rxf_on && (R16(s, 0x2804) & 0x800) && s->rx.on && s->rx.get != s->rx.put;
}

static bool yk_ours(Yukon2State *s, const uint8_t *buf)
{
    uint16_t rcr = R16(s, 0x280C);

    if (is_broadcast_ether_addr(buf)) {
        return true;
    }
    if (is_multicast_ether_addr(buf)) {
        uint32_t h = net_crc32(buf, 6) & 0x3F;
        return !(rcr & 0x4000) || (R16(s, 0x2834 + (h >> 4) * 4) >> (h & 15) & 1);
    }
    for (int i = 0; i < 3; i++) {
        if (lduw_le_p(buf + i * 2) != R16(s, 0x2828 + i * 4)) {
            return !(rcr & 0x8000);
        }
    }
    return true;
}

static ssize_t yk_receive(NetClientState *nc, const uint8_t *buf, size_t size)
{
    Yukon2State *s = qemu_get_nic_opaque(nc);
    uint8_t frame[2048] = { 0 };
    uint64_t addr;
    uint32_t what, status;
    unsigned len = MAX(size, 60);

    if (!yk_mac_ok(s, 0x800) || size > 1518 || !yk_ours(s, buf)) {
        return size;
    }
    if (s->ram && !s->rx_ram) {
        GERR("receiving without a RAM buffer\n");
        return size;
    }
    memcpy(frame, buf, size);
    if (!(R16(s, 0x280C) & 0x2000)) {
        stl_le_p(frame + len, crc32(0, frame, len));
        len += 4;
    }
    if (!yk_fetch(s, &s->rx, 0x400, false, &addr, &what)) {
        return size;
    }
    if (addr & 7) {
        GERR("rx buffer at %" PRIx64 " hangs the FIFO\n", addr);
    }
    if ((what & 0xFFFF) < len) {
        GERR("rx buffer of %u bytes for a frame of %u\n", what & 0xFFFF, len);
        return size;
    }
    pci_dma_write(PCI_DEVICE(s), addr, frame, len);
    status = len << 16 | 0x100 | (is_broadcast_ether_addr(buf) ? 0x200 : is_multicast_ether_addr(buf) ? 0x400 : 0);
    if (s->chip == FE_P && s->rev == 0 && (++s->frames & 1)) {
        status = 0x00070062;
    }
    yk_status(s, status, 0x60000000 | len);
    return size;
}

static void yk_link(NetClientState *nc)
{
    Yukon2State *s = qemu_get_nic_opaque(nc);
    phy_cable(&s->phy, nc);
}

static void yk_queue_reset(Queue *q)
{
    memset(q, 0, sizeof(*q));
    q->upper = 0xDEAD;
}

static void yk_chip_reset(Yukon2State *s)
{
    uint8_t keep[0x24];

    memcpy(keep, s->regs + 0x100, sizeof(keep));
    memset(s->regs, 0, sizeof(s->regs));
    memcpy(s->regs + 0x100, keep, sizeof(keep));
    yk_queue_reset(&s->rx);
    yk_queue_reset(&s->tx);
    s->phy_reset = s->mac_reset = s->rxf_reset = s->txf_reset = s->st_reset = true;
    s->rxf_on = s->txf_on = s->rx_ram = s->tx_ram = s->st_on = s->held = s->config_on = false;
    s->st_put = 0;
    s->cause = 0;
    phy_reset(&s->phy);
    yk_update(s);
}

static void yk_reset(DeviceState *dev)
{
    Yukon2State *s = YUKON2(dev);
    PCIDevice *d = PCI_DEVICE(dev);

    yk_chip_reset(s);
    s->sw_reset = s->master_reset = true;
    memcpy(s->regs + 0x100, s->conf.macaddr.a, 6);
    memcpy(s->regs + 0x108, s->conf.macaddr.a, 6);
    s->regs[0x119] = 'T';
    s->regs[0x11A] = s->rev << 4;
    s->regs[0x11B] = s->chip;
    s->regs[0x11C] = s->ram;
    s->regs[0x11E] = 1;
    /* The PHY switched off, as after a sleep. */
    pci_set_long(d->config + 0x40, 0x04000000);
    pci_set_long(d->config + 0x84, 0xFFFFFFFF);
}

static bool yk_phy_ok(Yukon2State *s)
{
    if (s->phy_reset || s->mac_reset) {
        GERR("PHY access while the %s is in reset\n", s->phy_reset ? "PHY" : "MAC");
        return false;
    }
    if (pci_get_long(PCI_DEVICE(s)->config + 0x40) & 0x04000000) {
        GERR("PHY access while it is off\n");
        return false;
    }
    return true;
}

static uint64_t yk_read(void *opaque, hwaddr a, unsigned size)
{
    Yukon2State *s = opaque;
    uint32_t v = ldn_le_p(s->regs + a, size);

    if (s->sw_reset && a >= 8 && (a < 0x100 || a > 0x123)) {
        GERR("read of %04x in reset\n", (int)a);
        return 0;
    }
    if (a >= 0x1C00 && a < 0x1E00) {
        return ldn_le_p(PCI_DEVICE(s)->config + a - 0x1C00, size);
    }
    if (a >= 0x2800 && a < 0x2900 && s->mac_reset) {
        GERR("read of %04x with the MAC in reset\n", (int)a);
        return 0xFFFF;
    }
    switch (a) {
    case 0x08:
        return s->cause;
    case 0x1C:
        v = s->cause & R32(s, 0x0C);
        if (v) {
            s->held = true;
            yk_update(s);
        }
        return v;
    default:
        return v;
    }
}

static void yk_queue_write(Yukon2State *s, Queue *q, int base, int reg, uint32_t v)
{
    bool rx = q == &s->rx;
    const char *name = rx ? "rx" : "tx";
    uint32_t last;

    switch (reg) {
    case 0x34:
        if (v & 0x01) {
            q->op = q->fifo = q->stopped = false;
        } else {
            q->fifo = v & 0x80 ? true : v & 0x40 ? false : q->fifo;
            q->op = v & 0x08 ? true : v & 0x04 ? false : q->op;
            q->stopped = v & 0x200 ? true : v & 0x100 ? false : q->stopped;
        }
        break;
    case 0x50:
        if (v & 1) {
            q->unreset = q->on = false;
            q->get = q->put = 0;
            q->has_upper = false;
            q->upper = 0xDEAD;
        }
        if (v & 2) {
            q->unreset = true;
        }
        if (v & 8) {
            last = R16(s, base + 0x54);
            if (!q->unreset || !q->op || !q->fifo) {
                GERR("%s list on before its queue\n", name);
            } else if (last == 0 || (last & (last + 1)) || last > 0xFFF || (R32(s, base + 0x58) & 7)) {
                GERR("%s list at %08x, last entry %u\n", name, R32(s, base + 0x58), last);
            } else {
                q->on = true;
            }
        }
        break;
    case 0x64:
        if (!q->on || v > R16(s, base + 0x54)) {
            GERR("%s put index %u%s\n", name, v, q->on ? "" : " with the list off");
            break;
        }
        q->put = v;
        if (rx) {
            qemu_flush_queued_packets(qemu_get_queue(s->nic));
        } else {
            yk_transmit(s);
        }
        break;
    }
}

static void yk_ram(Yukon2State *s, int base, bool *on, uint32_t v)
{
    uint32_t start = R32(s, base), end = R32(s, base + 4);

    if (v & 5) {
        *on = false;
    }
    if (v & 8) {
        if (end <= start || end >= s->ram * 512u) {
            GERR("RAM buffer from %x to %x\n", start, end);
        } else if (*on == false) {
            *on = true;
        }
    }
    if (s->rx_ram && s->tx_ram && R32(s, 0x804) >= R32(s, 0xA80)) {
        GERR("the pieces of the RAM buffer overlap\n");
    }
}

static void yk_mdio(Yukon2State *s, uint32_t v)
{
    int reg = v >> 6 & 31;

    if (v >> 11) {
        GERR("no PHY at %d\n", v >> 11);
        return;
    }
    if (yk_phy_ok(s)) {
        if (v & 0x20) {
            stw_le_p(s->regs + 0x2884, phy_read(&s->phy, reg));
        } else {
            phy_write(&s->phy, reg, R16(s, 0x2884));
        }
    } else {
        stw_le_p(s->regs + 0x2884, 0xFFFF);
    }
    stw_le_p(s->regs + 0x2880, (v & ~8) | (v & 0x20 ? 0x10 : 0));
}

static void yk_ctst(Yukon2State *s, uint32_t v)
{
    if (v & 0x01) {
        yk_chip_reset(s);
        s->sw_reset = true;
    }
    if (v & 0x02) {
        s->sw_reset = false;
    }
    if (v & 0x04) {
        s->master_reset = true;
    }
    if (v & 0x08) {
        s->master_reset = false;
    }
}

static void yk_write(void *opaque, hwaddr a, uint64_t val, unsigned size)
{
    Yukon2State *s = opaque;
    PCIDevice *d = PCI_DEVICE(s);
    uint32_t v = val;
    bool ok = false;

    for (int i = 0; i < ARRAY_SIZE(known); i++) {
        ok |= a >= known[i][0] && a + size - 1 <= known[i][1];
    }
    if (!ok) {
        GERR("write of %x to %04x\n", v, (int)a);
        return;
    }
    if (a == 0x04) {
        yk_ctst(s, v);
        return;
    }
    if (s->sw_reset && a != 0x0E68 && a != 0x0E48) {
        GERR("write to %04x in reset\n", (int)a);
        return;
    }
    if (a >= 0x100 && a < 0x11D) {
        GERR("write to %04x, read only\n", (int)a);
        return;
    }
    if (a >= 0x1C00 && a < 0x1E00) {
        a -= 0x1C00;
        if (!s->config_on) {
            GERR("configuration register %x is locked\n", (int)a);
        } else if (a == 6) {
            pci_set_word(d->config + 6, pci_get_word(d->config + 6) & ~(v & 0xF900));
        } else if (a < 0x40) {
            GERR("write to configuration register %x\n", (int)a);
        } else {
            stn_le_p(d->config + a, size, v);
        }
        return;
    }
    if (a >= 0x2800 && a < 0x2900) {
        if (s->mac_reset) {
            GERR("write to %04x with the MAC in reset\n", (int)a);
            return;
        }
        if (size != 2) {
            GERR("write of %u bytes to %04x\n", size, (int)a);
        }
    }
    stn_le_p(s->regs + a, size, v);
    switch (a) {
    case 0x0C:
        yk_update(s);
        break;
    case 0x2C:
        if (v == 2) {
            s->held = false;
            /* An edge again if something is left. */
            s->irq_was = false;
            yk_update(s);
        }
        break;
    case 0x158:
        s->config_on = v & 2 ? true : v & 1 ? false : s->config_on;
        break;
    case 0x400 ... 0x47F:
        yk_queue_write(s, &s->rx, 0x400, a - 0x400, v);
        break;
    case 0x680 ... 0x6FF:
        yk_queue_write(s, &s->tx, 0x680, a - 0x680, v);
        break;
    case 0x800 ... 0x827:
    case 0xA80 ... 0xAA7:
        if (!s->ram) {
            GERR("write to %04x: this chip has no RAM buffer\n", (int)a);
        }
        break;
    case 0x828:
        if (s->ram) {
            yk_ram(s, 0x800, &s->rx_ram, v);
        }
        break;
    case 0xAA8:
        if (s->ram) {
            yk_ram(s, 0xA80, &s->tx_ram, v);
        }
        break;
    case 0xC48:
        s->rxf_reset = v & 1 ? true : v & 2 ? false : s->rxf_reset;
        s->rxf_on = v & 1 ? false : v & 8 ? true : s->rxf_on;
        break;
    case 0xD48:
        s->txf_reset = v & 1 ? true : v & 2 ? false : s->txf_reset;
        s->txf_on = v & 1 ? false : v & 8 ? true : s->txf_on;
        if ((v & 8) && s->txf_reset) {
            GERR("tx FIFO on in reset\n");
        }
        break;
    case 0xE80:
        if (v & 1) {
            s->st_reset = true;
            s->st_on = false;
            s->st_put = 0;
        }
        if (v & 2) {
            s->st_reset = false;
        }
        if (v & 8) {
            uint32_t bytes = (R16(s, 0xE84) + 1) * 8;
            if (s->st_reset || (bytes & (bytes - 1)) || (R32(s, 0xE88) & (bytes - 1))) {
                GERR("status ring at %08x of %u bytes\n", R32(s, 0xE88), bytes);
            } else {
                s->st_on = true;
            }
        }
        if (v & 0x10) {
            s->cause &= ~(1u << 30);
            yk_update(s);
        }
        break;
    case 0xF00:
        if (v & 1) {
            s->mac_reset = true;
            memset(s->regs + 0x2800, 0, 0x100);
        } else if (v & 2) {
            s->mac_reset = false;
        }
        break;
    case 0xF04:
        if (v & 1) {
            s->phy_reset = true;
            phy_reset(&s->phy);
        } else if (v & 2) {
            if (s->phy_reset) {
                s->phy.regs[0] = 0x1000;
            }
            s->phy_reset = false;
        }
        break;
    case 0x2804:
        if (v & 0x1800) {
            yk_transmit(s);
            qemu_flush_queued_packets(qemu_get_queue(s->nic));
        }
        break;
    case 0x2880:
        yk_mdio(s, v);
        break;
    }
}

static const MemoryRegionOps yk_ops = {
    .read = yk_read,
    .write = yk_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .valid = { .min_access_size = 1, .max_access_size = 4 },
    .impl = { .min_access_size = 1, .max_access_size = 4 },
};

static NetClientInfo net_yk_info = {
    .type = NET_CLIENT_DRIVER_NIC,
    .size = sizeof(NICState),
    .can_receive = yk_can_receive,
    .receive = yk_receive,
    .link_status_changed = yk_link,
};

static void yk_realize(PCIDevice *dev, Error **errp)
{
    Yukon2State *s = YUKON2(dev);

    switch (pci_get_word(dev->config + PCI_DEVICE_ID)) {
    case 0x4362: s->chip = EC, s->rev = 2, s->ram = 12; break;
    case 0x4364: s->chip = EC_U, s->rev = 2; break;
    case 0x4354: s->chip = FE_P, s->rev = 0; break;
    default: s->chip = OPT, s->rev = 0; break;
    }
    s->phy.gigabit = s->chip != FE_P;
    s->phy.cable = true;
    s->phy.id1 = 0x0141;
    s->phy.id2 = 0x0CB0;
    dev->config[PCI_INTERRUPT_PIN] = 1;
    memory_region_init_io(&s->mmio, OBJECT(s), &yk_ops, s, "yukon2-mmio", SPACE);
    pci_register_bar(dev, 0, PCI_BASE_ADDRESS_SPACE_MEMORY | PCI_BASE_ADDRESS_MEM_TYPE_64, &s->mmio);
    if (msi_init(dev, 0x5C, 1, true, false, errp) < 0 || pcie_endpoint_cap_init(dev, 0xC0) < 0) {
        return;
    }

    qemu_macaddr_default_if_unset(&s->conf.macaddr);
    s->nic = qemu_new_nic(&net_yk_info, &s->conf, object_get_typename(OBJECT(dev)),
                          DEVICE(dev)->id, &DEVICE(dev)->mem_reentrancy_guard, s);
    qemu_format_nic_info_str(qemu_get_queue(s->nic), s->conf.macaddr.a);
}

static void yk_exit(PCIDevice *dev)
{
    pcie_cap_exit(dev);
    msi_uninit(dev);
    qemu_del_nic(YUKON2(dev)->nic);
}

static Property yk_properties[] = {
    DEFINE_NIC_PROPERTIES(Yukon2State, conf),
    DEFINE_PROP_END_OF_LIST(),
};

static void yk_class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    PCIDeviceClass *k = PCI_DEVICE_CLASS(klass);

    k->realize = yk_realize;
    k->exit = yk_exit;
    k->vendor_id = 0x11AB;
    k->device_id = (uintptr_t)data;
    k->revision = 0x12;
    k->class_id = PCI_CLASS_NETWORK_ETHERNET;
    dc->reset = yk_reset;
    dc->desc = "Marvell Yukon 2 Ethernet";
    device_class_set_props(dc, yk_properties);
    set_bit(DEVICE_CATEGORY_NETWORK, dc->categories);
}

#define CHIP(n, id) { .name = n, .parent = TYPE_YUKON2, .class_init = yk_class_init, .class_data = (void *)(id) }

static const TypeInfo yk_types[] = {
    {
        .name = TYPE_YUKON2,
        .parent = TYPE_PCI_DEVICE,
        .instance_size = sizeof(Yukon2State),
        .abstract = true,
        .interfaces = (InterfaceInfo[]) { { INTERFACE_PCIE_DEVICE }, { } },
    },
    CHIP("yukon-ec", 0x4362),
    CHIP("yukon-ecu", 0x4364),
    CHIP("yukon-fep", 0x4354),
    CHIP("yukon-opt", 0x4381),
};

DEFINE_TYPES(yk_types)
