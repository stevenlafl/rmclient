#!/usr/bin/env bash
# Writes the release notes for v<version>: the GitHub release's body and each appcast item's
# <description>, which Help > Check for updates shows under "Release notes:" (src/ui/update.rs).
#
#   release-notes.sh <version> <out file>
#
# In order of preference:
# 1. The `## <version>` section of CHANGELOG.md at the repo root, if it has one (up to the next
#    `## ` heading).
# 2. The subjects of the commits since the previous v* tag, one `- subject (hash)` line each,
#    the newest 40 at most, then a line saying how many earlier ones there are.
# 3. With no previous tag (the first release), one line saying it is the first release. The
#    whole history (about 500 commits) would otherwise go into the release and, repeated in
#    every appcast item, make the appcast hundreds of KB.
# The release workflow (../../.github/workflows/release.yml) runs it on the tag.
set -euo pipefail
[[ $# -eq 2 ]] || { sed -n '2,15p' "$0" >&2; exit 2; }
version=$1 out=$2
root=$(cd "$(dirname "$0")/../.." && pwd)
max=40

if [[ -f $root/CHANGELOG.md ]] && grep -qxF "## $version" "$root/CHANGELOG.md"; then
  awk -v h="## $version" '$0 == h { on = 1; next } on && /^## / { exit } on' "$root/CHANGELOG.md" |
    sed -e '/./,$!d' | sed -e :a -e '/^\n*$/{$d;N;ba' -e '}' > "$out"
  echo "notes for $version from CHANGELOG.md"
elif prev=$(git -C "$root" describe --tags --abbrev=0 --match 'v*' HEAD^ 2>/dev/null); then
  n=$(git -C "$root" rev-list --count "$prev..HEAD")
  git -C "$root" log --pretty=format:'- %s (%h)' --reverse -n "$max" "$prev..HEAD" > "$out"
  echo >> "$out"
  [[ $n -le $max ]] || echo "- and $((n - max)) earlier commits since $prev" >> "$out"
  echo "notes for $version: $n commits since $prev"
else
  echo "First release of rmclient, an unofficial client for reMarkable tablets." > "$out"
  echo "notes for $version: first release"
fi
