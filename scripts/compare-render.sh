#!/usr/bin/env bash
# Drawn pages against the app's Qt (examples/render_compare.rs): the oracle draws every page of
# each corpus file as the app's EPUB view does (QTEXT_ORACLE_RENDER), rmclient draws the same
# pages (src/epub/draw.rs), and each page gets the share of pixels that differ and a diff image.
# Glyph placement is checked exactly by qtext/scripts/compare-import.sh with
# QTEXT_ORACLE_GLYPHS=1; this checks the pixels, which only need to be close. The images the
# files name come from scripts/corpus-images.py, served to the oracle as the app's loadResource
# would and to render_compare from the same folder.
#   scripts/compare-render.sh [html ...]   (default: ../scripts/qtext-oracle/corpus/*.html)
# QTEXT_ORACLE_RENDER_SIZE=<w>x<h> draws into that target as the app does for a thumbnail
# (384x512) or a zoomed page; default the page size. QTEXT_ORACLE_RENDER_TILE=<ox>,<oy>,<target
# height> makes that size a view tile at that offset and target (render-ceilings.tsv keys it
# <size>@<tile>). Exits nonzero when a drawn page has more
# of its pixels off than the file's ceiling in scripts/render-ceilings.tsv for that size (1.5
# percent where it has none; QTEXT_RENDER_CEILING overrides both). QTEXT_DIRECTION=rtl lays the
# book out right to left on both sides (ceilings keyed <size>/rtl). Modes: QTEXT_MODES="B" by default. Keeps every image under a mktemp dir it prints, for a
# second look; delete it when done (QTEXT_RENDER_CLEAN=1 deletes it on exit).
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/.." && pwd)
files=("$@")
[[ ${#files[@]} -eq 0 ]] && files=("$root"/scripts/qtext-oracle/corpus/*.html)
read -r -a modes <<<"${QTEXT_MODES:-B}"
dir=${QTEXT_DIRECTION:-ltr}
key=${QTEXT_ORACLE_RENDER_SIZE:-page}${QTEXT_ORACLE_RENDER_TILE:+@$QTEXT_ORACLE_RENDER_TILE}
[[ $dir == rtl ]] && key=$key/rtl
failed=()
work=$(mktemp -d)
echo "work dir $work"
[[ ${QTEXT_RENDER_CLEAN:-0} == 1 ]] && trap 'rm -r -- "${work:?}"' EXIT
(cd "$here" && cargo build -q --release --example render_compare)
# The images the files name, served to both sides (corpus-images.py).
"$here/scripts/corpus-images.py" "$work/images" "${files[@]}"
for f in "${files[@]}"; do
    for m in "${modes[@]}"; do
        name=$(basename "$f" .html)-$m
        QTEXT_ORACLE_RESOURCES=$work/images QTEXT_ORACLE_RENDER=$work/$name "$here/scripts/qtext-oracle.sh" layout "$(realpath "$f")" "$m" "$dir" \
            >"$work/$name.json" 2>"$work/$name.err" || true
        echo "== $name"
        ceiling=$(awk -F'\t' -v s="$key" -v f="$(basename "$f" .html)" \
            '$1 == s && $2 == f { print $3 }' "$here/scripts/render-ceilings.tsv")
        QTEXT_RENDER_IMAGES=$work/images QTEXT_RENDER_CEILING=${QTEXT_RENDER_CEILING:-${ceiling:-1.5}} \
            "$here/target/release/examples/render_compare" "$f" "$work/$name" "$m" "$dir" || failed+=("$name")
    done
done
if [[ ${#failed[@]} -gt 0 ]]; then
    echo "over the ceiling or failed: ${failed[*]}"
    exit 1
fi
