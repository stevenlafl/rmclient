# rmclient

rmclient is an independent, unofficial client for reMarkable tablets, for Linux, Windows and
macOS: Screen Share, the cloud library with two-way sync, the document view for notebooks,
PDFs and EPUBs, and device recovery over USB (not yet tried on a real tablet). It is written from protocol notes on what the
official desktop app (the Windows build) sends and expects, learned by studying it for
interoperability. rmclient ships none of reMarkable's binaries, fonts or artwork.

reMarkable is a trademark of reMarkable AS. rmclient is an independent project, not affiliated
with or endorsed by reMarkable.

## Getting it
Packages for Linux, Windows and macOS (x64 and arm64) are on the
[Releases page](https://github.com/stevenlafl/rmclient/releases). How to install each one, and
everything else about using rmclient, is in docs/:

- [Installing](docs/install.md): the package for each OS and what it needs
- [First start](docs/first-start.md): the app-resources download and what works before it ends
- [Pairing and sync](docs/pairing-and-sync.md): logging in, the library, where files live,
  log out, and the switches that turn cloud writes off
- [Screen Share](docs/screen-share.md): showing the tablet's screen on the computer
- [USB and recovery](docs/recovery.md): reflashing a tablet that will not start
- [Updates](docs/updates.md): the built-in updater
- [Command line and environment](docs/command-line.md): commands and environment variables
- [Building from source](docs/building.md): build, run and test
- [Releasing](docs/releasing.md): how a release is cut, for maintainers

## Wire identity
rmclient presents itself to reMarkable's cloud exactly as the official Windows app 3.29.0.1804
does: every request and the notifications socket carry the User-Agent
`desktop/3.29.0.1804 (windows 11 build 26100)`, whatever OS rmclient runs on, and pairing
registers the computer as deviceDesc `desktop-windows`, so each paired rmclient is listed on
the account as a Windows desktop app. rm_recover downloads from reMarkable's recovery bucket
with rm_recover.exe's User-Agent `rm_recover/1.14.1-runneradmin (Windows x86_64)`. This is
deliberate: the app is the only reference for what the cloud accepts, so rmclient copies its
requests exactly rather than guess. Using it with a reMarkable account is subject to
reMarkable's terms of service.

## App resources
rmclient draws typed text, EPUBs, templates, icons and translations with the official app's own
fonts and files, which are reMarkable's and are not part of this repo or of any rmclient
package. They are looked for in RMCLIENT_APP_RESOURCES, then in a developer's extracted copy
of the app (an `extracted/<version>/qrc` folder beside the source checkout, made by tools kept
in a private repo), then the copy a first start makes. With none of those, the first start
downloads reMarkable's Windows installer 3.29.0.1804 (100 MB, pinned by sha256 in src/appres)
from downloads.remarkable.com onto the user's own machine, unpacks its resources in Rust
(nothing of reMarkable's runs) into ~/.local/share/rmclient/app-resources/3.29.0.1804/qrc
(%LOCALAPPDATA%\rmclient\app-resources on Windows, ~/Library/Application
Support/rmclient/app-resources on macOS) and deletes the installer. If that exact build is ever
gone, rmclient takes the current build from the update feed instead and logs that it is
unverified. docs/first-start.md has the details.

## Parity
rmclient matches the official app's function (requests, flows, dialogs, keys, strings); looks
are close, not identical. Where the app's behaviour is a clear defect rmclient may differ, and
each such place is marked `UX-FIX` in the code (`grep -rn UX-FIX src`). Code comments cite
internal notes (docs/..., ISSUES.md, function addresses in the official app) that are kept in
a private repo; they are not needed to build or use rmclient.

## Licence
rmclient (this repo and its test package e2e/) and its docs are GPL-3.0-or-later (LICENSE).
qtext/, a Rust port of parts of Qt 6.10.3, is LGPL-3.0-only (qtext/README.md,
qtext/LICENSES/). Release packages carry LICENSE and THIRD-PARTY-LICENSES, the notices of
everything built in (scripts/third-party-licenses.sh).
