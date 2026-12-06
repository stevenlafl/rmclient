#!/usr/bin/env bash
# Builds release binaries of rmclient and rm_recover for this machine, with the updater's feed
# baked in. scripts/package.sh runs it unless given prebuilt binaries; the release workflow
# runs it in its build jobs.
#
#   build-release.sh <repo>
#
# <repo> is the GitHub owner/name: the build bakes in
# RMCLIENT_UPDATE_FEED=https://github.com/<repo>/releases/latest/download/appcast.xml.
# Leaves target/release/rmclient and rm_recover (.exe on Windows), and beside them
# THIRD-PARTY-LICENSES for this machine's target (scripts/third-party-licenses.sh; on macOS also
# OPENSSL-LICENSE), which scripts/package.sh ships. On Windows it first fetches OpenSSL
# (scripts/fetch-openssl-windows.sh) and builds against it.
set -euo pipefail
[[ $# -eq 1 ]] || { sed -n '2,14p' "$0" >&2; exit 2; }
repo=$1
here=$(cd "$(dirname "$0")/.." && pwd)

case $(uname -s) in
  MINGW* | MSYS* | CYGWIN*)
    "$here/scripts/fetch-openssl-windows.sh"
    # Rust's host, as fetch-openssl-windows.sh picks it.
    case $(rustc -vV | sed -n 's/^host: //p') in aarch64-*) triplet=arm64-windows ;; *) triplet=x64-windows ;; esac
    root="$here/vendor/openssl/$triplet"
    export OPENSSL_ROOT_DIR RUSTFLAGS
    OPENSSL_ROOT_DIR=$(cygpath -w "$root")
    RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-L native=$(cygpath -w "$root/lib")"
    ;;
esac

feed="https://github.com/$repo/releases/latest/download/appcast.xml"
cd "$here" && RMCLIENT_UPDATE_FEED=$feed cargo build --release --locked --bins
"$here/scripts/third-party-licenses.sh" "$repo" "$here/target/release"
