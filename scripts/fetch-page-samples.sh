#!/usr/bin/env bash
# Fetches the community's .rm and .lines pages listed in tests/data/page-samples.tsv (repo,
# pinned commit, path, sha256) into tests/data/samples/<sha256>, which is gitignored: their
# licenses vary (GPL, LGPL, MIT, Apache, none), so they are read in place, never committed.
# Idempotent: a file already there with the right hash is skipped. Undo: delete that folder.
# tests/page_samples.rs reads them; without them it skips.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out="$here/tests/data/samples"
mkdir -p "$out"
got=0 have=0
while IFS=$'\t' read -r repo commit path sum _; do
  [[ $repo == \#* || -z $repo ]] && continue
  f="$out/$sum"
  if [[ -f $f ]] && echo "$sum  $f" | sha256sum -c --status; then
    have=$((have + 1))
    continue
  fi
  enc=$(python3 -I -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1]))' "$path")
  tmp=$(mktemp -p "$out" .part.XXXXXX)
  curl -sfL --retry 3 -o "$tmp" "https://raw.githubusercontent.com/$repo/$commit/$enc"
  if ! echo "$sum  $tmp" | sha256sum -c --status; then
    rm -f -- "$tmp"
    echo "hash mismatch: $repo $path" >&2
    exit 1
  fi
  mv -- "$tmp" "$f"
  got=$((got + 1))
done < "$here/tests/data/page-samples.tsv"
echo "fetched $got, already had $have, in $out"
