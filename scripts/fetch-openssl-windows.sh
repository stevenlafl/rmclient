#!/usr/bin/env bash
# OpenSSL 3 for a Windows build of rmclient. datachannel's libdatachannel links it dynamically
# (libssl.lib and libcrypto.lib), as reMarkable.exe does: the app ships libssl-3-x64.dll and
# libcrypto-3-x64.dll beside datachannel.dll, and a Windows release of rmclient ships the same
# two DLLs beside rmclient.exe. Built by vcpkg at its tag 2026.10.16 (port openssl 3.6.5#2),
# triplet x64-windows, so every build gets the same OpenSSL.
#
#   fetch-openssl-windows.sh
#
# Runs in Git Bash on Windows (as on GitHub's windows runners) and needs git and Visual Studio's
# C++ tools. Clones vcpkg into vendor/vcpkg and installs into vendor/openssl/x64-windows
# (include/, lib/, bin/), both gitignored. Then build with, from client/:
#   export OPENSSL_ROOT_DIR="$PWD/vendor/openssl/x64-windows"
#   export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-L native=$OPENSSL_ROOT_DIR/lib"
#   export PATH="$OPENSSL_ROOT_DIR/bin:$PATH"   # tests and a local run load the DLLs
# scripts/release-windows.sh does that itself.
# Idempotent: an install whose DLLs are there is kept. Undo: delete vendor/vcpkg and
# vendor/openssl.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
tag=2026.10.16
out="$here/vendor/openssl"
dlls=("$out/x64-windows/bin/libssl-3-x64.dll" "$out/x64-windows/bin/libcrypto-3-x64.dll")

if [[ -f ${dlls[0]} && -f ${dlls[1]} && -f $out/x64-windows/lib/libssl.lib ]]; then
  echo "openssl in $out/x64-windows"
  exit 0
fi
vcpkg="$here/vendor/vcpkg"
if [[ ! -d $vcpkg/.git ]]; then
  git clone --quiet --depth 1 --branch "$tag" https://github.com/microsoft/vcpkg.git "$vcpkg"
fi
[[ -f $vcpkg/vcpkg.exe ]] || cmd //c "$(cygpath -w "$vcpkg/bootstrap-vcpkg.bat")" -disableMetrics
"$vcpkg/vcpkg.exe" install openssl:x64-windows --classic --x-install-root="$(cygpath -w "$out")" --disable-metrics
for f in "${dlls[@]}"; do [[ -f $f ]] || { echo "vcpkg did not produce $f" >&2; exit 1; }; done
echo "openssl in $out/x64-windows"
