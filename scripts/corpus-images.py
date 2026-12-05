#!/usr/bin/env python3
"""Writes the images the corpus HTML names, for compare-render.sh, into <out>, and
<out>/resources.tsv for the oracle (QTEXT_ORACLE_RESOURCES).

Each image is a third of its <img> size (so drawing it scales it), a checkerboard of two shades
of a colour of its own with the top-left quarter black: a pixel sampled from the wrong source
column or row shows up, and so does a flipped image. images/x200.png is left out so that one
image takes Qt's missing-image path (the file icon). An images/alpha/ file is RGBA, its columns
cycling through alpha 0, 60, 128, 200 and 255 (the black quarter opaque); one named same-* is its
<img> size, so it is drawn unscaled, and one.png is a single pixel.
  corpus-images.py <out> <html ...>
"""
import hashlib
import re
import struct
import sys
import zlib
from pathlib import Path

MISSING = {"images/x200.png"}


def png(w, h, rows, rgba=False):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    raw = b"".join(b"\0" + bytes(r) for r in rows)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6 if rgba else 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def image(name, w, h):
    alpha = name.startswith("images/alpha/")
    stem = name.rsplit("/", 1)[-1]
    iw, ih = max(1, round(w / 3)), max(1, round(h / 3))
    if alpha and stem.startswith("same-"):
        iw, ih = round(w), round(h)
    if alpha and stem == "one.png":
        iw = ih = 1
    d = hashlib.sha256(name.encode()).digest()
    c = (64 + d[0] % 160, 64 + d[1] % 160, 64 + d[2] % 160)
    dark = tuple(v // 2 for v in c)
    rows = []
    for j in range(ih):
        row = []
        for i in range(iw):
            black = i < max(1, iw // 4) and j < max(1, ih // 4)
            px = (0, 0, 0) if black else c if (i + j) % 2 else dark
            if alpha:
                px = px + ((255,) if black and iw > 1 else ((0, 60, 128, 200, 255)[i % 5],))
                if iw == 1:
                    px = (200, 40, 40, 128)
            row += px
        rows.append(row)
    return png(iw, ih, rows, alpha)


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    sizes = {}
    for f in sys.argv[2:]:
        for tag in re.findall(r"<img\b[^>]*>", Path(f).read_text(encoding="utf-8")):
            src = re.search(r'src="([^"]*)"', tag)
            w = re.search(r'width="([^"]*)"', tag)
            h = re.search(r'height="([^"]*)"', tag)
            if src and w and h:
                sizes.setdefault(src.group(1), (float(w.group(1)), float(h.group(1))))
    lines = []
    for name, (w, h) in sorted(sizes.items()):
        if name in MISSING:
            continue
        p = out / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(image(name, w, h))
        lines.append(f"image\t{name}\t{name}\n")
    (out / "resources.tsv").write_text("".join(lines), encoding="utf-8")


main()
