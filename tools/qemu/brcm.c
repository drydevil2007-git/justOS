/*
 * Broadcom BCM43602 FullMAC Wi-Fi: a model of the card, of what its
 * firmware says on the rings, and of two access points, strict enough to
 * test drivers against.
 *
 *   bcm43602      protocol 5: ring pointers in the card's memory
 *   bcm43602-v7   protocol 7: pointers in the computer's memory, longer
 *                 completions, new scan command
 *
 * The networks: "OpenNet" (channel 6, open), "SecureNet" (channel 36, WPA2,
 * password "password123") and the hidden "Ghost" (channel 11, WPA2, same
 * password). The access point does its half of the key exchange, checks
 * that the keys the card is given are the ones agreed, and only then passes
 * frames to the -netdev.
 *
 * It insists on: cores out of reset before their registers are touched, the
 * processor halted while its memory is written, a correct end of the
 * settings, rings and buffers without nonsense, commands in a sensible
 * order, the message that answers the last step of the key exchange in
 * clear. What the real firmware does with the file it is given is not
 * modelled: any file will do.
 *
 * With kick=N the access point throws the station out once, N ms after it
 * got in.
 *
 * Written by the same hand as the driver, from Linux's brcmfmac (ISC
 * licence): what was misread there is wrong in both.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */

#include "qemu/osdep.h"
#include "qemu/units.h"
#include "hw/pci/pci_device.h"
#include "hw/pci/pcie.h"
#include "hw/pci/msi.h"
#include "hw/qdev-properties.h"
#include "net/net.h"
#include "net/eth.h"
#include "qemu/bswap.h"
#include "qemu/guest-random.h"
#include "qemu/log.h"
#include "qemu/module.h"
#include "qemu/timer.h"
#include "qapi/error.h"
#include "qom/object.h"
#include "crypto/aes.h"

#define TYPE_BRCM "bcm43602-base"
OBJECT_DECLARE_SIMPLE_TYPE(BrcmState, BRCM)

#define GERR(...) qemu_log_mask(LOG_GUEST_ERROR, "brcm: " __VA_ARGS__)

#define TCM_SIZE  (4 * MiB)
#define RAM_BASE  0x180000
#define RAM_SIZE  0x100000
#define RAM_END   (RAM_BASE + RAM_SIZE)
/* What the firmware shares, in the unused end of its memory. */
#define SHARED    (RAM_END - 0x8000)
#define RINGINFO  (SHARED + 0x100)
#define RINGMEM   (SHARED + 0x200)
#define PTRS      (SHARED + 0x600)
#define MB_TO     (SHARED + 0xA00)
#define MB_FROM   (SHARED + 0xA04)

#define SUBMIT    8                 /* 2 common rings, 6 of frames */
#define COMPLETE  3
#define NBUF      512
#define BASE      0x18000000u
#define WRAP      0x18100000u
#define EROM      0x18109000u

enum { CC, ARM, D11, PCIE, MEM, NCORES };
static const struct { uint16_t id; uint8_t rev; } cores[NCORES] = {
    { 0x800, 50 }, { 0x83E, 7 }, { 0x812, 58 }, { 0x83C, 13 }, { 0x80E, 24 },
};

typedef struct Net {
    const char *ssid, *pass;
    uint8_t bssid[6];
    uint8_t channel;
    bool hidden;
    int rssi;
} Net;

static const Net nets[] = {
    { "OpenNet", NULL, { 2, 0xBC, 0, 0, 0, 1 }, 6, false, -48 },
    { "SecureNet", "password123", { 2, 0xBC, 0, 0, 0, 2 }, 36, false, -57 },
    { "Ghost", "password123", { 2, 0xBC, 0, 0, 0, 3 }, 11, true, -66 },
};

/* CCMP for all, a password, no protected management. */
static const uint8_t rsn_ie[22] = {
    48, 20, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 4, 1, 0, 0, 0x0F, 0xAC, 2, 0, 0,
};

typedef struct Ring {
    uint64_t addr;
    uint16_t depth, item, w, r;
    bool open;
} Ring;

typedef struct Buf {
    uint32_t id;
    uint64_t addr;
    uint16_t len;
} Buf;

typedef struct Pool {
    Buf b[NBUF];
    unsigned head, n;
} Pool;

enum { AP_NONE, AP_JOINING, AP_M2, AP_M4, AP_KEYS, AP_OPEN };

struct BrcmState {
    PCIDevice parent_obj;
    MemoryRegion regs, tcm;
    uint8_t *mem;
    NICState *nic;
    NICConf conf;
    QEMUTimer *timer;
    bool v7;
    uint32_t kick;

    uint32_t ioctl[NCORES], reset[NCORES];
    uint32_t bank, int_status, int_mask, cfg_addr;
    bool level;

    /* The firmware */
    int64_t boot_at, sleep_at, sleep_limit;
    bool running, ready, up, infra, waiting_sleep;
    Ring sub[SUBMIT], com[COMPLETE];
    Pool rx, replies, events;
    uint8_t mask[18];
    uint8_t wpaie[64];
    unsigned wpaie_len;
    uint32_t wpa_auth, wsec, auth;

    int64_t scan_at;
    uint8_t scan_ch;
    uint16_t scan_sync;
    uint8_t scan_name[33];

    /* The access point joined */
    int ap;
    const Net *net;
    int64_t ap_at, kick_at;
    bool kicked;
    uint8_t anonce[32], ptk[48], gtk[16];
    uint64_t replay;
    bool have_pair, have_group;
};

static int64_t now_ms(void)
{
    return qemu_clock_get_ms(QEMU_CLOCK_VIRTUAL);
}

static void brcm_irq(BrcmState *s)
{
    bool level = s->int_status & s->int_mask;

    if (msi_enabled(&s->parent_obj)) {
        if (level && !s->level) {
            msi_notify(&s->parent_obj, 0);
        }
    } else {
        pci_set_irq(&s->parent_obj, level);
    }
    s->level = level;
}

static void brcm_raise(BrcmState *s, uint32_t bits)
{
    /* A new cause is a new message even while an old one waits. */
    if (msi_enabled(&s->parent_obj)) {
        s->level = false;
    }
    s->int_status |= bits;
    brcm_irq(s);
}

/* ------------------------------------------------------------------------ */
/* Rings */

static void idx_place(BrcmState *s, int which, unsigned n, uint32_t *card, uint64_t *host)
{
    *card = ldl_le_p(s->mem + RINGINFO + 4 + 4 * which) + 4 * n;
    *host = ldq_le_p(s->mem + RINGINFO + 20 + 8 * which) + 2 * n;
}

static uint16_t idx_get(BrcmState *s, int which, unsigned n)
{
    uint32_t card;
    uint64_t host;
    uint16_t v = 0;

    idx_place(s, which, n, &card, &host);
    if (!s->v7) {
        return lduw_le_p(s->mem + card);
    }
    pci_dma_read(&s->parent_obj, host, &v, 2);
    return le16_to_cpu(v);
}

static void idx_put(BrcmState *s, int which, unsigned n, uint16_t v)
{
    uint32_t card;
    uint64_t host;

    idx_place(s, which, n, &card, &host);
    if (!s->v7) {
        stw_le_p(s->mem + card, v);
        return;
    }
    v = cpu_to_le16(v);
    pci_dma_write(&s->parent_obj, host, &v, 2);
}

static bool complete(BrcmState *s, int ring, const uint8_t *m, unsigned len)
{
    Ring *r = &s->com[ring];
    uint8_t item[40] = { 0 };

    r->r = idx_get(s, 3, ring);
    if (r->r >= r->depth) {
        GERR("read pointer %u beyond ring of %u\n", r->r, r->depth);
        return false;
    }
    if ((r->w + 1) % r->depth == r->r) {
        GERR("completion ring %d is full\n", ring);
        return false;
    }
    memcpy(item, m, len);
    pci_dma_write(&s->parent_obj, r->addr + r->w * r->item, item, r->item);
    r->w = (r->w + 1) % r->depth;
    idx_put(s, 2, ring, r->w);
    brcm_raise(s, 0x10000);
    return true;
}

static bool pool_put(Pool *p, uint32_t id, uint64_t addr, uint16_t len)
{
    for (unsigned i = 0; i < p->n; i++) {
        if (p->b[(p->head + i) % NBUF].id == id || p->b[(p->head + i) % NBUF].addr == addr) {
            GERR("buffer %#x given twice\n", id);
            return false;
        }
    }
    if (p->n == NBUF) {
        GERR("more buffers than asked for\n");
        return false;
    }
    p->b[(p->head + p->n++) % NBUF] = (Buf) { id, addr, len };
    return true;
}

static bool pool_get(Pool *p, Buf *b)
{
    if (!p->n) {
        return false;
    }
    *b = p->b[p->head];
    p->head = (p->head + 1) % NBUF;
    p->n--;
    return true;
}

/* A received Ethernet frame. */
static bool brcm_give(BrcmState *s, const uint8_t *f, unsigned len)
{
    uint8_t m[40] = { 0x12 };
    unsigned off = s->v7 ? 32 : 0;
    Buf b;

    if (!pool_get(&s->rx, &b)) {
        return false;
    }
    if (off + len > b.len) {
        GERR("frame of %u bytes in a buffer of %u\n", len, b.len);
        return false;
    }
    pci_dma_write(&s->parent_obj, b.addr + off, f, len);
    stl_le_p(m + 4, b.id);
    stw_le_p(m + 14, len);
    stw_le_p(m + 16, off);
    stw_le_p(m + 18, 1);
    return complete(s, 2, m, 32);
}

static void brcm_event(BrcmState *s, unsigned kind, unsigned flags, unsigned status, unsigned reason,
                       const uint8_t *addr, const uint8_t *data, unsigned len)
{
    uint8_t f[2048] = { 0 }, m[24] = { 0xE };
    uint8_t *e = f + 24;
    Buf b;

    if (!(s->mask[kind / 8] & 1 << kind % 8)) {
        return;
    }
    if (!pool_get(&s->events, &b)) {
        GERR("no buffer for an event\n");
        return;
    }
    memcpy(f, s->conf.macaddr.a, 6);
    memcpy(f + 6, s->conf.macaddr.a, 6);
    f[6] |= 2;
    stw_be_p(f + 12, 0x886C);
    stw_be_p(f + 14, 0x8001);
    stw_be_p(f + 16, 58 + len);
    f[19] = 0x00;
    f[20] = 0x10;
    f[21] = 0x18;
    stw_be_p(f + 22, 1);
    stw_be_p(e, 2);
    stw_be_p(e + 2, flags);
    stl_be_p(e + 4, kind);
    stl_be_p(e + 8, status);
    stl_be_p(e + 12, reason);
    stl_be_p(e + 20, len);
    memcpy(e + 24, addr, 6);
    memcpy(e + 30, "wl0", 3);
    memcpy(e + 48, data, len);
    pci_dma_write(&s->parent_obj, b.addr, f, 72 + len);
    stl_le_p(m + 4, b.id);
    stw_le_p(m + 12, 72 + len);
    complete(s, 0, m, 24);
}

/* ------------------------------------------------------------------------ */
/* The access point's half of the key exchange */

static void hmac(const uint8_t *key, unsigned klen, const uint8_t *d, unsigned len, uint8_t out[20])
{
    GHmac *h = g_hmac_new(G_CHECKSUM_SHA1, key, klen);
    gsize n = 20;

    g_hmac_update(h, d, len);
    g_hmac_get_digest(h, out, &n);
    g_hmac_unref(h);
}

static void make_pmk(const Net *n, uint8_t pmk[32])
{
    uint8_t salt[40], u[20], t[40];
    unsigned sl = strlen(n->ssid), pl = strlen(n->pass);

    memcpy(salt, n->ssid, sl);
    for (int b = 0; b < 2; b++) {
        stl_be_p(salt + sl, b + 1);
        hmac((const uint8_t *)n->pass, pl, salt, sl + 4, u);
        memcpy(t + 20 * b, u, 20);
        for (int i = 1; i < 4096; i++) {
            hmac((const uint8_t *)n->pass, pl, u, 20, u);
            for (int k = 0; k < 20; k++) {
                t[20 * b + k] ^= u[k];
            }
        }
    }
    memcpy(pmk, t, 32);
}

static void make_ptk(BrcmState *s, const uint8_t *snonce)
{
    static const char label[] = "Pairwise key expansion"; /* and its zero */
    uint8_t pmk[32], d[sizeof(label) + 76 + 1], out[60], *p = d + sizeof(label);
    const uint8_t *aa = s->net->bssid, *sa = s->conf.macaddr.a;
    bool a = memcmp(aa, sa, 6) < 0, n = memcmp(s->anonce, snonce, 32) < 0;

    make_pmk(s->net, pmk);
    memcpy(d, label, sizeof(label));
    memcpy(p, a ? aa : sa, 6);
    memcpy(p + 6, a ? sa : aa, 6);
    memcpy(p + 12, n ? s->anonce : snonce, 32);
    memcpy(p + 44, n ? snonce : s->anonce, 32);
    for (int i = 0; i < 3; i++) {
        p[76] = i;
        hmac(pmk, 32, d, sizeof(d), out + 20 * i);
    }
    memcpy(s->ptk, out, 48);
}

static void key_wrap(const uint8_t *kek, const uint8_t *in, unsigned n, uint8_t *out)
{
    AES_KEY k;
    uint8_t b[16];

    AES_set_encrypt_key(kek, 128, &k);
    memset(b, 0xA6, 8);
    memcpy(out + 8, in, 8 * n);
    for (unsigned j = 0; j < 6; j++) {
        for (unsigned i = 1; i <= n; i++) {
            memcpy(b + 8, out + 8 * i, 8);
            AES_encrypt(b, b, &k);
            b[7] ^= n * j + i;
            memcpy(out + 8 * i, b + 8, 8);
        }
    }
    memcpy(out, b, 8);
}

static void eapol(BrcmState *s, unsigned info, const uint8_t *data, unsigned len)
{
    uint8_t f[512] = { 0 }, mic[20], *e = f + 14;

    memcpy(f, s->conf.macaddr.a, 6);
    memcpy(f + 6, s->net->bssid, 6);
    stw_be_p(f + 12, 0x888E);
    e[0] = 2;
    e[1] = 3;
    stw_be_p(e + 2, 95 + len);
    e[4] = 2;
    stw_be_p(e + 5, info);
    stw_be_p(e + 7, 16);
    stq_be_p(e + 9, ++s->replay);
    memcpy(e + 17, s->anonce, 32);
    stw_be_p(e + 97, len);
    memcpy(e + 99, data, len);
    if (info & 0x100) {
        hmac(s->ptk, 16, e, 99 + len, mic);
        memcpy(e + 81, mic, 16);
    }
    if (!brcm_give(s, f, 14 + 99 + len)) {
        GERR("no buffer for the key exchange\n");
    }
}

static void ap_gone(BrcmState *s)
{
    s->ap = AP_NONE;
    s->net = NULL;
    s->have_pair = s->have_group = false;
}

/* A frame of the station's half. */
static void ap_eapol(BrcmState *s, const uint8_t *f, unsigned len)
{
    uint8_t e[512], got[16], mic[20], kde[56], out[64];
    unsigned info, klen;

    if (len < 14 + 99 || len > sizeof(e) || lduw_be_p(f + 16) + 4 > len - 14) {
        GERR("a key frame of %u bytes\n", len);
        return;
    }
    len = lduw_be_p(f + 16) + 4;
    memcpy(e, f + 14, len);
    info = lduw_be_p(e + 5);
    klen = lduw_be_p(e + 97);
    if (ldq_be_p(e + 9) != s->replay) {
        GERR("key frame with replay counter %" PRIu64 " and not %" PRIu64 "\n", ldq_be_p(e + 9), s->replay);
        return;
    }
    memcpy(got, e + 81, 16);
    memset(e + 81, 0, 16);
    if (s->ap == AP_M2) {
        make_ptk(s, e + 17);
    }
    hmac(s->ptk, 16, e, len, mic);
    if (memcmp(mic, got, 16)) {
        GERR("wrong password, or wrong keys, in the key exchange\n");
        return;
    }
    if (s->ap == AP_M2) {
        if (klen != s->wpaie_len || 99 + klen > len || memcmp(e + 99, s->wpaie, klen)) {
            GERR("the station changed its security between joining and the key exchange\n");
            return;
        }
        qemu_guest_getrandom_nofail(s->gtk, 16);
        memset(kde, 0, sizeof(kde));
        memcpy(kde, rsn_ie, 22);
        memcpy(kde + 22, (uint8_t[]) { 0xDD, 22, 0, 0x0F, 0xAC, 1, 1, 0 }, 8);
        memcpy(kde + 30, s->gtk, 16);
        kde[46] = 0xDD; /* and zeros up to 48 */
        key_wrap(s->ptk + 16, kde, 6, out);
        s->ap = AP_M4;
        eapol(s, 0x13CA, out, 56);
    } else if (s->ap == AP_M4 && (info & 0x308) == 0x308) {
        s->ap = AP_KEYS;
    } else {
        GERR("a key frame (%#x) nobody asked for\n", info);
    }
}

/* ------------------------------------------------------------------------ */
/* Commands */

#define UNSUPPORTED (-23)
#define BADARG      (-2)
#define NOTUP       (-4)

static int cmd_join(BrcmState *s, const uint8_t *d, unsigned len)
{
    const Net *n = NULL;

    if (len < 72 || ldl_le_p(d) > 32 || ldl_le_p(d + 64) != 1) {
        GERR("join: %u bytes, %u channels\n", len, len < 72 ? 0 : ldl_le_p(d + 64));
        return BADARG;
    }
    if (!s->up || !s->infra) {
        GERR("join before the radio is up\n");
        return NOTUP;
    }
    if (s->ap != AP_NONE) {
        GERR("join while on another network\n");
    }
    for (int i = 0; i < ARRAY_SIZE(nets); i++) {
        if (!memcmp(d + 56, nets[i].bssid, 6)) {
            n = &nets[i];
        }
    }
    s->scan_at = 0;
    if (!n || ldl_le_p(d) != strlen(n->ssid) || memcmp(d + 4, n->ssid, strlen(n->ssid))
        || lduw_le_p(d + 68) != (n->channel | (n->channel > 14 ? 0xD000 : 0x1000))) {
        GERR("join to a network that is not there (chanspec %#x)\n", lduw_le_p(d + 68));
        brcm_event(s, 0, 0, 3, 0, d + 56, NULL, 0);
        return 0;
    }
    if (n->pass ? s->wpa_auth != 0x80 || s->wsec != 4 || s->wpaie_len < 22 : s->wpa_auth || s->wsec || s->wpaie_len) {
        GERR("join with the wrong security: wpa_auth %#x wsec %#x\n", s->wpa_auth, s->wsec);
        brcm_event(s, 0, 0, 1, 0, d + 56, NULL, 0);
        return 0;
    }
    s->net = n;
    s->ap = AP_JOINING;
    s->ap_at = now_ms() + 30;
    return 0;
}

static int cmd_scan(BrcmState *s, const uint8_t *d, unsigned len)
{
    unsigned chans = s->v7 ? 76 : 68, n, names, at;

    if (!s->up) {
        GERR("scan before the radio is up\n");
        return NOTUP;
    }
    if (len < chans + 8 || ldl_le_p(d) != (s->v7 ? 2 : 1) || lduw_le_p(d + 4) != 1) {
        GERR("scan: %u bytes, version %u\n", len, ldl_le_p(d));
        return BADARG;
    }
    if (s->v7 && (lduw_le_p(d + 8) != 2 || lduw_le_p(d + 10) != len - 8)) {
        GERR("scan: parameters of version %u, %u bytes\n", lduw_le_p(d + 8), lduw_le_p(d + 10));
        return BADARG;
    }
    if (s->scan_at) {
        GERR("scan while scanning\n");
        return -16;
    }
    n = lduw_le_p(d + chans);
    names = lduw_le_p(d + chans + 2);
    at = chans + 4 + QEMU_ALIGN_UP(2 * n, 4);
    if (n != 1 || !names || names > 2 || at + 36 * names > len) {
        GERR("scan: %u channels, %u names in %u bytes\n", n, names, len);
        return BADARG;
    }
    if ((lduw_le_p(d + chans + 4) & 0xFF00) != (d[chans + 4] > 14 ? 0xD000 : 0x1000)) {
        GERR("scan: chanspec %#x\n", lduw_le_p(d + chans + 4));
    }
    memset(s->scan_name, 0, sizeof(s->scan_name));
    if (names == 2) {
        memcpy(s->scan_name, d + at + 40, MIN(ldl_le_p(d + at + 36), 32));
    }
    s->scan_ch = d[chans + 4];
    s->scan_sync = lduw_le_p(d + 6);
    s->scan_at = now_ms() + 40;
    return 0;
}

static int cmd_key(BrcmState *s, const uint8_t *d, unsigned len)
{
    bool group = len >= 164 && ldl_le_p(d + 116) == 2;

    if (len != 164) {
        GERR("key of %u bytes\n", len);
        return BADARG;
    }
    if (s->ap != AP_KEYS && s->ap != AP_OPEN) {
        GERR("a key before the last frame of the exchange\n");
        return BADARG;
    }
    if (ldl_le_p(d + 4) != 16 || ldl_le_p(d + 112) != 4 || ldl_le_p(d) != group
        || memcmp(d + 8, group ? s->gtk : s->ptk + 32, 16)
        || (!group && memcmp(d + 156, s->net->bssid, 6))) {
        GERR("not the %s key agreed (index %u, cipher %u)\n", group ? "group's" : "station's",
             ldl_le_p(d), ldl_le_p(d + 112));
        return BADARG;
    }
    if (group) {
        s->have_group = true;
    } else {
        s->have_pair = true;
    }
    if (s->have_pair && s->have_group && s->ap == AP_KEYS) {
        s->ap = AP_OPEN;
        s->kick_at = s->kick && !s->kicked ? now_ms() + s->kick : 0;
        qemu_flush_queued_packets(qemu_get_queue(s->nic));
    }
    return 0;
}

static int cmd_setvar(BrcmState *s, const char *name, const uint8_t *d, unsigned len)
{
    static const char *const fine[] = { "mpc", "join_pref", "roam_off", "bcn_timeout", "txbf" };

    if (!strcmp(name, "event_msgs")) {
        if (len != 18) {
            GERR("event mask of %u bytes\n", len);
            return BADARG;
        }
        memcpy(s->mask, d, 18);
        return 0;
    }
    if (!strcmp(name, "wpaie")) {
        if (len > sizeof(s->wpaie)) {
            return BADARG;
        }
        memcpy(s->wpaie, d, len);
        s->wpaie_len = len;
        return 0;
    }
    if (!strcmp(name, "escan")) {
        return cmd_scan(s, d, len);
    }
    if (!strcmp(name, "join")) {
        return cmd_join(s, d, len);
    }
    if (!strcmp(name, "wsec_key")) {
        return cmd_key(s, d, len);
    }
    if (len < 4) {
        GERR("variable %s with %u bytes\n", name, len);
        return BADARG;
    }
    if (!strcmp(name, "wpa_auth")) {
        s->wpa_auth = ldl_le_p(d);
        return 0;
    }
    if (!strcmp(name, "wsec")) {
        s->wsec = ldl_le_p(d);
        return 0;
    }
    if (!strcmp(name, "auth")) {
        s->auth = ldl_le_p(d);
        return 0;
    }
    for (int i = 0; i < ARRAY_SIZE(fine); i++) {
        if (!strcmp(name, fine[i])) {
            return 0;
        }
    }
    GERR("unknown variable %s\n", name);
    return UNSUPPORTED;
}

static int cmd_getvar(BrcmState *s, const char *name, uint8_t *out, unsigned len)
{
    if (!strcmp(name, "cur_etheraddr") && len >= 6) {
        memcpy(out, s->conf.macaddr.a, 6);
        return 0;
    }
    if (!strcmp(name, "ver") && len > 60) {
        strcpy((char *)out, s->v7 ? "wl0: model firmware, protocol 7\n" : "wl0: model firmware, protocol 5\n");
        return 0;
    }
    if (!strcmp(name, "event_msgs") && len >= 18) {
        memcpy(out, s->mask, 18);
        return 0;
    }
    if (!strcmp(name, "wsec") && len >= 4) {
        stl_le_p(out, s->wsec);
        return 0;
    }
    if (!strcmp(name, "scan_ver")) {
        stw_le_p(out, 2);
        return s->v7 ? 0 : UNSUPPORTED;
    }
    return UNSUPPORTED;
}

static int brcm_command(BrcmState *s, uint32_t cmd, uint8_t *d, unsigned len, uint8_t *out, unsigned olen)
{
    uint32_t v = ldl_le_p(d);
    unsigned n;

    switch (cmd) {
    case 1:
        stl_le_p(out, 2);
        return 0;
    case 2:
        s->up = true;
        return 0;
    case 20:
        s->infra = v == 1;
        return 0;
    case 52:
        if (len < 12 || !s->net || memcmp(d + 4, s->net->bssid, 6)) {
            GERR("leaving a network it is not on\n");
            return BADARG;
        }
        ap_gone(s);
        return 0;
    case 86: case 185: case 187: case 219: case 258:
        return 0;
    case 121:
        if (len < 6 || !s->net || memcmp(d, s->net->bssid, 6)) {
            GERR("opening the port of someone else\n");
            return BADARG;
        }
        return 0;
    case 262: case 263:
        n = strnlen((char *)d, len);
        if (n == len) {
            GERR("a variable without a name\n");
            return BADARG;
        }
        return cmd == 263 ? cmd_setvar(s, (char *)d, d + n + 1, len - n - 1)
                          : cmd_getvar(s, (char *)d, out, olen);
    }
    GERR("unknown command %u\n", cmd);
    return UNSUPPORTED;
}

static void do_ioctl(BrcmState *s, const uint8_t *m)
{
    uint8_t in[2048] = { 0 }, out[4096] = { 0 }, c[24] = { 0xA };
    unsigned len = lduw_le_p(m + 14), olen = lduw_le_p(m + 16);
    Buf b;
    int st;

    if (len > 1518 || olen > sizeof(out) || ldl_le_p(m + 4) != 0xFFFE) {
        GERR("command with %u bytes in, %u out, number %#x\n", len, olen, ldl_le_p(m + 4));
        return;
    }
    pci_dma_read(&s->parent_obj, ldq_le_p(m + 24), in, len);
    if (!pool_get(&s->replies, &b)) {
        GERR("no buffer for the reply to a command\n");
        return;
    }
    stl_le_p(c + 4, 0xFFFE);
    complete(s, 0, c, 24);
    st = brcm_command(s, ldl_le_p(m + 8), in, len, out, olen);
    pci_dma_write(&s->parent_obj, b.addr, out, MIN(olen, b.len));
    memset(c, 0, sizeof(c));
    c[0] = 0xC;
    stl_le_p(c + 4, b.id);
    stw_le_p(c + 8, st);
    stw_le_p(c + 12, olen);
    stw_le_p(c + 14, lduw_le_p(m + 12));
    stl_le_p(c + 16, ldl_le_p(m + 8));
    complete(s, 0, c, 24);
}

/* ------------------------------------------------------------------------ */
/* Work on the rings */

static void do_control(BrcmState *s, const uint8_t *m)
{
    uint8_t c[24] = { 0 };
    unsigned ring;
    Ring *r;

    switch (m[0]) {
    case 9:
        do_ioctl(s, m);
        break;
    case 0xB: case 0xD:
        if (lduw_le_p(m + 8) < 2048) {
            GERR("control buffer of %u bytes\n", lduw_le_p(m + 8));
        }
        pool_put(m[0] == 0xB ? &s->replies : &s->events, ldl_le_p(m + 4), ldq_le_p(m + 16), lduw_le_p(m + 8));
        break;
    case 3:
        ring = lduw_le_p(m + 22);
        c[0] = 4;
        stw_le_p(c + 10, ring);
        if (ring < 2 || ring >= SUBMIT || s->sub[ring].open || lduw_le_p(m + 30) != 48
            || !lduw_le_p(m + 28) || !ldq_le_p(m + 32) || memcmp(m + 14, s->conf.macaddr.a, 6) || m[20] > 7) {
            GERR("ring %u for frames: %u messages of %u bytes\n", ring, lduw_le_p(m + 28), lduw_le_p(m + 30));
            stw_le_p(c + 8, 1);
        } else {
            r = &s->sub[ring];
            *r = (Ring) { ldq_le_p(m + 32), lduw_le_p(m + 28), 48, 0, 0, true };
            idx_put(s, 1, ring, 0);
        }
        complete(s, 0, c, 24);
        break;
    case 5:
        ring = lduw_le_p(m + 8);
        if (ring < 2 || ring >= SUBMIT || !s->sub[ring].open) {
            GERR("closing ring %u, not open\n", ring);
            break;
        }
        s->sub[ring].open = false;
        c[0] = 6;
        stw_le_p(c + 10, ring);
        complete(s, 0, c, 24);
        break;
    default:
        GERR("unknown message %#x\n", m[0]);
    }
}

static void do_tx(BrcmState *s, unsigned ring, const uint8_t *m)
{
    uint8_t f[2048], c[24] = { 0x10 };
    unsigned len = lduw_le_p(m + 42);
    bool ok = s->ap != AP_NONE && s->ap != AP_JOINING;

    if (m[0] != 0xF || !(m[22] & 1) || m[23] != 1 || !len || len > sizeof(f) - 14 || !ldl_le_p(m + 4)) {
        GERR("frame: message %#x, flags %#x, %u segments, %u bytes\n", m[0], m[22], m[23], len);
        ok = false;
    }
    if (ok) {
        memcpy(f, m + 8, 14);
        pci_dma_read(&s->parent_obj, ldq_le_p(m + 32), f + 14, len);
        if (lduw_be_p(f + 12) == 0x888E) {
            if (s->have_pair && s->ap != AP_OPEN) {
                GERR("the exchange's last frame would leave encrypted\n");
            }
            ap_eapol(s, f, len + 14);
        } else if (s->ap == AP_OPEN) {
            qemu_send_packet(qemu_get_queue(s->nic), f, len + 14);
        } else {
            GERR("a frame before the network is open\n");
        }
    }
    stl_le_p(c + 4, ldl_le_p(m + 4));
    stw_le_p(c + 10, ring);
    stw_le_p(c + 14, ok ? 0 : 1);
    complete(s, 1, c, s->v7 ? 24 : 16);
}

static void brcm_run(BrcmState *s)
{
    uint8_t m[48];

    for (unsigned n = 0; n < SUBMIT; n++) {
        Ring *r = &s->sub[n];
        if (!r->open) {
            continue;
        }
        r->w = idx_get(s, 0, n);
        if (r->w >= r->depth) {
            GERR("write pointer %u beyond ring %u of %u\n", r->w, n, r->depth);
            continue;
        }
        while (r->open && r->r != r->w) {
            pci_dma_read(&s->parent_obj, r->addr + r->r * r->item, m, r->item);
            r->r = (r->r + 1) % r->depth;
            idx_put(s, 1, n, r->r);
            if (n == 0) {
                do_control(s, m);
            } else if (n > 1) {
                do_tx(s, n, m);
            } else if (m[0] != 0x11) {
                GERR("message %#x on the ring for buffers\n", m[0]);
            } else {
                pool_put(&s->rx, ldl_le_p(m + 4), ldq_le_p(m + 24), lduw_le_p(m + 10));
            }
        }
    }
    qemu_flush_queued_packets(qemu_get_queue(s->nic));
}

/* The first doorbell: the rings must be there. */
static bool brcm_rings(BrcmState *s)
{
    static const uint16_t items[5] = { 40, 32, 24, 16, 32 }, v7[5] = { 40, 32, 24, 24, 40 };

    for (int i = 0; i < 5; i++) {
        const uint8_t *e = s->mem + RINGMEM + 16 * i;
        Ring *r = i < 2 ? &s->sub[i] : &s->com[i - 2];
        *r = (Ring) { ldq_le_p(e + 8), lduw_le_p(e + 4), lduw_le_p(e + 6), 0, 0, true };
        if (!r->addr || !r->depth || r->item != (s->v7 ? v7 : items)[i]) {
            GERR("ring %d: %u messages of %u bytes at %#" PRIx64 "\n", i, r->depth, r->item, r->addr);
            return false;
        }
    }
    if (!ldq_le_p(s->mem + SHARED + 56) || !ldl_le_p(s->mem + SHARED + 52)
        || !ldq_le_p(s->mem + SHARED + 68) || !ldl_le_p(s->mem + SHARED + 64)) {
        GERR("no areas for the firmware's own use\n");
        return false;
    }
    if (s->v7 && (!ldq_le_p(s->mem + RINGINFO + 20) || !ldq_le_p(s->mem + RINGINFO + 44))) {
        GERR("no place for the pointers\n");
        return false;
    }
    s->sleep_at = now_ms() + 700;
    return true;
}

/* ------------------------------------------------------------------------ */
/* What happens by itself */

static void brcm_boot(BrcmState *s)
{
    uint8_t *m = s->mem;

    memset(m + SHARED, 0, 0x1000);
    stl_le_p(m + SHARED, s->v7 ? 7 | 0x10110000 : 5);
    stw_le_p(m + SHARED + 34, 128);
    stl_le_p(m + SHARED + 40, MB_TO);
    stl_le_p(m + SHARED + 44, MB_FROM);
    stl_le_p(m + SHARED + 48, RINGINFO);
    stl_le_p(m + RINGINFO, RINGMEM);
    for (int i = 0; i < 4; i++) {
        stl_le_p(m + RINGINFO + 4 + 4 * i, PTRS + 0x40 * i);
    }
    if (s->v7) {
        stw_le_p(m + RINGINFO + 52, SUBMIT - 2);
        stw_le_p(m + RINGINFO + 54, SUBMIT);
        stw_le_p(m + RINGINFO + 56, COMPLETE);
    } else {
        stw_le_p(m + RINGINFO + 52, SUBMIT);
    }
    stl_le_p(m + RAM_END - 4, SHARED);
    s->running = true;
}

static void brcm_found(BrcmState *s, const Net *n)
{
    uint8_t d[12 + 128 + 64] = { 0 }, *b = d + 12, *ie = b + 128;
    unsigned l = strlen(n->ssid), at = 0;

    if (n->channel != s->scan_ch || (n->hidden && strcmp((char *)s->scan_name, n->ssid))) {
        return;
    }
    ie[at++] = 0;
    ie[at++] = l;
    memcpy(ie + at, n->ssid, l);
    at += l;
    memcpy(ie + at, (uint8_t[]) { 1, 4, 0x8C, 0x98, 0xB0, 0xE0 }, 6);
    at += 6;
    if (n->pass) {
        memcpy(ie + at, rsn_ie, 22);
        at += 22;
    }
    at = QEMU_ALIGN_UP(at, 4);
    stl_le_p(d, 12 + 128 + at);
    stl_le_p(d + 4, 109);
    stw_le_p(d + 8, s->scan_sync);
    stw_le_p(d + 10, 1);
    stl_le_p(b, 109);
    stl_le_p(b + 4, 128 + at);
    memcpy(b + 8, n->bssid, 6);
    stw_le_p(b + 14, 100);
    stw_le_p(b + 16, n->pass ? 0x11 : 1);
    b[18] = l;
    memcpy(b + 19, n->ssid, l);
    stw_le_p(b + 72, n->channel | (n->channel > 14 ? 0xD000 : 0x1000));
    stw_le_p(b + 78, n->rssi);
    b[88] = n->channel;
    stw_le_p(b + 116, 128);
    stl_le_p(b + 120, at);
    brcm_event(s, 69, 0, 8, 0, n->bssid, d, 12 + 128 + at);
}

static void brcm_tick(void *opaque)
{
    BrcmState *s = opaque;
    int64_t t = now_ms();

    timer_mod(s->timer, t + 5);
    if (s->boot_at && t >= s->boot_at) {
        s->boot_at = 0;
        brcm_boot(s);
    }
    if (!s->ready) {
        return;
    }
    if (s->sleep_at && t >= s->sleep_at) {
        /* It would like to rest: the driver has to agree. */
        s->sleep_at = 0;
        s->waiting_sleep = true;
        s->sleep_limit = t + 1000;
        stl_le_p(s->mem + MB_FROM, 2);
        brcm_raise(s, 0x100);
    }
    if (s->waiting_sleep && t >= s->sleep_limit) {
        GERR("no answer to the request to sleep\n");
        s->waiting_sleep = false;
    }
    if (s->scan_at && t >= s->scan_at) {
        uint8_t end[12] = { 12, 0, 0, 0, 109 };
        for (int i = 0; i < ARRAY_SIZE(nets); i++) {
            brcm_found(s, &nets[i]);
        }
        stw_le_p(end + 8, s->scan_sync);
        s->scan_at = 0;
        brcm_event(s, 69, 0, 0, 0, s->conf.macaddr.a, end, 12);
    }
    if (s->ap == AP_JOINING && t >= s->ap_at) {
        brcm_event(s, 16, 1, 0, 0, s->net->bssid, NULL, 0);
        if (s->net->pass) {
            /* The first frame of the exchange comes before the good news. */
            qemu_guest_getrandom_nofail(s->anonce, 32);
            s->ap = AP_M2;
            eapol(s, 0x008A, NULL, 0);
        } else {
            s->ap = AP_OPEN;
            s->kick_at = s->kick && !s->kicked ? t + s->kick : 0;
        }
        brcm_event(s, 0, 0, 0, 0, s->net->bssid, NULL, 0);
        qemu_flush_queued_packets(qemu_get_queue(s->nic));
    }
    if (s->kick_at && t >= s->kick_at && s->ap == AP_OPEN) {
        const uint8_t *b = s->net->bssid;
        s->kick_at = 0;
        s->kicked = true;
        ap_gone(s);
        brcm_event(s, 6, 0, 0, 2, b, NULL, 0);
        brcm_event(s, 16, 0, 0, 2, b, NULL, 0);
    }
}

/* ------------------------------------------------------------------------ */
/* The chip's bus */

static void fw_stop(BrcmState *s)
{
    s->running = s->ready = s->up = s->infra = s->waiting_sleep = false;
    s->boot_at = s->sleep_at = s->scan_at = s->kick_at = 0;
    s->rx.n = s->replies.n = s->events.n = 0;
    s->wpa_auth = s->wsec = s->wpaie_len = 0;
    memset(s->sub, 0, sizeof(s->sub));
    memset(s->com, 0, sizeof(s->com));
    memset(s->mask, 0, sizeof(s->mask));
    ap_gone(s);
}

static void chip_reset(BrcmState *s)
{
    fw_stop(s);
    for (int i = 0; i < NCORES; i++) {
        s->reset[i] = i == ARM || i == D11 || i == MEM;
        s->ioctl[i] = 1;
    }
    s->ioctl[ARM] = 0x21;
    s->int_mask = s->int_status = 0;
    brcm_irq(s);
}

static void arm_changed(BrcmState *s)
{
    bool go = !s->reset[ARM] && (s->ioctl[ARM] & 0x23) == 1;
    uint32_t end = ldl_le_p(s->mem + RAM_END - 4);

    if (!go) {
        if (s->running) {
            fw_stop(s);
        }
        return;
    }
    if (s->running || s->boot_at) {
        return;
    }
    if (!ldl_le_p(s->mem + RAM_BASE) || ldl_le_p(s->mem) != ldl_le_p(s->mem + RAM_BASE)) {
        GERR("the processor starts and finds no firmware\n");
        return;
    }
    if (end && ((end & 0xFFFF) ^ (end >> 16)) != 0xFFFF) {
        GERR("the settings do not end as they should: %#x\n", end);
        return;
    }
    if (s->reset[MEM]) {
        GERR("the memory's core is still in reset\n");
    }
    s->boot_at = now_ms() + 60;
}

static uint32_t erom(unsigned i)
{
    unsigned c = i / 5;

    if (c >= NCORES) {
        return 0xF;
    }
    switch (i % 5) {
    case 0: return 0x4BF00001 | cores[c].id << 8;
    case 1: return (uint32_t)cores[c].rev << 24 | 1 << 14 | 1 << 9 | 1 << 4 | 1;
    case 2: return 3;
    case 3: return (BASE + c * 0x1000) | 5;
    default: return (WRAP + c * 0x1000) | 0xC0 | 5;
    }
}

static uint64_t brcm_read(void *opaque, hwaddr o, unsigned size)
{
    BrcmState *s = opaque;
    uint32_t a = pci_get_long(s->parent_obj.config + 0x80) + (o & 0xFFF), r = a & 0xFFF;
    unsigned c = a >> 12 & 0xF;

    if ((a & 0xFFFFF000) == EROM) {
        return erom(r / 4);
    }
    if ((a & 0xFFFF0000) == WRAP && c < NCORES) {
        return r == 0x408 ? s->ioctl[c] : r == 0x800 ? s->reset[c] : 0;
    }
    if ((a & 0xFFFF0000) != BASE || c >= NCORES) {
        GERR("read of nothing at %#x\n", a);
        return 0xFFFFFFFF;
    }
    if (s->reset[c] || !(s->ioctl[c] & 1)) {
        GERR("read of %#x in a core that sleeps\n", a);
        return 0xFFFFFFFF;
    }
    switch (c << 12 | r) {
    case CC << 12: return 0x10010000 | 43602;
    case CC << 12 | 0xFC: return EROM;
    case ARM << 12 | 4: return 8;
    case ARM << 12 | 0x44: return 15; /* 16 blocks of 8 KiB */
    case PCIE << 12 | 0x48: return s->int_status;
    case PCIE << 12 | 0x4C: return s->int_mask;
    case PCIE << 12 | 0x120: return s->cfg_addr;
    case PCIE << 12 | 0x124: return 0;
    }
    GERR("read of unknown register %#x\n", a);
    return 0;
}

static void brcm_write(void *opaque, hwaddr o, uint64_t v, unsigned size)
{
    BrcmState *s = opaque;
    uint32_t a = pci_get_long(s->parent_obj.config + 0x80) + (o & 0xFFF), r = a & 0xFFF;
    unsigned c = a >> 12 & 0xF;

    if ((a & 0xFFFF0000) == WRAP && c < NCORES && (r == 0x408 || r == 0x800)) {
        if (r == 0x408) {
            s->ioctl[c] = v;
        } else {
            if (v & 1 && (s->ioctl[c] & 3) != 3) {
                GERR("core %d put in reset without its clock\n", c);
            }
            s->reset[c] = v & 1;
        }
        if (c == ARM) {
            arm_changed(s);
        }
        return;
    }
    if ((a & 0xFFFF0000) != BASE || c >= NCORES) {
        GERR("write of nothing at %#x\n", a);
        return;
    }
    if (s->reset[c] || !(s->ioctl[c] & 1)) {
        GERR("write of %#x in a core that sleeps\n", a);
        return;
    }
    switch (c << 12 | r) {
    case CC << 12 | 0x80:
        if (pci_get_word(s->parent_obj.config + 0xBC) & 3) {
            GERR("chip reset while the link may sleep\n");
        }
        chip_reset(s);
        return;
    case ARM << 12 | 0x40: s->bank = v; return;
    case ARM << 12 | 0x4C: return;
    case PCIE << 12 | 0x48: s->int_status &= ~v; brcm_irq(s); return;
    case PCIE << 12 | 0x4C: s->int_mask = v; brcm_irq(s); return;
    case PCIE << 12 | 0x120: s->cfg_addr = v; return;
    case PCIE << 12 | 0x124: return;
    case PCIE << 12 | 0x140:
        if (!s->running) {
            GERR("doorbell without firmware\n");
            return;
        }
        if (!s->ready) {
            if (s->v7) {
                GERR("doorbell before the computer said it is ready\n");
                return;
            }
            s->ready = brcm_rings(s);
        }
        if (s->ready) {
            brcm_run(s);
        }
        return;
    case PCIE << 12 | 0x144:
        if (!s->running || !s->v7) {
            GERR("second doorbell, not asked for\n");
            return;
        }
        s->ready = brcm_rings(s);
        return;
    }
    GERR("write of unknown register %#x\n", a);
}

static const MemoryRegionOps brcm_ops = {
    .read = brcm_read,
    .write = brcm_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .valid = { .min_access_size = 4, .max_access_size = 4 },
};

static void brcm_config_write(PCIDevice *dev, uint32_t a, uint32_t v, int len)
{
    BrcmState *s = BRCM(dev);

    pci_default_write_config(dev, a, v, len);
    if (a == 0x98 && v == 1 && s->waiting_sleep) {
        if (ldl_le_p(s->mem + MB_TO) != 2) {
            GERR("sleep answered with %#x\n", ldl_le_p(s->mem + MB_TO));
        }
        stl_le_p(s->mem + MB_TO, 0);
        s->waiting_sleep = false;
    }
}

/* ------------------------------------------------------------------------ */

static bool brcm_can_receive(NetClientState *nc)
{
    BrcmState *s = qemu_get_nic_opaque(nc);

    return s->ready && s->ap == AP_OPEN && s->rx.n;
}

static ssize_t brcm_receive(NetClientState *nc, const uint8_t *buf, size_t size)
{
    BrcmState *s = qemu_get_nic_opaque(nc);

    if (!brcm_can_receive(nc)) {
        return s->ap == AP_OPEN ? 0 : size;
    }
    if (size > 1514 || (!(buf[0] & 1) && memcmp(buf, s->conf.macaddr.a, 6))) {
        return size;
    }
    brcm_give(s, buf, size);
    return size;
}

static NetClientInfo brcm_net = {
    .type = NET_CLIENT_DRIVER_NIC,
    .size = sizeof(NICState),
    .can_receive = brcm_can_receive,
    .receive = brcm_receive,
};

static void brcm_reset(DeviceState *dev)
{
    BrcmState *s = BRCM(dev);

    chip_reset(s);
    memset(s->mem, 0, TCM_SIZE);
    timer_mod(s->timer, now_ms() + 5);
}

static void brcm_realize(PCIDevice *dev, Error **errp)
{
    BrcmState *s = BRCM(dev);
    int64_t mem = PCI_BASE_ADDRESS_SPACE_MEMORY | PCI_BASE_ADDRESS_MEM_TYPE_64;

    dev->config[PCI_INTERRUPT_PIN] = 1;
    memory_region_init_io(&s->regs, OBJECT(dev), &brcm_ops, s, "brcm-regs", 32 * KiB);
    pci_register_bar(dev, 0, mem, &s->regs);
    memory_region_init_ram(&s->tcm, OBJECT(dev), "brcm-tcm", TCM_SIZE, &error_fatal);
    s->mem = memory_region_get_ram_ptr(&s->tcm);
    pci_register_bar(dev, 2, mem, &s->tcm);
    if (pcie_endpoint_cap_init(dev, 0xAC) < 0 || msi_init(dev, 0x58, 1, true, false, errp) < 0) {
        return;
    }
    memset(dev->wmask + 0x80, 0xFF, 4);
    memset(dev->wmask + 0x98, 0xFF, 4);
    s->timer = timer_new_ms(QEMU_CLOCK_VIRTUAL, brcm_tick, s);
    qemu_macaddr_default_if_unset(&s->conf.macaddr);
    s->nic = qemu_new_nic(&brcm_net, &s->conf, object_get_typename(OBJECT(dev)),
                          DEVICE(dev)->id, &DEVICE(dev)->mem_reentrancy_guard, s);
}

static void brcm_exit(PCIDevice *dev)
{
    timer_free(BRCM(dev)->timer);
    msi_uninit(dev);
    pcie_cap_exit(dev);
    qemu_del_nic(BRCM(dev)->nic);
}

static Property brcm_properties[] = {
    DEFINE_NIC_PROPERTIES(BrcmState, conf),
    DEFINE_PROP_UINT32("kick", BrcmState, kick, 0),
    DEFINE_PROP_END_OF_LIST(),
};

static void brcm_class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    PCIDeviceClass *k = PCI_DEVICE_CLASS(klass);

    k->realize = brcm_realize;
    k->exit = brcm_exit;
    k->config_write = brcm_config_write;
    k->vendor_id = 0x14E4;
    k->device_id = 0x43BA;
    k->class_id = PCI_CLASS_NETWORK_OTHER;
    dc->reset = brcm_reset;
    dc->desc = "Broadcom BCM43602 Wi-Fi";
    device_class_set_props(dc, brcm_properties);
    set_bit(DEVICE_CATEGORY_NETWORK, dc->categories);
}

static void brcm_v7_init(Object *o)
{
    BRCM(o)->v7 = true;
}

static const TypeInfo brcm_types[] = {
    {
        .name = TYPE_BRCM,
        .parent = TYPE_PCI_DEVICE,
        .instance_size = sizeof(BrcmState),
        .abstract = true,
        .interfaces = (InterfaceInfo[]) { { INTERFACE_PCIE_DEVICE }, { } },
    },
    { .name = "bcm43602", .parent = TYPE_BRCM, .class_init = brcm_class_init },
    { .name = "bcm43602-v7", .parent = TYPE_BRCM, .class_init = brcm_class_init, .instance_init = brcm_v7_init },
};

DEFINE_TYPES(brcm_types)
