#!/usr/bin/env bash
# Recreates client/fonts/fallback/, the free fonts compiled into rmclient as the last resort of
# EPUB font resolution (src/epub/fallback.rs, docs/epub-port.md section 1.4):
# - Liberation Serif, Sans and Mono 2.1.5 (SIL OFL 1.1), regular, bold, italic and bold italic,
#   metric-compatible with Times New Roman, Arial and Courier New. Files from Ubuntu's
#   fonts-liberation 1:2.1.5-3build1; licence from upstream's tag 2.1.5
#   (github.com/liberationfonts/liberation-fonts).
# - DejaVu Sans 2.37 (Bitstream Vera licence, DejaVu changes public domain), regular and bold.
#   Files from Ubuntu's fonts-dejavu-core 2.37-8build1; licence from upstream's tag
#   version_2_37 (github.com/dejavu-fonts/dejavu-fonts).
# The files are committed; this script shows where they came from and checks a copy against
# SHA256SUMS. Needs those two packages installed (apt install fonts-liberation
# fonts-dejavu-core) and curl. Idempotent; undo with git checkout client/fonts/fallback.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=$here/fonts/fallback
mkdir -p "$out"
for pkg in fonts-liberation=1:2.1.5-3build1 fonts-dejavu-core=2.37-8build1; do
  have=$(dpkg-query -W -f='${Version}' "${pkg%%=*}" 2>/dev/null || true)
  [[ $have == "${pkg#*=}" ]] || echo "warning: ${pkg%%=*} is '$have', not ${pkg#*=}; SHA256SUMS will not match" >&2
done
for style in Regular Bold Italic BoldItalic; do
  for fam in Serif Sans Mono; do
    cp /usr/share/fonts/truetype/liberation/Liberation$fam-$style.ttf "$out/"
  done
done
cp /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf /usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf "$out/"
curl -fsSL -o "$out/LICENSE-Liberation" 'https://raw.githubusercontent.com/liberationfonts/liberation-fonts/2.1.5/LICENSE'
curl -fsSL -o "$out/LICENSE-DejaVu" 'https://raw.githubusercontent.com/dejavu-fonts/dejavu-fonts/version_2_37/LICENSE'
cd "$out" && sha256sum -c SHA256SUMS
