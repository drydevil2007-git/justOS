/*
 * Atheros AR813x, AR815x, AR816x and Killer E2200, as seen by a driver.
 *
 * Written for testing justOS drivers, after OpenBSD's alc(4) and its
 * register list; no datasheet is public. Strict like rtl8169.c: misuse is
 * reported with LOG_GUEST_ERROR.
 *
 *   ar8131  1969:1063 (L1C)        gigabit
 *   ar8152  1969:2060 (L2CB v1.1)  100 Mbit/s
 *   ar8161  1969:1091 revision B   gigabit, the newer register layout
 *   e2200   1969:e091 revision A1  the same, with that revision's quirks
 *
 * What it insists on: the PHY out of reset before any access to it; the
 * MAC address loaded from the chip's memory; the rings' addresses taken
 * over with DMA_BLOCK; a reset after which nothing of the rings is left;
 * the MAC at the PHY's speed; receive results the driver gave back.
 * Not modelled: offloads, VLAN tags, power states, interrupt mitigation.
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
#include "qemu/log.h"
#include "qemu/module.h"
#include "qapi/error.h"
#include "qom/object.h"
#include "phy.h"

#define TYPE_ALX "alx-base"
OBJECT_DECLARE_SIMPLE_TYPE(AlxState, ALX)

#define GERR(...) qemu_log_mask(LOG_GUEST_ERROR, "alx: " __VA_ARGS__)

enum {
    TWSI_CFG = 0x218, TWSI_DEBUG = 0x1108, MASTER = 0x1400, GPHY_CFG = 0x140C, IDLE = 0x1410,
    MDIO = 0x1414, EXT_MDIO = 0x1448, MAC_CFG = 0x1480, PAR0 = 0x1488, PAR1 = 0x148C, MAR0 = 0x1490,
    FRAME_SIZE = 0x149C, WOL = 0x14A0, DMA_BLOCK = 0x1534, RX_HI = 0x1540, TX_HI = 0x1544,
    RD0 = 0x1550, RD_CNT = 0x1560, RX_BUF = 0x1564, RRD0 = 0x1568, RRD_CNT = 0x1578,
    TDL = 0x1580, TD_CNT = 0x1584, TXQ = 0x1590, RXQ = 0x15A0, DMA_CFG = 0x15C0,
    RD0_PROD = 0x15E0, TD_PROD = 0x15F2, TD_CONS = 0x15F6, INTR = 0x1600, INTR_MASK = 0x1604,
};

#define MASTER_RESET 0x00000001
#define MASTER_OTP   0x80000000u
#define MAC_TX       0x00000001
#define MAC_RX       0x00000002
#define MAC_CRC      0x00000040
#define MAC_PAD      0x00000080
#define MAC_PROMISC  0x00008000
#define MAC_SPEED(v) (((v) >> 20) & 3)
#define MAC_ALLMULTI 0x02000000
#define MAC_BCAST    0x04000000
#define TXQ_ENB      0x00000020
#define RXQ_ENB0     0x80000000u
#define INT_UNDERRUN 0x00000010
#define INT_TX       0x00008000
#define INT_RX       0x00010000
#define INT_DIS      0x80000000u

struct AlxState {
    PCIDevice parent_obj;
    NICState *nic;
    NICConf conf;
    MemoryRegion mmio;

    uint8_t regs[0x2000];
    Phy phy;
    uint16_t dbg[0x100];
    uint16_t dbg_addr;
    uint16_t ext[8][0x10000];
    bool is_816x, irq_level;

    /* Taken over by DMA_BLOCK. */
    bool loaded;
    uint64_t tx_ring, rx_ring, results;
    uint32_t tx_count, rx_count, result_count, rx_buf;
    uint32_t tx_cons, rx_cons, result;
};

static uint32_t r32(AlxState *s, int off)
{
    return ldl_le_p(&s->regs[off]);
}

static void w32(AlxState *s, int off, uint32_t v)
{
    stl_le_p(&s->regs[off], v);
}

static void update_irq(AlxState *s)
{
    uint32_t st = r32(s, INTR);

    nic_irq(PCI_DEVICE(s), &s->irq_level, !(st & INT_DIS) && (st & r32(s, INTR_MASK)));
}

static void raise_irq(AlxState *s, uint32_t bits)
{
    w32(s, INTR, r32(s, INTR) | bits);
    update_irq(s);
}

static bool speed_ok(AlxState *s)
{
    int speed = phy_speed(&s->phy);
    int want = speed == 1000 ? 2 : 1;

    if (MAC_SPEED(r32(s, MAC_CFG)) != want) {
        GERR("the MAC runs at speed %d, the PHY at %d Mbit/s\n", MAC_SPEED(r32(s, MAC_CFG)), speed);
        return false;
    }
    return true;
}

static void mdio(AlxState *s, uint32_t v)
{
    int reg = (v >> 16) & 31;
    bool read = v & 0x00200000;
    uint16_t data = v;

    if (!(v & 0x00800000)) {
        return;
    }
    if (!(r32(s, GPHY_CFG) & 1)) {
        GERR("PHY access while it is in reset\n");
        data = 0xFFFF;
    } else if (v & 0x40000000) {
        uint32_t at = r32(s, EXT_MDIO);
        uint16_t *e = &s->ext[(at >> 16) & 7][at & 0xFFFF];
        if (!s->is_816x) {
            GERR("extended PHY access on a chip without\n");
        }
        if (read) {
            data = *e;
        } else {
            *e = data;
        }
    } else if (reg == 0x1D && !read) {
        s->dbg_addr = data & 0xFF;
    } else if (reg == 0x1E) {
        if (read) {
            data = s->dbg[s->dbg_addr];
        } else {
            s->dbg[s->dbg_addr] = data;
        }
    } else if (read) {
        data = phy_read(&s->phy, reg);
    } else {
        phy_write(&s->phy, reg, data);
    }
    v = (v & 0xFFFF0000) | data;
    /* The older chips also clear the start bit. */
    w32(s, MDIO, v & (s->is_816x ? ~0x08000000u : ~0x08800000u));
}

static void transmit(AlxState *s)
{
    PCIDevice *dev = PCI_DEVICE(s);
    uint32_t mac = r32(s, MAC_CFG);
    uint32_t prod = lduw_le_p(&s->regs[TD_PROD]);
    bool sent = false;

    if (!(mac & MAC_TX) || !(r32(s, TXQ) & TXQ_ENB) || !phy_speed(&s->phy)) {
        return;
    }
    if (!s->loaded || prod >= s->tx_count) {
        GERR("transmit without a ring (producer %u of %u)\n", prod, s->tx_count);
        return;
    }
    if (!speed_ok(s)) {
        return;
    }
    while (s->tx_cons != prod) {
        uint8_t d[16], frame[9600];
        uint32_t len, flags;

        pci_dma_read(dev, s->tx_ring + s->tx_cons * 16, d, 16);
        len = ldl_le_p(d) & 0x3FFF;
        flags = ldl_le_p(d + 4);
        if (!(flags & 0x80000000u) || (flags & 0x7FFFFFFF) || len < 14 || len > r32(s, FRAME_SIZE)) {
            GERR("transmit descriptor %u: length %u, flags %#x\n", s->tx_cons, len, flags);
        } else {
            pci_dma_read(dev, ldq_le_p(d + 8), frame, len);
            if (len < 60 && (mac & MAC_PAD)) {
                memset(frame + len, 0, 60 - len);
                len = 60;
            }
            if (len < 60 || !(mac & MAC_CRC)) {
                GERR("a frame of %u bytes without padding or CRC\n", len);
            }
            qemu_send_packet(qemu_get_queue(s->nic), frame, len);
        }
        s->tx_cons = (s->tx_cons + 1) % s->tx_count;
        sent = true;
    }
    stw_le_p(&s->regs[TD_CONS], s->tx_cons);
    if (sent) {
        raise_irq(s, INT_TX);
    }
}

static bool alx_can_receive(NetClientState *nc)
{
    AlxState *s = qemu_get_nic_opaque(nc);

    return (r32(s, MAC_CFG) & MAC_RX) && (r32(s, RXQ) & RXQ_ENB0) && phy_speed(&s->phy);
}

static bool accepts(AlxState *s, const uint8_t *buf)
{
    static const uint8_t all[6] = { 255, 255, 255, 255, 255, 255 };
    uint32_t mac = r32(s, MAC_CFG);
    uint8_t own[6];

    stw_be_p(own, r32(s, PAR1));
    stl_be_p(own + 2, r32(s, PAR0));
    if (mac & MAC_PROMISC) {
        return true;
    }
    if (!memcmp(buf, all, 6)) {
        return mac & MAC_BCAST;
    }
    if (buf[0] & 1) {
        uint32_t h = net_crc32(buf, 6);
        return (mac & MAC_ALLMULTI) || (r32(s, MAR0 + (h >> 31) * 4) >> ((h >> 26) & 31) & 1);
    }
    return !memcmp(buf, own, 6);
}

static ssize_t alx_receive(NetClientState *nc, const uint8_t *buf, size_t size)
{
    AlxState *s = qemu_get_nic_opaque(nc);
    PCIDevice *dev = PCI_DEVICE(s);
    uint8_t frame[2048] = { 0 }, d[16];
    uint32_t prod = s->is_816x ? lduw_le_p(&s->regs[RD0_PROD]) : r32(s, RD0_PROD);
    uint32_t len = MAX(size, 60);

    if (!alx_can_receive(nc) || size > 1514 || !accepts(s, buf) || !speed_ok(s)) {
        return size;
    }
    if (!s->loaded || prod >= s->rx_count) {
        GERR("receive without a ring (producer %u of %u)\n", prod, s->rx_count);
        return size;
    }
    if (s->rx_cons == prod) {
        raise_irq(s, INT_UNDERRUN);
        return size;
    }
    memcpy(frame, buf, size);
    stl_le_p(frame + len, crc32(0, frame, len));
    len += 4;
    if (len > s->rx_buf) {
        GERR("receive buffers of %u bytes are too small\n", s->rx_buf);
        return size;
    }
    pci_dma_read(dev, s->rx_ring + s->rx_cons * 8, d, 8);
    if (!ldq_le_p(d)) {
        GERR("receive buffer %u at address 0\n", s->rx_cons);
        return size;
    }
    pci_dma_write(dev, ldq_le_p(d), frame, len);
    pci_dma_read(dev, s->results + s->result * 16, d, 16);
    if (ldl_le_p(d + 12) & 0x80000000u) {
        GERR("receive result %u was not given back\n", s->result);
    }
    stl_le_p(d, 1 << 16 | s->rx_cons << 20);
    stl_le_p(d + 4, 0);
    stl_le_p(d + 8, 0);
    stl_le_p(d + 12, 0x80000000u | len);
    pci_dma_write(dev, s->results + s->result * 16, d, 16);
    s->rx_cons = (s->rx_cons + 1) % s->rx_count;
    s->result = (s->result + 1) % s->result_count;
    raise_irq(s, INT_RX);
    return size;
}

static void alx_link_changed(NetClientState *nc)
{
    AlxState *s = qemu_get_nic_opaque(nc);

    phy_cable(&s->phy, nc);
}

static void load_mac(AlxState *s)
{
    w32(s, PAR0, ldl_be_p(&s->conf.macaddr.a[2]));
    w32(s, PAR1, lduw_be_p(&s->conf.macaddr.a[0]));
}

static void soft_reset(AlxState *s)
{
    uint32_t keep = r32(s, MASTER) & ~MASTER_RESET;

    if (r32(s, MAC_CFG) & (MAC_TX | MAC_RX)) {
        GERR("reset while frames may be moving\n");
    }
    memset(&s->regs[DMA_BLOCK], 0, 0x1700 - DMA_BLOCK);
    w32(s, MASTER, keep);
    w32(s, MAC_CFG, 0);
    s->loaded = false;
    s->tx_cons = s->rx_cons = s->result = 0;
    update_irq(s);
}

static void take_rings(AlxState *s)
{
    s->tx_ring = (uint64_t)r32(s, TX_HI) << 32 | r32(s, TDL);
    s->rx_ring = (uint64_t)r32(s, RX_HI) << 32 | r32(s, RD0);
    s->results = (uint64_t)r32(s, RX_HI) << 32 | r32(s, RRD0);
    s->tx_count = r32(s, TD_CNT);
    s->rx_count = r32(s, RD_CNT);
    s->result_count = r32(s, RRD_CNT);
    s->rx_buf = r32(s, RX_BUF);
    s->loaded = s->tx_count && s->rx_count && s->result_count;
    if (!s->loaded || ((s->tx_ring | s->rx_ring | s->results) & 7) || s->tx_count > 1024 ||
        s->rx_count > 1024 || s->result_count != s->rx_count) {
        GERR("bad rings: %u, %u and %u entries\n", s->tx_count, s->rx_count, s->result_count);
        s->loaded = false;
    }
}

static bool touches(hwaddr addr, unsigned size, int off)
{
    return addr <= off && off < addr + size;
}

static uint64_t alx_read(void *opaque, hwaddr addr, unsigned size)
{
    AlxState *s = opaque;
    uint32_t idle = 0;

    if (addr < 0x100) {
        return pci_default_read_config(PCI_DEVICE(s), addr, size);
    }
    idle |= r32(s, MAC_CFG) & MAC_RX ? 1 : 0;
    idle |= r32(s, MAC_CFG) & MAC_TX ? 2 : 0;
    idle |= r32(s, RXQ) & RXQ_ENB0 ? 4 : 0;
    idle |= r32(s, TXQ) & TXQ_ENB ? 8 : 0;
    w32(s, IDLE, idle);
    if (addr + size > sizeof(s->regs)) {
        return 0;
    }
    return ldn_le_p(&s->regs[addr], size);
}

static void alx_write(void *opaque, hwaddr addr, uint64_t val, unsigned size)
{
    AlxState *s = opaque;

    if (addr < 0x100) {
        pci_default_write_config(PCI_DEVICE(s), addr, val, size);
        return;
    }
    if (addr + size > sizeof(s->regs)) {
        return;
    }
    if (addr == INTR) {
        /* Write 1 to clear, but for the bit that holds interrupts back. */
        w32(s, INTR, (r32(s, INTR) & ~val & ~INT_DIS) | (val & INT_DIS));
        update_irq(s);
        return;
    }
    if (s->loaded && (r32(s, MAC_CFG) & (MAC_TX | MAC_RX)) && addr >= RX_HI && addr <= TD_CNT) {
        GERR("ring registers changed while frames may be moving\n");
    }
    stn_le_p(&s->regs[addr], size, val);

    if (touches(addr, size, MASTER) && (val & MASTER_RESET)) {
        soft_reset(s);
    } else if (touches(addr, size, GPHY_CFG) && !(val & 1)) {
        phy_reset(&s->phy);
        memset(s->dbg, 0, sizeof(s->dbg));
    } else if (addr == MDIO) {
        mdio(s, val);
    } else if (addr == DMA_BLOCK && (val & 1)) {
        take_rings(s);
        w32(s, DMA_BLOCK, 0);
    } else if (addr == TWSI_CFG && (val & 0x800)) {
        load_mac(s);
        w32(s, TWSI_CFG, val & ~0x800);
    } else if (touches(addr, size, TD_PROD)) {
        transmit(s);
    } else if (addr == INTR_MASK) {
        update_irq(s);
    } else if (addr == MAC_CFG || addr == RXQ || addr == TXQ || addr == RD0_PROD) {
        transmit(s);
        qemu_flush_queued_packets(qemu_get_queue(s->nic));
    }
}

static const MemoryRegionOps alx_ops = {
    .read = alx_read,
    .write = alx_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .impl = { .min_access_size = 1, .max_access_size = 4 },
    .valid = { .min_access_size = 1, .max_access_size = 4 },
};

static NetClientInfo net_alx_info = {
    .type = NET_CLIENT_DRIVER_NIC,
    .size = sizeof(NICState),
    .can_receive = alx_can_receive,
    .receive = alx_receive,
    .link_status_changed = alx_link_changed,
};

static void alx_reset(DeviceState *dev)
{
    AlxState *s = ALX(dev);

    memset(s->regs, 0, sizeof(s->regs));
    w32(s, MASTER, MASTER_OTP);
    w32(s, TWSI_DEBUG, 0x20000000);
    /* What the firmware may leave: the PHY down, wake on LAN armed. */
    w32(s, GPHY_CFG, 0x4080);
    w32(s, WOL, 0x3);
    w32(s, 0x1524, 0x0C00);     /* receive FIFO */
    s->loaded = false;
    s->tx_cons = s->rx_cons = s->result = 0;
    phy_reset(&s->phy);
    phy_cable(&s->phy, qemu_get_queue(s->nic));
    update_irq(s);
}

static void alx_realize(PCIDevice *dev, Error **errp)
{
    AlxState *s = ALX(dev);
    uint16_t id = pci_get_word(dev->config + PCI_DEVICE_ID);

    s->is_816x = id == 0x1091 || id == 0xE091;
    s->phy.gigabit = id != 0x2060;
    s->phy.id1 = 0x004D;
    s->phy.id2 = 0xD04E;
    dev->config[PCI_INTERRUPT_PIN] = 1;
    memory_region_init_io(&s->mmio, OBJECT(s), &alx_ops, s, "alx-mmio", 0x40000);
    pci_register_bar(dev, 0, PCI_BASE_ADDRESS_SPACE_MEMORY | PCI_BASE_ADDRESS_MEM_TYPE_64, &s->mmio);
    if (msi_init(dev, 0x48, 1, true, false, errp) < 0 || pcie_endpoint_cap_init(dev, 0x58) < 0) {
        return;
    }
    /* L0s and L1 supported and, as firmware often leaves them, on. */
    pci_long_test_and_set_mask(dev->config + 0x58 + PCI_EXP_LNKCAP, 0xC00);
    pci_word_test_and_set_mask(dev->config + 0x58 + PCI_EXP_LNKCTL, 3);

    qemu_macaddr_default_if_unset(&s->conf.macaddr);
    s->nic = qemu_new_nic(&net_alx_info, &s->conf, object_get_typename(OBJECT(dev)),
                          DEVICE(dev)->id, &DEVICE(dev)->mem_reentrancy_guard, s);
    qemu_format_nic_info_str(qemu_get_queue(s->nic), s->conf.macaddr.a);
}

static void alx_exit(PCIDevice *dev)
{
    pcie_cap_exit(dev);
    msi_uninit(dev);
    qemu_del_nic(ALX(dev)->nic);
}

static Property alx_properties[] = {
    DEFINE_NIC_PROPERTIES(AlxState, conf),
    DEFINE_PROP_END_OF_LIST(),
};

/* class_data: device id << 8 | revision */
static void alx_class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    PCIDeviceClass *k = PCI_DEVICE_CLASS(klass);
    uintptr_t id = (uintptr_t)data;

    k->realize = alx_realize;
    k->exit = alx_exit;
    k->vendor_id = 0x1969;
    k->device_id = id >> 8;
    k->revision = id & 0xFF;
    k->class_id = PCI_CLASS_NETWORK_ETHERNET;
    dc->reset = alx_reset;
    dc->desc = "Atheros Ethernet";
    device_class_set_props(dc, alx_properties);
    set_bit(DEVICE_CATEGORY_NETWORK, dc->categories);
}

#define CHIP(n, id) { .name = n, .parent = TYPE_ALX, .class_init = alx_class_init, .class_data = (void *)(id) }

static const TypeInfo alx_types[] = {
    {
        .name = TYPE_ALX,
        .parent = TYPE_PCI_DEVICE,
        .instance_size = sizeof(AlxState),
        .abstract = true,
        .interfaces = (InterfaceInfo[]) { { INTERFACE_PCIE_DEVICE }, { } },
    },
    CHIP("ar8131", 0x1063C0),
    CHIP("ar8152", 0x2060C0),
    CHIP("ar8161", 0x109110),
    CHIP("e2200", 0xE09101),
};

DEFINE_TYPES(alx_types)
