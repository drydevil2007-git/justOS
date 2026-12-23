/* libatl_camera.so: the native side of android.hardware.Camera (atl/camera.patch)
 * on /dev/videoN through V4L2. Camera loads it with System.loadLibrary,
 * under the class loader that holds ATL's own library. Built without a libc
 * of its own: musl is already loaded in the process. */
#include <errno.h>
#include <fcntl.h>
#include <jni.h>
#include <stdint.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

/* The structures and requests of <linux/videodev2.h> it needs, for x86-64
 * (musl-gcc has no kernel headers). Pictures are read() in YU12 (I420). */
#define V4L2_PIX_FMT_YU12 0x32315559u
#define VIDIOC_S_FMT 0xc0d05605ul
#define VIDIOC_ENUM_FRAMESIZES 0xc02c564aul

struct v4l2_format_pix {
	uint32_t type, pad;
	uint32_t width, height, pixelformat, field, bytesperline, sizeimage;
	uint32_t colorspace, priv, flags, ycbcr_enc, quantization, xfer_func;
	uint8_t rest[200 - 48];
};

struct v4l2_frmsizeenum {
	uint32_t index, pixel_format, type;
	uint32_t width, height, step[4];
	uint32_t reserved[2];
};

_Static_assert(sizeof(struct v4l2_format_pix) == 208, "v4l2_format");
_Static_assert(sizeof(struct v4l2_frmsizeenum) == 44, "v4l2_frmsizeenum");

JNIEXPORT jint JNICALL Java_android_hardware_Camera_native_1open(JNIEnv *env, jclass cls, jint id)
{
	char path[] = "/dev/video0";
	if (id < 0 || id > 9)
		return -ENODEV;
	path[10] = '0' + id;
	int fd = open(path, O_RDWR | O_CLOEXEC);
	return fd < 0 ? -errno : fd;
}

JNIEXPORT void JNICALL Java_android_hardware_Camera_native_1close(JNIEnv *env, jclass cls, jint fd)
{
	close(fd);
}

/* The sizes offered in YU12, as width, height pairs. */
JNIEXPORT jintArray JNICALL Java_android_hardware_Camera_native_1sizes(JNIEnv *env, jclass cls, jint fd)
{
	jint out[64];
	int n = 0;
	for (uint32_t i = 0; n + 2 <= 64; i++) {
		struct v4l2_frmsizeenum e;
		memset(&e, 0, sizeof(e));
		e.index = i;
		e.pixel_format = V4L2_PIX_FMT_YU12;
		if (ioctl(fd, VIDIOC_ENUM_FRAMESIZES, &e) < 0 || e.type != 1 /* discrete */)
			break;
		out[n++] = e.width;
		out[n++] = e.height;
	}
	jintArray a = (*env)->NewIntArray(env, n);
	if (a)
		(*env)->SetIntArrayRegion(env, a, 0, n, out);
	return a;
}

/* YU12 at about this size: (width << 16) | height as the camera set it. */
JNIEXPORT jint JNICALL Java_android_hardware_Camera_native_1format(JNIEnv *env, jclass cls, jint fd, jint width, jint height)
{
	struct v4l2_format_pix f;
	memset(&f, 0, sizeof(f));
	f.type = 1; /* V4L2_BUF_TYPE_VIDEO_CAPTURE */
	f.width = width;
	f.height = height;
	f.pixelformat = V4L2_PIX_FMT_YU12;
	f.field = 1; /* V4L2_FIELD_NONE */
	if (ioctl(fd, VIDIOC_S_FMT, &f) < 0)
		return -errno;
	if (f.pixelformat != V4L2_PIX_FMT_YU12 || f.width > 0x7fff || f.height > 0xffff)
		return -EINVAL;
	return (jint)(f.width << 16 | f.height);
}

static inline int clamp255(int v)
{
	return v < 0 ? 0 : v > 255 ? 255 : v;
}

/* The next picture: `frame` (width * height * 3 / 2) as NV21, `argb`
 * (width * height) in Android's ARGB order. The YU12 picture is read
 * into `frame`; its U and V planes wait in the second half of `argb`
 * while they are interleaved, which the colours overwrite only after. */
JNIEXPORT jint JNICALL Java_android_hardware_Camera_native_1read(JNIEnv *env, jclass cls, jint fd, jbyteArray frame, jintArray argb, jint width, jint height)
{
	size_t area = (size_t)width * height, size = area * 3 / 2;
	if (width <= 0 || height <= 0 || (width | height) & 1
	    || (size_t)(*env)->GetArrayLength(env, frame) < size || (size_t)(*env)->GetArrayLength(env, argb) < area)
		return -EINVAL;
	jbyte *bytes = (*env)->GetByteArrayElements(env, frame, NULL);
	if (!bytes)
		return -ENOMEM;
	uint8_t *p = (uint8_t *)bytes;
	size_t got = 0;
	while (got < size) {
		ssize_t n = read(fd, p + got, size - got);
		if (n < 0 && errno == EINTR)
			continue;
		if (n <= 0) {
			int e = n < 0 ? errno : EIO;
			(*env)->ReleaseByteArrayElements(env, frame, bytes, JNI_ABORT);
			return -e;
		}
		got += n;
	}
	jint *px = (*env)->GetIntArrayElements(env, argb, NULL);
	if (!px) {
		(*env)->ReleaseByteArrayElements(env, frame, bytes, JNI_ABORT);
		return -ENOMEM;
	}
	uint8_t *uv = (uint8_t *)px + area * 2;
	memcpy(uv, p + area, area / 2);
	const uint8_t *u = uv, *v = uv + area / 4;
	uint8_t *vu = p + area;
	for (size_t i = 0; i < area / 4; i++) {
		vu[2 * i] = v[i];
		vu[2 * i + 1] = u[i];
	}
	/* BT.601, limited range, as cameras send it. */
	for (int y = 0; y < height; y++) {
		const uint8_t *row = p + (size_t)y * width, *c = vu + (size_t)(y / 2) * width;
		jint *out = px + (size_t)y * width;
		for (int x = 0; x < width; x++) {
			int Y = row[x] - 16, V = c[x & ~1] - 128, U = c[(x & ~1) + 1] - 128;
			int r = clamp255((298 * Y + 409 * V + 128) >> 8);
			int g = clamp255((298 * Y - 100 * U - 208 * V + 128) >> 8);
			int b = clamp255((298 * Y + 516 * U + 128) >> 8);
			out[x] = (jint)(0xff000000u | (uint32_t)r << 16 | (uint32_t)g << 8 | (uint32_t)b);
		}
	}
	(*env)->ReleaseIntArrayElements(env, argb, px, 0);
	(*env)->ReleaseByteArrayElements(env, frame, bytes, 0);
	return 0;
}
