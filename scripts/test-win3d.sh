#!/bin/sh
# By hand, not in the suites (it needs the 5 GiB image with Wine and takes
# about 8 minutes, most of them Wine preparing its C: drive): Windows
# programs draw in 3D, with the processor (Mesa's llvmpipe and lavapipe).
#
# A Windows program (scripts/compat/d3dtest.c) opens a 256x256 window and
# draws a triangle (e0a020) on a blue ground (2080c0) four ways: OpenGL
# (WGL, through winewayland.drv's EGL), Direct3D 9 and Direct3D 11
# (through wined3d, on OpenGL) and Direct3D 12 (a cleared square, through
# vkd3d, on Vulkan); and lists the Vulkan devices. Checks: each mode read
# back the right colours from what it drew (the middle and a corner), and
# the screenshot taken while it runs has the same colours in a justOS
# window, where the program's corner is; and, when this machine has AVX2,
# that llvmpipe uses it (256 bits).
#
# The GUI is driven with scripts/gui-shots.py (through the setup, then the
# programs started from the serial console), on a copy of the image.
#
# Usage: scripts/test-win3d.sh [image]     (default build/justos.img).
# SHOTS=<folder> keeps the screenshots and the log (else build/win3d-test);
# VERBOSE=1 prints the log.
set -u
cd "$(dirname "$0")/.."
IMG=${1:-build/justos.img}
J=tools/target/release/justtool
OUT=${SHOTS:-build/win3d-test}
# KVM where there is one (the timings assume it); else emulation, slower.
ACCEL="-cpu max"; [ -w /dev/kvm ] && ACCEL="-enable-kvm -cpu host"
mkdir -p build/tmp
export TMPDIR=$PWD/build/tmp
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
rm -rf "$OUT"
mkdir -p "$OUT"

x86_64-w64-mingw32-gcc -O2 -o "$WORK/d3dtest.exe" scripts/compat/d3dtest.c -ld3d9 -ld3d11 -ldxgi -lopengl32 -lgdi32 -luuid || exit 2
cp --sparse=always "$IMG" "$WORK/w.img"
$J fs "$WORK/w.img" mkdir /home/wt >/dev/null 2>&1
$J fs "$WORK/w.img" put "$WORK/d3dtest.exe" /home/wt/d3dtest.exe >/dev/null || exit 2

# The setup (as in scripts/gui/tour.txt); C: is made first without windows
# (as justOS's preparation does), then each mode runs 20 s and is
# photographed in the middle of it. Wine's console moves the cursor
# instead of writing spaces: the lines are awaited without them.
{
    cat <<'EOT'
wait 10
key ret
wait 1
key ret
wait 1
key ret
wait 3
key ret
wait 1
type Arc
key ret
wait 1
key ret
wait 1
key ret
wait 1
key ret
wait 1
key ret
wait 1
key ret
wait 1
key ret
wait 1.5
key ret
wait 4
serial export WAYLAND_DISPLAY=
serial export XDG_RUNTIME_DIR=
serial export WINEDEBUG=-all
serial cd sys:/usr/lib/wine
serial ./wine64 wineboot --init
wait 150
serial export WAYLAND_DISPLAY=wayland-0
serial export XDG_RUNTIME_DIR=/home/tmp
serial export WINEDEBUG=err+all,fixme-all
serial ./wine64 /home/wt/d3dtest.exe vulkan
until 60 d3dtest:vulkan
EOT
    for mode in gl d3d9 d3d11 d3d12; do
        cat <<EOT
serial ./wine64 /home/wt/d3dtest.exe $mode 20
until 60 d3dtest:${mode}center=
wait 5
shot $mode
until 60 d3dtest:${mode}frames
wait 2
EOT
    done
} > "$WORK/steps.txt"

flock /tmp/justos-qemu.lock timeout 1500 python3 scripts/gui-shots.py "$WORK/w.img" "$WORK/steps.txt" "$OUT" \
    -m 3G -smp 4 $ACCEL > "$WORK/shots.txt" 2>&1
rm -f "$WORK/w.img"
# Wine's console puts cursor codes between the characters, and moves the
# cursor instead of writing spaces: the program's lines are matched
# without any.
sed 's/\x1b\[[0-9;?]*[A-Za-z]//g' "$OUT/serial.log" | tr -d '\r' > "$OUT/clean.log"
tr -d ' ' < "$OUT/clean.log" > "$WORK/prog.txt"
[ "${VERBOSE:-0}" = 1 ] && cat "$OUT/clean.log"

# Where the program's window is in a screenshot: the first pixel of its
# blue (its corner, top to bottom, left to right), then the colour inside
# what was drawn away from the middle, where the pointer may be (inside the
# triangle, low and to the left; inside Direct3D 12's square, up and to the
# left), and at the far corner.
cat > "$WORK/look.py" <<'EOT'
import struct, sys, zlib
d = open(sys.argv[1], "rb").read()
w, h = struct.unpack(">II", d[16:24])
at, idat = 8, b""
while at < len(d):
    n, kind = struct.unpack(">I4s", d[at:at + 8])
    if kind == b"IDAT":
        idat += d[at + 8:at + 8 + n]
    at += 12 + n
raw = zlib.decompress(idat)
px = lambda x, y: raw[y * (w * 3 + 1) + 1 + x * 3:y * (w * 3 + 1) + 4 + x * 3].hex()
want = sys.argv[2]
dx, dy = int(sys.argv[3]), int(sys.argv[4])
for y in range(h):
    row = raw[y * (w * 3 + 1) + 1:(y + 1) * (w * 3 + 1)]
    for x in range(w):
        if row[x * 3:x * 3 + 3].hex() == want:
            ok = x + 255 < w and y + 255 < h
            print(f"{x} {y} {px(x + dx, y + dy) if ok else '-'} {px(x + 250, y + 250) if ok else '-'}")
            sys.exit(0)
print("none")
EOT

problems=
grep -a "^d3dtest:" "$WORK/prog.txt"
grep -q "^d3dtest:vulkandevicellvmpipe" "$WORK/prog.txt" || problems="$problems [no lavapipe Vulkan device]"
# The machine runs with -cpu host: with AVX2 there the kernel turns AVX on
# and llvmpipe draws 256 bits at a time.
if grep -qw avx2 /proc/cpuinfo && ! grep -q "^d3dtest:glrendererllvmpipe(LLVM[0-9.]*,256bits)" "$WORK/prog.txt"; then
    problems="$problems [llvmpipe not at 256 bits: $(grep -a "^d3dtest:glrenderer" "$WORK/prog.txt")]"
fi
for mode in gl d3d9 d3d11 d3d12; do
    if ! grep -q "^d3dtest:${mode}center=e0a020corner=2080c0" "$WORK/prog.txt"; then
        problems="$problems [$mode: $(grep -a "^d3dtest:$mode" "$WORK/prog.txt" | grep -v renderer | head -n 1)]"
        continue
    fi
    grep -q "^d3dtest:${mode}frames" "$WORK/prog.txt" || problems="$problems [$mode did not end]"
    if [ -f "$OUT/$mode.png" ]; then
        at="64 210"
        [ $mode = d3d12 ] && at="100 100"
        set -- $(python3 "$WORK/look.py" "$OUT/$mode.png" 2080c0 $at)
        echo "$mode on the screen: corner at ${1:-?},${2:-?}, drawn ${3:-?}, other corner ${4:-?}"
        { [ "${3:-}" = e0a020 ] && [ "${4:-}" = 2080c0 ]; } || problems="$problems [$mode: not on the screen]"
    else
        problems="$problems [$mode: no screenshot]"
    fi
done
if [ -z "$problems" ]; then
    echo "  ok    win3d"
else
    echo "  FAIL  win3d:$problems"
    grep -a -E "err:|page fault|unimplemented" "$OUT/clean.log" | tail -n 40
    exit 1
fi
