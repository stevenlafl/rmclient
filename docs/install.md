# Installing rmclient

Each release on the [Releases page](https://github.com/stevenlafl/rmclient/releases) has a
package for Linux, Windows and macOS, each for x64 and arm64. None of them is signed. Every
package carries rmclient, rm_recover (the recovery tool, see recovery.md), the pdfium library
rmclient draws PDFs with, and the licence notices (LICENSE, THIRD-PARTY-LICENSES,
PDFIUM-LICENSE, NOTICE, and on Windows and macOS OPENSSL-LICENSE).

The packages do not include reMarkable's fonts, templates, icons and translations. rmclient
downloads them on its first start (first-start.md).

## Linux
`rmclient-<version>-linux-<arch>.tar.gz` holds the files with no folder around them, so unpack
it into a folder of its own that you own, for example:

    mkdir -p ~/.local/opt/rmclient
    tar -xzf rmclient-<version>-linux-x64.tar.gz -C ~/.local/opt/rmclient
    ~/.local/opt/rmclient/rmclient

The built-in updater replaces these files in place (updates.md), so the folder must stay
writable by you. OpenSSL 3, PCRE2 and zlib come from the system; most desktop distributions
have them installed already.

On Wayland a window's icon comes from a desktop entry matched by the app id `rmclient`; without
one KDE and others draw a generic icon. The tarball installs no desktop entry. From a source
checkout, `scripts/install-desktop.sh` writes one for the build in target/release
(building.md).

## Windows
Two choices, with the same files:

- `rmclient-<version>-windows-<arch>-setup.exe`, a per-user installer: it needs no admin rights,
  installs into %LOCALAPPDATA%\Programs\rmclient, adds a Start menu shortcut and an uninstaller
  listed in Settings > Apps. Pass `/S` for a silent install. Uninstalling keeps your pairing
  and library (%APPDATA%\rmclient and %LOCALAPPDATA%\rmclient).
- `rmclient-<version>-windows-<arch>.zip`, portable: unzip it into a folder you own and run
  rmclient.exe.

The packages carry OpenSSL and the Visual C++ runtime DLLs, so nothing else needs installing.
Since they are unsigned, Windows may warn before the first start.

## macOS
`rmclient-<version>-macos-<arch>.dmg` opens a window with rmclient.app and an Applications link
to drag it to; `rmclient-<version>-macos-<arch>.zip` holds the same app. The app is unsigned and
not notarized, so the first start needs right-click > Open (then Open in the dialog).

## Removing rmclient
Delete the program files (or on Windows use the uninstaller). Your pairing, library and
downloaded app resources are kept in the folders listed in pairing-and-sync.md and
first-start.md; delete those too to remove everything. Log out first (Account > Log out) to
remove this computer from your reMarkable account as well.
