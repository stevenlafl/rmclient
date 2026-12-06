#!/usr/bin/env bash
# Install (or with "uninstall", remove) rmclient's desktop entry and icons for the current
# user, so KDE and other Wayland compositors show rmclient's icon in the title bar and taskbar.
# Wayland ignores icons set by the program; the compositor finds them through the window's app
# id (rmclient, set in main.rs and ui.rs) and the matching .desktop file.
# The entry also offers rmclient in "Open with" for PDF and EPUB files: %F passes them on the
# command line, which imports them as the app's "open with" does (src/openwith.rs).
# The icons are our own (assets/icon, made from rmclient.svg by scripts/icons.sh), not
# reMarkable's logo (docs/publishing.md 1).
# Idempotent: rerunning overwrites the same files.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
data=${XDG_DATA_HOME:-$HOME/.local/share}
entry=$data/applications/rmclient.desktop
sizes=(16 32 48 64 128 256 512)

if [[ ${1:-} == uninstall ]]; then
  rm -f -- "$entry"
  for s in "${sizes[@]}"; do rm -f -- "$data/icons/hicolor/${s}x${s}/apps/rmclient.png"; done
  echo "removed $entry and the rmclient icons"
  exit 0
fi

for s in "${sizes[@]}"; do
  mkdir -p "$data/icons/hicolor/${s}x${s}/apps"
  cp "$here/assets/icon/rmclient-$s.png" "$data/icons/hicolor/${s}x${s}/apps/rmclient.png"
done

mkdir -p "$data/applications"
cat > "$entry" <<DESKTOP
[Desktop Entry]
Type=Application
Name=rmclient
Comment=Linux client for reMarkable tablets
Exec=$here/target/release/rmclient %F
Icon=rmclient
MimeType=application/pdf;application/epub+zip;
StartupWMClass=rmclient
Categories=Office;
DESKTOP
command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" || true
echo "installed $entry and the rmclient icons"
