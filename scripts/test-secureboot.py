#!/usr/bin/env python3
"""Secure Boot, end to end, in QEMU with OVMF's Secure Boot firmware.

    scripts/test-secureboot.py <justos.iso> <workdir>

The ISO is the one `make iso` builds: shim (signed by Microsoft) starts the
justOS loader, signed with the key in SB_KEYS. With Microsoft's keys in the
firmware:

1. shim refuses the loader (its key is not enrolled yet) and starts
   MokManager; the test enrolls JUSTOS.CER from the CD, as a user would,
   with keystrokes on the serial console;
2. after the restart shim starts the loader, the loader the system, and
   the kernel reports Secure Boot on;
3. a CD whose system is signed with another key stops in the loader.

Then, with the "snakeoil" firmware keys (the loader signed with them, no
shim): an unsigned loader is refused by the firmware itself.
"""

import os
import re
import select
import shutil
import subprocess
import sys
import time

ISO, WORK = sys.argv[1], sys.argv[2]
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
JUSTTOOL = os.path.join(ROOT, "tools/target/release/justtool")
KEYS = os.environ.get("SB_KEYS", os.path.expanduser("~/.justos-keys"))
OVMF = os.environ.get("OVMF_DIR", "/usr/share/OVMF")
SNAKEOIL = os.environ.get("SNAKEOIL_DIR", "/usr/share/ovmf")
BUILD = os.path.join(ROOT, "build")
# The size of the live CD, as in the Makefile (the firmware of the drivers is in it).
LIVE_SIZE = os.environ.get("LIVE_SIZE", "192M")
os.makedirs(WORK, exist_ok=True)

DOWN, ENTER = b"\x1b[B", b"\r"
failures = 0


def check(ok, what):
    global failures
    print(("  ok    " if ok else "  FAIL  ") + what, flush=True)
    failures += not ok


class Machine:
    """QEMU with the firmware's console on a pipe: read the screen, type."""

    def __init__(self, code, vars_template, cdrom, vars_file=None, reboot=False):
        self.vars = vars_file or os.path.join(WORK, "vars.fd")
        if vars_file is None or not os.path.exists(vars_file):
            shutil.copy(vars_template, self.vars)
        args = ["qemu-system-x86_64", "-machine", "q35,smm=on", "-global", "driver=cfi.pflash01,property=secure,value=on",
                "-m", "1G", "-display", "none", "-monitor", "none", "-serial", "stdio",
                "-drive", f"if=pflash,format=raw,readonly=on,file={code}", "-drive", f"if=pflash,format=raw,file={self.vars}",
                "-cdrom", cdrom]
        if not reboot:
            args.append("-no-reboot")
        self.p = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.seen = b""
        self.log = open(os.path.join(WORK, "serial.log"), "ab")

    def text(self):
        """What came so far, without the terminal's control sequences."""
        return re.sub(rb"\x1b\[[0-9;=?]*[A-Za-z]", b" ", self.seen).decode("utf-8", "replace")

    def wait(self, pattern, timeout=60):
        """Waits for `pattern` (a regex) in what comes after the last mark."""
        end = time.time() + timeout
        while time.time() < end:
            if re.search(pattern, self.text()):
                return True
            r, _, _ = select.select([self.p.stdout], [], [], 0.2)
            if r:
                chunk = os.read(self.p.stdout.fileno(), 65536)
                if not chunk:
                    break
                self.seen += chunk
                self.log.write(chunk)
        return bool(re.search(pattern, self.text()))

    def mark(self):
        self.seen = b""

    def settle(self, quiet=1.0, timeout=10):
        """Reads until nothing comes for `quiet` seconds."""
        end = time.time() + timeout
        last = time.time()
        while time.time() < end and time.time() - last < quiet:
            r, _, _ = select.select([self.p.stdout], [], [], 0.1)
            if r:
                chunk = os.read(self.p.stdout.fileno(), 65536)
                if not chunk:
                    break
                self.seen += chunk
                self.log.write(chunk)
                last = time.time()

    def type(self, *keys):
        for k in keys:
            self.p.stdin.write(k)
            self.p.stdin.flush()
            time.sleep(0.4)

    def pick(self, item, timeout=20):
        """Moves the menu's highlight down to the line that says `item` and
        selects it: the menu is the screen since the last mark."""
        self.settle()
        lines = [m.group(1).strip() for m in re.finditer(r"\x1b\[\d+;\d+H([^\x1b]*)", self.seen.decode("utf-8", "replace"))]
        # The menu is the last box drawn: its lines, top to bottom.
        boxes, box = [], None
        for l in lines:
            if l.startswith("┌"):
                box = []
            elif l.startswith("└"):
                if box is not None:
                    boxes.append(box)
                box = None
            elif box is not None:
                box.append(l.strip("│ ").strip())
        entries = boxes[-1] if boxes else []
        index = next((i for i, e in enumerate(entries) if item.lower() in e.lower()), None)
        if os.environ.get("SB_DEBUG") or index is None:
            print(f"    pick {item!r} at {index}: " + " | ".join(entries), flush=True)
        if index is None:
            return False
        self.mark()
        self.type(*([DOWN] * index), ENTER)
        return True

    def stop(self):
        self.p.kill()
        self.p.wait()


def iso(name, efi, key, shim):
    """A live CD from the build's pieces."""
    out = os.path.join(WORK, name)
    args = [JUSTTOOL, "iso", out, "--size", LIVE_SIZE, "--stage1", f"{BUILD}/stage1.bin", "--stage2", f"{BUILD}/stage2.bin",
            "--efi", efi, "--kernel-key", key, "--kernel", os.path.join(ROOT, "system/target/x86_64-unknown-none/release/just-kernel"),
            "--drivers", f"{BUILD}/drivers", "--files", f"{BUILD}/liveroot"]
    if shim:
        args += ["--shim", f"{BUILD}/shim", "--cert", f"{KEYS}/secureboot.cer"]
    subprocess.run(args, check=True, stdout=subprocess.DEVNULL)
    return out


def main():
    code, ms_vars = f"{OVMF}/OVMF_CODE_4M.secboot.fd", f"{OVMF}/OVMF_VARS_4M.ms.fd"
    vars_file = os.path.join(WORK, "ms-vars.fd")
    if os.path.exists(vars_file):
        os.remove(vars_file)

    print("shim and MokManager, Microsoft's keys", flush=True)
    m = Machine(code, ms_vars, ISO, vars_file, reboot=True)
    check(m.wait(r"Security Violation", 120), "shim refuses the loader before its key is enrolled")
    m.mark()
    m.type(ENTER)
    check(m.wait(r"Press any key to perform MOK management", 30), "MokManager starts")
    m.mark()
    m.type(b" ")
    m.wait(r"Enroll key from disk", 20)
    enrolled = m.pick("Enroll key from disk")
    for step in ["", "JUSTOS/", "JUSTOS.CER"]:
        if not enrolled:
            break
        m.wait(r"\S", 10)
        # The volumes (one: the CD's EFI image), then the folder, the file.
        enrolled = m.pick(step) if step else m.pick("")
    if enrolled:
        m.wait(r"Continue", 20)
        enrolled = m.pick("Continue")
    if enrolled:
        m.wait(r"Yes", 20)
        enrolled = m.pick("Yes")
    if enrolled:
        m.wait(r"Reboot", 20)
        enrolled = m.pick("Reboot")
    check(enrolled, "JUSTOS.CER enrolled from the CD with MokManager")
    if enrolled:
        check(m.wait(r"Secure Boot: on", 180), "after the restart: shim, the loader and the kernel, Secure Boot on")
    m.stop()

    if enrolled:
        print("a system signed with another key", flush=True)
        other = os.path.join(WORK, "other.key")
        with open(other, "w") as f:
            f.write("07" * 32)
        bad = iso("other-key.iso", f"{BUILD}/BOOTX64.signed.efi", other, True)
        m = Machine(code, ms_vars, bad, vars_file)
        check(m.wait(r"not signed by justOS", 120), "the loader does not start it")
        check("Secure Boot: on" not in m.text(), "the kernel does not start")
        m.stop()

    print("snakeoil keys, no shim", flush=True)
    key = os.path.join(WORK, "snakeoil.key")
    subprocess.run(["openssl", "pkey", "-in", f"{SNAKEOIL}/PkKek-1-snakeoil.key", "-passin", "pass:snakeoil", "-out", key], check=True)
    built = os.path.join(ROOT, "boot/uefi/target/x86_64-unknown-uefi/release/BOOTX64.efi")
    signed = os.path.join(WORK, "snakeoil.efi")
    subprocess.run([JUSTTOOL, "sign-efi", built, signed, "--key", key, "--cert", f"{SNAKEOIL}/PkKek-1-snakeoil.pem"], check=True,
                   stdout=subprocess.DEVNULL)
    snake = (f"{OVMF}/OVMF_CODE_4M.snakeoil.fd", f"{OVMF}/OVMF_VARS_4M.snakeoil.fd")
    m = Machine(*snake, iso("snakeoil.iso", signed, f"{KEYS}/kernel.key", False))
    check(m.wait(r"Secure Boot: on", 120), "the loader signed with the firmware's key starts the system")
    m.stop()
    m = Machine(*snake, iso("unsigned.iso", built, f"{KEYS}/kernel.key", False))
    check(m.wait(r"Access Denied", 60), "the firmware refuses an unsigned loader")
    m.stop()

    print("secure boot: " + ("all passed" if failures == 0 else f"{failures} failed"))
    sys.exit(1 if failures else 0)


main()
