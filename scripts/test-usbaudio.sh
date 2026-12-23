#!/bin/sh
# USB sound cards (the usbaudio driver), with no other sound card:
#
#   - USB audio class 1: QEMU's usb-audio (48 kHz stereo, adaptive, full
#     speed) recorded to a WAV file: a 440 Hz tone of 2 s, played through
#     the xHCI isochronous OUT endpoint, has to come out at 440 Hz and last
#     about 2 s;
#   - USB audio class 2: scripts/uacemu.py over usbredir, a high-speed
#     headset with an asynchronous output (feedback endpoint, 48.1 frames a
#     millisecond), a clock selector, volume to set to 0 dB and a
#     microphone sending a 1000 Hz tone: the same tone played, then the
#     microphone recorded with the shell's mic command.
#
# Usage: scripts/test-usbaudio.sh <image>    (VERBOSE=1 prints the sessions)
set -u
IMAGE=${1:?usage: test-usbaudio.sh <image>}
HERE=$(dirname "$0")
WORK=$(mktemp -d)
PIDS=
cleanup() { for p in $PIDS; do kill "$p" 2>/dev/null; done; rm -rf "$WORK"; }
trap cleanup EXIT
FAILED=0

check() {
    grep -q -- "$2" "$1" || missing="$missing
  [no \"$2\"]"
}

report() {
    [ $STATUS -ne 0 ] && missing="$missing
  [kernel stopped]"
    grep -q "WRONG" "$1" && missing="$missing
  [the emulator saw something wrong]"
    if [ -z "$missing" ]; then
        echo "  ok    $2"
    else
        echo "  FAIL  $2:$missing"
        FAILED=1
    fi
    [ "${VERBOSE:-0}" = 1 ] && cat "$1"
}

# UAC 1 through QEMU's usb-audio ----------------------------------------------
cat > "$WORK/uac1.txt" <<'EOT'
@sleep 10
output
tone 440 2000
@sleep 4
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-120} "$HERE/test.sh" "$IMAGE" "$WORK/uac1.txt" -vga none \
    -audiodev wav,id=snd,path="$WORK/uac1.wav" -device qemu-xhci,id=u -device usb-audio,audiodev=snd,bus=u.0 > "$WORK/uac1.out" 2>&1
STATUS=$?
python3 - "$WORK/uac1.wav" >> "$WORK/uac1.out" 2>&1 <<'PY'
import struct, sys
try:
    d = open(sys.argv[1], "rb").read()
except OSError:
    print("wav: no recording")
    sys.exit()
rate, ch = struct.unpack_from("<I", d, 24)[0], struct.unpack_from("<H", d, 22)[0]
n = (len(d) - 44) // 2
s = struct.unpack("<%dh" % n, d[44:44 + n * 2])[::ch]
loud = [i for i, v in enumerate(s) if abs(v) > 300]
if not loud:
    print("wav: silent")
    sys.exit()
seg = s[loud[0]:loud[-1] + 1]
hz = round(sum(1 for i in range(1, len(seg)) if seg[i - 1] < 0 <= seg[i]) * rate / len(seg))
ms = round(len(seg) * 1000 / rate)
print(f"wav: {hz} Hz for {ms} ms")
print("wav: tone right" if abs(hz - 440) <= 5 and 1900 <= ms <= 2100 else "wav: WRONG tone")
PY
missing=
check "$WORK/uac1.out" "usbaudio: audio 0: QEMU USB Audio, speaker: UAC 1, 48000 Hz, 2 channels, 16 bits, alternate 1, endpoint 0x01"
check "$WORK/uac1.out" "\* 0 QEMU USB Audio, speaker"
check "$WORK/uac1.out" "wav: tone right"
report "$WORK/uac1.out" "USB audio: class 1 (QEMU usb-audio): 440 Hz tone"

# UAC 2 through the emulator --------------------------------------------------
SOCK=$WORK/uac2.sock
python3 "$HERE/uacemu.py" --socket "$SOCK" > "$WORK/uac2.emu" 2>&1 &
EMU=$!
PIDS="$PIDS $EMU"
for _ in 1 2 3 4 5 6 7 8 9 10; do
    [ -S "$SOCK" ] && break
    sleep 0.5
done
cat > "$WORK/uac2.txt" <<'EOT'
@sleep 10
output
tone 440 2000
@sleep 4
mic 2000
@sleep 1
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-120} "$HERE/test.sh" "$IMAGE" "$WORK/uac2.txt" -vga none \
    -device qemu-xhci,id=u -chardev socket,id=ua,path="$SOCK" -device usb-redir,chardev=ua,bus=u.0 > "$WORK/uac2.out" 2>&1
STATUS=$?
sleep 1
kill $EMU 2>/dev/null
cat "$WORK/uac2.emu" >> "$WORK/uac2.out"
missing=
check "$WORK/uac2.out" "usbaudio: audio 0: USB Headset Emu, headset: UAC 2, 48000 Hz, 2 channels, 16 bits, alternate 2, endpoint 0x01, feedback 0x81"
check "$WORK/uac2.out" "usbaudio: mic 0: USB Headset Emu, microphone: UAC 2, 48000 Hz, 1 channels, 24 bits, alternate 1, endpoint 0x82"
check "$WORK/uac2.out" "uacemu: playback volume channel 1: 0 dB"
check "$WORK/uac2.out" "uacemu: playback unmuted"
check "$WORK/uac2.out" "uacemu: rate set to 48000 Hz"
check "$WORK/uac2.out" "uacemu: feedback stream started"
check "$WORK/uac2.out" "uacemu: tone at 44[01] Hz for 19[89][0-9] ms"
check "$WORK/uac2.out" "(feedback followed)"
check "$WORK/uac2.out" "uacemu: microphone stream started"
check "$WORK/uac2.out" "about \(99[89]\|100[01]\) Hz"
report "$WORK/uac2.out" "USB audio: class 2 (emulated headset): feedback, tone, microphone"
exit $FAILED
