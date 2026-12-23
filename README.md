<div align="center">

<img src="docs/brand/justos-banner.png" alt="justOS" width="100%">

<h3>A desktop operating system for PCs, written from scratch in Rust.</h3>

[![Release](https://img.shields.io/github/v/release/justapps-it/justOS?style=flat-square&color=2f6fed)](https://github.com/justapps-it/justOS/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/justapps-it/justOS/build.yml?branch=main&label=build&style=flat-square)](https://github.com/justapps-it/justOS/actions/workflows/build.yml)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-171615?style=flat-square)](LICENSE)
[![Website](https://img.shields.io/badge/web-justos.dev-171615?style=flat-square)](https://justos.dev)

</div>

> [!IMPORTANT]
> **justOS is made by two 16-year-old students from Italy.**
>
> - **We built it with the help of AI.** We say it openly. The AI wrote much of
>   the code; we decided how the system works, guided it, checked its work and
>   chased every bug. To do that we had to learn how a computer works from the
>   ground up.
> - **The design is ours, made by hand.** Every screen, component and icon was
>   drawn by us in Figma. No AI-generated graphics. The same components are
>   free for anyone in [just UI](https://github.com/justapps-it/justUi).

<div align="center">
<img src="docs/screenshots/demo.gif" alt="justOS booting in QEMU: the setup, the desktop, the Terminal, the control center and Firefox" width="820">
</div>

## What it is

You turn on the PC and justOS is the only thing that runs. The boot loader,
the kernel, the file system, the drivers and every app are new code, with no
code from Linux, BSD or Windows and no third-party libraries.

It is meant for everyday use, so it also runs the programs you already know:

- **Firefox**, preinstalled.
- **Linux programs** such as LibreOffice, GIMP, Audacity and Blender, from the Store.
- **Windows programs** through Wine: double-click an `.exe` or `.msi`.
  Word and Excel from Microsoft 365 work; OBS Studio, Discord and iTunes open too.
- **Debian packages**: double-click a `.deb` and justOS brings what it needs
  from Debian's archive.
- **In English, Italian and German**, chosen at the first start or in
  Settings, with the matching keyboard.
- **JustShare** built in, like AirDrop: files and text to the computers and
  phones nearby, from Files' *Share* menu.
- **Just Apps** written in [justScript](https://github.com/justapps-it/justScript), our own language.

The interface works like a phone's: one bar at the bottom becomes the dock,
the search, the control center, a notification or the music player.

<div align="center">
<img src="docs/screenshots/readme/desktop.jpg" alt="The justOS desktop with widgets, the clock and the dock" width="100%">
</div>

<table>
<tr>
<td width="50%"><img src="docs/screenshots/readme/control-center.jpg" alt="The control center" width="100%"></td>
<td width="50%"><img src="docs/screenshots/readme/store.jpg" alt="The Store" width="100%"></td>
</tr>
<tr>
<td><img src="docs/screenshots/readme/split-view.jpg" alt="Settings, with the language picker, and Files side by side" width="100%"></td>
<td><img src="docs/screenshots/readme/app-firefox.jpg" alt="Firefox in a justOS window" width="100%"></td>
</tr>
<tr>
<td><img src="docs/screenshots/readme/app-windows.jpg" alt="OBS Studio, a Windows program, running through Wine and asking for the microphone" width="100%"></td>
<td><img src="docs/screenshots/readme/deb-installer.jpg" alt="The installer of a .deb package, with the dependencies it needs from Debian" width="100%"></td>
</tr>
<tr>
<td><img src="docs/screenshots/readme/setup-welcome.jpg" alt="The first start: the setup assistant with English, Italiano and Deutsch" width="100%"></td>
<td><img src="docs/screenshots/readme/setup-keyboard.jpg" alt="The setup assistant: Italian, US English and German keyboards" width="100%"></td>
</tr>
</table>

## Try it

Download the [latest release](https://github.com/justapps-it/justOS/releases/latest).
The fastest way is the live CD in [QEMU](https://www.qemu.org/download/):

```sh
curl -LO https://github.com/justapps-it/justOS/releases/latest/download/justos.iso
qemu-system-x86_64 -m 2G -cdrom justos.iso
```

- **Full system** (with Firefox and Wine): unzip `justos-img.zip` and run
  `qemu-system-x86_64 -m 2G -smp 2 -drive file=justos.img,format=raw`.
- **On a real PC:** write `justos.img` to a USB stick of 8 GB or more
  (balenaEtcher, Rufus in DD mode, or `dd`). From the stick you can install
  justOS **alongside Windows** without erasing it. With Secure Boot on, see
  [docs/avvio-sicuro.md](docs/avvio-sicuro.md).

## Where it stands

- **Works:** boot (BIOS, UEFI, Secure Boot), the desktop and system apps,
  USB sticks and Windows disks, Firefox and Linux programs, A/B updates with
  automatic rollback, installation.
- **Partly:** Windows programs, Bluetooth, webcams, touchpads, touch screens,
  multiple monitors,
  Wi-Fi (WPA2/WPA3 and Enterprise work; drivers for Intel, Realtek PCIe cards
  and USB dongles, MediaTek and Qualcomm Atheros are written but not yet tried
  on real hardware).
- **Not yet:** graphics acceleration (everything is drawn by the CPU; drivers
  for Intel integrated graphics and AMD Radeon RX Vega and RX 5000 to 7000 cards start the
  GPU but are not yet tried on real hardware).

Most drivers are tested in QEMU and not yet on much real hardware. If you try
justOS on a real PC, please tell us how it went in an
[issue](https://github.com/justapps-it/justOS/issues); the checklists are
[docs/hardware-test.md](docs/hardware-test.md) and, for Wi-Fi,
[docs/wifi-hardware-test.md](docs/wifi-hardware-test.md). What comes next is in
the [roadmap](docs/roadmap.md).

## Build it

You need Rust (`rustup`), `nasm` and `qemu-system-x86_64`.

```sh
git clone https://github.com/justapps-it/justOS.git
cd justOS
make        # builds build/justos.img
make run    # boots it in QEMU
make check  # runs the tests of the libraries
```

The technical documentation, in Italian, is in [`docs/`](docs): start from
[architettura.md](docs/architettura.md).

## Contributors

Thanks to everyone who has helped make justOS better:

- [Kristian Gjergji (@Rashica07)](https://github.com/Rashica07): JustFS recovers
  safely after a power cut.

## License

Copyright (C) 2026 Matthias Peterlini <https://matthiaspeterlini.tech>\
Copyright (C) 2026 Andrea Di Giorgi <https://andreadigiorgi.tech>

justOS is free software under the GNU GPL, version 3 or later
([LICENSE](LICENSE)). Fonts, symbols, wallpaper photos and Store icons come
from third parties under their own licenses: see
`system/kernel/assets/LICENSES.md`, `rootfs/system/gui/wallpapers/CREDITS.txt`
and `rootfs/system/store-icons/README.md`.
