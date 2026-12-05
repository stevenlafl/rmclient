#!/usr/bin/env bash
# Builds this machine's release package of rmclient and the Sparkle appcast its updater reads
# (src/update.rs), the same way on Linux, Windows (Git Bash) and macOS:
# scripts/package.sh, then scripts/appcast.sh over the packages in <out dir>.
#
#   release.sh <version> <repo> <notes file> <out dir>
#
# <repo> is the GitHub owner/name. The build bakes in
# RMCLIENT_UPDATE_FEED=https://github.com/<repo>/releases/latest/download/appcast.xml, and the
# appcast's enclosures point at https://github.com/<repo>/releases/download/v<version>/.
# Writes <out dir>/rmclient-<version>-<os>-<arch>.tar.gz or .zip, plus the Windows installer or
# the macOS DMG (package.sh lists what each holds), and <out dir>/appcast.xml, with an item for every package of <version> in <out dir>.
# The release workflow (../.github/workflows/release.yml) runs the same two scripts in its
# own jobs, one package per OS, and one appcast over all four.
# Fails if <version> is not the version in Cargo.toml.
set -euo pipefail
[[ $# -eq 4 ]] || { sed -n '2,15p' "$0" >&2; exit 2; }
version=$1 repo=$2 notes=$3 out=$4
here=$(cd "$(dirname "$0")" && pwd)

"$here/package.sh" "$version" "$repo" "$out"
"$here/appcast.sh" "$version" "$repo" "$notes" "$out"
