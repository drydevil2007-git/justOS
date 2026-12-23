#!/bin/sh
# A laptop's I2C touchpad without one: boots the image with QEMU's edu
# device, which the test driver i2csim turns into an I2C bus with a
# simulated precision touchpad. Checks that i2chid takes it (descriptor,
# reset, touchpad mode, its polling thread) and that the four gestures it
# plays reach the kernel: the pointer 10 mm to the right, two fingers down
# (four notches up), two fingers to the left (four columns to the right),
# a tap (the button is up again after it).
#
# The I2C controller's own driver (i2cdw) is not in this: it needs a real
# laptop (its logic is tested with cargo test -p justi2c).
#
# Usage: scripts/test-touchpad.sh <image>    (VERBOSE=1 prints the session)
set -u
IMAGE=${1:?usage: test-touchpad.sh <image>}
HERE=$(dirname "$0")
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cat > "$WORK/tp.txt" <<'EOT'
@sleep 15
kbd
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-90} "$HERE/test.sh" "$IMAGE" "$WORK/tp.txt" -vga none -device edu > "$WORK/out.txt" 2>&1
STATUS=$?
missing=
check() {
    grep -q -- "$1" "$WORK/out.txt" || missing="$missing
  [no \"$1\"]"
}
check "SIMTP01 04f3:3195: touchpad of 30 x 20 mm"
check "i2csim: touchpad mode set"
check "i2csim: the last gesture is over"
# To the right only; -4 notches, 4 columns; no button held.
grep -Eq "mouse:  moved [1-9][0-9]*, 0  wheel -4  buttons 000  sideways 4" "$WORK/out.txt" || missing="$missing
  [the gestures came out wrong: $(grep 'mouse:' "$WORK/out.txt" | tr '\n' ';')]"
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    touchpad (simulated I2C: probe, touchpad mode, pointer, scroll both ways, tap)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  touchpad:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
