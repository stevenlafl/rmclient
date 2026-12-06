#!/usr/bin/env bash
# Makes rmclient's icon files from assets/icon/rmclient.svg, our own drawing: PNGs at 16 to 512
# px (the window icon, install-desktop.sh's hicolor sizes), rmclient.ico (the Windows installer
# and Start menu shortcut) and rmclient.icns (the macOS app bundle). Needs ImageMagick 7
# (magick, its own SVG renderer) and Python's Pillow. The outputs are committed, so builds and
# the release workflow do not need either; rerun this after changing the SVG. Idempotent.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
dir=$here/assets/icon
for s in 16 32 48 64 128 256 512; do
  # Rendered at the target size (density 72 dpi per 256 px), not scaled down from one bitmap.
  magick -background none -density $((72 * s / 256)) "MSVG:$dir/rmclient.svg" -resize "${s}x${s}!" \
    -depth 8 -define png:exclude-chunks=date,time "PNG32:$dir/rmclient-$s.png"
done
python3 -I - "$dir" <<'PY'
import sys
from PIL import Image
d = sys.argv[1]
big = Image.open(f"{d}/rmclient-256.png")
big.save(f"{d}/rmclient.ico", sizes=[(s, s) for s in (16, 32, 48, 64, 128, 256)],
         append_images=[Image.open(f"{d}/rmclient-{s}.png") for s in (16, 32, 48, 64, 128)])
Image.open(f"{d}/rmclient-512.png").save(f"{d}/rmclient.icns")
PY
echo "wrote $dir/rmclient-{16..512}.png, rmclient.ico and rmclient.icns"
