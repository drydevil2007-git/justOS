#!/usr/bin/env python3
"""Gives Windows programs (Wine) justOS's look: its colours and typeface,
in every Wine prefix, through Wine's own wine.inf.

Usage: winelook.py <tree>   (the system volume's files; nothing to do
                             without usr/share/wine/wine.inf)

Wine draws windows with the Windows colours in the prefix's registry
(HKCU\\Control Panel\\Colors). wineboot fills a new prefix from wine.inf,
and runs it again on old prefixes when wine.inf changes, so a section of
justOS's values added to what it installs reaches every prefix. The
colours are those of justOS's GTK theme (rootfs/usr/share/themes/justOS),
just UI's: dark, white text, the selection a lighter grey (just UI's
translucent white over the dark).

The title bar colours are markers too: under Wayland Wine draws its own
frame, and justOS's compositor knows it by them and leaves it out of the
window, which the desktop frames (windows_frame in
system/kernel/src/linux/wayland/mod.rs). Change them together.

Windows's font folder (C:\\windows\\Fonts) gets the system's typefaces:
Wine finds them without it, but programs that list the folder themselves,
as those built with fontconfig (Krita, GIMP, Inkscape) when they bring no
configuration, found it empty, and Krita ended on a null pointer laying
out its first text. They are copied (usr/share/wine/winfonts, a copy of
the files, since links may not survive the image) by wine.inf's CopyFiles, and listed in the registry's font list
(HKLM\\Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts) by their
full names: DirectWrite knows the system's typefaces only from that list,
and Wine's has none of these (it finds them for GDI by itself). Without
them DirectWrite had no typeface at all, and Chromium-based programs
(Electron's: Visual Studio Code, Discord; Steam's web helper) recursed
looking for the system font until their stack ran out.

Windows programs that crash get no winedbg either: it is disabled in the
prefix's DLL overrides here (also for programs started in the terminal),
and by WINEDLLOVERRIDES in system/kernel/src/gui/apps/mod.rs for prefixes
the new wine.inf has not reached yet.
"""
import re
import struct
import sys
from pathlib import Path

SECTION = "JustOSLook"

COLORS = {
    # The title bars: markers (see above), next to justOS's ink.
    "ActiveTitle": "27 26 30",
    "GradientActiveTitle": "27 26 30",
    "InactiveTitle": "27 26 29",
    "GradientInactiveTitle": "27 26 29",
    "TitleText": "255 255 255",
    "InactiveTitleText": "201 198 206",
    # Surfaces, as justOS's menus and windows.
    "Background": "27 26 31",
    "AppWorkSpace": "27 26 31",
    "Window": "36 35 41",
    "WindowText": "255 255 255",
    "WindowFrame": "14 13 16",
    "ButtonFace": "44 43 49",
    "ButtonAlternateFace": "44 43 49",
    "ButtonText": "255 255 255",
    "ButtonHilight": "78 76 84",
    "ButtonLight": "60 58 66",
    "ButtonShadow": "22 21 25",
    "ButtonDkShadow": "14 13 16",
    "ActiveBorder": "44 43 49",
    "InactiveBorder": "44 43 49",
    "Menu": "44 43 49",
    "MenuBar": "36 35 41",
    "MenuText": "255 255 255",
    "Scrollbar": "36 35 41",
    "GrayText": "148 145 154",
    "InfoWindow": "27 26 31",
    "InfoText": "255 255 255",
    # The selection, as just UI's (white 16 % over the dark), and links white.
    "Hilight": "66 68 78",
    "HilightText": "255 255 255",
    "MenuHilight": "66 68 78",
    "HotTrackingColor": "255 255 255",
}

# Windows's interface typefaces, as justOS's; its fixed-width ones, as the
# fixed-width typeface the Linux programs have. Wine substitutes only names
# it has no typeface of: those it brings along (Tahoma, System, MS Sans
# Serif, Courier, Fixedsys) stay its own. The interface (menus, dialogs,
# message boxes) is in MS Shell Dlg, which it has not. Arial and Courier New
# are document typefaces: see METRIC.
TYPEFACE = "Allo Variable Friendly"
SUBSTITUTED = ["MS Shell Dlg", "MS Shell Dlg 2", "Segoe UI", "Microsoft Sans Serif"]
MONO_TYPEFACE = "DejaVu Sans Mono"
MONO_SUBSTITUTED = ["Lucida Console", "Consolas"]
# Windows's document typefaces, as free ones with the same measures (each
# letter as wide), when the system has them (the Makefile's WINE_PKGS):
# text laid out for Windows keeps its lines and pages, and programs that
# draw text into boxes of a fixed size do not cut it.
METRIC = {
    "Arial": "Liberation Sans",
    "Helvetica": "Liberation Sans",
    "Arial Narrow": "Liberation Sans Narrow",
    "Times New Roman": "Liberation Serif",
    "Times": "Liberation Serif",
    "Courier New": "Liberation Mono",
    "Calibri": "Carlito",
    "Cambria": "Caladea",
}
OFFICE_PROGRAMS = ["WINWORD.EXE", "EXCEL.EXE", "POWERPNT.EXE", "OUTLOOK.EXE", "ONENOTE.EXE",
                   "MSACCESS.EXE", "MSPUB.EXE"]
FONT_DIRS = ["usr/share/fonts/truetype/liberation", "usr/share/fonts/truetype/crosextra"]
# Typefaces for C:\\windows\\Fonts: Wine's own, the ones with Windows's
# measures, DejaVu and justOS's.
WIN_FONT_DIRS = ["usr/share/wine/fonts", "usr/share/fonts/truetype/wine", "usr/share/fonts/truetype/liberation",
                 "usr/share/fonts/truetype/crosextra", "usr/share/fonts/truetype/dejavu",
                 "usr/share/fonts/truetype/justos"]
WIN_FONTS = "usr/share/wine/winfonts"
FONTS_SECTION = SECTION + "Fonts"


def section(metric: bool = False, fonts: list[str] = (), names: dict[str, str] | None = None) -> list[str]:
    names = names or {}
    lines = [f"[{SECTION}]"]
    lines += [f'HKCU,"Control Panel\\Colors","{name}",,"{value}"' for name, value in COLORS.items()]
    subst = "Software\\Microsoft\\Windows NT\\CurrentVersion\\FontSubstitutes"
    lines += [f'HKLM,"{subst}","{face}",,"{TYPEFACE}"' for face in SUBSTITUTED]
    lines += [f'HKLM,"{subst}","{face}",,"{MONO_TYPEFACE}"' for face in MONO_SUBSTITUTED]
    if metric:
        lines += [f'HKLM,"{subst}","{face}",,"{free}"' for face, free in METRIC.items()]
    else:
        # Without them, Arial and Courier New look like the rest.
        lines += [f'HKLM,"{subst}","Arial",,"{TYPEFACE}"', f'HKLM,"{subst}","Courier New",,"{MONO_TYPEFACE}"']
    # The same names for DirectWrite, which reads Wine's Replacements and not
    # FontSubstitutes: its system collection gets families called Arial,
    # Segoe UI... made of these typefaces. Chromium 126 (Steam's interface)
    # falls back on Arial, Microsoft Sans Serif or Segoe UI and, finding none,
    # drew no text in a font that was not on the page (all of Steam's).
    repl = "Software\\Wine\\Fonts\\Replacements"
    lines += [f'HKCU,"{repl}","{face}",,"{TYPEFACE}"' for face in SUBSTITUTED]
    lines += [f'HKCU,"{repl}","{face}",,"{MONO_TYPEFACE}"' for face in MONO_SUBSTITUTED]
    if metric:
        lines += [f'HKCU,"{repl}","{face}",,"{free}"' for face, free in METRIC.items()]
    else:
        lines += [f'HKCU,"{repl}","Arial",,"{TYPEFACE}"', f'HKCU,"{repl}","Courier New",,"{MONO_TYPEFACE}"']
    # Smooth (greyscale) text, as justOS's own.
    lines += ['HKCU,"Control Panel\\Desktop","FontSmoothing",,"2"',
              'HKCU,"Control Panel\\Desktop","FontSmoothingType",0x10001,1']
    # Notepad writes in Windows's fixed-width typeface (so, justOS's) rather
    # than the old System one, unless the user chose another.
    lines += ['HKCU,"Software\\Microsoft\\Notepad","lfFaceName",0x2,"Consolas"',
              'HKCU,"Software\\Microsoft\\Notepad","iPointSize",0x10003,110']
    # No debugger when a program crashes: winedbg would open a console
    # window and a "Program Error" dialog of Wine's own; the desktop says so
    # in its own words instead. Emptying AeDebug would not do: without a
    # Debugger value Wine starts winedbg all the same. An override of ""
    # disables the program, so the debugger cannot start.
    lines += ['HKCU,"Software\\Wine\\DllOverrides","winedbg.exe",,""']
    # Microsoft 365 brings its own RICHED20.DLL (RichEdit 8, in Microsoft
    # Shared\Office16) and loads it by its path; Wine loads its own riched20
    # in its place all the same (it prefers a builtin unless the builtin is
    # marked otherwise), and Excel ended on a null pointer in it on opening
    # a workbook. Office's programs take the one they bring.
    lines += [f'HKCU,"Software\\Wine\\AppDefaults\\{exe}\\DllOverrides","riched20",,"native,builtin"'
              for exe in OFFICE_PROGRAMS]
    # Wine's light visual style would paint over these colours.
    lines += ['HKCU,"Software\\Microsoft\\Windows\\CurrentVersion\\ThemeManager","ThemeActive",,"0"']
    # Windows 10's dark mode, which programs that draw themselves look at
    # (WPF's and .NET's, Qt's, Electron's): without it they took their light
    # look and, where they use Windows's colours in it, wrote white on white
    # (HandBrake). Kept when there (0x10003): the program or user chose.
    lines += [f'HKCU,"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize","{name}",0x10003,0'
              for name in ("AppsUseLightTheme", "SystemUsesLightTheme")]
    # A Windows service has 3 minutes (Wine's default is 10 seconds) to
    # start and reach services.exe: big ones, as AutoCAD's CER service, take
    # longer than 10 seconds to load here, and their installer then fails
    # (MSI error 1627). Wine's services.exe reads the value only as a string
    # (programs/services/services.c), unlike Windows's DWORD.
    lines += ['HKLM,"System\\CurrentControlSet\\Control","ServicesPipeTimeout",,"180000"']
    # The notification area's saved icons, as Windows keeps them: a header
    # and no icon. Squirrel's installers (Discord) read it to tidy up the
    # icons of old versions and failed at the end when it was not there.
    # Kept when there (0x3: binary, no overwrite).
    tray = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\TrayNotify"
    lines += [f'HKCU,"{tray}","IconStreams",0x3,14,00,00,00,07,00,00,00,01,00,01,00,00,00,00,00,14,00,00,00']
    # The typefaces' files, from Wine's data folder (WINEDATADIR) to the
    # font folder (20); sections of the same name add to Wine's.
    # The typefaces in the registry's font list (DirectWrite's only source).
    lines += [f'HKLM,"Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts","{name}",,"{file}"'
              for file, name in names.items()]
    if fonts:
        lines += ["", "[WineSourceDirs]", f"{FONTS_SECTION} = winfonts",
                  "", "[DestinationDirs]", f"{FONTS_SECTION} = 20",
                  "", f"[{FONTS_SECTION}]"] + list(fonts)
    return lines


def patch(text: str, metric: bool = False, fonts: list[str] = (), names: dict[str, str] | None = None) -> str:
    if f"\n[{SECTION}]\n" in text:
        # Patched before: the section (last in the file) is made anew.
        head = text.split(f"\n[{SECTION}]\n")[0]
        if fonts and f",{FONTS_SECTION}" not in head:
            head = add_copy(head)
        return head.rstrip("\n") + "\n\n" + "\n".join(section(metric, fonts, names)) + "\n"
    lines = text.split("\n")
    out = []
    i = 0
    # wineboot installs [DefaultInstall] and its per-platform variants: the
    # section goes last in each one's AddReg list, after Wine's own values.
    header = re.compile(r"^\[DefaultInstall(\.NT|\.ntamd64|\.ntarm64)?\]\s*$")
    in_install = False
    while i < len(lines):
        line = lines[i]
        if line.startswith("["):
            in_install = bool(header.match(line))
        out.append(line)
        i += 1
        if in_install and line.replace(" ", "").startswith("AddReg=\\"):
            # The list goes on while lines end with a backslash.
            while i < len(lines) and lines[i].rstrip().endswith("\\"):
                out.append(lines[i])
                i += 1
            if i < len(lines):
                out.append(lines[i].rstrip() + ",\\")
                out.append(f"    {SECTION}")
                i += 1
    text = "\n".join(out)
    if fonts:
        text = add_copy(text)
    return text.rstrip("\n") + "\n\n" + "\n".join(section(metric, fonts, names)) + "\n"


def add_copy(text: str) -> str:
    """Adds the typefaces' section to the CopyFiles of [DefaultInstall]
    and its per-platform variants."""
    header = re.compile(r"^\[DefaultInstall(\.NT|\.ntamd64|\.ntarm64)?\]\s*$")
    out = []
    in_install = False
    for line in text.split("\n"):
        if line.startswith("["):
            in_install = bool(header.match(line))
        if in_install and line.replace(" ", "").startswith("CopyFiles=") and FONTS_SECTION not in line:
            line = line.rstrip() + "," + FONTS_SECTION
        out.append(line)
    return "\n".join(out)


def font_name(data: bytes) -> str | None:
    """The full name (name ID 4) of a TrueType or OpenType font, or of a
    collection's first; None if there is none."""
    try:
        base = struct.unpack_from(">I", data, 12)[0] if data[:4] == b"ttcf" else 0
        count = struct.unpack_from(">H", data, base + 4)[0]
        for i in range(count):
            tag, _, offset, _ = struct.unpack_from(">4sIII", data, base + 12 + 16 * i)
            if tag != b"name":
                continue
            _, n, strings = struct.unpack_from(">HHH", data, offset)
            found = {}
            for j in range(n):
                platform, encoding, lang, nid, length, at = struct.unpack_from(">6H", data, offset + 6 + 12 * j)
                raw = data[offset + strings + at:offset + strings + at + length]
                if nid != 4:
                    continue
                if platform == 3 and encoding in (0, 1, 10):
                    found.setdefault(0 if lang == 0x409 else 1, raw.decode("utf-16-be", "replace"))
                elif platform == 1 and encoding == 0:
                    found.setdefault(2, raw.decode("latin-1"))
            if found:
                return found[min(found)].replace('"', "").strip() or None
    except (struct.error, IndexError):
        pass
    return None


def font_names(tree: Path, files: list[str]) -> dict[str, str]:
    """The registry's names (full name and "(TrueType)" or "(OpenType)")
    of the typefaces copied to WIN_FONTS, one name each."""
    names: dict[str, str] = {}
    for f in files:
        data = (tree / WIN_FONTS / f).read_bytes()
        kind = "OpenType" if data[:4] == b"OTTO" else "TrueType"
        name = f"{font_name(data) or Path(f).stem} ({kind})"
        if name not in names.values():
            names[f] = name
    return names


def copy_fonts(tree: Path) -> list[str]:
    """Copies the typefaces to WIN_FONTS; returns their names."""
    dest = tree / WIN_FONTS
    names = []
    for d in WIN_FONT_DIRS:
        src = tree / d
        if not src.is_dir():
            continue
        for f in sorted(src.iterdir()):
            if f.suffix.lower() not in (".ttf", ".ttc", ".otf") or f.name in names:
                continue
            real = f
            # A link in the tree may point at the build machine's root.
            for _ in range(8):
                if not real.is_symlink():
                    break
                t = Path(real.readlink())
                real = tree / str(t).lstrip("/") if t.is_absolute() else real.parent / t
            if not real.is_file():
                continue
            dest.mkdir(parents=True, exist_ok=True)
            (dest / f.name).write_bytes(real.read_bytes())
            names.append(f.name)
    return names


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    inf = Path(sys.argv[1]) / "usr/share/wine/wine.inf"
    if not inf.exists():
        return 0
    text = inf.read_text(encoding="utf-8", errors="surrogateescape")
    metric = all((Path(sys.argv[1]) / d).is_dir() for d in FONT_DIRS)
    fonts = copy_fonts(Path(sys.argv[1]))
    patched = patch(text, metric, fonts, font_names(Path(sys.argv[1]), fonts))
    if patched != text:
        inf.write_text(patched, encoding="utf-8", errors="surrogateescape")
        print(f"winelook: justOS's look for Windows programs in {inf}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
