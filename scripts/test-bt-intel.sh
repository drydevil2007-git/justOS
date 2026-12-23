#!/bin/sh
# Intel Bluetooth firmware loading without Intel hardware: boots the image
# with scripts/btemu.py as an Intel AX210 (8087:0032) that starts in its
# bootloader. Checks that btusb reads the TLV version, picks
# intel/ibt-0041-0041.sfi, sends it with secure send on the bulk endpoint
# (the emulator compares every header and the command buffer with the
# file), boots it with the file's boot address, applies the DDC settings
# and hands the controller to the kernel, which then finds the emulated
# devices. With ax201 or ax200 it is that older chip: the old version
# answer, Read Boot Params, a file without ECDSA header. With refuse the
# first download fails: btusb resets the chip, which comes back as a new
# device, and the second try works.
#
# This proves the driver against an emulation written from Linux's btintel:
# the real chip can only be confirmed on real hardware.
#
# Usage: scripts/test-bt-intel.sh <image> [ax210|ax201|ax200|refuse]
# VERBOSE=1 prints the session and the emulator's log.
set -u
IMAGE=${1:?usage: test-bt-intel.sh <image> [ax210|ax201|ax200|refuse]}
MODE=${2:-ax210}
REFUSE=
case $MODE in
    ax210) FILE=ibt-0041-0041 PID=0032 NAME="Wi-Fi 6E AX210/AX211" ;;
    ax201) FILE=ibt-19-0-4 PID=0026 NAME="Wi-Fi 6 AX201" ;;
    ax200) FILE=ibt-20-1-3 PID=0029 NAME="Wi-Fi 6 AX200" ;;
    refuse) FILE=ibt-20-1-3 PID=0029 NAME="Wi-Fi 6 AX200" REFUSE=--intel-refuse ;;
    *) echo "unknown chip $MODE"; exit 2 ;;
esac
HERE=$(dirname "$0")
WORK=$(mktemp -d)
EMU=
trap '[ -n "$EMU" ] && kill $EMU 2>/dev/null; rm -rf "$WORK"' EXIT
SOCK=$WORK/bt.sock
FW=$HERE/../rootfs/system/firmware/intel/$FILE.sfi

python3 "$HERE/btemu.py" --socket "$SOCK" --firmware "$HERE/../rootfs/system/firmware/rtl_bt" --intel "$FW" $REFUSE > "$WORK/emu.log" 2>&1 &
EMU=$!
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -S "$SOCK" ] && break
    sleep 0.5
done
[ -S "$SOCK" ] || { echo "the emulator did not start:"; cat "$WORK/emu.log"; exit 2; }

cat > "$WORK/bt.txt" <<'EOT'
@sleep 25
bt
bt scan 4
@sleep 6
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-150} "$HERE/test.sh" "$IMAGE" "$WORK/bt.txt" -vga none \
    -device qemu-xhci,id=u -chardev socket,id=btc,path="$SOCK" -device usb-redir,chardev=btc,bus=u.0 > "$WORK/out.txt" 2>&1
STATUS=$?
cat "$WORK/emu.log" >> "$WORK/out.txt"

SIZE=$(wc -c < "$FW" | tr -d ' ')
missing=
check() {
    grep -q -- "$1" "$WORK/out.txt" || missing="$missing
  [no \"$1\"]"
}
check "btemu: device connected: 8087:$PID"
check "Intel Bluetooth: loading intel/$FILE.sfi ($SIZE bytes"
check "btemu: Intel: firmware accepted: $SIZE bytes"
check "btemu: Intel: reset, boot address 0x[0-9a-f]* (right)"
check "btemu: Intel: firmware running"
check "btemu: Intel: DDC settings written"
check "Intel $NAME: firmware running"
if [ -n "$REFUSE" ]; then
    check "Intel Bluetooth: resetting the chip"
    check "btemu: Intel: hard reset, back as a new device"
fi
check "0A:1B:2C:3D:4E:01  Tastiera Emu"
grep -q "WRONG" "$WORK/out.txt" && missing="$missing
  [the emulator saw something wrong]"
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    bluetooth (emulated Intel $MODE: bootloader, firmware, scan)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  bluetooth intel $MODE:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
