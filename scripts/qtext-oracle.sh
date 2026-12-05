#!/usr/bin/env bash
# Run the Qt rich text oracle (../scripts/qtext-oracle, docs/epub-port.md section 4.5): the
# desktop app's own Qt 6.10.3 DLLs under Wine, as the reference for the Rust port of Qt's
# EPUB pagination.
#
#   qtext-oracle.sh layout <html file> <A|B> [ltr|rtl]
#                                              JSON: pageCount, blockCount, every line; rtl
#                                              lays the book out right to left
#   qtext-oracle.sh breaks <hex file> [opts]   JSON: QCharAttributes bytes per position; each
#                                              input line is hex UTF-16 code units
#   qtext-oracle.sh xml <hex file>             one JSON line per document (one hex line each):
#                                              the app's token copy loop over QBuffers, with
#                                              Qt's reader tokens, attributes, error, and the
#                                              writer's bytes (qtext-oracle.cpp xmlMode)
#   qtext-oracle.sh bidi <hex file> <ltr|rtl>  JSON: QTextEngine::itemize items (position,
#                                              bidi level, script, flags) and bidiReorder's
#                                              visual order per hex UTF-16 line
#   qtext-oracle.sh image <hex file>           one JSON line per file (one hex line each):
#                                              QImageReader(QBuffer).size() and format(), with
#                                              the app's imageformats plugins
#   qtext-oracle.sh url <pairs file>           one JSON line per "hex base<TAB>hex relative"
#                                              line (UTF-8): QUrl(base).resolved(QUrl(rel))
#                                              .path(FullyDecoded) as hex UTF-16, plus isValid
#                                              and toString of it and of both inputs
#   qtext-oracle.sh svg <svg> <w> <h> <out.ppm>
#                                              QSvgRenderer(bytes).render onto a zero-filled
#                                              RGB16 QImage of w x h, as a PPM
#   qtext-oracle.sh svgs <dir>                 every "name w h m11 m22 dx dy rx ry rw rh" line of
#                                              <dir>/list.tsv: <dir>/name.svg through
#                                              QSvgRenderer onto a transparent ARGB32_PM image,
#                                              painter translate(dx, dy) scale(m11, m22), render
#                                              into (rx, ry, rw, rh) or, for rw <= 0, the device;
#                                              writes <dir>/name.qt.pam and prints one JSON line
#                                              each (isValid, viewBoxF, defaultSize); the app's
#                                              fonts are registered
#   qtext-oracle.sh linebreaktest [N] [opts]   compare the first N (default all) cases of the
#                                              UCD 17.0.0 LineBreakTest.txt with Qt's line breaks
#
# QTEXT_ORACLE_FONTS=<dir>: Windows' system fonts are Wine's own plus the fonts in <dir> only.
# The run uses its own prefix, ../wine-prefix-fonts (created on first use, gitignored), with
# fontconfig pointed at <dir> alone, since Wine registers every font fontconfig finds as a system
# font (the main prefix sees all of the host's). QTEXT_ORACLE_FAMILIES=1 adds Qt's family list,
# with each family's writing systems, to the layout output.
#
# A book chapter in layout mode: QTEXT_ORACLE_RESOURCES=<dir> holds resources.tsv ("kind TAB url
# TAB file" lines: css, image or font, file relative to <dir>), which the oracle adds as the
# app's loadResource and font loading would serve them, and QTEXT_ORACLE_BASE=<href> is the
# fragment document's baseUrl (client/examples/epub_compare.rs writes both).
#
# Mode A: every screen at 100%, devicePixelRatio 1, so DWrite full hinting (whole-pixel advances).
# Mode B: a screen above 100%; QT_SCALE_FACTOR=1.25 gives devicePixelRatio 1.25 with the app's
# PassThrough rounding, so design metrics in 26.6 fixed point. opts is the
# QUnicodeTools::CharAttributeOptions mask, default 0x39 (what text layout passes).
#
# Needs wine, xvfb-run, the prefix ../wine-prefix and ../extracted/<version>/{app,qrc}
# (../scripts/extract.sh); builds the exe with ../scripts/qtext-oracle/build.sh. Everything runs
# under xvfb-run so no window or message box can reach the desktop. Fonts are read from the
# extracted qrc and never copied. Output goes to stdout; scratch files live in a mktemp dir.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/.." && pwd)
app=$(ls -1d "$root"/extracted/*/app 2>/dev/null | sort -V | tail -1)
[[ -n $app ]] || { echo "no extracted app; run ../scripts/extract.sh first" >&2; exit 1; }
qrc=$(dirname "$app")/qrc
exe=$("$root/scripts/qtext-oracle/build.sh")
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
winpath() { local p; p=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); echo "Z:${p//\//\\}"; }

# Wine does not import QT_* variables from the Unix environment, so the oracle takes them as
# QTEXT_ORACLE_* and sets the QT_ names itself. winedbg is disabled so a crash cannot open
# Wine's crash dialog.
prefix=$root/wine-prefix
overrides=winedbg.exe=d
if [[ -n ${QTEXT_ORACLE_FONTS:-} ]]; then
    fonts=$(cd "$QTEXT_ORACLE_FONTS" && pwd)
    prefix=$root/wine-prefix-fonts
    # No Mono or Gecko install prompt when wineboot creates the prefix.
    overrides="$overrides;mscoree=d;mshtml=d"
    mkdir -p "$work/fccache"
    printf '<?xml version="1.0"?>\n<!DOCTYPE fontconfig SYSTEM "fonts.dtd">\n<fontconfig><dir>%s</dir><cachedir>%s</cachedir></fontconfig>\n' \
        "$fonts" "$work/fccache" >"$work/fonts.conf"
    export FONTCONFIG_FILE=$work/fonts.conf
fi
resources=
[[ -n ${QTEXT_ORACLE_RESOURCES:-} ]] && resources=$(winpath "$QTEXT_ORACLE_RESOURCES")
run() {
    (cd "$work" && QTEXT_ORACLE_RESOURCES=$resources WINEPREFIX=$prefix WINEDEBUG=-all WINEDLLOVERRIDES=$overrides \
        WINEPATH="Z:${app//\//\\}" QTEXT_ORACLE_PLATFORMS="Z:${app//\//\\}\\platforms" \
        QTEXT_ORACLE_SCALE_FACTOR=${scale:-} QTEXT_ORACLE_DIRECTION=${direction:-0} \
        QTEXT_ORACLE_PLUGINS=${plugins:-} \
        timeout 300 xvfb-run -a wine "$exe" "$@" 2>&1 | grep -v -e radv -e 'X connection to' -e wineusb -e '^libpng error: ' >&2) || true
}

mode=${1:-}
case $mode in
layout)
    [[ ($# -eq 3 || $# -eq 4) && -f $2 ]] || { echo "usage: $0 layout <html file> <A|B> [ltr|rtl]" >&2; exit 2; }
    case $3 in A) scale= ;; B) scale=1.25 ;; *) echo "mode is A or B" >&2; exit 2 ;; esac
    case ${4:-ltr} in ltr) direction=0 ;; rtl) direction=1 ;; *) echo "direction is ltr or rtl" >&2; exit 2 ;; esac
    cp -- "$2" "$work/in.html"
    run layout "$(winpath "$qrc")" in.html out.json
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cat "$work/out.json"
    ;;
breaks)
    [[ $# -ge 2 && -f $2 ]] || { echo "usage: $0 breaks <hex file> [options]" >&2; exit 2; }
    cp -- "$2" "$work/in.hex"
    run breaks in.hex out.json ${3:-0x39}
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cat "$work/out.json"
    ;;
bidi)
    [[ $# -eq 3 && -f $2 && ($3 == ltr || $3 == rtl) ]] || { echo "usage: $0 bidi <hex file> <ltr|rtl>" >&2; exit 2; }
    cp -- "$2" "$work/in.hex"
    run bidi in.hex out.json "$3"
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cat "$work/out.json"
    ;;
xml)
    [[ $# -eq 2 && -f $2 ]] || { echo "usage: $0 xml <hex document lines>" >&2; exit 2; }
    cp -- "$2" "$work/in.hex"
    run xml in.hex out.json
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cat "$work/out.json"
    ;;
image)
    [[ $# -eq 2 && -f $2 ]] || { echo "usage: $0 image <hex file lines>" >&2; exit 2; }
    cp -- "$2" "$work/in.hex"
    plugins="Z:${app//\//\\}"
    run image in.hex out.json
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cat "$work/out.json"
    ;;
url)
    [[ $# -eq 2 && -f $2 ]] || { echo "usage: $0 url <hex pair lines>" >&2; exit 2; }
    cp -- "$2" "$work/in.hex"
    run url in.hex out.json
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cat "$work/out.json"
    ;;
svg)
    [[ $# -eq 5 && -f $2 ]] || { echo "usage: $0 svg <svg file> <width> <height> <out.ppm>" >&2; exit 2; }
    cp -- "$2" "$work/in.svg"
    plugins="Z:${app//\//\\}"
    run svg in.svg "$3" "$4" out.ppm
    [[ -s $work/out.ppm ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cp -- "$work/out.ppm" "$5"
    ;;
svgs)
    [[ $# -eq 2 && -f $2/list.tsv ]] || { echo "usage: $0 svgs <dir with list.tsv>" >&2; exit 2; }
    mkdir "$work/in"
    cp -- "$2"/list.tsv "$2"/*.svg "$work/in/"
    plugins="Z:${app//\//\\}"
    run svgs in out.json "$(winpath "$qrc")"
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    cp -- "$work"/in/*.qt.pam "$2/" 2>/dev/null || true
    cat "$work/out.json"
    ;;
linebreaktest)
    # Fetched once into the gitignored build dir; Qt 6.10.3's tables are Unicode 17.0
    # (corelib/text/qunicodetables_p.h:31), so the test file is pinned to 17.0.0.
    ucd=$root/scripts/qtext-oracle/build/ucd/LineBreakTest.txt
    if [[ ! -s $ucd ]]; then
        mkdir -p "$(dirname "$ucd")"
        curl -sSfL -o "$ucd" "https://www.unicode.org/Public/17.0.0/ucd/auxiliary/LineBreakTest.txt"
    fi
    python3 -I - "$ucd" "${2:-0}" "$work/in.hex" "$work/cases.json" <<'PY'
import json, sys
src, limit, hexout, casesout = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
cases = []
for n, line in enumerate(open(src, encoding="utf-8"), 1):
    body = line.split("#", 1)[0].split()
    if not body:
        continue
    cps, brk = [], []
    for tok in body:
        if tok in ("×", "÷"):
            brk.append(tok == "÷")
        else:
            cps.append(int(tok, 16))
    units, starts = [], []
    for cp in cps:
        starts.append(len(units))
        if cp > 0xFFFF:
            cp -= 0x10000
            units += [0xD800 + (cp >> 10), 0xDC00 + (cp & 0x3FF)]
        else:
            units.append(cp)
    starts.append(len(units))
    cases.append({"line": n, "cps": cps, "breaks": brk, "starts": starts, "utf16": units})
    if limit and len(cases) >= limit:
        break
with open(hexout, "w") as f:
    for c in cases:
        f.write(" ".join("%04x" % u for u in c["utf16"]) + "\n")
json.dump(cases, open(casesout, "w"))
PY
    run breaks in.hex out.json ${3:-0x39}
    [[ -s $work/out.json ]] || { echo "oracle wrote nothing" >&2; exit 1; }
    python3 -I - "$work/cases.json" "$work/out.json" <<'PY'
import json, sys
cases = json.load(open(sys.argv[1]))
out = json.load(open(sys.argv[2]))["strings"]
assert len(cases) == len(out), (len(cases), len(out))
bad = 0
for c, o in zip(cases, out):
    a = o["attributes"]
    # LineBreakTest marks sot as x and eot as a break; compare boundaries 1..n, where Qt's
    # lineBreak bit (bit 3) on the unit that starts code point k means a break before it.
    got = [bool(a[c["starts"][k]] & 0x08) for k in range(1, len(c["cps"]) + 1)]
    if got != c["breaks"][1:]:
        bad += 1
        if bad <= 20:
            show = lambda br: " ".join(("÷" if b else "×") + " %04X" % cp for b, cp in zip(br, c["cps"][1:] + [0]))[:-5]
            print("line %d: %s" % (c["line"], " ".join("%04X" % cp for cp in c["cps"])))
            print("  UCD %s" % show(c["breaks"][1:]))
            print("  Qt  %s" % show(got))
print("%d cases, %d match, %d differ" % (len(cases), len(cases) - bad, bad))
PY
    ;;
*)
    sed -n '2,31p' "$0" >&2
    exit 2
    ;;
esac
