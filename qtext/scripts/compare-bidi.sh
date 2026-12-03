#!/usr/bin/env bash
# Compare qtext's itemize (bidi levels, items, visual order) with the app's own Qt (the Wine
# oracle, ../scripts/qtext-oracle.sh bidi) on every string of Unicode 17.0.0 BidiCharacterTest.txt
# and BidiTest.txt, prose and seeded random strings, in both directions (scripts/compare_bidi.py).
# The two UCD files are fetched once into the gitignored ../../scripts/qtext-oracle/build/ucd/.
# Exits nonzero if any string differs. Needs wine and xvfb-run (see the oracle script).
#   scripts/compare-bidi.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
ucd=$root/scripts/qtext-oracle/build/ucd
mkdir -p "$ucd"
for f in BidiCharacterTest.txt BidiTest.txt; do
    [[ -s $ucd/$f ]] || curl -sSfL -o "$ucd/$f" "https://www.unicode.org/Public/17.0.0/ucd/$f"
done
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
python3 -I "$here/scripts/compare_bidi.py" cases "$ucd" "$work/cases.hex" "$work/expect.json"
(cd "$here" && cargo build -q --release --example bidi_items)
# The oracle runs under a 300 s timeout, so it gets the strings in chunks.
split -l 100000 -d -a 3 "$work/cases.hex" "$work/chunk-"
for d in ltr rtl; do
    "$here/target/release/examples/bidi_items" "$d" <"$work/cases.hex" >"$work/ours-$d.jsonl"
    for c in "$work"/chunk-*; do
        "$root/client/scripts/qtext-oracle.sh" bidi "$c" "$d" >"$work/qt-$d-$(basename "$c").json" 2>"$work/qt.err" ||
            { cat "$work/qt.err" >&2; exit 1; }
    done
done
python3 -I "$here/scripts/compare_bidi.py" diff "$work"
