/* /dev/video0 as a Linux webcam program uses it (V4L2): the capabilities,
 * the formats and sizes, YUYV at the camera's size through mapped buffers
 * (REQBUFS, QUERYBUF, mmap, QBUF, STREAMON, poll, DQBUF), then BGR24 at
 * 320x240 through read(), as Wine's DirectShow capture filter (qcap) takes
 * them for Windows programs. Prints the colours in the middle of the four
 * stripes scripts/uvcemu.py draws, as "vt:" lines for scripts/test-cam.sh. */
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

static int clamp(int v) { return v < 0 ? 0 : v > 255 ? 255 : v; }

/* The RGB of pixel (x, y) of a YUYV picture (BT.601, limited range). */
static void yuyv_at(const unsigned char *p, int line, int x, int y, int rgb[3]) {
    const unsigned char *q = p + y * line + (x & ~1) * 2;
    int Y = (x & 1 ? q[2] : q[0]) - 16, U = q[1] - 128, V = q[3] - 128;
    rgb[0] = clamp((298 * Y + 409 * V + 128) >> 8);
    rgb[1] = clamp((298 * Y - 100 * U - 208 * V + 128) >> 8);
    rgb[2] = clamp((298 * Y + 516 * U + 128) >> 8);
}

static void stripes(const char *what, const unsigned char *p, int w, int h, int line, int yuyv) {
    printf("vt: %s %dx%d", what, w, h);
    for (int i = 0; i < 4; i++) {
        int x = w * (2 * i + 1) / 8, y = h / 2, c[3];
        if (yuyv)
            yuyv_at(p, line, x, y, c);
        else
            for (int k = 0; k < 3; k++) c[2 - k] = p[y * line + x * 3 + k];
        printf(" #%02x%02x%02x", c[0], c[1], c[2]);
    }
    printf("\n");
}

/* `vt unplug`: streams until the camera is pulled out: DQBUF must end with
 * ENODEV and poll with an error, not wait for ever. */
static int unplug(int fd) {
    int type = V4L2_BUF_TYPE_VIDEO_CAPTURE, n = 0;
    struct v4l2_requestbuffers rb = {.count = 3, .type = type, .memory = V4L2_MEMORY_MMAP};
    struct v4l2_buffer b = {.type = type, .memory = V4L2_MEMORY_MMAP};
    ioctl(fd, VIDIOC_REQBUFS, &rb);
    ioctl(fd, VIDIOC_STREAMON, &type);
    /* Nothing queued yet: "try again", as on Linux. */
    fcntl(fd, F_SETFL, O_RDWR | O_NONBLOCK);
    int r = ioctl(fd, VIDIOC_DQBUF, &b);
    printf("vt: nothing queued: DQBUF %d errno=%d\n", r, r ? errno : 0);
    fcntl(fd, F_SETFL, O_RDWR);
    for (b.index = 0; b.index < rb.count; b.index++) ioctl(fd, VIDIOC_QBUF, &b);
    while (ioctl(fd, VIDIOC_DQBUF, &b) == 0) {
        n++;
        ioctl(fd, VIDIOC_QBUF, &b);
    }
    int e = errno;
    struct pollfd p = {.fd = fd, .events = POLLIN};
    r = poll(&p, 1, 5000);
    printf("vt: unplugged after some=%d pictures: DQBUF errno=%d, poll %d error=%d\n", n > 0, e, r, !!(p.revents & (POLLERR | POLLHUP)));
    return 0;
}

int main(int argc, char **argv) {
    struct stat st;
    if (stat("/dev/video0", &st) != 0) {
        printf("vt: no /dev/video0 errno=%d\n", errno);
        return 1;
    }
    printf("vt: /dev/video0 char=%d major=%u\n", S_ISCHR(st.st_mode), major(st.st_rdev));
    int fd = open("/dev/video0", O_RDWR);
    if (fd < 0) {
        printf("vt: open failed errno=%d\n", errno);
        return 1;
    }
    if (argc > 1 && strcmp(argv[1], "unplug") == 0) return unplug(fd);
    struct v4l2_capability cap = {0};
    if (ioctl(fd, VIDIOC_QUERYCAP, &cap) != 0) {
        printf("vt: QUERYCAP failed errno=%d\n", errno);
        return 1;
    }
    printf("vt: card \"%s\" driver %s capture=%d streaming=%d\n", cap.card, cap.driver,
           !!(cap.device_caps & V4L2_CAP_VIDEO_CAPTURE), !!(cap.device_caps & V4L2_CAP_STREAMING));
    int formats = 0;
    for (;; formats++) {
        struct v4l2_fmtdesc d = {.index = formats, .type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
        if (ioctl(fd, VIDIOC_ENUM_FMT, &d) != 0) break;
    }
    int sizes = 0;
    for (;; sizes++) {
        struct v4l2_frmsizeenum s = {.index = sizes, .pixel_format = V4L2_PIX_FMT_YUYV};
        if (ioctl(fd, VIDIOC_ENUM_FRAMESIZES, &s) != 0) break;
    }
    struct v4l2_format f = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    ioctl(fd, VIDIOC_G_FMT, &f);
    printf("vt: %d formats, %d sizes, now %ux%u %.4s\n", formats, sizes, f.fmt.pix.width, f.fmt.pix.height,
           (char *)&f.fmt.pix.pixelformat);

    /* YUYV at the camera's size, through mapped buffers. */
    f.fmt.pix.pixelformat = V4L2_PIX_FMT_YUYV;
    if (ioctl(fd, VIDIOC_S_FMT, &f) != 0) {
        printf("vt: S_FMT failed errno=%d\n", errno);
        return 1;
    }
    int w = f.fmt.pix.width, h = f.fmt.pix.height, line = f.fmt.pix.bytesperline;
    struct v4l2_requestbuffers rb = {.count = 4, .type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_MMAP};
    if (ioctl(fd, VIDIOC_REQBUFS, &rb) != 0) {
        printf("vt: REQBUFS failed errno=%d\n", errno);
        return 1;
    }
    unsigned char *maps[16];
    for (unsigned i = 0; i < rb.count; i++) {
        struct v4l2_buffer b = {.index = i, .type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_MMAP};
        ioctl(fd, VIDIOC_QUERYBUF, &b);
        maps[i] = mmap(NULL, b.length, PROT_READ | PROT_WRITE, MAP_SHARED, fd, b.m.offset);
        if (maps[i] == MAP_FAILED) {
            printf("vt: mmap failed errno=%d\n", errno);
            return 1;
        }
        ioctl(fd, VIDIOC_QBUF, &b);
    }
    int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    if (ioctl(fd, VIDIOC_STREAMON, &type) != 0) {
        printf("vt: STREAMON failed errno=%d\n", errno);
        return 1;
    }
    int got = 0, polled = 0;
    unsigned last = 0;
    for (int n = 0; n < 5; n++) {
        struct pollfd p = {.fd = fd, .events = POLLIN};
        if (poll(&p, 1, 5000) == 1 && (p.revents & POLLIN)) polled++;
        struct v4l2_buffer b = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_MMAP};
        if (ioctl(fd, VIDIOC_DQBUF, &b) != 0) {
            printf("vt: DQBUF failed errno=%d\n", errno);
            break;
        }
        if (b.bytesused == (unsigned)(line * h)) got++;
        last = b.sequence;
        if (n == 4) stripes("yuyv", maps[b.index], w, h, line, 1);
        ioctl(fd, VIDIOC_QBUF, &b);
    }
    printf("vt: %d pictures of %d bytes (%d polled), sequence %u\n", got, line * h, polled, last);
    ioctl(fd, VIDIOC_STREAMOFF, &type);
    for (unsigned i = 0; i < rb.count; i++) munmap(maps[i], line * h);
    rb.count = 0;
    ioctl(fd, VIDIOC_REQBUFS, &rb);

    /* BGR24 at 320x240 (scaled), through read(). */
    f.fmt.pix.width = 320;
    f.fmt.pix.height = 240;
    f.fmt.pix.pixelformat = V4L2_PIX_FMT_BGR24;
    if (ioctl(fd, VIDIOC_S_FMT, &f) != 0) {
        printf("vt: S_FMT bgr failed errno=%d\n", errno);
        return 1;
    }
    static unsigned char pic[320 * 240 * 3];
    size_t have = 0;
    while (have < sizeof pic) {
        ssize_t n = read(fd, pic + have, sizeof pic - have);
        if (n <= 0) {
            printf("vt: read failed errno=%d\n", errno);
            return 1;
        }
        have += n;
    }
    stripes("bgr24", pic, f.fmt.pix.width, f.fmt.pix.height, f.fmt.pix.bytesperline, 0);
    close(fd);
    printf("vt: done\n");
    return 0;
}
