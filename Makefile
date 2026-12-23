# justOS build.
#
#   make            build the bootable disk image (build/justos.img), with
#                   Wine for Windows programs; WINE=0: without it, 1 GiB
#   make iso        build a live CD (build/justos.iso), BIOS and UEFI
#   make run-iso    start the live CD in QEMU, with no hard disk
#   make run        start it in QEMU (PC with IDE disk)
#   make run-q35    start it in QEMU (modern PC: AHCI/SATA disk)
#   make run-nvme   start it in QEMU with the system disk on NVMe
#   make run-uefi   start it in QEMU with UEFI firmware (OVMF) instead of a BIOS
#   make test       boot headless and run a scripted session. The tests boot
#                   an image without Wine (build/justos-test.img, or the
#                   IMAGE given on the command line), not build/justos.img
#   make test-uefi  the same, started by UEFI firmware
#   make test-iso   the same session on the live CD, with BIOS and with UEFI
#   make test-windisks  a FAT USB stick, an exFAT card and an NTFS disk from
#                   Windows: mounted, read, written (DISK=cdrom
#                   scripts/test-windisks.sh build/justos.iso works offline)
#   make test-drivers  boot once per emulated disk, network card and USB
#                   controller and check that its driver works (SLEEP=1:
#                   after the machine slept and woke up; test-audio too)
#   make test-compat   run a Linux and a Windows program on justOS and check them
#   make test-winprep  the first Windows program gets justOS's preparation window
#                   (needs the image with Wine, by hand, not part of test)
#   make test-wine-audio  a Windows program plays and records through Wine
#                   (the same: the image with Wine, by hand)
#   make test-win3d  a Windows program draws with OpenGL, Direct3D 9, 11
#                   and 12 (and finds Vulkan), drawn by the processor; the
#                   pixels are checked (the same: by hand)
#   make test-audio    play sounds on every emulated sound card and check them
#   make test-display  switch the resolution on every emulated display, and
#                   wake up with the picture back
#   make test-acpi     power button, a laptop's battery and sensors (AML),
#                   sleep and wake-up
#   make test-net      TCP, HTTP and HTTPS against servers on this machine
#   make test-usbnet   USB network adapters: RNDIS (QEMU usb-net), CDC-ECM and
#                   CDC-NCM (scripts/netemu.py), Realtek RTL8152/8153/8156 and
#                   ASIX AX88179 (scripts/usblanemu.py): DHCP, HTTP, ping
#   make test-usbaudio USB sound cards: class 1 (QEMU usb-audio, recorded)
#                   and class 2 (scripts/uacemu.py): feedback, tone, microphone
#   make test-touchpad a laptop's I2C touchpad, simulated: pointer, two-finger
#                   scroll both ways, tap
#   make test-firefox-net  Firefox loads a local HTTPS page and resource via DNS
#                         (the sslip.io DNS mapping needs Internet access)
#   make test-bt       Bluetooth on an emulated Realtek RTL8852BU (scripts/btemu.py):
#                   firmware patch, a keyboard and a mouse paired and used
#   make test-wifi     Wi-Fi against simulated access points (a test radio over
#                   a virtio card; not part of test: the real card needs the PC)
#   make test-linux    Linux programs with threads, sockets, poll (C, Rust, Go)
#   make test-wayland  a Wayland client's window on the desktop: drawing,
#                   pointer, keyboard, a popup
#   make test-gtk   a GTK 3 program's window, with the justOS theme
#   make shots      boot headless, drive the GUI and save screenshots (build/shots)
#   make assets     regenerate fonts, icons, wallpapers and sounds (Python, Pillow, numpy)
#   make photos     download the photo wallpapers from Unsplash
#   make check      unit tests of the shared libraries and the host tool
#   make test-update   install a system update into the other slot, restart
#                   into it; a broken one goes back by itself (BIOS and UEFI)
#   make test-install  install justOS from a disk, a USB stick and the live CD
#                   on disk files (a made-up Windows on MBR and on GPT; SATA,
#                   NVMe, virtio), BIOS and UEFI; then start each one alone
#   make shots-install  screenshots of the installer (build/shots-install)
#   make test-secureboot  the live CD with OVMF's Secure Boot: shim, the key
#                   enrolled with MokManager, signed and unsigned systems
#   make updates    the signed index of updates (build/updates): the store's
#                   apps and this justOS as a system image, signed with the
#                   private key in UPDATES_KEY; scripts/publish-updates.sh
#                   puts it online

PROFILE  ?= release
CARGO    ?= cargo
QEMU     ?= qemu-system-x86_64
MEMORY   ?= 1G
# Processors of the virtual machine of `make run`.
CPUS     ?= 1
# Wine 10 runs Windows programs (a double click on a .exe): it is in the
# disk image unless WINE=0.
WINE     ?= 1
# The disk image's size (SIZE, below, after WINE): the EFI partition holds
# two system slots of SLOT_SIZE.
SLOT_SIZE ?= 24M
# UEFI firmware for QEMU: code (read-only) and a template of its variables.
OVMF_CODE ?= /usr/share/OVMF/OVMF_CODE_4M.fd
OVMF_VARS ?= /usr/share/OVMF/OVMF_VARS_4M.fd

BUILD    := build
TARGET   := system/target/x86_64-unknown-none/$(PROFILE)
JUSTTOOL  := tools/target/release/justtool
EFI_BUILT := boot/uefi/target/x86_64-unknown-uefi/release/BOOTX64.efi
DRIVERS  := $(notdir $(wildcard system/drivers/*))
PACKAGES := $(DRIVERS:%=$(BUILD)/drivers/%.jdp)
APPS     := $(notdir $(wildcard system/apps/*))
# Programs of the store (sys:/store), installed with the Negozio app.
STORE    := $(notdir $(wildcard system/store/*))
# What dynamically linked Linux programs need, from Debian's packages
# (tools/linux/debroot.py): the dynamic loader and glibc (with its C.UTF-8
# locale, in libc-bin, and the translations of its messages, libc-l10n),
# what programs with windows link to talk to the Wayland compositor, and
# GTK 3 (with the SVG loader for its icons, its demo programs
# gtk3-widget-factory and gtk3-demo, and the translations of GLib's
# messages, libglib2.0-data: "661 byte"), and Firefox, which comes with the
# system (it is in the launcher, from its .desktop file), with its Italian
# language pack and spelling dictionary.
LINUX_PKGS ?= dash dpkg tar coreutils diffutils grep sed desktop-file-utils libc6 libc-bin libc-l10n libwayland-client0 libxkbcommon0 libgtk-3-0t64 libglib2.0-data librsvg2-common gtk-3-examples firefox-esr firefox-esr-l10n-it firefox-esr-l10n-de hunspell-it hunspell-de-de hunspell-en-us
# Sound: libpulse, through which programs (Firefox, Wine) play on the
# kernel's PulseAudio server, and its paplay and pactl.
LINUX_PKGS += libpulse0 pulseaudio-utils
# The keys of Debian's archive: with them the kernel checks the signed index
# a .deb's missing dependencies come from (src/apt.rs). And ncurses-base,
# the terminal descriptions (terminfo: xterm, linux): it is Essential, so
# no package says it needs it, and a curses program from a .deb (sl) would
# not start without it.
LINUX_PKGS += debian-archive-keyring ncurses-base
# xz for the archives some programs of the store come as (Blender's .tar.xz).
LINUX_PKGS += xz-utils
# What every Debian system has and the scripts of other packages count on
# (the programs of the store come from Debian's archive): Perl and debconf,
# with which they ask their questions (none: DEBIAN_FRONTEND=noninteractive),
# update-rc.d and invoke-rc.d (which start no service: policy-rc.d says no),
# ischroot and which, and the system's users, PAM, X11's folders, procps
# and D-Bus. Here they are unpacked without running their scripts, which
# would make users and start services justOS does not need (its kernel
# gives /etc/passwd).
LINUX_PKGS += perl-base debianutils init-system-helpers debconf sensible-utils ucf base-passwd login.defs passwd adduser findutils mawk gzip hostname bash util-linux
LINUX_PKGS += libpam0g libpam-modules-bin libpam-modules libpam-runtime x11-common procps tzdata media-types netbase
LINUX_PKGS += dbus-bin dbus-daemon dbus-session-bus-common dbus-system-bus-common dbus-x11
# More packages in the tree, for trying a program of the store without
# installing it (make image EXTRA_PKGS="vlc audacity" LINUX=... ROOT=...).
LINUX_PKGS += $(EXTRA_PKGS)
LINUX_DIST ?= trixie
# Linux programs speak the language of the interface (English, Italian or
# German, Settings): debroot.py compiles these glibc locales into the tree
# and keeps the translations into their languages (and no others), and the
# kernel starts the programs with LANG set to the one chosen when the
# system has that locale (linux::default_env). Empty: programs in English,
# with C.UTF-8.
LINUX_LOCALES ?= en_US.UTF-8,it_IT.UTF-8,de_DE.UTF-8
# Packages left out although others depend on them (comma-separated):
# libraries the programs run without, and dictionaries-common, whose Perl
# scripts register the spelling dictionaries for other programs (Firefox
# reads them from their folder).
LINUX_SKIP ?= dictionaries-common
# Wine 10 for Windows programs (unless WINE=0), 64-bit; debroot.py adds
# the DLLs for 32-bit programs (WoW64) from libwine's i386 package. It
# runs without the multimedia, camera, scanner, smart card and OpenCL
# libraries its packages pull in (sound goes through libpulse, above).
WINE_PKGS := wine wine64 libwine fonts-wine
# 3D drawn by the processor, for Windows programs (Direct3D through
# wined3d, OpenGL, Vulkan) and Firefox's WebGL: Mesa's llvmpipe behind EGL
# on Wayland (wl_shm buffers, no GPU), and lavapipe for Vulkan; with a
# virtio-gpu offering 3D, venus hands Vulkan to the host's GPU (debroot.py
# keeps only those two of Mesa's Vulkan drivers) and OpenGL goes to it
# through zink. vulkaninfo, vkcube and eglinfo (mesa-utils) to
# check which one answers.
WINE_PKGS += libegl1 libegl-mesa0 libgl1 libgl1-mesa-dri libwayland-egl1 mesa-vulkan-drivers libvulkan1 vulkan-tools mesa-utils
# Typefaces with the measures of Windows's: Liberation (Arial, Times New
# Roman, Courier New), Carlito (Calibri), Caladea (Cambria); winelook.py
# puts them in place of those names, so documents and dialogs laid out for
# Windows's keep their lines.
WINE_PKGS += fonts-liberation fonts-crosextra-carlito fonts-crosextra-caladea
# Named, since fonts-liberation alone would answer fontconfig's need for a
# typeface and DejaVu (the terminal's, and Wine's fixed-width one) would go.
WINE_PKGS += fonts-dejavu-core
WINE_SKIP := libavcodec61,libavformat61,libavutil59,libcapi20-3t64,libgphoto2-6t64,libgphoto2-port12t64,libgstreamer-plugins-base1.0-0,libgstreamer1.0-0,libpcap0.8t64,libpcsclite1,libusb-1.0-0,ocl-icd-libopencl1,libopencl1,libopencl-1.2-1
comma    := ,
# With Wine and without, the Linux tree and the system volume's files are
# kept apart, so that the image and the tests' image (without Wine) do not
# undo each other's, even when make builds both at once (make -j image
# test). With Wine the image needs room for the files (0.7 GiB, 0.3 of
# them Wine's DLLs, without their debugging sections: tools/linux/pestrip.py)
# and for the C: drive Wine makes at its first start, which copies the DLLs
# again (335 MiB more, measured): 5 GiB leaves about 3.9 GiB for the user's
# files and the programs of the store after that.
ifeq ($(WINE),0)
SIZE     ?= 1G
LINUX    := $(BUILD)/linux
ROOT     := $(BUILD)/root
LIVE_ROOT := $(BUILD)/liveroot-nowine
PKGS     := $(LINUX_PKGS)
SKIP     := $(LINUX_SKIP)
else
SIZE     ?= 5G
LINUX    := $(BUILD)/winelinux
ROOT     := $(BUILD)/wineroot
LIVE_ROOT := $(BUILD)/liveroot
PKGS     := $(LINUX_PKGS) $(WINE_PKGS)
SKIP     := $(if $(LINUX_SKIP),$(LINUX_SKIP)$(comma))$(WINE_SKIP)
endif
IMAGE    := $(BUILD)/justos.img
# The tests boot an image without Wine: quicker to build and to copy, and
# they need nothing of it. An IMAGE given on the command line ("make test
# IMAGE=build/justos-t.img") is the one the tests build and boot.
ifeq ($(origin IMAGE),command line)
TEST_IMAGE := $(IMAGE)
else
TEST_IMAGE := $(BUILD)/justos-test.img
endif
ISO      := $(BUILD)/justos.iso
# Size of the live CD's system volume (it lives in memory). 128M ran out
# once the Bluetooth and Wi-Fi firmware grew, 160M once the graphics drivers
# drove their monitors.
LIVE_SIZE ?= 192M
# The live CD needs Debian's trust keys for `deb get`, not the full Linux tree.
LIVE_KEYRING := $(BUILD)/live-keyring-$(LINUX_DIST)/usr/share/keyrings/debian-archive-keyring.pgp
# App updates: the signing key (kept out of the repository) and where the
# index is published (kernel/src/appupdate.rs looks there).
UPDATES_KEY ?= $(HOME)/.justos-keys/updates.key
UPDATES_URL ?= https://raw.githubusercontent.com/justapps-it/justOS/updates
# Secure Boot (docs/avvio-sicuro.md): the keys, kept out of the repository
# (`justtool sb-keygen` makes the missing ones), and shim with MokManager,
# signed by Microsoft (scripts/get-shim.sh). SECURE_BOOT=0 builds without.
SECURE_BOOT ?= 1
SB_KEYS  ?= $(HOME)/.justos-keys
SHIM_DIR ?= $(BUILD)/shim
ifeq ($(SECURE_BOOT),1)
EFI_APP  := $(BUILD)/BOOTX64.signed.efi
# The system signed for the loader; with shim, shim starts the loader.
SB_ARGS   = --kernel-key $(SB_KEYS)/kernel.key \
	$$(test -f $(SHIM_DIR)/shimx64.efi && echo --shim $(SHIM_DIR) --cert $(SB_KEYS)/secureboot.cer)
else
EFI_APP  := $(EFI_BUILT)
SB_ARGS  :=
endif
VERSION  := $(shell sed -n 's/^version = "\(.*\)"/\1/p' system/Cargo.toml | head -1)

ifeq ($(PROFILE),release)
CARGO_PROFILE := --release
endif

.PHONY: photos all uefi system tools justwl live-root root linux-root image wine-image test-image iso run-iso test-iso run run-q35 run-nvme run-uefi test test-uefi test-drivers test-windisks test-compat test-audio test-display test-acpi test-bt test-cam test-touch test-touchpad test-modeswitch test-usbnet test-usbaudio test-net test-firefox-net test-linux test-wayland test-winprep test-wine-audio test-gtk test-update shots assets check updates clean $(PACKAGES) shots-install test-install test-secureboot test-wifi test-win3d

all: image

$(BUILD)/stage1.bin: boot/bios/stage1.asm
	@mkdir -p $(BUILD)
	nasm -f bin -o $@ $<

$(BUILD)/stage2.bin: boot/bios/stage2.asm
	@mkdir -p $(BUILD)
	nasm -f bin -o $@ $<

ifeq ($(SECURE_BOOT),1)
uefi: tools
	@mkdir -p $(BUILD)
	$(JUSTTOOL) sb-keygen $(SB_KEYS)
	cd boot/uefi && JUSTOS_KERNEL_KEY=$$(../../$(JUSTTOOL) pubkey $(SB_KEYS)/kernel.key | head -1) $(CARGO) build --release
	$(JUSTTOOL) sign-efi $(EFI_BUILT) $(EFI_APP) --key $(SB_KEYS)/secureboot.key --cert $(SB_KEYS)/secureboot.cer
	-scripts/get-shim.sh $(SHIM_DIR)
else
uefi:
	cd boot/uefi && JUSTOS_KERNEL_KEY= $(CARGO) build --release
endif

system:
	cd system && $(CARGO) build $(CARGO_PROFILE) --workspace

tools:
	cd tools && $(CARGO) build --release

# The Wayland compositor: a Linux program (static, musl), so that a bug in
# it ends it and not the system (the kernel starts it again).
JUSTWL := system/target/x86_64-unknown-linux-musl/release/justwl
justwl:
	cd system/linux/justwl && $(CARGO) build --release --target x86_64-unknown-linux-musl --target-dir ../../target

$(PACKAGES): $(BUILD)/drivers/%.jdp: system tools
	@mkdir -p $(BUILD)/drivers
	$(JUSTTOOL) pack system/drivers/$*/driver.manifest $(TARGET)/$* $@

# The Linux libraries, unpacked from Debian's packages (downloads are kept
# in build/debcache, so this runs offline once they are there).
$(LINUX)/usr/PACKAGES: tools/linux/debroot.py Makefile
	tools/linux/debroot.py --out $(LINUX) --cache $(BUILD)/debcache --dist $(LINUX_DIST) \
		$(if $(LINUX_LOCALES),--locales $(LINUX_LOCALES)) $(if $(SKIP),--skip $(SKIP)) $(PKGS)

linux-root:
	rm -f $(LINUX)/usr/PACKAGES
	$(MAKE) $(LINUX)/usr/PACKAGES

# justOS's own files: rootfs/, the programs, the store and the fonts. They
# are the whole system volume of the live CD ($(LIVE_ROOT)), without the
# Linux libraries: it is read into memory at boot, and Debian's tree (GTK,
# Firefox, Wine) is many times the rest.
live-root: system tools justwl $(LIVE_KEYRING)
	rm -rf $(LIVE_ROOT)
	mkdir -p $(LIVE_ROOT)/apps
	cp -r rootfs/. $(LIVE_ROOT)/
	mkdir -p $(LIVE_ROOT)/usr/share/keyrings
	cp $(LIVE_KEYRING) $(LIVE_ROOT)/usr/share/keyrings/
	for app in $(APPS); do cp $(TARGET)/$$app $(LIVE_ROOT)/apps/$$app.app; done
	for p in $(STORE); do mkdir -p $(LIVE_ROOT)/store/$$p && cp $(TARGET)/$$p $(LIVE_ROOT)/store/$$p/app \
		&& cp system/store/$$p/info system/store/$$p/icon.qoi $(LIVE_ROOT)/store/$$p/; done
	cp system/kernel/assets/fonts.bin $(LIVE_ROOT)/system/fonts.bin
	mkdir -p $(LIVE_ROOT)/usr/share/fonts/truetype/justos
	cp tools/assets/fonts/Allo.ttf tools/assets/fonts/Allo-OFL.txt $(LIVE_ROOT)/usr/share/fonts/truetype/justos/
	gzip -dc system/kernel/assets/fonts@2x.bin.gz > $(LIVE_ROOT)/system/fonts@2x.bin
	mkdir -p $(LIVE_ROOT)/usr/libexec/justos
	cp $(JUSTWL) $(LIVE_ROOT)/usr/libexec/justos/justwl

$(LIVE_KEYRING): tools/linux/debroot.py Makefile
	tools/linux/debroot.py --out $(BUILD)/live-keyring-$(LINUX_DIST) --cache $(BUILD)/debcache --dist $(LINUX_DIST) debian-archive-keyring
	test -s $@

# The disk image's system volume: justOS's files and the Linux libraries.
GTK_LIB := $(ROOT)/usr/lib/x86_64-linux-gnu
root: live-root $(LINUX)/usr/PACKAGES
	rm -rf $(ROOT)
	cp -a $(LIVE_ROOT) $(ROOT)
	# Debian's files, under justOS's: rootfs/ wins where both have one.
	cp -a $(LINUX)/. $(ROOT)/
	cp -r rootfs/. $(ROOT)/
	# justOS's xdg-open (rootfs/) hands files and links to the desktop: a
	# package that brings xdg-utils (Google Chrome's dependency) puts its
	# own beside it, as dpkg does with a diversion, not over it.
	printf '/usr/bin/xdg-open\n/usr/bin/xdg-open.debian\n:\n' >> $(ROOT)/var/lib/dpkg/diversions
	# Folders every Debian system has, which packages' scripts write in
	# (Google Chrome adds its repository to sources.list.d).
	mkdir -p $(ROOT)/var/lib/apt $(ROOT)/etc/apt/sources.list.d $(ROOT)/etc/apt/keyrings $(ROOT)/usr/local/bin $(ROOT)/usr/local/lib $(ROOT)/usr/local/share
	# Wine Mono and Wine Gecko, for .NET programs and HTML in programs.
	$(if $(filter 0,$(WINE)),,sh tools/linux/wineaddons.sh $(ROOT) $(BUILD)/wineaddons)
	# Windows programs (Wine, when there) take justOS's look too.
	tools/linux/winelook.py $(ROOT)
	# Wine's ntdll.dll with justOS's changes (tools/linux/wine/), built from
	# Wine's sources: needs MinGW, flex and bison, else Debian's stays.
	$(if $(filter 0,$(WINE)),,sh tools/linux/winentdll.sh $(ROOT) $(BUILD)/winentdll)
	# Venus (Vulkan on virtio-gpu) from Mesa 26: Debian's (Mesa 25.0) lacks
	# what DXVK needs, which then draws with the processor.
	sh tools/linux/mesavenus.sh $(ROOT) $(BUILD)/mesavenus
	# ICU (icuuc.dll, icuin.dll, icu.dll), as in Windows's system32, for
	# programs built on Qt 6.
	$(if $(filter 0,$(WINE)),,sh tools/linux/wineicu.sh $(ROOT) $(BUILD)/wineicu)
	# Wine's Windows DLLs without the debugging sections Debian builds them
	# with (812 of their 1302 MiB, copied again into every C: drive).
	if [ -d $(ROOT)/usr/lib/x86_64-linux-gnu/wine ]; then tools/linux/pestrip.py $(ROOT)/usr/lib/x86_64-linux-gnu/wine; fi
	# The alternatives the scripts of debianutils and mawk would register.
	[ -e $(ROOT)/usr/bin/which ] || ln -s which.debianutils $(ROOT)/usr/bin/which
	[ -e $(ROOT)/usr/bin/awk ] || ln -s mawk $(ROOT)/usr/bin/awk
	# ldconfig makes the links of new libraries but not its cache (-N):
	# writing /etc/ld.so.cache aborts on justOS, and the loader finds the
	# libraries in their multiarch folders without it.
	if head -c4 $(ROOT)/usr/sbin/ldconfig 2>/dev/null | grep -q ELF; then \
		mv $(ROOT)/usr/sbin/ldconfig $(ROOT)/usr/sbin/ldconfig.real; \
		printf '#!/bin/sh\nexec /usr/sbin/ldconfig.real -N "$$@"\n' > $(ROOT)/usr/sbin/ldconfig; \
		chmod 755 $(ROOT)/usr/sbin/ldconfig; fi
	# GTK programs load justOS's GTK module (rootfs/etc/gtk-3.0/settings.ini),
	# built here against the tree's GTK.
	if [ -e $(GTK_LIB)/libgtk-3.so.0 ]; then mkdir -p $(GTK_LIB)/gtk-3.0/modules && \
		$(CC) -shared -fPIC -O2 -Wall -nostdlib -o $(GTK_LIB)/gtk-3.0/modules/libjustos-gtk.so \
		tools/linux/justos-gtk.c -L$(GTK_LIB) -l:libgtk-3.so.0 -l:libgobject-2.0.so.0; fi

image: $(BUILD)/stage1.bin $(BUILD)/stage2.bin uefi system tools $(PACKAGES) root
	$(JUSTTOOL) image $(IMAGE) --size $(SIZE) --slot-size $(SLOT_SIZE) --version $(VERSION) \
		--stage1 $(BUILD)/stage1.bin --stage2 $(BUILD)/stage2.bin --efi $(EFI_APP) $(SB_ARGS) \
		--kernel $(TARGET)/just-kernel --drivers $(BUILD)/drivers --files $(ROOT)

# Wine is in the usual image now; the old name still builds it.
wine-image: image

# The image the tests boot: without Wine, 1 GiB.
test-image:
	$(MAKE) image WINE=0 IMAGE=$(TEST_IMAGE)

# This justOS as a system update (a slot image).
$(BUILD)/justos-$(VERSION).slot: system tools $(PACKAGES)
	$(JUSTTOOL) slot $@ --kernel $(TARGET)/just-kernel --drivers $(BUILD)/drivers --version $(VERSION) \
		$(if $(filter 1,$(SECURE_BOOT)),--kernel-key $(SB_KEYS)/kernel.key)

# The live CD carries, for the installer only, the Linux programs without
# Wine (Firefox, GTK, dpkg: $(BUILD)/root of WINE=0) as a second volume at
# its end: the live system runs without them. ISO_LINUX=0 leaves them out.
ISO_LINUX ?= 1
iso: $(BUILD)/stage1.bin $(BUILD)/stage2.bin uefi system tools $(PACKAGES) live-root
	$(if $(filter 1,$(ISO_LINUX)),$(MAKE) root WINE=0)
	$(JUSTTOOL) iso $(ISO) --size $(LIVE_SIZE) --version $(VERSION) \
		--stage1 $(BUILD)/stage1.bin --stage2 $(BUILD)/stage2.bin --efi $(EFI_APP) $(SB_ARGS) \
		--kernel $(TARGET)/just-kernel --drivers $(BUILD)/drivers --files $(LIVE_ROOT) \
		$(if $(filter 1,$(ISO_LINUX)),--extra $(BUILD)/root)

QEMU_COMMON := -m $(MEMORY) -smp $(CPUS) -serial stdio -no-reboot -rtc base=localtime

run: image
	$(QEMU) $(QEMU_COMMON) -drive file=$(IMAGE),format=raw,if=ide

run-q35: image
	$(QEMU) $(QEMU_COMMON) -machine q35 -drive file=$(IMAGE),format=raw,if=none,id=sys -device ahci,id=ahci -device ide-hd,drive=sys,bus=ahci.0

run-nvme: image
	$(QEMU) $(QEMU_COMMON) -machine q35 -drive file=$(IMAGE),format=raw,if=none,id=sys -device nvme,drive=sys,serial=just0001

# The firmware keeps its settings (boot entries) in build/ovmf-vars.fd.
run-iso: iso
	$(QEMU) $(QEMU_COMMON) -cdrom $(ISO)

run-uefi: image
	@test -f $(BUILD)/ovmf-vars.fd || cp $(OVMF_VARS) $(BUILD)/ovmf-vars.fd
	$(QEMU) $(QEMU_COMMON) -drive if=pflash,format=raw,readonly=on,file=$(OVMF_CODE) \
		-drive if=pflash,format=raw,file=$(BUILD)/ovmf-vars.fd -drive file=$(IMAGE),format=raw,if=ide

test: test-image
	scripts/test.sh $(TEST_IMAGE)

test-uefi: test-image
	UEFI=1 OVMF_CODE=$(OVMF_CODE) OVMF_VARS=$(OVMF_VARS) scripts/test.sh $(TEST_IMAGE)

test-drivers: test-image
	scripts/test-drivers.sh $(TEST_IMAGE)

test-windisks: test-image
	scripts/test-windisks.sh $(TEST_IMAGE)

test-iso: iso
	DISK=cdrom scripts/test.sh $(ISO)
	UEFI=1 DISK=cdrom OVMF_CODE=$(OVMF_CODE) OVMF_VARS=$(OVMF_VARS) scripts/test.sh $(ISO)

test-compat: test-image
	scripts/test-compat.sh $(TEST_IMAGE)

test-audio: test-image
	scripts/test-audio.sh $(TEST_IMAGE)

test-display: test-image
	scripts/test-display.sh $(TEST_IMAGE)

test-acpi: test-image
	scripts/test-acpi.sh $(TEST_IMAGE)

test-bt: test-image
	scripts/test-bt.sh $(TEST_IMAGE)
	for c in ax210 ax201 ax200 refuse; do scripts/test-bt-intel.sh $(TEST_IMAGE) $$c || exit 1; done
	scripts/test-bt-mtk.sh $(TEST_IMAGE)
	scripts/test-bt-qca.sh $(TEST_IMAGE)

test-cam: test-image
	scripts/test-cam.sh $(TEST_IMAGE)
	scripts/test-cam.sh $(TEST_IMAGE) mjpeg-bulk
	scripts/test-cam.sh $(TEST_IMAGE) v4l2

test-touch: test-image
	scripts/test-touch.sh $(TEST_IMAGE)

test-touchpad: test-image
	scripts/test-touchpad.sh $(TEST_IMAGE)

test-modeswitch: test-image
	scripts/test-modeswitch.sh $(TEST_IMAGE)

test-usbnet: test-image
	scripts/test-usbnet.sh $(TEST_IMAGE)

test-usbaudio: test-image
	scripts/test-usbaudio.sh $(TEST_IMAGE)

test-net: test-image
	scripts/test-net.sh $(TEST_IMAGE)

test-firefox-net: test-image
	scripts/test-firefox-net.sh $(TEST_IMAGE)

test-wifi: test-image
	scripts/test-wifi.sh $(TEST_IMAGE)

test-linux: test-image
	scripts/test-linux.sh $(TEST_IMAGE)

test-wayland: test-image
	scripts/test-wayland.sh $(TEST_IMAGE)

# Needs the image with Wine (about 5 minutes under emulation), so it is not part of `test`.
test-winprep: image
	scripts/test-winprep.sh $(BUILD)/justos.img

# The same: Wine's sound (winepulse.drv), playing and recording.
test-wine-audio: image
	scripts/test-wine-audio.sh $(BUILD)/justos.img

# The same: Windows programs' 3D (OpenGL, Direct3D 9, 11 and 12, Vulkan)
# drawn with the processor; the pixels read back and on the screen.
test-win3d: image
	scripts/test-win3d.sh $(BUILD)/justos.img

test-gtk: test-image
	scripts/test-gtk.sh $(TEST_IMAGE)

test-update: test-image
	OVMF_CODE=$(OVMF_CODE) OVMF_VARS=$(OVMF_VARS) scripts/test-update.sh $(TEST_IMAGE)

test-install: test-image iso
	OVMF_CODE=$(OVMF_CODE) OVMF_VARS=$(OVMF_VARS) scripts/test-install.sh $(TEST_IMAGE) $(ISO)

test-secureboot: iso
	LIVE_SIZE=$(LIVE_SIZE) scripts/test-secureboot.py $(ISO) $(BUILD)/secureboot

shots: test-image
	scripts/gui-shots.py $(TEST_IMAGE) scripts/gui/tour.txt $(BUILD)/shots

shots-install: test-image iso
	scripts/shots-install.sh $(TEST_IMAGE) $(ISO) $(BUILD)/shots-install

assets:
	tools/assets/gen_fonts.py system/kernel/assets/fonts.bin
	tools/assets/gen_fonts.py --sharp system/kernel/assets/fonts@2x.bin.gz
	tools/assets/gen_certs.py rootfs
	tools/assets/gen_pixicons.py rootfs/system/gui
	tools/assets/gen_symbols.py rootfs/system/gui/symbols.bin
	tools/assets/gen_logo.py docs/brand/justos-banner.png rootfs/system/gui/logo.qoi
	tools/assets/gen_pixicons.py --store system/store
	tools/assets/gen_wallpapers.py rootfs/system/gui/wallpapers
	tools/assets/gen_pixel.py rootfs/system/gui/wallpapers
	tools/assets/gen_thumbs.py rootfs/system/gui/wallpapers
	tools/assets/gen_sounds.py rootfs/system/sounds rootfs/home/Musica

# The photo wallpapers, downloaded from Unsplash (needs the network).
photos:
	tools/assets/fetch_photos.py rootfs/system/gui/wallpapers
	tools/assets/gen_thumbs.py rootfs/system/gui/wallpapers

check:
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p justdk -p justfs -p justfat -p justntfs -p justi2c -p justpart -p justaudio -p justgfx -p justimage -p justmath -p justtls -p justzip -p justjson -p justdex -p justaml -p justdeb -p justsbc -p justwifi -p justshell -p justsetup
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p rtw8852be --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p iwlwifi --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p mt7921e --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p ath10k --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p ath11k --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p brcmfmac --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p rtw88 --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p intelgpu --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p hda --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p amdgpu --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p nvgpu --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p btusb --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p usblan --lib
	cd system && $(CARGO) test --target x86_64-unknown-linux-gnu -p justnic --lib
	cd tools && $(CARGO) test --release

updates: live-root tools $(BUILD)/justos-$(VERSION).slot
	rm -rf $(BUILD)/updates
	$(JUSTTOOL) updates $(LIVE_ROOT)/store $(BUILD)/updates --key $(UPDATES_KEY) --base-url $(UPDATES_URL) --system $(VERSION) \
		--slot $(BUILD)/justos-$(VERSION).slot

clean:
	rm -rf $(BUILD)
	cd system && $(CARGO) clean
	cd tools && $(CARGO) clean
	cd boot/uefi && $(CARGO) clean
