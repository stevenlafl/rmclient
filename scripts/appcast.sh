#!/usr/bin/env bash
# Writes the Sparkle appcast rmclient's updater reads (src/update.rs) for the packages of one
# release in <dir>: one <item> per package, each with one enclosure whose sparkle:os is the
# package's OS and architecture in Rust's names (linux-x86_64, windows-x86_64, macos-aarch64,
# macos-x86_64), which is what update.rs matches on.
#
#   appcast.sh <version> <repo> <notes file> <dir>
#
# Takes every rmclient-<version>-<os>-<x64|arm64>.tar.gz or .zip in <dir> (scripts/package.sh
# writes them) and writes <dir>/appcast.xml. Each enclosure points at
# https://github.com/<repo>/releases/download/v<version>/<package>.
set -euo pipefail
[[ $# -eq 4 ]] || { sed -n '2,12p' "$0" >&2; exit 2; }
version=$1 repo=$2 notes=$3 dir=$4

shopt -s nullglob
packages=("$dir/rmclient-$version-"*.tar.gz "$dir/rmclient-$version-"*.zip)
[[ ${#packages[@]} -gt 0 ]] || { echo "no rmclient-$version-* packages in $dir" >&2; exit 1; }

python3 -I - "$version" "https://github.com/$repo/releases/download/v$version" "$notes" "$dir/appcast.xml" "${packages[@]}" <<'PY'
import os, re, sys
from xml.sax.saxutils import escape, quoteattr
version, base, notes, dest, *packages = sys.argv[1:]
desc = open(notes, encoding="utf-8").read()
arches = {"x64": "x86_64", "arm64": "aarch64"}
order = {"linux": 0, "windows": 1, "macos": 2}
items = []
for p in packages:
    name = os.path.basename(p)
    m = re.fullmatch(re.escape(f"rmclient-{version}-") + r"(linux|windows|macos)-(x64|arm64)\.(tar\.gz|zip)", name)
    if not m:
        sys.exit(f"not a package name: {name}")
    os_name, arch, ext = m.groups()
    kind = "application/gzip" if ext == "tar.gz" else "application/zip"
    items.append((order[os_name], arch, f"""<item>
<title>rmclient {escape(version)}</title>
<sparkle:version>{escape(version)}</sparkle:version>
<description>{escape(desc)}</description>
<enclosure url={quoteattr(base + "/" + name)} sparkle:os={quoteattr(os_name + "-" + arches[arch])} length="{os.path.getsize(p)}" type="{kind}"/>
</item>
"""))
items.sort()
xml = """<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
<channel>
<title>rmclient</title>
""" + "".join(i[2] for i in items) + """</channel>
</rss>
"""
open(dest, "w", encoding="utf-8").write(xml)
PY
echo "wrote $dir/appcast.xml (${#packages[@]} packages)"
