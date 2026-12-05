#!/usr/bin/env bash
# OpenSSL 3 for a Windows build of rmclient. datachannel's libdatachannel links it dynamically
# (libssl.lib and libcrypto.lib), as reMarkable.exe does: the app ships libssl-3-x64.dll and
# libcrypto-3-x64.dll beside datachannel.dll, and a Windows release of rmclient ships the same
# two DLLs beside rmclient.exe (libssl-3-arm64.dll and libcrypto-3-arm64.dll on Windows on ARM).
# Built by vcpkg at its tag 2026.10.16 (port openssl 3.6.5#2), triplet x64-windows or
# arm64-windows for this machine, built as release only (an overlay triplet this script
# writes), so every build gets the same OpenSSL.
#
#   fetch-openssl-windows.sh
#
# Runs in Git Bash on Windows (as on GitHub's windows runners) and needs git and Visual Studio's
# C++ tools. Clones vcpkg into vendor/vcpkg and installs into vendor/openssl/<triplet>
# (include/, lib/, bin/, share/openssl/copyright), both gitignored. The build takes about
# 10 to 18 minutes; CI caches vendor/openssl. vcpkg's own binary cache is off: on GitHub's
# runner it hung after the build, waiting on its upload. Then build with, from client/:
#   export OPENSSL_ROOT_DIR="$PWD/vendor/openssl/x64-windows"     # arm64-windows on ARM
#   export RUSTFLAGS="-L native=$OPENSSL_ROOT_DIR/lib"
#   export PATH="$OPENSSL_ROOT_DIR/bin:$PATH"   # tests and a local run load the DLLs
# scripts/build-release.sh does that itself.
# Idempotent: an install whose DLLs are there is kept. Undo: delete vendor/vcpkg,
# vendor/vcpkg-triplets and vendor/openssl.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
tag=2026.10.16
out="$here/vendor/openssl"
# The architecture Rust builds for here (its host). Not PROCESSOR_ARCHITECTURE: Git Bash on
# Windows on ARM is x64 under emulation, which is told AMD64.
host=$(rustc -vV | sed -n 's/^host: //p')
case $host in
  aarch64-pc-windows-msvc) arch=arm64 ;;
  x86_64-pc-windows-msvc) arch=x64 ;;
  *) echo "unsupported Rust host $host" >&2; exit 1 ;;
esac
triplet=$arch-windows
dlls=("$out/$triplet/bin/libssl-3-$arch.dll" "$out/$triplet/bin/libcrypto-3-$arch.dll")

if [[ -f ${dlls[0]} && -f ${dlls[1]} && -f $out/$triplet/lib/libssl.lib ]]; then
  echo "openssl in $out/$triplet"
  exit 0
fi
vcpkg="$here/vendor/vcpkg"
if [[ ! -d $vcpkg/.git ]]; then
  git clone --quiet --depth 1 --branch "$tag" https://github.com/microsoft/vcpkg.git "$vcpkg"
fi
[[ -f $vcpkg/vcpkg.exe ]] || cmd //c "$(cygpath -w "$vcpkg/bootstrap-vcpkg.bat")" -disableMetrics
triplets="$here/vendor/vcpkg-triplets"
mkdir -p "$triplets"
cat > "$triplets/$triplet.cmake" <<CMAKE
set(VCPKG_TARGET_ARCHITECTURE $arch)
set(VCPKG_CRT_LINKAGE dynamic)
set(VCPKG_LIBRARY_LINKAGE dynamic)
set(VCPKG_BUILD_TYPE release)
CMAKE
"$vcpkg/vcpkg.exe" install "openssl:$triplet" --classic --overlay-triplets="$(cygpath -w "$triplets")" --x-install-root="$(cygpath -w "$out")" --binarysource=clear --disable-metrics
for f in "${dlls[@]}"; do [[ -f $f ]] || { echo "vcpkg did not produce $f" >&2; exit 1; }; done
echo "openssl in $out/$triplet"
