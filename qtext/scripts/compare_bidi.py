"""Helper for compare-bidi.sh.

  cases <ucd dir> <out.hex> <expect.json>
      Writes the test strings as hex UTF-16 lines (each once): every string of Unicode 17.0.0
      BidiCharacterTest.txt, every class sequence of BidiTest.txt spelled with one character per
      class, prose (Hebrew, Arabic, LRM/RLM, embeddings, overrides, isolates, numbers, mirrored
      brackets), and seeded random strings that reach the overflow paths (embedding depth 125,
      isolate stack 128, bracket stack 63). expect.json keeps the files' expected levels and
      order per string and base level, for the Qt-against-Unicode tally.
  diff <work dir>
      Compares qt-<dir>.json (the oracle) with ours-<dir>.jsonl (examples/bidi_items) for ltr and
      rtl: items (position, level, script, flags), hasBidi and visual order must be identical.
      Exits nonzero if any string differs or the port refuses one other than for emoji (the
      segmenter is not ported; those are counted and listed). Also counts, for information,
      how often Qt's levels and order differ from the Unicode files' expectations.
"""
import collections, json, random, sys

# One character per bidi class for BidiTest.txt (all BMP, none of them mirrored).
CLASS_CHAR = {
    "L": 0x0061, "R": 0x05D0, "AL": 0x0627, "EN": 0x0030, "ES": 0x002B, "ET": 0x0023,
    "AN": 0x0660, "CS": 0x002C, "NSM": 0x0300, "BN": 0x00AD, "B": 0x2029, "S": 0x0009,
    "WS": 0x0020, "ON": 0x0021, "LRE": 0x202A, "LRO": 0x202D, "RLE": 0x202B, "RLO": 0x202E,
    "PDF": 0x202C, "LRI": 0x2066, "RLI": 0x2067, "FSI": 0x2068, "PDI": 0x2069,
}

PROSE = [
    "Plain English with nothing to reorder.",
    "He said שלום עולם and left.",
    "שלום עולם, hello world (בסוגריים) 2024.",
    "مرحبا بالعالم 123 ١٢٣ [نص] {x}.",
    "The price is ש״ח 1,234.56 or $99 (בערך).",
    "Arabic numbers العدد ٣٤٫٥ and 3.14% here.",
    "LRM‎ and RLM‏ in the middle‏.",
    "a‏b‎c 12‏34 (x‏) [y‎]",
    "‪LRE run to the end",
    "start ‫RLE אב abc‬ end",
    "start ‮RLO override abc‬ end, ‭LRO אבג‬ done",
    "isolates ⁦LRI abc⁩ ⁧RLI אב (c)⁩ ⁨FSI גד⁩ ⁨first strong a⁩",
    "unmatched ⁧isolate and ⁩stray PDI and ‬stray PDF",
    "brackets (a [b {c} d] e) א(ב[ג]ד)ה 〈x〉 〈y〉",
    "nested ‫‪‫‪deep‬‬‬‬ back",
    "numbers 1/2 3-4 5+6 #7 8° א 1/2 3-4 5+6 #7 ا 1/2 ١/٢",
    "line separator א ב and para graph ג",
    "tabs\tא\t1\tb",
    "א́בְ combining marks à",
    "Cypriot \U00010800\U00010801 alone, then \U00010802 א with Hebrew",
    "soft­hyphen א­ב zw​sp ‍‌",
    "mirrored «‹quotes›» ‘“א”’ <ב> ≤ג≥",
    "اللغة العربية: \"quoted\" ۱۲۳ ۴.",
    "ܐܒ Syriac, ߊߋ N'Ko, ࡀ Mandaic, ࠀ Samaritan",
    "א 12.34 ב 12,34 ג -12 ד 12% ה +12",
    "x ⁧א ⁦b⁩ ב⁩ y",
    "⁧⁧⁧deep isolates⁩⁩⁩ ⁩⁩",
    "end with neutrals א ...  ",
    " א  ",
    "‏",
    "‎",
    "1",
    "(",
]


def utf16(cps):
    out = []
    for cp in cps:
        if cp > 0xFFFF:
            cp -= 0x10000
            out += [0xD800 + (cp >> 10), 0xDC00 + (cp & 0x3FF)]
        else:
            out.append(cp)
    return out


def random_strings(n, seed=17):
    """Seeded strings over every class, with surrogates, brackets and long control runs."""
    rnd = random.Random(seed)
    pool = list(CLASS_CHAR.values()) + [
        0x28, 0x29, 0x5B, 0x5D, 0x7B, 0x7D, 0x2329, 0x232A, 0x3008, 0x3009, 0x200E, 0x200F,
        0x10800, 0x1E900, 0xD800, 0xDC00, 0x0661, 0x06F1, 0x2028, 0x000A, 0x0085,
        0x05B0, 0x0301, 0x00A0, 0x0062, 0x05D1, 0x0628,
    ]
    explicit = [0x202A, 0x202B, 0x202D, 0x202E, 0x2066, 0x2067, 0x2068]
    out = []
    for k in range(n):
        if k % 10 == 0:
            # Deep: more embeddings, isolates or brackets than Qt's stacks hold.
            opener = rnd.choice(explicit + [0x28])
            depth = rnd.randint(60, 140)
            s = [opener if rnd.random() < 0.8 else rnd.choice(pool) for _ in range(depth)]
            s += [rnd.choice(pool) for _ in range(rnd.randint(1, 20))]
            closer = {0x28: 0x29}.get(opener, 0x2069 if opener >= 0x2066 else 0x202C)
            s += [closer] * rnd.randint(0, depth)
        else:
            s = [rnd.choice(pool) for _ in range(rnd.randint(1, 40))]
        out.append(s)
    return out


def cases(ucd, hexout, expout):
    strings = {}  # utf16 tuple -> index
    expect = collections.defaultdict(list)  # index -> [[source, base, levels, order]]

    def add(units):
        return strings.setdefault(tuple(units), len(strings))

    for line in open(f"{ucd}/BidiCharacterTest.txt", encoding="utf-8"):
        if not line.strip() or line.startswith("#"):
            continue
        f = line.rstrip("\n").split(";")
        cps = [int(x, 16) for x in f[0].split()]
        i = add(utf16(cps))
        levels = [None if x == "x" else int(x) for x in f[3].split()]
        order = [int(x) for x in f[4].split()]
        expect[i].append(["BidiCharacterTest", int(f[2]), levels, order, len(cps)])

    levels = order = None
    for line in open(f"{ucd}/BidiTest.txt", encoding="utf-8"):
        line = line.rstrip("\n")
        if not line or line.startswith("#"):
            continue
        if line.startswith("@Levels:"):
            levels = [None if x == "x" else int(x) for x in line.split(":", 1)[1].split()]
            continue
        if line.startswith("@Reorder:"):
            order = [int(x) for x in line.split(":", 1)[1].split()]
            continue
        classes, bits = line.split(";")
        cps = [CLASS_CHAR[c] for c in classes.split()]
        i = add(utf16(cps))
        bits = int(bits)
        for base, bit in ((0, 2), (1, 4)):  # 1 is auto, which the port never needs
            if bits & bit:
                expect[i].append(["BidiTest", base, levels, order, len(cps)])

    for s in PROSE:
        add(utf16([ord(c) for c in s]))
    for s in random_strings(5000):
        add(utf16(s))

    ordered = sorted(strings.items(), key=lambda kv: kv[1])
    with open(hexout, "w") as f:
        for units, _ in ordered:
            f.write(" ".join("%04x" % u for u in units) + "\n")
    json.dump({"count": len(ordered), "expect": expect}, open(expout, "w"))
    print(f"{len(ordered)} strings ({sum(len(v) for v in expect.values())} Unicode test expectations)")


def load_qt(path):
    out = []
    for p in sorted(path):
        out += json.load(open(p))["strings"]
    return out


def qt_char_levels_and_order(units, items, order, ncp):
    """Per code point level and visual order of code points, from Qt's items."""
    n = len(units)
    ends = [it[0] for it in items[1:]] + [n]
    unit_level = [0] * n
    for (pos, lvl, _, _), end in zip(items, ends):
        for k in range(pos, end):
            unit_level[k] = lvl
    cp_of_unit, starts = [], []
    k = 0
    while k < n:
        starts.append(k)
        two = 0xD800 <= units[k] < 0xDC00 and k + 1 < n and 0xDC00 <= units[k + 1] < 0xE000
        cp_of_unit += [len(starts) - 1] * (2 if two else 1)
        k += 2 if two else 1
    assert len(starts) == ncp, (len(starts), ncp)
    levels = [unit_level[s] for s in starts]
    seq = []
    for idx in order:
        pos, lvl = items[idx][0], items[idx][1]
        rng = list(range(pos, ends[idx]))
        if lvl % 2:
            rng.reverse()
        for u in rng:
            cp = cp_of_unit[u]
            if not seq or seq[-1] != cp:
                seq.append(cp)
    return levels, seq


def diff(work):
    units = [[int(h, 16) for h in l.split()] for l in open(f"{work}/cases.hex")]
    exp = json.load(open(f"{work}/expect.json"))["expect"]
    rc = 0
    qt_by_dir = {}
    for d in ("ltr", "rtl"):
        import glob
        qt = load_qt(glob.glob(f"{work}/qt-{d}-*.json"))
        ours = [json.loads(l) for l in open(f"{work}/ours-{d}.jsonl")]
        assert len(qt) == len(units) == len(ours), (len(qt), len(units), len(ours))
        qt_by_dir[d] = qt
        bad, refused, shown = 0, collections.Counter(), 0
        for i, (q, o) in enumerate(zip(qt, ours)):
            if "unsupported" in o:
                refused[o["unsupported"].split("(")[0]] += 1
                continue
            if q != o:
                bad += 1
                if shown < 8:
                    shown += 1
                    print(f"{d} string {i}: {' '.join('%04x' % u for u in units[i])}\n  qt   {q}\n  port {o}")
        print(f"{d}: {len(qt)} strings, {bad} differ, port refuses {sum(refused.values())} {dict(refused)}")
        if bad or any(k != "Emoji" for k in refused):
            rc = 1

    # Qt against the Unicode files, for the record (not a failure).
    tally = collections.Counter()
    for i, entries in exp.items():
        i = int(i)
        for source, base, levels, order, ncp in entries:
            q = qt_by_dir["rtl" if base else "ltr"][i]
            ql, qo = qt_char_levels_and_order(units[i], q["items"], q["order"], ncp)
            keep = [k for k in range(ncp) if levels[k] is not None]
            lv_ok = all(ql[k] == levels[k] for k in keep)
            qo = [k for k in qo if levels[k] is not None]
            tally[(source, "cases")] += 1
            if not lv_ok:
                tally[(source, "levels differ")] += 1
            elif qo != order:
                tally[(source, "order differs")] += 1
    for source in ("BidiCharacterTest", "BidiTest"):
        n = tally[(source, "cases")]
        print(f"Qt vs {source}.txt: {n} cases, levels differ {tally[(source, 'levels differ')]}, "
              f"levels match but order differs {tally[(source, 'order differs')]}")
    sys.exit(rc)


if __name__ == "__main__":
    {"cases": lambda: cases(*sys.argv[2:5]), "diff": lambda: diff(sys.argv[2])}[sys.argv[1]]()
