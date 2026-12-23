---
name: justos
description: How an AI assistant should read, change and test justOS, the desktop operating system written from scratch in Rust (no_std, x86-64) in this repository. Use it for any task in this repository: answering questions about the code, fixing a bug, adding a driver, app or feature, writing tests, reviewing a change, or preparing a commit, issue or pull request.
---

# Working on justOS

justOS is a desktop operating system for PCs, written from scratch in Rust by
two students, who say openly that AI helps them. The code changes every day.
Sections 1 to 6 are for any session in this repository. Section 7 is for
sessions working for an outside contributor, not for the owners.

## 1. Read before you act

1. `README.md`: what works, what does not, how to build.
2. `docs/architettura.md` (Italian): boot, slots, the kernel's parts. Then
   the doc for your area: `docs/gui.md`, `docs/driver.md`,
   `docs/programmi.md`, `docs/compat.md`, `docs/roadmap.md`.
3. `CONTRIBUTING.md`: the rules for issues and pull requests.
4. The code you will touch **and its callers**. Search for the function's
   name across `system/` before changing what it does.
5. `git log` on the files you touch: the owners may have changed them today.
   Check the open issues and pull requests so you do not redo someone's work.

## 2. Where things are

| Path | What |
|---|---|
| `boot/` | JustBoot, the BIOS and UEFI loaders |
| `system/kernel/src/` | the kernel, in ring 0, with the desktop inside |
| `system/kernel/src/gui/` | the interface: `ui.rs` (loop), `wm.rs` (windows), `desktop/`, `apps/`, `pace.rs` (frame pacing) |
| `system/kernel/src/linux/` | the Linux ABI layer (Debian programs, Firefox, Wine) |
| `system/kernel/src/mem/`, `arch/` | paging, frames, interrupts, processors, timers |
| `system/drivers/` | drivers, built as `.jdp` packages loaded by the kernel |
| `system/libs/` | shared libraries (`justgfx` drawing, `justfs`, `justdk` the kernel/driver contract, ...) |
| `system/apps/`, `apps/` | apps |
| `tools/` | host tools (`justtool` builds the disk image) |
| `rootfs/` | files copied into the system volume |
| `.github/workflows/` | CI: `make check`, `make image iso`, then QEMU tests |

## 3. Facts that change how you write code

- The kernel target is `x86_64-unknown-none` and the kernel is
  **soft-float**: no SSE or vector instructions in kernel code, so floating
  point is slow and loops are not vectorised. Prefer integer math in hot
  paths.
- Everything on screen is drawn by the **CPU**, on one core, into a back
  buffer that is copied to the framebuffer. Per-pixel work multiplies by
  millions on a large screen (2560x1440 and up draw at 2x scale).
- **No third-party crates.** The workspace has none; do not add any.
- **Written from scratch.** Do not copy or port code from Linux or other
  systems. Reading public specifications and datasheets is fine.
- Every `unsafe` block has a `// SAFETY:` comment saying why it holds.
- `rustfmt.toml`: `max_width = 140`, `use_small_heuristics = "Max"`.
- New kernel services for drivers go at the end of the ABI table in
  `system/libs/justdk/src/abi.rs`, so that old drivers keep working.

## 4. Language

- Code comments: English.
- Commit messages: English, a first line saying what changed for the user,
  as in `git log`.
- `docs/`: Italian.
- UI text: written in **Italian** in the code. It is translated where it is
  drawn, from the catalogs `system/libs/justlang/src/en.txt` and `de.txt`
  (Italian line, then its translation). A new or changed text needs its
  pair in both catalogs; `tools/lang/check.py` lists the missing ones.

## 5. How to make a change

1. **Reproduce or locate** the problem. Say in one line what is wrong and
   where (file and line), and whether you saw it or only read it.
2. **Write the test first** where the code can be tested: libraries in
   `system/libs/` have `#[cfg(test)]` unit tests that run on the host.
   Kernel code mostly cannot be unit-tested on the host: move pure logic
   into a library function and test that. Make sure the test fails without
   the fix.
3. **Make the smallest change** that fixes it. Do not reformat or rename
   code you are not changing. One topic per commit and per pull request.
4. **When you make something faster**, keep the old code in a test and
   compare the outputs (see `system/libs/justgfx/src/gfx/same_pixels.rs`),
   and measure before and after.
5. **Check:**
   - `cargo fmt --check` on what you changed (old files may have diffs of
     their own; do not reformat them).
   - `cargo clippy` with no new warnings.
   - The tests of the crates you touched. `make check` runs, on Linux, the
     shared libraries' tests, the driver crates' library tests (iwlwifi,
     rtw8852be, mt7921e, ath10k, ath11k, brcmfmac, rtw88, intelgpu, amdgpu,
     nvgpu, btusb, usblan, justnic) and the release tests in `tools/`. On an
     Apple Silicon Mac use
     `cargo test --target aarch64-apple-darwin -p <crate>` from `system/`.
   - `cargo build --release -p just-kernel` from `system/` if you touched
     the kernel.
   - The QEMU tests (`make test`, `make test-<area>`) need Linux on x86;
     otherwise CI is their first run. Say so.

## 6. How to report

- Separate what you **ran** from what you **read**. "Read-confirmed",
  "likely" and "not checked" are different things: label them.
- Never say a test passed unless it ran and passed. Never say a fix works on
  hardware nobody tried.
- List what you did not do or could not check.
- Pull request text: what was wrong, what changes, how you know (tests,
  numbers), what was not tried, questions for the owners.

## 7. If you are not working for one of the owners

What helps the owners is work that is **small, proven and honest**
(`CONTRIBUTING.md` has the details):

- Work on a branch of a fork, never on `main`; one topic per pull request.
- Do not push, open issues or pull requests, comment, or message anyone
  unless the person you work for asked for that exact action.
- A security problem never goes in anything public: it goes to GitHub's
  private vulnerability reporting (Security tab), after the person you work
  for approves the text.
- Do not rewrite history that others have, or force-push over someone
  else's work.
- Do not change `rust-toolchain.toml`, the CI or the release process unless
  that is the task.

## 8. For every session

- Do not add build outputs, keys or local tool output (`build/`,
  `system/target/`, `graphify-out/`, Secure Boot keys) to commits. The build
  creates test signing keys outside the repository: never share them.
