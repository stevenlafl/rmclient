#!/usr/bin/env bash
# Builds release binaries of rmclient and rm_recover for this machine, with the updater's feed
# baked in. scripts/package.sh runs it unless given prebuilt binaries; the release workflow
# runs it in its build jobs.
#
#   build-release.sh <repo>
#
# <repo> is the GitHub owner/name: the build bakes in
# RMCLIENT_UPDATE_FEED=https://github.com/<repo>/releases/latest/download/appcast.xml.
# Leaves target/release/rmclient and rm_recover (.exe on Windows). On Windows it first fetches
# OpenSSL (scripts/fetch-openssl-windows.sh) and builds against it.
set -euo pipefail
[[ $# -eq 1 ]] || { sed -n '2,12p' "$0" >&2; exit 2; }
repo=$1
here=$(cd "$(dirname "$0")/.." && pwd)

case $(uname -s) in
  MINGW* | MSYS* | CYGWIN*)
    "$here/scripts/fetch-openssl-windows.sh"
    root="$here/vendor/openssl/x64-windows"
    export OPENSSL_ROOT_DIR CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS
    OPENSSL_ROOT_DIR=$(cygpath -w "$root")
    CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-L native=$(cygpath -w "$root/lib")"
    ;;
esac

feed="https://github.com/$repo/releases/latest/download/appcast.xml"
cd "$here" && RMCLIENT_UPDATE_FEED=$feed cargo build --release --locked --bins
