#!/usr/bin/env bash
# Regenerates scripts/render-ceilings.tsv: runs compare-render.sh on every corpus file at the
# three sizes the ceilings cover (the page, a 384 x 512 thumbnail, a 1024 x 1024 view tile at
# 1.5x and a fractional offset), left to right and right to left, and writes each file's worst
# page plus 0.05 percent (0.01 where the run was exact) under the file's existing header.
# A file the port refuses or that fails to run is listed and keeps no ceiling, and the script
# exits nonzero. Takes about an hour (two runs of the oracle per file and size).
#   scripts/render-ceilings.sh
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/.." && pwd)
tsv=$here/scripts/render-ceilings.tsv
rows=$(mktemp)
trap 'rm -f -- "${rows:?}"' EXIT
bad=()
for dir in ltr rtl; do
    for size in page 384x512 1024x1024@300.3,700.7,2808; do
        env=(QTEXT_DIRECTION=$dir QTEXT_RENDER_CEILING=100 QTEXT_RENDER_CLEAN=1)
        case $size in
            page) ;;
            *@*) env+=(QTEXT_ORACLE_RENDER_SIZE=${size%@*} QTEXT_ORACLE_RENDER_TILE=${size#*@}) ;;
            *) env+=(QTEXT_ORACLE_RENDER_SIZE=$size) ;;
        esac
        key=$size
        [[ $dir == rtl ]] && key=$size/rtl
        for f in "$root"/scripts/qtext-oracle/corpus/*.html; do
            n=$(basename "$f" .html)
            out=$(env "${env[@]}" nice -n 19 "$here/scripts/compare-render.sh" "$f" 2>&1) || true
            if grep -qiE 'not drawn|error|panicked' <<<"$out" || ! grep -q 'differ by more than' <<<"$out"; then
                bad+=("$key $n")
                continue
            fi
            awk -v k="$key" -v n="$n" '/differ by more than/ {v = $3; sub("%", "", v); if (v + 0 > m) m = v + 0}
                END {printf "%s\t%s\t%s\n", k, n, (m == 0 ? "0.01" : sprintf("%g", m + 0.05))}' <<<"$out" >>"$rows"
        done
    done
done
{ grep '^#' "$tsv"; cat "$rows"; } >"$tsv.new"
mv -- "$tsv.new" "$tsv"
if [[ ${#bad[@]} -gt 0 ]]; then
    printf 'no ceiling (refused or failed): %s\n' "${bad[@]}"
    exit 1
fi
