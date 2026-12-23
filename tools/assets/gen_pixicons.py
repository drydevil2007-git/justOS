#!/usr/bin/env python3
"""Puts the justOS icons into one atlas image.

The icons are pictures of 256 px in tools/assets/src/ticly-sequoia: Ticly
Sequoia's (the icon theme of ArcBase desktop; those the theme has only as
SVG drawn at 256 px) and justOS's own, in satin plastic (see the README
there). Each is made a little larger so that its body (80 % of the
picture) fills the cell as the others do. The symbols of the interface are
not here: they are Lucide's, just UI's icons (tools/assets/gen_symbols.py).

Output: rootfs/system/gui/icons.qoi (a grid of 128 px cells, 8 per row) and
rootfs/system/gui/icons.idx (the icon names, one per line, in grid order).

Usage: tools/assets/gen_pixicons.py [output folder]
       tools/assets/gen_pixicons.py --store <folder>   (icons of the games)
       PREVIEW=sheet.png tools/assets/gen_pixicons.py   (also a preview)
"""
import os
import sys

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import qoi  # noqa: E402

TICLY = os.path.join(HERE, "src", "ticly-sequoia")
OUT = 128          # cell size in the atlas
K = 10             # drawn at K times the size, then reduced
BIG = OUT * K
COLS = 8
TICLY_ZOOM = 1140 / 1030


def ticly(name):
    """An icon (`name`.png in TICLY), zoomed to the cells' size."""
    def draw():
        im = Image.open(os.path.join(TICLY, name + ".png")).convert("RGBA")
        side = round(BIG * TICLY_ZOOM)
        im = im.resize((side, side), Image.LANCZOS)
        off = (side - BIG) // 2
        return im.crop((off, off, off + BIG, off + BIG))
    return draw


def reduce(img):
    return img.resize((OUT, OUT), Image.BOX)


ICONS = [
    ("folder", ticly("folder")),
    ("folder-documents", ticly("folder-documents")),
    ("folder-downloads", ticly("folder-download")),
    ("folder-pictures", ticly("folder-pictures")),
    ("folder-music", ticly("folder-music")),
    ("folder-videos", ticly("folder-videos")),
    ("folder-home", ticly("folder-home")),
    ("folder-desktop", ticly("user-desktop")),
    ("trash", ticly("justos-trash")),
    ("lock", ticly("system-lock-screen")),
    ("wifi", ticly("network-wireless")),
    ("computer", ticly("computer")),
    ("calendar", ticly("justos-calendar")),
    ("activity", ticly("justos-activity")),
    ("screenshot", ticly("applets-screenshooter")),
    ("search", ticly("system-search")),
    ("mail", ticly("internet-mail")),
    ("calculator", ticly("justos-calculator")),
    ("music", ticly("justos-music")),
    ("photos", ticly("justos-photos")),
    ("store", ticly("justos-store")),
    ("text-editor", ticly("justos-text-editor")),
    ("settings", ticly("justos-settings")),
    ("terminal", ticly("justos-terminal")),
    ("files", ticly("justos-files")),
    ("messages", ticly("internet-group-chat")),
    ("camera", ticly("org.kde.kamoso")),
    ("info", ticly("justos-info")),
    ("code", ticly("applications-development")),
    ("help", ticly("help-browser")),
    ("power", ticly("system-shutdown")),
    ("refresh", ticly("system-reboot")),
    ("image-viewer", ticly("org.kde.gwenview")),
    ("clock", ticly("justos-clock")),
    ("download", ticly("org.kde.kget")),
    ("games", ticly("applications-games")),
    ("archive", ticly("utilities-file-archiver")),
    ("apps", ticly("arc-launchpad")),
    ("usb", ticly("drive-removable-media-usb")),
    ("window", ticly("system-run")),
    ("user", ticly("preferences-desktop-user")),
    ("keyboard", ticly("preferences-desktop-keyboard")),
    ("file", ticly("text-x-generic")),
    ("file-text", ticly("text-plain")),
    ("file-pdf", ticly("application-pdf")),
    ("file-image", ticly("image-png")),
    ("file-archive", ticly("application-zip")),
    ("file-code", ticly("text-x-python")),
    ("file-audio", ticly("audio-x-generic")),
    ("file-exe", ticly("application-x-executable")),
    ("file-deb", ticly("application-x-deb")),
    ("notes", ticly("justos-notes")),
    ("reminders", ticly("justos-reminders")),
    ("connect", ticly("justos-link")),
    ("share", ticly("justos-share")),
    ("just-chords", ticly("just-chords")),
    ("launcher", ticly("justos-launcher")),
    ("magnifier", ticly("justos-magnifier")),
    ("snipping", ticly("justos-snipping")),
    ("paint", ticly("justos-paint")),
    ("recorder", ticly("justos-recorder")),
    ("emoji", ticly("justos-emoji")),
    ("disks", ticly("justos-disks")),
]

STORE_ICONS = [
    ("gioco2048", ticly("justos-game-gioco2048")),
    ("campominato", ticly("justos-game-campominato")),
    ("serpente", ticly("justos-game-serpente")),
    ("disegno", ticly("org.kde.kolourpaint")),
    ("sudoku", ticly("justos-game-sudoku")),
    ("tris", ticly("justos-game-tris")),
]


def sheet(icons, path, cols=COLS):
    rows = (len(icons) + cols - 1) // cols
    bg = Image.new("RGBA", (cols * OUT, rows * OUT), (0x7A, 0x78, 0x80, 255))
    for i, im in enumerate(icons):
        bg.alpha_composite(im, ((i % cols) * OUT, (i // cols) * OUT))
    bg.save(path)


def main():
    if len(sys.argv) > 2 and sys.argv[1] == "--store":
        for name, draw in STORE_ICONS:
            icon = reduce(draw())
            path = os.path.join(sys.argv[2], name, "icon.qoi")
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(qoi.encode(OUT, OUT, icon.tobytes()))
            print(path)
        if os.environ.get("PREVIEW"):
            sheet([reduce(d()) for _, d in STORE_ICONS], os.environ["PREVIEW"])
        return
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "..", "rootfs", "system", "gui")
    os.makedirs(out, exist_ok=True)
    icons = [reduce(draw()) for _, draw in ICONS]
    rows = (len(ICONS) + COLS - 1) // COLS
    atlas = Image.new("RGBA", (COLS * OUT, rows * OUT), (0, 0, 0, 0))
    for i, icon in enumerate(icons):
        atlas.paste(icon, ((i % COLS) * OUT, (i // COLS) * OUT))
    data = qoi.encode(atlas.width, atlas.height, atlas.tobytes())
    with open(os.path.join(out, "icons.qoi"), "wb") as f:
        f.write(data)
    with open(os.path.join(out, "icons.idx"), "w") as f:
        f.write("\n".join(n for n, _ in ICONS) + "\n")
    if os.environ.get("PREVIEW"):
        sheet(icons, os.environ["PREVIEW"])
    print(f"{out}/icons.qoi: {len(ICONS)} icons, {atlas.width}x{atlas.height}, {len(data)} bytes")


if __name__ == "__main__":
    main()
