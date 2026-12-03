#!/usr/bin/env python3
"""Copy the five uuu scripts rm_recover.exe embeds into a folder the Linux rm_recover reads.

They are reMarkable's, so the repo does not carry them; this reads them out of
../extracted/<version>/app/rm_recover.exe (../scripts/extract.sh) by the addresses and sizes
in docs/app/recovery-flash.md section 7, and checks each SHA-256 against the table the tool
also checks (src/recover/store.rs SCRIPTS).

Usage: extract-uuu-scripts.py [out dir ...]
Default out dirs: target/debug/uuu-scripts and target/release/uuu-scripts (beside the
binaries, where rm_recover looks; RM_RECOVER_SCRIPTS overrides). Idempotent. Undo: delete them.
"""
import glob
import hashlib
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
CLIENT = os.path.dirname(HERE)

# name, content VA, size, SHA-256 (rm_recover 1.14.1, rust-embed table 0x140621740)
SCRIPTS = [
    ("flash-all-sdps.uuu", 0x140620FA2, 608, "70745c2283f72bad54e748f6eff7310ce887f866d447c1ebe629a4e9a2ba62d5"),
    ("flash-all.uuu", 0x14062120F, 522, "191ae51d2cac2e0cb356da7f2bbf18664809bece7f80779210e6e073036f3afd"),
    ("flash-imxbootx-fb.uuu", 0x14062142E, 232, "3e48dba5dcebe4a666f11843f0a1d0b46a8007b931e95a552819683fc899b9e6"),
    ("flash-rm2.uuu", 0x140621523, 248, "91b2d6770c11bcd8123ec29c5eea87e17c9a767c3ae1f567e4f212de2e3b9d3f"),
    ("flash-rootfs.uuu", 0x14062162B, 262, "564cce0135149956544377bfe8ab2933f6adce3104e7d6aede6d23df242fe4ba"),
]


def sections(b):
    pe = struct.unpack_from("<I", b, 0x3C)[0]
    n = struct.unpack_from("<H", b, pe + 6)[0]
    opt = struct.unpack_from("<H", b, pe + 20)[0]
    base = struct.unpack_from("<Q", b, pe + 24 + 24)[0]
    out = []
    for i in range(n):
        va, size, ptr = struct.unpack_from("<III", b, pe + 24 + opt + 40 * i + 12)
        out.append((base + va, size, ptr))
    return out


def read_va(b, secs, va, n):
    for start, size, ptr in secs:
        if start <= va and va + n <= start + size:
            return b[ptr + va - start: ptr + va - start + n]
    raise SystemExit(f"VA {va:#x} not in any section")


def main():
    exes = sorted(glob.glob(os.path.join(CLIENT, "..", "extracted", "*", "app", "rm_recover.exe")))
    if not exes:
        raise SystemExit("no rm_recover.exe; run ../scripts/extract.sh first")
    exe = exes[-1]
    b = open(exe, "rb").read()
    secs = sections(b)
    outs = sys.argv[1:] or [os.path.join(CLIENT, "target", p, "uuu-scripts") for p in ("debug", "release")]
    for name, va, n, want in SCRIPTS:
        data = read_va(b, secs, va, n)
        got = hashlib.sha256(data).hexdigest()
        if got != want:
            raise SystemExit(f"{name}: SHA-256 {got}, expected {want} ({exe} is another build?)")
        for o in outs:
            os.makedirs(o, exist_ok=True)
            with open(os.path.join(o, name), "wb") as f:
                f.write(data)
    print(f"wrote {len(SCRIPTS)} scripts from {exe} to {', '.join(outs)}")


if __name__ == "__main__":
    main()
