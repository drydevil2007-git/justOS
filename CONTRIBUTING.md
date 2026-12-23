# Contributing to justOS

Thank you for wanting to help. justOS is a desktop operating system written
from scratch in Rust by two students, with the help of AI (see the
[README](README.md)). The owners change the code every day, so the best help
is **small and easy to check**: a clear bug report, or a pull request that
does one thing and proves it.

## Ways to help

| You have | Do this |
|---|---|
| A PC to try it on | Boot the ISO or image and [report how it went](#report-a-bug-or-a-hardware-test) |
| A bug | Open an issue, one bug per issue |
| A security problem | **Do not open an issue.** Report it privately (see [Security](#security)) |
| Rust skills | Fix a bug or a small missing piece, in a [pull request](#send-a-pull-request) |
| An idea | Look at the [roadmap](docs/roadmap.md) first, then open an issue to ask |

## Report a bug or a hardware test

Search the [issues](https://github.com/justapps-it/justOS/issues) first. Then
write:

1. **Version:** the release, or the date and commit of `main` you built.
2. **Hardware:** CPU, RAM, graphics, Wi-Fi card, disk, screen resolution,
   and the PC's model if you know it. For a virtual machine: which one and
   its settings.
3. **What you did, what you expected, what happened.** Photos or a short
   video help.
4. **For slowness:** run `fps` in the justOS terminal while you move the
   pointer, and paste what it prints.
5. **For Wi-Fi:** use the "Wi-Fi hardware test" issue template.

## Security

Never put a vulnerability in a public issue, pull request, commit or chat.
Use GitHub's private reporting: the repository's **Security** tab, then
**Report a vulnerability**. Only the owners see it. Give the file and line,
what an attacker can do, and how you found it.

## Build and test

You need [`rustup`](https://rustup.rs) (the toolchain in
`rust-toolchain.toml` installs itself), `nasm` and `qemu-system-x86_64`.
A full build and the test suite need more: the musl toolchain, MinGW
compilers, flex/bison, Ninja, Python venv support and native development
headers (Wayland, Vulkan, EGL, DRM, zstd, zlib). The exact list CI
installs is in `.github/workflows/build.yml` — treat that as the source
of truth for your platform.

```sh
make          # build/justos.img
make run      # boot it in QEMU
make iso      # build/justos.iso
make check    # unit tests: libraries, driver crates, tools/
```

- The `make test-*` targets boot justOS in QEMU and need Linux on x86. CI
  (`.github/workflows/build.yml`) runs `make check`, builds the image and
  ISO, then runs `make test`, `make test-compat` and a subset:
  `test-uefi`, `test-iso`, `test-secureboot`, `test-drivers`,
  `test-display`, `test-acpi`, `test-update`, `test-install`,
  `test-linux`, `test-wayland`, `test-gtk`, `test-bt`. The rest —
  `test-audio`, `test-cam`, `test-firefox-net`, `test-image`,
  `test-modeswitch`, `test-net`, `test-touch`, `test-touchpad`,
  `test-usbaudio`, `test-usbnet`, `test-wifi` and the Wine targets
  (`test-win3d`, `test-windisks`, `test-wine-audio`, `test-winprep`) —
  are not in CI; run the ones your change touches by hand and say so in
  the pull request.
- **On macOS:** `make check` targets Linux. Run a library's tests natively
  instead, from `system/`: `cargo test --target aarch64-apple-darwin -p justgfx`
  (Apple Silicon). For `make iso`, the Mac's linker cannot link the Linux
  program `justwl`; set
  `CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld`.
- The kernel builds with `cargo build --release -p just-kernel` from
  `system/`.

## Find your way

- `system/kernel/` is the kernel, with the desktop (`gui/`), the Linux layer
  (`linux/`), file systems, networking and the drivers' host.
- `system/drivers/` holds the drivers (`.jdp` packages), `system/libs/` the
  shared libraries, `system/apps/` the apps, `tools/` the host tools.
- The technical docs are in Italian, in [`docs/`](docs): start from
  [architettura.md](docs/architettura.md), then `driver.md`, `gui.md`,
  `programmi.md`.

## Send a pull request

1. **Fork** the repository and make a **branch** for your change. Never
   work on `main`.
2. **One topic per pull request.** A fix and an unrelated clean-up are two
   pull requests.
3. **A test that fails before your change and passes after**, where the code
   can be tested: libraries have unit tests (`#[cfg(test)]`), the system has
   the QEMU tests.
4. **Check before you push:** `cargo fmt` (the repository's
   `rustfmt.toml`), clippy, the tests of what you changed, and a kernel
   build if you touched the kernel.
5. **Say what you ran and what you did not.** Real hardware, QEMU, which
   machine. "Not tried on real hardware" is a fine sentence; claiming a fix
   works where nobody tried it is not.
6. Keep the description short: what was wrong, what changes, how you know.

## The project's habits

- **Written from scratch.** No code copied or ported from Linux or other
  systems, and no third-party crates: the workspace has none.
- **Every `unsafe` block** has a `// SAFETY:` comment saying why it holds.
- **Code comments** in English; **docs** in `docs/` in Italian.
- **UI text** is written in Italian in the code and translated from
  `system/libs/justlang/src/en.txt` and `de.txt`: add the English and German
  line for every new text (`tools/lang/check.py` lists the missing ones).
- **Commit messages** in English, one line that says what changed for the
  user (look at `git log`), then the details.
- **AI is welcome**, as the owners use it too. Say so in the pull request,
  and check what it wrote: you are responsible for it.

## License

justOS is GPL-3.0-or-later. By sending a contribution you agree that it is
released under the same license.
