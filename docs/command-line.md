# Command line and environment

## Commands

    rmclient                         run it; unpaired, the login wizard asks for the code
    rmclient pair <one-time code>    pair from the command line instead (pairing-and-sync.md)
    rmclient sync                    one sync run, then print what it fetched and uploaded
    rmclient fetch-resources         download and unpack the app resources now (first-start.md)
    rmclient FILE...                 import the PDFs and EPUBs into My files; with rmclient
                                     already running, hand them to it and exit

Only one rmclient runs per profile; a second start hands its files to the first and exits.
`rm_recover` has its own commands (recovery.md).

## Environment variables

    RMCLIENT_CLOUD_WRITES=0          upload nothing to the cloud; local changes wait
    RMCLIENT_CLOUD_HWC=0             send no handwriting conversion requests
    RMCLIENT_APP_RESOURCES=<dir>     use this app-resources qrc folder before any other
    RMCLIENT_APP_RESOURCES_FETCH=0   do not download the app resources on first start
    RMCLIENT_CONFIG_HOME=<dir>       base folder for the pairing and settings files
    RMCLIENT_DATA_HOME=<dir>         base folder for the library and app resources
    RMCLIENT_CACHE_HOME=<dir>        base folder for caches and update downloads
    RMCLIENT_RECOVERY_TOOL=<path>    the rm_recover the Recovery page runs
    RMCLIENT_UPDATE_FEED=<url>       the appcast the updater reads (release builds have it
                                     built in; building.md)

The three base folders replace the OS's own (~/.config, ~/.local/share and ~/.cache on Linux;
%APPDATA% and %LOCALAPPDATA% on Windows; ~/Library on macOS) for rmclient alone; rmclient
still makes its `rmclient` folder inside each.

Test-only switches (screenshots, the cloud test bench) are in building.md.
