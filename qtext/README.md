# qtext

A Rust port of the parts of Qt 6.10.3's rich text layout that decide where an EPUB's pages
break, so rmclient paginates a book exactly as reMarkable's desktop app does. The plan and
phases are in ../../docs/epub-port.md.

License: LGPL-3.0-only (LICENSES/LGPL-3.0-only.txt, which builds on GPL-3.0-only.txt). It is a
line-by-line port of Qt code under that license, kept as its own crate so the license boundary
stays clear. The Unicode data and conformance files are Unicode-3.0.

## Contents
- src/unicode.rs: Qt's character property lookup (qunicodetables).
- src/breaks.rs: grapheme, line and white-space attributes and script runs
  (qunicodetools.cpp). Not ported: word and sentence breaks (the text engine never asks for
  them) and the tailored Indic, Thai, Tibetan, Myanmar and Khmer passes.
- src/itemize.rs: QTextEngine::itemize for left-to-right text. Text that would need the bidi
  algorithm, emoji segmentation or QFont::Capitalize returns Unsupported instead of a guess.
- src/fixed.rs: QFixed, 26.6 fixed point with Qt's rounding.
- src/line.rs: QTextLayout::createLine and QTextLine::setLineWidth/setNumColumns with
  layout_helper, over items that are already shaped. Fonts (bearings, default height, tab
  width) come in through a trait.

## Regenerating the data
data/ comes from Qt's generated tables:

    python3 -I scripts/gen_unicode.py /media/Data3/Packages/qt-6.10.3/qtbase/src/corelib/text/qunicodetables.cpp

## Tests
`cargo test` runs the unit tests plus Unicode 17's LineBreakTest.txt and GraphemeBreakTest.txt,
the same files and options Qt's tst_qtextboundaryfinder uses (default algorithm only). Qt passes
every case; so does this.

scripts/compare-breaks.sh checks against the app itself: it runs the same strings (every case of
both files plus some prose) through the Wine oracle, the app's own Qt with the options text
layout uses (0x39), and diffs the attribute bytes and script runs. Last run (2026-12-03): 20,110
strings, script runs equal in all, attributes different in 614, every one of them a string
containing a script Qt tailors (the passes not ported yet). The script exits nonzero if any
other string differs.
