"""Helper for compare-xml.sh: `cases <out.hex> [mutations]` writes the corpus, one document per
line in hex: the hand-written cases below, then seeded random byte mutations of them;
`supported <cases.hex> <ours.jsonl> <out.hex>` keeps the documents this port did not return as
Unsupported (the oracle aborts on any name that reaches ICU, which Wine lacks);
`diff <qt.jsonl> <ours.jsonl> <cases.hex>` compares the two outputs field by field."""
import json, random, sys

SEED = 20261203

CHAPTER = """<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="en" lang="en">
<head>
  <title>Chapter 1 &#8211; Loomings</title>
  <link rel="stylesheet" type="text/css" href="../Styles/style.css"/>
  <meta charset="utf-8" />
</head>
<body epub:type="bodymatter">
  <section epub:type="chapter" id="ch1">
    <h1 class="title"><span class="num">1</span> Loomings</h1>
    <p>Call me Ishmael. Some years ago&#x2014;never mind how long precisely&#8212;having little
    or no money in my purse, &amp; nothing particular to interest me on shore, I thought I would
    sail about a little and see the watery part of the world.</p>
    <p class="noindent">It is a way I have of driving off the spleen &lt;and&gt; regulating the
    circulation.<a href="#fn1" epub:type="noteref" id="r1"><sup>1</sup></a></p>
    <div class="img"><img src="../Images/whale.jpg" alt="A &quot;whale&quot;" width="600"/></div>
    <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" version="1.1" viewBox="0 0 600 800">
      <image width="600" height="800" xlink:href="../Images/cover.jpg"/>
    </svg>
    <x-skip><p>dropped <b>bold</b></p><x-skip/></x-skip>
    <x-div class="was-span" style="color:red">kept as div</x-div>
    <aside epub:type="footnote" id="fn1"><p>1. A footnote.</p></aside>
    <!-- a comment -->
    <?page 12?>
    <pre xml:space="preserve">  code
\tline</pre>
  </section>
</body>
</html>
"""

TEXT_CASES = [
    "<a/>",
    "<a></a>",
    "<a>text</a>",
    "<a><![CDATA[x < y && ]] > ]]></a>",
    "<a><![CDATA[]]><![CDATA[a]]]]><![CDATA[>b]]></a>",
    "<a>x ]]> y</a>",
    "<a>x ]] > y ]]</a>",
    "<a><!-- c --><!----><!-- - --></a>",
    "<a><!-- a -- b --></a>",
    "<a><?pi data?><?pi?><?pi  spaced  ?></a>",
    "<a><?xml bad?></a>",
    "<?xml version='1.0'?><?XmL x?><a/>",
    "<a><?1pi x?></a>",
    '<a b="1" c=\'2\' d="&lt;&amp;&gt;&quot;&apos;" e="tab\there" f="nl\nhere" g="cr\rhere"/>',
    '<a b="1" b="2"/>',
    '<a p:b="1" q:b="2" p:b="3"/>',
    '<a b="<"/>',
    '<a b=1/>',
    '<a b="&#9;&#10;&#13;&#32;"/>',
    "<a>&#65;&#x41;&#x0x41;</a>",
    "<a>&#0;</a>",
    "<a>&#xD800;</a>",
    "<a>&#x110000;</a>",
    "<a>&#x1F600;&#128512;</a>",
    "<a>&#xFFFE;</a>",
    "<a>&# 65;</a>",
    "<a>&#-1;</a>",
    "<a>&#4294967361;</a>",
    "<a>&lt;&gt;&amp;&apos;&quot;</a>",
    "<a>&nbsp;</a>",
    "<a>&undeclared; text</a>",
    '<a b="&undeclared;"/>',
    "<!DOCTYPE a><a>&undeclared;</a>",
    '<!DOCTYPE a SYSTEM "a.dtd"><a>&undeclared;</a>',
    '<!DOCTYPE a PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd"><a>&nbsp;x</a>',
    '<!DOCTYPE a PUBLIC "bad\\"id" "x.dtd"><a/>',
    "<!DOCTYPE a PUBLIC 'a{b' 'x.dtd'><a/>",
    '<?xml version="1.0" standalone="yes"?><!DOCTYPE a SYSTEM "a.dtd"><a>&undeclared;</a>',
    '<!DOCTYPE a [<!ENTITY e "entity &amp; text">]><a>&e;&e;</a>',
    '<!DOCTYPE a [<!ENTITY e "<b>bold</b>">]><a>&e;</a>',
    '<!DOCTYPE a [<!ENTITY e "<b>unclosed">]><a>&e;</a>',
    '<!DOCTYPE a [<!ENTITY e "&e;">]><a>&e;</a>',
    '<!DOCTYPE a [<!ENTITY e1 "&e2;"><!ENTITY e2 "&e1;">]><a>&e1;</a>',
    '<!DOCTYPE a [<!ENTITY e "v"><!ENTITY e "w">]><a>&e;</a>',
    '<!DOCTYPE a [<!ENTITY e "x\ny">]><a b="&e;">&e;</a>',
    '<!DOCTYPE a [<!ENTITY ext SYSTEM "ext.xml">]><a>&ext;</a>',
    '<!DOCTYPE a [<!ENTITY ext SYSTEM "ext.xml">]><a b="&ext;"/>',
    '<!DOCTYPE a [<!ENTITY un SYSTEM "u.gif" NDATA gif><!NOTATION gif SYSTEM "image/gif">]><a>&un;</a>',
    '<!DOCTYPE a [<!ENTITY % p "<!ENTITY q \'Q\'>"> %p; ]><a>&q;</a>',
    '<!DOCTYPE a [ %undeclared; ]><a/>',
    '<!DOCTYPE a [<!ENTITY % ext SYSTEM "x.ent"> %ext; ]><a>&whatever;</a>',
    '<!DOCTYPE a [<!ELEMENT a (#PCDATA|b)*><!ELEMENT b EMPTY><!ATTLIST a x CDATA "dx" y NMTOKEN "  n1  " z (p|q) #IMPLIED w CDATA #FIXED "fw">]><a/>',
    '<!DOCTYPE a [<!ATTLIST a y NMTOKENS #IMPLIED>]><a y="  t1   t2  "/>',
    '<!DOCTYPE a [<!ATTLIST a x CDATA "d" x CDATA "e">]><a/>',
    '<!DOCTYPE a [<!ATTLIST a xmlns:p CDATA "urn:p">]><p:a/>',
    '<!DOCTYPE a [<!ELEMENT a ANY><!ELEMENT b (c,(d|e)+,f?)>]><a/>',
    '<!DOCTYPE a [<!-- c --><?pi x?>]><a/>',
    '<!DOCTYPE a><!DOCTYPE b><a/>',
    "<a/><!DOCTYPE a>",
    "<a/><b/>",
    "<a/>text",
    "<a/><!-- after --><?pi after?>  ",
    "text<a/>",
    "  <a/>",
    "",
    "<",
    "<a",
    "<a/",
    "<a>",
    "<a><b></a>",
    "<a></b>",
    "<a><b>",
    "<a b='1",
    "<a><!-- unterminated",
    "<a><![CDATA[unterminated",
    "<a><?pi unterminated",
    "</a>",
    "<a>\r\n\r\rx\n\r</a>",
    "<a>x\r",
    "<a\r\nb='1'\r/>",
    "<1a/>",
    "<a:b:c/>",
    "<:a/>",
    "<a: b='1'/>",
    "<p:a xmlns:p='urn:p' p:x='1' xml:lang='en' xlink:href='h' epub:type='t' xmlns='urn:d'/>",
    "<xml:a xml:b='1'/>",
    "<a xmlns:xml='urn:wrong'/>",
    "<x-skip/>",
    "<a><x-skip>t<x-skip>u</x-skip><c/></x-skip>after</a>",
    "<a><x-skip>unclosed</a>",
    "<a><x-div/><x-div b='1&amp;'>t</x-div><p:x-div xml:lang='en'/></a>",
    "<?xml version='1.1'?><a/>",
    "<?xml version='1 .0'?><a/>",
    "<?xml version='1.0' encoding='8bit'?><a/>",
    "<?xml version='1.0' standalone='maybe'?><a/>",
    "<?xml version='1.0' standalone='yes' encoding='UTF-8'?><a/>",
    "<?xml version='1.0' foo='bar'?><a/>",
    "<?xml encoding='UTF-8'?><a/>",
    "<?xml version='1.0'?>",
    "<?xml version='1.0'",
    "<?xml  version = '1.0'  encoding = 'utf-8' ?><a/>",
    "<?xml version='1.0' encoding='bogus-enc'?><a>x</a>",
    "<?xml version='1.0' encoding='Locale'?><a/>",
    "<?xml version='1.0' encoding='utf_8'?><a>é</a>",
    "<?xml version='1.0' encoding='UTF-16'?><a/>",
    "<a>é€\U0001F600 ​﻿</a>",
    "<a b='\U0001F600'>\U0001F600</a>",
    "<élève à='1'/>",
    "<à/>",
    "<ก/>",
    "<a>\x01</a>",
    "<a>\x0b\x0c</a>",
    "<a b='\x01'/>",
]


def enc(s):
    return s.encode("utf-8", "surrogatepass")


def big(n, filler):
    """A document of at least n bytes of filler text inside <a>."""
    head = b"<?xml version='1.0'?><a>"
    body = (filler * (n // len(filler) + 1))[:n]
    return head + body + b"</a>"


def straddle(offset, seq, head=b"<a>", tail=b"</a>"):
    """seq starting at byte offset in the document."""
    pad = offset - len(head)
    return head + b"x" * pad + seq + b"y" * 10 + tail


def utf16(s, bo, bom=True):
    b = s.encode("utf-16-le" if bo == "le" else "utf-16-be", "surrogatepass")
    return ((b"\xff\xfe" if bo == "le" else b"\xfe\xff") if bom else b"") + b


def byte_cases():
    out = [enc(s) for s in TEXT_CASES]
    out.append(enc(CHAPTER))
    out.append(enc(CHAPTER.replace("\n", "\r\n")))
    # encodings
    out.append(b"\xef\xbb\xbf<a>bom \xc3\xa9</a>")
    out.append(b"\xef\xbb\xbf<?xml version='1.0' encoding='UTF-8'?><a/>")
    out.append(utf16("<?xml version='1.0' encoding='UTF-16'?><a b='é'>€\U0001F600</a>", "le"))
    out.append(utf16("<?xml version='1.0' encoding='UTF-16'?><a>€\U0001F600</a>", "be"))
    out.append(utf16("<a>no bom</a>", "le", bom=False))
    out.append(utf16("<a>no bom</a>", "be", bom=False))
    out.append(utf16("<a>lone \ud800 surrogate</a>", "le"))
    out.append(utf16("<?xml version='1.0' encoding='UTF-8'?><a/>", "le"))
    out.append(b"\xff\xfe\x00\x00" + "<a>\U0001F600</a>".encode("utf-32-le"))
    out.append(b"\x00\x00\xfe\xff" + "<a>32be</a>".encode("utf-32-be"))
    out.append("<a>no bom 32</a>".encode("utf-32-le"))
    out.append(b"\xff\xfe\x00\x00<\x00\x00\x00\x00\x00\x11\x00>\x00\x00\x00")
    out.append(b"<?xml version='1.0' encoding='iso-8859-1'?><a b='\xe9'>caf\xe9 \xa0\xff</a>")
    out.append(b"<?xml version='1.0' encoding='ISO_8859-1'?><a>\x80\x9f</a>")
    out.append(b"<?xml version='1.0' encoding='latin1'?><a>\xe9</a>")
    out.append(b"<?xml version='1.0' encoding='windows-1252'?><a b='\x93q\x94'>\x80 \x85 \x96 \x81 \x8d \x9f</a>")
    out.append(b"<?xml version='1.0' encoding='cp1252'?><a>\x80</a>")
    out.append(b"<?xml version='1.0' encoding='iso-8859-15'?><a>\xa4 \xbd</a>")
    out.append(b"<?xml version='1.0' encoding='iso-8859-2'?><a>\xb1\xe6</a>")
    out.append(b"<?xml version='1.0' encoding='windows-1251'?><a>\xcf\xf0\xe8</a>")
    out.append(b"<?xml version='1.0' encoding='us-ascii'?><a>\xe9</a>")
    out.append(b"<?xml version='1.0' encoding='bogus'?><a>\xe9</a>")
    out.append(b"<?xml version='1.0' encoding='UTF-8'?><a>caf\xe9</a>")
    out.append(b"<?xml version='1.0' encoding='iso-8859-1'?><a>\xc3\xa9</a>")
    # invalid UTF-8
    out.append(b"<a>bad \xff byte</a>")
    out.append(b"<a>bad \xc3 lead</a>")
    out.append(b"<a>overlong \xc0\xaf</a>")
    out.append(b"<a>surrogate \xed\xa0\x80</a>")
    out.append(b"<a>truncated \xe2\x82</a>")
    out.append(b"<a b='\xfe'/>")
    out.append(b"<?xml version='1.0'?><a>bad \xff after decl</a>")
    out.append(b"<a>\xf4\x90\x80\x80 above max</a>")
    out.append(b"<a>\xef\xbf\xbe</a>")
    # short documents
    out += [b"", b"<", b"<a", b"<a/", b"\xef\xbb\xbf", b"\xef\xbb\xbf<", b"\xff\xfe", b"\xff\xfe<\x00"]
    # across the 8192-byte read
    out.append(big(9000, b"lorem ipsum "))
    out.append(big(20000, b"<b c='d'>e &amp; f</b>\n"))
    out.append(big(17000, "é€\U0001F600 ".encode()))
    for off in range(8186, 8194):
        out.append(straddle(off, "€".encode()))
    for off in (8189, 8190, 8191, 8192):
        out.append(straddle(off, "\U0001F600".encode()))
    out.append(straddle(8191, b"\xc3"))  # a lead byte at the end of the first read
    out.append(straddle(8191, b"\xe2\xff"))  # bad continuation at the start of the second
    out.append(straddle(8192, b"\xff"))
    out.append(straddle(9000, b"\xff"))
    out.append(straddle(8200, b"\xff", head=b"<?xml version='1.0' encoding='UTF-8'?><a>"))
    out.append(straddle(8191, b"\r\n"))
    out.append(straddle(8190, b"&amp;"))
    out.append(straddle(8190, b"]]>"))
    out.append(straddle(8190, b"</a><b>"))
    # an encoding declaration whose re-decode shifts the first chunk
    out.append(b"<?xml version='1.0' encoding='iso-8859-1'?><a>" + b"\xe9" * 9000 + b"</a>")
    out.append(b"<?xml version='1.0' encoding='utf-8'?><a>" + "é".encode() * 5000 + b"</a>")
    out.append(b"<?xml version='1.0' encoding='iso-8859-1'?><a>" + "é".encode() * 50 + b"</a>")
    u16 = utf16("<a>" + "é\U0001F600" * 3000 + "</a>", "le")
    out.append(u16)
    pad = utf16("<a>" + "x" * 4093, "le", bom=False)  # 8192 bytes
    out.append(b"\xff\xfe" + pad[:-2] + "\U0001F600".encode("utf-16-le") + utf16("</a>", "le", bom=False))
    return out


# Markup bytes most of the time; bytes that break UTF-8 rarely, or nearly every mutant would
# stop at "Encountered incorrectly encoded content."
INTERESTING = b"<>&;#x]![-?'\"=/ \r\n\t:%aZ0"
RARE = b"\x00\x80\xc3\xe2\xff"


def mutate(rng, doc):
    d = bytearray(doc)
    for _ in range(rng.randint(1, 3)):
        op = rng.random()
        if len(d) > 8192 and rng.random() < 0.5:
            pos = rng.randint(8180, min(len(d), 8200))
        else:
            pos = rng.randint(0, len(d))
        r = rng.random()
        b = rng.choice(INTERESTING) if r < 0.85 else rng.choice(RARE) if r < 0.92 else rng.randint(0, 255)
        if op < 0.4 and pos < len(d):
            d[pos] = b
        elif op < 0.7:
            d.insert(pos, b)
        elif op < 0.9 and pos < len(d):
            del d[pos : pos + rng.randint(1, 4)]
        else:
            del d[pos:]
    return bytes(d)


def cases(out, n):
    base = byte_cases()
    rng = random.Random(SEED)
    docs = list(base)
    small = [b for b in base if len(b) < 4000]
    large = [b for b in base if len(b) >= 8000]
    for i in range(n):
        src = rng.choice(large) if i % 10 == 0 else rng.choice(small)
        docs.append(mutate(rng, src))
    with open(out, "w") as f:
        for d in docs:
            f.write(d.hex() + "\n")
    print(f"{len(base)} hand-written cases, {n} mutations", file=sys.stderr)


def supported(cases_path, ours_path, out):
    ours = [json.loads(l) for l in open(ours_path) if l.strip()]
    with open(out, "w") as f:
        for line, o in zip(open(cases_path), ours):
            if not o.get("unsupported"):
                f.write(line)


def diff(qt_path, ours_path, cases_path):
    docs = [bytes.fromhex(l.strip()) for l in open(cases_path)]
    qt = iter([json.loads(l) for l in open(qt_path) if l.strip()])
    ours = [json.loads(l) for l in open(ours_path) if l.strip()]
    assert len(ours) == len(docs), "the port printed %d lines for %d documents" % (len(ours), len(docs))
    same = differ = unsupported = missing = 0
    shown = 0
    fields = {}
    for i, doc in enumerate(docs):
        o = ours[i]
        if o.get("unsupported"):
            unsupported += 1
            continue
        q = next(qt, None)
        if q is None:
            missing += 1
            continue
        if o == q:
            same += 1
            continue
        differ += 1
        bad = [k for k in ("tokens", "error", "errorString", "line", "column", "atEnd", "output") if o.get(k) != q.get(k)]
        for k in bad:
            fields[k] = fields.get(k, 0) + 1
        if shown < int(__import__("os").environ.get("SHOW", "8")):
            shown += 1
            print(f"case {i}: {doc[:160]!r}{'...' if len(doc) > 160 else ''}")
            for k in bad:
                print(f"  {k}: qt   {short(q.get(k))}\n  {' ' * len(k)}  ours {short(o.get(k))}")
    print(f"{len(docs)} documents: {same} identical, {differ} differ, {unsupported} unsupported encoding (ours)")
    if fields:
        print("fields that differ: " + ", ".join(f"{k} {v}" for k, v in sorted(fields.items())))
    if missing:
        print(f"the oracle stopped early: no output for {missing} documents")
    return 1 if differ or missing else 0


def short(v):
    s = json.dumps(v)
    return s if len(s) < 300 else s[:300] + "..."


if __name__ == "__main__":
    if sys.argv[1] == "cases":
        cases(sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 3000)
    elif sys.argv[1] == "supported":
        supported(*sys.argv[2:5])
    else:
        sys.exit(diff(*sys.argv[2:5]))
