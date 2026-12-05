#!/usr/bin/env bash
# Fetches the pdfium rmclient draws PDF pages with: bblanchon/pdfium-binaries chromium/6996,
# the build reMarkable.exe 3.29 ships (its pdfium.dll, FileVersion 134.0.6996.0, is
# byte-identical to that release's pdfium-win-x64 bin/pdfium.dll). Every target takes its
# library from that one release, which is one source tree for all of them (checked 2026-12-03):
# - bblanchon's build-all workflow has each platform job run gclient sync -r
#   origin/chromium/6996, and that branch's tip is still 012fe571, the release's newest
#   listed commit, so no job could have built a later tree.
# - steps/03-patch.sh applies shared_library.patch and public_headers.patch to every target;
#   Windows only adds a build/ toolchain patch and a version resource, Linux and macOS
#   nothing (V8 is off).
# - args.gn differs only in target_os, target_cpu, mac_deployment_target and
#   clang_use_chrome_plugins; V8 and XFA are off everywhere.
# When moving the pin, redo those three checks for the new release.
#
#   fetch-pdfium.sh [<os>-<arch>]
#
# <os> is linux, macos or windows (Rust's std::env::consts::OS), <arch> x64, arm64 or (windows
# only) x86; the default is this machine. The archive is unpacked into vendor/pdfium/<os>-<arch>/
# (gitignored) with its LICENSE, VERSION and args.gn. rmclient loads the library at runtime
# (src/pdf.rs): beside the executable first, then that folder.
# Idempotent: an archive already there with the right hash is not fetched again.
# Undo: delete vendor/pdfium.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
tag=chromium/6996

if [[ $# -gt 0 ]]; then
  target=$1
else
  case $(uname -s) in
    Linux) os=linux ;; Darwin) os=macos ;; MINGW* | MSYS* | CYGWIN*) os=windows ;;
    *) echo "unknown OS $(uname -s)" >&2; exit 1 ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) arch=x64 ;; aarch64 | arm64) arch=arm64 ;; i686 | i386) arch=x86 ;;
    *) echo "unknown machine $(uname -m)" >&2; exit 1 ;;
  esac
  target=$os-$arch
fi

# <target> <archive name> <sha256 of the archive> <library inside it>
case $target in
  linux-x64)     asset=linux-x64   sum=68b381b87efed539f2e33ae1e280304c9a42643a878cc296c1d66a93b0cb4335 lib=lib/libpdfium.so ;;
  linux-arm64)   asset=linux-arm64 sum=edc2c169430a9c12a590f85f6615827e9b6eebe59b90e4a2188fde8c17dc4a60 lib=lib/libpdfium.so ;;
  macos-x64)     asset=mac-x64     sum=66162d9aa0b059fbd9e54a47a62cbd582cc6ab8caee0829f2252d9bcd4750e88 lib=lib/libpdfium.dylib ;;
  macos-arm64)   asset=mac-arm64   sum=1b103d5ebfd8f7b5720ca9ba76888e7efaa80678a49c8f3da3b0ac64ba5c90fb lib=lib/libpdfium.dylib ;;
  windows-x64)   asset=win-x64     sum=83e714c302ceacccf403826d5cb57ea39b77f393d83b8d5781283012774a9378 lib=bin/pdfium.dll ;;
  windows-arm64) asset=win-arm64   sum=78e77e871453a4915cbf66fb381b951c9932f88a747c6b2b33c9f27ec2371445 lib=bin/pdfium.dll ;;
  windows-x86)   asset=win-x86     sum=34ddc75b23fe370dda9236135e686e14c18cc756a34b40175e077913baad3598 lib=bin/pdfium.dll ;;
  *) echo "no pinned pdfium for $target" >&2; exit 1 ;;
esac

# A file's SHA-256: GNU sha256sum on Linux and in Git Bash, shasum on macOS (whose BSD
# sha256sum has no --status).
sha256_of() { case $(uname -s) in Darwin) shasum -a 256 "$1" ;; *) sha256sum "$1" ;; esac | cut -d' ' -f1; }

out="$here/vendor/pdfium/$target"
mkdir -p "$out"
tgz="$out/pdfium-$asset.tgz"
if ! { [[ -f $tgz ]] && [[ $(sha256_of "$tgz") == "$sum" ]]; }; then
  tmp=$(mktemp -p "$out" .part.XXXXXX)
  curl -sfL --retry 3 -o "$tmp" "https://github.com/bblanchon/pdfium-binaries/releases/download/$tag/pdfium-$asset.tgz"
  if [[ $(sha256_of "$tmp") != "$sum" ]]; then
    rm -f -- "$tmp"
    echo "hash mismatch for pdfium-$asset.tgz" >&2
    exit 1
  fi
  mv -- "$tmp" "$tgz"
fi
tar -xzf "$tgz" -C "$out" "$lib" LICENSE VERSION args.gn
echo "pdfium $tag in $out/$lib"
