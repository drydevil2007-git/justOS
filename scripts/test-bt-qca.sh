#!/bin/sh
# Qualcomm Bluetooth firmware loading without Qualcomm hardware: boots the
# image with scripts/btemu.py as a QCA6174 (0cf3:e300, ROME 3.2) without
# its patch. Checks that btusb reads the version and status, sends
# qca/rampatch_usb_00000302.bin and then qca/nvm_usb_00000302.bin (header
# as a vendor request, the rest in 4096-byte pieces on the bulk endpoint;
# the emulator compares both with the files) and hands the controller to
# the kernel, which then finds the emulated devices.
#
# This proves the driver against an emulation written from Linux's btusb:
# the real chip can only be confirmed on real hardware.
#
# Usage: scripts/test-bt-qca.sh <image>
# VERBOSE=1 prints the session and the emulator's log.
set -u
IMAGE=${1:?usage: test-bt-qca.sh <image>}
HERE=$(dirname "$0")
WORK=$(mktemp -d)
EMU=
trap '[ -n "$EMU" ] && kill $EMU 2>/dev/null; rm -rf "$WORK"' EXIT
SOCK=$WORK/bt.sock
FW=$HERE/../rootfs/system/firmware/qca

python3 "$HERE/btemu.py" --socket "$SOCK" --firmware "$HERE/../rootfs/system/firmware/rtl_bt" --qca "$FW" > "$WORK/emu.log" 2>&1 &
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

RP=$(wc -c < "$FW/rampatch_usb_00000302.bin" | tr -d ' ')
NV=$(wc -c < "$FW/nvm_usb_00000302.bin" | tr -d ' ')
missing=
check() {
    grep -q -- "$1" "$WORK/out.txt" || missing="$missing
  [no \"$1\"]"
}
check "btemu: device connected: 0cf3:e300"
check "QCA ROME 3.2: ROM 0x302, patch 0x100, status 0x00"
check "QCA ROME 3.2: loading qca/rampatch_usb_00000302.bin ($RP bytes)"
check "btemu: Qualcomm: rampatch_usb_00000302.bin: header of 28 bytes (right)"
check "btemu: Qualcomm: rampatch_usb_00000302.bin: $RP bytes in 17 pieces (right)"
check "QCA ROME 3.2: loading qca/nvm_usb_00000302.bin ($NV bytes)"
check "btemu: Qualcomm: nvm_usb_00000302.bin: header of 4 bytes (right)"
check "btemu: Qualcomm: nvm_usb_00000302.bin: $NV bytes in 1 pieces (right)"
check "QCA ROME 3.2: patch 0x3e8 running"
check "btemu: Qualcomm: HCI_Reset after the patch and the settings"
check "hci0: QCA ROME 3.2"
check "0A:1B:2C:3D:4E:01  Tastiera Emu"
grep -q "WRONG" "$WORK/out.txt" && missing="$missing
  [the emulator saw something wrong]"
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    bluetooth (emulated Qualcomm QCA6174: rampatch, settings, scan)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  bluetooth qualcomm:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
