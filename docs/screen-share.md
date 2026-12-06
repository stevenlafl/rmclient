# Screen Share

Screen Share shows the tablet's screen live on the computer, as the official desktop app does.
It goes through reMarkable's cloud to set the session up, so the tablet and rmclient must be
paired to the same account (pairing-and-sync.md).

## Using it
1. Start rmclient and log in.
2. On the tablet, start Screen Share.
3. rmclient asks with the official app's accept dialog before anything reaches the tablet.
   Accept it.

The picture opens in a separate "Screen Share" window. Closing that window (or Ctrl+F4) stops
the session; rmclient keeps listening for the next one.

rmclient joins any active session when it starts and whenever the tablet starts sharing. If you
dismissed a session or started rmclient later, Help > Join active Screen Share session joins
the one in progress.
