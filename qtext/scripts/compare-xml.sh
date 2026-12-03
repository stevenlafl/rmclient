#!/usr/bin/env bash
# Compare qtext::xml with the app's own Qt (the Wine oracle, ../scripts/qtext-oracle.sh xml) on
# the app's token copy loop: hand-written documents (compare_xml.py) plus seeded random byte
# mutations of them. Each document must give identical tokens, attributes, error, errorString,
# line, character offset, atEnd and writer bytes. Documents whose declared encoding this port
# returns as Unsupported (a name Qt hands to ICU, which Wine lacks, src/xml/codec.rs) are
# counted apart and not sent to the oracle, which would abort on them. The oracle's output is
# cached by input hash in the gitignored target/compare-xml. Exits nonzero if any document
# differs or the oracle stops early. Needs wine and xvfb-run (see the oracle script).
#   scripts/compare-xml.sh [mutations, default 3000]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
n=${1:-3000}
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
python3 -I "$here/scripts/compare_xml.py" cases "$work/cases.hex" "$n"
(cd "$here" && cargo build -q --release --example xml_copy)
"$here/target/release/examples/xml_copy" <"$work/cases.hex" >"$work/ours.jsonl"
cache=$here/target/compare-xml
mkdir -p "$cache"
python3 -I "$here/scripts/compare_xml.py" supported "$work/cases.hex" "$work/ours.jsonl" "$work/qt.hex"
key=$(sha256sum "$work/qt.hex" | cut -c1-16)
if [[ ! -s $cache/$key.jsonl ]]; then
    "$here/../scripts/qtext-oracle.sh" xml "$work/qt.hex" >"$work/qt.jsonl"
    # cache only a complete run
    if [[ $(wc -l <"$work/qt.jsonl") -eq $(wc -l <"$work/qt.hex") ]]; then
        cp -- "$work/qt.jsonl" "$cache/$key.jsonl"
    fi
else
    cp -- "$cache/$key.jsonl" "$work/qt.jsonl"
fi
python3 -I "$here/scripts/compare_xml.py" diff "$work/qt.jsonl" "$work/ours.jsonl" "$work/cases.hex"
