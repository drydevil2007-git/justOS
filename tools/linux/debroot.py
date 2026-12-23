#!/usr/bin/env python3
"""Builds a Linux file tree from Debian packages, for justOS's Linux layer.

justOS runs Linux programs on its own kernel; dynamically linked ones need
the dynamic loader (ld-linux-x86-64.so.2), glibc and whatever libraries
they link. This tool takes package names, follows their dependencies in
the Debian archive, downloads the .deb files (checking them against the
archive's SHA-256 sums), and unpacks them into one tree that the image
build copies onto the system volume.

    tools/linux/debroot.py --out build/linux libc6
    tools/linux/debroot.py --out build/linux --dist trixie firefox-esr
    tools/linux/debroot.py --out build/linux --locales it_IT.UTF-8 libc-bin gtk-3-examples

Downloads are kept in --cache (build/debcache), so a second run is quick
and offline. The tree follows Debian's merged /usr: /bin, /sbin, /lib and
/lib64 are links into /usr. Documentation, man pages and translations are
left out unless --keep-docs is given, and so are glibc's modules for
legacy character sets; the translations into the languages of --locales
stay. Nothing here runs package scripts: the files are only unpacked. The
caches some of those scripts would make (gdk-pixbuf's loaders, GLib's
compiled settings schemas and modules, the MIME database, icon theme
caches) are made afterwards by running the tree's own tools through its
own dynamic loader, on this machine (Linux x86-64): see `caches`. So are
the glibc locales of --locales, which Debian's `locales` package would
compile in its scripts: see `compile_locales`.

Only the Python standard library is needed. Packages compressed with zstd
(Ubuntu's) need the `zstd` program; Debian's use xz.
"""
import argparse
import gzip
import hashlib
import io
import lzma
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

MIRROR = os.environ.get("DEBIAN_MIRROR", "https://deb.debian.org/debian")

# Packages that dependencies name but a justOS tree never needs: package
# management, init and login machinery, and interpreters only maintainer
# scripts use.
SKIP = {
    "debconf", "debconf-2.0", "cdebconf", "install-info", "ucf", "perl-base", "perl",
    "init-system-helpers", "adduser", "passwd", "login", "systemd", "systemd-sysv", "sensible-utils",
    "debianutils", "lsb-base", "sysvinit-utils", "usrmerge", "usr-is-merged", "dconf-service",
    "default-dbus-session-bus", "dbus-session-bus", "dbus", "dbus-bin", "dbus-daemon", "dbus-system-bus-common",
    "dbus-session-bus-common", "dbus-user-session", "systemd-timesyncd", "procps", "mount", "util-linux",
    "coreutils", "tar", "gzip", "findutils", "grep", "sed", "bash", "dash", "libc-bin", "tzdata",
    "readline-common", "libpam-runtime", "libpam-modules", "libpam-modules-bin",
}

# Parts of packages left out of the tree (unless --keep-docs): documentation,
# translations (but those into the languages of --locales, see
# `translation_kept`), glibc's iconv modules for legacy character sets (8
# MiB; UTF-8 needs none of them), and Chromium's copies of the spelling
# dictionaries (Firefox reads those in usr/share/hunspell).
TRANSLATIONS = "usr/share/locale/"
DOCS = ("usr/share/doc/", "usr/share/man/", "usr/share/info/", TRANSLATIONS, "usr/share/lintian/",
        "usr/share/bug/", "usr/share/doc-base/", "usr/share/bash-completion/", "usr/share/menu/",
        "usr/lib/x86_64-linux-gnu/gconv/", "usr/share/hunspell-bdic/")

# Mesa's Vulkan drivers for graphics cards justOS has no driver for (and
# their layers): lavapipe, which draws with the processor, venus
# (libvulkan_virtio.so, icd.d/virtio_icd.json), which hands Vulkan to the
# host's GPU through virtio-gpu, and anv (libvulkan_intel.so), for Intel
# graphics through /dev/dri/renderD129, are kept.
VULKAN = "usr/lib/x86_64-linux-gnu/libvulkan_"
DROPPED = tuple(f"{VULKAN}{d}.so" for d in ("intel_hasvk", "nouveau", "radeon", "gfxstream")) + \
    tuple(f"usr/share/vulkan/icd.d/{d}_icd.json" for d in ("intel_hasvk", "nouveau", "radeon", "gfxstream_vk")) + \
    ("usr/lib/x86_64-linux-gnu/libVkLayer_", "usr/share/vulkan/implicit_layer.d/", "usr/share/vulkan/explicit_layer.d/",
     "usr/bin/mesa-overlay-control.py")


def fetch(url, dest):
    """Downloads `url` to `dest` (through a temporary file)."""
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    tmp = dest + ".part"
    req = urllib.request.Request(url, headers={"User-Agent": "justos-debroot/1.0"})
    with urllib.request.urlopen(req, timeout=120) as r, open(tmp, "wb") as f:
        shutil.copyfileobj(r, f)
    os.replace(tmp, dest)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def deb_file(a, name, fields):
    """The .deb of package `name` (its index `fields`) in the cache,
    downloaded unless it is there with the archive's checksum."""
    deb = os.path.join(a.cache, "pool", os.path.basename(fields["Filename"]))
    if not os.path.exists(deb) or sha256(deb) != fields["SHA256"]:
        print(f"debroot: download {name} {fields['Version']}", file=sys.stderr)
        fetch(f"{a.mirror}/{fields['Filename']}", deb)
        if sha256(deb) != fields["SHA256"]:
            os.remove(deb)
            raise SystemExit(f"debroot: {name}: checksum mismatch")
    return deb


# ----------------------------------------------------------------------------
# The archive index


def load_index(mirror, dist, cache, components, refresh):
    """{name: fields} for the newest version of each amd64 package, and
    {virtual name: [providers]}."""
    pkgs, provides = {}, {}
    for comp in components:
        path = os.path.join(cache, f"{dist}-{comp}-Packages.xz")
        if refresh or not os.path.exists(path):
            print(f"debroot: index {dist}/{comp}", file=sys.stderr)
            fetch(f"{mirror}/dists/{dist}/{comp}/binary-amd64/Packages.xz", path)
        text = lzma.open(path, "rt", encoding="utf-8", errors="replace").read()
        for block in text.split("\n\n"):
            fields, key = {}, None
            for line in block.splitlines():
                if line.startswith((" ", "\t")) and key:
                    fields[key] += "\n" + line.strip()
                elif ":" in line:
                    key, _, value = line.partition(":")
                    fields[key] = value.strip()
            name = fields.get("Package")
            if not name:
                continue
            pkgs[name] = fields
            for p in split_deps(fields.get("Provides", "")):
                provides.setdefault(p[0], []).append(name)
    return pkgs, provides


def split_deps(text):
    """A Depends field as a list of alternatives, each a list of names
    (versions and architecture qualifiers dropped)."""
    out = []
    for group in text.split(","):
        alts = []
        for alt in group.split("|"):
            alt = re.sub(r"\(.*?\)|\[.*?\]|<.*?>", "", alt).strip()
            alt = alt.split(":")[0].strip()
            if alt:
                alts.append(alt)
        if alts:
            out.append(alts)
    return out


def resolve(wanted, pkgs, provides, skip):
    """The packages to unpack: `wanted` and everything they depend on."""
    chosen, queue = [], list(wanted)
    seen = set()

    def pick(alts):
        for a in alts:
            if a in seen or a in skip:
                return None  # already there, or deliberately left out
        for a in alts:
            if a in pkgs:
                return a
            for p in provides.get(a, []):
                if p not in skip:
                    return p
        return None

    while queue:
        name = queue.pop(0)
        if name in seen:
            continue
        if name not in pkgs:
            real = [p for p in provides.get(name, []) if p not in skip]
            if not real:
                raise SystemExit(f"debroot: no package {name!r}")
            name = real[0]
            if name in seen:
                continue
        seen.add(name)
        chosen.append(name)
        f = pkgs[name]
        for alts in split_deps(f.get("Pre-Depends", "")) + split_deps(f.get("Depends", "")):
            got = pick(alts)
            if got and got not in seen:
                queue.append(got)
        # As the store does (kernel/src/apt.rs, COMPANIONS): Qt's Wayland
        # plugin comes with Qt.
        for with_, add in COMPANIONS:
            if name == with_ and add in pkgs and add not in seen and add not in skip:
                queue.append(add)
    return chosen


COMPANIONS = [("libqt5gui5", "qtwayland5"), ("libqt5gui5t64", "qtwayland5"), ("libqt6gui6", "qt6-wayland")]


# ----------------------------------------------------------------------------
# Unpacking


def ar_members(data):
    """The members of an `ar` archive (a .deb): {name: bytes}."""
    if data[:8] != b"!<arch>\n":
        raise ValueError("not a .deb")
    out, at = {}, 8
    while at + 60 <= len(data):
        head = data[at:at + 60]
        name = head[:16].decode().strip().rstrip("/")
        size = int(head[48:58].decode().strip())
        at += 60
        out[name] = data[at:at + size]
        at += size + (size & 1)
    return out


def control_file(deb, want):
    """The file `want` of a package's control part (its debconf templates),
    or None."""
    for name, blob in ar_members(open(deb, "rb").read()).items():
        if not name.startswith("control.tar"):
            continue
        if name.endswith(".xz"):
            blob = lzma.decompress(blob)
        elif name.endswith(".zst"):
            blob = subprocess.run(["zstd", "-dc"], input=blob, capture_output=True, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(blob)) as tar:
            for m in tar.getmembers():
                if m.isfile() and m.name.lstrip("./") == want:
                    return tar.extractfile(m).read()
    return None


def data_tar(deb):
    m = ar_members(open(deb, "rb").read())
    for name, blob in m.items():
        if name.startswith("data.tar"):
            if name.endswith(".xz"):
                return tarfile.open(fileobj=io.BytesIO(lzma.decompress(blob)))
            if name.endswith(".gz") or name == "data.tar":
                return tarfile.open(fileobj=io.BytesIO(blob))
            if name.endswith(".zst"):
                raw = subprocess.run(["zstd", "-dc"], input=blob, capture_output=True, check=True).stdout
                return tarfile.open(fileobj=io.BytesIO(raw))
            raise ValueError(f"{deb}: {name} is in an unknown format")
    raise ValueError(f"{deb}: no data.tar")


def usr_path(name):
    """A package path in the merged-/usr layout (lib/x → usr/lib/x)."""
    name = name.lstrip("./")
    first = name.split("/", 1)[0]
    if first in ("bin", "sbin", "lib", "lib64", "lib32", "libx32"):
        return "usr/" + name
    return name


class Names:
    """JustFS compares names without regard to case, so two paths that
    differ only in case are one place there. Folders take the spelling seen
    first; a file whose name collides with another's is left out."""

    def __init__(self):
        self.seen = {}  # lowercased path -> (spelling, is a folder)
        self.dropped = []

    def place(self, rel, is_dir):
        """The spelling to use for `rel`, or None to leave it out."""
        parts, out = rel.strip("/").split("/"), []
        for i, part in enumerate(parts):
            cand = "/".join(out + [part])
            key = cand.lower()
            last = i == len(parts) - 1
            if key in self.seen:
                spelling, was_dir = self.seen[key]
                if last and not is_dir and spelling != cand:
                    self.dropped.append(rel)
                    return None
                out = spelling.split("/")
            else:
                self.seen[key] = (cand, not last or is_dir)
                out.append(part)
        return "/".join(out)


def language(locale):
    """The language of a locale or of a translations folder: "it" for
    it_IT.UTF-8, it_IT, it@variant and it."""
    return re.split(r"[_.@]", locale)[0]


def translation_kept(rel, languages):
    """Whether `rel` is a translation into one of `languages`
    (usr/share/locale/it/, it_IT/ or it@variant/ for "it"), or the folder
    they are in."""
    path = rel.rstrip("/") + "/"
    if not languages or not path.startswith(TRANSLATIONS):
        return False
    first = path[len(TRANSLATIONS):].split("/")[0]
    return first == "" or language(first) in languages


def unpack(deb, out, keep_docs, names, listing=None, languages=()):
    """Unpacks one package; `listing` (a list) gets the paths unpacked, as
    dpkg's .list files name them. Translations into `languages` stay."""
    files = 0
    with data_tar(deb) as tar:
        for m in tar.getmembers():
            rel = usr_path(m.name)
            if not rel or rel.startswith("..") or "/../" in rel:
                continue
            if not keep_docs and (rel.rstrip("/") + "/").startswith(DOCS) and not translation_kept(rel, languages):
                continue
            if rel.startswith(DROPPED) and not m.isdir():
                continue
            rel = names.place(rel, m.isdir())
            if rel is None:
                continue
            dest = os.path.join(out, rel)
            if listing is not None:
                listing.append("/" + rel.rstrip("/"))
            if m.isdir():
                os.makedirs(dest, exist_ok=True)
                continue
            if os.path.isdir(dest) and not os.path.islink(dest):
                continue  # a link of the merged /usr (bin -> usr/bin): the tree is merged already
            os.makedirs(os.path.dirname(dest), exist_ok=True)
            if os.path.lexists(dest):
                os.remove(dest)
            if m.issym():
                os.symlink(m.linkname, dest)
            elif m.islnk():
                src = os.path.join(out, names.place(usr_path(m.linkname), False) or usr_path(m.linkname))
                shutil.copyfile(src, dest)
            elif m.isfile():
                with tar.extractfile(m) as src, open(dest, "wb") as f:
                    shutil.copyfileobj(src, f)
                os.chmod(dest, 0o755 if m.mode & 0o111 else 0o644)
            files += 1
    return files


# The longest name JustFS keeps (bytes); Linux allows 255.
MAX_NAME = 56


def drop_long_names(out):
    """Leaves out what JustFS cannot name (so far only some of the MIME
    database's per-type descriptions, which programs can do without)."""
    gone = []
    for root, dirs, files in os.walk(out, topdown=True):
        for name in list(dirs) + files:
            if len(name.encode()) > MAX_NAME:
                p = os.path.join(root, name)
                if os.path.isdir(p) and not os.path.islink(p):
                    shutil.rmtree(p)
                    dirs.remove(name)
                else:
                    os.remove(p)
                gone.append(os.path.relpath(p, out))
    for rel in gone:
        print(f"debroot: left out {rel} (its name is longer than {MAX_NAME} bytes)", file=sys.stderr)


def run_tool(out, tool, *args, env=None):
    """Runs one of the tree's programs with the tree's loader and libraries;
    its output, or None if it cannot run here."""
    loader = os.path.join(out, "usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2")
    libs = os.path.join(out, "usr/lib/x86_64-linux-gnu")
    if not os.path.exists(loader) or not os.path.exists(os.path.join(out, tool)):
        return None
    try:
        r = subprocess.run([loader, "--library-path", libs, os.path.join(out, tool), *args],
                           capture_output=True, env={**os.environ, **(env or {})}, timeout=300)
    except OSError:
        return None
    if r.returncode != 0:
        print(f"debroot: {tool}: {r.stderr.decode(errors='replace').strip()[:200]}", file=sys.stderr)
        return None
    return r.stdout


def caches(out):
    """What package scripts would have made, for the programs that need it:
    each step runs only when its tool is in the tree."""
    made = []
    lib = "usr/lib/x86_64-linux-gnu"
    # gdk-pixbuf: which loader module reads which picture format. The
    # paths in the cache are the tree's, as programs see them.
    mods = os.path.join(out, lib, "gdk-pixbuf-2.0/2.10.0/loaders")
    if os.path.isdir(mods):
        files = sorted(os.path.join(mods, f) for f in os.listdir(mods) if f.endswith(".so"))
        text = run_tool(out, f"{lib}/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders", *files)
        if text is not None:
            text = text.decode().replace(os.path.abspath(out) + "/", "/").replace(out.rstrip("/") + "/", "/")
            with open(os.path.join(mods, "..", "loaders.cache"), "w") as f:
                f.write(text)
            made.append("gdk-pixbuf loaders")
    # GLib: settings schemas, compiled; GIO's modules.
    schemas = os.path.join(out, "usr/share/glib-2.0/schemas")
    if os.path.isdir(schemas) and run_tool(out, f"{lib}/glib-2.0/glib-compile-schemas", schemas) is not None:
        made.append("GSettings schemas")
    gio = os.path.join(out, lib, "gio/modules")
    if os.path.isdir(gio) and run_tool(out, f"{lib}/glib-2.0/gio-querymodules", gio) is not None:
        made.append("GIO modules")
    # The MIME database (types, globs, magic).
    mime = os.path.join(out, "usr/share/mime")
    if os.path.isdir(os.path.join(mime, "packages")) and run_tool(out, "usr/bin/update-mime-database", mime) is not None:
        made.append("MIME database")
    # Icon themes: an index of every icon, so a program need not look
    # through the folders.
    icons = os.path.join(out, "usr/share/icons")
    if os.path.isdir(icons):
        n = 0
        for theme in sorted(os.listdir(icons)):
            d = os.path.join(icons, theme)
            if os.path.exists(os.path.join(d, "index.theme")):
                if run_tool(out, "usr/bin/gtk-update-icon-cache", "-q", "-f", "-t", d) is not None:
                    n += 1
        if n:
            made.append(f"{n} icon caches")
    # Wine: libwine's script copies MinGW's zlib1.dll among Wine's own
    # DLLs, marked as a builtin one (Debian's user32.dll needs it).
    for mingw, arch in (("i686", "i386"), ("x86_64", "x86_64")):
        src = os.path.join(out, f"usr/{mingw}-w64-mingw32/lib/zlib1.dll")
        dst = os.path.join(out, lib, f"wine/{arch}-windows")
        if os.path.exists(src) and os.path.isdir(dst):
            with open(src, "rb") as f:
                dll = f.read()
            with open(os.path.join(dst, "zlib1.dll"), "wb") as f:
                f.write(dll[:64] + b"Wine builtin DLL" + bytes(16) + dll[96:])
            made.append(f"Wine's {arch} zlib1.dll")
    if made:
        print("debroot: made " + ", ".join(made))


def compile_locales(a, pkgs, locales):
    """The glibc locales `locales` ("it_IT.UTF-8"), compiled as locale-gen
    does in the scripts of Debian's `locales` package: from that package's
    definitions, by the tree's own localedef, so that the files have the
    format of the tree's glibc whatever this machine's is. Each goes into
    the folder of usr/lib/locale that glibc looks for ("it_IT.utf8"), with
    no locale archive; the package itself (13 MiB of definitions, for
    every language) stays out of the tree. A locale that cannot be made
    here is only missing: programs then run with C.UTF-8."""
    if "locales" not in pkgs:
        print("debroot: no package 'locales': no locales compiled", file=sys.stderr)
        return
    deb = deb_file(a, "locales", pkgs["locales"])
    made = []
    with tempfile.TemporaryDirectory() as tmp:
        with data_tar(deb) as tar:
            for m in tar.getmembers():
                rel = usr_path(m.name)
                if m.isfile() and rel.startswith("usr/share/i18n/"):
                    dest = os.path.join(tmp, rel)
                    os.makedirs(os.path.dirname(dest), exist_ok=True)
                    with tar.extractfile(m) as s, open(dest, "wb") as f:
                        shutil.copyfileobj(s, f)
        i18n = os.path.join(tmp, "usr/share/i18n")
        for name in locales:
            # it_IT.UTF-8@variant is the definition it_IT@variant in the
            # character set UTF-8; the folder's name has the set in lower
            # case and without punctuation (utf8), as glibc looks for it.
            base, charset, variant = re.fullmatch(r"([^.@]+)(?:\.([^@]+))?(@.+)?", name).groups("")
            charset = charset or "UTF-8"
            source = os.path.join(i18n, "locales", base + variant)
            charmap = os.path.join(i18n, "charmaps", charset + ".gz")
            if not os.path.exists(source) or not os.path.exists(charmap):
                print(f"debroot: no definition of the locale {name}", file=sys.stderr)
                continue
            with gzip.open(charmap) as s, open(os.path.join(tmp, charset), "wb") as f:
                shutil.copyfileobj(s, f)
            folder = f"{base}.{re.sub(r'[^a-z0-9]', '', charset.lower())}{variant}"
            dest = os.path.join(os.path.abspath(a.out), "usr/lib/locale", folder)
            # -c: the files even with warnings about the definition, as
            # locale-gen makes them.
            if run_tool(a.out, "usr/bin/localedef", "--no-archive", "-c", "-i", source, "-f", os.path.join(tmp, charset),
                        dest, env={"I18NPATH": i18n}) is None:
                print(f"debroot: the locale {name} could not be compiled", file=sys.stderr)
                continue
            made.append(f"{name} (usr/lib/locale/{folder})")
    if made:
        print("debroot: compiled the locales " + ", ".join(made))


def dpkg_database(out, chosen, pkgs, lists):
    """dpkg's database for the tree (/var/lib/dpkg): every package unpacked
    here is "installed", so that dpkg knows what the image has, checks the
    dependencies of a .deb opened later, and can remove or upgrade what it
    installs. Nothing is configured by scripts (none ran): the tree is what
    the packages' scripts would have made, see `caches`."""
    db = os.path.join(out, "var/lib/dpkg")
    os.makedirs(os.path.join(db, "info"), exist_ok=True)
    os.makedirs(os.path.join(db, "updates"), exist_ok=True)
    os.makedirs(os.path.join(db, "triggers"), exist_ok=True)
    os.makedirs(os.path.join(db, "alternatives"), exist_ok=True)
    os.makedirs(os.path.join(out, "var/log"), exist_ok=True)
    os.makedirs(os.path.join(out, "etc/dpkg"), exist_ok=True)
    keep = ("Package", "Priority", "Section", "Installed-Size", "Maintainer", "Architecture", "Multi-Arch", "Source",
            "Version", "Provides", "Depends", "Pre-Depends", "Recommends", "Suggests", "Conflicts", "Breaks",
            "Replaces", "Description", "Homepage")
    status = []
    for n in chosen:
        f = pkgs[n]
        lines = [f"Package: {n}", "Status: install ok installed"]
        for k in keep[1:]:
            if k in f:
                v = f[k].replace("\n", "\n ")
                lines.append(f"{k}: {v}")
        status.append("\n".join(lines) + "\n")
        # Multi-Arch: same packages are named with their architecture.
        base = f"{n}:{f['Architecture']}" if f.get("Multi-Arch") == "same" else n
        with open(os.path.join(db, "info", base + ".list"), "w") as lf:
            lf.write("/.\n" + "".join(p + "\n" for p in lists.get(n, [])))
    with open(os.path.join(db, "status"), "w") as f:
        f.write("\n".join(status))
    for name in ("available", "diversions", "statoverride", "lock", "lock-frontend", "triggers/Unincorp", "triggers/File"):
        open(os.path.join(db, name), "w").close()
    # The layout of the database: with multiarch names (name:amd64.list),
    # which dpkg would otherwise convert the folder to.
    with open(os.path.join(db, "info", "format"), "w") as f:
        f.write("1\n")
    print(f"debroot: dpkg database with {len(chosen)} packages")


def wine32(a, pkgs, names):
    """Wine's DLLs for 32-bit Windows programs. Debian keeps them in the
    i386 build of libwine, next to 32-bit Linux libraries a 64-bit system
    has no use for; Wine's 64-bit loader runs 32-bit programs with the DLLs
    alone (its "new WoW64" mode), looking for them beside the 64-bit ones.
    So only those files are taken, from the package of the same version."""
    version = pkgs["libwine"]["Version"]
    path = os.path.join(a.cache, f"{a.dist}-main-i386-Packages.xz")
    if a.refresh or not os.path.exists(path):
        print(f"debroot: index {a.dist}/main (i386)", file=sys.stderr)
        fetch(f"{a.mirror}/dists/{a.dist}/main/binary-i386/Packages.xz", path)
    fields = None
    for block in lzma.open(path, "rt", encoding="utf-8", errors="replace").read().split("\n\n"):
        if block.startswith("Package: libwine\n"):
            f = dict(line.split(": ", 1) for line in block.splitlines() if ": " in line and not line.startswith(" "))
            if f.get("Version") == version:
                fields = f
    if fields is None:
        print(f"debroot: no i386 libwine {version}: 32-bit Windows programs will not run", file=sys.stderr)
        return 0
    deb = deb_file(a, "libwine:i386", fields)
    src, dst = "usr/lib/i386-linux-gnu/wine/i386-windows/", "usr/lib/x86_64-linux-gnu/wine/i386-windows/"
    files = 0
    with data_tar(deb) as tar:
        for m in tar.getmembers():
            rel = usr_path(m.name)
            if not m.isfile() or not rel.startswith(src) or "/" in rel[len(src):]:
                continue
            rel = names.place(dst + rel[len(src):], False)
            if rel is None:
                continue
            dest = os.path.join(a.out, rel)
            os.makedirs(os.path.dirname(dest), exist_ok=True)
            with tar.extractfile(m) as s, open(dest, "wb") as f:
                shutil.copyfileobj(s, f)
            os.chmod(dest, 0o644)
            files += 1
    print(f"debroot: {files} DLLs for 32-bit Windows programs (libwine:i386 {version})")
    return files


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("packages", nargs="+")
    ap.add_argument("--out", required=True, help="the tree to build (replaced)")
    ap.add_argument("--dist", default="trixie")
    ap.add_argument("--mirror", default=MIRROR)
    ap.add_argument("--cache", default="build/debcache")
    ap.add_argument("--components", default="main")
    ap.add_argument("--skip", default="", help="more packages to leave out, comma-separated")
    ap.add_argument("--refresh", action="store_true", help="download the index again")
    ap.add_argument("--keep-docs", action="store_true")
    ap.add_argument("--locales", default="",
                    help="glibc locales to compile, comma-separated (it_IT.UTF-8); their languages' translations stay")
    ap.add_argument("--list", action="store_true", help="only print the packages")
    a = ap.parse_args()

    skip = SKIP | {s for s in a.skip.split(",") if s}
    pkgs, provides = load_index(a.mirror, a.dist, a.cache, a.components.split(","), a.refresh)
    chosen = resolve(a.packages, pkgs, provides, skip - set(a.packages))
    if a.list:
        for n in chosen:
            print(n, pkgs[n]["Version"], pkgs[n].get("Installed-Size", "?"), "KiB")
        return

    if os.path.isdir(a.out):
        shutil.rmtree(a.out)
    os.makedirs(os.path.join(a.out, "usr"))
    total = 0
    names = Names()
    lists = {}
    locales = [s for s in a.locales.split(",") if s]
    languages = {language(s) for s in locales}
    for n in chosen:
        deb = deb_file(a, n, pkgs[n])
        listing = []
        total += unpack(deb, a.out, a.keep_docs, names, listing, languages)
        lists[n] = listing
    if "libwine" in chosen:
        total += wine32(a, pkgs, names)
    # /bin/sh is dash, as Debian's install scripts would make it.
    sh = os.path.join(a.out, "usr", "bin", "sh")
    if os.path.exists(os.path.join(a.out, "usr", "bin", "dash")) and not os.path.lexists(sh):
        os.symlink("dash", sh)
    for d in ("bin", "sbin", "lib", "lib64"):
        os.makedirs(os.path.join(a.out, "usr", d), exist_ok=True)
        os.symlink(f"usr/{d}", os.path.join(a.out, d))
    if locales:
        compile_locales(a, pkgs, locales)
    caches(a.out)
    drop_long_names(a.out)
    if "dpkg" in chosen:
        # The locales compiled above are what the `locales` package is for:
        # dpkg counts it as installed (without its 13 MiB of definitions),
        # so that packages asking for it (LibreOffice's Italian) install.
        registered = list(chosen)
        if locales and "locales" in pkgs and "locales" not in registered:
            registered.append("locales")
            lists["locales"] = []
        dpkg_database(a.out, registered, pkgs, lists)
        # Debconf templates stay where dpkg-query --control-path finds them:
        # ucf, run by later packages' scripts, loads its own from there.
        for n in chosen:
            tpl = control_file(deb_file(a, n, pkgs[n]), "templates")
            if tpl:
                f = pkgs[n]
                base = f"{n}:{f['Architecture']}" if f.get("Multi-Arch") == "same" else n
                with open(os.path.join(a.out, "var/lib/dpkg/info", base + ".templates"), "wb") as tf:
                    tf.write(tpl)
    # The base system's packages, which justOS does not remove: what dpkg
    # counts as installed (`locales` too).
    with open(os.path.join(a.out, "usr", "PACKAGES"), "w") as f:
        for n in registered if "dpkg" in chosen else chosen:
            f.write(f"{n} {pkgs[n]['Version']}\n")
    for rel in names.dropped:
        print(f"debroot: left out {rel} (its name differs only in case from another)", file=sys.stderr)
    print(f"debroot: {len(chosen)} packages, {total} files in {a.out}")


if __name__ == "__main__":
    main()
