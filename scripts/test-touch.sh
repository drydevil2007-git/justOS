#!/bin/sh
# USB touch screens without one: boots the image with scripts/touchemu.py,
# a HID multitouch screen on QEMU's USB through usbredir. Checks that
# usbhid reads its report descriptor (report ids, two fingers, contact
# count, feature reports), that a finger held down moves the pointer to
# where it is and holds the left button (also while a second finger
# joins), and that lifting it lets the button go.
#
# Usage: scripts/test-touch.sh <image>
# VERBOSE=1 prints the session and the emulator's log.
set -u
IMAGE=${1:?usage: test-touch.sh <image>}
HERE=$(dirname "$0")
WORK=$(mktemp -d)
EMU=
trap '[ -n "$EMU" ] && kill $EMU 2>/dev/null; rm -rf "$WORK"' EXIT
SOCK=$WORK/touch.sock

python3 "$HERE/touchemu.py" --socket "$SOCK" > "$WORK/emu.log" 2>&1 &
EMU=$!
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -S "$SOCK" ] && break
    sleep 0.5
done
[ -S "$SOCK" ] || { echo "the emulator did not start:"; cat "$WORK/emu.log"; exit 2; }

cat > "$WORK/touch.txt" <<'EOT'
@sleep 20
pointer
@sleep 35
pointer
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-150} "$HERE/test.sh" "$IMAGE" "$WORK/touch.txt" -vga none \
    -device qemu-xhci,id=u -chardev socket,id=tc,path="$SOCK" -device usb-redir,chardev=tc,bus=u.0 > "$WORK/out.txt" 2>&1
STATUS=$?
cat "$WORK/emu.log" >> "$WORK/out.txt"

missing=
check() {
    grep -q -- "$1" "$WORK/out.txt" || missing="$missing
  [no \"$1\"]"
}
check "touchemu: device connected: 1d6b:0103"
check "usbhid: touch screen ready"
check "touchemu: report descriptor read"
check "touchemu: the host reads the touch reports"
check "touchemu: second finger down"
check "touchemu: finger up"
# Down at a quarter across and three quarters down, then lifted.
if ! python3 -I - "$WORK/out.txt" <<'PY'
import re, sys
lines = re.findall(r"pointer: (-?\d+) (-?\d+) of (\d+)x(\d+), buttons (\d+), (\w+)", open(sys.argv[1], errors="replace").read())
if len(lines) < 2:
    sys.exit(1)
x, y, w, h, b, how = lines[0]
down = abs(int(x) / int(w) - 1024 / 4096) < 0.01 and abs(int(y) / int(h) - 3072 / 4096) < 0.01 and b == "1" and how == "touch"
x2, y2, w2, h2, b2, how2 = lines[1]
up = b2 == "0" and how2 == "touch" and (x2, y2) == (x, y)
sys.exit(0 if down and up else 1)
PY
then
    missing="$missing
  [the pointer is wrong: $(grep -o 'pointer: .*' "$WORK/out.txt" | tr '\n' ';')]"
fi
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    touch screen (emulated USB multitouch: finger down, second finger, lift)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  touch screen:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
