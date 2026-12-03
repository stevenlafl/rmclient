#!/usr/bin/env bash
# Build a release of rmclient and the Sparkle appcast its updater reads (src/update.rs).
# The release workflow (../.github/workflows/release.yml) runs it on a v* tag; it runs the
# same way locally.
#
#   release.sh <version> <repo> <notes file> <out dir>
#
# <repo> is the GitHub owner/name. The build bakes in
# RMCLIENT_UPDATE_FEED=https://github.com/<repo>/releases/latest/download/appcast.xml, and the
# appcast's enclosure points at https://github.com/<repo>/releases/download/v<version>/.
# Writes <out dir>/rmclient-<version>-linux-<arch>.tar.gz (rmclient, rm_recover and libpdfium) and
# <out dir>/appcast.xml.
# Fails if <version> is not the version in Cargo.toml.
set -euo pipefail
[[ $# -eq 4 ]] || { sed -n '2,13p' "$0" >&2; exit 2; }
version=$1 repo=$2 notes=$3 out=$4
here=$(cd "$(dirname "$0")/.." && pwd)

cargo_version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$here/Cargo.toml" | head -1)
[[ $version == "$cargo_version" ]] || { echo "tag v$version does not match Cargo.toml version $cargo_version" >&2; exit 1; }

case $(uname -m) in
  x86_64) arch=x64 os_arch=linux-x86_64 ;;
  aarch64) arch=arm64 os_arch=linux-aarch64 ;;
  *) echo "unsupported machine $(uname -m)" >&2; exit 1 ;;
esac

feed="https://github.com/$repo/releases/latest/download/appcast.xml"
(cd "$here" && RMCLIENT_UPDATE_FEED=$feed cargo build --release --locked)

mkdir -p "$out"
tarball="rmclient-$version-linux-$arch.tar.gz"
# rm_recover ships beside rmclient, where its Recovery page looks. Its uuu scripts are built
# into it (src/recover/uuu, under NXP's BSD-3-Clause notice there).
# libpdfium ships beside rmclient too, where src/pdf.rs looks first, with pdfium's LICENSE.
"$here/scripts/fetch-pdfium.sh" "linux-$arch"
pdfium="$here/vendor/pdfium/linux-$arch"
cp "$pdfium/LICENSE" "$here/target/release/PDFIUM-LICENSE"
tar -czf "$out/$tarball" -C "$here/target/release" rmclient rm_recover PDFIUM-LICENSE -C "$pdfium/lib" libpdfium.so -C "$here/src/recover/uuu" NOTICE
length=$(stat -c %s "$out/$tarball")

python3 -I - "$version" "https://github.com/$repo/releases/download/v$version/$tarball" "$os_arch" "$length" "$notes" "$out/appcast.xml" <<'PY'
import sys
from xml.sax.saxutils import escape, quoteattr
version, url, os_arch, length, notes, dest = sys.argv[1:]
desc = open(notes, encoding="utf-8").read()
xml = f"""<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
<channel>
<title>rmclient</title>
<item>
<title>rmclient {escape(version)}</title>
<sparkle:version>{escape(version)}</sparkle:version>
<description>{escape(desc)}</description>
<enclosure url={quoteattr(url)} sparkle:os={quoteattr(os_arch)} length="{int(length)}" type="application/gzip"/>
</item>
</channel>
</rss>
"""
open(dest, "w", encoding="utf-8").write(xml)
PY
echo "wrote $out/$tarball ($length bytes) and $out/appcast.xml"
