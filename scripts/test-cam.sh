#!/bin/sh
# USB webcams without a webcam: boots the image with scripts/uvcemu.py, a
# UVC camera on QEMU's USB through usbredir. Checks that the uvc driver
# reads it, that "camera grab" starts it (probe, commit, alternate 1, the
# isochronous stream), that a whole 160 x 120 YUY2 picture comes through
# and is converted right (red, green, blue and white stripes), and that the
# camera is stopped again once nobody watches it.
#
# With "mjpeg-bulk" the camera sends Motion JPEG over a bulk endpoint
# instead: the stream starts at commit and stops with a clear halt, and the
# pictures go through the kernel's JPEG decoder.
#
# With "v4l2" a Linux program (scripts/linux/v4l2-test.c, built here with
# gcc) takes the pictures from /dev/video0: first refused the camera (denied
# with `perms`), then, allowed, YUYV through mapped buffers and BGR24 at
# 320x240 through read() (as Wine's qcap reads it for Windows programs),
# both with the four stripes; last, the camera is pulled out while a program
# streams (DQBUF ends with ENODEV).
#
# Usage: scripts/test-cam.sh <image> [mjpeg-bulk|v4l2]
# VERBOSE=1 prints the session and the emulator's log.
set -u
IMAGE=${1:?usage: test-cam.sh <image> [mjpeg-bulk|v4l2]}
MODE=${2:-}
EMUARGS=
[ "$MODE" = mjpeg-bulk ] && EMUARGS="--mjpeg --bulk"
[ "$MODE" = v4l2 ] && EMUARGS="--unplug 2"
HERE=$(dirname "$0")
WORK=$(mktemp -d)
EMU=
trap '[ -n "$EMU" ] && kill $EMU 2>/dev/null; rm -rf "$WORK"' EXIT
SOCK=$WORK/cam.sock

python3 "$HERE/uvcemu.py" --socket "$SOCK" $EMUARGS > "$WORK/emu.log" 2>&1 &
EMU=$!
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -S "$SOCK" ] && break
    sleep 0.5
done
[ -S "$SOCK" ] || { echo "the emulator did not start:"; cat "$WORK/emu.log"; exit 2; }

if [ "$MODE" = v4l2 ]; then
    JUSTTOOL=${JUSTTOOL:-$HERE/../tools/target/release/justtool}
    gcc -static -O2 -o "$WORK/vt" "$HERE/linux/v4l2-test.c" || { echo "  skip  webcam (v4l2): gcc failed"; exit 0; }
    cp --sparse=always "$IMAGE" "$WORK/justos.img" || exit 2
    "$JUSTTOOL" fs "$WORK/justos.img" mkdir /home/lt >/dev/null 2>&1
    "$JUSTTOOL" fs "$WORK/justos.img" put "$WORK/vt" /home/lt/vt >/dev/null || exit 2
    IMAGE=$WORK/justos.img
    cat > "$WORK/cam.txt" <<'EOT'
@sleep 15
perms deny linux.vt camera
cd sys:/home/lt
./vt
@sleep 3
perms allow linux.vt camera
./vt
@sleep 15
./vt unplug
@sleep 15
shutdown
EOT
else
    cat > "$WORK/cam.txt" <<'EOT'
@sleep 15
camera
camera grab 1
@sleep 12
shutdown
EOT
fi
QEMU_TIMEOUT=${QEMU_TIMEOUT:-150} "$HERE/test.sh" "$IMAGE" "$WORK/cam.txt" -vga none \
    -device qemu-xhci,id=u -chardev socket,id=camc,path="$SOCK" -device usb-redir,chardev=camc,bus=u.0 > "$WORK/out.txt" 2>&1
STATUS=$?
cat "$WORK/emu.log" >> "$WORK/out.txt"

missing=
check() {
    grep -q -- "$1" "$WORK/out.txt" || missing="$missing
  [no \"$1\"]"
}
check "uvcemu: device connected: 1d6b:0102"
[ "$MODE" = v4l2 ] || check "1 Webcam Emu"
check "uvcemu: commit: format 1, frame 1, interval 400000 (right)"
if [ "$MODE" = v4l2 ]; then
    check "vt: open failed errno=13"
    check "vt: /dev/video0 char=1 major=81"
    check "vt: card \"Webcam Emu\" driver justos capture=1 streaming=1"
    check "vt: 4 formats, 5 sizes, now 160x120 YUYV"
    check "vt: 5 pictures of 38400 bytes (5 polled)"
    check "vt: done"
    check "vt: nothing queued: DQBUF -1 errno=11"
    check "vt: unplugged after some=1 pictures: DQBUF errno=19, poll 1 error=1"
    check "uvcemu: alternate 0 (no bandwidth)"
    WHAT="a Linux program on /dev/video0: refused, mapped buffers, read(), unplugged"
elif [ "$MODE" = mjpeg-bulk ]; then
    check "camera 1: UVC 1.10, formats \[Mjpeg\], bulk endpoint 0x82"
    check "streaming 160x120 (Mjpeg) over bulk endpoint 0x82"
    check "uvcemu: bulk stream started"
    check "uvcemu: bulk stream stopped (clear halt)"
    WHAT="Motion JPEG over bulk: commit, stream, picture, clear halt"
else
    check "camera 1: UVC 1.10, formats \[Yuy2\]"
    check "uvcemu: alternate 1 (the isochronous endpoint)"
    check "streaming 160x120 (Yuy2) on alternate 1"
    check "uvcemu: isochronous stream started"
    check "uvcemu: alternate 0 (no bandwidth)"
    WHAT="probe, commit, isochronous stream, picture"
fi
# The four stripes: red, green, blue and white, give or take the rounding.
stripes() {
    LINE=$(grep -o "$1 #[0-9a-f]* #[0-9a-f]* #[0-9a-f]* #[0-9a-f]*" "$WORK/out.txt" | head -1)
    if [ -z "$LINE" ]; then
        missing="$missing
  [no picture: $1]"
    elif ! python3 -I -c '
import sys
want = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)]
got = [tuple(int(c[i:i + 2], 16) for i in (1, 3, 5)) for c in sys.argv[1].split()[-4:]]
sys.exit(0 if all(abs(a - b) <= 24 for g, w in zip(got, want) for a, b in zip(g, w)) else 1)
' "$LINE"; then
        missing="$missing
  [colours wrong: $LINE]"
    fi
}
if [ "$MODE" = v4l2 ]; then
    stripes "vt: yuyv 160x120"
    stripes "vt: bgr24 320x240"
else
    stripes "camera 1: 160x120,"
fi
grep -q "WRONG" "$WORK/out.txt" && missing="$missing
  [the emulator saw something wrong]"
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    webcam (emulated UVC camera: $WHAT)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  webcam${MODE:+ ($MODE)}:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
