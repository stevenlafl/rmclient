#!/usr/bin/env bash
# Compare qtext's char attributes and script runs with the app's own Qt (the Wine oracle,
# ../scripts/qtext-oracle.sh breaks) on every LineBreakTest and GraphemeBreakTest case plus a few
# prose strings (some in each script Qt tailors). Prints how many strings differ, split by whether
# they contain a script with a Tailored pass (charAttributeFunction: Indic, Thai, Tibetan,
# Myanmar, Khmer), and exits nonzero if any do. Needs wine and xvfb-run (see the oracle script).
#   scripts/compare-breaks.sh [options, default 0x39]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
opts=${1:-0x39}
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
python3 -I "$here/scripts/compare_breaks.py" cases "$here" "$work/cases.hex"
(cd "$here" && cargo build -q --release --example attr_bytes)
"$here/target/release/examples/attr_bytes" "$opts" <"$work/cases.hex" >"$work/ours.jsonl"
"$here/../scripts/qtext-oracle.sh" breaks "$work/cases.hex" "$opts" >"$work/qt.json"
python3 -I "$here/scripts/compare_breaks.py" diff "$work/qt.json" "$work/ours.jsonl" "${QT_SRC:-/media/Data3/Packages/qt-6.10.3}"
