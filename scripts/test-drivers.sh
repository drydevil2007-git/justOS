#!/bin/sh
# Boots a justOS image once for every kind of hardware QEMU can emulate
# and checks that the matching driver installs and works: disks (a file is
# written and the file system checked), network cards (DHCP and ping) and
# USB controllers (a keyboard and a USB stick behind each one) and SD card
# readers (a file is written on the card), UFS storage. A ping
# slower than 20 ms fails too: replies then come from the drivers' polling
# thread, so the card's interrupts are broken.
#
# The rtl8*, ar8*, e2200, yukon*, bcm*, aqc* cases need a QEMU with the models from
# tools/qemu (scripts/build-qemu.sh builds one; QEMU_MODELS names another)
# and are skipped without it. Those models report what the real chip would
# not accept; any such report fails the case.
#
# Usage: scripts/test-drivers.sh <image> [case...]
# With no case, all of them run. Prints one line per case; exits non-zero
# if any failed. VERBOSE=1 prints the whole session of failed cases.
# SLEEP=1 puts the machine to sleep (S3) for a few seconds before each
# check: the drivers must bring their devices back on waking.
set -u
IMAGE=${1:?usage: test-drivers.sh <image> [case...]}
shift
HERE=$(dirname "$0")
JUSTTOOL=${JUSTTOOL:-$HERE/../tools/target/release/justtool}
QEMU_MODELS=${QEMU_MODELS:-$HERE/../build/qemu/build/qemu-system-x86_64}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

ALL="ide ahci nvme virtio virtio-modern virtio-legacy virtio-scsi virtio-scsi-modern virtio-scsi-many pvscsi pvscsi-many
e1000 e1000e igb rtl8139 pcnet virtio-net virtio-net-modern vmxnet3 multi-nic rtl8169 rtl8168 rtl8111h rtl8125
ar8131 ar8152 ar8161 e2200
yukon-ec yukon-ecu yukon-fep yukon-opt bcm5751 bcm5755 bcm5906 bcm5720 bcm57766 aqc107 aqc108 aqc113
bcm43602 bcm43602-v7
xhci ehci uhci ohci sdhci sdhci-sdma sdhci-pio ufs ufs-two
hyperv hyperv-old hyperv-boot"
CASES=${*:-$ALL}

# A USB stick: one JustFS partition labelled "Stick".
"$JUSTTOOL" mkfs "$WORK/stick.img" --size 16M --label Stick >/dev/null || exit 2

# SD cards: 64 MiB (byte addressing) and 4 GiB (SDHC, sector addressing).
"$JUSTTOOL" mkfs "$WORK/sd.img" --size 64M --label Card >/dev/null || exit 2
"$JUSTTOOL" mkfs "$WORK/sdhc.img" --size 4G --label Card >/dev/null || exit 2

# UFS: blank units with sectors of 4 KiB, which justOS formats.
truncate -s 64M "$WORK/ufs0.img"
truncate -s 32M "$WORK/ufs1.img"

# Commands for each kind of case, and what the session has to show.
cat > "$WORK/disk.txt" <<'EOT'
@sleep 1
write sys:/home/t.txt written on this disk
cat sys:/home/t.txt
check sys
shutdown
EOT
cat > "$WORK/net.txt" <<'EOT'
@sleep 3
net
ping 10.0.2.2 3
shutdown
EOT
cat > "$WORK/sd.txt" <<'EOT'
@sleep 3
dev
write card:/t.txt written on the card
cat card:/t.txt
check card
shutdown
EOT
cat > "$WORK/ufs.txt" <<'EOT'
@sleep 3
format disk1 Flash
write flash:/t.txt written on the flash
cat flash:/t.txt
cp sys:/system/fonts@2x.bin flash:/big
sha256 sys:/system/fonts@2x.bin
sha256 flash:/big
check flash
format disk2 Second
write second:/t.txt written on the second unit
cat second:/t.txt
shutdown
EOT
cat > "$WORK/scsi.txt" <<'EOT'
@sleep 3
disks
format disk1 Flash
write flash:/t.txt written on the flash
cat flash:/t.txt
cp sys:/system/fonts@2x.bin flash:/big
sha256 sys:/system/fonts@2x.bin
sha256 flash:/big
check flash
write stick:/t.txt written on the huge disk
cat stick:/t.txt
check stick
shutdown
EOT
cat > "$WORK/usb.txt" <<'EOT'
@sleep 3
dev
cp sys:/home/welcome.txt stick:/w.txt
cat stick:/w.txt
check stick
shutdown
EOT
cat > "$WORK/hyperv.txt" <<'EOT'
@sleep 3
ping 10.0.2.2 3
write flash:/t.txt written on the flash
cat flash:/t.txt
check flash
log 200
shutdown
EOT
# Three networks: open, WPA2, and a hidden one.
cat > "$WORK/wifi.txt" <<'EOT'
@sleep 4
wifi scan
wifi connect OpenNet
ping 10.0.2.2 3
wifi connect SecureNet password123
ping 10.0.2.2 3
@sleep 6
ping 10.0.2.2 3
wifi connect Ghost password123
ping 10.0.2.2 3
wifi status
log 200
shutdown
EOT
if [ "${SLEEP:-0}" = 1 ]; then
    for f in disk net sd usb ufs scsi hyperv; do
        { head -n 1 "$WORK/$f.txt"; printf 'suspend 3\n@sleep 9\n'; tail -n +2 "$WORK/$f.txt"; } > "$WORK/$f.new"
        mv "$WORK/$f.new" "$WORK/$f.txt"
    done
fi

STICK="-drive if=none,id=stick,format=raw,file=$WORK/stick.img"
EHCI="-device ich9-usb-ehci1,id=u,addr=1d.7,multifunction=on
 -device ich9-usb-uhci1,masterbus=u.0,firstport=0,addr=1d.0,multifunction=on
 -device ich9-usb-uhci2,masterbus=u.0,firstport=2,addr=1d.1
 -device ich9-usb-uhci3,masterbus=u.0,firstport=4,addr=1d.2"

FAILED=0
for c in $CASES; do
    DISK=ide
    ARGS=
    CMDS=disk
    RUN_QEMU=${QEMU:-qemu-system-x86_64}
    RUN_IMAGE=$IMAGE
    UEFI_CASE=${UEFI:-0}
    MACHINE=${QEMU_OPTS:-}
    case $c in
        ide|ahci|nvme|virtio|virtio-modern|virtio-legacy|virtio-scsi|virtio-scsi-modern|pvscsi) DISK=$c; EXPECT="written on this disk|sys: no problems found" ;;
        # An empty CD drive, a blank disk of 4 KiB sectors on another unit
        # and one of 3 TB, with the stick's partition 2.5 TB from its start:
        # beyond the reach of 32-bit sector numbers.
        virtio-scsi-many|pvscsi-many)
            python3 "$HERE/hugedisk.py" "$WORK/stick.img" "$WORK/huge.img" || exit 2
            DISK=${c%-many}
            # QEMU's pvscsi has no units beyond 0.
            lun=2; [ $DISK = pvscsi ] && lun=0
            ARGS="-device scsi-cd,bus=scsi.0,scsi-id=1 -drive if=none,id=lu0,format=raw,file=$WORK/ufs0.img -device scsi-hd,drive=lu0,bus=scsi.0,scsi-id=5,lun=$lun,logical_block_size=4096,physical_block_size=4096 -drive if=none,id=huge,format=raw,file=$WORK/huge.img -device scsi-hd,drive=huge,bus=scsi.0,scsi-id=60"
            CMDS=scsi ;;
        e1000|rtl8139|pcnet|vmxnet3) ARGS="-nic user,model=$c"; CMDS=net ;;
        e1000e) DISK=ahci; ARGS="-nic user,model=e1000e"; CMDS=net ;;
        igb) DISK=ahci; ARGS="-nic user,model=igb"; CMDS=net ;;
        virtio-net) ARGS="-nic user,model=virtio-net-pci"; CMDS=net ;;
        virtio-net-modern) ARGS="-netdev user,id=n -device virtio-net-pci,netdev=n,disable-legacy=on"; CMDS=net ;;
        multi-nic) ARGS="-nic user,model=e1000 -nic user,model=rtl8139,mac=52:54:00:00:00:02 -nic user,model=pcnet,mac=52:54:00:00:00:03"; CMDS=net ;;
        rtl8169|rtl8168|rtl8111h|rtl8125|ar8131|ar8152|ar8161|e2200|yukon-ec|yukon-ecu|yukon-fep|yukon-opt|bcm5751|bcm5755|bcm5906|bcm5720|bcm57766|aqc107|aqc108|aqc113)
            if [ ! -x "$QEMU_MODELS" ]; then
                printf '  skip  %s: no QEMU with the model (scripts/build-qemu.sh)\n' "$c"
                continue
            fi
            RUN_QEMU=$QEMU_MODELS
            ARGS="-d guest_errors -netdev user,id=n -device $c,netdev=n"; CMDS=net ;;
        # The second one also throws the station out after a while.
        bcm43602|bcm43602-v7)
            if [ ! -x "$QEMU_MODELS" ]; then
                printf '  skip  %s: no QEMU with the model (scripts/build-qemu.sh)\n' "$c"
                continue
            fi
            RUN_QEMU=$QEMU_MODELS
            ARGS="-d guest_errors -netdev user,id=n -device $c,netdev=n"; CMDS=wifi
            [ $c = bcm43602-v7 ] && ARGS="$ARGS,kick=4000" ;;
        xhci) ARGS="-device qemu-xhci,id=u $STICK -device usb-hub,bus=u.0,port=1 -device usb-kbd,bus=u.0,port=1.1 -device usb-storage,bus=u.0,port=2,drive=stick"; CMDS=usb ;;
        ehci) ARGS="$EHCI $STICK -device usb-kbd,bus=u.0,port=1 -device usb-storage,bus=u.0,port=2,drive=stick"; CMDS=usb ;;
        uhci) ARGS="-device piix3-usb-uhci,id=u $STICK -device usb-hub,bus=u.0,port=1 -device usb-kbd,bus=u.0,port=1.1 -device usb-storage,bus=u.0,port=2,drive=stick"; CMDS=usb ;;
        ohci) ARGS="-device pci-ohci,id=u $STICK -device usb-hub,bus=u.0,port=1 -device usb-kbd,bus=u.0,port=1.1 -device usb-storage,bus=u.0,port=2,drive=stick"; CMDS=usb ;;
        # The reader's capabilities choose how data moves: ADMA2 (QEMU's
        # default), SDMA, or the data port.
        sdhci|sdhci-sdma|sdhci-pio)
            img=sd caps=
            case $c in
                sdhci) img=sdhc ;;
                sdhci-sdma) caps=,capareg=0x057034b4 ;;
                sdhci-pio) caps=,capareg=0x053034b4 ;;
            esac
            case $c in
                sdhci) EXPECT_SD="ADMA2.*|SDHC card" ;;
                sdhci-sdma) EXPECT_SD="SDMA|SD card" ;;
                *) EXPECT_SD="no DMA|SD card" ;;
            esac
            ARGS="-device sdhci-pci$caps -drive if=none,id=card,format=raw,file=$WORK/$img.img -device sd-card,drive=card"; CMDS=sd ;;
        ufs|ufs-two)
            ARGS="-device ufs,serial=just0001 -drive if=none,id=lu0,format=raw,file=$WORK/ufs0.img -device ufs-lu,drive=lu0,lun=0"; CMDS=ufs
            [ $c = ufs-two ] && ARGS="$ARGS -drive if=none,id=lu1,format=raw,file=$WORK/ufs1.img -device ufs-lu,drive=lu1,lun=3" ;;
        # A machine with no old timers and Hyper-V's devices; with the versions
        # of the protocols older hosts speak; with the system on such a disk
        # (the firmware cannot read it: the loader is on another one).
        hyperv|hyperv-old|hyperv-boot)
            if [ ! -x "$QEMU_MODELS" ]; then
                printf '  skip  %s: no QEMU with the model (scripts/build-qemu.sh)\n' "$c"
                continue
            fi
            RUN_QEMU=$QEMU_MODELS UEFI_CASE=1 MACHINE="-M q35,pit=off,hpet=off,i8042=off"
            scsi= nvs=
            [ $c = hyperv-old ] && scsi=,newest=0x501 nvs=,nvs=0x30002
            ARGS="-device vmbus-bridge -device hv-scsi,id=h,instanceid=11111111-1111-1111-1111-111111111111$scsi"
            if [ $c = hyperv-boot ]; then
                # The loader's partition comes first, the system's is entry 1.
                dd if="$IMAGE" of="$WORK/loader.img" bs=1M count=57 2>/dev/null
                dd if=/dev/zero of="$WORK/loader.img" bs=1 seek=446 count=16 conv=notrunc 2>/dev/null
                cp --sparse=always "$IMAGE" "$WORK/system.img"
                RUN_IMAGE=$WORK/loader.img
                ARGS="$ARGS -drive if=none,id=sys,format=raw,file=$WORK/system.img -device scsi-hd,bus=h.0,lun=0,drive=sys"
                CMDS=disk EXPECT="disk0p2.*EFI|written on this disk|sys: no problems found"
            else
                "$JUSTTOOL" mkfs "$WORK/flash.img" --size 64M --label Flash >/dev/null || exit 2
                ARGS="$ARGS -drive if=none,id=lu0,format=raw,file=$WORK/flash.img -device scsi-hd,bus=h.0,lun=2,drive=lu0
 -netdev user,id=n -device hv-net,instanceid=22222222-2222-2222-2222-222222222222,netdev=n$nvs
 -device hv-kbd,instanceid=33333333-3333-3333-3333-333333333333 -device hv-mouse,instanceid=44444444-4444-4444-4444-444444444444"
                CMDS=hyperv
            fi ;;
        *) echo "unknown case: $c" >&2; exit 2 ;;
    esac
    case $CMDS in
        hyperv) EXPECT="3 of 3 replies|written on the flash|flash: no problems found|Hyper-V keyboard ready|Hyper-V mouse ready" ;;
        net) EXPECT="3 of 3 replies" ;;
        wifi) EXPECT="brcmfmac 0.2.0 installed|OpenNet .* aperta|SecureNet .* WPA2|connected to .OpenNet., address 10.0.2|connected to .SecureNet., address 10.0.2|connected to .Ghost., address 10.0.2" ;;
        sd) EXPECT="sdhci 1.1.1 installed|$EXPECT_SD|written on the card|card: no problems found" ;;
        ufs) EXPECT="ufs 1.0.0 installed|written on the flash|flash: no problems found" ;;
        scsi) EXPECT="3 disks|written on the flash|flash: no problems found|written on the huge disk|stick: no problems found" ;;
        usb) EXPECT="usbhid 1.0.0 installed|usbstorage 1.0.0 installed|Benvenuto in justOS|stick: no problems found" ;;
    esac
    [ "$c" = ufs-two ] && EXPECT="$EXPECT|written on the second unit"
    [ "$c" = multi-nic ] && EXPECT="$EXPECT|^net2 "
    [ "${SLEEP:-0}" = 1 ] && EXPECT="$EXPECT|awake again after"
    UEFI=$UEFI_CASE QEMU_OPTS=$MACHINE QEMU=$RUN_QEMU DISK=$DISK "$HERE/test.sh" "$RUN_IMAGE" "$WORK/$CMDS.txt" $ARGS > "$WORK/out.txt" 2>&1
    STATUS=$?
    missing=
    IFS='|'
    for e in $EXPECT; do
        grep -q -- "$e" "$WORK/out.txt" || missing="$missing [no \"$e\"]"
    done
    unset IFS
    # The big file, copied to the flash and read back, is the same.
    if { [ $CMDS = ufs ] || [ $CMDS = scsi ]; } && [ "$(grep -oE '\b[0-9a-f]{64}\b' "$WORK/out.txt" | sort | uniq -c | awk '{print $1}')" != 2 ]; then
        missing="$missing [the copy on the flash differs]"
    fi
    [ $CMDS = wifi ] && [ "$(grep -c '3 of 3 replies' "$WORK/out.txt")" != 4 ] && missing="$missing [pings lost]"
    [ $STATUS -ne 0 ] && missing="$missing [kernel stopped]"
    if [ $CMDS = net ] && grep -Eq 'time ([2-9][0-9]|[0-9]{3,}) ms' "$WORK/out.txt"; then
        missing="$missing [interrupts: slow replies]"
    fi
    grep -Eq '^(rtl8169|alx|yukon2|tg3|aqtion|brcm): |^(qemu[^ ]*: )?hyperv: ' "$WORK/out.txt" && missing="$missing [the model reported errors]"
    if [ -z "$missing" ]; then
        printf '  ok    %s\n' "$c"
    else
        printf '  FAIL  %s:%s\n' "$c" "$missing"
        [ "${VERBOSE:-0}" = 1 ] && cat "$WORK/out.txt"
        FAILED=1
    fi
done
exit $FAILED
