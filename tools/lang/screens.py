#!/usr/bin/env python3
"""Looks for Italian left in the interface, in a running justOS.

Boots a copy of an image in QEMU with the interface in English or German
(scripts/gui-shots.py), opens every built-in app from the launcher and
takes a screenshot of each, opens the control centre, the shortcuts and
the overview, then asks the shell for the texts drawn that the catalog
does not have (`lang misses`). Those that look Italian (a word of the
Italian catalog that the other language does not use) are reported.

Usage: tools/lang/screens.py <image> <en|de> <out folder>
Needs a built justtool (tools/target/release/justtool). The image is not
changed: the test runs on a copy in the out folder, removed at the end.
Exit status 1 if something Italian was found.
"""
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
LANG_DIR = os.path.join(ROOT, "system/libs/justlang/src")
APPS = os.path.join(ROOT, "system/kernel/src/gui/apps/mod.rs")
JUSTTOOL = os.path.join(ROOT, "tools/target/release/justtool")
SHOTS = os.path.join(ROOT, "scripts/gui-shots.py")

# Apps that are not windows of their own, or that need hardware.
SKIP = {"trash", "osk", "magnifier", "snipping", "camera", "recorder"}
# The app File's name where the catalog would give the menu's word.
APP_NAMES = {"en": {"File": "Files"}, "de": {"File": "Dateien"}}
# Short Italian words that no English or German text uses.
SHORT = {"di", "il", "la", "le", "gli", "per", "con", "non", "che", "una", "uno", "del", "della", "nel", "nella", "sul", "alla", "dei", "è", "più", "già", "ancora", "questo", "questa"}


def catalog(lang):
    """The catalog it -> lang: a key line, then its translation."""
    lines = open(os.path.join(LANG_DIR, f"{lang}.txt"), encoding="utf-8").read().split("\n")
    out = {}
    i = 0
    while i + 1 < len(lines):
        if lines[i] and not lines[i].startswith("#"):
            out[lines[i]] = lines[i + 1]
            i += 2
        else:
            i += 1
    return out


def words(s):
    return re.findall(r"[a-zàèéìòù']+", s.lower())


def built_in():
    src = open(APPS, encoding="utf-8").read()
    block = src[src.index("BUILT_IN"):]
    block = block[: block.index("];")]
    return re.findall(r'\("([a-z]+)", "([^"]+)", "[^"]+"\)', block)


def typed(name):
    """What to type in the launcher: the name up to its first letter the
    script cannot type."""
    out = ""
    for ch in name:
        if not (ch.isascii() and (ch.isalnum() or ch == " ")):
            break
        out += ch
    return out.strip() if len(out.strip()) >= 3 else None


def main():
    if len(sys.argv) != 4 or sys.argv[2] not in ("en", "de"):
        sys.exit(__doc__)
    image, lang, out = sys.argv[1], sys.argv[2], sys.argv[3]
    os.makedirs(out, exist_ok=True)
    cat = catalog(lang)

    # The steps: every app, then the shell's list of misses.
    steps = ["wait 100", "serial lang clear", "wait 2"]
    for app_id, it_name in built_in():
        if app_id in SKIP:
            continue
        name = APP_NAMES[lang].get(it_name) or cat.get(it_name, it_name)
        t = typed(name)
        if not t:
            continue
        steps += ["key meta_l-spc", "wait 3", f"type {t}", "wait 2", "key ret", "wait 6", f"shot {app_id}", "key meta_l-q", "wait 2"]
    steps += ["click 870 705", "wait 3", "shot control-centre", "key esc", "wait 2",
              "key meta_l-k", "wait 3", "shot shortcuts", "key esc", "wait 2",
              "hold meta_l", "key tab", "wait 3", "shot overview", "unhold meta_l", "wait 2",
              "serial lang misses", "until 30 MISS-END", "wait 2"]
    script = os.path.join(out, "steps")
    open(script, "w").write("\n".join(steps) + "\n")

    # A copy of the image, set up in the language, the setup done.
    disk = os.path.join(out, "test.img")
    subprocess.run(["cp", "--sparse=always", image, disk], check=True)
    settings = os.path.join(out, "settings")
    # The US layout whatever the language: QEMU sends keys by position, and
    # German's Z and Y are swapped.
    layout = "us"
    open(settings, "w").write(f"name=Test\nlanguage={lang}\nlayout={layout}\nsetup=done\nwelcomed=yes\nlock-after=0\nstartup-sound=off\n")
    subprocess.run([JUSTTOOL, "fs", disk, "put", settings, "/system/settings"], check=True, stdout=subprocess.DEVNULL)
    env = dict(os.environ, MEMORY=os.environ.get("MEMORY", "4G"), QEMU_OPTS=os.environ.get("QEMU_OPTS", "-smp 2 -cpu max"))
    env.pop("KEEP", None)
    env["MOVE"] = "1"  # the copy is the test's: no second one
    try:
        subprocess.run([sys.executable, SHOTS, disk, script, out], env=env, check=True)
    finally:
        if os.path.exists(disk):
            os.remove(disk)

    # The misses that look Italian.
    log = open(os.path.join(out, "serial.log"), encoding="utf-8", errors="replace").read()
    log = re.sub(r"\x1b\[[0-9;]*m", "", log)
    misses = sorted({m.strip() for m in re.findall(r"^MISS (.+)$", log, re.M)})
    italian = set()
    other = set()
    for k, v in cat.items():
        italian.update(words(k))
        other.update(words(v))
    italian_only = {w for w in italian - other if len(w) >= 4} | SHORT
    ignore = set(open(os.path.join(ROOT, "tools/lang/ignore.txt"), encoding="utf-8").read().split("\n"))
    # A text cut short ("…") of one the catalog has: drawn translated, cut.
    values = list(cat.values())
    cut = lambda m: m.endswith("…") and any(v.startswith(m[:-1]) for v in values)
    found = [m for m in misses if m not in ignore and not cut(m) and any(w in italian_only for w in words(m))]
    report = os.path.join(out, "report.txt")
    with open(report, "w", encoding="utf-8") as f:
        f.write(f"{len(misses)} texts not in the {lang} catalog, {len(found)} look Italian:\n\n")
        f.writelines(m + "\n" for m in found)
    print(f"{len(misses)} texts drawn without a translation, {len(found)} look Italian (see {report})")
    for m in found:
        print("  " + m)
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
