/*
 * Aquantia/Marvell AQtion multi-gigabit Ethernet: a model strict enough to
 * test drivers against. Three cards:
 *
 *   aqc107  first generation, revision B0, firmware 3.1 started by the boot
 *           loader in the flash, MSI-X
 *   aqc108  first generation, revision B1, firmware 1.5 started by the boot
 *           loader in the ROM, MSI only, up to 5 Gbit/s
 *   aqc113  second generation, firmware 1.3, MSI-X
 *
 * It insists on: the order of the restart, the semaphores, the mailbox, the
 * handshake with the second generation's firmware, a complete setup before
 * frames move, descriptors without nonsense, the interrupt mode that fits.
 * Registers it does not know are reported.
 *
 * Not modelled: more than ring 0, offloads, RSS, VLAN filters, jumbo
 * frames, pauses, statistics, interrupt moderation, wake on LAN.
 *
 * Written by the same hand as the driver, from the same sources (OpenBSD's
 * and NetBSD's aq(4)): what those have wrong, both have wrong.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */

#include "qemu/osdep.h"
#include "hw/pci/pci_device.h"
#include "hw/pci/pcie.h"
#include "hw/pci/msi.h"
#include "hw/pci/msix.h"
#include "hw/qdev-properties.h"
#include "net/net.h"
#include "net/eth.h"
#include "qemu/log.h"
#include "qemu/module.h"
#include "qemu/timer.h"
#include "qapi/error.h"
#include "qom/object.h"

#define TYPE_AQ "aqtion-base"
OBJECT_DECLARE_SIMPLE_TYPE(AqState, AQ)

#define GERR(...) qemu_log_mask(LOG_GUEST_ERROR, "aqtion: " __VA_ARGS__)
#define SPACE 0x18000
#define FUSES 0x1FB00000u
#define MBOX  0x1FB10000u
#define ART_BASE 8

struct AqState {
    PCIDevice parent_obj;
    MemoryRegion mmio;
    NICState *nic;
    NICConf conf;
    uint32_t regs[SPACE / 4];
    bool v2, b1, fw1;
    int64_t alive_at;               /* the firmware runs from then on */
    int64_t kick_at, link_at;
    bool reset_ok;                  /* the restart was done in order */
    bool nvr_ok;
    unsigned daisy_wait, busy, ack_wait, tid;
    bool ram_taken, art_taken;
    uint32_t counter;
    uint32_t tx_head, rx_head;
    bool flushed;                   /* receive cache, since the ring stopped */
    uint32_t mask, status;
    bool level;
    unsigned rates;                 /* what the firmware was told to offer */
    unsigned frames;
};

#define R(s, a) ((s)->regs[(a) / 4])

static int64_t aq_now(void)
{
    return qemu_clock_get_ms(QEMU_CLOCK_VIRTUAL);
}

static bool aq_alive(AqState *s)
{
    return s->alive_at && aq_now() >= s->alive_at;
}

/* ---- which registers there are ---- */

static const struct { uint32_t from, to; uint8_t gen; } known[] = {
    { 0x0000, 0x0000, 3 }, { 0x0018, 0x001C, 3 }, { 0x00F4, 0x00F4, 2 }, { 0x0100, 0x0100, 1 },
    { 0x0200, 0x020C, 1 }, { 0x0360, 0x0374, 1 }, { 0x0388, 0x0388, 1 }, { 0x03A0, 0x03A8, 1 },
    { 0x03AC, 0x03AC, 2 }, { 0x0404, 0x0404, 1 }, { 0x0520, 0x0520, 1 }, { 0x0534, 0x0534, 1 },
    { 0x0704, 0x0704, 1 }, { 0x0E00, 0x0E04, 2 }, { 0x0F00, 0x0F08, 2 }, { 0x1014, 0x1014, 1 },
    { 0x2000, 0x2000, 3 }, { 0x2050, 0x2050, 3 }, { 0x2060, 0x2060, 3 }, { 0x2070, 0x2070, 3 },
    { 0x2090, 0x2090, 3 }, { 0x2100, 0x213C, 3 }, { 0x2180, 0x218C, 3 }, { 0x2300, 0x2300, 3 },
    { 0x3040, 0x3040, 2 }, { 0x32A8, 0x32A8, 1 }, { 0x4000, 0x4000, 1 }, { 0x5000, 0x5000, 1 },
    { 0x5040, 0x5040, 1 }, { 0x50F0, 0x50F0, 2 }, { 0x5100, 0x5100, 3 }, { 0x5104, 0x5104, 2 },
    { 0x5110, 0x521C, 3 }, { 0x5250, 0x526C, 3 }, { 0x5270, 0x5270, 3 }, { 0x5280, 0x5284, 3 },
    { 0x5300, 0x537C, 1 }, { 0x54C0, 0x54C4, 3 }, { 0x54C8, 0x54C8, 2 }, { 0x5580, 0x5580, 3 },
    { 0x5590, 0x5590, 3 }, { 0x5700, 0x5700, 3 }, { 0x5710, 0x5714, 3 }, { 0x5900, 0x590C, 2 },
    { 0x5A00, 0x5A00, 3 }, { 0x5A30, 0x5A30, 3 }, { 0x5A40, 0x5ABC, 3 }, { 0x5B00, 0x5B18, 3 },
    { 0x6100, 0x6100, 3 }, { 0x6180, 0x6180, 3 }, { 0x6FF0, 0x6FF0, 2 }, { 0x7000, 0x7000, 1 },
    { 0x7040, 0x7040, 3 }, { 0x7100, 0x7100, 3 }, { 0x7110, 0x7110, 3 }, { 0x7200, 0x7200, 3 },
    { 0x7210, 0x7210, 3 }, { 0x7300, 0x7300, 3 }, { 0x7310, 0x7310, 3 }, { 0x7800, 0x7800, 3 },
    { 0x7810, 0x7810, 3 }, { 0x7820, 0x7824, 3 }, { 0x7900, 0x7900, 3 }, { 0x7910, 0x7914, 3 },
    { 0x799C, 0x79B8, 2 }, { 0x7A1C, 0x7A1C, 2 }, { 0x7B20, 0x7B20, 1 }, { 0x7B40, 0x7B40, 3 },
    { 0x7C00, 0x7C18, 3 }, { 0x7C28, 0x7C28, 2 }, { 0x8400, 0x8400, 3 }, { 0x8480, 0x8480, 3 },
    { 0x8980, 0x89FC, 1 }, { 0x12000, 0x12A60, 2 }, { 0x13000, 0x13800, 2 }, { 0x14000, 0x147FC, 2 },
};

static bool aq_known(AqState *s, uint32_t a)
{
    for (int i = 0; i < ARRAY_SIZE(known); i++) {
        if (a >= known[i].from && a <= known[i].to) {
            return known[i].gen & (s->v2 ? 2 : 1);
        }
    }
    return false;
}

/* ---- interrupts: cause 0 is all a driver with one vector uses ---- */

static void aq_update(AqState *s)
{
    PCIDevice *d = PCI_DEVICE(s);
    uint32_t mode = R(s, 0x2300), now = s->status & s->mask;
    int want = msix_enabled(d) ? 2 : msi_enabled(d) ? 1 : 0;

    if (!now) {
        if (s->level) {
            pci_set_irq(d, 0);
            s->level = false;
        }
        return;
    }
    if ((mode & 3) != want || !!(mode & 4) != (want == 2)) {
        GERR("interrupt mode %08x, but the kernel uses %s\n", mode,
             want == 2 ? "MSI-X" : want ? "MSI" : "the line");
        return;
    }
    if (want == 2) {
        for (int i = 0; i < 32; i++) {
            if (now & (1u << i)) {
                if (i >= 8 || i > 0) {
                    GERR("cause %d has no vector\n", i);
                } else {
                    msix_notify(d, i);
                }
            }
        }
    } else if (want == 1) {
        msi_notify(d, 0);
    } else if (!s->level) {
        pci_set_irq(d, 1);
        s->level = true;
    }
    /* What was told masks itself, if asked to. */
    s->mask &= ~(now & R(s, 0x2090));
}

static void aq_raise(AqState *s, bool tx)
{
    uint32_t map = R(s, 0x2100) >> (tx ? 24 : 8);
    uint32_t wb = tx ? R(s, 0x7B40) & 0x12 : R(s, 0x5A30) & 0xC;

    if (!(map & 0x80)) {
        GERR("the %s ring has no interrupt\n", tx ? "send" : "receive");
        return;
    }
    if (!wb) {
        GERR("the %s ring's interrupts are off\n", tx ? "send" : "receive");
        return;
    }
    s->status |= 1u << (map & 0x1F);
    aq_update(s);
}

/* ---- the firmware and the link ---- */

enum { M100 = 1, G1 = 2, G2_5 = 4, G5 = 8, G10 = 16 };

static void aq_offer(AqState *s, unsigned rates)
{
    if (s->fw1 && (rates & G10)) {
        GERR("an AQC108 does not do 10 Gbit/s\n");
        rates &= ~G10;
    }
    if (rates != s->rates) {
        s->rates = rates;
        s->link_at = rates ? aq_now() + 300 : 0;
    }
}

static unsigned aq_speed(AqState *s)
{
    if (!aq_alive(s) || !s->link_at || aq_now() < s->link_at || qemu_get_queue(s->nic)->link_down) {
        return 0;
    }
    return s->rates & G10 ? G10 : s->rates & G5 ? G5 : s->rates & G2_5 ? G2_5 : s->rates & G1 ? G1 : M100;
}

static void aq_told(AqState *s)
{
    uint32_t v = R(s, 0x368);

    if (!aq_alive(s)) {
        GERR("link set while the firmware is not running\n");
        return;
    }
    if (s->fw1) {
        unsigned r = v >> 16;

        if ((v & 0xFF) != 2 && (v & 0xFF) != 0) {
            GERR("firmware 1 in state %d\n", v & 0xFF);
        }
        aq_offer(s, (v & 0xFF) != 2 ? 0 :
                 (r & 0x20 ? M100 : 0) | (r & 0x10 ? G1 : 0) | (r & 8 ? G2_5 : 0) | (r & 6 ? G5 : 0) | (r & 1 ? G10 : 0));
    } else {
        aq_offer(s, R(s, 0x36C) & 0x400000 ? 0 :
                 (v & 0x20 ? M100 : 0) | (v & 0x100 ? G1 : 0) | (v & 0x200 ? G2_5 : 0) | (v & 0x400 ? G5 : 0) |
                 (v & 0x800 ? G10 : 0));
    }
}

/* The second generation reads its orders when told they are complete. */
static void aq_orders(AqState *s)
{
    uint32_t o = R(s, 0x12018), policy = R(s, 0x12A58);

    if (!aq_alive(s)) {
        GERR("orders while the firmware is not running\n");
        return;
    }
    if (R(s, 0x12000) < 1514 || R(s, 0x12000) > 16352) {
        GERR("longest frame %u\n", R(s, 0x12000));
    }
    if ((policy & 0x18100) != 0x18100 || (policy & 0x7C7C7C)) {
        GERR("request policy %08x\n", policy);
    }
    if ((R(s, 0x12010) & 0xF) == 1) {
        aq_offer(s, !(o & 1) ? 0 : (o & 0x200 ? M100 : 0) | (o & 0x400 ? G1 : 0) | (o & 0x1800 ? G2_5 : 0) |
                 (o & 0x6000 ? G5 : 0) | (o & 0x8000 ? G10 : 0));
    } else {
        aq_offer(s, 0);
    }
}

static uint32_t aq_ram(AqState *s, uint32_t a)
{
    const uint8_t *m = s->conf.macaddr.a;

    switch (a) {
    case FUSES + 160: return ldl_be_p(m);
    case FUSES + 164: return lduw_be_p(m + 4) << 16;
    case MBOX: return 1;
    case MBOX + 4: return s->counter++ / 4;
    }
    GERR("firmware memory at %08x\n", a);
    return 0;
}

/* Everything but what the boot loaders keep. */
static void aq_clear(AqState *s)
{
    static const uint32_t keep[] = { 0x388, 0x404, 0x520, 0x534, 0x704, 0x3A0 };
    uint32_t kept[ARRAY_SIZE(keep)];

    for (int i = 0; i < ARRAY_SIZE(keep); i++) {
        kept[i] = R(s, keep[i]);
    }
    memset(s->regs, 0, sizeof(s->regs));
    for (int i = 0; i < ARRAY_SIZE(keep); i++) {
        R(s, keep[i]) = kept[i];
    }
    R(s, 0x001C) = s->v2 ? 2 : s->b1 ? 0xA : 2;
    R(s, 0x4000) = R(s, 0x5000) = R(s, 0x7000) = 1 << 29;
    R(s, 0x0000) = 1 << 14;
    R(s, 0x2300) = 1 << 29;
    /* Not what the driver wants: it has to set these. */
    R(s, 0x7900) = 1 << 5;
    R(s, 0x5280) = 0;
    R(s, 0x7310) = 0x80000000;
    R(s, 0x8480) = R(s, 0x6180) = 0x80000000;
    s->tx_head = s->rx_head = 0;
    s->flushed = true;
    s->mask = s->status = 0;
    s->rates = 0;
    s->link_at = 0;
    s->ram_taken = s->art_taken = false;
    s->busy = 0;
    s->frames = 0;
    aq_update(s);
}

static void aq_global_reset(AqState *s)
{
    bool open = !((R(s, 0x4000) | R(s, 0x5000) | R(s, 0x7000)) & (1 << 29));

    if (!open) {
        if (R(s, 0x404) == 0x40E1 && !s->fw1 && s->nvr_ok) {
            /* First half of the flash loader's restart: the CPU alone. */
            s->alive_at = 0;
            return;
        }
        GERR("reset while some units are kept out of it\n");
        return;
    }
    if (R(s, 0x32A8)) {
        GERR("reset with power gating on\n");
    }
    if (!R(s, 0x3A0)) {
        GERR("reset without freeing the CPU's semaphore\n");
    }
    if (s->fw1 && R(s, 0x388) != 0xDEAD) {
        GERR("reset without marking the exit code\n");
    }
    if (!s->fw1 && !(R(s, 0x704) & 0x10)) {
        GERR("reset without a kick\n");
    }
    aq_clear(s);
    s->reset_ok = true;
    s->alive_at = aq_now() + 60;
}

/* ---- sending ---- */

static bool aq_tx_ready(AqState *s)
{
    uint32_t b = R(s, 0x7900), size = R(s, 0x7910) & 0x1FF, t = R(s, 0x7914);

    if (!s->reset_ok) {
        GERR("sending on a card that was not restarted\n");
        return false;
    }
    if ((b & 0x105) != 0x105 || (b & 0x20) || (s->v2 && !(b & 0x200))) {
        GERR("send buffer %08x\n", b);
        return false;
    }
    if (!size || size > (s->v2 ? 128 : 160) || (t >> 16) <= (t & 0xFFFF) || (t >> 16) > size * 32) {
        GERR("send buffer of %u KiB, marks %08x\n", size, t);
        return false;
    }
    if (!(R(s, 0x7110) & 0x1FF) || !(R(s, 0x7210) & 0x1FF) || !(R(s, 0x7110) >> 16) || !(R(s, 0x7210) >> 16)) {
        GERR("traffic class 0 has no credits\n");
        return false;
    }
    if (R(s, 0x7310) != 0xA || (R(s, 0x8480) & 0x80000000)) {
        GERR("descriptor rate %08x, DCA %08x\n", R(s, 0x7310), R(s, 0x8480));
        return false;
    }
    if (!s->v2 && (R(s, 0x7B20) != 24 || (R(s, 0x1014) & 0x707) != 0x404)) {
        GERR("reads of the host not limited\n");
        return false;
    }
    if (s->v2 ? R(s, 0x7040) || !(R(s, 0x7A1C) & 0xFF00) || R(s, 0x799C) : R(s, 0x7040) != 0x10000) {
        GERR("send path half set up\n");
        return false;
    }
    return true;
}

static void aq_transmit(AqState *s)
{
    uint32_t n = R(s, 0x7C08) & 0xFF8, tail = R(s, 0x7C10);
    uint64_t ring = R(s, 0x7C00) | (uint64_t)R(s, 0x7C04) << 32;
    uint8_t frame[2048];
    bool any = false;

    if (!(R(s, 0x7C08) & 0x80000000) || s->tx_head == tail) {
        return;
    }
    if (!n || !ring || (ring & 127) || tail >= n) {
        GERR("send ring at %" PRIx64 ", %u long, tail %u\n", ring, n, tail);
        return;
    }
    if (!aq_tx_ready(s) || !aq_speed(s)) {
        return;
    }
    while (s->tx_head != tail) {
        uint32_t d[4], c, len;

        pci_dma_read(PCI_DEVICE(s), ring + s->tx_head * 16, d, 16);
        c = le32_to_cpu(d[2]);
        len = c >> 4 & 0xFFFF;
        if ((c & 0xFFF00003) != 0x08A00001 || len < 14 || len > 1514 || le32_to_cpu(d[3]) != len << 14) {
            GERR("send descriptor %u: %08x %08x\n", s->tx_head, c, le32_to_cpu(d[3]));
        } else {
            pci_dma_read(PCI_DEVICE(s), le32_to_cpu(d[0]) | (uint64_t)le32_to_cpu(d[1]) << 32, frame, len);
            qemu_send_packet(qemu_get_queue(s->nic), frame, len);
        }
        d[2] = cpu_to_le32(c | 1 << 20);
        pci_dma_write(PCI_DEVICE(s), ring + s->tx_head * 16 + 8, &d[2], 4);
        s->tx_head = (s->tx_head + 1) % n;
        any = true;
    }
    if (any) {
        aq_raise(s, true);
    }
}

/* ---- receiving ---- */

/* The second generation's table: what happens to a frame with these tags. */
static bool aq_resolver(AqState *s, uint32_t tags)
{
    for (int i = 0; i < 128; i++) {
        uint32_t *e = &R(s, 0x14000 + (i + ART_BASE) * 16);

        if (e[2] && (tags & e[1]) == e[0]) {
            return e[2] != 1;
        }
    }
    GERR("no entry for frames with tags %08x\n", tags);
    return false;
}

static bool aq_wanted(AqState *s, const uint8_t *b)
{
    uint32_t tags = 0;
    bool pass = false;

    if (is_broadcast_ether_addr(b)) {
        uint32_t v = R(s, 0x5100);

        pass = (v & 0x7001) == 0x1001 && (v >> 16);
        tags = R(s, 0x50F0) & 0x3F;
    } else if (is_multicast_ether_addr(b)) {
        pass = (R(s, 0x5270) & 0x4000) && (R(s, 0x5250) & 0x80000000);
        tags = 0x40;
    } else {
        for (int i = 0; i < 34; i++) {
            uint32_t h = R(s, 0x5114 + i * 8);

            if ((h & 0x80000000) && (h & 0xFFFF) == lduw_be_p(b) && R(s, 0x5110 + i * 8) == ldl_be_p(b + 2)) {
                pass = (h & 0x70000) == 0x10000;
                tags = h >> 22 & 0x3F;
            }
        }
    }
    if (!pass) {
        return false;
    }
    if (lduw_be_p(b + 12) == 0x8100) {
        if (!(R(s, 0x5280) & 2)) {
            return false;
        }
    } else if ((R(s, 0x5280) & 0x3C) != 0xC) {
        GERR("frames without a VLAN are not accepted: %08x\n", R(s, 0x5280));
        return false;
    } else {
        tags |= 0x4000;
    }
    if (s->v2) {
        if (!(R(s, 0x5104) & 0x800) || (R(s, 0x6FF0) & 0xFFFF) != 0xFFFF) {
            GERR("the table of filters is off\n");
            return false;
        }
        return aq_resolver(s, tags);
    }
    return true;
}

static bool aq_can_receive(NetClientState *nc)
{
    AqState *s = qemu_get_nic_opaque(nc);

    return (R(s, 0x5B08) & 0x80000000) && (R(s, 0x5700) & 1) && aq_speed(s) && s->rx_head != R(s, 0x5B10);
}

static ssize_t aq_receive(NetClientState *nc, const uint8_t *buf, size_t size)
{
    AqState *s = qemu_get_nic_opaque(nc);
    uint32_t c = R(s, 0x5B08), n = c & 0x1FF8, d[4], kib = R(s, 0x5710) & 0x1FF, t = R(s, 0x5714);
    uint64_t ring = R(s, 0x5B00) | (uint64_t)R(s, 0x5B04) << 32;
    uint8_t frame[2048] = { 0 };

    if (!aq_can_receive(nc)) {
        return 0;
    }
    if (size > sizeof(frame)) {
        return size;
    }
    if (!n || !ring || (ring & 127) || R(s, 0x5B10) >= n || (c & 0x30000000) || (R(s, 0x5B18) & 0xFFF) != 2) {
        GERR("receive ring at %" PRIx64 ", control %08x, buffers %x\n", ring, c, R(s, 0x5B18));
        return size;
    }
    if ((R(s, 0x5700) & 0x131) != 0x101 || !kib || kib > (s->v2 ? 192 : 320) || (t & 0x80000000) ||
        (t >> 16 & 0x3FFF) <= (t & 0x3FFF) || R(s, 0x54C0) || R(s, 0x54C4) || (R(s, 0x6180) & 0x80000000)) {
        GERR("receive path half set up\n");
        return size;
    }
    if (s->v2 && (R(s, 0x5900) || (R(s, 0x54C8) & 0x1FF) != 0x1FF)) {
        GERR("queue 0 is not of traffic class 0\n");
        return size;
    }
    memcpy(frame, buf, size);
    size = MAX(size, 60);
    if (!aq_wanted(s, frame)) {
        return size;
    }
    pci_dma_read(PCI_DEVICE(s), ring + s->rx_head * 16, d, 16);
    if ((!d[0] && !d[1]) || d[2] || d[3]) {
        GERR("receive descriptor %u: %08x %08x %08x %08x\n", s->rx_head, d[0], d[1], d[2], d[3]);
        return size;
    }
    pci_dma_write(PCI_DEVICE(s), le32_to_cpu(d[0]) | (uint64_t)le32_to_cpu(d[1]) << 32, frame, size);
    d[0] = 0;
    d[1] = 0xDEADBEEF;
    d[2] = cpu_to_le32((uint32_t)size << 16 | 3);
    d[3] = 0;
    pci_dma_write(PCI_DEVICE(s), ring + s->rx_head * 16, d, 16);
    s->rx_head = (s->rx_head + 1) % n;
    aq_raise(s, false);
    return size;
}

/* ---- registers ---- */

static uint64_t aq_read(void *opaque, hwaddr a, unsigned size)
{
    AqState *s = opaque;
    unsigned sp;

    if (!aq_known(s, a)) {
        GERR("read of unknown register %05x\n", (unsigned)a);
        return 0;
    }
    switch (a) {
    case 0x018:
        return !aq_alive(s) ? 0 : s->fw1 ? 0x0105003A : 0x03010079;
    case 0x0F4:
        return 0x01008502;
    case 0x360:
        /* Later than the version. */
        return aq_alive(s) && aq_now() > s->alive_at + 20 ? MBOX : 0;
    case 0x364:
        return s->fw1 ? R(s, a) : FUSES;
    case 0x374:
        return s->fw1 ? FUSES : 0;
    case 0x36C:
        if (!s->fw1) {
            return R(s, a);
        }
        sp = aq_speed(s);
        return (sp == G5 ? 4 : sp == G2_5 ? 8 : sp == G1 ? 0x10 : sp ? 0x20 : 0) << 16 | (R(s, 0x368) & 0xFF);
    case 0x370:
        if (s->fw1) {
            return R(s, a);
        }
        sp = aq_speed(s);
        return sp == G10 ? 0x800 : sp == G5 ? 0x400 : sp == G2_5 ? 0x200 : sp == G1 ? 0x100 : sp ? 0x20 : 0;
    case 0x388:
        if (s->fw1 && aq_alive(s)) {
            return 0xABBA;
        }
        return R(s, a);
    case 0x704:
        if (s->fw1) {
            return 0x06000000;
        }
        if (s->daisy_wait) {
            s->daisy_wait--;
            return 0x06000000;
        }
        return s->kick_at && aq_now() >= s->kick_at ? (R(s, a) |= 0x10) : R(s, a);
    case 0x3A8:
        if (s->ram_taken) {
            return 0;
        }
        s->ram_taken = true;
        return 1;
    case 0x3AC:
        if (s->art_taken) {
            return 0;
        }
        s->art_taken = true;
        return 1;
    case 0x200:
        if (s->busy) {
            s->busy--;
            return R(s, a) | 0x100;
        }
        return R(s, a);
    case 0x208:
        /* B1: the address moves on once the word is there. */
        if (s->b1 && s->busy && !--s->busy) {
            R(s, a) += 4;
        }
        return R(s, a);
    case 0x20C:
        if (s->busy) {
            GERR("mailbox read too early\n");
            return 0;
        }
        return R(s, a);
    case 0xE04:
        if (s->ack_wait && !--s->ack_wait) {
            R(s, a) = 0;
        }
        return R(s, a);
    case 0xF00:
        return 0;
    case 0x2000:
        return s->status;
    case 0x2060:
        return s->mask;
    case 0x3040:
        if (!s->alive_at) {
            return 0;
        }
        return (aq_now() + 30 >= s->alive_at ? 1u << 24 : 0) | (aq_alive(s) ? 1u << 31 : 0);
    case 0x5B0C:
        return s->rx_head;
    case 0x7C0C:
        return s->tx_head;
    case 0x12008:
        return aq_alive(s) ? ldl_le_p(s->conf.macaddr.a) : 0;
    case 0x1200C:
        return aq_alive(s) ? lduw_le_p(s->conf.macaddr.a + 4) : 0;
    case 0x13000:
        /* Now and then the firmware is just writing. */
        s->tid++;
        return s->tid % 4 == 1 ? 0x00020001 : s->tid / 8 * 0x00010001;
    case 0x13004:
        return 123 << 16 | 3 << 8 | 1;
    case 0x13010:
        return 1;
    case 0x13014:
        sp = aq_speed(s);
        return (sp == G10 ? 6 : sp == G5 ? 5 : sp == G2_5 ? 4 : sp == G1 ? 3 : sp ? 2 : 0) << 4 | (sp ? 1 << 11 : 0);
    case 0x1377C:
        return ART_BASE / 8 << 16;
    }
    return R(s, a);
}

static void aq_write(void *opaque, hwaddr a, uint64_t v64, unsigned size)
{
    AqState *s = opaque;
    uint32_t v = v64, old;

    if (!aq_known(s, a)) {
        GERR("write of %08x to unknown register %05x\n", v, (unsigned)a);
        return;
    }
    if (a >= 0x1000 && a != 0x32A8 && a != 0x3040 && a != 0x4000 && a != 0x5000 && a != 0x7000 && !aq_alive(s)) {
        GERR("%05x written while the firmware is not running\n", (unsigned)a);
    }
    old = R(s, a);
    R(s, a) = v;
    switch (a) {
    case 0x000:
        if (v & 0x8000) {
            if (v & 0x4000) {
                GERR("reset asked and forbidden\n");
            } else if (s->v2) {
                GERR("the second generation does not restart like this\n");
            } else {
                aq_global_reset(s);
            }
            R(s, a) &= ~0x8000;
        }
        break;
    case 0x100:
        s->nvr_ok = v == 0x809F && old == 0x9F && R(s, 0x534) == 0xA0;
        break;
    case 0x200:
        if (v & 0x8000) {
            if (!s->ram_taken) {
                GERR("mailbox used without its semaphore\n");
            }
            R(s, 0x20C) = aq_ram(s, R(s, 0x208));
            R(s, a) &= ~0x8000;
            s->busy = 5;
        }
        break;
    case 0x360:
    case 0x374:
        GERR("%03x is the firmware's\n", (unsigned)a);
        break;
    case 0x36C:
        if (s->fw1) {
            GERR("%03x is the firmware's\n", (unsigned)a);
            break;
        }
        aq_told(s);
        break;
    case 0x368:
        if (s->fw1 && (!R(s, 0x370) || R(s, 0x364))) {
            GERR("firmware 1 was not told a driver is there\n");
        }
        aq_told(s);
        break;
    case 0x3A8:
        s->ram_taken = false;
        break;
    case 0x3AC:
        s->art_taken = false;
        break;
    case 0x404:
        if (v == 0x180E0 && R(s, 0x520) == 1) {
            s->kick_at = aq_now() + 10;
        }
        break;
    case 0xE00:
        if (v & 1) {
            aq_orders(s);
            R(s, 0xE04) = 1;
            s->ack_wait = 20;
        }
        break;
    case 0x2050:
        s->status &= ~v;
        aq_update(s);
        break;
    case 0x2060:
        s->mask |= v;
        aq_update(s);
        break;
    case 0x2070:
        s->mask &= ~v;
        aq_update(s);
        break;
    case 0x2300:
        if (v & (1u << 31)) {
            if (v & (1 << 29)) {
                GERR("interrupts reset and kept out of it\n");
            }
            s->mask = s->status = 0;
            R(s, a) &= ~(1u << 31);
        }
        aq_update(s);
        break;
    case 0x3040:
        if (v == 1) {
            aq_clear(s);
            s->reset_ok = true;
            s->alive_at = aq_now() + 60;
        }
        break;
    case 0x5A00:
        if ((v ^ old) & 1) {
            s->flushed = true;
        }
        break;
    case 0x5B08:
        if (!(v & 0x80000000) && (old & 0x80000000)) {
            s->flushed = false;
        }
        if ((v & 0x80000000) && !(old & 0x80000000)) {
            if (!s->flushed) {
                GERR("receive ring started with old descriptors in the cache\n");
            }
            if (R(s, 0x5B10) != s->rx_head) {
                R(s, 0x5B10) = s->rx_head;
            }
        }
        break;
    case 0x5700:
    case 0x5B10:
        qemu_flush_queued_packets(qemu_get_queue(s->nic));
        break;
    case 0x7C08:
        if ((v & 0x80000000) && !(old & 0x80000000) && R(s, 0x7C10) != s->tx_head) {
            GERR("send ring started with tail %u, head %u\n", R(s, 0x7C10), s->tx_head);
        }
        break;
    case 0x7C10:
        aq_transmit(s);
        break;
    }
    if (a >= 0x14000 && !s->art_taken) {
        GERR("table of filters written without its semaphore\n");
    }
    if (a >= 0x14000 && a < 0x14000 + ART_BASE * 16) {
        GERR("that part of the table of filters is not the host's\n");
    }
}

static const MemoryRegionOps aq_ops = {
    .read = aq_read,
    .write = aq_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .valid = { .min_access_size = 4, .max_access_size = 4 },
    .impl = { .min_access_size = 4, .max_access_size = 4 },
};

/* Power on: the card starts its firmware by itself. */
static void aq_reset(DeviceState *dev)
{
    AqState *s = AQ(dev);

    memset(s->regs, 0, sizeof(s->regs));
    aq_clear(s);
    R(s, 0x32A8) = 1;
    s->reset_ok = s->nvr_ok = false;
    s->kick_at = 0;
    s->daisy_wait = 20;
    s->alive_at = aq_now() + 100;
}

static void aq_link_changed(NetClientState *nc)
{
    AqState *s = qemu_get_nic_opaque(nc);

    s->link_at = s->rates ? aq_now() + 300 : 0;
}

static NetClientInfo net_aq_info = {
    .type = NET_CLIENT_DRIVER_NIC,
    .size = sizeof(NICState),
    .can_receive = aq_can_receive,
    .receive = aq_receive,
    .link_status_changed = aq_link_changed,
};

static void aq_realize(PCIDevice *dev, Error **errp)
{
    AqState *s = AQ(dev);
    uint16_t id = pci_get_word(dev->config + PCI_DEVICE_ID);

    s->v2 = id == 0x04C0;
    s->b1 = s->fw1 = id == 0x08B1;
    dev->config[PCI_INTERRUPT_PIN] = 1;
    memory_region_init_io(&s->mmio, OBJECT(s), &aq_ops, s, "aqtion-mmio", s->v2 ? 0x20000 : 0x10000);
    pci_register_bar(dev, 0, PCI_BASE_ADDRESS_SPACE_MEMORY | PCI_BASE_ADDRESS_MEM_TYPE_64, &s->mmio);
    if (pcie_endpoint_cap_v1_init(dev, 0x80) < 0 || msi_init(dev, 0x40, 1, true, false, errp) < 0) {
        return;
    }
    if (!s->b1 && msix_init_exclusive_bar(dev, 8, 2, errp) < 0) {
        return;
    }
    if (!s->b1) {
        for (int i = 0; i < 8; i++) {
            msix_vector_use(dev, i);
        }
    }
    qemu_macaddr_default_if_unset(&s->conf.macaddr);
    s->nic = qemu_new_nic(&net_aq_info, &s->conf, object_get_typename(OBJECT(dev)),
                          DEVICE(dev)->id, &DEVICE(dev)->mem_reentrancy_guard, s);
    qemu_format_nic_info_str(qemu_get_queue(s->nic), s->conf.macaddr.a);
}

static void aq_exit(PCIDevice *dev)
{
    if (!AQ(dev)->b1) {
        msix_uninit_exclusive_bar(dev);
    }
    msi_uninit(dev);
    pcie_cap_v1_exit(dev);
    qemu_del_nic(AQ(dev)->nic);
}

static Property aq_properties[] = {
    DEFINE_NIC_PROPERTIES(AqState, conf),
    DEFINE_PROP_END_OF_LIST(),
};

static void aq_class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    PCIDeviceClass *k = PCI_DEVICE_CLASS(klass);

    k->realize = aq_realize;
    k->exit = aq_exit;
    k->vendor_id = 0x1D6A;
    k->device_id = (uintptr_t)data;
    k->class_id = PCI_CLASS_NETWORK_ETHERNET;
    dc->reset = aq_reset;
    dc->desc = "Aquantia AQtion Ethernet";
    device_class_set_props(dc, aq_properties);
    set_bit(DEVICE_CATEGORY_NETWORK, dc->categories);
}

#define CHIP(n, id) { .name = n, .parent = TYPE_AQ, .class_init = aq_class_init, .class_data = (void *)(id) }

static const TypeInfo aq_types[] = {
    {
        .name = TYPE_AQ,
        .parent = TYPE_PCI_DEVICE,
        .instance_size = sizeof(AqState),
        .abstract = true,
        .interfaces = (InterfaceInfo[]) { { INTERFACE_PCIE_DEVICE }, { } },
    },
    CHIP("aqc107", 0x07B1),
    CHIP("aqc108", 0x08B1),
    CHIP("aqc113", 0x04C0),
};

DEFINE_TYPES(aq_types)
