# Pairing and sync

## Logging in
Started without a pairing, rmclient shows the login wizard. Its Log in button opens
https://my.remarkable.com#desktop in your browser, where you get a one-time code; type it into
the wizard. To pair from a shell instead:

    rmclient pair <one-time code>

Pairing registers this computer on your account as a desktop app (deviceDesc
`desktop-windows`, see the README's Wire identity section), so it is listed on the account as a
Windows desktop app whatever OS it runs on.

## Sync
Logged in, rmclient syncs at start and again whenever another device finishes a sync. A sync
compares each file between the cloud, the local library and the state after the last sync:

- a change on one side is downloaded or uploaded;
- something removed on one side is removed on the other too, unless it changed there, in which
  case it is kept;
- a file changed on both sides is left alone and reported as a conflict.

`rmclient sync` runs one sync from a shell and prints what it fetched and uploaded.

The library's Favorite, Rename, Delete, Restore, Empty trash, Cut, Copy and Paste, Tag, New
folder, Import and Export change the local files the way the official app does and then ask for
a sync. Import takes PDFs, EPUBs and `.rmdoc` files from the file picker or a drop. Opening PDF
or EPUB files with rmclient (`rmclient FILE...`, or "Open with" once a desktop entry is
installed) imports them into My files; if rmclient is already running, it hands them over and
exits.

## Writes and handwriting conversion
Uploads and handwriting conversion are on, as in the official app. Two environment variables
turn them off, which is useful while trying rmclient on an account you care about:

    RMCLIENT_CLOUD_WRITES=0   nothing is uploaded; local changes wait, and each sync logs that
    RMCLIENT_CLOUD_HWC=0      no handwriting conversion requests are sent

Unset (or any other value) means on.

## Where things are kept

    Pairing (one file per cloud)   ~/.config/rmclient/<profile>.json
                                   %APPDATA%\rmclient on Windows
                                   ~/Library/Application Support/rmclient on macOS
    Library                        ~/.local/share/rmclient/<profile>/library
                                   %LOCALAPPDATA%\rmclient on Windows
                                   ~/Library/Application Support/rmclient on macOS

The profile for reMarkable's cloud is `production`. The library holds your documents in the
tablet's own layout (`<id>.metadata`, `<id>/<page>.rm` and so on) plus tree.json, the state
after the last sync. RMCLIENT_CONFIG_HOME, RMCLIENT_DATA_HOME and RMCLIENT_CACHE_HOME replace
the base folders for rmclient alone (command-line.md).

## Logging out
Account > Log out clears the token, removes this computer from your account, and clears the
local library and tree.json, as the official app does.
