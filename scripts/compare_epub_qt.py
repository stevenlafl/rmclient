"""Helper for compare-epub-qt.sh, which checks rmclient's epub::imagesize and epub::url against
the app's own Qt (the Wine oracle's image and url modes).

  image-cases <out.hex> [mutations]   one file per line in hex: encoder output from Pillow,
                                      hand-built headers, every prefix of the small ones, then
                                      seeded random byte mutations
  url-cases <out.hex>                 one "hex base<TAB>hex relative" pair per line (UTF-8)
  image-diff <qt.jsonl> <ours.jsonl> <cases.hex>
  url-diff <qt.jsonl> <ours.jsonl> <cases.hex>
                                      compare, print the differences, exit 1 on any

Pillow is only used to write real encoder output; it must be importable by python3 -I."""
import io, json, os, random, struct, sys, zlib

SEED = 20261203


# ---------------------------------------------------------------------------------------------
# images


def chunk(kind, data, crc=None):
    c = zlib.crc32(kind + data) if crc is None else crc
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", c & 0xFFFFFFFF)


PNG_SIG = b"\x89PNG\r\n\x1a\n"


def ihdr(w, h, depth=8, color=6, comp=0, filt=0, inter=0):
    return chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, color, comp, filt, inter))


def png(w=3, h=2, depth=8, color=6, before=(), idat=True, inter=0, comp=0, filt=0, head=None):
    out = PNG_SIG + (head if head is not None else ihdr(w, h, depth, color, comp, filt, inter))
    for c in before:
        out += c
    if idat:
        out += chunk(b"IDAT", zlib.compress(b"\0" * 16)) + chunk(b"IEND", b"")
    return out


def png_cases():
    out = []
    # IHDR values
    for color, depths in ((0, (1, 2, 4, 8, 16, 3, 32)), (2, (8, 16, 4)), (3, (1, 2, 4, 8, 16)), (4, (8, 16, 2)),
                          (6, (8, 16, 1)), (1, (8,)), (5, (8,)), (7, (8,)), (255, (8,))):
        for d in depths:
            plte = (chunk(b"PLTE", b"\0\0\0" * 4),) if color == 3 else ()
            out.append(png(5, 4, d, color, plte))
    for w, h in ((0, 5), (5, 0), (1, 1), (1000000, 1), (1000001, 1), (1, 1000000), (1, 1000001), (0x7FFFFFFF, 1),
                 (0x80000000, 1), (0xFFFFFFFF, 0xFFFFFFFF), (65535, 65535), (20000, 20000), (46341, 46341),
                 (100000, 100000), (999999, 999999)):
        out.append(png(w, h))
    for w, h, color, d in ((20000, 20000, 6, 16), (1000000, 1000000, 0, 1), (1000000, 1000000, 6, 16),
                           (0x7FFFFFF, 1, 6, 16), (0x1FFFFFFF, 1, 6, 8), (500000, 1, 6, 16)):
        out.append(png(w, h, d, color))
    out.append(png(inter=1))
    out.append(png(inter=2))
    out.append(png(comp=1))
    out.append(png(filt=1))
    out.append(png(filt=64))
    # IHDR form
    out.append(PNG_SIG + chunk(b"IHDR", struct.pack(">IIBBBBB", 3, 2, 8, 6, 0, 0, 0) + b"\0") + chunk(b"IDAT", b"x"))
    out.append(PNG_SIG + chunk(b"IHDR", struct.pack(">IIBBBB", 3, 2, 8, 6, 0, 0)) + chunk(b"IDAT", b"x"))
    out.append(PNG_SIG + chunk(b"IHDR", struct.pack(">IIBBBBB", 3, 2, 8, 6, 0, 0, 0), crc=0) + chunk(b"IDAT", b"x"))
    out.append(PNG_SIG + chunk(b"tEXt", b"a\0b") + ihdr(3, 2) + chunk(b"IDAT", b"x"))
    out.append(PNG_SIG + chunk(b"IDAT", b"x"))
    out.append(PNG_SIG + chunk(b"IEND", b""))
    out.append(PNG_SIG + chunk(b"ihdr", struct.pack(">IIBBBBB", 3, 2, 8, 6, 0, 0, 0)) + chunk(b"IDAT", b"x"))
    out.append(PNG_SIG)
    out.append(PNG_SIG[:7])
    out.append(PNG_SIG + ihdr(3, 2))
    out.append(PNG_SIG + ihdr(3, 2) + b"\0\0\0\0IDA")
    out.append(PNG_SIG + ihdr(3, 2) + b"\0\0\0\0IDAT")
    out.append(PNG_SIG + ihdr(3, 2) + b"\x80\0\0\0IDAT")
    out.append(PNG_SIG + ihdr(3, 2) + b"\x7f\xff\xff\xffIDAT")
    # chunks before IDAT
    pal = chunk(b"PLTE", b"\x10\x20\x30" * 4)
    for color in (0, 2, 3, 4, 6):
        for extra in ((), (pal,), (pal, pal), (chunk(b"PLTE", b""),), (chunk(b"PLTE", b"\0" * 4),),
                      (chunk(b"PLTE", b"\0" * 768),), (chunk(b"PLTE", b"\0" * 771),), (chunk(b"PLTE", b"\0" * 3, crc=1),),
                      (chunk(b"tRNS", b"\0"), pal), (pal, chunk(b"tRNS", b"\0" * 5)), (pal, chunk(b"tRNS", b"\0" * 300)),
                      (chunk(b"bKGD", b"\0"), pal), (pal, chunk(b"hIST", b"\0" * 8)), (chunk(b"hIST", b"\0" * 8), pal)):
            d = 8
            out.append(png(4, 4, d, color, extra))
    named = [
        (b"ABCD", b"crit"), (b"aBCD", b"anc"), (b"abcd", b"lower"), (b"abCd", b"reserved bit"), (b"ab1d", b"digit"),
        (b"a\0cd", b"nul"), (b"IDAt", b"x"), (b"IEND", b""), (b"IHDR", struct.pack(">IIBBBBB", 3, 2, 8, 6, 0, 0, 0)),
        (b"tEXt", b"key\0value"), (b"tEXt", b"\0value"), (b"tEXt", b"nonul"), (b"tEXt", b"k" * 80 + b"\0v"),
        (b"zTXt", b"key\0\0" + zlib.compress(b"hello")), (b"zTXt", b"key\0\0garbage"), (b"zTXt", b"key\0\1" + zlib.compress(b"x")),
        (b"iTXt", b"key\0\0\0en\0Key\0text"), (b"iTXt", b"key\0\1\0\0\0" + zlib.compress(b"t")), (b"iTXt", b"key\0\1\0\0\0bad"),
        (b"iTXt", b"key"), (b"iCCP", b"prof\0\0" + zlib.compress(b"\0" * 200)), (b"iCCP", b"prof\0\0garbage"),
        (b"iCCP", b"prof\0\1" + zlib.compress(b"x")), (b"iCCP", b"\0\0" + zlib.compress(b"x")),
        (b"sRGB", b"\0"), (b"sRGB", b"\4"), (b"sRGB", b""), (b"sRGB", b"\0\0"), (b"gAMA", struct.pack(">I", 45455)),
        (b"gAMA", b"\0\0\0\0"), (b"gAMA", b"\0\0"), (b"cHRM", struct.pack(">8I", 31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000)),
        (b"cHRM", b"\0" * 32), (b"cHRM", b"\0" * 31), (b"pHYs", b"\0" * 9), (b"pHYs", b"\0" * 8), (b"sBIT", b"\x08" * 4),
        (b"sBIT", b"\0\0\0\0"), (b"sBIT", b"\x09" * 4), (b"tIME", b"\x07\xe9\1\1\0\0\0"), (b"tIME", b"\x07\xe9\x0d\1\0\0\0"),
        (b"oFFs", b"\0" * 9), (b"sCAL", b"\1" + b"1\0" + b"1"), (b"sCAL", b"\1"), (b"pCAL", b"x\0" + b"\0" * 10),
        (b"sPLT", b"p\0\x08" + b"\0" * 6), (b"eXIf", b"MM\0*\0\0\0\x08\0\0"), (b"eXIf", b"XX"), (b"eXIf", b""),
        (b"acTL", b"\0\0\0\1\0\0\0\0"), (b"fcTL", b"\0" * 26), (b"cICP", b"\1\x0d\0\1"), (b"cICP", b"\1\x0d\1\1"),
        (b"mDCV", b"\0" * 24), (b"cLLI", b"\0" * 8), (b"vpAg", b"\0" * 9), (b"bKGD", b"\0\0"), (b"tRNS", b"\0\0"),
        (b"tRNS", b"\0" * 6), (b"hIST", b"\0\0"),
    ]
    for kind, data in named:
        out.append(png(4, 4, 8, 6, (chunk(kind, data),)))
        out.append(png(4, 4, 8, 2, (chunk(kind, data),)))
        out.append(png(4, 4, 8, 6, (chunk(kind, data, crc=0),)))
        out.append(png(4, 4, 8, 6, (chunk(kind, data), chunk(kind, data))))
    # an ancillary chunk past the 8,000,000-byte chunk malloc limit, and just under it
    out.append(png(4, 4, 8, 6, (chunk(b"tEXt", b"k\0" + b"v" * 7999990),)))
    out.append(png(4, 4, 8, 6, (chunk(b"tEXt", b"k\0" + b"v" * 8000000),)))
    out.append(png(4, 4, 8, 6, (chunk(b"zzzz", b"v" * 8000001),)))
    # many chunks (the chunk cache limit is 1000 for unknown ancillary ones)
    out.append(png(4, 4, 8, 6, tuple(chunk(b"tEXt", b"k%d\0v" % i) for i in range(1100))))
    out.append(png(4, 4, 8, 6, tuple(chunk(b"zzZz", b"x") for i in range(1100))))
    out.append(png(4, 4, 8, 6, (chunk(b"IEND", b""),)))
    out.append(png(4, 4, 8, 6, (chunk(b"IDAT", b""),), idat=False))
    return out


def pil(img, fmt, **kw):
    b = io.BytesIO()
    img.save(b, fmt, **kw)
    return b.getvalue()


def encoder_cases():
    from PIL import Image
    out = []
    for size in ((1, 1), (3, 2), (8, 5), (17, 9)):
        rgb = Image.new("RGB", size, (200, 30, 40))
        for mode in ("1", "L", "LA", "P", "RGB", "RGBA", "I;16"):
            try:
                out.append(pil(rgb.convert(mode), "PNG"))
            except Exception:
                pass
        out.append(pil(rgb, "PNG", optimize=True))
        out.append(pil(rgb.convert("P"), "PNG", transparency=0))
        im = rgb.copy()
        from PIL import PngImagePlugin
        info = PngImagePlugin.PngInfo()
        info.add_text("Title", "x")
        info.add_text("Comment", "zipped" * 20, zip=True)
        info.add_itxt("Author", "y", "en", "Author")
        out.append(pil(im, "PNG", pnginfo=info, dpi=(72, 72)))
        out.append(pil(rgb, "PNG", icc_profile=b"\0" * 128))
        for mode in ("L", "RGB", "CMYK"):
            for q in (5, 75, 100):
                out.append(pil(rgb.convert(mode), "JPEG", quality=q))
        out.append(pil(rgb, "JPEG", progressive=True))
        out.append(pil(rgb, "JPEG", subsampling=0))
        out.append(pil(rgb, "JPEG", subsampling=2))
        out.append(pil(rgb, "JPEG", optimize=True))
        out.append(pil(rgb, "JPEG", restart_marker_blocks=1) if False else pil(rgb, "JPEG", dpi=(300, 300)))
        out.append(pil(rgb, "JPEG", exif=b"Exif\0\0MM\0*\0\0\0\x08\0\1\1\x12\0\3\0\0\0\1\0\6\0\0\0\0\0\0"))
        out.append(pil(rgb, "JPEG", icc_profile=b"\0" * 300))
        out.append(pil(rgb, "JPEG", comment=b"hello"))
        for mode in ("1", "L", "P", "RGB"):
            out.append(pil(rgb.convert(mode), "GIF"))
        out.append(pil(rgb, "GIF", interlace=1))
        out.append(pil(rgb.convert("P"), "GIF", transparency=0, comment=b"c"))
        frames = [rgb, Image.new("RGB", size, (0, 0, 255))]
        out.append(pil(frames[0], "GIF", save_all=True, append_images=frames[1:], loop=0, duration=50))
        for mode in ("1", "L", "P", "RGB", "RGBA"):
            out.append(pil(rgb.convert(mode), "BMP"))
        out.append(pil(rgb, "PPM"))
        out.append(pil(rgb.convert("L"), "PPM"))
        out.append(pil(rgb.convert("1"), "PPM"))
        out.append(pil(rgb.convert("1"), "XBM"))
        out.append(pil(rgb, "TIFF"))
        out.append(pil(rgb, "WEBP") if "WEBP" in Image.SAVE else b"RIFF\0\0\0\0WEBPVP8 ")
    big = Image.new("RGB", (64, 48), (1, 2, 3))
    out.append(pil(big, "ICO", sizes=[(16, 16), (32, 32)]))
    out.append(pil(big, "ICO", sizes=[(48, 48)], bitmap_format="bmp"))
    out.append(pil(Image.new("RGB", (300, 300)), "ICO", sizes=[(256, 256)]))
    return out


def jpeg_seg(m, payload):
    return b"\xff" + bytes([m]) + struct.pack(">H", len(payload) + 2) + payload


def sof(m=0xC0, p=8, h=4, w=6, comps=((1, 0x11, 0),), extra=b""):
    body = bytes([p]) + struct.pack(">HH", h, w) + bytes([len(comps)]) + b"".join(bytes(c) for c in comps) + extra
    return jpeg_seg(m, body)


DQT = jpeg_seg(0xDB, b"\0" + bytes(range(1, 65)))
DHT = jpeg_seg(0xC4, b"\0" + bytes([0, 1] + [0] * 14) + b"\0")


def sos(comps=((1, 0),), ss=0, se=63, a=0, extra=b""):
    return jpeg_seg(0xDA, bytes([len(comps)]) + b"".join(bytes(c) for c in comps) + bytes([ss, se, a]) + extra)


def jpeg(*segs, soi=b"\xff\xd8", tail=b"\x00\x00\xff\xd9"):
    return soi + b"".join(segs) + tail


def jpeg_cases():
    out = []
    base = (DQT, sof(), DHT, sos())
    out.append(jpeg(*base))
    out.append(jpeg(sof(), sos()))
    out.append(jpeg(sof()))
    out.append(jpeg(sof(), tail=b""))
    out.append(jpeg(sos()))
    out.append(jpeg(sos(), sof()))
    out.append(jpeg(sof(), sof(), sos()))
    for m in list(range(0xC0, 0xD0)):
        out.append(jpeg(DQT, sof(m=m), DHT, sos()))
        out.append(jpeg(DQT, sof(m=m, p=12), DHT, sos()))
        out.append(jpeg(DQT, sof(m=m, p=16), DHT, sos()))
        out.append(jpeg(DQT, sof(m=m, p=2), DHT, sos()))
    for p in (0, 1, 2, 7, 8, 9, 12, 15, 16, 17, 255):
        out.append(jpeg(DQT, sof(p=p), DHT, sos()))
    for h, w in ((0, 6), (4, 0), (65500, 1), (65501, 1), (1, 65500), (1, 65501), (65535, 65535), (1, 1)):
        out.append(jpeg(DQT, sof(h=h, w=w), DHT, sos()))
    for comps in ((), ((1, 0x11, 0),) * 2, ((1, 0x11, 0), (2, 0x11, 0), (3, 0x11, 0)),
                  tuple((i, 0x11, 0) for i in range(1, 5)), tuple((i, 0x11, 0) for i in range(1, 11)),
                  tuple((i, 0x11, 0) for i in range(1, 12)), ((1, 0x00, 0),), ((1, 0x01, 0),), ((1, 0x10, 0),),
                  ((1, 0x44, 0),), ((1, 0x45, 0),), ((1, 0x54, 0),), ((1, 0x11, 4),), ((1, 0x11, 3),),
                  ((1, 0x22, 0), (2, 0x11, 0), (3, 0x11, 0)), ((1, 0x31, 0), (2, 0x11, 0), (3, 0x11, 0)),
                  ((1, 0x11, 0), (2, 0x22, 0))):
        out.append(jpeg(DQT, sof(comps=comps), DHT, sos(comps=comps[:1] and ((comps[0][0], 0),))))
    out.append(jpeg(DQT, sof(extra=b"\0"), DHT, sos()))
    out.append(jpeg(DQT, jpeg_seg(0xC0, b"\x08\0\4\0\6"), DHT, sos()))
    out.append(jpeg(DQT, jpeg_seg(0xC0, b"\x08\0\4\0\6\1\1\x11"), DHT, sos()))
    out.append(jpeg(DQT, jpeg_seg(0xC0, b""), DHT, sos()))
    out.append(jpeg(DQT, b"\xff\xc0\0\1", DHT, sos()))
    out.append(jpeg(DQT, b"\xff\xc0\0\0", DHT, sos()))
    # SOS forms
    for s in (sos(comps=()), sos(comps=((2, 0),)), sos(comps=((1, 0), (1, 0))), sos(comps=((1, 0x44),)),
              sos(ss=1), sos(se=64), sos(a=0xFF), sos(extra=b"\0"), jpeg_seg(0xDA, b"\1\1"), jpeg_seg(0xDA, b""),
              b"\xff\xda\0\1", b"\xff\xda"):
        out.append(jpeg(DQT, sof(), DHT, s))
    # get_sos looks a component up by its index into the scan slots, so the scan order matters
    three = ((1, 0x11, 0), (2, 0x11, 0), (3, 0x11, 0))
    for order in ((1, 2, 3), (2, 1), (3, 1), (1, 3), (3, 2, 1), (2, 3), (1, 2), (3,)):
        out.append(jpeg(DQT, sof(comps=three), DHT, sos(comps=tuple((c, 0) for c in order))))
    # tables
    for t in (jpeg_seg(0xDB, b""), jpeg_seg(0xDB, b"\0" + b"\1" * 63), jpeg_seg(0xDB, b"\x04" + b"\1" * 64),
              jpeg_seg(0xDB, b"\x10" + b"\0\1" * 64), jpeg_seg(0xDB, b"\0" + b"\0" * 64), jpeg_seg(0xDB, b"\x20" + b"\1" * 64),
              jpeg_seg(0xC4, b""), jpeg_seg(0xC4, b"\0" + bytes([0] * 16)), jpeg_seg(0xC4, b"\0" + bytes([255] * 16)),
              jpeg_seg(0xC4, b"\x04" + bytes([1] + [0] * 15) + b"\0"), jpeg_seg(0xC4, b"\x20" + bytes([1] + [0] * 15) + b"\0"),
              jpeg_seg(0xC4, b"\0" + bytes([0, 1] + [0] * 14)), jpeg_seg(0xDD, b"\0\1"), jpeg_seg(0xDD, b"\0"),
              jpeg_seg(0xDD, b""), jpeg_seg(0xCC, b"\0\x10"), jpeg_seg(0xCC, b""), jpeg_seg(0xDC, b"\0\4"),
              jpeg_seg(0xDE, b""), jpeg_seg(0xDF, b""), jpeg_seg(0xC8, b""), jpeg_seg(0xF0, b"x"), jpeg_seg(0xFD, b"x"),
              jpeg_seg(0xFE, b"comment"), jpeg_seg(0xFE, b""), jpeg_seg(0xE0, b"JFIF\0\1\1\0\0\1\0\1\0\0"),
              jpeg_seg(0xE0, b"JFIF\0\2\1\0\0\1\0\1\0\0"), jpeg_seg(0xE0, b"JFXX\0\x10"), jpeg_seg(0xE0, b"JF"),
              jpeg_seg(0xE1, b"Exif\0\0II*\0"), jpeg_seg(0xEE, b"Adobe\0\x64\0\0\0\0\1"), jpeg_seg(0xEE, b"Adobe\0\x64\0\0\0\0\2"),
              jpeg_seg(0xEE, b"Adobe"), jpeg_seg(0xE2, b"ICC_PROFILE\0\1\1" + b"\0" * 20), jpeg_seg(0xEF, b"")):
        out.append(jpeg(t, DQT, sof(), DHT, sos()))
        out.append(jpeg(DQT, sof(), t, DHT, sos()))
    # markers and fill bytes between segments
    for junk in (b"\xff", b"\xff\xff\xff", b"\0", b"\xff\x00", b"\x12\x34", b"\xff\x01", b"\xff\xd0", b"\xff\xd7",
                 b"\xff\x02\0\2", b"\xff\xbf\0\2", b"\xff\xd8", b"\xff\xd9", b"\xff\x4f\0\2"):
        out.append(jpeg(DQT, junk, sof(), DHT, sos()))
        out.append(jpeg(DQT, sof(), DHT, junk, sos()))
    out.append(b"\xff\xd8")
    out.append(b"\xff\xd8\xff")
    out.append(b"\xff\xd8\xff\xd9")
    out.append(b"\xff\xd8\xff\xd8" + DQT + sof() + DHT + sos())
    out.append(b"\xff\xd9" + DQT + sof() + DHT + sos())
    out.append(b"\xff\xd8\x00" + DQT + sof() + DHT + sos())
    out.append(b"\xff\xd8\xff\xff" + DQT + sof() + DHT + sos())
    out.append(jpeg(DQT, sof(), DHT, sos(), tail=b""))
    out.append(jpeg(DQT, sof(), DHT, sos(), tail=b"\xff"))
    out.append(jpeg(DQT, sof(), DHT, sos(), tail=b"\xff\xd9"))
    # a second frame header after the first, lossless with a DNL, arithmetic
    out.append(jpeg(DQT, sof(), DHT, sos(), tail=b"\0" + sof() + sos() + b"\xff\xd9"))
    out.append(jpeg(DQT, sof(h=0), DHT, sos(), tail=b"\0" + jpeg_seg(0xDC, b"\0\4") + b"\xff\xd9"))
    out.append(jpeg(sof(m=0xC9), jpeg_seg(0xCC, b"\0\x10"), sos()))
    return out


def gif(sig=b"GIF89a", w=4, h=3, flags=0, bg=0, aspect=0, gct=None, blocks=b"", trailer=b";"):
    if gct is None and flags & 0x80:
        gct = b"\0" * (3 * (2 << (flags & 7)))
    return sig + struct.pack("<HHBBB", w, h, flags, bg, aspect) + (gct or b"") + blocks + trailer


def gif_img(left=0, top=0, w=4, h=3, flags=0, lct=None, lzw=b"\2\2\x4c\x01\0"):
    if lct is None and flags & 0x80:
        lct = b"\0" * (3 * (2 << (flags & 7)))
    return b"," + struct.pack("<HHHHB", left, top, w, h, flags) + (lct or b"") + lzw


def gif_cases():
    out = []
    gce = b"!\xf9\4\0\0\0\0\0"
    for sig in (b"GIF89a", b"GIF87a", b"GIF88a", b"GIF8", b"GIF", b"gif89a"):
        out.append(gif(sig, blocks=gif_img()))
    for flags in (0, 0x80, 0x87, 0x81, 0x07, 0x70, 0x08):
        out.append(gif(flags=flags, blocks=gif_img()))
        out.append(gif(blocks=gif_img(flags=flags)))
    out.append(gif(flags=0x87, gct=b"\0" * 10, blocks=b"", trailer=b""))
    for (sw, sh), (l, t, fw, fh) in (((0, 0), (3, 4, 20, 10)), ((4, 3), (0, 0, 4, 3)), ((4000, 3), (0, 0, 300, 3)),
                                       ((2001, 3), (0, 0, 200, 3)), ((2010, 3), (0, 0, 200, 3)), ((2011, 3), (0, 0, 200, 3)),
                                       ((3, 2001), (0, 0, 3, 200)), ((3, 2010), (0, 0, 3, 200)), ((3, 2011), (0, 0, 3, 200)),
                                       ((65535, 65535), (0, 0, 1, 1)), ((65535, 65535), (65535, 65535, 65535, 65535)),
                                       ((0, 5), (0, 0, 4, 3)), ((5, 0), (10, 10, 4, 3)), ((4, 3), (100, 100, 4, 3)),
                                       ((4, 3), (0, 0, 0, 0)), ((0, 0), (0, 0, 0, 0)), ((10, 10), (0, 0, 5000, 5000)),
                                       ((2001, 2001), (0, 0, 0, 0)), ((100, 100), (0, 0, 2, 2)), ((5000, 5000), (0, 0, 499, 499))):
        out.append(gif(w=sw, h=sh, blocks=gif_img(l, t, fw, fh)))
    for ext in (gce, b"!\xfe\5hello\0", b"!\xfe\0", b"!\xff\x0bNETSCAPE2.0\3\1\0\0\0", b"!\x01\x0c" + b"\0" * 12 + b"\0",
                b"!\xf9\4\0\0\0\0", b"!\xf9\5\0\0\0\0\0\0", b"!\xf9\3\0\0\0\0", b"!\x00\0", b"!", b"!\xf9",
                b"!\xfe\3ab", b"!\xff\x0bXMP DataXMP" + b"\1x" * 3 + b"\0", gce * 3, b"!\xf9\4\1\0\0\0\0" + b"!\xfe\1x\0"):
        out.append(gif(blocks=ext + gif_img()))
        out.append(gif(flags=0x80, blocks=ext + gif_img()))
    for junk in (b"\0", b"\0\0", b";", b"x", b"\x2c"):
        out.append(gif(blocks=junk + gif_img()))
    out.append(gif(blocks=b"", trailer=b";"))
    out.append(gif(blocks=b"", trailer=b""))
    out.append(gif(blocks=gif_img()[:5], trailer=b""))
    out.append(gif(blocks=gif_img()[:9], trailer=b""))
    out.append(gif(blocks=gif_img()[:10], trailer=b""))
    out.append(gif(blocks=gif_img(lzw=b""), trailer=b""))
    out.append(gif(blocks=gif_img(lzw=b"\x0c"), trailer=b""))
    out.append(gif(blocks=gif_img(lzw=b"\0\0"), trailer=b""))
    out.append(gif(blocks=gif_img(flags=0x81, lct=b"\0" * 3), trailer=b""))
    out.append(gif(blocks=gif_img() + gif_img(10, 10, 50, 50)))
    out.append(b"GIF89a")
    out.append(b"GIF89a\4\0")
    out.append(b"GIF89a\4\0\3\0")
    out.append(b"GIF89a\4\0\3\0\0")
    out.append(b"GIF89a\4\0\3\0\0\0")
    return out


def bmp(info, bits=24, comp=0, w=4, h=3, planes=1, extra=b"", off=None, total=None, body=b"\0" * 48, ftype=b"BM"):
    if info == 12:
        ih = struct.pack("<IhhHH", 12, w, h, planes, bits)
    else:
        ih = struct.pack("<IiiHHIIiiII", info & 0xFFFFFFFF, w, h, planes, bits, comp & 0xFFFFFFFF, 0, 2835, 2835, 0, 0)
        # the stored size is the header's length, cut or zero-padded to it (at most 200 bytes)
        n = min(info, 200) if info >= 0 else len(ih)
        ih = (ih + b"\0" * max(0, n - len(ih)))[:n]
    ih += extra
    off = 14 + len(ih) if off is None else off
    data = ih + body
    total = 14 + len(data) if total is None else total
    return ftype + struct.pack("<IHHI", total, 0, 0, off) + data


def bmp_cases():
    out = []
    for info in (12, 16, 40, 52, 56, 64, 108, 124, 0, 11, 13, 39, 41, 100, 125, 200, 0x7FFFFFFF, -1):
        out.append(bmp(info))
    for info in (12, 40, 108):
        for bits in (0, 1, 2, 4, 8, 15, 16, 24, 32, 48, 64):
            out.append(bmp(info, bits=bits))
    for comp in range(0, 8):
        for bits in (1, 4, 8, 16, 24, 32):
            out.append(bmp(40, bits=bits, comp=comp))
            out.append(bmp(108, bits=bits, comp=comp))
    for comp in (0x7FFFFFFF, -1 & 0xFFFFFFFF):
        out.append(bmp(40, comp=comp))
    for w, h in ((0, 3), (4, 0), (-4, 3), (4, -3), (-4, -3), (16384, 16384), (16385, 16384), (16384, -16384),
                 (16385, -16384), (1, 268435456), (1, 268435457), (268435456, 1), (2147483647, 1), (1, -2147483648),
                 (-2147483648, 1), (1, 2147483647), (65535, 1), (32767, 32767)):
        out.append(bmp(40, w=w, h=h))
    for w, h in ((0, 3), (4, 0), (-4, 3), (4, -3), (32767, 32767), (-32768, 1), (1, -32768), (16384, 16384), (16385, 16384)):
        out.append(bmp(12, w=w, h=h))
    for planes in (0, 2, 0xFFFF):
        out.append(bmp(40, planes=planes))
        out.append(bmp(12, planes=planes))
    for off in (0, 13, 14, 53, 54, 1000, 0xFFFFFFFF):
        out.append(bmp(40, off=off))
    for total in (0, 1, 0xFFFFFFFF):
        out.append(bmp(40, total=total))
    out.append(bmp(40, body=b""))
    out.append(bmp(40, bits=8, body=b""))
    out.append(bmp(40, bits=8, extra=b"\0" * 1024, body=b"\0" * 12))
    out.append(bmp(40, bits=16, comp=3, extra=struct.pack("<III", 0xF800, 0x7E0, 0x1F), body=b"\0" * 24))
    out.append(bmp(40, bits=32, comp=3, extra=struct.pack("<III", 0xFF0000, 0xFF00, 0xFF), body=b"\0" * 48))
    out.append(bmp(40, bits=32, comp=3, body=b""))
    out.append(bmp(40, bits=32, comp=6, extra=struct.pack("<IIII", 0xFF0000, 0xFF00, 0xFF, 0xFF000000)))
    for ftype in (b"BA", b"CI", b"CP", b"IC", b"PT", b"bm", b"B"):
        out.append(bmp(40, ftype=ftype))
    for n in range(0, 60):
        out.append(bmp(40)[:n])
    for n in range(0, 30):
        out.append(bmp(12)[:n])
    return out


def other_cases():
    """Data for the handlers the port does not size, and data that might reach them."""
    out = []
    for t in b"123456":
        for body in (b"4 3\n255\n", b"4 3 255 ", b"# c\n4 3\n255\n", b"4# c\n3\n255\n", b"4 3\n", b"0 3 255\n",
                     b"32767 32767 65535\n", b"32768 1 255\n", b"4 3 0\n", b"4 3 65536\n", b"99999999999 3 255\n",
                     b"4 3", b"4", b"", b"+4 3 255\n", b"4\t3\r255\n", b"4 3 255", b"\x0b4 3 255\n"):
            out.append(b"P" + bytes([t]) + b"\n" + body + b"\0" * 12)
    for head in (b"P7\n", b"P0\n", b"P1", b"P", b"P1x4 3\n", b"P6 4 3 255\n", b"P6\t4 3 255\n"):
        out.append(head + b"\0" * 12)
    out.append(b"/* XPM */\nstatic char *x[] = {\n\"4 3 2 1\",\n\"a c #000000\",\n\"b c None\",\n\"abab\",\n\"baba\",\n\"abab\"};\n")
    for hdr in (b"4 3 2 1", b"4 3 2", b"0 3 2 1", b"4 3 2 16", b"32767 32767 1 1", b"32768 1 1 1", b"-4 3 2 1",
                b"  4   3 2 1 extra", b"4 3 16777216 1", b"4 3 16777217 1", b"x 3 2 1", b"99999999999 3 1 1", b"4 3 2 1\0 9",
                # sscanf's %d on overflow (the UCRT's, not glibc's)
                b"4294967300 3 1 1", b"-4294967292 3 1 1", b"2147483648 3 1 1", b"18446744073709551620 3 1 1",
                b"+4 3 2 1", b"4\n3\n2\n1", b"\t4 3 2 1", b"4 3 2 1x", b"4,3,2,1"):
        out.append(b"/* XPM */\n\"" + hdr + b"\"\n")
    out.append(b"/* XPM */")
    out.append(b"/* XPM */ no quote")
    out.append(b"/* XPM")
    out.append(b"/* XP")
    xbm = b"#define x_width 4\n#define x_height 3\nstatic char x_bits[] = {\n0x01, 0x02, 0x03 };\n"
    out.append(xbm)
    out.append(b"/* comment */\n" + xbm)
    out.append(b"#define x_width 4\n#define x_height 3\n")
    out.append(b"#define x_width 4\n#define x_height 3\n0x0g\n")
    out.append(b"#define x_width 0\n#define x_height 3\n0x00\n")
    out.append(b"#define  x_width\t40000\n#define x_height 3\n0x00\n")
    out.append(b"#define x_width 4\n")
    out.append(b"#x\n0x00")
    # read_xbm_header's line rules (readLine of at most 299 bytes, 4 KB of header) and
    # QByteArray::toInt on what follows the name
    for w in (b"4 ", b"4x", b"+4", b"-4", b" 4", b"4\0zz", b"4\t", b"0x4", b"2147483648", b"32767"):
        out.append(b"#define x_width " + w + b"\n#define x_height 3\n0x00\n")
    out.append(b"/*" + b"x" * 300 + b"*/\n" + xbm)
    out.append(b"/" * 297 + b"\n" + xbm)
    out.append(b"/" * 298 + b"\n" + xbm)
    out.append(b"//\n" * 1400 + xbm)
    out.append(b"\n" + xbm)
    out.append(b"#define x_width 9\n#define x_height 2\n0x01,0x02,\n0x03,0x04\n")
    out.append(b"#define x_width 9\n#define x_height 2\n0x01,0x02,0x03,0x0\n")
    out.append(b"#define x_width 4\n#define x_height 3\n0x\n0x01\n")
    out.append(b"#define x_width 4\n#define x_height 3\n0x0")
    out.append(b"#define x_width 4\n#define x_height 3\n0x00x1,\n")
    out.append(b"#define x_width 4\n#define x_height 3\nstatic\0 0x01\n0x02\n")
    for body in (b"2147483647 3 255\n", b"2147483648 3 255\n", b"4 3 2147483648\n", b"4#c\n3 255\n", b"4 3 255#\n"):
        out.append(b"P2\n" + body)
    out.append(b"P5 4 3 255\n" + b"\0" * 12)
    # ICO and CUR
    def ico(t=1, n=1, w=16, h=16, planes=1, bits=32, size=40, off=22, res=0, reserved=0, body=b""):
        return struct.pack("<HHH", reserved, t, n) + struct.pack("<BBBBHHII", w, h, 0, res, planes, bits, size, off) + body
    for kw in ({}, {"w": 0, "h": 0}, {"w": 3, "h": 200}, {"t": 2}, {"t": 2, "planes": 5, "bits": 99}, {"t": 3}, {"t": 0},
               {"n": 0}, {"res": 1}, {"size": 39}, {"planes": 2}, {"bits": 33}, {"reserved": 1}):
        out.append(ico(**kw))
    out.append(ico()[:6])
    out.append(ico()[:21])
    # SVG and things that look like it
    for s in (b'<svg xmlns="http://www.w3.org/2000/svg" width="30" height="40"/>',
              b'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 7"/>', b"  <svg/>",
              b'<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" width="5" height="6"/>',
              b"<!-- x --><svg width='3' height='4'/>", b"<!DOCTYPE svg><svg width='3' height='4'/>", b"<svg"):
        out.append(s)
        out.append(__import__("gzip").compress(s))
    out.append(b"\x1f\x8b" + b"\0" * 20)
    # the four formats with text a sniffer might catch
    out.append(png() + b"<svg>")
    out.append(b"BM<svg" + bmp(40)[6:])
    out.append(b"\xff\xd8<svg" + jpeg(DQT, sof(), DHT, sos())[2:])
    out.append(b"GIF89a<svg" + gif(blocks=gif_img())[10:])
    out.append(b"<svg>" + png())
    out.append(b"")
    out.append(b"\0")
    out.append(b"not an image")
    out.append(b"\xef\xbb\xbf<svg width='3' height='4'/>")
    return out


def all_prefixes(data):
    return [data[:n] for n in range(len(data))]


def png_fix_crcs(d):
    """Recompute every chunk CRC after the signature, so a mutant gets past libpng's CRC check."""
    d = bytearray(d)
    i = 8
    while i + 8 <= len(d):
        n = struct.unpack(">I", d[i : i + 4])[0]
        end = i + 8 + n
        if end + 4 > len(d):
            break
        d[end : end + 4] = struct.pack(">I", zlib.crc32(bytes(d[i + 4 : end])) & 0xFFFFFFFF)
        i = end + 4
    return bytes(d)


INTERESTING = [0x00, 0x01, 0x02, 0x03, 0x04, 0x07, 0x08, 0x0F, 0x10, 0x11, 0x20, 0x3B, 0x2C, 0x21, 0x7F, 0x80, 0xC0,
               0xC2, 0xC4, 0xD8, 0xD9, 0xDA, 0xDB, 0xF9, 0xFE, 0xFF]


def mutate(rng, doc):
    d = bytearray(doc)
    for _ in range(rng.randint(1, 3)):
        pos = rng.randint(0, len(d))
        r = rng.random()
        b = rng.choice(INTERESTING) if r < 0.6 else rng.randint(0, 255)
        op = rng.random()
        if op < 0.45 and pos < len(d):
            d[pos] = b
        elif op < 0.6 and pos < len(d):
            d[pos] ^= 1 << rng.randint(0, 7)
        elif op < 0.75:
            d.insert(pos, b)
        elif op < 0.9 and pos < len(d):
            del d[pos : pos + rng.randint(1, 4)]
        else:
            del d[pos:]
    return bytes(d)


def image_cases(out, n):
    enc = encoder_cases()
    hand = png_cases() + jpeg_cases() + gif_cases() + bmp_cases() + other_cases()
    small = [d for d in enc if len(d) <= 400] + [d for d in hand if len(d) <= 400]
    prefixes = []
    for d in [d for d in enc if len(d) <= 400][:40:3] + [png(), jpeg(DQT, sof(), DHT, sos()), gif(blocks=b"!\xfe\1x\0" + gif_img())]:
        prefixes += all_prefixes(d)
    rng = random.Random(SEED)
    muts = []
    for i in range(n):
        m = mutate(rng, rng.choice(small))
        if m.startswith(PNG_SIG) and rng.random() < 0.5:
            m = png_fix_crcs(m)
        muts.append(m)
    docs = enc + hand + prefixes + muts
    with open(out, "w") as f:
        for d in docs:
            f.write(d.hex() + "\n")
    print(f"{len(enc)} encoder files, {len(hand)} hand-built, {len(prefixes)} prefixes, {n} mutations", file=sys.stderr)


PORTED = {"png", "jpeg", "gif", "bmp", "pbm", "pgm", "ppm", "xpm", "xbm", "ico", ""}


def image_diff(qt_path, ours_path, cases_path):
    docs = [bytes.fromhex(l.strip()) for l in open(cases_path)]
    qt = [json.loads(l) for l in open(qt_path) if l.strip()]
    ours = [json.loads(l) for l in open(ours_path) if l.strip()]
    assert len(ours) == len(docs), "the port printed %d lines for %d files" % (len(ours), len(docs))
    if len(qt) != len(docs):
        print(f"the oracle stopped early: {len(qt)} lines for {len(docs)} files")
        return 1
    stats = {}
    differ = shown = 0
    for i, (doc, q, o) in enumerate(zip(docs, qt, ours)):
        fmt = q["format"]
        key = fmt if fmt in PORTED else "not ported: " + fmt
        s = stats.setdefault(key, [0, 0, 0])
        s[0] += 1
        sized = q["width"] != -1 or q["height"] != -1
        s[1] += sized
        if key.startswith("not ported"):
            continue
        if (q["width"], q["height"]) != (o["width"], o["height"]):
            s[2] += 1
            differ += 1
            if shown < int(os.environ.get("SHOW", "12")):
                shown += 1
                print(f"case {i} ({fmt or 'no handler'}): qt {q['width']}x{q['height']} ours {o['width']}x{o['height']}: "
                      f"{doc[:96].hex()}{'...' if len(doc) > 96 else ''} ({len(doc)} bytes)")
    print("```")
    print(f"{'handler (Qt format())':28} {'cases':>6} {'Qt sized':>9} {'differ':>7}")
    for k in sorted(stats):
        c, z, d = stats[k]
        print(f"{k or 'none (QSize(-1, -1))':28} {c:6} {z:9} {d if not k.startswith('not ported') else '-':>7}")
    print(f"{'total':28} {len(docs):6} {sum(v[1] for v in stats.values()):9} {differ:7}")
    print("```")
    return 1 if differ else 0


# ---------------------------------------------------------------------------------------------
# urls

BASES = ["OEBPS/Text/chapter1.xhtml", "chapter.xhtml", "OEBPS/c.xhtml", "a/b/c/d.xhtml", "/OEBPS/c.xhtml", "",
         "OEBPS/Text/", "OEBPS/Text/c%20d.xhtml", "OEBPS/T%2Fx/c.xhtml", "OEBPS/%2E%2E/c.xhtml", "OEBPS/T ext/c.xhtml",
         "OEBPS/Tëxt/c.xhtml", "OEBPS/Text/c.xhtml?q=1#f", "file:///book/OEBPS/c.xhtml", "file:OEBPS/c.xhtml",
         "C:/book/c.xhtml", "OEBPS\\Text\\c.xhtml", "//host/OEBPS/c.xhtml", "data:text/html,x", "OEBPS/a:b/c.xhtml",
         "a:b/c.xhtml", "OEBPS/Text/%zz.xhtml", "OEBPS/Text/%.xhtml", "OEBPS/Text/%FF/c.xhtml", "./OEBPS/c.xhtml",
         "../OEBPS/c.xhtml", "OEBPS//Text/c.xhtml", "OEBPS/./Text/../c.xhtml", "OEBPS/Text/c.xhtml#", "OEBPS/Text/c.xhtml?",
         "OEBPS/[x]/c.xhtml", "OEBPS/a@b/c.xhtml", "http://example.com/a/b.xhtml", "OEBPS/%E2%82%AC/c.xhtml",
         "webdavs://h/OEBPS/c.xhtml", "file:/c:/book/c.xhtml", "file:c:a/c.xhtml", "file:../a//b/c.xhtml",
         "file:////h//a/c.xhtml", "file:"]

RELS = [
    "../Images/a.png", "a.png", "./a.png", "../../a.png", "../../../a.png", "/a.png", "//a.png", "///a.png", "",
    "#frag", "?q", "a.png#x", "a.png?v=1", "a.png?v=1#x", "a.png#x?y", ".", "..", "./", "../", "a/./b/../c.png",
    # percent handling
    "a%2E%2E/b.png", "%2E%2E/b.png", "%2e%2e/b.png", "%2E/b.png", "%2e/b.png", ".%2E/b.png", "%2E./b.png", "a/%2E%2E/b.png",
    "a/%2e%2e%2fb.png", "%2E%2E", "%2e", "a%2Fb.png", "a%2fb.png", "%2F", "%2Fa.png", "..%2Fa.png", "a%20b.png", "a b.png",
    " a.png", "a.png ", "a%20%20b.png", "a+b.png", "a%2Bb.png", "%", "a%.png", "a%2.png", "a%2", "%zz.png", "%zz", "%Z1.png",
    "%1Z.png", "%%41.png", "%41.png", "%61%62c.png", "%7E.png", "~.png", "%5F%2D.png", "%FF.png", "%ff.png", "%C3%A9.png",
    "%C3.png", "%C3%28.png", "%E2%82.png", "%E2%82%AC.png", "%F0%9F%98%80.png", "%F0%9F%98.png", "%ED%A0%80.png",
    "%C0%AF.png", "%EF%BF%BE.png", "%00.png", "a%00b.png", "%0A.png", "%0D%0A.png", "%09.png", "%7F.png", "%80.png",
    "%3F.png", "%23.png", "%3A.png", "a%3Ab.png", "%40.png", "%5B%5D.png", "%25.png", "%2525.png", "%25zz.png",
    "%3C%3E.png", "%22.png", "%5C.png", "%5E%60%7B%7C%7D.png", "%21%24%26%27%28%29%2A%2C%3B%3D.png",
    # raw characters
    "é.png", "€.png", "😀.png", "日本.png", "a\u00a0b.png", "\u200b.png", "<a>.png", "\"q\".png", "a{b}.png", "a|b.png",
    "a^b.png", "a`b.png", "a\\b.png", "..\\a.png", "\\a.png", "a\tb.png", "a\nb.png", "a\rb.png", "\x7f.png",
    "[a].png", "a]b.png", "a@b.png", "a;b.png", "a=b.png", "a!b.png", "a$b.png", "a&b.png", "a'b.png", "a(b).png",
    "a*b.png", "a,b.png", "a'b.png",
    # ? and # inside
    "a?b/../c.png", "a#b/../c.png", "a?b#c?d", "a??b", "a##b", "?", "#", "?#", "#?", "a?%2E%2E", "a#%2E%2E",
    # schemes and authorities
    "data:image/png;base64,AAAA", "data:,x", "data:", "http://example.com/a.png", "https://x/y/../z.png", "file:///a.png",
    "file:a.png", "file:/a.png", "file://host/a.png", "mailto:x@y", "C:/x.png", "C:\\x.png", "c:x.png", "C:", "1a:b.png",
    "a1:b.png", "a+b:c.png", "a-b:c.png", "a.b:c.png", "a_b:c.png", ":a.png", "a:", "urn:isbn:1", "x:/../a.png",
    "//host", "//host/a.png", "//host:80/a.png", "//user@host/a.png", "//user:pw@host/a.png", "//[::1]/a.png",
    "//[bad/a.png", "//ho st/a.png", "//host%20x/a.png", "//HOST/a.png", "//h:x/a.png", "//:80/a.png", "//@/a.png",
    "//h/%2E%2E/a.png", "//h/../a.png", "//h", "//%41/a.png", "//é/a.png",
    # local files (file:, webdavs:): Qt folds slashes and keeps a leading ..
    "a//b/../c.png", "a/b//../../../c.png", ".//a.png", "..//..//a.png", "file:a//b/./../c.png", "file:/c:/x/../../a.png",
    "file:c:/a/..", "file:c:..", "file:/c:", "webdavs://h/a//b/../../../c.png", "file://h//a/../b.png",
]


def url_cases(out):
    pairs = []
    for b in BASES:
        for r in RELS:
            pairs.append((b, r))
    # every rel also as a base with a simple rel
    for r in RELS:
        pairs.append((r, "x.png"))
        pairs.append((r, "../x.png"))
    with open(out, "w") as f:
        for b, r in pairs:
            f.write(b.encode().hex() + "\t" + r.encode().hex() + "\n")
    print(f"{len(BASES)} bases x {len(RELS)} references, plus {2 * len(RELS)} as bases: {len(pairs)} pairs", file=sys.stderr)


def url_diff(qt_path, ours_path, cases_path):
    pairs = [tuple(bytes.fromhex(x).decode() for x in l.rstrip("\n").split("\t")) for l in open(cases_path)]
    qt = [json.loads(l) for l in open(qt_path) if l.strip()]
    ours = [json.loads(l) for l in open(ours_path) if l.strip()]
    assert len(ours) == len(pairs)
    if len(qt) != len(pairs):
        print(f"the oracle stopped early: {len(qt)} lines for {len(pairs)} pairs")
        return 1
    dec = lambda h: bytes.fromhex(h or "").decode("utf-16-be", "surrogatepass") if h else ""
    differ = shown = 0
    for (b, r), q, o in zip(pairs, qt, ours):
        if (q["path"] or "") != (o["path"] or ""):
            differ += 1
            if shown < int(os.environ.get("SHOW", "30")):
                shown += 1
                print(f"{b!r} + {r!r}: qt {dec(q['path'])!r} (resolved {dec(q['string'])!r}, valid {q['valid']}) "
                      f"ours {dec(o['path'])!r}")
    print(f"{len(pairs)} pairs, {differ} differ")
    return 1 if differ else 0


if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "image-cases":
        image_cases(sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 4000)
    elif cmd == "url-cases":
        url_cases(sys.argv[2])
    elif cmd == "image-diff":
        sys.exit(image_diff(*sys.argv[2:5]))
    elif cmd == "url-diff":
        sys.exit(url_diff(*sys.argv[2:5]))
    else:
        sys.exit("unknown command " + cmd)
