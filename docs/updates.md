# Updates

Release builds check for a new version once an hour, and Help > Check for updates checks at
once. Both read the appcast published with the latest release on GitHub
(https://github.com/stevenlafl/rmclient/releases/latest/download/appcast.xml), which lists a
package for each OS and architecture. The hourly check honours "Skip this version"; the menu's
check shows a skipped version anyway.

Install update downloads the package for this machine and puts it in place of the running
install: file by file on Linux and Windows, the whole rmclient.app on macOS. rmclient then
restarts from the same path. A failed unpack leaves the install untouched. Downloads go into
the cache folder (~/.cache/rmclient/updates on Linux), and the check's state (last check time,
skipped version) is kept in updates.json beside the pairing files.

For this to work the install folder must be writable by you: the Windows installer puts
rmclient in %LOCALAPPDATA%\Programs\rmclient for that reason, and on Linux unpack the tarball
into a folder you own (install.md).

The release notes each update shows come from the release itself (releasing.md). A build made
from source without a feed URL has no updater: Check for updates does nothing.
