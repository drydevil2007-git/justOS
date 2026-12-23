#!/bin/sh
# USB Wi-Fi dongles that start as a driver CD: boots the image with
# scripts/cdemu.py, a Realtek dongle in its CD mode (0bda:1a2b) on QEMU's
# USB through usbredir. usbstorage must eject it at once instead of making
# it a disk, and the dongle must come back as Wi-Fi (0bda:c811).
#
# Usage: scripts/test-modeswitch.sh <image>
# VERBOSE=1 prints the session and the emulator's log.
set -u
IMAGE=${1:?usage: test-modeswitch.sh <image>}
HERE=$(dirname "$0")
WORK=$(mktemp -d)
EMU=
trap '[ -n "$EMU" ] && kill $EMU 2>/dev/null; rm -rf "$WORK"' EXIT
SOCK=$WORK/cd.sock

python3 "$HERE/cdemu.py" --socket "$SOCK" > "$WORK/emu.log" 2>&1 &
EMU=$!
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -S "$SOCK" ] && break
    sleep 0.5
done
[ -S "$SOCK" ] || { echo "the emulator did not start:"; cat "$WORK/emu.log"; exit 2; }

cat > "$WORK/cd.txt" <<'EOT'
@sleep 12
disks
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-90} "$HERE/test.sh" "$IMAGE" "$WORK/cd.txt" -vga none \
    -device qemu-xhci,id=u -chardev socket,id=cd,path="$SOCK" -device usb-redir,chardev=cd,bus=u.0 > "$WORK/out.txt" 2>&1
STATUS=$?
cat "$WORK/emu.log" >> "$WORK/out.txt"

missing=
check() {
    grep -q -- "$1" "$WORK/out.txt" || missing="$missing
  [no \"$1\"]"
}
check "cdemu: device connected: 0bda:1a2b as driver CD"
check "usbstorage: 0bda:1a2b is a Realtek Wi-Fi"
check "cdemu: start/stop unit: 0x02"
check "cdemu: ejected: switching to Wi-Fi"
check "cdemu: device connected: 0bda:c811 as Wi-Fi"
check "0bda:c811\|Realtek.*c811\|xhci: .*: Realtek DISK"
if grep -q "usbstorage: .*registered\|usbstorage: .*KiB\|usbstorage: .*MB" "$WORK/out.txt"; then
    missing="$missing
  [the driver CD became a disk]"
fi
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    USB Wi-Fi mode switch (emulated Realtek driver CD ejected, back as Wi-Fi)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  USB Wi-Fi mode switch:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
