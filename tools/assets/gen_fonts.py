#!/usr/bin/env python3
"""Renders the GUI fonts into an anti-aliased glyph atlas for the kernel.

The kernel has no font rasterizer: it draws text from alpha masks rendered
here, once, with Pillow. Output: system/kernel/assets/fonts.bin, and with
--sharp the same faces at twice the size for screens with two pixels per
unit (system/kernel/assets/fonts@2x.bin.gz, gzipped).

Format (little-endian):
    "JFNT" u16 version=1, u16 font count
    per font:  u16 size, u16 line height, i16 ascent, u16 glyph count,
               then per glyph: u32 code point, u8 width, u8 height,
               i8 x offset, i8 y offset (top of the mask relative to the
               baseline, negative is up), u8 advance, u8 pad,
               u32 offset of the mask in the data area
    data area: one byte of coverage (0-255) per mask pixel, row by row

Fonts: Allo by Josh Puckett (SIL Open Font License, in tools/assets/fonts,
the typeface of just UI; a variable font, rendered at the weight and
optical size each use asks for), DejaVu Sans Mono (Bitstream Vera licence)
for the terminal, and Noto Sans Arabic (SIL Open Font License) for the
Persian glyphs Allo does not have; see system/kernel/assets/LICENSES.md.

Usage: tools/assets/gen_fonts.py [--sharp] [output]
"""
import struct
import sys

from PIL import Image, ImageDraw, ImageFont

import os

SANS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fonts", "Allo.ttf")
DEJAVU = "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"
# Allo has no Arabic-script glyphs, so the Persian characters the Fa
# keyboard layout types are rendered from Noto Sans Arabic instead.
NOTO_ARABIC = "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf"
NOTO_ARABIC_BOLD = "/usr/share/fonts/truetype/noto/NotoSansArabic-Bold.ttf"

TEXT = [chr(c) for c in range(0x20, 0x7F)] + list("àèéìòùÀÈÉÌÒÙçÇ°·…–—€«»‘’“”×÷±²³•©−★→›£§äöüÄÖÜß„´µ\u2010")
DIGITS = list(" 0123456789:.,-")
# Every character the Persian (ISIRI 9147) layout can type that TEXT does
# not already carry: the letters, Persian digits, punctuation, the vowel
# marks and Arabic variants on Shift/AltGr, and the zero-width joiners.
# They are drawn as isolated forms: joining/shaping and RTL layout are
# not implemented yet, so Persian text reads letter by letter for now.
PERSIAN = (
    [chr(c) for c in range(0x060C, 0x060D)]          # ،
    + [chr(c) for c in range(0x061B, 0x061C)]        # ؛
    + [chr(c) for c in range(0x061F, 0x0620)]        # ؟
    + [chr(c) for c in range(0x0621, 0x0657)]        # letters and vowel marks
    + list("٪٫٬ٰٱپچژکگۀی")                            # ٪ ٫ ٬ ٰ ٱ پ چ ژ ک گ ۀ ی
    + [chr(c) for c in range(0x06F0, 0x06FA)]        # ۰۱۲۳۴۵۶۷۸۹
    + ["\u200c", "\u200d", "﴾", "﴿", "﷼"]          # ZWNJ, ZWJ, ornate parens, rial
)
TEXT = TEXT + [c for c in PERSIAN if c not in TEXT]

# (file, pixel size, characters, weight) — the order is the font id in the
# kernel. The weight applies to the variable Allo only.
FONTS = [
    (SANS, 14, TEXT, 400),                  # 0 body
    (SANS, 14, TEXT, 560),                  # 1 body, strong
    (SANS, 12, TEXT, 400),                  # 2 small
    (SANS, 18, TEXT, 500),                  # 3 heading
    (SANS, 32, TEXT, 500),                  # 4 title
    (SANS, 64, DIGITS, 400),                # 5 big clock
    (DEJAVU, 14, TEXT, None),               # 6 terminal
    (SANS, 22, TEXT, 500),                  # 7 logo / buttons
    (SANS, 11, TEXT, 600),                  # 8 spaced capitals ("OGGI")
    (SANS, 16, TEXT, 400),                  # 9 to 12: large plain text, regular
    (SANS, 20, TEXT, 400),                  #   (the control centre)
    (SANS, 24, TEXT, 400),
    (SANS, 30, TEXT, 400),
    # 13 to 26: the dynamic bar and the windows (docs/design/dynamic-bar).
    (SANS, 13, TEXT, 500),                  # 13 launchpad labels
    (SANS, 15, TEXT, 500),                  # 14 window titles
    (SANS, 15, TEXT, 600),                  # 15 tile names
    (SANS, 16, TEXT, 600),                  # 16 notification title, account
    (SANS, 17, TEXT, 400),                  # 17 the search field
    (SANS, 18, TEXT, 600),                  # 18 subpage headers
    (SANS, 20, TEXT, 600),                  # 19 song title, power question
    (SANS, 22, TEXT, 600),                  # 20 account name, battery
    (SANS, 22, TEXT, 450),                  # 21 the desktop clock
    (SANS, 26, DIGITS + list("⌫"), 400),    # 22 PIN keypad
    (SANS, 120, DIGITS, 300),               # 23 the lock screen's clock
    (SANS, 13, TEXT, 600),                  # 24 slider values
]


def load(path, size, weight, optical=None):
    font = ImageFont.truetype(path, size)
    if weight is not None:
        axes = []
        for a in font.get_variation_axes():
            name = a["name"].decode() if isinstance(a["name"], bytes) else a["name"]
            if "Weight" in name:
                axes.append(weight)
            elif "Optical" in name:
                # The optical size is the size the text is read at: twice the
                # pixels on a sharper screen are the same size to the eye.
                axes.append(max(a["minimum"], min(a["maximum"], optical or size)))
            else:
                axes.append(a["default"])
        font.set_variation_by_axes(axes)
    return font


def render(path, size, chars, weight=None, optical=None):
    font = load(path, size, weight, optical)
    fallback = ImageFont.truetype(NOTO_ARABIC_BOLD if (weight or 400) >= 560 else NOTO_ARABIC, size)
    ascent, descent = font.getmetrics()
    glyphs = []
    for ch in chars:
        if ch in PERSIAN:
            font, main = fallback, font
        else:
            main = None
        left, top, right, bottom = font.getbbox(ch, anchor="ls")
        advance = round(font.getlength(ch))
        if ch == " ":
            # Spaces rounded down to whole pixels run words together at the
            # small sizes.
            advance = max(advance, round(size * 0.28))
        w, h = max(0, right - left), max(0, bottom - top)
        if w == 0 or h == 0:
            glyphs.append((ord(ch), 0, 0, 0, 0, advance, b""))
            continue
        img = Image.new("L", (w, h), 0)
        ImageDraw.Draw(img).text((-left, -top), ch, font=font, fill=255, anchor="ls")
        glyphs.append((ord(ch), w, h, left, top, advance, img.tobytes()))
        if main is not None:
            font = main
    return ascent, ascent + descent, glyphs


def main():
    sharp = len(sys.argv) > 1 and sys.argv[1] == "--sharp"
    args = sys.argv[2:] if sharp else sys.argv[1:]
    out = args[0] if args else ("system/kernel/assets/fonts@2x.bin.gz" if sharp else "system/kernel/assets/fonts.bin")
    if sharp:
        fonts = [(p, s * 2, c, s * 2, wt, s) for p, s, c, wt in FONTS]
    else:
        fonts = [(p, s, c, s, wt, None) for p, s, c, wt in FONTS]
    header = bytearray(b"JFNT" + struct.pack("<HH", 1, len(fonts)))
    data = bytearray()
    tables = bytearray()
    for path, size, chars, tag, weight, optical in fonts:
        ascent, line, glyphs = render(path, size, chars, weight, optical)
        tables += struct.pack("<HHhH", tag, line, ascent, len(glyphs))
        for code, w, h, x, y, adv, mask in glyphs:
            # Glyphs taller than 128 above the baseline keep the rest of
            # their offset in the spare byte.
            up = max(0, -128 - y)
            assert w < 256 and h < 256 and -128 <= x < 128 and -128 <= y + up < 128 and up < 256 and adv < 256, (path, size, chr(code))
            tables += struct.pack("<IBBbbBBI", code, w, h, x, y + up, adv, up, len(data))
            data += mask
    blob = bytes(header + tables + data)
    if sharp:
        import gzip
        blob = gzip.compress(blob, 9, mtime=0)
    with open(out, "wb") as f:
        f.write(blob)
    print(f"{out}: {len(fonts)} fonts, {len(blob)} bytes")


if __name__ == "__main__":
    main()
