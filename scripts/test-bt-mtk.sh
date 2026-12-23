#!/bin/sh
# MediaTek Bluetooth firmware loading without MediaTek hardware: boots the
# image with scripts/btemu.py as an MT7922 (0489:e0d8) without firmware.
# Checks that btusb reads the chip id, picks
# mediatek/BT_RAM_CODE_MT7922_1_1_hdr.bin, sends every section with WMT
# commands polling their answers on the control endpoint (the emulator
# compares each section with the file), turns Bluetooth on and hands the
# controller to the kernel, which then finds the emulated devices.
#
# This proves the driver against an emulation written from Linux's btmtk:
# the real chip can only be confirmed on real hardware.
#
# Usage: scripts/test-bt-mtk.sh <image>
# VERBOSE=1 prints the session and the emulator's log.
set -u
IMAGE=${1:?usage: test-bt-mtk.sh <image>}
HERE=$(dirname "$0")
WORK=$(mktemp -d)
EMU=
trap '[ -n "$EMU" ] && kill $EMU 2>/dev/null; rm -rf "$WORK"' EXIT
SOCK=$WORK/bt.sock
FW=$HERE/../rootfs/system/firmware/mediatek/BT_RAM_CODE_MT7922_1_1_hdr.bin

python3 "$HERE/btemu.py" --socket "$SOCK" --firmware "$HERE/../rootfs/system/firmware/rtl_bt" --mediatek "$FW" > "$WORK/emu.log" 2>&1 &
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
check "btemu: device connected: 0489:e0d8"
check "MediaTek Bluetooth: loading mediatek/BT_RAM_CODE_MT7922_1_1_hdr.bin ($SIZE bytes"
check "btemu: MediaTek: section 1: 437248 bytes in 1749 pieces (right)"
check "btemu: MediaTek: firmware accepted: $SIZE bytes"
check "btemu: MediaTek: USB register 0x74011890 = 0x00010001"
check "btemu: MediaTek: Bluetooth on (after the firmware)"
check "MediaTek MT7922: firmware running, Bluetooth on"
check "hci0: MediaTek MT7922"
check "0A:1B:2C:3D:4E:01  Tastiera Emu"
grep -q "WRONG" "$WORK/out.txt" && missing="$missing
  [the emulator saw something wrong]"
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    bluetooth (emulated MediaTek MT7922: firmware, scan)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  bluetooth mediatek:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
