#!/usr/bin/env bash
# Packs this machine's release packages of rmclient. The archive is what the updater
# (src/update.rs install) downloads and puts in place, and the appcast lists:
# - Linux:   rmclient-<version>-linux-<arch>.tar.gz: rmclient, rm_recover, libpdfium.so and the
#            notices, with no folder.
#            The notices, in every package: LICENSE (rmclient's GPL-3.0-or-later),
#            THIRD-PARTY-LICENSES (scripts/third-party-licenses.sh: qtext's LGPL and Unicode
#            texts, Qt's file-16.png, the embedded fonts' licences and every linked crate's),
#            PDFIUM-LICENSE and NOTICE (below), and on Windows and macOS OPENSSL-LICENSE. They
#            are flat files, not a folder, because the updater replaces the package's top-level
#            entries by renaming them over the installed ones.
# - Windows: rmclient-<version>-windows-<arch>.zip: rmclient.exe, rm_recover.exe, pdfium.dll,
#            OpenSSL's libssl-3-<arch>.dll and libcrypto-3-<arch>.dll (datachannel links them,
#            as reMarkable.exe ships the x64 pair), the Visual C++ runtime DLLs (vcruntime140.dll,
#            vcruntime140_1.dll, msvcp140.dll, from Visual Studio's redist folder, which
#            Microsoft lets apps ship beside themselves, so a machine without the VC++
#            Redistributable runs it), rmclient.ico and the notices, with no folder. Beside it
#            rmclient-<version>-windows-<arch>-setup.exe, a per-user NSIS installer of the same
#            files (scripts/windows-installer.nsi; needs makensis).
# - macOS:   rmclient-<version>-macos-<arch>.zip: rmclient.app, with rmclient, rm_recover and
#            libpdfium.dylib in Contents/MacOS (beside the executable, where src/pdf.rs and the
#            Recovery page look), and the icon (rmclient.icns) and the notices in
#            Contents/Resources. Beside it
#            rmclient-<version>-macos-<arch>.dmg, the same app with an Applications link to
#            drag it to. Unsigned beyond the linker's own ad-hoc signature; no notarization.
# rm_recover's uuu scripts are built into it (src/recover/uuu, under NXP's BSD-3-Clause notice
# there, shipped as NOTICE).
#
#   package.sh <version> <repo> <out dir>
#
# Builds first with scripts/build-release.sh <repo>, unless RMCLIENT_PREBUILT names a folder
# holding rmclient and rm_recover already built (and on Windows the two OpenSSL DLLs and
# OPENSSL-LICENSE, else they come from vendor/openssl; THIRD-PARTY-LICENSES, and on macOS
# OPENSSL-LICENSE, are taken from it too, else generated here, which needs cargo's registry). <arch> is x64 or arm64, this machine's. Then it starts each binary from the
# packed layout (rm_recover --version, and rmclient's usage exit) to show that every library
# they link is found there, loads the packed pdfium (which rmclient opens at run time, so the
# starts do not show it) with Python's ctypes and calls FPDF_InitLibrary, and on macOS lists
# what each links (otool -L).
# Fails if <version> is not the version in Cargo.toml.
set -euo pipefail
[[ $# -eq 3 ]] || { sed -n '2,39p' "$0" >&2; exit 2; }
version=$1 repo=$2 out=$3
here=$(cd "$(dirname "$0")/.." && pwd)

cargo_version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$here/Cargo.toml" | head -1)
[[ $version == "$cargo_version" ]] || { echo "version $version does not match Cargo.toml version $cargo_version" >&2; exit 1; }

case $(uname -s) in
  Linux) os=linux exe= ;;
  Darwin) os=macos exe= ;;
  MINGW* | MSYS* | CYGWIN*) os=windows exe=.exe ;;
  *) echo "unsupported OS $(uname -s)" >&2; exit 1 ;;
esac
machine=$(uname -m)
if [[ $os == windows ]]; then
  # The architecture rmclient.exe was built for, from its PE header's Machine field (8664 x64,
  # aa64 arm64): Git Bash on Windows on ARM is x64 under emulation, so uname says x86_64.
  pe=${RMCLIENT_PREBUILT:-$here/target/release}/rmclient.exe
  [[ -f $pe ]] || "$here/scripts/build-release.sh" "$repo"
  off=$(od -An -tu4 -j60 -N4 "$pe" | tr -d ' ')
  machine=$(od -An -tx2 -j$((off + 4)) -N2 "$pe" | tr -d ' ')
fi
case $machine in
  8664) machine=x86_64 ;;
  aa64) machine=aarch64 ;;
esac
case $machine in
  x86_64 | amd64 | AMD64) arch=x64 ;;
  aarch64 | arm64 | ARM64) arch=arm64 ;;
  *) echo "unsupported machine $machine" >&2; exit 1 ;;
esac

if [[ -n ${RMCLIENT_PREBUILT:-} ]]; then
  bin=$RMCLIENT_PREBUILT
else
  "$here/scripts/build-release.sh" "$repo"
  bin=$here/target/release
fi
for b in rmclient rm_recover; do [[ -f $bin/$b$exe ]] || { echo "no $bin/$b$exe" >&2; exit 1; }; done

"$here/scripts/fetch-pdfium.sh" "$os-$arch"
pdfium="$here/vendor/pdfium/$os-$arch"
mkdir -p "$out"
out=$(cd "$out" && pwd)
stage=$(mktemp -d)
# Python for check's pdfium load, found before check narrows PATH on Windows (where python3 can
# be the Store's stub).
if [[ $os == windows ]]; then py=$(command -v python || true); else py=$(command -v python3 || true); fi
[[ -n $py ]] || { echo "no python to load the packed pdfium" >&2; exit 1; }
trap 'rm -rf -- "${stage:?}"' EXIT

# The notices every package carries (list in the header), into <dir>. THIRD-PARTY-LICENSES
# (and macOS's OPENSSL-LICENSE) come from the build folder when build-release.sh or the
# workflow's build job wrote them there.
notices() {
  local dir=$1
  cp "$here/../LICENSE" "$dir/LICENSE"
  cp "$pdfium/LICENSE" "$dir/PDFIUM-LICENSE"
  cp "$here/src/recover/uuu/NOTICE" "$dir/NOTICE"
  if [[ -f $bin/THIRD-PARTY-LICENSES && ( $os != macos || -f $bin/OPENSSL-LICENSE ) ]]; then
    cp "$bin/THIRD-PARTY-LICENSES" "$dir/"
    [[ $os != macos ]] || cp "$bin/OPENSSL-LICENSE" "$dir/"
  else
    "$here/scripts/third-party-licenses.sh" "$repo" "$dir"
  fi
}

# Starts the packed binaries: rm_recover prints its version, rmclient `pair` with no code
# prints its usage and exits 2. Both fail at once if a library is missing. Then loads the packed
# pdfium (<dir>/<pdfium file>) and initialises it; on macOS this also fails for a dylib with no
# valid signature.
check() {
  local dir=$1 lib=$2 v
  v=$("$dir/rm_recover$exe" --version)
  echo "packed rm_recover: $v"
  set +e
  "$dir/rmclient$exe" pair >/dev/null 2>&1
  local code=$?
  set -e
  [[ $code -eq 2 ]] || { echo "packed rmclient did not start (exit $code)" >&2; exit 1; }
  local path="$dir/$lib"
  # Git Bash's own pwd -W: check runs with only Windows' folders on PATH, so no cygpath.
  [[ $os == windows ]] && path="$(cd "$dir" && pwd -W)/$lib"
  "$py" -c 'import ctypes, sys; l = ctypes.CDLL(sys.argv[1]); l.FPDF_InitLibrary(); l.FPDF_DestroyLibrary(); print("packed pdfium loads")' "$path"
}

case $os in
  linux)
    name="rmclient-$version-linux-$arch.tar.gz"
    cp "$bin/rmclient" "$bin/rm_recover" "$pdfium/lib/libpdfium.so" "$stage/"
    notices "$stage"
    chmod 755 "$stage/rmclient" "$stage/rm_recover"
    check "$stage" libpdfium.so
    tar -czf "$out/$name" -C "$stage" rmclient rm_recover libpdfium.so LICENSE THIRD-PARTY-LICENSES PDFIUM-LICENSE NOTICE
    ;;
  windows)
    name="rmclient-$version-windows-$arch.zip"
    ssl=$bin
    ssldlls=("libssl-3-$arch.dll" "libcrypto-3-$arch.dll")
    [[ -f $ssl/${ssldlls[0]} ]] || ssl="$here/vendor/openssl/$arch-windows/bin"
    lic="$ssl/OPENSSL-LICENSE"
    [[ -f $lic ]] || lic="$here/vendor/openssl/$arch-windows/share/openssl/copyright"
    cp "$bin/rmclient.exe" "$bin/rm_recover.exe" "$pdfium/bin/pdfium.dll" "$ssl/${ssldlls[0]}" "$ssl/${ssldlls[1]}" "$stage/"
    cp "$here/assets/icon/rmclient.ico" "$stage/"
    notices "$stage"
    cp "$lic" "$stage/OPENSSL-LICENSE"
    crt=(vcruntime140.dll vcruntime140_1.dll msvcp140.dll)
    if [[ ! -f $bin/${crt[0]} ]]; then
      vs=$("/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" -latest -products '*' -property installationPath)
      redist=$(ls -d "$(cygpath -u "$vs")"/VC/Redist/MSVC/*/$arch/Microsoft.VC14*.CRT | sort -V | tail -1)
    else
      redist=$bin
    fi
    for f in "${crt[@]}"; do cp "$redist/$f" "$stage/"; done
    # What each packed file imports, for the log: every DLL that is not Windows' own must be
    # in the package.
    if command -v llvm-objdump >/dev/null; then
      for f in "$stage"/*.exe "$stage"/*.dll; do
        echo "$(basename "$f"): $(llvm-objdump -p "$f" | sed -n 's/^ *DLL Name: //p' | tr '\n' ' ')"
      done
    fi
    # Only the system's folders on PATH, so the DLLs must come from beside the executables.
    PATH="/c/Windows/System32:/c/Windows" check "$stage" pdfium.dll
    files=(rmclient.exe rm_recover.exe pdfium.dll "${ssldlls[@]}" "${crt[@]}" rmclient.ico LICENSE THIRD-PARTY-LICENSES PDFIUM-LICENSE OPENSSL-LICENSE NOTICE)
    # Windows' own bsdtar writes a zip when the name ends in .zip (-a).
    (cd "$stage" && /c/Windows/System32/tar.exe -a -c -f "$(cygpath -w "$out/$name")" "${files[@]}")
    makensis=$(command -v makensis || echo "/c/Program Files (x86)/NSIS/makensis.exe")
    [[ -x $makensis ]] || { echo "no makensis (NSIS 3) for the installer" >&2; exit 1; }
    setup="rmclient-$version-windows-$arch-setup.exe"
    list=$(mktemp -d)
    for f in "${files[@]}"; do printf 'Delete "$INSTDIR\\%s"\r\n' "$f"; done > "$list/files.nsh"
    "$makensis" -V2 "-DVERSION=$version" "-DSRC=$(cygpath -w "$stage")" "-DFILES=$(cygpath -w "$list/files.nsh")" "-DOUTFILE=$(cygpath -w "$out/$setup")" "$(cygpath -w "$here/scripts/windows-installer.nsi")"
    rm -r -- "${list:?}"
    echo "wrote $out/$setup ($(wc -c < "$out/$setup" | tr -d ' ') bytes)"
    ;;
  macos)
    name="rmclient-$version-macos-$arch.zip"
    app="$stage/rmclient.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$bin/rmclient" "$bin/rm_recover" "$pdfium/lib/libpdfium.dylib" "$app/Contents/MacOS/"
    chmod 755 "$app/Contents/MacOS/rmclient" "$app/Contents/MacOS/rm_recover"
    cp "$here/assets/icon/rmclient.icns" "$app/Contents/Resources/"
    notices "$app/Contents/Resources"
    owner=$(printf '%s' "${repo%%/*}" | tr -c 'A-Za-z0-9\n' '-')
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>rmclient</string>
  <key>CFBundleIconFile</key><string>rmclient</string>
  <key>CFBundleIdentifier</key><string>com.github.$owner.rmclient</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>rmclient</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
    for f in rmclient rm_recover libpdfium.dylib; do otool -L "$app/Contents/MacOS/$f"; done
    # pdfium's arm64 dylib is ad-hoc signed (arm64 Macs load nothing unsigned); its x64 one is
    # not, which Intel Macs allow. check's load shows either way.
    sig=$(codesign -dv "$app/Contents/MacOS/libpdfium.dylib" 2>&1 | sed -n 's/^Signature=//p' || true)
    echo "libpdfium.dylib signature: ${sig:-none}"
    check "$app/Contents/MacOS" libpdfium.dylib
    ditto -c -k --keepParent "$app" "$out/$name"
    dmg="rmclient-$version-macos-$arch.dmg"
    ln -s /Applications "$stage/Applications"
    # hdiutil fails now and then on GitHub's macOS runners (a busy device); retry it.
    for try in 1 2 3 4 5; do
      hdiutil create -volname rmclient -srcfolder "$stage" -ov -format UDZO "$out/$dmg" && break
      [[ $try -lt 5 ]] || { echo "hdiutil create failed 5 times" >&2; exit 1; }
      echo "hdiutil create failed (try $try), retrying" >&2
    done
    echo "wrote $out/$dmg ($(wc -c < "$out/$dmg" | tr -d ' ') bytes)"
    ;;
esac
echo "wrote $out/$name ($(wc -c < "$out/$name" | tr -d ' ') bytes)"
