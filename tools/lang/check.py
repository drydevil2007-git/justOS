#!/usr/bin/env python3
"""The texts of justOS's interface that a language's catalog lacks.

The interface is written in Italian in the sources; `system/libs/justlang`
translates what is drawn from a catalog per language (en.txt, de.txt).
This script finds the string literals of the sources that look like texts
of the interface (not in a comment, not a log message, which the sources
write in English, not a key or a path), turns the parts of format strings
into `{}`, and prints those the catalog has no translation for.

    tools/lang/check.py en             how many are missing, by file
    tools/lang/check.py en --list      the missing texts, by file
    tools/lang/check.py en --append    adds them to en.txt, untranslated
                                       (an entry with no translation is
                                       skipped, so the Italian shows)

Texts that are not the interface's but look like it go in ignore.txt.
"""
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SOURCES = [
    "system/kernel/src/gui",
    "system/kernel/src/apt.rs",
    "system/kernel/src/sandbox.rs",
    "system/kernel/src/store.rs",
    "system/kernel/src/install",
    "system/kernel/src/appupdate.rs",
    "system/kernel/src/sysupdate.rs",
    "system/kernel/src/net",
    "system/kernel/src/bt",
    "system/kernel/src/connect",
    "system/libs/justshell/src",
    "system/libs/justkit/src",
    "system/libs/justsetup/src",
    "system/libs/justwifi/src",
]
CATALOGS = os.path.join(ROOT, "system/libs/justlang/src")
IGNORE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "ignore.txt")

# Macros whose texts are for the log or the developer, in English.
LOG = re.compile(r"(?:\b(?:println|print|eprintln|debug|info|warn|error|trace|panic|assert|assert_eq|debug_assert|unreachable|todo|unimplemented|log|kprintln|serial_println)!|\.expect)\s*\(\s*$")
ITALIAN = re.compile(r"[àèéìíòóùú]|\b(?:il|lo|la|gli|le|un|una|di|del|della|dei|delle|che|non|per|con|su|nel|nella|sono|è|questo|questa|si|ci|da|al|alla|ai|dal|come|anche|più|ancora|tutti|tutto|apri|chiudi|nuovo|nuova|file|cartella|impostazioni|annulla|salva|elimina|cerca)\b", re.I)
WORD = re.compile(r"^[A-ZÀ-Ú][a-zà-ú']+(?: [a-zà-ú']+)*$")


def literals(text):
    """(string, line, preceding text on the line) for each "..." literal,
    outside comments, with escapes undone. Raw strings are skipped."""
    i, n, line = 0, len(text), 1
    while i < n:
        c = text[i]
        if c == "\n":
            line += 1
            i += 1
        elif text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif text.startswith("/*", i):
            j = text.find("*/", i)
            line += text.count("\n", i, j)
            i = n if j < 0 else j + 2
        elif c == "r" and re.match(r'r#*"', text[i:i + 10]) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            m = re.match(r'r(#*)"', text[i:])
            end = text.find('"' + m.group(1), i + len(m.group(0)))
            line += text.count("\n", i, end)
            i = end + 1 + len(m.group(1))
        elif c == "'":
            # A char literal ('"' among them) or a lifetime.
            m = re.match(r"'(?:\\.|\\u\{[0-9a-fA-F]+\}|[^\\'])'", text[i:])
            i += len(m.group(0)) if m else 1
        elif c == '"':
            j = i + 1
            out = []
            start = line
            while j < n and text[j] != '"':
                if text[j] == "\\":
                    e = text[j + 1]
                    if e == "n":
                        out.append("\n")
                    elif e == "t":
                        out.append("\t")
                    elif e == "u":
                        m = re.match(r"u\{([0-9a-fA-F]+)\}", text[j + 1:])
                        out.append(chr(int(m.group(1), 16)))
                        j += len(m.group(0)) - 1
                    elif e == "\n":
                        line += 1
                        k = j + 2
                        while k < n and text[k] in " \t\n":
                            line += text[k] == "\n"
                            k += 1
                        j = k
                        continue
                    else:
                        out.append(e)
                    j += 2
                    continue
                if text[j] == "\n":
                    line += 1
                out.append(text[j])
                j += 1
            before = text[text.rfind("\n", 0, i) + 1:i]
            # The macro this literal is the first argument of, if any, may
            # be on the line before ("println!(\n    \"...\"").
            if not before.strip():
                k = text.rfind("\n", 0, max(0, text.rfind("\n", 0, i)))
                before = text[k + 1:i]
            yield "".join(out), start, before
            i = j + 1
        else:
            i += 1


def normal(s):
    """A format string's parts as {}, its {{ }} as { }."""
    s = re.sub(r"\{\{", "\0", s)
    s = re.sub(r"\}\}", "\1", s)
    s = re.sub(r"\{[^{}]*\}", "{}", s)
    return s.replace("\0", "{").replace("\1", "}")


# Words of the catalogs' Italian texts: a literal made mostly of them is a
# text of the interface too ("Rete e Wi-Fi", "{} risultati").
VOCAB = set()
ENGLISH = re.compile(r"\b(?:the|an|is|was|of|to|cannot|can't|not|on|and|or|for|with|from|by|at|it|be|has|have|are|this|that|failed|error|done|never|after|wrong|missing|found|only|its|got|did|does|unknown|invalid|should|must|will|which|when|while|out|into|without|again|refused|lost|accepted|installed|connected|disconnected)\b", re.I)


def words(t):
    return [w.lower() for w in re.findall(r"[A-Za-zÀ-ÿ']{3,}", t)]


def interface(s, before):
    if LOG.search(before.rstrip()) or re.search(r"#\[|\bconcat!\(|include_\w+!\(", before):
        return False
    t = s.strip()
    if len(t) < 2 or not re.search(r"[a-zà-ú]", t):
        return False
    if re.match(r"^[a-z0-9_.:/\-+=]+$", t) or t.startswith(("sys:", "/", "./", "#!", "http", "\\")) or "::" in t:
        return False
    if ITALIAN.search(t) or WORD.match(t):
        return True
    ws = words(t)
    return bool(ws) and not ENGLISH.search(t) and sum(w in VOCAB for w in ws) * 2 >= len(ws) + 1


def catalog(lang):
    path = os.path.join(CATALOGS, lang + ".txt")
    done, listed = set(), set()
    lines = [l.rstrip("\r\n") for l in open(path, encoding="utf-8") if not l.startswith("#")]
    i = 0
    while i < len(lines):
        if not lines[i]:
            i += 1
            continue
        key = lines[i].replace("\\n", "\n").replace("\\t", "\t")
        listed.add(key)
        if i + 1 < len(lines) and lines[i + 1]:
            done.add(key)
            i += 2
        else:
            i += 1
    return path, done, listed


def ignored():
    if not os.path.exists(IGNORE):
        return set()
    # A text starting with # is written \#.
    return {
        l.rstrip("\n").replace("\\n", "\n").replace("\\t", "\t").removeprefix("\\")
        for l in open(IGNORE, encoding="utf-8")
        if l.strip() and not l.startswith("#")
    }


def texts():
    found = {}
    for src in SOURCES:
        full = os.path.join(ROOT, src)
        files = [full] if full.endswith(".rs") else [os.path.join(d, f) for d, _, fs in os.walk(full) for f in sorted(fs) if f.endswith(".rs")]
        for f in sorted(files):
            text = open(f, encoding="utf-8").read()
            # Tests are not the interface.
            cut = text.find("#[cfg(test)]")
            if cut >= 0:
                text = text[:cut]
            for s, line, before in literals(text):
                if interface(s, before):
                    found.setdefault(normal(s), (os.path.relpath(f, ROOT), line))
    return found


def main():
    if len(sys.argv) < 2 or sys.argv[1] not in ("en", "de"):
        sys.exit(__doc__)
    lang = sys.argv[1]
    path, done, listed = catalog(lang)
    for key in done | listed:
        VOCAB.update(words(key))
    skip = ignored()
    found = texts()
    missing = {k: v for k, v in found.items() if k not in done and k not in skip}
    by_file = {}
    for k, (f, line) in sorted(missing.items(), key=lambda kv: kv[1]):
        by_file.setdefault(f, []).append((line, k))
    if "--append" in sys.argv:
        with open(path, "a", encoding="utf-8") as out:
            for f, items in by_file.items():
                new = [k for _, k in items if k not in listed]
                if new:
                    out.write(f"\n# {f}\n\n")
                    for k in new:
                        out.write(k.replace("\n", "\\n").replace("\t", "\\t") + "\n\n")
    elif "--list" in sys.argv:
        for f, items in by_file.items():
            print(f"# {f}")
            for line, k in items:
                print(f"{line}: {k!r}")
    else:
        for f, items in sorted(by_file.items(), key=lambda kv: -len(kv[1])):
            print(f"{len(items):5}  {f}")
    total = len([k for k in found if k not in skip])
    print(f"{lang}: {total - len(missing)} of {total} texts translated, {len(missing)} missing", file=sys.stderr)


if __name__ == "__main__":
    main()
