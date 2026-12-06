# Building from source

## What you need
- Rust 1.93 or newer, cmake and a C++ compiler. The datachannel crate builds libdatachannel
  (the WebRTC library Screen Share uses) from source.
- Linux: pkg-config, OpenSSL's headers and libclang (Ubuntu:
  `sudo apt-get install cmake pkg-config libssl-dev libclang-dev`).
- macOS: nothing more; the build makes its own OpenSSL.
- Windows: Git Bash, git and Visual Studio's C++ tools. Run `scripts/fetch-openssl-windows.sh`
  once (it builds OpenSSL 3 with vcpkg into vendor/openssl, 10 to 18 minutes), then set the
  three variables its header gives before building.

PDF pages are drawn with pdfium, loaded at run time. Run `scripts/fetch-pdfium.sh` once; it
fetches the build for this machine into vendor/pdfium/<os>-<arch>. Debug builds find it there;
a release build looks only beside its own executable, as in the packages, so copy the library
(lib/libpdfium.so, lib/libpdfium.dylib or bin/pdfium.dll) into target/release. Without it
rmclient runs but cannot draw PDFs.

## Build and run

    git clone https://github.com/stevenlafl/rmclient.git
    cd rmclient
    scripts/fetch-pdfium.sh
    cargo build --release
    cp vendor/pdfium/linux-x64/lib/libpdfium.so target/release/    # Linux x64
    target/release/rmclient

The build leaves rmclient and rm_recover in target/release. On Linux,
`scripts/install-desktop.sh` writes ~/.local/share/applications/rmclient.desktop (pointing at
that build) and installs the icons into your hicolor theme, so Wayland shows rmclient's icon and
"Open with" offers it for PDFs and EPUBs; `scripts/install-desktop.sh uninstall` removes both.

A plain `cargo build` has no update feed, so its Check for updates does nothing.
`scripts/build-release.sh <owner/repo>` builds with the feed of that GitHub repo's releases
built in (releasing.md).

## Tests

    cargo test --locked --lib --bins --tests     # rmclient's unit and integration tests
    (cd qtext && cargo test --locked)            # qtext, the Qt text layout port

Tests that need the official app's resources, Windows fonts or downloaded sample pages skip
cleanly when those are missing, as they are on CI.

e2e/ is a separate package that drives rmclient over real WebRTC against a cloud test bench and
a simulated tablet. The bench lives in a private repo, so e2e builds only where that repo is
checked out as `cloud` two levels above this one (e2e/Cargo.toml points at
../../../cloud/bench), for example:

    work/cloud            the cloud test bench repo
    work/desktop/client   this repo

Then `(cd e2e && cargo test --locked)`. With that layout, rmclient can also be tried without a
tablet or an account:

    (cd ../../cloud/bench && cargo run --release)                  # bench on 127.0.0.1:8085
    (cd e2e && cargo run --release --bin sim-tablet)               # simulated tablet
    curl -s -X POST http://127.0.0.1:8085/bench/v1/otc             # one-time code
    target/release/rmclient --bench http://127.0.0.1:8085          # type the code in the wizard

`--bench <url>` points every rmclient command at the bench instead of reMarkable's cloud, and
refuses requests to any other host. The bench always allows writes and handwriting conversion.

## Test tools
These are for development, not app behaviour:

- `RMCLIENT_SCREENSHOT=out.png rmclient ...` saves the main window after 30 frames and quits
  (`RMCLIENT_SCREENSHOT_AFTER=<seconds>` waits that long first).
- `RMCLIENT_OPEN_DOCUMENT=<id>` opens that document once it is in the library.
- `cargo run --bin snapshot -- [--bench URL] out.png` in e2e/ accepts a Screen Share itself and
  saves the first full picture.

Several scripts in scripts/ and qtext/scripts/ compare rmclient against the official app's own
code run under Wine, or drive the cloud bench: the compare-*.sh scripts, qtext-oracle.sh,
stroke-oracle.sh, document-shot.sh, syncbar-shot.sh and sync-check.sh. They expect this repo
checked out at desktop/client beside the private repos that hold the app extraction tools and
the bench, and do not work from a lone clone.
