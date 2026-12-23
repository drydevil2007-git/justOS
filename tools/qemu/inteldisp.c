/*
 * The display engine of Intel's integrated graphics: a model strict enough
 * to test mode setting against. Two chips, each with an HDMI monitor of
 * 1920x1080 (console 0) and a DisplayPort one of 2560x1440 (console 1):
 *
 *   inteldisp-skl  Skylake GT2 (8086:1912), HDMI on DDI B, DP on DDI C
 *   inteldisp-rkl  Rocket Lake GT1 (8086:4c8a), HDMI on DDI B, DP on DDI TC1
 *
 * The firmware lit nothing. A monitor shows a picture only when the clocks,
 * the port, the transcoder, the pipe and the plane add up, and the picture
 * comes from memory through the global GTT. It insists on: PLLs powered
 * before they start, ports and transcoders turned on in order, timings that
 * hold still, link training as asked for, buffer blocks not shared, AUX
 * channels with power. The properties "hdmi" and "dp" (qom-set) plug the
 * monitors in and out.
 *
 * Not modelled: the render engine (forcewake never answers), interrupts,
 * the aperture, power use, memory latencies.
 *
 * Written by the same hand as the driver, from the same source (Linux'
 * i915, MIT): what was misread there is wrong in both.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */

#include "qemu/osdep.h"
#include "qemu/log.h"
#include "qemu/units.h"
#include "qemu/bswap.h"
#include "qemu/cutils.h"
#include "qemu/timer.h"
#include "qemu/module.h"
#include "hw/pci/pci_device.h"
#include "ui/console.h"
#include "qapi/error.h"
#include "qom/object.h"

#define TYPE_IDISP "inteldisp"
OBJECT_DECLARE_SIMPLE_TYPE(IdispState, IDISP)

#define REGS (8 * MiB)
#define GSM (8 * MiB)
#define bad(...) qemu_log_mask(LOG_GUEST_ERROR, "inteldisp: " __VA_ARGS__)

typedef struct Plug {
    struct IdispState *s;
    int which;
    int ddi;
    uint32_t hpd;
    uint8_t edid[256];
    int edid_len;
    bool in;
} Plug;

struct IdispState {
    PCIDevice parent_obj;
    MemoryRegion bar0, mmio, gtt_mem, aperture;
    QemuConsole *con[2];
    uint32_t *r;
    uint64_t *gtt;
    bool rkl;
    Plug plug[2];           /* HDMI, DisplayPort */
    uint8_t dpcd[0x1000];
    int i2c_at, gmbus_at;
    int64_t changed;        /* when a register was last written, in ms */
    char said[2][96];
};

static uint32_t get(IdispState *s, unsigned r)
{
    return s->r[r / 4];
}

static void put(IdispState *s, unsigned r, uint32_t v)
{
    s->r[r / 4] = v;
}

/* The TMDS clock or link rate a DDI gets, in kHz; 0 for none. */
static uint32_t ddi_clock(IdispState *s, int ddi)
{
    uint64_t a, b, p, q, k, dco;

    if (!s->rkl) {
        static const unsigned enable[] = { 0, 0x46014, 0x46040, 0x46060 };
        static const uint32_t rates[] = { 540000, 270000, 0, 162000 };
        static const int ps[] = { 1, 2, 3, 0, 7, 0, 0, 0 }, ks[] = { 5, 2, 3, 1 };
        uint32_t c = get(s, 0x6C05C), ctrl;
        int id = c >> (ddi * 3 + 1) & 3;

        if ((c >> (15 + ddi) & 1) || !(c >> (ddi * 3) & 1) || !id || !(get(s, enable[id]) >> 31)) {
            return 0;
        }
        ctrl = get(s, 0x6C058) >> (id * 6);
        if (!(ctrl & 1)) {
            return 0;
        }
        if (!(ctrl >> 5 & 1)) {
            return rates[ctrl >> 1 & 3];
        }
        a = get(s, 0x6C038 + id * 8);
        b = get(s, 0x6C03C + id * 8);
        q = b >> 7 & 1 ? b >> 8 & 0xFF : 1;
        p = ps[b >> 2 & 7];
        k = ks[b >> 5 & 3];
        dco = (a & 0x1FF) * 24000 + (a >> 9 & 0x7FFF) * 24000 / 0x8000;
    } else {
        static const int sel[] = { 0, 2, 4, 27 };
        static const int ps[16] = { [1] = 2, [2] = 3, [4] = 5, [8] = 7 }, ks[8] = { [1] = 1, [2] = 2, [4] = 3 };
        static const unsigned enable[] = { 0x46010, 0x46014, 0x46018, 0x46030 };
        int phy = ddi >= 3 ? ddi - 1 : ddi, id;
        uint32_t c = get(s, 0x164280);
        unsigned cfg;

        if (phy > 3 || (c >> (10 + phy) & 1)) {
            return 0;
        }
        id = c >> sel[phy] & 3;
        if (!(get(s, enable[id]) >> 31)) {
            return 0;
        }
        cfg = id == 3 ? 0x1642C0 : 0x164284 + id * 8;
        a = get(s, cfg);
        b = get(s, cfg + 4);
        q = b >> 9 & 1 ? b >> 10 & 0xFF : 1;
        p = ps[b >> 2 & 15];
        k = ks[b >> 6 & 7];
        dco = (a & 0x3FF) * 24000 + (a >> 10 & 0x7FFF) * 24000 / 0x8000;
    }
    return p && q && k ? dco / (p * q * k * 5) : 0;
}

static bool io_power(IdispState *s, int ddi)
{
    return s->rkl ? get(s, 0x45454) >> (ddi * 2) & 1 : get(s, 0x45404) >> ((ddi + 1) * 2) & 1;
}

static int func_ddi(IdispState *s, uint32_t func)
{
    return s->rkl ? (int)(func >> 27 & 15) - 1 : (int)(func >> 28 & 7);
}

static bool trans_clock(IdispState *s, int pipe, int ddi)
{
    return get(s, 0x46140 + pipe * 4) >> (s->rkl ? 28 : 29) == ddi + 1;
}

/* DP_TP_CTL of a DDI: in the transcoder that drives it on Rocket Lake. */
static uint32_t dp_tp(IdispState *s, int ddi)
{
    int p;

    if (!s->rkl) {
        return get(s, 0x64040 + ddi * 0x100);
    }
    for (p = 0; p < 3; p++) {
        if (func_ddi(s, get(s, 0x60400 + p * 0x1000)) == ddi) {
            return get(s, 0x60540 + p * 0x1000);
        }
    }
    return 0;
}

static uint8_t link_status(IdispState *s, uint32_t r)
{
    static const int said[] = { 3, 0, 1, 4 };
    int ddi = s->plug[1].ddi, lanes = s->dpcd[0x101] & 31, l;
    uint32_t buf = get(s, 0x64000 + ddi * 0x100), tp = dp_tp(s, ddi);
    bool strong = true, shaped = true, clock, symbols;

    for (l = 0; l < lanes && l < 4; l++) {
        strong &= (s->dpcd[0x103 + l] & 3) >= 1;
        shaped &= (s->dpcd[0x103 + l] >> 3 & 3) >= 1;
    }
    clock = lanes && strong && ddi_clock(s, ddi) == s->dpcd[0x100] * 27000 && buf >> 31 &&
            (buf >> 1 & 7) + 1 == lanes && tp >> 31 && said[s->dpcd[0x102] & 3] == (tp >> 8 & 7);
    symbols = clock && shaped && (tp >> 8 & 7);
#define LANE(l) ((l) >= lanes ? 0 : symbols ? 7 : clock)
    switch (r) {
    case 0x202:
        return LANE(0) | LANE(1) << 4;
    case 0x203:
        return LANE(2) | LANE(3) << 4;
    case 0x204:
        return symbols;
    case 0x206:
    case 0x207:
        return clock ? 0x55 : 0x11;     /* swing 1, then pre-emphasis 1 */
    }
    return r < sizeof(s->dpcd) ? s->dpcd[r] : 0;
}

static void aux(IdispState *s, int ch, uint32_t ctl)
{
    unsigned base = 0x64010 + ch * 0x100;
    int n = ctl >> 20 & 31, i, len, out = 1;
    uint8_t msg[20], reply[20] = { 0 };
    uint32_t addr;

    if (s->rkl && !(get(s, 0x45444) >> (ch * 2) & 1)) {
        bad("AUX channel %d without power\n", ch);
    }
    if (n < 3 || n > 20) {
        bad("AUX message of %d bytes\n", n);
        return;
    }
    for (i = 0; i < 5; i++) {
        stl_be_p(msg + i * 4, get(s, base + 4 + i * 4));
    }
    if (ch != s->plug[1].ddi || !s->plug[1].in) {
        put(s, base, 1 << 30 | 1 << 28);
        return;
    }
    addr = (msg[0] & 15) << 16 | msg[1] << 8 | msg[2];
    len = n > 3 ? msg[3] + 1 : 0;
    if (len > 16) {
        bad("AUX: %d bytes at once\n", len);
        len = 16;
    }
    switch (msg[0] >> 4) {
    case 8:
        if (n != 4 + len) {
            bad("AUX write of %d bytes with %d\n", len, n - 4);
        }
        for (i = 0; i < len; i++) {
            if (addr + i < sizeof(s->dpcd)) {
                s->dpcd[addr + i] = msg[4 + i];
            }
        }
        break;
    case 9:
        for (i = 0; i < len; i++) {
            reply[out++] = link_status(s, addr + i);
        }
        break;
    case 4:
        s->i2c_at = addr == 0x50 && len ? msg[4] : 0;
        break;
    case 5:
    case 1:
        for (i = 0; i < len; i++, s->i2c_at++) {
            reply[out++] = s->i2c_at < s->plug[1].edid_len ? s->plug[1].edid[s->i2c_at] : 0xFF;
        }
        break;
    default:
        bad("AUX command %d\n", msg[0] >> 4);
    }
    for (i = 0; i < 5; i++) {
        put(s, base + 4 + i * 4, ldl_be_p(reply + i * 4));
    }
    put(s, base, 1 << 30 | out << 20);
}

static uint64_t idisp_read(void *opaque, hwaddr r, unsigned size)
{
    IdispState *s = opaque;
    uint32_t v = 0;
    int i;

    switch (r) {
    case 0xC4000:
        return (s->plug[0].in ? s->plug[0].hpd : 0) | (s->plug[1].in ? s->plug[1].hpd : 0);
    case 0xC510C:
        for (i = 0; i < 4; i++, s->gmbus_at++) {
            v |= (uint32_t)(s->gmbus_at < s->plug[0].edid_len ? s->plug[0].edid[s->gmbus_at] : 0xFF) << (i * 8);
        }
        return v;
    }
    return get(s, r);
}

static void idisp_write(void *opaque, hwaddr r, uint64_t val, unsigned size)
{
    IdispState *s = opaque;
    uint32_t v = val, old = get(s, r);
    int pipe = r >> 12 & 3, ddi = r >> 8 & 7;

    s->changed = qemu_clock_get_ms(QEMU_CLOCK_VIRTUAL);
    switch (r) {
    case 0x45404:
    case 0x45444:
    case 0x45454:
        v = (v & 0xAAAAAAAA) | (v & 0xAAAAAAAA) >> 1;
        break;
    case 0x46010:
    case 0x46014:
    case 0x46018:
    case 0x46030:
    case 0x46040:
    case 0x46060:
        if (s->rkl) {
            if (v >> 31 && !(old >> 26 & 1)) {
                bad("PLL %x started without power\n", (unsigned)r);
            }
            if (!(v >> 27 & 1) && old >> 31) {
                bad("PLL %x cut off while running\n", (unsigned)r);
            }
            v = (v & ~(1u << 30 | 1u << 26)) | (v >> 31) << 30 | (v >> 27 & 1) << 26;
        } else if (r != 0x46010) {
            int id = r == 0x46014 ? 1 : r == 0x46040 ? 2 : 3;
            put(s, 0x6C060, (get(s, 0x6C060) & ~(1u << (id * 8))) | (v >> 31) << (id * 8));
        }
        break;
    case 0x64000:
    case 0x64100:
    case 0x64200:
    case 0x64300:
    case 0x64400:
        if (v >> 31 && !(old >> 31) && (!ddi_clock(s, ddi) || !io_power(s, ddi))) {
            bad("DDI %d on without clock or power\n", ddi);
        }
        v = (v & ~(1u << 7)) | (uint32_t)!(v >> 31) << 7;
        break;
    case 0x64010:
    case 0x64110:
    case 0x64210:
    case 0x64310:
    case 0x64410:
        if (v >> 31) {
            aux(s, ddi, v);
            return;
        }
        v = old & ~(7u << 28);
        break;
    case 0x70008:
    case 0x71008:
    case 0x72008:
        if (v >> 31 && !(old >> 31)) {
            uint32_t func = get(s, 0x60400 + pipe * 0x1000);
            if (!(func >> 31) || !trans_clock(s, pipe, func_ddi(s, func)) || !get(s, 0x60000 + pipe * 0x1000)) {
                bad("transcoder %d on before it is set up\n", pipe);
            }
        }
        if (!(v >> 31) && get(s, 0x70180 + pipe * 0x1000) >> 31) {
            bad("transcoder %d off with its plane on\n", pipe);
        }
        v = (v & ~(1u << 30)) | (v >> 31) << 30;
        break;
    case 0x60000 ... 0x60014:
    case 0x61000 ... 0x61014:
    case 0x62000 ... 0x62014:
        if (get(s, 0x70008 + pipe * 0x1000) >> 31) {
            bad("timing %x changed while its transcoder runs\n", (unsigned)r);
        }
        break;
    case 0xC5100:
        put(s, 0xC5108, 0);
        break;
    case 0xC5104:
        if (v >> 31 || !v) {
            put(s, 0xC5108, 0);
        } else if ((v >> 25 & 7) == 4) {
            put(s, 0xC5108, 1 << 14);
        } else if (s->plug[0].in && (get(s, 0xC5100) & 15) == (s->rkl ? 2 : 5) && (v >> 1 & 0x7F) == 0x50) {
            s->gmbus_at = v >> 8 & 0xFF;
            put(s, 0xC5108, 1 << 14 | 1 << 11);
        } else {
            put(s, 0xC5108, 1 << 10);
        }
        break;
    case 0x138124:
        v &= 0x7F << 8;
        break;
    case 0x138128:
        v = 5;
        break;
    }
    put(s, r, v);
}

static const MemoryRegionOps idisp_ops = {
    .read = idisp_read,
    .write = idisp_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .valid = { .min_access_size = 1, .max_access_size = 8 },
    .impl = { .min_access_size = 4, .max_access_size = 4 },
};

static uint64_t aperture_read(void *opaque, hwaddr a, unsigned size)
{
    bad("aperture read at %x\n", (unsigned)a);
    return ~0ull;
}

static void aperture_write(void *opaque, hwaddr a, uint64_t v, unsigned size)
{
    bad("aperture write at %x\n", (unsigned)a);
}

static const MemoryRegionOps aperture_ops = {
    .read = aperture_read,
    .write = aperture_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
};

typedef struct Picture {
    int aw, ah, sw, sh;
    uint32_t surf, stride;
} Picture;

/* What a DDI's monitor shows: NULL when all is well, else what is wrong;
 * p->aw is 0 when nothing drives it. */
static const char *picture(IdispState *s, int which, Picture *p)
{
    int ddi = s->plug[which].ddi, pipe, o, k;
    uint32_t func = 0, conf = 0, src, buf, wm, clock, size;
    uint64_t pixel, hz, m, n, dm, dn, load;
    bool scaler;

    memset(p, 0, sizeof(*p));
    for (pipe = 0; pipe < 3; pipe++) {
        func = get(s, 0x60400 + pipe * 0x1000);
        conf = get(s, 0x70008 + pipe * 0x1000);
        if (conf >> 31 && func_ddi(s, func) == ddi) {
            break;
        }
    }
    if (pipe == 3) {
        return NULL;
    }
    o = pipe * 0x1000;
    if (!(func >> 31) || !trans_clock(s, pipe, ddi) || !io_power(s, ddi) || !(get(s, 0x64000 + ddi * 0x100) >> 31)) {
        return "a transcoder without its port, clock or power";
    }
    clock = ddi_clock(s, ddi);
    if (!clock) {
        return "no clock";
    }
    pixel = clock;
    /* An HDMI monitor takes DVI's signal too. */
    if (which ? (func >> 24 & 7) != 2 : (func >> 24 & 7) > 1) {
        return "the wrong protocol";
    }
    if (which) {
        if ((dp_tp(s, ddi) >> 8 & 7) != 3) {
            return "the link still trains";
        }
        if (!s->dpcd[0x101]) {
            return "the link was never trained";
        }
        m = get(s, 0x60040 + o);
        n = get(s, 0x60044 + o);
        dm = get(s, 0x60030 + o) & 0xFFFFFF;
        dn = get(s, 0x60034 + o);
        if (!n || !dn) {
            return "no link ratios";
        }
        pixel = clock * m / n;
        load = dm * 1000 / dn;
        if (load > 1000 || llabs((int64_t)(pixel * 3000 / ((uint64_t)clock * ((func >> 1 & 7) + 1))) - (int64_t)load) > 3) {
            return "wrong data ratios";
        }
    }
    size = get(s, 0x60000 + o);
    p->aw = (size & 0xFFFF) + 1;
    hz = pixel * 1000 / ((size >> 16) + 1);
    size = get(s, 0x6000C + o);
    p->ah = (size & 0xFFFF) + 1;
    hz /= (size >> 16) + 1;
    if (hz < 59 || hz > 60 || p->aw != (which ? 2560 : 1920) || p->ah != (which ? 1440 : 1080)) {
        return "a mode the monitor does not take";
    }
    src = get(s, 0x6001C + o);
    p->sw = (src >> 16) + 1;
    p->sh = (src & 0xFFFF) + 1;
    scaler = get(s, 0x68180 + pipe * 0x800) >> 31;
    if (scaler != (p->sw != p->aw || p->sh != p->ah) ||
        (scaler && get(s, 0x68174 + pipe * 0x800) != (p->aw << 16 | p->ah))) {
        return "a scaler that does not fit";
    }
    if (!(get(s, 0x70180 + o) >> 31)) {
        return "no plane";
    }
    if ((get(s, 0x70180 + o) >> (s->rkl ? 23 : 24) & (s->rkl ? 31 : 15)) != (s->rkl ? 8 : 4)) {
        return "not a 32-bit picture";
    }
    size = get(s, 0x70190 + o);
    if ((size & 0xFFFF) + 1 != p->sw || (size >> 16) + 1 != p->sh) {
        return "a plane that does not cover the pipe";
    }
    buf = get(s, 0x7027C + o);
    wm = get(s, 0x70240 + o);
    if (!buf || !(wm >> 31) || (wm & 0xFFF) > (buf >> 16 & 0xFFF) + 1 - (buf & 0xFFF)) {
        return "a watermark above the buffer";
    }
    for (k = 0; k < 3; k++) {
        uint32_t b = get(s, 0x7027C + k * 0x1000);
        if (k != pipe && get(s, 0x70180 + k * 0x1000) >> 31 &&
            (buf & 0xFFF) <= (b >> 16 & 0xFFF) && (b & 0xFFF) <= (buf >> 16 & 0xFFF)) {
            return "buffer blocks shared with another pipe";
        }
    }
    p->stride = (get(s, 0x70188 + o) & 0x7FF) * 64;
    size = get(s, 0x701A4 + o);
    p->surf = (get(s, 0x7019C + o) & ~0xFFFu) + (size >> 16 & 0x1FFF) * p->stride + (size & 0x1FFF) * 4;
    return NULL;
}

static void idisp_update(void *opaque)
{
    Plug *plug = opaque;
    IdispState *s = plug->s;
    int which = plug->which;
    DisplaySurface *ds;
    Picture p;
    const char *why = picture(s, which, &p);
    g_autofree uint8_t *line = NULL;
    int w = which ? 2560 : 1920, h = which ? 1440 : 1080, x, y, got = -1;

    ds = qemu_console_surface(s->con[which]);
    if (surface_width(ds) != w || surface_height(ds) != h) {
        qemu_console_resize(s->con[which], w, h);
        ds = qemu_console_surface(s->con[which]);
    }
    /* Halfway through a change nothing adds up yet. */
    if (why && qemu_clock_get_ms(QEMU_CLOCK_VIRTUAL) - s->changed > 500 && strcmp(s->said[which], why)) {
        pstrcpy(s->said[which], sizeof(s->said[which]), why);
        bad("%s: %s\n", which ? "DisplayPort" : "HDMI", why);
    }
    if (why || !p.aw || !plug->in) {
        memset(surface_data(ds), 0, surface_stride(ds) * h);
        dpy_gfx_update_full(s->con[which]);
        return;
    }
    line = g_malloc0(p.sw * 4);
    for (y = 0; y < h; y++) {
        uint32_t *to = (uint32_t *)((uint8_t *)surface_data(ds) + y * surface_stride(ds));
        int from = y * p.sh / h, at;

        if (from != got) {
            uint64_t ggtt = p.surf + (uint64_t)from * p.stride;
            for (at = 0; at < p.sw * 4;) {
                int part = MIN(p.sw * 4 - at, 4096 - (int)((ggtt + at) & 4095));
                uint64_t pte = (ggtt + at) / 4096 < GSM / 8 ? s->gtt[(ggtt + at) / 4096] : 0;
                if (!(pte & 1)) {
                    pstrcpy(s->said[which], sizeof(s->said[which]), "GTT");
                    bad("plane at GTT %" PRIx64 ", which is not mapped\n", ggtt + at);
                    return;
                }
                pci_dma_read(&s->parent_obj, (pte & 0x7FFFFFF000ull) + ((ggtt + at) & 4095), line + at, part);
                at += part;
            }
            got = from;
        }
        for (x = 0; x < w; x++) {
            to[x] = ((uint32_t *)line)[x * p.sw / w];
        }
    }
    dpy_gfx_update_full(s->con[which]);
}

static const GraphicHwOps idisp_gfx = {
    .gfx_update = idisp_update,
};

static void checksum(uint8_t *b)
{
    int i;

    b[127] = 0;
    for (i = 0; i < 127; i++) {
        b[127] -= b[i];
    }
}

static void make_edid(uint8_t *b, int khz, const int *h, const int *v, bool hdmi)
{
    /* Active, sync start, sync end, total. */
    int hb = h[3] - h[0], vb = v[3] - v[0], hs = h[1] - h[0], hw = h[2] - h[1], vs = v[1] - v[0], vw = v[2] - v[1];
    uint8_t t[18] = {
        khz / 10, khz / 10 >> 8, h[0], hb, h[0] >> 8 << 4 | hb >> 8, v[0], vb, v[0] >> 8 << 4 | vb >> 8,
        hs, hw, vs << 4 | vw, hs >> 8 << 6 | hw >> 8 << 4, 0, 0, 0, 0, 0, 0x1E,
    };

    memset(b + 1, 0xFF, 6);
    b[18] = 1;
    b[19] = 4;
    memcpy(b + 54, t, sizeof(t));
    b[126] = hdmi;
    checksum(b);
    if (hdmi) {
        static const uint8_t cta[] = { 2, 3, 12, 0, 0x67, 3, 0x0C, 0, 0x10, 0, 0, 60 };
        memcpy(b + 128, cta, sizeof(cta));
        checksum(b + 128);
    }
}

static void idisp_reset(DeviceState *dev)
{
    static const unsigned combo[] = { 0x162000, 0x6C000, 0x160000, 0x161000 };
    IdispState *s = IDISP(dev);
    int i;

    memset(s->r, 0, REGS);
    memset(s->dpcd, 0, sizeof(s->dpcd));
    s->dpcd[0] = 0x12;
    s->dpcd[1] = 0x14;
    s->dpcd[2] = 0xC4;
    put(s, 0x46000, 1294);              /* 648 MHz */
    if (s->rkl) {
        put(s, 0x46070, 3u << 30);
        for (i = 0; i < 4; i++) {
            put(s, combo[i] + 0x100, 1u << 31);
        }
        put(s, 0x164280, 0xFC00 | 7 << 24);
    } else {
        put(s, 0x46010, 3u << 30);
        put(s, 0x6C05C, 0x1F << 15);
    }
    for (i = 0; i < 5; i++) {
        put(s, 0x64000 + i * 0x100, 1 << 7);
    }
}

static void idisp_realize(PCIDevice *dev, Error **errp)
{
    static const int fh[] = { 1920, 2008, 2052, 2200 }, fv[] = { 1080, 1084, 1089, 1125 };
    static const int qh[] = { 2560, 2608, 2640, 2720 }, qv[] = { 1440, 1443, 1448, 1481 };
    IdispState *s = IDISP(dev);
    int i;

    s->rkl = PCI_DEVICE_GET_CLASS(dev)->device_id == 0x4C8A;
    s->r = g_malloc0(REGS);
    memory_region_init(&s->bar0, OBJECT(s), "inteldisp", REGS + GSM);
    memory_region_init_io(&s->mmio, OBJECT(s), &idisp_ops, s, "inteldisp-mmio", REGS);
    memory_region_add_subregion(&s->bar0, 0, &s->mmio);
    memory_region_init_ram(&s->gtt_mem, OBJECT(s), "inteldisp-gtt", GSM, &error_fatal);
    memory_region_add_subregion(&s->bar0, REGS, &s->gtt_mem);
    s->gtt = memory_region_get_ram_ptr(&s->gtt_mem);
    pci_register_bar(dev, 0, PCI_BASE_ADDRESS_MEM_TYPE_64, &s->bar0);
    memory_region_init_io(&s->aperture, OBJECT(s), &aperture_ops, s, "inteldisp-aperture", 256 * MiB);
    pci_register_bar(dev, 2, PCI_BASE_ADDRESS_MEM_TYPE_64 | PCI_BASE_ADDRESS_MEM_PREFETCH, &s->aperture);
    pci_set_word(dev->config + 0x50, 3 << 6);   /* 8 MiB of entries */

    s->plug[0].ddi = 1;
    s->plug[0].hpd = s->rkl ? 1 << 17 : 1 << 21;
    s->plug[1].ddi = s->rkl ? 3 : 2;
    s->plug[1].hpd = s->rkl ? 1 << 24 : 1 << 22;
    make_edid(s->plug[0].edid, 148500, fh, fv, true);
    s->plug[0].edid_len = 256;
    make_edid(s->plug[1].edid, 241500, qh, qv, false);
    s->plug[1].edid_len = 128;
    for (i = 0; i < 2; i++) {
        s->plug[i].s = s;
        s->plug[i].which = i;
        s->con[i] = graphic_console_init(DEVICE(dev), i, &idisp_gfx, &s->plug[i]);
        qemu_console_resize(s->con[i], i ? 2560 : 1920, i ? 1440 : 1080);
    }
}

static void idisp_exit(PCIDevice *dev)
{
    IdispState *s = IDISP(dev);

    graphic_console_close(s->con[0]);
    graphic_console_close(s->con[1]);
    g_free(s->r);
}

static bool get_hdmi(Object *o, Error **errp)
{
    return IDISP(o)->plug[0].in;
}

static void set_hdmi(Object *o, bool v, Error **errp)
{
    IDISP(o)->plug[0].in = v;
}

static bool get_dp(Object *o, Error **errp)
{
    return IDISP(o)->plug[1].in;
}

static void set_dp(Object *o, bool v, Error **errp)
{
    IDISP(o)->plug[1].in = v;
    IDISP(o)->dpcd[0x101] = 0;
}

static void idisp_init(Object *o)
{
    IDISP(o)->plug[0].in = IDISP(o)->plug[1].in = true;
}

static void idisp_class_init(ObjectClass *klass, void *data)
{
    DeviceClass *dc = DEVICE_CLASS(klass);
    PCIDeviceClass *k = PCI_DEVICE_CLASS(klass);

    k->realize = idisp_realize;
    k->exit = idisp_exit;
    k->vendor_id = PCI_VENDOR_ID_INTEL;
    k->device_id = (uintptr_t)data;
    k->class_id = PCI_CLASS_DISPLAY_OTHER;
    dc->reset = idisp_reset;
    dc->desc = "Intel display engine";
    set_bit(DEVICE_CATEGORY_DISPLAY, dc->categories);
}

/* On the parent only: a second registration would be a duplicate. */
static void idisp_base_init(ObjectClass *klass, void *data)
{
    object_class_property_add_bool(klass, "hdmi", get_hdmi, set_hdmi);
    object_class_property_add_bool(klass, "dp", get_dp, set_dp);
}

#define CHIP(n, id) { .name = n, .parent = TYPE_IDISP, .class_init = idisp_class_init, .class_data = (void *)(id) }

static const TypeInfo idisp_types[] = {
    {
        .name = TYPE_IDISP,
        .parent = TYPE_PCI_DEVICE,
        .instance_size = sizeof(IdispState),
        .instance_init = idisp_init,
        .class_init = idisp_base_init,
        .abstract = true,
        .interfaces = (InterfaceInfo[]) { { INTERFACE_CONVENTIONAL_PCI_DEVICE }, { } },
    },
    CHIP("inteldisp-skl", 0x1912),
    CHIP("inteldisp-rkl", 0x4C8A),
};

DEFINE_TYPES(idisp_types)
