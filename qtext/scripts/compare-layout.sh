#!/usr/bin/env bash
# Lay out each corpus file with the app's own Qt (the Wine oracle), then lay out the document Qt
# built (the oracle's dump of blocks, formats and text) with qtext, and diff every block position
# and line (start, length, y, height, natural width, ascent, descent, leading) and the page count.
# This checks frame/flow/block layout, pagination, fonts and shaping apart from the HTML importer.
#   scripts/compare-layout.sh [html ...]   (default: scripts/qtext-oracle/corpus/*.html)
# Modes: QTEXT_MODES="A B" by default. QTEXT_DIRECTION=rtl lays the book out right to left
# (the app sets it from the book's language). Exits nonzero if any file differs.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
qrc=$(ls -1d "$root"/extracted/*/qrc | sort -V | tail -1)
files=("$@")
[[ ${#files[@]} -eq 0 ]] && files=("$root"/scripts/qtext-oracle/corpus/*.html)
read -r -a modes <<<"${QTEXT_MODES:-A B}"
dir=${QTEXT_DIRECTION:-ltr}
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
(cd "$here" && cargo build -q --release --example compare_doc)
rc=0
for f in "${files[@]}"; do
    for m in "${modes[@]}"; do
        "$root/client/scripts/qtext-oracle.sh" layout "$(realpath "$f")" "$m" "$dir" >"$work/qt.json" 2>"$work/qt.err" || true
        printf '%s %s %s: ' "$(basename "$f")" "$m" "$dir"
        "$here/target/release/examples/compare_doc" "$work/qt.json" "$qrc" "$m" || rc=1
    done
done
exit $rc
