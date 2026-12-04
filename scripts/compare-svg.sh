#!/usr/bin/env bash
# Compare svg::render with the app's QSvgRenderer (qtext-oracle.sh svg) for every inline SVG of
# the given books: examples/epub_svgs writes each cut-out SVG and our drawing, the oracle draws
# the same SVG at the same size onto a zero-filled RGB16 image, and each pair's mean and maximum
# channel difference is printed. Work goes in a fresh mktemp directory, printed first.
#   scripts/compare-svg.sh <book.epub>...
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $# -ge 1 ]] || { echo "usage: $0 <book.epub>..." >&2; exit 2; }
work=$(mktemp -d)
echo "work dir $work"
for book in "$@"; do
    name=$(basename "$book" .epub)
    cargo run -q --release --example epub_svgs -- "$book" "$work/$name" | while IFS=$'\t' read -r svg w h result; do
        if [[ $result != ok ]]; then
            echo "$svg: not drawn: $result"
            continue
        fi
        scripts/qtext-oracle.sh svg "$svg" "$w" "$h" "${svg%.svg}.qt.ppm"
        python3 -I - "${svg%.svg}.ppm" "${svg%.svg}.qt.ppm" <<'PY'
import sys
def ppm(p):
    b = open(p, 'rb').read().split(b'\n', 3)
    return tuple(map(int, b[1].split())), b[3]
(s1, a), (s2, b) = ppm(sys.argv[1]), ppm(sys.argv[2])
assert s1 == s2, (s1, s2)
d = [abs(x - y) for x, y in zip(a, b)]
n = len(d) // 3
exact = sum(1 for i in range(n) if not any(d[3 * i:3 * i + 3]))
print(f"{sys.argv[1]}: {s1[0]}x{s1[1]} mean {sum(d) / len(d):.3f} max {max(d)} exact {100 * exact / n:.1f}%")
PY
    done
done
