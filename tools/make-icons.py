#!/usr/bin/env python3
"""Draws the taskbar symbols: icons/resguard-icons.ttf and icons/<name>.alpha (48x48, one byte per pixel).

Only needed after changing a symbol. Needs the Python packages fonttools and pillow.
"""
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parent.parent / "icons"
FIRST = 0x10F5A0  # private use area; the order must match `Glyph` in src/icons.rs


def box(x1, y1, x2, y2):
    return [(x1, y1), (x2, y1), (x2, y2), (x1, y2)]


# On a 24x24 grid, y points down. (fill, shape): later shapes are drawn over earlier ones.
SYMBOLS = {
    "cpu": [(1, box(4, 4, 20, 20)), (0, box(6, 6, 18, 18)), (1, box(9, 9, 15, 15))]
    + [(1, box(*b)) for p in (7, 11, 15) for b in ((p, 1, p + 2, 4), (p, 20, p + 2, 23), (1, p, 4, p + 2), (20, p, 23, p + 2))],
    "memory": [(1, box(1, 5, 23, 17)), (0, box(3, 7, 21, 15))]
    + [(1, box(x, 8.5, x + 3, 13.5)) for x in (5, 10.5, 16)]
    + [(1, box(x, 17, x + 2, 20)) for x in (4, 8, 14, 18)],
    "disk": [(1, box(3, 2, 21, 22)), (0, box(5, 4, 19, 13)), (0, box(5, 15, 19, 20)), (1, box(15, 16.5, 17, 18.5))],
    "swap": [(1, box(6, 3, 8, 15)), (1, [(2.5, 14), (11.5, 14), (7, 21)]), (1, box(16, 9, 18, 21)), (1, [(12.5, 10), (21.5, 10), (17, 3)])],
    "wait": [(1, box(4, 2, 20, 4)), (1, box(4, 20, 20, 22)), (1, [(6, 4), (18, 4), (12, 13)]), (1, [(6, 20), (18, 20), (12, 11)])],
}

UNIT = 46  # font units per grid step: a symbol is a little taller than a digit
BASE = -205  # lower edge, centres the symbol on the digits


def glyph(shapes):
    pen = TTGlyphPen(None)
    for fill, points in shapes:
        points = [(round(x * UNIT), round((24 - y) * UNIT + BASE)) for x, y in points]
        area = sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(points, points[1:] + points[:1]))
        if (area < 0) != bool(fill):  # outside clockwise, holes the other way round
            points.reverse()
        pen.moveTo(points[0])
        for p in points[1:]:
            pen.lineTo(p)
        pen.closePath()
    return pen.glyph()


def picture(shapes, size=48, sharp=8):
    scale = size * sharp / 24
    image = Image.new("L", (size * sharp,) * 2, 0)
    draw = ImageDraw.Draw(image)
    for fill, points in shapes:
        draw.polygon([(x * scale, y * scale) for x, y in points], fill=255 * fill)
    return image.resize((size, size), Image.BOX)


names = list(SYMBOLS)
font = FontBuilder(1000, isTTF=True)
font.setupGlyphOrder([".notdef", *names])
font.setupCharacterMap({FIRST + i: n for i, n in enumerate(names)})
font.setupGlyf({".notdef": TTGlyphPen(None).glyph(), **{n: glyph(s) for n, s in SYMBOLS.items()}})
font.setupHorizontalMetrics({n: (24 * UNIT, 0) for n in [".notdef", *names]})
font.setupHorizontalHeader(ascent=900, descent=-205)
font.setupOS2(sTypoAscender=900, sTypoDescender=-205, usWinAscent=900, usWinDescent=205)
font.setupNameTable({"familyName": "Resguard Icons", "styleName": "Regular"})
font.setupPost()
OUT.mkdir(exist_ok=True)
font.save(OUT / "resguard-icons.ttf")
for name, shapes in SYMBOLS.items():
    (OUT / f"{name}.alpha").write_bytes(picture(shapes).tobytes())
print("written to", OUT)
