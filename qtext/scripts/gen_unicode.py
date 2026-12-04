#!/usr/bin/env python3
"""Extract Qt's Unicode property tables into data/ (little-endian binary).

    python3 -I scripts/gen_unicode.py <qtbase>/src/corelib/text/qunicodetables.cpp

Writes data/props_trie.bin (u16 per entry, uc_property_trie as Qt has it) and data/props.bin
(i16 per field, 18 fields per row: uc_properties in Qt's Properties field order), data/case.bin
(caseConversions: per caseIndex, LowerCase, UpperCase, TitleCase and CaseFold as an i16 holding
diff * 2 + special) and data/special_case.bin (specialCaseMap, u16). Qt generated
these from the Unicode 17.0 UCD (Unicode-3.0 license, LICENSES/Unicode-3.0.txt). Idempotent:
the same input gives the same bytes.
"""
import re, struct, sys, pathlib

src = open(sys.argv[1], encoding="utf-8").read()
src = re.sub(r"//[^\n]*", "", src)
out = pathlib.Path(__file__).resolve().parent.parent / "data"

def body(name):
    s = src[src.index(name + "[] = {"):]
    return s[s.index("{") + 1:s.index("\n};")]

trie = [int(x) for x in re.findall(r"\b\d+\b", body("uc_property_trie"))]
rows = [[int(v) for v in r.split(",")] for r in re.findall(r"\{([^{}]*)\}", body("uc_properties"))]
assert all(len(r) == 18 for r in rows), "Properties has 18 initialisers"
(out / "props_trie.bin").write_bytes(struct.pack(f"<{len(trie)}H", *trie))
(out / "props.bin").write_bytes(b"".join(struct.pack("<18h", *r) for r in rows))
cases = [(int(a), int(b)) for a, b in re.findall(r"\{\s*(\d)\s*,\s*(-?\d+)\s*\}", body("caseConversions"))]
assert len(cases) % 4 == 0, "four cases per caseIndex"
(out / "case.bin").write_bytes(b"".join(struct.pack("<h", d * 2 + sp) for sp, d in cases))
special = [int(x, 16) for x in re.findall(r"0x[0-9a-fA-F]+", body("specialCaseMap"))]
(out / "special_case.bin").write_bytes(struct.pack(f"<{len(special)}H", *special))
print(f"{len(trie)} trie entries, {len(rows)} property rows, {len(cases) // 4} case rows, {len(special)} special case units")
