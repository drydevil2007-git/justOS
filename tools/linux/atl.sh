#!/bin/sh
# The Android Translation Layer (ATL) as an archive for the store: Alpine
# Linux's package of it (edge/testing, GPL) and everything it needs, from
# musl to GTK 4, ART and Mesa's llvmpipe, unpacked into a tree of their own
# with atl-run (tools/linux/atl/atl-run.c) beside them. The store unpacks
# the archive into /opt/android; a double click on an .apk then opens it
# with `/opt/android/atl-run app.apk`, which enters the tree as a container
# (bind mounts and chroot).
#
# apk (Alpine's package tool, its static build) fetches the packages and
# checks each against Alpine's signing keys, which come from Alpine's own
# repository of them (aports, main/alpine-keys) over HTTPS. Absolute
# symbolic links in the tree are made relative, as justOS follows links
# from the root of the volume.
#
# Usage: tools/linux/atl.sh [out folder]   (default build/atl)
# Gives <out>/android-atl.tar.xz and its SHA-256 and size for the catalog.
set -eu
OUT=${1:-build/atl}
HERE=$(cd "$(dirname "$0")" && pwd)
MIRROR=https://dl-cdn.alpinelinux.org/alpine
# aports through its official mirror on GitHub (gitlab.alpinelinux.org turns
# away automated clients).
APORTS=https://raw.githubusercontent.com/alpinelinux/aports
KEYS=$APORTS/master/main/alpine-keys
mkdir -p "$OUT/keys"
OUT=$(cd "$OUT" && pwd)

# Alpine's keys for x86_64 packages.
for k in alpine-devel@lists.alpinelinux.org-4a6a0840.rsa.pub \
         alpine-devel@lists.alpinelinux.org-5261cecb.rsa.pub \
         alpine-devel@lists.alpinelinux.org-6165ee59.rsa.pub; do
    [ -s "$OUT/keys/$k" ] || curl -sSfo "$OUT/keys/$k" "$KEYS/$k"
done

# apk itself, its signature checked with openssl before it runs.
if [ ! -x "$OUT/apk.static" ]; then
    name=$(curl -sSf "$MIRROR/edge/main/x86_64/" | grep -o 'apk-tools-static-[0-9][^"]*\.apk' | sort -V | tail -n 1)
    curl -sSfo "$OUT/apk-tools.apk" "$MIRROR/edge/main/x86_64/$name"
    rm -rf "$OUT/apk-tools"; mkdir -p "$OUT/apk-tools"
    python3 "$HERE/atl/apkcheck.py" "$OUT/apk-tools.apk" "$OUT/keys" "$OUT/apk-tools"
    cp "$OUT/apk-tools/sbin/apk.static" "$OUT/apk.static"
    rm -rf "$OUT/apk-tools" "$OUT/apk-tools.apk"
fi

TREE=$OUT/tree
rm -rf "$TREE"; mkdir -p "$TREE"
"$OUT/apk.static" --arch x86_64 --root "$TREE" --usermode --initdb --keys-dir "$OUT/keys" \
    -X "$MIRROR/edge/main" -X "$MIRROR/edge/community" -X "$MIRROR/edge/testing" \
    --update-cache --no-scripts --no-progress \
    add alpine-baselayout-data musl android-translation-layer \
        mesa-dri-gallium mesa-egl font-dejavu adwaita-icon-theme libwebp-tools

# api-impl.jar (ATL's Android API, in Java) built again from ATL's sources
# at the commit Alpine packaged, with the methods real apps call that it
# lacks (atl/api-stubs.java, e.g. Window.setExitTransition, whose absence
# crashed Markor). The commit comes from the package's APKBUILD in aports,
# at the aports commit the package records; the boot classpath and dx from
# art_standalone-dev, installed into a tree of their own; javac is the host's.
atl_api_impl() {
    aports=$(awk '/^P:android-translation-layer$/{f=1} f&&/^c:/{print substr($0,3); exit}' "$TREE/lib/apk/db/installed")
    commit=
    for repo in testing community; do
        commit=$(curl -sSf "$APORTS/$aports/$repo/android-translation-layer/APKBUILD" 2>/dev/null |
            sed -n 's/^_commit="*\([0-9a-f]\{7,\}\)"*.*/\1/p') && [ -n "$commit" ] && break
    done
    [ -n "$commit" ] || { echo "atl.sh: no ATL commit in aports $aports" >&2; exit 1; }
    echo "ATL $commit (aports $aports)"
    src=$OUT/atl-src
    rm -rf "$src"
    git clone -q --filter=blob:none https://gitlab.com/android_translation_layer/android_translation_layer.git "$src"
    git -C "$src" checkout -q "$commit"
    # Fixes to ATL's Java side (ConnectivityManager's callbacks, which apps
    # wait on to know they are online; BitmapFactory decoding through GTK
    # rather than gdk-pixbuf, which has no PNG loader here; TextClock showing
    # the time), then stubs for missing members. atl/camera.patch adds
    # the camera (android.hardware.Camera on /dev/videoN, YuvImage and a
    # JPEG encoder), with libatl_camera.so below.
    git -C "$src" apply "$HERE/atl/api-impl.patch"
    git -C "$src" apply "$HERE/atl/camera.patch"
    python3 "$HERE/atl/apistubs.py" "$HERE/atl/api-stubs.java" "$src/src/api-impl"

    dev=$OUT/dev
    rm -rf "$dev"; mkdir -p "$dev"
    "$OUT/apk.static" --arch x86_64 --root "$dev" --usermode --initdb --keys-dir "$OUT/keys" \
        -X "$MIRROR/edge/main" -X "$MIRROR/edge/community" -X "$MIRROR/edge/testing" \
        --update-cache --no-scripts --no-progress add art_standalone-dev
    boot=$dev/usr/lib/java/core-all_classes.jar:$dev/usr/lib/java/core-junit_classes.jar:$dev/usr/lib/java/junit-runner_classes.jar
    dx=$(find "$dev" -name 'dx.jar' | head -n 1)
    [ -s "$dev/usr/lib/java/core-all_classes.jar" ] && [ -n "$dx" ] || { echo "atl.sh: art_standalone-dev without core-all_classes.jar or dx.jar" >&2; exit 1; }

    # The sources meson compiles (src/api-impl/meson.build's srcs).
    python3 -c 'import re,sys; print("\n".join(sys.argv[2]+"/"+f for f in re.findall(r"'"'"'([^'"'"']+\.java)'"'"'", open(sys.argv[1]).read())))' \
        "$src/src/api-impl/meson.build" "$src/src/api-impl" > "$OUT/api-impl.srcs"
    rm -rf "$OUT/api-impl"; mkdir -p "$OUT/api-impl"
    javac -nowarn -bootclasspath "$boot" -source 1.8 -target 1.8 -encoding UTF-8 -Xlint:-options -parameters \
        -d "$OUT/api-impl" @"$OUT/api-impl.srcs"
    java -cp "$dx" com.android.dx.command.Main --dex --output="$TREE/usr/lib/java/dex/android_translation_layer/api-impl.jar" "$OUT/api-impl"

    # libatl_extra.so: the native methods the patch adds (the packaged
    # libtranslation_layer_main.so is built from the unpatched sources),
    # next to that library, where TextView's System.loadLibrary finds it.
    # Against Alpine's GTK headers; it calls only GTK, so no libc.
    "$OUT/apk.static" --arch x86_64 --root "$dev" --usermode --keys-dir "$OUT/keys" \
        -X "$MIRROR/edge/main" -X "$MIRROR/edge/community" -X "$MIRROR/edge/testing" \
        --update-cache --no-scripts --no-progress add gtk4.0-dev
    natives=$(dirname "$(find "$TREE/usr/lib/java" -name libtranslation_layer_main.so | head -n 1)")
    jdk=$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")
    gtkflags=$(PKG_CONFIG_SYSROOT_DIR="$dev" PKG_CONFIG_LIBDIR="$dev/usr/lib/pkgconfig:$dev/usr/share/pkgconfig" \
        pkg-config --cflags gtk4)
    musl-gcc -shared -fPIC -O2 -fno-stack-protector -nostdlib $gtkflags -I"$jdk/include" -I"$jdk/include/linux" \
        -o "$natives/libatl_extra.so" "$HERE/atl/atl-extra.c" \
        -L"$TREE/usr/lib" -l:libgtk-4.so.1 -l:libgobject-2.0.so.0 -Wl,--allow-shlib-undefined
    nm -D --defined-only "$natives/libatl_extra.so" | grep -q native_1setGravity
    # libatl_camera.so: Camera's native methods (V4L2), beside it.
    musl-gcc -shared -fPIC -O2 -fno-stack-protector -nostdlib -I"$jdk/include" -I"$jdk/include/linux" \
        -o "$natives/libatl_camera.so" "$HERE/atl/atl-camera.c"
    nm -D --defined-only "$natives/libatl_camera.so" | grep -q Camera_native_1read
    # libatl_preload.so: fixes to ATL's EGL glue (atl-run preloads it).
    musl-gcc -shared -fPIC -O2 -o "$TREE/usr/lib/libatl_preload.so" "$HERE/atl/atl-preload.c"
    nm -D --defined-only "$TREE/usr/lib/libatl_preload.so" | grep -q bionic_eglGetCurrentSurface
    # A kit to rebuild single classes elsewhere without Alpine: the boot
    # classpath, dx and api-impl's classes (javac against them, then dx).
    rm -rf "$OUT/devkit"; mkdir -p "$OUT/devkit"
    cp "$dev"/usr/lib/java/core-all_classes.jar "$dev"/usr/lib/java/core-junit_classes.jar \
        "$dev"/usr/lib/java/junit-runner_classes.jar "$dx" "$OUT/devkit/"
    (cd "$OUT/api-impl" && jar cf "$OUT/devkit/api-impl-classes.jar" .)
    tar -C "$OUT" -cJf "$OUT/atl-devkit.tar.xz" devkit
    rm -rf "$OUT/api-impl" "$OUT/devkit" "$src"

    # wolfssljni-hostdex.jar (the apps' TLS) built again from art_standalone
    # at the commit Alpine packaged, with atl/wolfssljni.patch: setting a
    # session context's timeout threw on sessions already closed, and
    # stopped F-Droid while it was fetching its repositories.
    art=$(awk '/^P:art_standalone$/{f=1} f&&/^c:/{print substr($0,3); exit}' "$TREE/lib/apk/db/installed")
    acommit=$(curl -sSf "$APORTS/$art/testing/art_standalone/APKBUILD" | sed -n 's/^_commit="*\([0-9a-f]\{7,\}\)"*.*/\1/p')
    [ -n "$acommit" ] || { echo "atl.sh: no art_standalone commit in aports $art" >&2; exit 1; }
    echo "art_standalone $acommit (aports $art)"
    wsrc=$OUT/art-src
    rm -rf "$wsrc"; mkdir -p "$wsrc"
    git -C "$wsrc" init -q
    git -C "$wsrc" sparse-checkout set external/wolfssljni/src/java
    git -C "$wsrc" fetch -q --depth 1 --filter=blob:none https://gitlab.com/android_translation_layer/art_standalone.git "$acommit"
    git -C "$wsrc" checkout -q FETCH_HEAD
    git -C "$wsrc" apply "$HERE/atl/wolfssljni.patch"
    find "$wsrc/external/wolfssljni/src/java" -name '*.java' ! -name WolfSSLJDK8Helper.java > "$OUT/wolfssljni.srcs"
    rm -rf "$OUT/wolfssljni"; mkdir -p "$OUT/wolfssljni"
    javac -nowarn -bootclasspath "$boot" -source 1.8 -target 1.8 -encoding UTF-8 -Xlint:-options \
        -d "$OUT/wolfssljni" @"$OUT/wolfssljni.srcs"
    java -cp "$dx" com.android.dx.command.Main --dex --output="$TREE/usr/lib/java/dex/art/wolfssljni-hostdex.jar" "$OUT/wolfssljni"
    rm -rf "$OUT/wolfssljni" "$OUT/wolfssljni.srcs" "$dev" "$wsrc"
}
atl_api_impl

# What the packages' triggers would have done (--no-scripts leaves them
# out): without the MIME database and gdk-pixbuf's loader cache no image
# decoded ("Couldn't recognize the image file format"), so apps had no
# icons and crashed on drawables; then GSettings' schemas, GIO's modules,
# the font and icon caches. Run inside the tree, as root (chroot).
SU=; [ "$(id -u)" = 0 ] || SU=sudo
$SU chroot "$TREE" /usr/bin/update-mime-database /usr/share/mime
$SU chroot "$TREE" /usr/bin/gdk-pixbuf-query-loaders --update-cache
$SU chroot "$TREE" /usr/bin/glib-compile-schemas /usr/share/glib-2.0/schemas 2>/dev/null
$SU chroot "$TREE" /usr/bin/gio-querymodules /usr/lib/gio/modules
$SU chroot "$TREE" /usr/bin/fc-cache --system-only
for d in "$TREE"/usr/share/icons/*/; do
    [ -f "$d/index.theme" ] && $SU chroot "$TREE" /usr/bin/gtk-update-icon-cache -q -t -f "/usr/share/icons/$(basename "$d")"
done
# busybox's applets (ls, head…), for atl-run --exec /bin/sh.
$SU chroot "$TREE" /bin/busybox --install -s
$SU chown -R "$(id -u):$(id -g)" "$TREE"
rm -rf "$TREE/var/cache/apk" "$TREE/etc/apk/keys"
mkdir -p "$TREE/etc/apk/keys" && cp "$OUT/keys"/*.pub "$TREE/etc/apk/keys/"

# Absolute links made relative to where they are.
find "$TREE" -type l | while read -r link; do
    to=$(readlink "$link")
    case $to in
        /*) rel=$(realpath -m --relative-to="$(dirname "$link")" "$TREE$to"); ln -sfn "$rel" "$link" ;;
    esac
done

# Trusted roots for the apps' TLS (wolfJSSE): it looks for them in
# /etc/ssl/certs/java/cacerts as a KeyStore of ART's default type, JKS, and
# without one every HTTPS connection failed (certificate verify failed,
# -188). Written from the tree's CA bundle.
mkdir -p "$TREE/etc/ssl/certs/java"
java "$HERE/atl/CaStore.java" "$TREE/etc/ssl/certs/ca-certificates.crt" "$TREE/etc/ssl/certs/java/cacerts"
# Time zones for ART's libcore, which looks for Android's tzdata file in
# $ANDROID_DATA/misc/zoneinfo/current (atl-run sets ANDROID_DATA). Without it
# every app ran in UTC ("Couldn't find any tzdata file!").
zones="$TREE/usr/share/android/misc/zoneinfo/current"
mkdir -p "$zones"
tab="$TREE/usr/share/zoneinfo/zone.tab"
[ -f "$tab" ] || tab=/usr/share/zoneinfo/zone.tab
java "$HERE/atl/ZoneData.java" "$zones/tzdata" "$tab"

# Android's typefaces by name (Roboto…) as the tree's DejaVu.
cp "$HERE/atl/fonts-local.conf" "$TREE/etc/fonts/local.conf"
musl-gcc -static -O2 -o "$TREE/atl-run" "$HERE/atl/atl-run.c"
strip "$TREE/atl-run"
# atl-netcheck: what GLib's network monitor says, against the tree's GLib.
mkdir -p "$TREE/usr/local/bin"
musl-gcc -O2 -o "$TREE/usr/local/bin/atl-netcheck" "$HERE/atl/atl-netcheck.c" -L"$TREE/usr/lib" \
    -l:libgio-2.0.so.0 -l:libgobject-2.0.so.0 -Wl,--dynamic-linker=/lib/ld-musl-x86_64.so.1 \
    -Wl,--allow-shlib-undefined -Wl,-rpath-link="$TREE/usr/lib:$TREE/lib"
# Under a top folder of its own, which the store leaves out as it unpacks
# into /opt/android. S: not the targets of symbolic links, which would
# turn ../x into android./x.
tar -C "$TREE" --transform 's,^\.,android,S' -cJf "$OUT/android-atl.tar.xz" .
echo "sha256 $(sha256sum "$OUT/android-atl.tar.xz" | cut -d' ' -f1)"
echo "bytes $(stat -c %s "$OUT/android-atl.tar.xz")"
"$OUT/apk.static" --root "$TREE" info -v 2>/dev/null | grep -E '^(android-translation-layer|art_standalone)-' || true
