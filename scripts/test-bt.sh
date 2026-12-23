#!/bin/sh
# Bluetooth without Bluetooth hardware: boots the image with the emulated
# Realtek RTL8852BU of scripts/btemu.py on QEMU's xHCI (usb-redir over a
# Unix socket; QEMU has no Bluetooth of its own and no host device is
# used). Checks that btusb loads the firmware patch the way btrtl does,
# pairs the emulated BR/EDR keyboard (passkey) and LE mouse (Secure
# Connections), that what the keyboard types reaches the shell and that
# the mouse moves the pointer and presses its button. Then the emulated
# headphones (Just Works): they read our SDP record, we find their A2DP
# sink, AVDTP configures and opens an SBC stream, they become the sound
# output (the machine has no sound card), a tone reaches them as SBC frames
# in RTP packets (header, length and CRC checked by the emulator), the
# stream is suspended after the silence and the output goes when they
# disconnect. Their remote buttons and volume go over AVRCP; over HFP
# (RFCOMM, AT commands) their microphone becomes a sound input whose SCO
# link carries a 1000 Hz tone through the isochronous interface. Last,
# the driver is reloaded (drv reload btusb) and must bind the device again.
#
# This proves the stack against an emulation written from the same
# specifications: the real chip can only be confirmed on real hardware.
#
# Usage: scripts/test-bt.sh <image>
# VERBOSE=1 prints the session and the emulator's log.
set -u
IMAGE=${1:?usage: test-bt.sh <image>}
HERE=$(dirname "$0")
WORK=$(mktemp -d)
EMU=
trap '[ -n "$EMU" ] && kill $EMU 2>/dev/null; rm -rf "$WORK"' EXIT
SOCK=$WORK/bt.sock

python3 "$HERE/btemu.py" --socket "$SOCK" --firmware "$HERE/../rootfs/system/firmware/rtl_bt" > "$WORK/emu.log" 2>&1 &
EMU=$!
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -S "$SOCK" ] && break
    sleep 0.5
done
[ -S "$SOCK" ] || { echo "the emulator did not start:"; cat "$WORK/emu.log"; exit 2; }

# No screen (-vga none): no desktop, so the keyboard's keys go to the
# shell. The keyboard types with the US layout.
cat > "$WORK/bt.txt" <<'EOT'
@sleep 9
kbd us
bt
bt scan 4
@sleep 6
bt pair Tastiera Emu
@sleep 14
cat sys:/home/bt.txt
bt pair Mouse Emu
@sleep 10
kbd
bt
bt pair Cuffie Emu
@sleep 8
output
tone 440 3000
@sleep 10
display
mic 1500
@sleep 5
bt disconnect Cuffie Emu
@sleep 2
output
drv reload btusb
@sleep 8
bt
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-200} "$HERE/test.sh" "$IMAGE" "$WORK/bt.txt" -vga none \
    -device qemu-xhci,id=u -chardev socket,id=btc,path="$SOCK" -device usb-redir,chardev=btc,bus=u.0 > "$WORK/out.txt" 2>&1
STATUS=$?
cat "$WORK/emu.log" >> "$WORK/out.txt"

missing=
check() {
    grep -q -- "$1" "$WORK/out.txt" || missing="$missing
  [no \"$1\"]"
}
check "btusb 1.0.0 installed"
check "RTL8852BU: ROM version 1, loading rtl_bt/rtl8852bu_fw.bin (62539 bytes)"
check "btemu: Realtek: patch accepted: 62539 bytes in 249 fragments"
check "RTL8852BU: firmware running"
check "hci0 ready: address 00:E0:4C:88:52:01"
check "0A:1B:2C:3D:4E:01  Tastiera Emu"
check "C0:FF:EE:00:00:02  Mouse Emu"
check "btemu: keyboard: link encrypted"
check "btemu: keyboard: SDP answer, part 2 of 2"
check "btemu: keyboard: HID channels open"
check "ciao dal bluetooth"
check "btemu: mouse: Secure Connections pairing (Just Works), DHKey check ok"
check "btemu: mouse: LE encryption with the right key"
check "btemu: mouse: report map read at 44"
check "btemu: mouse: connection parameters accepted"
check "HID over GATT: report map of 54 bytes, 1 input reports"
check "mouse:  moved 100, 50  wheel 0  buttons 001"
check "0A:1B:2C:3D:4E:02  Cuffie Emu"
check "btemu: headset: link encrypted"
check "btemu: headset: the host's SDP record: A2DP source on PSM 0x19, AVDTP 1.3"
check "btemu: headset: SDP answer (A2DP sink), part 2 of 2"
check "btemu: headset: SBC configured by source 1: 48000 Hz, joint stereo, 16 blocks, 8 subbands, loudness, bitpool 2-51"
check "btemu: headset: AVDTP media channel opened by the host"
check "audio0: Cuffie Emu, 48000 Hz, 2 channels"
check "\* 0 Cuffie Emu (Bluetooth), 48000 Hz"
check "btemu: headset: AVDTP START"
check "btemu: headset: AVRCP opened by the host"
check "AVRCP: the device keeps the volume (absolute volume)"
check "btemu: headset: AVRCP absolute volume 102"
check "AVRCP: play from the device"
check "btemu: headset: AVRCP button 0x44 pressed: accepted"
check "btemu: headset: the host's events: playback status"
check "AVRCP: next from the device"
check "AVRCP: volume 50 from the device"
check "AVRCP: the volume is ours again"
check "btemu: headset: SDP answer (hands-free unit)"
check "btemu: headset: RFCOMM channel 1 open"
check "btemu: headset: HFP audio gateway features 0"
check "btemu: headset: HFP indicators 7"
check "btemu: headset: HFP service on, battery 5"
check "btemu: headset: HFP service level connection"
check "btemu: headset: HFP: unknown command refused"
check "HFP: connected, the headset's microphone is a sound input"
check "mic0 Bluetooth headset, 8000 Hz, 1 channels"
check "btemu: headset: SCO asked, voice setting 0x0060"
check "HFP: SCO link 0x6 open (air mode 2)"
check "voice: setting 2, 17 bytes a packet"
check "btemu: headset: microphone stream started"
grep -Eq "recorded [0-9]+ frames: peak (79[0-9][0-9]|80[0-9][0-9]), [0-9]+ ms loud, about (9[89][0-9]|10[01][0-9]) Hz" "$WORK/out.txt" || missing="$missing
  [no 1000 Hz tone from the headset's microphone]"
grep -Eq "btemu: headset: SCO closed, [1-9][0-9]+ packets from the host" "$WORK/out.txt" || missing="$missing
  [no SCO packets to the headset]"
check "voice: off"
check "btemu: headset: first media packet: 7 SBC frames of 115 bytes, bitpool 51"
check "btemu: headset: AVDTP SUSPEND"
grep -Eq "btemu: headset: [0-9]+ SBC frames in [0-9]+ packets \(([2-9]|[1-9][0-9])\.[0-9] s, 0 lost\), CRC ok, loudest in subband 0" "$WORK/out.txt" || missing="$missing
  [no 2 s or more of good SBC frames]"
check "A2DP: stream closed, the sound goes back to the speakers"
check "audio0: Cuffie Emu removed"
check "nessuna uscita audio"
[ "$(grep -c 'paired and connected' "$WORK/out.txt")" -ge 3 ] || missing="$missing
  [not all three paired]"
# The driver is unloaded and loaded again: the kernel must let go of its
# Bluetooth controller first, then bind the device to the new copy (its
# two interfaces: HCI, and the isochronous one of the voice).
check "btusb reloaded, 2 devices configured"
[ "$(grep -c 'btusb 1.0.0 installed' "$WORK/out.txt")" -ge 2 ] || missing="$missing
  [btusb not installed again after drv reload]"
grep -q "WRONG\|REJECTED" "$WORK/out.txt" && missing="$missing
  [the emulator saw something wrong]"
[ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
if [ -z "$missing" ]; then
    echo "  ok    bluetooth (emulated RTL8852BU: firmware, keyboard, mouse, A2DP headphones)"
    [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
    exit 0
fi
echo "  FAIL  bluetooth:$missing"
[ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
exit 1
