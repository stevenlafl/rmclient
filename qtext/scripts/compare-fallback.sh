#!/usr/bin/env bash
# Font fallback against the oracle: Qt's family matching and QFontEngineMulti glyph fallback
# over a known set of Windows system fonts. The oracle runs in a prefix whose system fonts are
# Wine's own plus scripts/windows-fonts.sh's (QTEXT_ORACLE_FONTS); qtext registers the same
# files (QTEXT_SYSTEM_FONTS). Wine's Tahoma and Webdings stand in for the downloaded ones, which
# would otherwise be two fonts of one family. Wine's bitmap faces (Courier, Fixedsys, MS Sans
# Serif, Small Fonts, System) are left out of qtext's set: Qt lists them, but cannot create an
# engine for most of them (Box engines, which glyph fallback skips) and reads no OS/2 writing
# systems from Courier's; none of them is on Windows' DirectWrite list.
# QTEXT_ORACLE_FAMILIES=1 is set, so compare_import also checks every family the port registers
# against Qt's family list and writing systems.
#   scripts/compare-fallback.sh [html ...]   (default: scripts/qtext-oracle/fonts/*.html)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
[[ -d $root/windows-fonts ]] || "$root/scripts/windows-fonts.sh" >/dev/null
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
mkdir "$work/oracle" "$work/wine"
for f in "$root"/windows-fonts/*.ttf; do
    case $(basename "$f") in tahoma*|webdings.ttf) ;; *) ln -s "$f" "$work/oracle/" ;; esac
done
for f in marlett symbol tahoma tahomabd webdings wingding; do
    ln -s "/usr/share/wine/fonts/$f.ttf" "$work/wine/"
done
files=("$@")
[[ ${#files[@]} -eq 0 ]] && files=("$root"/scripts/qtext-oracle/fonts/*.html)
QTEXT_ORACLE_FAMILIES=1 QTEXT_ORACLE_FONTS=$work/oracle QTEXT_SYSTEM_FONTS=$work/wine:$work/oracle "$here/scripts/compare-import.sh" "${files[@]}"
