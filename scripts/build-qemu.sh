#!/bin/sh
# Builds a QEMU with the extra device models in tools/qemu (the
# Ethernet and Wi-Fi chips and the Intel display engine stock QEMU lacks,
# and Hyper-V's devices), so that their
# drivers can be tested:
# scripts/test-drivers.sh and scripts/test-display.sh run those cases with it.
#
# Usage: scripts/build-qemu.sh [directory]
# The default directory is build/qemu; the binary ends up in
# <directory>/build/qemu-system-x86_64. Needs git, a C compiler, ninja,
# meson's Python (python3-venv), glib, pixman, libslirp and libfdt headers.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
DIR=${1:-$HERE/../build/qemu}
VERSION=v8.2.2

if [ ! -d "$DIR/.git" ]; then
    git clone --depth 1 --branch $VERSION https://github.com/qemu/qemu.git "$DIR"
fi
cd "$DIR"

# The subprojects QEMU fetches by itself come from gitlab.com; take them
# from the GitHub mirrors instead, at the revision the .wrap file names
# (or the mirror's default branch when it does not have that one).
for p in keycodemapdb berkeley-softfloat-3 berkeley-testfloat-3; do
    [ -d subprojects/$p ] && continue
    git clone -q https://github.com/qemu/$p.git subprojects/$p
    rev=$(sed -n 's/^revision = //p' subprojects/$p.wrap)
    git -C subprojects/$p checkout -q "$rev" 2>/dev/null || true
    [ -d subprojects/packagefiles/$p ] && cp -r subprojects/packagefiles/$p/. subprojects/$p/
done

cp "$HERE"/../tools/qemu/*.[ch] hw/net/
for f in "$HERE"/../tools/qemu/*.c; do
    f=$(basename "$f")
    grep -q "'$f'" hw/net/meson.build || echo "system_ss.add(files('$f'))" >> hw/net/meson.build
done

# Hyper-V's devices, and what QEMU's VMBus needs to run without KVM.
HV="$HERE"/../tools/qemu/hyperv
cp "$HV"/*.[ch] hw/hyperv/
for f in "$HV"/*.c; do
    f=$(basename "$f")
    grep -q "'$f'" hw/hyperv/meson.build ||
        echo "specific_ss.add(when: 'CONFIG_VMBUS', if_true: files('$f'))" >> hw/hyperv/meson.build
done
grep -q hv-tcg.h hw/hyperv/vmbus.c || patch -p1 < "$HV"/tcg.patch

mkdir -p build
cd build
grep -qs 'define CONFIG_PIXMAN' config-host.h || ../configure --target-list=x86_64-softmmu --without-default-features \
    --enable-pixman --enable-slirp --enable-tcg --enable-kvm --disable-docs --disable-tools \
    --disable-download --disable-werror
ninja qemu-system-x86_64
echo "built $PWD/qemu-system-x86_64"
