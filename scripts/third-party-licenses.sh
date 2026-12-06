#!/usr/bin/env bash
# Writes THIRD-PARTY-LICENSES for a release of rmclient and rm_recover: the notices of
# everything built into the two binaries for one target, which scripts/package.sh ships in
# every package beside LICENSE (rmclient's own GPL-3.0-or-later), PDFIUM-LICENSE,
# OPENSSL-LICENSE (Windows and macOS) and NOTICE (the uuu scripts).
#
#   third-party-licenses.sh <repo> <out dir> [target triple]
#
# The target defaults to this machine's (rustc -vV). The file holds, in order: where rmclient's
# source is (https://github.com/<repo>), qtext (LGPL-3.0-only, a port of Qt 6.10.3) with its
# LGPL and Unicode texts, Qt's file-16.png, the two embedded fallback font licences, on Windows
# the Visual C++ runtime's terms, and every Rust crate linked in: `cargo tree` with normal
# edges and no proc-macros for the target, plus on macOS openssl-src (a build dependency whose
# static OpenSSL is linked in). Each crate's licence, copyright and notice files are read from
# its source in cargo's registry, folders of bundled C code included (libusb in libusb1-sys,
# libdatachannel and its deps in datachannel-sys) and a fonts folder's .txt files (the licences
# of egui's built-in fonts in epaint_default_fonts); identical texts are printed once with the
# crates that carry them. On macOS it also writes <out dir>/OPENSSL-LICENSE from openssl-src.
# Needs only what cargo already has (--offline), so run it after a build: build-release.sh
# does. Fails if a linked crate is in neither the registry nor this repo.
set -euo pipefail
[[ $# -ge 2 && $# -le 3 ]] || { sed -n '2,20p' "$0" >&2; exit 2; }
repo=$1 out=$2
here=$(cd "$(dirname "$0")/.." && pwd)
target=${3:-$(rustc -vV | sed -n 's/^host: //p')}
mkdir -p "$out"
out=$(cd "$out" && pwd)
py=python3
case $(uname -s) in
  # Windows' Python takes Windows paths (Git Bash's own pwd -W), and python3 can be the Store's
  # stub there.
  MINGW* | MSYS* | CYGWIN*) py=python here=$(cd "$here" && pwd -W) out=$(cd "$out" && pwd -W) ;;
esac
"$py" -I - "$repo" "$out" "$target" "$here" <<'PY'
import hashlib, json, os, re, subprocess, sys

repo, out, target, here = sys.argv[1:]
def cargo(*args):
    # UTF-8 everywhere: Windows' Python would decode with the ANSI code page (-I ignores
    # PYTHONUTF8), and metadata holds non-ASCII names.
    return subprocess.run(["cargo", *args, "--locked", "--offline"], cwd=here, check=True, capture_output=True, encoding="utf-8").stdout
version = re.search(r'^version = "(.*)"$', open(f"{here}/Cargo.toml", encoding="utf-8").read(), re.M).group(1)
meta = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", target))
pkgs = {(p["name"], p["version"]): p for p in meta["packages"]}

linked = set()
tree = cargo("tree", "-p", "rmclient", "-e", "normal,no-proc-macro", "--target", target, "--prefix", "none", "--format", "{p}")
for line in tree.splitlines():
    m = re.match(r"(\S+) v(\S+)( \((.*)\))?", line.strip())
    if not m:
        continue
    name, ver, path = m.group(1), m.group(2), m.group(4)
    if path and path != "*":
        continue  # rmclient and qtext, ours: below
    linked.add((name, ver))
if "apple-darwin" in target:
    linked |= {k for k in pkgs if k[0] == "openssl-src"}

NAMES = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)([-._].*)?$", re.I)
SKIP = {"tests", "test", "testdata", "examples", "benches", "fuzz", "contrib", "doc", "docs", ".git", "target"}

C_SOURCES = (".c", ".cc", ".cpp")

def read(p):
    return open(p, encoding="utf-8", errors="replace").read().strip("\n")

def header_comment(p):
    # The comments before the first code (PCRE2 puts a banner comment before its licence one).
    m = re.match(r"\s*((?:/\*.*?\*/\s*)+)", read(p), re.S)
    return m.group(1).strip() if m and "Copyright" in m.group(1) else None

def licence_files(d):
    """(path, text) of each licence file, plus, for a folder of bundled C code with no licence
    file in it or a parent below the crate root (pcre2-sys's PCRE2, whose upstream copy lacks
    its LICENCE), the copyright header of its first C file that has one."""
    found, cdirs = [], []
    for root, dirs, files in os.walk(d):
        dirs[:] = sorted(x for x in dirs if x.lower() not in SKIP)
        if root != d and any(f.endswith(C_SOURCES) for f in files):
            cdirs.append((root, sorted(f for f in files if f.endswith(C_SOURCES))))
        for f in sorted(files):
            fonts = os.path.basename(root).lower() == "fonts" and f.endswith(".txt")
            if fonts or NAMES.match(f) and not f.endswith((".rs", ".py", ".sh", ".in", ".cmake") + C_SOURCES + (".h",)):
                found.append(os.path.join(root, f))
    out = [(p, read(p)) for p in found]
    lic_dirs = {os.path.dirname(p) for p in found if os.path.dirname(p) != d}
    for cdir, cfiles in cdirs:
        if any(cdir == ld or cdir.startswith(ld + os.sep) for ld in lic_dirs):
            continue
        for f in cfiles:
            h = header_comment(os.path.join(cdir, f))
            if h:
                out.append((os.path.join(cdir, f) + " (copyright header; no licence file beside it)", h))
                break
    return out

rule = "=" * 78
sections = []
def section(title, body):
    sections.append(f"{rule}\n{title}\n{rule}\n\n{body.rstrip()}\n")

section(f"rmclient {version} ({target})", f"""rmclient and rm_recover are GPL-3.0-or-later; the licence text is LICENSE beside this file.
The complete source of this release is at https://github.com/{repo} (tag v{version}).
This file holds the notices of the third-party code built into them, generated by
client/scripts/third-party-licenses.sh from the crates the build linked.

reMarkable is a trademark of reMarkable AS. rmclient is an independent project, not affiliated
with or endorsed by reMarkable.""")

q = f"{here}/qtext/LICENSES"
section("qtext (client/qtext): LGPL-3.0-only", """qtext is a Rust port of parts of Qt 6.10.3's rich text layout, statically linked into rmclient.
Copyright (C) The Qt Company Ltd. and the other holders named in each file's header, modified:
ported to Rust. LGPL-3.0-only; its source is in client/qtext of the repository above, so it
can be changed and rmclient relinked against it. The LGPL-3.0 text follows. It builds on
GPL-3.0, whose text is LICENSE beside this file. Its Unicode property tables come from the
Unicode Character Database, under the Unicode licence after it.

""" + read(f"{q}/LGPL-3.0-only.txt") + "\n\n" + "-" * 78 + "\nUnicode-3.0\n" + "-" * 78 + "\n\n" + read(f"{q}/Unicode-3.0.txt"))

section("Qt: file-16.png (client/assets/qt)", read(f"{here}/assets/qt/README.md") + """

Qt 6.10.3 is LGPL-3.0-only (text above), Copyright (C) The Qt Company Ltd.""")

f = f"{here}/fonts/fallback"
section("Embedded fallback fonts (client/fonts/fallback)", """Liberation Serif, Sans and Mono 2.1.5 (SIL Open Font License 1.1) and DejaVu Sans 2.37
(Bitstream Vera licence) are built into rmclient as the EPUB layout's last-resort fonts.

""" + "-" * 78 + "\nLiberation fonts\n" + "-" * 78 + "\n\n" + read(f"{f}/LICENSE-Liberation") + "\n\n" + "-" * 78 + "\nDejaVu fonts\n" + "-" * 78 + "\n\n" + read(f"{f}/LICENSE-DejaVu"))

if "windows" in target:
    section("Microsoft Visual C++ runtime (Windows)", """vcruntime140.dll, vcruntime140_1.dll and msvcp140.dll are Microsoft's Visual C++ runtime,
copied from Visual Studio's redist folder. Visual Studio's licence lets an application ship
these files beside itself (its Distributable Code terms); they remain Microsoft's.
OpenSSL's DLLs are under OPENSSL-LICENSE beside this file.""")
if "apple-darwin" in target:
    section("OpenSSL (macOS)", "OpenSSL 3 is statically linked into rmclient on macOS (openssl-src). Its licence is\nOPENSSL-LICENSE beside this file, and is repeated with the crate below.")

# The crates, with their licence texts grouped.
rows, texts, missing = [], {}, []
for key in sorted(linked):
    p = pkgs.get(key)
    if p is None:
        sys.exit(f"{key[0]} {key[1]} is linked but not in cargo metadata")
    d = os.path.dirname(p["manifest_path"])
    lic = p.get("license") or ("see " + p["license_file"] if p.get("license_file") else "unspecified")
    rows.append(f"{p['name']} {p['version']}  {lic}" + (f"  {p['repository']}" if p.get("repository") else ""))
    files = licence_files(d)
    if not files:
        missing.append(f"{p['name']} {p['version']} ({lic})")
    for path, t in files:
        if not t.strip():
            continue
        h = hashlib.sha256(t.encode()).hexdigest()
        texts.setdefault(h, [t, []])[1].append(f"{p['name']} {p['version']}: {os.path.relpath(path, d)}")

body = "Every crate built into the binaries for this target, with its declared licence:\n\n" + "\n".join(rows)
if missing:
    body += ("\n\nThese crates ship no licence file in their published source; the standard text of the\n"
             "licence they declare applies (the MIT and Apache-2.0 texts are among those below):\n\n" + "\n".join(missing))
section(f"Rust crates ({len(rows)})", body)
for t, who in sorted(texts.values(), key=lambda v: v[1][0]):
    sections.append("-" * 78 + "\n" + "\n".join(who) + "\n" + "-" * 78 + "\n\n" + t + "\n")

text = "\n".join(sections)
home = os.path.expanduser("~")
assert here not in text and home not in text, "a local path leaked into the notices"
open(os.path.join(out, "THIRD-PARTY-LICENSES"), "w", encoding="utf-8").write(text)
print(f"wrote {out}/THIRD-PARTY-LICENSES ({len(rows)} crates, {len(texts)} distinct texts, {len(text)} bytes)")
if "apple-darwin" in target:
    ossl = [pkgs[k] for k in linked if k[0] == "openssl-src"]
    if not ossl:
        sys.exit("macOS target but no openssl-src in the lock file")
    lic = os.path.join(os.path.dirname(ossl[0]["manifest_path"]), "openssl", "LICENSE.txt")
    open(os.path.join(out, "OPENSSL-LICENSE"), "w", encoding="utf-8").write(read(lic) + "\n")
    print(f"wrote {out}/OPENSSL-LICENSE")
PY
