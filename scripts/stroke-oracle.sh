#!/usr/bin/env bash
# Regenerate tests/data/stroke-oracle/: pen samples, and the points the desktop app's own stroke
# builder makes of them, run under Wine by ../scripts/stroke-oracle.c. tests/stroke_oracle.rs
# checks lines_legacy::Pen against it byte for byte.
#
# Needs x86_64-w64-mingw32-gcc, wine with the prefix ../wine-prefix, and
# ../extracted/<version>/app/reMarkable.exe (../scripts/extract.sh). Only the builder runs: the
# exe is loaded as a library, its entry point never runs, and nothing touches USB or the network.
# The cases are generated from a fixed seed, so a rerun gives the same files. Undo: git checkout.
#
# The math functions come from Wine's ucrtbase, not Microsoft's, so an ulp-level difference
# in powf or atan2f between the two would not show here.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/.." && pwd)
exe=$(ls -1 "$root"/extracted/*/app/reMarkable.exe 2>/dev/null | sort -V | tail -1)
[[ -n $exe ]] || { echo "no reMarkable.exe; run ../scripts/extract.sh first" >&2; exit 1; }
out=$here/tests/data/stroke-oracle
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT

x86_64-w64-mingw32-gcc -O2 -o "$work/stroke-oracle.exe" "$root/scripts/stroke-oracle.c"

python3 -I - "$out/cases.bin" <<'PY'
import math, random, struct, sys
rng = random.Random(20261203)
cases = []
def walk(n, step, p, tilt):
    x, y = rng.uniform(0, 1400), rng.uniform(0, 1800)
    pts = []
    for _ in range(n):
        x += rng.uniform(-step, step); y += rng.uniform(-step, step)
        pts.append((x, y, rng.uniform(*p), rng.uniform(-tilt, tilt), rng.uniform(-tilt, tilt)))
    return pts
for tool in range(26):
    for thickness in (0.5, 1.0, 1.875, 2.0, 3.0, 10.0):
        cases.append((tool, thickness, walk(12, 15, (0.0, 1.0), 1.0)))
        cases.append((tool, thickness, walk(8, 2, (0.5, 1.3), 0.3)))
        x, y = rng.uniform(0, 1000), rng.uniform(0, 1000)
        cases.append((tool, thickness, [(x, y, 0.6, 0.1, 0.2)] * 4 + walk(4, 5, (0.0, 1.0), 1.5)))
    cases.append((tool, 2.0, walk(1, 1, (0.0, 1.0), 1.0)))
    cases.append((tool, 2.0, walk(2, 1, (0.0, 1.0), 1.0)))
    cases.append((tool, 2.0, [(10.0, 10.0, math.nan, 0.0, 0.0), (20.0, 20.0, 0.5, math.nan, 0.1), (30.0, 25.0, 0.5, 0.1, 0.1)]))
with open(sys.argv[1], "wb") as f:
    for tool, thickness, pts in cases:
        f.write(struct.pack("<Idi", tool, thickness, len(pts)))
        for p in pts:
            f.write(struct.pack("<5f", *p))
print(len(cases), "cases", file=sys.stderr)
PY

cp "$out/cases.bin" "$work/cases.bin"
(cd "$work" && WINEPREFIX=$root/wine-prefix WINEDEBUG=-all wine stroke-oracle.exe "Z:${exe//\//\\}" cases.bin points.bin 2>&1 | grep -v radv)
cp "$work/points.bin" "$out/points.bin"
echo "wrote $out"
