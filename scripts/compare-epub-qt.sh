#!/usr/bin/env bash
# Compare rmclient's epub::imagesize (QImageReader(QBuffer).size()) and epub::url
# (QUrl::resolved, path(FullyDecoded)) with the app's own Qt: the Wine oracle's image and url
# modes (scripts/qtext-oracle.sh). The corpus comes from compare_epub_qt.py: Pillow encoder
# output, hand-built headers and every prefix of a few small files, then seeded random byte
# mutations (half of the PNG mutants get their chunk CRCs recomputed); for url, every pair of
# a list of bases and references. Our side runs through examples/epub_probe.rs. Qt's output is
# cached in the gitignored target/compare-epub-qt, keyed by the hash of the input and the
# oracle's source. Exits nonzero if any case differs or the oracle stops early. Needs wine,
# xvfb-run (see the oracle script) and Pillow.
#   scripts/compare-epub-qt.sh [image|url|all, default all] [mutations, default 4000]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
what=${1:-all}
n=${2:-4000}
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
cache=$here/target/compare-epub-qt
mkdir -p "$cache"
(cd "$here" && cargo build -q --release --example epub_probe)
probe=$here/target/release/examples/epub_probe

oracle() { # mode, input, output: the oracle's lines, from the cache when the input is unchanged
    local key
    key=$1-$(cat -- "$2" "$here"/../scripts/qtext-oracle/{qtext-oracle.cpp,qt_min.h} | sha256sum | cut -c1-16)
    if [[ ! -s $cache/$key.jsonl ]]; then
        "$here/scripts/qtext-oracle.sh" "$1" "$2" >"$3"
        # cache only a complete run
        if [[ $(wc -l <"$3") -eq $(wc -l <"$2") ]]; then cp -- "$3" "$cache/$key.jsonl"; fi
    else
        cp -- "$cache/$key.jsonl" "$3"
    fi
}

rc=0
if [[ $what == image || $what == all ]]; then
    python3 -I "$here/scripts/compare_epub_qt.py" image-cases "$work/image.hex" "$n"
    "$probe" image <"$work/image.hex" >"$work/image-ours.jsonl"
    oracle image "$work/image.hex" "$work/image-qt.jsonl"
    python3 -I "$here/scripts/compare_epub_qt.py" image-diff "$work/image-qt.jsonl" "$work/image-ours.jsonl" "$work/image.hex" || rc=1
fi
if [[ $what == url || $what == all ]]; then
    python3 -I "$here/scripts/compare_epub_qt.py" url-cases "$work/url.hex"
    "$probe" url <"$work/url.hex" >"$work/url-ours.jsonl"
    oracle url "$work/url.hex" "$work/url-qt.jsonl"
    python3 -I "$here/scripts/compare_epub_qt.py" url-diff "$work/url-qt.jsonl" "$work/url-ours.jsonl" "$work/url.hex" || rc=1
fi
exit $rc
