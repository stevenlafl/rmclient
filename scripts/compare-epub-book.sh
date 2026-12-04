#!/usr/bin/env bash
# Whole books against the app's Qt (examples/epub_compare.rs): each spine item as rmclient's
# rebuild hands it to qtext, laid out by the oracle with the book's stylesheets, images and
# fonts served, and diffed model and layout. The Windows system fonts are the known set
# compare-fallback.sh uses (Wine's Marlett, Symbol, Tahoma, Webdings and Wingdings plus
# ../scripts/windows-fonts.sh's), registered on both sides.
#   scripts/compare-epub-book.sh <book.epub> [A|B ...]   (modes default to B)
# Keeps each chapter's input and Qt's output under a mktemp dir it prints, for a second look;
# delete it when done. Exits nonzero if any chapter differs.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/.." && pwd)
[[ $# -ge 1 && -f $1 ]] || { echo "usage: $0 <book.epub> [A|B ...]" >&2; exit 2; }
book=$(realpath "$1"); shift
modes=("$@"); [[ ${#modes[@]} -eq 0 ]] && modes=(B)
[[ -d $root/windows-fonts ]] || "$root/scripts/windows-fonts.sh" >/dev/null
work=$(mktemp -d)
echo "work dir $work"
mkdir "$work/oracle" "$work/wine"
for f in "$root"/windows-fonts/*.ttf; do
    case $(basename "$f") in tahoma*|webdings.ttf) ;; *) ln -s "$f" "$work/oracle/" ;; esac
done
for f in marlett symbol tahoma tahomabd webdings wingding; do
    ln -s "/usr/share/wine/fonts/$f.ttf" "$work/wine/"
done
(cd "$here" && cargo build -q --release --example epub_compare)
rc=0
for m in "${modes[@]}"; do
    mkdir -p "$work/$m"
    QTEXT_ORACLE_FONTS=$work/oracle QTEXT_SYSTEM_FONTS=$work/wine:$work/oracle \
        "$here/target/release/examples/epub_compare" "$book" "$m" "$work/$m" || rc=1
done
exit $rc
