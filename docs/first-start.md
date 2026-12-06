# First start and the app resources

rmclient lays out typed text and EPUBs and draws templates, icons and translations with the
official app's own fonts and files. Those are reMarkable's, so no rmclient package carries them.
Instead, the first start fetches them onto your machine from reMarkable's own download server.

## What happens
1. rmclient downloads reMarkable's Windows installer 3.29.0.1804 (about 100 MB) from
   downloads.remarkable.com. The file is pinned by length and sha256, so only that exact build is
   accepted. The download resumes where it stopped if it is interrupted.
2. It unpacks the installer's Qt resources in Rust. Nothing of reMarkable's runs, on any OS.
3. The resources go into the app-resources folder below, and the installer is deleted.

A card in the corner of the window shows the progress, with Cancel (the next start resumes) and
Retry. When it is done, press Restart to load the files. rmclient is usable meanwhile, except
that typed text is not laid out until the resources are in place.

If reMarkable ever removes that exact build, rmclient takes the current build from the official
app's update feed instead and logs that it is unverified.

## Where the files go

    Linux     ~/.local/share/rmclient/app-resources/3.29.0.1804/qrc
    Windows   %LOCALAPPDATA%\rmclient\app-resources\3.29.0.1804\qrc
    macOS     ~/Library/Application Support/rmclient/app-resources/3.29.0.1804/qrc

To remove them, delete the app-resources folder; the next start downloads them again.

## Doing it another way
- `rmclient fetch-resources` downloads and unpacks them from a shell, with the same steps.
- `RMCLIENT_APP_RESOURCES_FETCH=0` turns the first-start download off.
- `RMCLIENT_APP_RESOURCES=<folder>` points rmclient at a qrc folder you already have (for
  example one copied from another machine), and it is used before anything else.

## Fonts for EPUBs
Some EPUBs name Windows fonts (Times New Roman, Arial, Tahoma and others), which cannot be
shipped. On Windows rmclient uses the system's own fonts. On Linux and macOS, Settings >
General > Windows fonts points it at a folder of Windows font files you have, which gives the
same layout as the official app. Where a font is still missing, rmclient falls back to the free
Liberation and DejaVu fonts built into it and shows a notice for the book.
