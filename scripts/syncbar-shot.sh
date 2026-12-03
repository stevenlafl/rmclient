#!/usr/bin/env bash
# Screenshot of the library sync bar mid-run: desk B uploads three documents to a bench, then
# desk A starts with the last document's page held 60 s, and saves its window at 25 s inside
# a nested KWin. Expect "Syncing (2 of 3)" with the bar about half full.
#   (cd client && cargo build --release) && (cd ../cloud/bench && cargo build --release)
#   client/scripts/syncbar-shot.sh [out.png]
set -euo pipefail
C=$(cd "$(dirname "$0")/.." && pwd)
OUT=$(realpath -m "${1:-syncbar.png}")
W=$(mktemp -d)
RM=$C/target/release/rmclient
BENCH=$C/../../cloud/bench/target/release/rmbench
PORT=8095
URL=http://127.0.0.1:$PORT
"$BENCH" 127.0.0.1:$PORT >"$W/bench.log" 2>&1 &
BP=$!
trap 'kill $BP 2>/dev/null; rm -rf "${W:?}"' EXIT
for i in $(seq 50); do curl -sf -o /dev/null -X POST "$URL/bench/v1/otc" && break; sleep 0.1; done

prof() { # name, then args
  local n=$1; shift
  RMCLIENT_CONFIG_HOME=$W/$n/config RMCLIENT_DATA_HOME=$W/$n/data "$RM" --bench "$URL" "$@"
}
otc() { curl -sf -X POST "$URL/bench/v1/otc" | python3 -c 'import sys,json; d=sys.stdin.read(); print(json.loads(d)["code"] if d.startswith("{") else d.strip())'; }

prof b pair "$(otc)"
prof a pair "$(otc)"
LIB=$W/b/data/rmclient/bench-127.0.0.1-$PORT/library
# A run with no tree clears the library (cleanupFilesystem), so make the tree first.
prof b sync >/dev/null
ids=(11111111-1111-4111-8111-111111111111 22222222-2222-4222-8222-222222222222 33333333-3333-4333-8333-333333333333)
for i in 0 1 2; do
  id=${ids[$i]}
  printf '{"visibleName":"Doc %s","type":"DocumentType","parent":"","lastModified":"1700000000000"}' "$i" >"$LIB/$id.metadata"
  mkdir -p "$LIB/$id"
  head -c $((20000 * (i + 1))) /dev/urandom >"$LIB/$id/p1.rm"
done
prof b sync
held=$(sha256sum "$LIB/${ids[2]}/p1.rm" | cut -d' ' -f1)
curl -sf -X POST "$URL/bench/v1/sync/fault" -H 'content-type: application/json' \
  -d "{\"path\":\"/sync/v3/files/$held\",\"delayMs\":60000}" >/dev/null
# A nested KWin on a virtual framebuffer, so the window is never covered (KWin sends a
# covered window no frames).
kwin_wayland --virtual --socket wayland-rmshot --width 1300 --height 900 >"$W/kwin.log" 2>&1 &
KP=$!
trap 'kill $BP $KP 2>/dev/null; sleep 0.5; rm -rf "${W:?}"' EXIT
for i in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/wayland-rmshot" ] && break; sleep 0.1; done
WAYLAND_DISPLAY=wayland-rmshot RMCLIENT_SCREENSHOT=$OUT RMCLIENT_SCREENSHOT_AFTER=25 timeout 90 bash -c "$(declare -f prof); W=$W RM=$RM URL=$URL prof a" 2>&1 | tail -5
echo "saved $OUT"
