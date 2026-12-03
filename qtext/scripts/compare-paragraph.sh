#!/usr/bin/env bash
# Compare one plain paragraph laid out by qtext (itemize, shape, line fitting) with the app's own
# Qt (the Wine oracle's layout mode), line by line: textStart, textLength and naturalTextWidth.
# Until the HTML importer is ported, the HTML must be a single <p> of plain text; its text is
# extracted with whitespace collapsed and one trailing space, which is what Qt's importer
# leaves in the block for the newline after </html> (observed on smoke-plain.html).
#   scripts/compare-paragraph.sh [html, default ../../scripts/qtext-oracle/smoke-plain.html] [A|B ...]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
html=$(realpath "${1:-$root/scripts/qtext-oracle/smoke-plain.html}")
shift || true
modes=("${@:-A B}"); [[ $# -eq 0 ]] && modes=(A B)
font=$(ls -1d "$root"/extracted/*/qrc/fonts/EBGaramond-VariableFont_wght.ttf | sort -V | tail -1)
work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT
(cd "$here" && cargo build -q --release --example layout_para)
python3 -I -c '
import html, re, sys
t = open(sys.argv[1], encoding="utf-8").read()
t = html.unescape(re.sub(r"<[^>]+>", "", t))
sys.stdout.write(re.sub(r"\s+", " ", t).strip() + " ")' "$html" >"$work/text.txt"
rc=0
for m in "${modes[@]}"; do
    "$root/client/scripts/qtext-oracle.sh" layout "$html" "$m" >"$work/qt$m.json"
    # The app's root frame: 1404 page width less 125 px margins each side.
    "$here/target/release/examples/layout_para" "$font" 38 "$m" 1154 <"$work/text.txt" >"$work/port$m.jsonl"
    python3 -I - "$work/qt$m.json" "$work/port$m.jsonl" "$m" <<'P' || rc=1
import json, sys
qt = json.load(open(sys.argv[1]))["blocks"][0]["lines"]
po = [json.loads(l) for l in open(sys.argv[2])]
key = lambda l: (l["textStart"], l["textLength"], l["naturalTextWidth"])
bad = [i for i, (q, p) in enumerate(zip(qt, po)) if key(q) != key(p)]
print(f"mode {sys.argv[3]}: Qt {len(qt)} lines, port {len(po)} lines, {len(bad)} differ")
for i in bad[:5]:
    print("  line", i, "qt", key(qt[i]), "port", key(po[i]))
sys.exit(1 if bad or len(qt) != len(po) else 0)
P
done
exit $rc
