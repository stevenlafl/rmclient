#!/usr/bin/env bash
# The whole pipeline: build each corpus file's document with qtext (HTML parser, CSS, importer,
# the app's setup and block pass) and diff it against the document the app's own Qt built under
# Wine (root frame, block text, formats, ranges), then lay out qtext's document and diff every
# line and the page count against Qt's layout.
#   scripts/compare-import.sh [html ...]   (default: scripts/qtext-oracle/corpus/*.html)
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
(cd "$here" && cargo build -q --release --example compare_import)
rc=0
for f in "${files[@]}"; do
    for m in "${modes[@]}"; do
        "$root/client/scripts/qtext-oracle.sh" layout "$(realpath "$f")" "$m" "$dir" >"$work/qt.json" 2>"$work/qt.err" || true
        printf '%s %s %s: ' "$(basename "$f")" "$m" "$dir"
        "$here/target/release/examples/compare_import" "$f" "$work/qt.json" "$qrc" "$m" "$dir" || rc=1
    done
done
exit $rc
