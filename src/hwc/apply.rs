//! applyFormattedText on a page the conversion just added: the root text the app creates and
//! fills, block by block (docs/traces/root-text-edit.md, its reimplementation summary).

use anyhow::{Context, Result};

use super::{Block, Kind};
use crate::lines::{self, BlockBody, Field5, Format, FormatEntry, Formats, Id, Lww, RootText, Str, Sub, Text, TextItem, TextItems, TextValue};

/// FUN_14092fb70's clean-up of the text before the insert: CR, CRLF and U+2029 become "\n";
/// U+FEFF and U+FFFE are dropped.
pub fn normalise(s: &str) -> String {
    if !s.contains(['\u{2029}', '\u{feff}', '\u{fffe}', '\r']) {
        return s.to_string();
    }
    s.replace("\r\n", "\n").replace(['\r', '\u{2029}'], "\n").replace(['\u{feff}', '\u{fffe}'], "")
}

/// FUN_1408a55f0's width for the scene's layout mode (+0x330): 0 gives 740, 2 gives 1152,
/// anything else 1872 x 0.5.
pub fn width_for_mode(mode: i32) -> f64 {
    match mode {
        0 => 740.0,
        2 => 1152.0,
        _ => 1872.0 * 0.5,
    }
}

/// UX-FIX(FUN_1408a55f0): the app sizes a new root text from the layout mode alone, so a page
/// without a stamped layout takes the worker's mode 1 and its 936-wide text at x -468 runs 58
/// units past both edges of a Paper Pro Move page (820.3 wide), where nobody can see or reach
/// it. We take mode 0, 740 wide at x -370, on paper narrower than the mode's box: what the Move
/// itself stamps and writes for its own pages (traces/text-mode.md B.1). Other paper keeps the
/// app's mode.
pub fn fit_mode(mode: i32, paper_width: f64) -> i32 {
    if width_for_mode(mode) > paper_width { 0 } else { mode }
}

/// The paragraph style value the formats writer emits for a block's button type (section
/// 5.4), or None for Paragraph, which writes no entry on a fresh key.
fn format_of(kind: Kind) -> Option<Format> {
    let f = |style, field2, field3| Format { style: Some(style), field2, field3, extra: Vec::new() };
    match kind {
        Kind::Paragraph => None,
        Kind::Bullet => Some(f(4, None, None)),
        Kind::Checkbox => Some(f(6, None, None)),
        Kind::Heading => Some(f(3, Some(2), Some(3))),
    }
}

/// The block's style as the root text editor holds it (FUN_1408b4ee0 of the button type).
pub fn paragraph_style(kind: Kind) -> crate::textedit::ParagraphStyle {
    format_of(kind).map_or(crate::textedit::ParagraphStyle::PARAGRAPH, |f| crate::textedit::ParagraphStyle::of(&f))
}

/// The root text after inserting `blocks` into a new, empty one. `clock` is the scene's tree
/// clock on entry (author index in the top bits as an Id). Returns the root text, the clock
/// after, and the number of characters (UTF-16 units) inserted.
pub fn root_text(blocks: &[Block], clock: Id, width: f64) -> (RootText, Id, u64) {
    let author = clock.author;
    let mut c = clock.counter;
    let mut items = Vec::new();
    let mut entries = Vec::new();
    let mut last: Option<Id> = None;
    let mut units = 0u64;
    for b in blocks {
        let text = normalise(&b.text());
        let n = text.encode_utf16().count() as u64;
        // An empty insert fails init ("Bad insert action pos:") and takes nothing, and the
        // paragraph action that follows sees no new paragraph.
        if n == 0 {
            continue;
        }
        let first = Id { author, counter: c + 1 };
        c += n;
        items.push(TextItem {
            tag: 0x0c,
            id: Some(first),
            left: Some(last.unwrap_or(Id { author: 0, counter: 0 })),
            right: Some(Id { author: 0, counter: 0 }),
            deleted_length: Some(0),
            value: Some(TextValue { text: Str { encoding: 1, bytes: text.into_bytes() }, format: None, extra: Vec::new() }),
            extra: Vec::new(),
        });
        // The style: one tick always; the key is the "\n" ending the previous block.
        let key = last.unwrap_or(Id { author: 0, counter: 0 });
        c += 1;
        if let Some(format) = format_of(b.kind) {
            entries.push(FormatEntry { char_id: key, timestamp: Some(Id { author, counter: c }), format: Some(format) });
        }
        last = Some(Id { author, counter: first.counter + n - 1 });
        units += n;
    }
    // The map (text +0x228) is an MSVC unordered_map keyed by `author << 48 | counter`,
    // std::hash<uint64_t> (FNV-1a over the 8 little-endian bytes), and the writer
    // (FUN_1409103b0) walks its list, so the entries go out in that list's order.
    let key = |e: &FormatEntry| crate::content::fnv1a(&(((e.char_id.author as u64) << 48) | e.char_id.counter as u64).to_le_bytes());
    let (mut ordered, mut buckets) = (Vec::with_capacity(entries.len()), 8usize);
    for e in entries {
        crate::content::msvc_insert(&mut ordered, &mut buckets, e, key);
    }
    let entries = ordered;
    let rt = RootText {
        id: Some(Id { author: 0, counter: 0 }),
        text: Some(Text {
            items: Some(TextItems { items, inner_extra: Vec::new(), extra: Vec::new() }),
            formats: Some(Formats { entries, inner_extra: Vec::new(), extra: Vec::new() }),
            extra: Vec::new(),
        }),
        pos: Some(Sub { v: [-width / 2.0, 234.0], extra: Vec::new() }),
        width: Some(width as f32),
        field5: Some(Field5 { value: Some(Lww { timestamp: Some(Id { author: 0, counter: 2 }), value: Some(width as f32), extra: Vec::new() }), extra: Vec::new() }),
        extra: Vec::new(),
    };
    (rt, Id { author, counter: c }, units)
}

/// The `.rm` of a page added for the conversion (pageedit::blank_page_sized) with the blocks
/// written into its root text: RootText between the SceneTreeMove and SceneTreeNode blocks,
/// and PageStats textChars and textLines refreshed as FUN_1408a9050 does before the store.
pub fn converted_page(author: &[u8; 16], label: &str, paper: crate::pageedit::Paper, mode: i32, blocks: &[Block]) -> Result<Vec<u8>> {
    let blank = crate::pageedit::blank_scene_layout(author, label, paper, mode);
    let mut f = lines::File::read(&blank).context("blank page")?;
    // The clock after doAddPage and initPage: 1:14, or 1:15 when the paper size was stamped
    // (page-edits-open.md C), the desktop's author at index 1.
    let counter = if crate::pageedit::same_paper(paper, crate::pageedit::DEFAULT_PAPER) { 14 } else { 15 };
    let (rt, _, _) = root_text(blocks, Id { author: 1, counter }, width_for_mode(fit_mode(mode, paper.0)));
    let doc = crate::text::Doc::from_root(&rt, &|_| *author).with_layout(crate::text::scene_layout(&f));
    let chars = doc.char_count() + 1;
    let lines = match doc.layout() {
        Some(l) => l.line_count() as u32,
        // Without the app's fonts there is no layout; one line per paragraph is what the
        // converter's short lines give (APPROX).
        None => {
            log::warn!("no app fonts: textLines counted as one per paragraph");
            doc.paragraph_count() as u32
        }
    };
    let at = f.blocks.iter().rposition(|b| b.tag == lines::tag::SCENE_TREE_MOVE).map_or(f.blocks.len(), |i| i + 1);
    f.blocks.insert(at, lines::Block { tag: lines::tag::ROOT_TEXT, version: 1, min_version: 1, extra_header: Vec::new(), body: BlockBody::RootText(rt) });
    for b in &mut f.blocks {
        if let BlockBody::PageStats(ps) = &mut b.body {
            ps.fields[2] = Some(chars as u32);
            ps.fields[3] = Some(lines);
        }
    }
    Ok(f.write())
}
