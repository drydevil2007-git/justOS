#!/bin/sh
# Wine's DLLs that justOS changes (the 64-bit ones, of Windows's side)
# built from Wine's own sources with its patches (tools/linux/wine/*.patch),
# in place of Debian's in the tree:
#  - ntdll-privatepath.patch: programs find the assemblies their
#    <exe>.config puts in a folder of their own (AutoCAD's installer,
#    Setup.exe.config: privatePath="ODIS");
#  - coremessaging-dispatcherqueue.patch (coremessaging.dll): the
#    Windows.System.DispatcherQueue classes and a real
#    CreateDispatcherQueueController (a queue per thread on a message-only
#    window, with timers); Word and Excel of Office 2019 / 365 stopped on
#    their first start without them;
#  - ntdll-chromium-nogpu.patch: programs built on Chromium (Electron,
#    CEF, and the browsers: Chromium, Chrome, Edge) draw in software
#    inside the process that owns their window:
#    Skia on llvmpipe fails and leaves their windows black (Joplin, which
#    refuses switches it does not know, gets them written with a slash);
#  - stubs-electron.patch: functions Wine 10.0 leaves out (pen and touch
#    devices, snapped windows, conditional ACEs, AppContainer SIDs, UI
#    Automation) answer "not here", as Windows does without them. Chromium
#    (Electron, so AutoCAD's sign-in window) loads them when first called
#    and stops the program on purpose when one is missing;
#  - cryptnet-cache-only-fetch.patch: a revocation check asked of the
#    cache alone fetches the status (Windows has it from the OCSP response
#    the server staples to the handshake; Discord's updater failed with
#    CERT_E_REVOCATION_FAILURE for updates.discord.com). crypt32 stays
#    Debian's: Office's Click-to-Run service patches its code in memory
#    and ended on an invalid instruction in a build of it from here;
#  - ieframe-intshcut-save.patch: an Internet shortcut (.url) is saved
#    while its caller still holds its properties open (Node.js's installer,
#    through WiX, rolled back with 1603);
#  - wintrust-msix-timestamp.patch: WinVerifyTrust takes the signature of
#    an MSIX package (AppxSignature.p7x, given as a blob, as the MSIX SDK
#    does) and checks a signature at the time of its RFC 3161 time stamp,
#    once the stamp is verified (its signature, its digest, that it stamps
#    that signature, and a time stamping authority trusted then), as
#    Windows does: AutoCAD's packages are signed with a certificate that
#    has since expired, and without this the installer stops (0x8bad0042);
#  - kernelbase-regf-hives.patch: RegLoadAppKeyW (a stub in Wine 10.0,
#    with a made-up handle) and RegLoadKeyW read Windows's binary hives
#    ("regf": the Registry.dat of an MSIX package) into a volatile key of
#    Wine's registry, whose server reads only its own text format. AutoCAD's
#    packages put their registry so, and without this the installer stops
#    in WriteAdIXRegistry (0x80070006, invalid handle);
#  - server-services-session0.patch (the wineserver, a Unix program, also
#    built here in place of Debian's wineserver64, same version and paths):
#    the list of processes puts services.exe in session 0, as on Windows.
#    Services written in Go (AutoCAD's CER service) or .NET look for a
#    parent services.exe in session 0 before they talk to it as services;
#    in Wine every process is in session 1, so they ran as console
#    programs and their installers failed (error 1053, then MSI 1627);
#  - kernelbase-symlinks.patch (with cmd.exe, also built here):
#    CreateSymbolicLinkW (a stub in Wine 10.0), cmd's mklink /J and
#    FSCTL_SET_REPARSE_POINT (junctions and symbolic links) make a Unix
#    symbolic link with /usr/bin/ln. AutoCAD's Identity Manager and its
#    Licensing Service make junctions for their Current folders, and
#    without them all of AutoCAD's install rolls back;
#  - taskkill-all-instances.patch (taskkill.exe, also built here):
#    taskkill /im kills every process of that name, as on Windows; Wine's
#    marked only the first, so VSCodium's second main process (and its
#    window) outlived taskkill /f /t /im VSCodium.exe;
#  - rpcrt4-ncalrpc-noauth.patch: without NTLM (Samba's ntlm_auth, not in
#    justOS), a local RPC call (ncalrpc) that asks for it goes without
#    authentication, as the server's registration does, instead of failing
#    with 1747: Microsoft 365's installer (OfficeClickToRun) talks so
#    between its own processes;
#  - failfast-says-why.patch: a program that ends by RaiseFailFastException
#    leaves in the log the code, its parameters and where it was called from;
#  - riched20-readable-text.patch: a document's text colour that its
#    background hides (black RTF licences on the dark theme) takes the
#    theme's text colour;
#  - riched20-scrollbar-loop.patch: showing a scroll bar resizes the
#    control, its WM_SIZE rewraps the text and hides the bar again, without
#    end: past four levels the bars stay as they are, so Adobe Acrobat's
#    start window no longer runs its thread out of stack;
#  - server-stack-size.patch: the wineserver reports at least 8 MiB of
#    stack reserve for 64-bit images, so the main thread and threads made
#    without a size get that much: nested window callbacks run on it and
#    take more room than on Windows (Adobe Acrobat's start window ran out
#    of its 1 MiB);
#  - ntdll-trailing-dots.patch: the dots and spaces at the end of the
#    elements of a \\?\ path go as in DOS paths, so the folder that
#    Discord's installer (Squirrel, under Mono) makes as "Discord Inc." is
#    the "Discord Inc" it then writes its Start menu shortcut into;
#  - ntdll-volume-hardlinks.patch: a volume Wine calls NTFS says it takes
#    hard links (FILE_SUPPORTS_HARD_LINKS), which Wine makes, so installers
#    that put their files in place as hard links go ahead;
#  - msxml3-xml-namespaces.patch: the xml of an element declares the
#    namespaces it takes from its ancestors, as Windows does; without it
#    Microsoft 365's installation stops at 63% (error 17002);
#  - msxml3-schema-unicode-escapes.patch: \uXXXX in a schema's patterns,
#    which MSXML takes and libxml2 does not, stands for the character, so
#    App-V's schema loads (Microsoft 365 again, error 17002);
#  - sppc-licenses.patch: licenses are taken without a licensing service,
#    so Office's integrator installs them (Microsoft 365 at 92%, 17002);
#  - sppc-licensing-status.patch: the licensing status is an empty list, not
#    an error;
#  - appxdeploymentclient-packagemanager6.patch: the package manager has
#    IPackageManager6, so Office's service no longer crashes at 95%;
#  - ntdll-new-security-object.patch: valid descriptors are called valid
#    and new ones are whole, so offreg.dll opens the hives it writes and
#    Office's virtual registry is kept (Word started and exited at once);
#  - combase-activation-filter.patch: CoRegisterActivationFilter, which
#    Word, Excel and PowerPoint call at start (exception 0xc06d007f);
#  - kernelbase-threadpool-ex.patch: SetThreadpoolTimerEx and
#    SetThreadpoolWaitEx (Windows 8), which Wine 10.0 leaves out: Zoom
#    stops at its first call;
#  - kernelbase-process-group-affinity.patch: GetProcessGroupAffinity
#    answers group 0, the only one; Java warned at start that the call is
#    not implemented;
#  - gdi32-d3dkmt-scheduling-priority.patch:
#    D3DKMTSetProcessSchedulingPriorityClass and its Get counterpart, which
#    OBS Studio calls once Direct3D 11 is up (it stopped there);
#  - dxgi-swapchain-frame-latency-waitable.patch: the frame latency
#    waitable object of D3D11 swap chains, a semaphore freed by each
#    Present; OBS Studio's preview stayed black without it;
#  - kernel32-set-file-short-name.patch: SetFileShortNameA/W, which Word
#    calls at start, exist and fail as on a volume without short names;
#  - msvcp140-tzdb.patch: std::chrono's time zone database (Word asks for
#    it at start) from the Windows zones, with IANA names mapped as CLDR does;
#  - d3d11-shared-resources.patch: textures shared by handle between the
#    Direct3D devices of a program (Office draws on one, composes on another);
#  - d3d11-version5.patch: the device and its context up to ID3D11Device5 and
#    ID3D11DeviceContext4, as in the newer Wine (its d3d11 as a whole needs its
#    wined3d too), with the contexts, Flush1 and rasterizer states working and
#    fences, tiles and the views' newer descriptions refused; Paint.NET closed
#    without them;
#  - dxgi-sequential-keep-contents.patch: after a present the back buffer of a
#    sequential swap chain holds the frame presented, which Office draws on;
#  - dxgi-version5.patch: the DXGI device up to IDXGIDevice4; memory offered
#    is never taken, so what is reclaimed is as it was;
#  - dxgi-warp-adapter.patch: EnumWarpAdapter gives the first adapter; Paint.NET
#    stopped without one;
#  - windows.web-json.patch: Windows's JSON classes (Windows.Data.Json), with
#    which the steps of PowerToys' setup write settings; objects and arrays
#    returned E_NOTIMPL;
#  - d3dcompiler-min-feature-level.patch: the least card a compiled shader
#    needs and the features it asks for (ID3D11ShaderReflection), which
#    Paint.NET's effects ask of each of their shaders;
#  - dxgi-removal-support.patch: a program can say that it copes with a card
#    which goes away, and ask whether an output puts pictures together;
#  - ntdll-active-context-information.patch: a function of ntdll.dll without
#    which WinUI 3 programs end, as Wine 11 has it;
#  - winui3-ui-settings.patch: windows.ui.dll as in Wine 11: programs can ask
#    to be told of new colours, and whether the contrast is high;
#  - windowscodecs-format-colors.patch: the colours (an ICC profile) a pixel
#    format is in, sRGB or scRGB; without, those of Paint.NET's effects that
#    convert colours were not made;
#  - winui3-small-classes.patch: two classes PowerToys ended without: the
#    virtual desktops (IVirtualDesktopManager: there is one, with every window
#    on it) in shell32.dll, Windows.UI.ColorHelper and Colors in windows.ui.dll;
#  - winui3-windows-app-sdk.patch (with bcp47mrm, elscore, ninput, dcomp,
#    profapi, wintypes, dwmapi and apisetschema, also built here): what else
#    those libraries import and Wine 10.0 has only as a stub that ends the
#    program, or not at all. ntdll's generic tables and fast activation of
#    contexts are of Wine 11; combase keeps errors with their message;
#  - winui3-windows-ui-composition.patch: DirectComposition (dcomp.dll), which
#    Wine has only as a stub: windows drawn as trees of visuals, by Direct2D,
#    with swap chains for composition (dxgi), surfaces and clips; and on it
#    the classes of Windows.UI.Composition that show a swap chain or a colour
#    in a window, which Paint.NET's canvas is. Animations are at their end at
#    once, and the methods are in the order of Microsoft's headers;
#  - winui3-windows-ui-visual2.patch: a visual's size and place as a part of
#    its parent's (the root's: of the window's), laid out again with it, which
#    the Windows App SDK asks its containers for, and ICompositor5;
#  - winui3-windows-zz-feedback.patch: user32 has the settings of the marks
#    under a finger (there are none), which Paint.NET calls for each window;
#  - winui3-windows-zz-ports.patch: the context sent with an ALPC request comes
#    back with its reply; WINEDEBUG=+alpc shows the messages;
#  - winui3-windows-waits.patch: a wait completion packet lets its object go
#    when the wait is over; what is sent at an ALPC port that clients connect to
#    comes back to it, and a refused message is logged;
#  - winui3-wait-ports.patch: ntdll.dll has ALPC ports, which carry messages within
#    a process: every WinUI 3 program makes one, connects to it, and ends
#    without. The attributes of messages are of Wine 11. The wineserver has
#    the directory of their names, \RPC Control;
#  - winui3-wait-packets.patch: what the libraries of WinUI 3 (the Windows
#    App SDK: PowerToys' windows) call and Wine lacks, where the program
#    ended: wait completion packets, in ntdll.dll on its thread pool (the
#    system calls' numbers stay those of Debian's ntdll.so), and small
#    answers of kernelbase, user32, uxtheme, shcore and powrprof (no
#    packages, no animations in the themes); ALPC only says it is not there;
#  - uianimation-animate.patch: Windows's animations (UIAnimation), which
#    Paint.NET's controls fade with; Wine's returned E_NOTIMPL;
#  - windows-storage-datawriter.patch: Windows.Storage.Streams.DataWriter,
#    which Telegram Desktop creates when it starts (it closed at once
#    without it); what is written is kept in memory;
#  - mspatcha-pa19-pe32.patch: patches (PA19) of 32-bit PE files apply:
#    the old file is normalized and, with a rift table, moved to the new
#    layout as the encoder did (Adobe Reader's updates);
#  - msi-create-missing-folder.patch: a component's folder removed since it
#    was created is created again before files go there;
#  - zz-msi-keep-unpatched.patch: with WINE_MSI_KEEP_UNPATCHED set, a file
#    whose patch fails stays at its old version and the install goes on;
#  - services-desktop-display.patch (services.exe, also built here): with a
#    display, services run on the user's desktop with the variables of its
#    driver, not in a window station of their own where Wine has only its
#    null driver: the Epic Games Launcher's updater service (an Unreal
#    program) got no OpenGL pixel format for Direct3D there, crashed, and
#    the launcher downloaded its update again and again;
#  - winemenubuilder-wait-for-icon.patch (winemenubuilder.exe, also built
#    here): a shortcut whose icon file is not there yet (an installer writes
#    its icons after its shortcuts) waits for the installer to end, rather
#    than keep Wine's generic icon (Adobe Acrobat's in the dock);
#  - winewayland-client-stacking.patch (winewayland.so, the Wayland driver,
#    a Unix library also built here in place of Debian's): the surfaces of
#    windows drawn with OpenGL or Direct3D are stacked as their windows, a
#    child above its parent; Excel's sheet stayed blank under its desk.
#    The driver must lay out the table of OpenGL functions as Debian's
#    opengl32.so does: Debian makes wgl_driver.h anew from the registry of
#    its khronos-api package (debian-opengl-generate.patch), so the same is
#    done here with khronos-api 4.6+git20220505-1, the one Debian's wine
#    10.0~repack-6 was built with (from deb.debian.org, checked against its
#    SHA-256). It needs Wayland's, xkbcommon's and EGL's headers (Debian
#    and Ubuntu: libwayland-dev libxkbcommon-dev libxkbregistry-dev
#    libegl-dev) and Perl's XML::LibXML (libxml-libxml-perl); without them
#    Debian's driver stays;
#  - winewayland-clipboard.patch (the same winewayland.so): the clipboard,
#    which Wine 10.0's Wayland driver did not have: text copied in a Windows
#    program goes to justOS's clipboard (through justwl's data device) and
#    text copied in justOS comes into Windows programs;
#  - winewayland-placement.patch (the same winewayland.so): the owner of a
#    window and its place over it go to justwl, and to the desktop (Paint.NET's
#    tools were piled up in a corner);
#  - winewayland-minimize.patch (the same winewayland.so): a minimized
#    window is minimized on the desktop (it stayed there as an empty frame
#    of 160x24, its iconic caption) and restored when the desktop gives it
#    back;
#  - shell32-user-program-files.patch (shell32.dll, also built here for
#    32-bit programs, see below): FOLDERID_UserProgramFiles and its Common
#    folder have a path, %LOCALAPPDATA%\Programs, as on Windows; Inno Setup
#    installers that install for one user (Visual Studio Code's) stopped
#    with "Failed to expand shell folder constant userpf".
#  - shell32-shelllink-propertystore.patch (shell32.dll): a shortcut's
#    property store keeps the values set on it, and a key never set reads
#    as empty; Electron's shell.readShortcutLink (Discord) gave up on every
#    shortcut because the AppUserModelID could not be read.
#  - windows10-22h2.patch (ntdll.dll, kernelbase.dll): Windows 10 is
#    22H2, build 19045 (Wine 10.0 says 19043, 21H1; Paint.NET 5 wants
#    21H2 or later); wine.inf's CurrentBuild, DisplayVersion and ReleaseId
#    are set to the same at the end of this script.
#  - dwrite (also for 32-bit programs) is the one of the newer Wine, as
#    d2d1 below, with newer/dwrite.patch: DirectWrite's system collection takes the fonts in %windir%\fonts
#    that the registry's font list does not name, as Windows lists every
#    font installed there; with only Wine's own, programs built on
#    Chromium (Visual Studio Code, Discord, Steam) found no typeface and
#    recursed on the system font until the stack overflowed.
#  - bcp47langs-user-languages.patch (bcp47langs.dll): GetUserLanguages,
#    the user's languages in one string (Autodesk Fusion and AutoCAD 2027
#    ask at start and stopped there, a stub in Wine 10.0).
#  - comctl32-toolbar-deleted-text.patch (comctl32.dll, also for 32-bit
#    programs): a toolbar button got, deleted and inserted again, as MFC
#    does to change one, keeps its text (WinMerge's menu bar was blank).
#  - bcdboot-program.patch (bcdboot.exe, new): a version and nothing to do;
#    Rufus reads its version at start and crashed without it.
#  - d2d1 (Direct2D) is the one of a newer Wine (NEWER below: its folder of
#    sources and its interfaces, put in Wine 10.0's sources and built with
#    them), with the patches in tools/linux/wine/newer on top: Wine 10.0
#    knows six of Direct2D's built-in effects and crashes when an effect's
#    input is taken away (Paint.NET). No Wine draws effects, layers,
#    blend modes or dashed lines, nor combines geometries:
#    newer/d2d1/effect_render.c, effect_objects.c and geometry_ops.c do.
#    newer/d2d1-newer-context.patch: the later revisions of the context that a
#    program's own effects are given (ID2D1EffectContext1 and 2); each of
#    Paint.NET's asks for the second, and none was made without;
#    newer/d2d1-own-device.patch: the device Direct2D makes for itself is the
#    best the card can do, as on Windows, not one of Direct3D 10.0, which
#    refuses shaders of model 5 (Paint.NET's);
#    newer/d2d1-target-lists.patch: a command list may become the target while
#    drawing, takes commands until it is closed, and then is no target any more
#    (Paint.NET's buttons ended the program);
#    newer/d2d1-text-on-dc.patch: drawing on a GDI device context goes over
#    what it has, also when begun through ID2D1DeviceContext (the black boxes
#    behind the texts of Paint.NET's menus);
#    newer/d2d1-shared-locks.patch: bitmaps of the locked pixels of a WIC
#    bitmap (CreateSharedBitmap), with which Paint.NET draws its background;
#
# The DLLs in DLLS32 are built for 32-bit programs too (i386-windows, used
# by 32-bit programs in Wine's WoW64 mode), with a MinGW compiler for i686
# (Debian and Ubuntu: gcc-mingw-w64-i686); without it they stay Debian's
# for those programs and a warning says so. ntdll is one of them: the
# installers of Discord (Squirrel's Update.exe) and Steam are 32-bit.
# riched20 too: the 32-bit programs' rich edit controls (installers'
# licences) take the patched one as the 64-bit ones do.
#
# Of Debian's patches of Wine 10.0, the one for binutils 2.44 changes how
# winebuild lays out delay imports (without it the build's ntdll.dll
# crashes in LdrResolveDelayLoadedAPI with DLLs built so, as Debian's are):
# it is here as debian-binutils2.44.patch, from Debian's wine 10.0~repack-6
# (LGPL, like Wine). So is debian-temporary-directory.patch, for the
# wineserver: Debian's ntdll.so looks for the server in a directory of its
# own (/tmp/wine-XXXXXX), and the wineserver built here must make the same
# one; and debian-protocol-version.patch gives it Debian's protocol number
# (1: Debian makes server_protocol.h anew, Wine's release says 855). The
# others change only ntdll's Unix side (ntdll.so,
# which stays Debian's), so Wine's 10.0 release with these patches builds
# the same Windows side as Debian's plus the changes. It is built only when
# the tree has Wine 10.0, and needs a MinGW compiler for x86_64 (Debian and
# Ubuntu: gcc-mingw-w64-x86-64), flex and bison; without them the tree
# keeps Debian's ntdll.dll and a warning says so.
#
# The source comes from dl.winehq.org, checked against its SHA-256, and is
# kept in the cache folder with the build (a second run only copies).
#
# Usage: tools/linux/winentdll.sh <tree> [cache]   (default build/winentdll)
set -eu
OUT=${1:?usage: winentdll.sh <tree> [cache]}
CACHE=${2:-build/winentdll}
HERE=$(cd "$(dirname "$0")" && pwd)
VERSION=10.0
SUM=c5e0b3f5f7efafb30e9cd4d9c624b85c583171d33549d933cd3402f341ac3601
WIN=$OUT/usr/lib/x86_64-linux-gnu/wine/x86_64-windows
NEWER=11.23
NEWER_SUM=b3eeee8837383b3eefb65e5b95851a2568d1dc54702cb100207dd0082b1a227f
KHRONOS=khronos-api_4.6+git20220505-1_all.deb
KHRONOS_SUM=8564a5c60381df8b5dd789429e1fcac88901401ec4da40acdf6d64ded227ca81
DLLS="ntdll coremessaging gdi32 cryptnet shell32 ieframe user32 advapi32 userenv uiautomationcore wintrust kernelbase rpcrt4 riched20 msxml3 sppc appxdeploymentclient combase ole32 kernel32 msvcp140_atomic_wait dxgi d3d11 mspatcha msi windows.storage.applicationdata dwrite bcp47langs d2d1 comctl32 uianimation windows.web uxtheme shcore powrprof windows.ui windowscodecs d3dcompiler_47 ninput dcomp profapi bcp47mrm elscore wintypes dwmapi apisetschema"
DLLS32="ntdll shell32 dwrite riched20 d2d1 comctl32 uianimation"
PROGRAMS="cmd taskkill winemenubuilder services bcdboot"
WIN32=$OUT/usr/lib/x86_64-linux-gnu/wine/i386-windows

[ -f "$WIN/ntdll.dll" ] || exit 0
if ! grep -q "^wine $VERSION~" "$OUT/usr/PACKAGES" 2>/dev/null; then
    echo "winentdll: the tree's Wine is not $VERSION, its ntdll.dll stays Debian's" >&2
    exit 0
fi
for tool in x86_64-w64-mingw32-gcc flex bison; do
    if ! command -v $tool > /dev/null; then
        echo "winentdll: warning: no $tool, ntdll.dll stays Debian's (programs that keep their assemblies in a folder of their own will not start)" >&2
        exit 0
    fi
done

# The Wayland driver, when its headers are here (else Debian's stays).
WAYLAND=no
if pkg-config --exists wayland-client wayland-egl xkbcommon xkbregistry egl 2>/dev/null \
   && command -v wayland-scanner > /dev/null && perl -MXML::LibXML -e 1 2>/dev/null; then
    WAYLAND=yes
else
    echo "winentdll: warning: no Wayland, xkbcommon or EGL headers or no XML::LibXML, winewayland.so stays Debian's (Excel's sheet stays blank)" >&2
fi

# Vulkan in the Wayland driver (Vulkan surfaces of windows: DXVK, vkd3d,
# winevulkan): needs libvulkan's development link (libvulkan-dev).
VK=--without-vulkan
if [ $WAYLAND = yes ]; then
    if pkg-config --exists vulkan 2>/dev/null; then
        VK=--with-vulkan
    else
        echo "winentdll: warning: no libvulkan-dev, winewayland.so is built without Vulkan (DXVK and Direct3D 12 will not start)" >&2
    fi
fi

ARCHS=x86_64
if command -v i686-w64-mingw32-gcc > /dev/null && [ -d "$WIN32" ]; then
    ARCHS=i386,x86_64
else
    echo "winentdll: warning: no i686-w64-mingw32-gcc (or no 32-bit Wine), $DLLS32 stay Debian's for 32-bit programs" >&2
    DLLS32=
fi

mkdir -p "$CACHE"
CACHE=$(cd "$CACHE" && pwd)
# The build is kept for these patches: any change to them builds again.
STAMP=$( (cat "$HERE"/wine/*.patch; cat "$HERE"/wine/newer/*.patch "$HERE"/wine/newer/d2d1/*; echo "$NEWER $DLLS / $DLLS32 / $PROGRAMS") | sha256sum | cut -c1-16)
[ $WAYLAND = no ] || STAMP=$STAMP-wl
[ $VK = --without-vulkan ] || STAMP=$STAMP-vk
BUILT=$CACHE/dlls-$STAMP
if [ ! -d "$BUILT" ]; then
    TAR=$CACHE/wine-$VERSION.tar.xz
    if [ ! -f "$TAR" ] || ! echo "$SUM  $TAR" | sha256sum -c --status; then
        echo "winentdll: downloading wine-$VERSION.tar.xz"
        curl -sSfL -o "$TAR.part" "https://dl.winehq.org/wine/source/$VERSION/wine-$VERSION.tar.xz"
        echo "$SUM  $TAR.part" | sha256sum -c --status || { echo "winentdll: wine-$VERSION.tar.xz: wrong SHA-256" >&2; rm -f "$TAR.part"; exit 1; }
        mv "$TAR.part" "$TAR"
    fi
    rm -rf "$CACHE/src" "$CACHE/build"
    mkdir -p "$CACHE/src" "$CACHE/build"
    tar -xJf "$TAR" -C "$CACHE/src"
    for p in "$HERE"/wine/*.patch; do
        patch -d "$CACHE/src/wine-$VERSION" -p1 -s < "$p"
    done
    # Direct2D of the newer Wine.
    NEW=$CACHE/wine-$NEWER.tar.xz
    if [ ! -f "$NEW" ] || ! echo "$NEWER_SUM  $NEW" | sha256sum -c --status; then
        echo "winentdll: downloading wine-$NEWER.tar.xz"
        curl -sSfL -o "$NEW.part" "https://dl.winehq.org/wine/source/${NEWER%%.*}.x/wine-$NEWER.tar.xz"
        echo "$NEWER_SUM  $NEW.part" | sha256sum -c --status || { echo "winentdll: wine-$NEWER.tar.xz: wrong SHA-256" >&2; rm -f "$NEW.part"; exit 1; }
        mv "$NEW.part" "$NEW"
    fi
    mkdir -p "$CACHE/src/newer"
    tar -xJf "$NEW" -C "$CACHE/src/newer" --strip-components=1 "wine-$NEWER/dlls/d2d1" "wine-$NEWER/dlls/dwrite" "wine-$NEWER/include"
    W=$CACHE/src/wine-$VERSION
    cp "$CACHE"/src/newer/dlls/d2d1/*.[ch] "$W/dlls/d2d1/"
    # Not freetype.c: dwrite.so is Debian's, of Wine 10.0.
    rm "$CACHE/src/newer/dlls/dwrite/freetype.c"
    cp "$CACHE"/src/newer/dlls/dwrite/*.[ch] "$W/dlls/dwrite/"
    for i in d2d1_1 d2d1_2 d2d1_3 d2d1effects; do cp "$CACHE/src/newer/include/$i.idl" "$W/include/"; done
    sed -i 's/^\tmesh\.c \\$/&\n\tsprite_batch.c \\/; s/^\teffect\.c \\$/&\n\teffect_objects.c \\\n\teffect_render.c \\/; s/^\tgeometry\.c \\$/&\n\tgeometry_ops.c \\/' "$W/dlls/d2d1/Makefile.in"
    for p in "$HERE"/wine/newer/*.patch; do patch -d "$W" -p1 -s < "$p"; done
    cp "$HERE"/wine/newer/d2d1/*.c "$W/dlls/d2d1/"
    rm -rf "$CACHE/src/newer"
    GL=--without-opengl; WL=--without-wayland; UNIX=
    if [ $WAYLAND = yes ]; then
        DEB=$CACHE/$KHRONOS
        if [ ! -f "$DEB" ] || ! echo "$KHRONOS_SUM  $DEB" | sha256sum -c --status; then
            echo "winentdll: downloading $KHRONOS"
            curl -sSfL -o "$DEB.part" "https://deb.debian.org/debian/pool/main/k/khronos-api/$KHRONOS"
            echo "$KHRONOS_SUM  $DEB.part" | sha256sum -c --status || { echo "winentdll: $KHRONOS: wrong SHA-256" >&2; rm -f "$DEB.part"; exit 1; }
            mv "$DEB.part" "$DEB"
        fi
        rm -rf "$CACHE/khronos" && mkdir -p "$CACHE/khronos"
        (cd "$CACHE/khronos" && ar x "$DEB" && tar -xf data.tar.*)
        sed -i "s#/usr/share/khronos-api/#$CACHE/khronos/usr/share/khronos-api/#" "$CACHE/src/wine-$VERSION/dlls/opengl32/make_opengl"
        (cd "$CACHE/src/wine-$VERSION/dlls/opengl32" && ./make_opengl)
        GL=--with-opengl; WL=--with-wayland; UNIX=dlls/winewayland.drv/winewayland.so
    fi
    echo "winentdll: building $DLLS $PROGRAMS (log: $CACHE/build/build.log)"
    # Only what these DLLs need: no Unix libraries, x86_64 (and i386 for DLLS32).
    # Debian's paths, for the wineserver (it finds its NLS files by them).
    (cd "$CACHE/build" && "$CACHE/src/wine-$VERSION/configure" --enable-win64 --enable-archs=$ARCHS \
        --prefix=/usr --bindir=/usr/lib/wine --datadir=/usr/share/wine \
        --without-x --without-freetype --without-gstreamer --without-cups --without-sane --without-krb5 \
        --without-gphoto --without-pulse --without-alsa $VK $GL $WL \
        --without-dbus --without-netapi --without-unwind --without-gnutls --without-pcap --without-usb \
        --without-v4l2 --without-udev --without-capi --without-sdl --without-osmesa --without-ffmpeg \
        > build.log 2>&1 && make -j"$(nproc)" $(for d in $DLLS; do echo dlls/$d/x86_64-windows/$d.dll; done) $(for d in $DLLS32; do echo dlls/$d/i386-windows/$d.dll; done) $(for d in $PROGRAMS; do echo programs/$d/x86_64-windows/$d.exe; done) server/wineserver $UNIX >> build.log 2>&1) \
        || { echo "winentdll: the build failed, see $CACHE/build/build.log; its errors:" >&2
             grep -a -B2 -A6 "error:" "$CACHE/build/build.log" | head -60 >&2
             tail -15 "$CACHE/build/build.log" >&2; exit 1; }
    mkdir -p "$BUILT.part"
    for d in $DLLS; do cp "$CACHE/build/dlls/$d/x86_64-windows/$d.dll" "$BUILT.part/"; done
    for d in $PROGRAMS; do cp "$CACHE/build/programs/$d/x86_64-windows/$d.exe" "$BUILT.part/"; done
    for d in $DLLS32; do mkdir -p "$BUILT.part/i386" && cp "$CACHE/build/dlls/$d/i386-windows/$d.dll" "$BUILT.part/i386/"; done
    cp "$CACHE/build/server/wineserver" "$BUILT.part/wineserver64"
    strip "$BUILT.part/wineserver64" 2>/dev/null || true
    if [ -n "$UNIX" ]; then
        cp "$CACHE/build/$UNIX" "$BUILT.part/winewayland.so"
        strip "$BUILT.part/winewayland.so" 2>/dev/null || true
    fi
    mv "$BUILT.part" "$BUILT"
    rm -rf "$CACHE/src" "$CACHE/build" "$CACHE/khronos"
fi
for d in $DLLS; do cp "$BUILT/$d.dll" "$WIN/$d.dll"; done
for d in $PROGRAMS; do cp "$BUILT/$d.exe" "$WIN/$d.exe"; done
for d in $DLLS32; do cp "$BUILT/i386/$d.dll" "$WIN32/$d.dll"; done
if [ -f "$OUT/usr/lib/wine/wineserver64" ]; then
    cp "$BUILT/wineserver64" "$OUT/usr/lib/wine/wineserver64"
fi
UNIXDIR=$OUT/usr/lib/x86_64-linux-gnu/wine/x86_64-unix
WLDRV=
if [ -f "$BUILT/winewayland.so" ] && [ -f "$UNIXDIR/winewayland.so" ]; then
    cp "$BUILT/winewayland.so" "$UNIXDIR/winewayland.so"
    WLDRV=", winewayland.so"
fi
# Windows 10 22H2 in the registry too (windows10-22h2.patch): ntdll takes
# the version from wine.inf's CurrentBuild before its own.
# A program that brings its own ICU (icuuc.dll and icuin.dll next to it,
# Autodesk Fusion's, with ICU's C++ functions) gets it, and not Wine's,
# which has only the C ones Windows has.
# Wine's own tray (a small untitled window with the programs' tray icons,
# OBS's, Discord's) is not shown: on the desktop it was an empty frame.
INF=$OUT/usr/share/wine/wine.inf
if [ -f "$INF" ]; then
    sed -i -e 's/^\(HKLM,%CurrentVersionNT%,"CurrentBuild\(Number\)\?",2,\)"19043"/\1"19045"/' \
        -e '/^HKLM,%CurrentVersionNT%,"\(DisplayVersion\|ReleaseId\)",2,/d' \
        -e 's/^\(HKLM,%CurrentVersionNT%,"CurrentBuildNumber",2,"19045"\)\r\?$/&\nHKLM,%CurrentVersionNT%,"DisplayVersion",2,"22H2"\nHKLM,%CurrentVersionNT%,"ReleaseId",2,"2009"/' \
        -e '/^HKCU,Software\\Wine\\Explorer,"ShowSystray",/d' \
        -e '/^HKCU,Software\\Wine\\DllOverrides,"icu\(uc\|in\)",/d' \
        -e 's/^\(HKCU,Software\\Wine\\Debug,"RelayFromExclude",.*\)$/&\nHKCU,Software\\Wine\\Explorer,"ShowSystray",0x10001,0\nHKCU,Software\\Wine\\DllOverrides,"icuuc",,"native,builtin"\nHKCU,Software\\Wine\\DllOverrides,"icuin",,"native,builtin"/' "$INF"
fi
echo "winentdll: $DLLS${DLLS32:+ (32-bit too: $DLLS32)}, $PROGRAMS$WLDRV and the wineserver of Wine $VERSION with $(ls "$HERE"/wine/*.patch | wc -l) patches"
