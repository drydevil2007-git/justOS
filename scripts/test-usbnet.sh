#!/bin/sh
# USB network adapters (the usbnet and usblan drivers), with no other network card:
#
#   - RNDIS: QEMU's usb-net (its first configuration is RNDIS, as phones
#     that share their connection over USB) on QEMU's user network: DHCP,
#     then a file fetched from an HTTP server on this machine;
#   - CDC-ECM and CDC-NCM: scripts/netemu.py over usbredir, an adapter with
#     a tiny network behind it: DHCP from it, then three pings answered;
#   - the usblan driver's chips (RTL8152, RTL8153, RTL8156, AX88179):
#     scripts/usblanemu.py, the same network behind their registers.
#
# Usage: scripts/test-usbnet.sh <image>    (VERBOSE=1 prints the sessions)
set -u
IMAGE=${1:?usage: test-usbnet.sh <image>}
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

# RNDIS through QEMU's usb-net ------------------------------------------------
mkdir "$WORK/www"
echo "hello over usb" > "$WORK/www/hello.txt"
PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
(cd "$WORK/www" && exec python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1) & PIDS="$PIDS $!"
sleep 1
cat > "$WORK/rndis.txt" <<EOT
@sleep 12
net
fetch http://10.0.2.2:$PORT/hello.txt
@sleep 3
shutdown
EOT
QEMU_TIMEOUT=${QEMU_TIMEOUT:-120} "$HERE/test.sh" "$IMAGE" "$WORK/rndis.txt" -vga none -nic none -netdev user,id=n0 \
    -device qemu-xhci,id=u -device usb-net,netdev=n0,bus=u.0 > "$WORK/rndis.out" 2>&1
STATUS=$?
missing=
check "$WORK/rndis.out" "usbnet: net0: RNDIS on interfaces 0/1, MAC 52:54:00:12:34:56"
check "$WORK/rndis.out" "address 10.0.2.15 mask 255.255.255.0 gateway 10.0.2.2"
check "$WORK/rndis.out" "200 http://10.0.2.2:$PORT/hello.txt"
check "$WORK/rndis.out" "hello over usb"
report "$WORK/rndis.out" "USB network: RNDIS (QEMU usb-net): DHCP, HTTP"

# CDC-ECM and CDC-NCM through the emulator -----------------------------------
for mode in ecm ncm; do
    SOCK=$WORK/$mode.sock
    python3 "$HERE/netemu.py" --socket "$SOCK" --$mode > "$WORK/$mode.emu" 2>&1 &
    EMU=$!
    PIDS="$PIDS $EMU"
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        [ -S "$SOCK" ] && break
        sleep 0.5
    done
    cat > "$WORK/$mode.txt" <<'EOT'
@sleep 12
net
ping 10.9.0.1 3
@sleep 4
shutdown
EOT
    QEMU_TIMEOUT=${QEMU_TIMEOUT:-120} "$HERE/test.sh" "$IMAGE" "$WORK/$mode.txt" -vga none -nic none \
        -device qemu-xhci,id=u -chardev socket,id=nc,path="$SOCK" -device usb-redir,chardev=nc,bus=u.0 > "$WORK/$mode.out" 2>&1
    STATUS=$?
    kill $EMU 2>/dev/null
    cat "$WORK/$mode.emu" >> "$WORK/$mode.out"
    NAME=$(echo $mode | tr a-z A-Z)
    missing=
    check "$WORK/$mode.out" "netemu: device connected: 0b95:1790 as CDC-$NAME"
    check "$WORK/$mode.out" "usbnet: net0: CDC-$NAME on interfaces 0/1, MAC 02:aa:bb:cc:dd:01"
    check "$WORK/$mode.out" "netemu: data interface alternate 1"
    check "$WORK/$mode.out" "netemu: packet filter 0x000e"
    check "$WORK/$mode.out" "netemu: DHCP request: acknowledged 10.9.0.2"
    check "$WORK/$mode.out" "address 10.9.0.2 mask 255.255.255.0 gateway 10.9.0.1"
    check "$WORK/$mode.out" "netemu: ping 3 from 10.9.0.2 answered"
    check "$WORK/$mode.out" "3 of 3 replies"
    [ $mode = ncm ] && check "$WORK/$mode.out" "netemu: NTB parameters read"
    report "$WORK/$mode.out" "USB network: CDC-$NAME (emulated): DHCP, ping"
done

# The chips with their own protocol, two at a time ----------------------------
chip() {
    mode=$1
    SOCK=$WORK/$mode.sock
    python3 "$HERE/usblanemu.py" --socket "$SOCK" --$mode > "$WORK/$mode.emu" 2>&1 &
    EMU=$!
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        [ -S "$SOCK" ] && break
        sleep 0.5
    done
    cat > "$WORK/$mode.txt" <<'EOT'
@sleep 15
net
ping 10.9.0.1 3
@sleep 4
shutdown
EOT
    QEMU_TIMEOUT=${QEMU_TIMEOUT:-120} "$HERE/test.sh" "$IMAGE" "$WORK/$mode.txt" -vga none -nic none \
        -device qemu-xhci,id=u -chardev socket,id=nc,path="$SOCK" -device usb-redir,chardev=nc,bus=u.0 > "$WORK/$mode.out" 2>&1
    echo $? > "$WORK/$mode.status"
    kill $EMU 2>/dev/null
    cat "$WORK/$mode.emu" >> "$WORK/$mode.out"
}
chip_report() {
    mode=$1
    STATUS=$(cat "$WORK/$mode.status")
    NAME=$(echo $mode | tr a-z A-Z)
    missing=
    check "$WORK/$mode.out" "usblan: net0: $NAME, MAC 02:aa:bb:cc:dd:01"
    check "$WORK/$mode.out" "usblan: net0: link $2 Mbit/s, full duplex"
    check "$WORK/$mode.out" "netemu: DHCP request: acknowledged 10.9.0.2"
    check "$WORK/$mode.out" "address 10.9.0.2 mask 255.255.255.0 gateway 10.9.0.1"
    check "$WORK/$mode.out" "netemu: sent 2 frames in one transfer"
    check "$WORK/$mode.out" "3 of 3 replies"
    report "$WORK/$mode.out" "USB network: $NAME (emulated): link, DHCP, ping"
}
chip rtl8152 & A=$!
chip rtl8153
wait $A
chip rtl8156 & A=$!
chip ax88179
wait $A
chip_report rtl8152 100
chip_report rtl8153 1000
chip_report rtl8156 2500
chip_report ax88179 1000
exit $FAILED
