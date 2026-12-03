#!/usr/bin/env bash
# Interop check of rmclient's sync against a client we did not write, both ways. rmapi
# (github.com/ddvk/rmapi) makes a folder and uploads a PDF to a running rmfakecloud, then
# `rmclient sync` mirrors the account and this checks the result: the folder and document
# names, types and parent link as rmapi set them, and the PDF byte for byte. rmclient itself
# rejects any reply without a valid x-goog-hash and logs schemas that do not hash to their
# fetch hash, so a pass also covers those. Then rmclient renames the document and makes a new
# folder in its library, syncs them up, and rmapi must list both.
#
#   client/scripts/sync-check.sh [PORT] [RMAPI_BRANCH]
#
# PORT defaults to 8087, the all-inclusive fork build (../cloud/scripts/fakecloud.sh build,
# run with FAKECLOUD_PORT=8087 FAKECLOUD_NAME=rmfakecloud-fork); start it first. RMAPI_BRANCH
# (default fix-root-not-found) is built from the clone at ${RMAPI_SRC:-/media/Data3/Packages/rmapi}
# through a temporary worktree, so the clone's checkout is not touched. Everything else lives in
# a temporary directory removed at exit; the fake cloud keeps the uploaded items.
set -euo pipefail

PORT="${1:-8087}"
BRANCH="${2:-fix-root-not-found}"
RMAPI_SRC="${RMAPI_SRC:-/media/Data3/Packages/rmapi}"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
FAKECLOUD="$HERE/../../cloud/scripts/fakecloud.sh"
BASE="http://127.0.0.1:${PORT}"
NAME="${FAKECLOUD_NAME:-rmfakecloud-fork}"

curl -fs "$BASE/health" >/dev/null || { echo "no rmfakecloud on $BASE; start it first" >&2; exit 1; }

W="$(mktemp -d)"
cleanup() {
  git -C "$RMAPI_SRC" worktree remove --force "$W/rmapi" 2>/dev/null || true
  rm -rf "${W:?}"
}
trap cleanup EXIT

git -C "$RMAPI_SRC" worktree add -q "$W/rmapi" "$BRANCH"
(cd "$W/rmapi" && go build -o "$W/rmapi-bin" .)
(cd "$HERE" && cargo build -q --release)

code() { FAKECLOUD_PORT="$PORT" FAKECLOUD_NAME="$NAME" "$FAKECLOUD" code; }

# rmapi side. A unique folder name per run, so reruns do not collide.
FOLDER="SyncCheck-$(date +%s)"
PDF="$(find /usr/share -name '*.pdf' -size -300k -print -quit 2>/dev/null || true)"
[ -n "$PDF" ] || { echo "no small PDF found under /usr/share" >&2; exit 1; }
cp "$PDF" "$W/Sample.pdf"
export RMAPI_HOST="$BASE" RMAPI_CONFIG="$W/rmapi.conf"
code | "$W/rmapi-bin" ls >/dev/null
"$W/rmapi-bin" mkdir "/$FOLDER" >/dev/null
"$W/rmapi-bin" put "$W/Sample.pdf" "/$FOLDER" >/dev/null

# rmclient side, in its own config and data directories.
export RMCLIENT_CONFIG_HOME="$W/cfg" RMCLIENT_DATA_HOME="$W/data"
"$HERE/target/release/rmclient" --bench "$BASE" pair "$(code)" >/dev/null
"$HERE/target/release/rmclient" --bench "$BASE" sync | tee "$W/sync.out"
grep -q 'schema hash mismatches \[\]' "$W/sync.out" || { echo "FAIL: schema hash mismatches" >&2; exit 1; }
LIB="$(sed -n 's/^library: //p' "$W/sync.out")"

python3 -I - "$LIB" "$FOLDER" "$W/Sample.pdf" <<'EOF'
import json, pathlib, sys
lib, folder, pdf = pathlib.Path(sys.argv[1]), sys.argv[2], pathlib.Path(sys.argv[3])
meta = {p.stem: json.loads(p.read_text()) for p in lib.glob("*.metadata")}
dirs = [i for i, m in meta.items() if m.get("visibleName") == folder and m.get("type") == "CollectionType"]
assert len(dirs) == 1, f"folder {folder} not found once: {dirs}"
docs = [i for i, m in meta.items() if m.get("visibleName") == "Sample" and m.get("parent") == dirs[0]]
assert len(docs) == 1, f"Sample not found once inside {folder}: {docs}"
assert meta[docs[0]]["type"] == "DocumentType"
assert (lib / f"{docs[0]}.pdf").read_bytes() == pdf.read_bytes(), "PDF differs"
print(f"PASS: {folder} and its PDF mirrored ({len(meta)} entries in the account)")
EOF

# rmclient side writes: rename the document, add a folder at the top level.
NEWDIR="FromRmclient-$(date +%s)"
python3 -I - "$LIB" "$FOLDER" "$NEWDIR" <<'EOF'
import json, pathlib, sys, time, uuid
lib, folder, newdir = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
now = str(int(time.time() * 1000))
meta = {p: json.loads(p.read_text()) for p in lib.glob("*.metadata")}
parent = next(p.stem for p, m in meta.items() if m.get("visibleName") == folder)
doc = next(p for p, m in meta.items() if m.get("visibleName") == "Sample" and m.get("parent") == parent)
m = meta[doc]
m.update(visibleName="Sample renamed", lastModified=now)
doc.write_text(json.dumps(m))
new = {"type": "CollectionType", "visibleName": newdir, "parent": "", "lastModified": now, "createdTime": now, "pinned": False}
(lib / f"{uuid.uuid4()}.metadata").write_text(json.dumps(new))
EOF
"$HERE/target/release/rmclient" --bench "$BASE" sync | tee "$W/sync2.out"
grep -q 'files uploaded 2 ' "$W/sync2.out" || { echo "FAIL: expected 2 files uploaded" >&2; exit 1; }
"$W/rmapi-bin" ls / >"$W/ls-root.out"
"$W/rmapi-bin" ls "/$FOLDER" >"$W/ls-folder.out"
grep -q "$NEWDIR" "$W/ls-root.out" || { echo "FAIL: rmapi does not list $NEWDIR" >&2; cat "$W/ls-root.out" >&2; exit 1; }
grep -q "Sample renamed" "$W/ls-folder.out" || { echo "FAIL: rmapi does not list the rename" >&2; cat "$W/ls-folder.out" >&2; exit 1; }
echo "PASS: rmapi lists $NEWDIR and the renamed document"
