/*
 * What the Ethernet models of justOS share: a PHY with the standard
 * registers, connected to a partner that offers everything up to the
 * chip's speed, and the bookkeeping of interrupts.
 *
 * This work is licensed under the terms of the GNU GPL, version 2 or later.
 */
#ifndef JUSTOS_PHY_H
#define JUSTOS_PHY_H

#include "hw/pci/pci_device.h"
#include "hw/pci/msi.h"
#include "net/net.h"

typedef struct {
    uint16_t regs[32];
    bool gigabit, cable, latched_down;
    int id1, id2;
} Phy;

static inline void phy_reset(Phy *p)
{
    memset(p->regs, 0, sizeof(p->regs));
    p->regs[0] = 0x0800;            /* powered down until told otherwise */
    p->regs[2] = p->id1;
    p->regs[3] = p->id2;
    p->latched_down = true;
}

/* 1000, 100, 10 or 0. */
static inline int phy_speed(Phy *p)
{
    bool on = p->cable && !(p->regs[0] & 0x0C00) && (p->regs[0] & 0x1000);

    if (!on) {
        return 0;
    }
    if (p->gigabit && (p->regs[9] & 0x0200)) {
        return 1000;
    }
    return p->regs[4] & 0x0100 ? 100 : p->regs[4] & 0x0040 ? 10 : 0;
}

static inline uint16_t phy_read(Phy *p, int reg)
{
    int speed = phy_speed(p);

    switch (reg) {
    case 1: {
        /* The link bit holds a loss until it has been read. */
        uint16_t v = 0x7949 | (speed ? 0x20 : 0) | (speed && !p->latched_down ? 4 : 0);
        p->latched_down = !speed;
        return v;
    }
    case 5:
        return speed ? 0xC5E1 : 0;
    case 10:
        return speed && p->gigabit ? 0x3C00 : 0;
    default:
        return p->regs[reg & 31];
    }
}

static inline void phy_write(Phy *p, int reg, uint16_t v)
{
    if (reg == 0 && (v & 0x8000)) {
        phy_reset(p);
        p->regs[0] = 0x1000;
    } else if (reg == 0) {
        p->regs[0] = v & ~0x0200;   /* a restart is over at once */
    } else if (reg != 1 && reg != 2 && reg != 3 && reg != 5 && reg != 10) {
        p->regs[reg & 31] = v;
    }
}

static inline void phy_cable(Phy *p, NetClientState *nc)
{
    p->cable = !nc->link_down;
    p->latched_down |= !p->cable;
}

/* A line, or a message on each rising edge. */
static inline void nic_irq(PCIDevice *dev, bool *was, bool now)
{
    if (msi_enabled(dev)) {
        if (now && !*was) {
            msi_notify(dev, 0);
        }
    } else {
        pci_set_irq(dev, now);
    }
    *was = now;
}

#endif
