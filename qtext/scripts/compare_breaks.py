"""Helper for compare-breaks.sh: `cases <crate dir> <out.hex>` writes the test strings as hex
UTF-16 lines; `diff <qt.json> <ours.jsonl> <qt source dir>` compares the two outputs."""
import collections, json, re, sys

EXTRA = [
    "It was the best of times, it was the worst of times.",
    "“Hello,” she said—quietly… (really?) $1,000.50 well-known 3.14 -5 e.g. U.S.A.",
    "Tab\tafter nbsp soft­hyphen co‑op",
    "一二。「三」",
    "한국어 텍스트 ㄱㅏ",
    "line sep\nnl\r\ncrlf",
]


def hexline(s):
    return " ".join("%04x" % u for u in memoryview(s.encode("utf-16-le", "surrogatepass")).cast("H"))


def cases(crate, out):
    lines = []
    for f in ("LineBreakTest.txt", "GraphemeBreakTest.txt"):
        for line in open(f"{crate}/tests/data/{f}", encoding="utf-8"):
            if line.startswith("#") or not line.strip():
                continue
            cps = [int(x, 16) for x in line.split("#")[0].split() if x not in ("÷", "×")]
            lines.append(hexline("".join(map(chr, cps))))
    lines += [hexline(s) for s in EXTRA]
    open(out, "w").write("\n".join(lines) + "\n")


def tailored_scripts(qt):
    src = open(f"{qt}/qtbase/src/corelib/text/qunicodetools.cpp").read()
    seg = src[src.index("static CharAttributeFunction charAttributeFunction"):]
    seg = seg[: seg.index("\n}\n")]
    tailored, cur = set(), []
    for line in seg.split("\n"):
        m = re.search(r"case QChar::Script_(\w+):", line)
        if m:
            cur.append(m.group(1))
        elif "return" in line:
            if "nullptr" not in line:
                tailored.update(cur)
            cur = []
    hdr = open(f"{qt}/qtbase/src/corelib/text/qchar.h").read()
    enum = hdr[hdr.index("enum Script"):]
    enum = enum[enum.index("{") + 1 : enum.index("}")]
    order = [re.sub(r"\s*=.*", "", x.strip()) for x in enum.split(",")]
    order = [x for x in order if x.startswith("Script_")]
    return {order.index("Script_" + t) for t in tailored}


def diff(qt_json, ours_jsonl, qt):
    qts = json.load(open(qt_json))["strings"]
    ours = [json.loads(l) for l in open(ours_jsonl)]
    assert len(qts) == len(ours), (len(qts), len(ours))
    tid = tailored_scripts(qt)
    bad, other = collections.Counter(), []
    for i, (q, o) in enumerate(zip(qts, ours)):
        sdiff = [list(x) for x in q["scripts"]] != o["scripts"]
        if not sdiff and q["attributes"] == o["attributes"]:
            continue
        where = "tailored" if any(s in tid for _, s in q["scripts"]) else "OTHER"
        bad[("scripts " if sdiff else "attributes ") + where] += 1
        if where == "OTHER":
            other.append((i, q, o))
    print(f"{len(qts)} strings, {sum(bad.values())} differ: {dict(bad)}")
    for i, q, o in other[:10]:
        print(i, [hex(c) for c in q["utf16"]], "\n  qt  ", q["attributes"], q["scripts"], "\n  port", o["attributes"], o["scripts"])
    sys.exit(1 if other else 0)


if __name__ == "__main__":
    {"cases": lambda: cases(sys.argv[2], sys.argv[3]), "diff": lambda: diff(*sys.argv[2:5])}[sys.argv[1]]()
