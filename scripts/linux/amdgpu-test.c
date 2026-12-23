/* /dev/dri/renderD130 as Mesa's AMD drivers use it, on the test device of
 * the shell's "gpu amd-prova" (a Navi 21 that runs nothing): what the device
 * is, buffers and their mappings, the address space, submissions and their
 * fences. And, on it and on the Intel test device ("gpu intel-prova"), what
 * the DRM drivers share: sync objects and buffers between files. Prints
 * "dg: <node> <n> checks ok", or a line for each that fails. */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <time.h>
#include <unistd.h>
#include <drm/amdgpu_drm.h>
#include <drm/i915_drm.h>

static int checks, bad;
#define CHECK(c) do { checks++; if (!(c)) { bad++; printf("dg: line %d: %s (errno %d)\n", __LINE__, #c, errno); } } while (0)
#define FAILS(c, e) do { errno = 0; CHECK((c) == -1 && errno == (e)); } while (0)
#define P(x) ((uint64_t)(uintptr_t)(x))

static int64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000000000ll + t.tv_nsec;
}

static void finish(const char *what) {
    printf("dg: %s %d checks %s\n", what, checks, bad ? "FAILED" : "ok");
    checks = bad = 0;
}

/* Sync objects, binary and timeline. */
static void syncobjs(int fd) {
    struct drm_syncobj_create a = {0}, b = {.flags = DRM_SYNCOBJ_CREATE_SIGNALED};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &a) && a.handle);
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &b) && b.handle && b.handle != a.handle);
    uint32_t h[2] = {a.handle, b.handle};
    struct drm_syncobj_wait w = {.handles = P(h), .count_handles = 2};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &w) == -1 && errno == EINVAL);
    w.handles = P(&h[1]), w.count_handles = 1;
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &w));
    /* Not submitted yet: the time runs out. */
    int64_t t = now();
    w.handles = P(h), w.flags = DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT, w.timeout_nsec = t + 50000000;
    FAILS(ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &w), ETIME);
    CHECK(now() - t >= 50000000);
    uint64_t point = 5, value = 0;
    struct drm_syncobj_timeline_array s = {.handles = P(h), .points = P(&point), .count_handles = 1};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &s));
    s.points = P(&value);
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_QUERY, &s) && value == 5);
    struct drm_syncobj_transfer x = {.src_handle = h[0], .dst_handle = h[1], .src_point = 5};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_TRANSFER, &x));
    struct drm_syncobj_handle e = {.handle = h[1], .flags = DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &e) && e.fd >= 0);
    struct drm_syncobj_array r = {.handles = P(h), .count_handles = 1};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_RESET, &r));
    e.handle = h[0], e.flags = DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE;
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &e));
    close(e.fd);
    w.flags = 0, w.timeout_nsec = 0;
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &w));
    struct drm_syncobj_destroy d = {.handle = h[1]};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_DESTROY, &d));
    FAILS(ioctl(fd, DRM_IOCTL_SYNCOBJ_DESTROY, &d), EINVAL);
}

static int info(int fd, uint32_t query, uint32_t type, void *out, uint32_t size) {
    struct drm_amdgpu_info i = {.return_pointer = P(out), .return_size = size, .query = query};
    i.query_hw_ip.type = type;
    return ioctl(fd, DRM_IOCTL_AMDGPU_INFO, &i);
}

static uint32_t create(int fd, uint64_t size, uint64_t domains, uint64_t flags) {
    union drm_amdgpu_gem_create c = {.in = {size, 4096, domains, flags}};
    return ioctl(fd, DRM_IOCTL_AMDGPU_GEM_CREATE, &c) ? 0 : c.out.handle;
}

static int va(int fd, uint32_t bo, uint32_t op, uint32_t flags, uint64_t at, uint64_t off, uint64_t size) {
    struct drm_amdgpu_gem_va v = {.handle = bo, .operation = op, .flags = flags, .va_address = at, .offset_in_bo = off, .map_size = size};
    return ioctl(fd, DRM_IOCTL_AMDGPU_GEM_VA, &v);
}

static void *map(int fd, uint32_t bo, uint64_t size) {
    union drm_amdgpu_gem_mmap m = {.in = {.handle = bo}};
    if (ioctl(fd, DRM_IOCTL_AMDGPU_GEM_MMAP, &m)) return MAP_FAILED;
    return mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, m.out.addr_ptr);
}

static int close_bo(int fd, uint32_t h) {
    struct drm_gem_close c = {.handle = h};
    return ioctl(fd, DRM_IOCTL_GEM_CLOSE, &c);
}

static void amd(int fd) {
    const uint32_t RWX = AMDGPU_VM_PAGE_READABLE | AMDGPU_VM_PAGE_WRITEABLE | AMDGPU_VM_PAGE_EXECUTABLE;
    char name[16] = "";
    struct drm_version ver = {.name_len = 15, .name = name};
    CHECK(!ioctl(fd, DRM_IOCTL_VERSION, &ver) && ver.version_major == 3 && !strcmp(name, "amdgpu"));
    struct stat st;
    CHECK(!fstat(fd, &st) && st.st_rdev == makedev(226, 130));

    struct drm_amdgpu_info_device dev;
    memset(&dev, 0xaa, sizeof dev);
    CHECK(!info(fd, AMDGPU_INFO_DEV_INFO, 0, &dev, sizeof dev));
    CHECK(dev.device_id == 0x73bf && dev.family == AMDGPU_FAMILY_NV && dev.num_shader_engines == 4);
    CHECK(dev.cu_active_number == 80 && dev.cu_bitmap[3][1] == 0x3ff && dev.num_rb_pipes == 16);
    CHECK(dev.virtual_address_max == 1ull << 47 && dev.high_va_offset == 0xffff800000000000);
    CHECK(dev.wave_front_size == 32 && dev.num_cu_per_sh == 10 && dev.max_gs_waves_per_vgt == 32);
    CHECK(dev.vram_type == AMDGPU_VRAM_TYPE_GDDR6 && dev.vram_bit_width == 256);
    struct drm_amdgpu_info_hw_ip ip;
    CHECK(!info(fd, AMDGPU_INFO_HW_IP_INFO, AMDGPU_HW_IP_GFX, &ip, sizeof ip) && ip.available_rings == 1 && ip.hw_ip_version_major == 10);
    CHECK(!info(fd, AMDGPU_INFO_HW_IP_INFO, AMDGPU_HW_IP_DMA, &ip, sizeof ip) && !ip.available_rings);
    struct drm_amdgpu_memory_info mem;
    CHECK(!info(fd, AMDGPU_INFO_MEMORY, 0, &mem, sizeof mem) && mem.vram.total_heap_size == 16ull << 30 && mem.gtt.total_heap_size > 0);

    union drm_amdgpu_ctx c = {.in = {.op = AMDGPU_CTX_OP_ALLOC_CTX}};
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_CTX, &c));
    uint32_t ctx = c.out.alloc.ctx_id;
    c = (union drm_amdgpu_ctx){.in = {.op = AMDGPU_CTX_OP_ALLOC_CTX, .priority = AMDGPU_CTX_PRIORITY_HIGH}};
    FAILS(ioctl(fd, DRM_IOCTL_AMDGPU_CTX, &c), EACCES);
    c = (union drm_amdgpu_ctx){.in = {.op = AMDGPU_CTX_OP_QUERY_STATE2, .ctx_id = ctx}};
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_CTX, &c) && !c.out.state.flags);

    /* Buffers: the computer's memory is mapped, hidden video memory not. */
    uint32_t bo = create(fd, 16 * 4096, AMDGPU_GEM_DOMAIN_GTT, 0);
    uint32_t hidden = create(fd, 5000, AMDGPU_GEM_DOMAIN_VRAM, AMDGPU_GEM_CREATE_NO_CPU_ACCESS);
    uint32_t fence = create(fd, 4096, AMDGPU_GEM_DOMAIN_GTT, 0);
    CHECK(bo && hidden && fence);
    uint32_t *p = map(fd, bo, 16 * 4096);
    CHECK(p != MAP_FAILED && !p[0] && !p[16 * 1024 - 1]);
    p[5000] = 0x12345678;
    volatile uint64_t *user = map(fd, fence, 4096);
    CHECK(user != MAP_FAILED);
    FAILS(map(fd, hidden, 4096) == MAP_FAILED ? -1 : 0, EPERM);
    uint64_t used = 0;
    CHECK(!info(fd, AMDGPU_INFO_VRAM_USAGE, 0, &used, 8) && used == 8192);
    struct drm_amdgpu_gem_create_in ci;
    struct drm_amdgpu_gem_op op = {.handle = hidden, .op = AMDGPU_GEM_OP_GET_GEM_CREATE_INFO, .value = P(&ci)};
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_GEM_OP, &op) && ci.bo_size == 8192 && ci.domains == AMDGPU_GEM_DOMAIN_VRAM);

    /* The address space, also in its upper half. */
    const uint64_t at = 0x100000000, high = 0xffff800000100000;
    CHECK(!va(fd, bo, AMDGPU_VA_OP_MAP, RWX, at, 0, 16 * 4096));
    FAILS(va(fd, hidden, AMDGPU_VA_OP_MAP, RWX, at + 15 * 4096, 0, 8192), EINVAL);
    FAILS(va(fd, bo, AMDGPU_VA_OP_MAP, RWX, 0x1000, 0, 4096), EINVAL);
    FAILS(va(fd, bo, AMDGPU_VA_OP_MAP, RWX, 1ull << 47, 0, 4096), EINVAL);
    FAILS(va(fd, bo, AMDGPU_VA_OP_MAP, RWX, at << 1, 4096, 16 * 4096), EINVAL);
    FAILS(va(fd, 999, AMDGPU_VA_OP_MAP, RWX, at << 1, 0, 4096), ENOENT);
    CHECK(!va(fd, hidden, AMDGPU_VA_OP_MAP, RWX, high, 0, 8192));
    CHECK(!va(fd, 0, AMDGPU_VA_OP_MAP, AMDGPU_VM_PAGE_PRT, at << 2, 0, 1 << 30));
    /* A hole in the middle splits the range: each side is there still. */
    CHECK(!va(fd, hidden, AMDGPU_VA_OP_REPLACE, RWX, at + 4 * 4096, 0, 8192));
    FAILS(va(fd, bo, AMDGPU_VA_OP_UNMAP, 0, at + 4 * 4096, 0, 0), ENOENT);
    CHECK(!va(fd, bo, AMDGPU_VA_OP_UNMAP, 0, at + 6 * 4096, 0, 0));
    CHECK(!va(fd, bo, AMDGPU_VA_OP_UNMAP, 0, at, 0, 0));
    CHECK(!va(fd, 0, AMDGPU_VA_OP_CLEAR, 0, at, 0, 16 * 4096));
    CHECK(!va(fd, bo, AMDGPU_VA_OP_MAP, RWX, at, 0, 16 * 4096));

    /* Submissions: numbers, user fence, sync objects, lists of buffers. */
    struct drm_syncobj_create so = {0};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &so));
    struct drm_amdgpu_bo_list_entry list[2] = {{bo, 0}, {hidden, 0}};
    struct drm_amdgpu_cs_chunk_ib ib = {.va_start = at, .ib_bytes = 64};
    struct drm_amdgpu_cs_chunk_fence uf = {.handle = fence, .offset = 16};
    struct drm_amdgpu_bo_list_in bl = {.operation = ~0u, .list_handle = ~0u, .bo_number = 2, .bo_info_size = 8, .bo_info_ptr = P(list)};
    struct drm_amdgpu_cs_chunk_sem sem = {so.handle};
    struct drm_amdgpu_cs_chunk ch[4] = {
        {AMDGPU_CHUNK_ID_IB, sizeof ib / 4, P(&ib)},
        {AMDGPU_CHUNK_ID_FENCE, sizeof uf / 4, P(&uf)},
        {AMDGPU_CHUNK_ID_BO_HANDLES, sizeof bl / 4, P(&bl)},
        {AMDGPU_CHUNK_ID_SYNCOBJ_OUT, 1, P(&sem)},
    };
    uint64_t ptrs[4] = {P(&ch[0]), P(&ch[1]), P(&ch[2]), P(&ch[3])};
    for (uint64_t i = 1; i <= 3; i++) {
        union drm_amdgpu_cs cs = {.in = {.ctx_id = ctx, .num_chunks = 4, .chunks = P(ptrs)}};
        CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_CS, &cs) && cs.out.handle == i);
        union drm_amdgpu_wait_cs w = {.in = {.handle = i, .timeout = ~0ull, .ctx_id = ctx}};
        CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_WAIT_CS, &w) && !w.out.status);
        CHECK(user[2] == i);
    }
    union drm_amdgpu_wait_cs w = {.in = {.handle = 4, .ctx_id = ctx}};
    FAILS(ioctl(fd, DRM_IOCTL_AMDGPU_WAIT_CS, &w), EINVAL);
    struct drm_syncobj_wait sw = {.handles = P(&so.handle), .count_handles = 1};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &sw));
    ib.ip_type = AMDGPU_HW_IP_COMPUTE;
    union drm_amdgpu_cs cs = {.in = {.ctx_id = ctx, .num_chunks = 1, .chunks = P(ptrs)}};
    FAILS(ioctl(fd, DRM_IOCTL_AMDGPU_CS, &cs), EINVAL);
    struct drm_amdgpu_fence fe[2] = {{.ctx_id = ctx, .seq_no = 1}, {.ctx_id = ctx, .seq_no = 3}};
    union drm_amdgpu_wait_fences wf = {.in = {.fences = P(fe), .fence_count = 2, .wait_all = 1}};
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_WAIT_FENCES, &wf) && wf.out.status == 1);
    union drm_amdgpu_fence_to_handle fh = {.in = {.fence = fe[1], .what = AMDGPU_FENCE_TO_HANDLE_GET_SYNC_FILE_FD}};
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_FENCE_TO_HANDLE, &fh) && !close(fh.out.handle));
    union drm_amdgpu_gem_wait_idle wi = {.in = {.handle = bo}};
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_GEM_WAIT_IDLE, &wi) && !wi.out.status);

    /* Another file gets the buffer, with its layout, by descriptor. */
    struct drm_amdgpu_gem_metadata md = {.handle = bo, .op = AMDGPU_GEM_METADATA_OP_SET_METADATA, .data = {.tiling_info = 0x1b, .data_size_bytes = 256}};
    md.data.data[63] = 0xabcd;
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_GEM_METADATA, &md));
    struct drm_prime_handle ph = {.handle = bo, .flags = DRM_CLOEXEC | DRM_RDWR};
    CHECK(!ioctl(fd, DRM_IOCTL_PRIME_HANDLE_TO_FD, &ph));
    int other = open("/dev/dri/renderD130", O_RDWR | O_CLOEXEC);
    CHECK(other >= 0 && !ioctl(other, DRM_IOCTL_PRIME_FD_TO_HANDLE, &ph));
    memset(&md, 0, sizeof md);
    md.handle = ph.handle, md.op = AMDGPU_GEM_METADATA_OP_GET_METADATA;
    CHECK(!ioctl(other, DRM_IOCTL_AMDGPU_GEM_METADATA, &md) && md.data.tiling_info == 0x1b && md.data.data[63] == 0xabcd);
    uint32_t *q = map(other, ph.handle, 16 * 4096);
    CHECK(q != MAP_FAILED && q[5000] == 0x12345678);
    close(ph.fd);
    close(other);
    CHECK(q[5000] == 0x12345678);

    /* A closed buffer that is mapped still counts; then no more. */
    CHECK(!close_bo(fd, hidden));
    CHECK(!info(fd, AMDGPU_INFO_VRAM_USAGE, 0, &used, 8) && used == 8192);
    CHECK(!va(fd, 0, AMDGPU_VA_OP_CLEAR, 0, high, 0, 8192));
    CHECK(!info(fd, AMDGPU_INFO_VRAM_USAGE, 0, &used, 8) && used == 0);

    /* A buffer of this program's pages. */
    void *own = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    struct drm_amdgpu_gem_userptr up = {.addr = P(own), .size = 8192, .flags = AMDGPU_GEM_USERPTR_ANONONLY | AMDGPU_GEM_USERPTR_REGISTER};
    CHECK(!ioctl(fd, DRM_IOCTL_AMDGPU_GEM_USERPTR, &up) && !va(fd, up.handle, AMDGPU_VA_OP_MAP, RWX, high, 0, 8192));
}

/* The Intel driver's buffers and an empty batch. */
static void intel(int fd) {
    struct drm_i915_gem_create c = {.size = 4096};
    CHECK(!ioctl(fd, DRM_IOCTL_I915_GEM_CREATE, &c) && c.handle);
    struct drm_i915_gem_mmap_offset m = {.handle = c.handle, .flags = I915_MMAP_OFFSET_WB};
    CHECK(!ioctl(fd, DRM_IOCTL_I915_GEM_MMAP_OFFSET, &m));
    uint32_t *p = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, m.offset);
    CHECK(p != MAP_FAILED && !p[0]);
    struct drm_i915_gem_exec_object2 o = {.handle = c.handle, .offset = 0x100000, .flags = EXEC_OBJECT_PINNED};
    struct drm_i915_gem_execbuffer2 e = {.buffers_ptr = P(&o), .buffer_count = 1, .batch_len = 8, .flags = I915_EXEC_RENDER};
    CHECK(!ioctl(fd, DRM_IOCTL_I915_GEM_EXECBUFFER2, &e));
    struct drm_i915_gem_wait w = {.bo_handle = c.handle, .timeout_ns = -1};
    CHECK(!ioctl(fd, DRM_IOCTL_I915_GEM_WAIT, &w));
    /* A point of a timeline sync object, signaled by a batch. */
    struct drm_syncobj_create so = {0};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &so));
    struct drm_i915_gem_exec_fence sf = {so.handle, I915_EXEC_FENCE_SIGNAL};
    uint64_t point = 9, value = 0;
    struct drm_i915_gem_execbuffer_ext_timeline_fences tl = {.base.name = DRM_I915_GEM_EXECBUFFER_EXT_TIMELINE_FENCES, .fence_count = 1, .handles_ptr = P(&sf), .values_ptr = P(&point)};
    e.flags |= I915_EXEC_USE_EXTENSIONS, e.cliprects_ptr = P(&tl);
    CHECK(!ioctl(fd, DRM_IOCTL_I915_GEM_EXECBUFFER2, &e));
    struct drm_syncobj_timeline_wait tw = {.handles = P(&so.handle), .points = P(&point), .count_handles = 1};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &tw));
    struct drm_syncobj_timeline_array ta = {.handles = P(&so.handle), .points = P(&value), .count_handles = 1};
    CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_QUERY, &ta) && value == 9);
    /* The same open file, or another (kcmp). */
    int twin = dup(fd), other = open("/dev/dri/renderD129", O_RDWR);
    CHECK(syscall(SYS_kcmp, getpid(), getpid(), 0, fd, twin) == 0);
    CHECK(syscall(SYS_kcmp, getpid(), getpid(), 0, fd, other) > 0);
    close(twin);
    close(other);
    CHECK(!close_bo(fd, c.handle));
    FAILS(close_bo(fd, c.handle), EINVAL);
}

int main(void) {
    int fd = open("/dev/dri/renderD130", O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    amd(fd);
    syncobjs(fd);
    close(fd);
    finish("amdgpu");
    fd = open("/dev/dri/renderD129", O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    intel(fd);
    syncobjs(fd);
    close(fd);
    finish("i915");
    return 0;
}
