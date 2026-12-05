#!/usr/bin/env bash
# Screenshot of the document view: desk B uploads a notebook (one page from the rmscene
# fixtures) and a PDF (a generated page with ink over it) to a bench; desk A downloads them,
# opens one with the RMCLIENT_OPEN_DOCUMENT hook, and saves its window inside a nested KWin.
#   (cd client && cargo build --release --bin rmclient --example import --example image_page) && (cd ../cloud/bench && cargo build --release)
#   client/scripts/fetch-pdfium.sh
#   client/scripts/document-shot.sh notebook|pdf|broken|anchored|library|limited|locked|password|imported|export|limited-select|templates|export-locked|export-page|overview|overview-dup|overview-delete|images|images-select|images-place|settings|epub|convert|convert-wait|convert-error|convert-overview|new-notebook|check-sync|onboarding|layers|select-all|text|zoom|window|load-errors|unsupported-open|missing-pdf-open [out.png]
# library opens nothing and shows the tiles with their covers; broken opens a notebook whose
# page file is not a lines file, which shows the page error overlay; anchored opens a page
# whose ink is anchored to typed text (needs the app's fonts, scripts/extract.sh); limited is
# the library under a `sync:fox` token, where documents untouched for 50 days show "Not syncing";
# locked shows the library with a password-protected PDF (password "secret", made with mutool)
# and password opens it, which shows the password dialog; imported runs the library's PDF
# import (examples/import.rs) on the generated page, as "Report.pdf", before desk B syncs;
# export opens the Export dialog on the notebook; limited-select selects a badged tile in Limited
# mode, which shows "Cloud limit reached"; templates opens a notebook of empty pages, one per
# template kind (lines, grid, hexagons, calligraphy, a planner with text, Isometric), at page
# $PAGE (0-based, default 0; needs the app's resources, scripts/extract.sh); export-locked opens
# the Export dialog on the locked PDF, which asks for its password first; export-page opens the
# notebook and then Export, which is page mode on the current page; overview opens the
# templates notebook's page overview with page 2 selected; overview-dup then duplicates it
# (the copy lands as page 3, selected) and overview-delete asks to delete it; images opens a
# page with a picture placed twice (once rotated) and an item whose picture file is missing
# (examples/image_page.rs; the placeholder's icon needs the app's resources); images-select
# then clicks the upright picture in selection mode (selectImageAtPoint), which shows the box
# and the item's own outline; images-place places a generated 300 x 200 picture with a clear
# band centred at (150, 750) as a drop or paste does, selected; settings opens
# the Settings sheet's General page with a long Windows fonts folder set; epub imports
# ../epub-books/$BOOK.epub (default the-waste-land) on desk B, which desk A downloads without
# its index and opens at page $PAGE (default 2: page 1 of that book is the blank page its
# h2 page break leaves; needs the app's fonts and ../windows-fonts); convert opens the notebook
# and presses Convert to text, which adds a page after it with the bench's canned reply
# ("Hello world") as typed text and shows the notification bar (needs the app's fonts);
# convert-wait holds the bench's reply for 20 s, which shows the bar converting, and
# convert-error answers 408 three times, which shows the ServerError text; convert-overview
# converts from the page overview, which selects the new page instead of opening it;
# new-notebook opens the New notebook dialog over the library; check-sync opens Settings, Cloud
# and presses Check sync once the user token is in. Every mode but onboarding stores the
# client-edit tutorial as completed, since it shows over a notebook while the token's clientEdit
# toggle is on; onboarding opens the notebook with the tutorial up (if the bench's token has it).
# layers opens the notebook with the layers and templates foldout up; select-all turns on
# selection mode and selects every stroke on the page; text turns on text mode; zoom opens it
# at scale 2.5, which shows the scrollbars; window opens the notebook in a new window (Open in
# a new window) and saves that window. load-errors shows the library with a notebook of
# formatVersion 3 (the restore overlay, "Update software to view") and a PDF document with no
# .pdf (the warning overlay once its thumbnail job records MissingPdf); unsupported-open opens
# the first, which shows unsupportedVersionDialog, and missing-pdf-open the second, which shows
# unableToViewDialog with the MissingPdf text.
set -euo pipefail
C=$(cd "$(dirname "$0")/.." && pwd)
WHICH=${1:-notebook}
OUT=$(realpath -m "${2:-document-$WHICH.png}")
W=$(mktemp -d)
RM=$C/target/release/rmclient
BENCH=$C/../../cloud/bench/target/release/rmbench
# Release builds load pdfium only from beside the executable (src/pdf.rs).
cp -u "$C/vendor/pdfium/linux-x64/lib/libpdfium.so" "$C/target/release/"
[ -d "$C/target/release/examples" ] && cp -u "$C/vendor/pdfium/linux-x64/lib/libpdfium.so" "$C/target/release/examples/"
# A free port (fixed ones collide with whatever else runs on this machine).
PORT=$(python3 -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
URL=http://127.0.0.1:$PORT
SCOPES=; case $WHICH in limited*) SCOPES=sync:fox;; esac
RMBENCH_SCOPES=${SCOPES:-sync:tortoise docedit} "$BENCH" 127.0.0.1:$PORT >"$W/bench.log" 2>&1 &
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
prof b sync >/dev/null
NB=11111111-1111-4111-8111-111111111111
PDF=22222222-2222-4222-8222-222222222222
U=03d838ed-7925-4b6a-bf45-6ba222c966bd
content() { # fileType, page ids...
  local t=$1; shift
  python3 -I -c 'import json,sys
t,ids,u=sys.argv[1],sys.argv[3:],sys.argv[2]
idx=["ba","bb","bc","bd","be","bf"]
pages=[{"id":p,"idx":{"timestamp":"1:2","value":idx[i]}} for i,p in enumerate(ids)]
tpl=[t for t in __import__("os").environ.get("TEMPLATES","").split(",") if t]
for p,t in zip(pages,tpl): p["template"]={"timestamp":"1:2","value":t}
if t=="pdf":
    for i,p in enumerate(pages): p["redir"]={"timestamp":"1:2","value":i}
print(json.dumps({"fileType":t,"formatVersion":2,"pageCount":len(ids),
  "cPages":{"pages":pages,"uuids":[{"first":u,"second":1}]}}))' "$t" "$U" "$@"
}
meta() { printf '{"visibleName":"%s","type":"DocumentType","parent":"","lastModified":"1700000000000","lastOpenedPage":%s}' "$1" "${2:-0}"; }
meta "Colours and tools" >"$LIB/$NB.metadata"
content notebook p1 p2 >"$LIB/$NB.content"
mkdir -p "$LIB/$NB"
cp "$C/tests/data/rm/More_color_highlight_shader_v3.15.4.2.rm" "$LIB/$NB/p1.rm"
cp "$C/tests/data/rm/Color_and_tool_v3.14.4.rm" "$LIB/$NB/p2.rm"
meta "A PDF" >"$LIB/$PDF.metadata"
content pdf q1 >"$LIB/$PDF.content"
mkdir -p "$LIB/$PDF"
cp "$C/tests/data/rm/Lines_v2.rm" "$LIB/$PDF/q1.rm"
# A4 page: a grey band, a heading and a box, in standard fonts (no embedding needed).
python3 -I - "$LIB/$PDF.pdf" <<'PY'
import sys
s=b"0.85 g 40 700 515 60 re f 0 g BT /F1 28 Tf 60 720 Td (A test page) Tj ET 2 w 60 200 475 400 re S"
objs=[b"<</Type/Catalog/Pages 2 0 R>>", b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
      b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>",
      b"<</Length %d>>stream\n" % len(s) + s + b"\nendstream",
      b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>"]
out=b"%PDF-1.4\n"; offs=[]
for i,o in enumerate(objs):
    offs.append(len(out)); out+=b"%d 0 obj" % (i+1) + o + b"endobj\n"
x=len(out)
out+=b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs)+1) + b"".join(b"%010d 00000 n \n" % o for o in offs)
out+=b"trailer<</Root 1 0 R/Size %d>>\nstartxref\n%d\n%%%%EOF\n" % (len(objs)+1, x)
open(sys.argv[1],"wb").write(out)
PY
BAD=33333333-3333-4333-8333-333333333333
meta "Broken" >"$LIB/$BAD.metadata"
content notebook r1 >"$LIB/$BAD.content"
mkdir -p "$LIB/$BAD"
printf 'not a lines file, padded out past the header length' >"$LIB/$BAD/r1.rm"
ANC=44444444-4444-4444-8444-444444444444
meta "Anchored" >"$LIB/$ANC.metadata"
content notebook s1 >"$LIB/$ANC.content"
mkdir -p "$LIB/$ANC"
cp "$C/tests/data/rm/Normal_A_stroke_2_layers_v3.3.2.rm" "$LIB/$ANC/s1.rm"
if [ "$WHICH" = locked ] || [ "$WHICH" = password ] || [ "$WHICH" = export-locked ]; then
  LOCK=55555555-5555-4555-8555-555555555555
  meta "Locked PDF" >"$LIB/$LOCK.metadata"
  printf '{"fileType":"pdf","formatVersion":1,"lockedByPassword":true,"originalPageCount":1,"pageCount":1,"pages":["l1"],"redirectionPageMap":[0]}' >"$LIB/$LOCK.content"
  mutool clean -E aes-128 -U secret -O owner "$LIB/$PDF.pdf" "$LIB/$LOCK.pdf"
fi
TPL=66666666-6666-4666-8666-666666666666
if [ "$WHICH" = templates ] || [ "${WHICH%%-*}" = overview ]; then
  meta "Templates" "${PAGE:-0}" >"$LIB/$TPL.metadata"
  TEMPLATES="P Lines small,P Grid medium,P Hexagon small,P Calligraphy large,P Week US,Isometric" content notebook t1 t2 t3 t4 t5 t6 >"$LIB/$TPL.content"
fi
IMG=77777777-7777-4777-8777-777777777777
if [ "${WHICH%%-*}" = images ]; then
  meta "Images" >"$LIB/$IMG.metadata"
  content notebook i1 >"$LIB/$IMG.content"
  mkdir -p "$LIB/$IMG/i1"
  # 240 x 160 RGBA: a colour gradient with a fading top-right corner and a dark frame.
  python3 -I - "$LIB/$IMG/i1/pic.png" <<'PY'
import sys,zlib,struct
w,h=240,160; rows=b""
for y in range(h):
    r=b"\0"
    for x in range(w):
        edge=x<6 or y<6 or x>=w-6 or y>=h-6
        a=255 if x<w-60 or y>=50 else int(255*(1-(x-(w-60))/60))
        r+=bytes((30,30,30,255)) if edge else bytes((x*255//w,y*255//h,180,a))
    rows+=r
ck=lambda t,d: struct.pack(">I",len(d))+t+d+struct.pack(">I",zlib.crc32(t+d))
open(sys.argv[1],"wb").write(b"\x89PNG\r\n\x1a\n"+ck(b"IHDR",struct.pack(">IIBBBBB",w,h,8,6,0,0,0))+ck(b"IDAT",zlib.compress(rows))+ck(b"IEND",b""))
PY
  "$C/target/release/examples/image_page" "$LIB/$IMG/i1.rm" pic.png gone.png
fi
FUT=88888888-8888-4888-8888-888888888888
GONE=99999999-9999-4999-8999-999999999999
case $WHICH in load-errors|unsupported-open|missing-pdf-open)
  # A notebook written by a newer format (formatVersion 3: UnsupportedFormatVersion) and a PDF
  # document whose .pdf never existed (MissingPdf once its thumbnail job runs).
  meta "Newer format" >"$LIB/$FUT.metadata"
  content notebook f1 | sed 's/"formatVersion": 2/"formatVersion": 3/' >"$LIB/$FUT.content"
  meta "Missing PDF" >"$LIB/$GONE.metadata"
  printf '{"fileType":"pdf","formatVersion":1,"originalPageCount":1,"pageCount":1,"pages":["g1"],"redirectionPageMap":[0]}' >"$LIB/$GONE.content"
esac
if [ "$WHICH" = imported ]; then
  cp "$LIB/$PDF.pdf" "$W/Report.pdf"
  "$C/target/release/examples/import" "$LIB" "$W/Report.pdf" >/dev/null
fi
if [ "$WHICH" = epub ]; then
  # Both desks get the Windows fonts folder the books need (README, EPUB fonts).
  for d in a b; do
    python3 -I - "$W/$d/config/rmclient/settings.json" "$(cd "$C/../windows-fonts" && pwd)" <<'PY'
import json,os,sys
p=sys.argv[1]; s=json.load(open(p)) if os.path.exists(p) else {}
s["rmclient/WindowsFontsFolder"]=sys.argv[2]
os.makedirs(os.path.dirname(p),exist_ok=True); json.dump(s,open(p,"w"))
PY
  done
  EPUB=$(RMCLIENT_CONFIG_HOME=$W/b/config "$C/target/release/examples/import" "$LIB" "$C/../epub-books/${BOOK:-the-waste-land}.epub")
  python3 -I - "$LIB/$EPUB.metadata" "${PAGE:-2}" <<'PY'
import json,sys
m=json.load(open(sys.argv[1])); m["lastOpenedPage"]=int(sys.argv[2]); json.dump(m,open(sys.argv[1],"w"))
PY
fi
prof b sync >/dev/null
if [ "$WHICH" = settings ]; then
  python3 -I - "$W/a/config/rmclient/settings.json" <<'PY'
import json,os,sys
p=sys.argv[1]; s=json.load(open(p)) if os.path.exists(p) else {}
s["rmclient/WindowsFontsFolder"]="/home/someone/.local/share/wineprefixes/windows-11/drive_c/windows/Fonts"
os.makedirs(os.path.dirname(p),exist_ok=True); json.dump(s,open(p,"w"))
PY
fi
# What's new shows over everything until its version is marked read; "9.9" sorts after any
# 3.x version string (whatsnew::should_show), so it never shows here.
python3 -I - "$W/a/config/rmclient/settings.json" <<'PY'
import json,os,sys
p=sys.argv[1]; s=json.load(open(p)) if os.path.exists(p) else {}
s["WhatsNewVersionRead"]="9.9"
os.makedirs(os.path.dirname(p),exist_ok=True); json.dump(s,open(p,"w"))
PY
if [ "$WHICH" != onboarding ]; then
  python3 -I - "$W/a/config/rmclient/settings.json" <<'PY'
import json,os,sys
p=sys.argv[1]; s=json.load(open(p)) if os.path.exists(p) else {}
s["Onboarding/ClientEdit"]=True
os.makedirs(os.path.dirname(p),exist_ok=True); json.dump(s,open(p,"w"))
PY
fi
ID=$NB; [ "$WHICH" = pdf ] && ID=$PDF; [ "$WHICH" = broken ] && ID=$BAD; [ "$WHICH" = anchored ] && ID=$ANC; [ "$WHICH" = library ] && ID=; [ "$WHICH" = limited ] && ID=; [ "$WHICH" = locked ] && ID=; [ "$WHICH" = password ] && ID=$LOCK; [ "$WHICH" = imported ] && ID=; [ "$WHICH" = export ] && ID=export:$NB; [ "$WHICH" = limited-select ] && ID=select:$NB; [ "$WHICH" = templates ] && ID=$TPL; [ "$WHICH" = export-locked ] && ID=export:$LOCK; [ "$WHICH" = export-page ] && ID=view-export:$NB; [ "${WHICH%%-*}" = overview ] && ID=$WHICH:$TPL; [ "$WHICH" = images ] && ID=$IMG; [ "$WHICH" = settings ] && ID=settings; [ "$WHICH" = new-notebook ] && ID=new-notebook; [ "$WHICH" = check-sync ] && ID=check-sync; [ "$WHICH" = epub ] && ID=$EPUB; [ "${WHICH%%-*}" = convert ] && ID=convert:$NB; [ "$WHICH" = convert-overview ] && ID=convert-overview:$NB; case $WHICH in layers|select-all|text|zoom|window) ID=$WHICH:$NB;; images-select|images-place) ID=$WHICH:$IMG;; esac
[ "$WHICH" = load-errors ] && ID=; [ "$WHICH" = unsupported-open ] && ID=$FUT; [ "$WHICH" = missing-pdf-open ] && ID=$GONE
fault() { curl -sf -o /dev/null -X POST -H 'content-type: application/json' --data "$1" "$URL/bench/v1/convert/fault"; }
[ "$WHICH" = convert-wait ] && fault '{"delayMs": 20000}'
[ "$WHICH" = convert-error ] && fault '{"status": 408, "times": 3}'
# One socket per run: parallel runs that shared a fixed name raced for it, and the loser's
# client never drew a frame.
SOCK=wayland-rmdoc-$$
kwin_wayland --virtual --socket "$SOCK" --width 1300 --height 900 >"$W/kwin.log" 2>&1 &
KP=$!
trap 'kill $BP $KP 2>/dev/null; sleep 0.5; rm -rf "${W:?}"' EXIT
for i in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/$SOCK" ] && break; sleep 0.1; done
WAYLAND_DISPLAY=$SOCK RMCLIENT_OPEN_DOCUMENT=$ID RMCLIENT_SCREENSHOT=$OUT RMCLIENT_SCREENSHOT_AFTER=6 \
  timeout 60 bash -c "$(declare -f prof); W=$W RM=$RM URL=$URL prof a" 2>&1 | tail -5
echo "saved $OUT"
