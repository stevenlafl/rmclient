#!/usr/bin/env bash
# Install (or with "uninstall", remove) rmclient's desktop entry and icons for the current
# user, so KDE and other Wayland compositors show the reMarkable logo in the title bar and
# taskbar. Wayland ignores icons set by the program; the compositor finds them through the
# window's app id (rmclient, set in main.rs and ui.rs) and the matching .desktop file.
# The entry also offers rmclient in "Open with" for PDF and EPUB files: %F passes them on the
# command line, which imports them as the app's "open with" does (src/openwith.rs).
# The icons are the ones reMarkable.exe itself carries (resource IDI_ICON1, 16 to 64 px; the
# same mark as the Android app's launcher icon), read with ../scripts/exe-icon.py from
# ../extracted/<version>/app (../scripts/extract.sh). reMarkable's logo is not committed here.
# Idempotent: rerunning overwrites the same files.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
entry=$data/applications/rmclient.desktop
sizes=(16 32 48 64)

if [[ ${1:-} == uninstall ]]; then
  rm -f -- "$entry"
  for s in "${sizes[@]}"; do rm -f -- "$data/icons/hicolor/${s}x${s}/apps/rmclient.png"; done
  echo "removed $entry and the rmclient icons"
  exit 0
fi

exe=$(ls -1 "$here"/../extracted/*/app/reMarkable.exe 2>/dev/null | sort -V | tail -1)
[[ -n $exe ]] || { echo "no reMarkable.exe; run ../scripts/extract.sh first" >&2; exit 1; }
ico=$(mktemp --suffix=.ico)
trap 'rm -f -- "$ico"' EXIT
python3 -I "$here/../scripts/exe-icon.py" "$exe" "$ico" >/dev/null
for s in "${sizes[@]}"; do mkdir -p "$data/icons/hicolor/${s}x${s}/apps"; done
python3 -I - "$ico" "$data/icons/hicolor" "${sizes[@]}" <<'PY'
import sys
from PIL import Image
ico, root, sizes = sys.argv[1], sys.argv[2], [int(s) for s in sys.argv[3:]]
im = Image.open(ico)
for s in sizes:
    im.ico.getimage((s, s)).convert("RGBA").save(f"{root}/{s}x{s}/apps/rmclient.png")
PY

mkdir -p "$data/applications"
cat > "$entry" <<DESKTOP
[Desktop Entry]
Type=Application
Name=reMarkable
Comment=Linux client for reMarkable tablets
Exec=$here/target/release/rmclient %F
Icon=rmclient
MimeType=application/pdf;application/epub+zip;
StartupWMClass=rmclient
Categories=Office;
DESKTOP
command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" || true
echo "installed $entry with the icon from $exe"
