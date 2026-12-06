# USB and device recovery

rmclient talks to the tablet through reMarkable's cloud for sync and Screen Share. It uses USB
for one thing: recovery, which reflashes a tablet that no longer starts, as the official app's
Settings > Help > Recovery does.

**Untested on real hardware.** rmclient's recovery tool has been tested only against simulated
devices, a stand-in flasher and a local copy of the download server. It has never flashed a
real tablet. A failed flash can leave a tablet unusable until it is recovered another way. Use
it at your own risk, and prefer reMarkable's own recovery tool or support when you can.

## How it works
The Recovery page (Settings > Help > Recovery) runs rm_recover, a separate program in the same
package as rmclient. rm_recover is rmclient's own reimplementation of reMarkable's recovery
tool, not made by or affiliated with reMarkable AS. It finds the tablet over USB, downloads
the system image for that model from reMarkable's recovery server, and writes it with NXP's
uuu flasher, which it also downloads. The downloads are kept in `<temp dir>/reMarkable/data`
(for example /tmp/reMarkable/data on Linux).

1. Connect the tablet to the computer with a USB-C cable. The computer also needs a network
   connection.
2. Settings > Help > Recovery > Start recovery. rmclient looks for the tablet; if it does not
   find it, the dialog says how to put the tablet into recovery mode (hold the power button for
   30 seconds, then press it briefly).
3. Choose Restore data (keeps your content and settings) or Factory reset (erases the tablet),
   then Continue. It can take up to 20 minutes. Do not close rmclient or disconnect the tablet
   until it says it is done; the tablet restarts by itself.

On Linux, opening a USB device needs permission to it. If rm_recover cannot see the tablet while
`lsusb` lists it, check the device's permissions under /dev/bus/usb.

## rm_recover from a shell
rm_recover takes the same commands as reMarkable's tool:

    rm_recover check-version      check this tool's version against the server
    rm_recover discover-device    look for a tablet to recover on USB
    rm_recover restore            reflash the system and keep user data
    rm_recover reset              reflash the system and recreate the user partition
    rm_recover artifacts [--clear]   list (or delete) the downloaded files

`rm_recover --help` lists the options (verbosity, JSON tracing, a uuu path, a USB path filter,
the delay between flasher runs). RMCLIENT_RECOVERY_TOOL points rmclient's Recovery page at a
different rm_recover binary.
