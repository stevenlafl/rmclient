use super::*;

fn stroke(top: f32, bottom: f32) -> Stroke {
    Stroke { points: vec![(0.0, top), (0.0, bottom)] }
}

#[test]
fn the_body_is_compact_sorted_and_truncates_toward_zero() {
    // 0.7f is 0.69999998..., widened to double before the multiply (cvtps2pd, mulsd, cvttsd2si
    // at 0x1401a56a9), so it gives 6; a float multiply would round to 7.0 and give 7.
    let s = Stroke { points: vec![(-1.25, 2.99), (702.0, -0.04), (0.7, 0.7)] };
    assert_eq!(
        body("en_US", &[&s]),
        concat!(
            r#"{"configuration":{"export":{"jiix":{"strokes":false,"text":{"chars":false,"words":true}}},"#,
            r#""lang":"en_US","raw-content":{"recognition":{"shape":false,"text":true}}},"#,
            r#""contentType":"Raw Content","height":18720,"#,
            r#""strokeGroups":[{"strokes":[{"x":[-12,7020,6],"y":[29,0,6]}]}],"#,
            r#""width":14040,"xDPI":2280,"yDPI":2280}"#
        )
    );
}

#[test]
fn short_writing_is_one_task() {
    let s = [stroke(100.0, 200.0), stroke(300.0, 400.0)];
    assert_eq!(ranges(&s, strokes_range(&s), PAGE_HEIGHT), (vec![(100.0, 400.0)], false));
    assert_eq!(tasks(&s, strokes_range(&s)), vec![vec![0, 1]]);
}

#[test]
fn ink_past_1_3_pages_starts_a_new_range_at_a_gap() {
    // Intervals [0,1500] and [1600,2600]: 1500 + 1000 > 1.3 x 1872, so the second starts a
    // new group; neither is over 2433.6, so nothing is split.
    let s = [stroke(0.0, 1500.0), stroke(1600.0, 2600.0)];
    assert_eq!(ranges(&s, strokes_range(&s), PAGE_HEIGHT), (vec![(0.0, 1500.0), (1600.0, 2600.0)], false));
}

#[test]
fn a_tall_run_is_cut_where_fewest_lines_cross_and_the_crossing_line_is_lost() {
    // Running sums: 0:1 900:2 1000:1 1300:2 1400:1 1900:2 2000:1 3000:0. The window after 0 is
    // [1310.4, 2433.6]: keys 1400 (1), 1900 (2), 2000 (1); the first smallest is 1400. The next
    // window starts at 2710.4 and only 3000 is left.
    let s = [stroke(0.0, 1000.0), stroke(900.0, 1400.0), stroke(1300.0, 2000.0), stroke(1900.0, 3000.0)];
    assert_eq!(ranges(&s, strokes_range(&s), PAGE_HEIGHT), (vec![(0.0, 1400.0), (1400.0, 3000.0)], true));
    assert_eq!(tasks(&s, strokes_range(&s)), vec![vec![0, 1], vec![3]]);
}

#[test]
fn jiix_text_elements_become_lines_at_newline_words() {
    let j = serde_json::json!({"elements": [
        {"type": "Text", "bounding-box": {"x": 1, "y": 9, "width": 5, "height": 1}, "words": [
            {"label": "again", "bounding-box": {"x": 1, "y": 9, "width": 2, "height": 1}}]},
        {"type": "Raw Content", "bounding-box": {"x": 0, "y": 0, "width": 1, "height": 1}},
        {"type": "Text", "bounding-box": {"x": 1, "y": 2, "width": 5, "height": 1}, "words": [
            {"label": "Hello", "bounding-box": {"x": 1, "y": 2, "width": 2, "height": 1}},
            {"label": " "},
            {"label": "world", "bounding-box": {"x": 3.5, "y": 2, "width": 2, "height": 1}},
            {"label": "\n", "reflow-label": " "},
            {"label": "there", "bounding-box": {"x": 1, "y": 4, "width": 2, "height": 1}}]}
    ]});
    let lines = jiix_lines(&j);
    let texts: Vec<String> = lines.iter().map(line_text).collect();
    assert_eq!(texts, ["Hello world ", "there", "again"]);
    let px = |mm: f64| mm / (0.111_404_f32 as f64);
    assert_eq!(lines[0][0].rect, Rect { x: px(1.0), y: px(2.0), w: px(2.0), h: px(1.0) });
    assert_eq!(lines[0][1].rect, Rect::default());
    assert!(lines[0][3].brk && lines[1][0].brk);
}

fn word(text: &str, x: f64, y: f64, w: f64, h: f64) -> Word {
    Word { rect: Rect { x, y, w, h }, text: text.into(), brk: false }
}

#[test]
fn close_lines_make_a_paragraph_and_a_marker_starts_a_bullet() {
    let lines = vec![
        vec![word("Shopping", 100.0, 100.0, 200.0, 40.0)],
        vec![word("list", 100.0, 150.0, 100.0, 40.0)],
        vec![word("-", 100.0, 200.0, 20.0, 40.0), word(" ", 0.0, 0.0, 0.0, 0.0), word("milk", 130.0, 200.0, 80.0, 40.0)],
        vec![word("-", 100.0, 250.0, 20.0, 40.0), word(" ", 0.0, 0.0, 0.0, 0.0), word("eggs", 130.0, 250.0, 80.0, 40.0)],
    ];
    let b = blocks(lines);
    let got: Vec<(Kind, String)> = b.iter().map(|b| (b.kind, b.text())).collect();
    assert_eq!(
        got,
        [(Kind::Paragraph, "Shoppinglist\n".into()), (Kind::Bullet, "milk\n".into()), (Kind::Bullet, "eggs\n".into())]
    );
}

#[test]
fn a_gap_wider_than_a_line_ends_the_paragraph() {
    // Mean height 40; the second line's top is 60 below the first's bottom.
    let lines = vec![vec![word("one", 100.0, 100.0, 100.0, 40.0)], vec![word("two", 100.0, 200.0, 100.0, 40.0)]];
    let kinds: Vec<usize> = blocks(lines).iter().map(|b| b.lines.len()).collect();
    assert_eq!(kinds, [1, 1]);
}

#[test]
fn a_line_taller_than_mean_plus_1_9_sd_is_a_heading() {
    // Heights 100, 40, 40, 40, 40: mean 52, sd 24, threshold 97.6. Each line is far below the
    // last so the gap rule keeps them apart.
    let mut lines = vec![vec![word("Title", 100.0, 0.0, 300.0, 100.0)]];
    for i in 0..4 {
        lines.push(vec![word("body", 100.0, 300.0 + 200.0 * i as f64, 100.0, 40.0)]);
    }
    let kinds: Vec<Kind> = blocks(lines).iter().map(|b| b.kind).collect();
    assert_eq!(kinds, [Kind::Heading, Kind::Paragraph, Kind::Paragraph, Kind::Paragraph, Kind::Paragraph]);
}

#[test]
fn a_fragment_ending_just_left_of_a_line_is_joined_in_front() {
    // "world" was recognised as its own line before "Hello"; "Hello" ends 10 px left of it,
    // under the mean height 40, on the same row.
    let lines = vec![vec![word("world", 220.0, 100.0, 100.0, 40.0)], vec![word("Hello", 100.0, 100.0, 110.0, 40.0)]];
    let b = blocks(lines);
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].text(), "Hello world\n");
}

#[test]
fn the_filter_keeps_writing_and_drops_erasers_highlighters_and_white() {
    assert!(writes(0) && writes(17) && writes(23) && !writes(6) && !writes(8) && !writes(22) && !writes(24));
}

#[test]
fn a_converted_page_writes_the_root_text_the_trace_derives() {
    // docs/traces/root-text-edit.md section 7: "Hello\n" as Paragraph, "milk\n" as Bulletpoint
    // on a fresh 1404 x 1872 page, layout mode 1.
    let blocks = vec![
        Block { kind: Kind::Paragraph, lines: vec![vec![word("Hello", 0.0, 0.0, 1.0, 1.0)]] },
        Block { kind: Kind::Bullet, lines: vec![vec![word("-", 0.0, 0.0, 1.0, 1.0), word(" ", 0.0, 0.0, 0.0, 0.0), word("milk", 0.0, 0.0, 1.0, 1.0)]] },
    ];
    let author = [0x33; 16];
    let held = apply::converted_page(&author, "Layer 1", (1404.0, 1872.0), 1, &blocks).unwrap();
    // As the store set writes it (lines::store): the app's block order, loads 0 + 1.
    let page = crate::lines::store::store_bytes(&held).unwrap();
    // ui flush_stores sends the held length with the page's lock; the store keeps it.
    assert_eq!(page.len(), held.len());
    let payload = concat!(
        "1f0000",
        "2c61000000",
        "1c45000000", "1c40000000", "02",
        "0c1b000000", "2f010f", "3f0000", "4f0000", "5400000000", "6c08000000", "0601", "48656c6c6f0a",
        "0c1a000000", "2f0116", "3f0114", "4f0000", "5400000000", "6c07000000", "0501", "6d696c6b0a",
        "2c12000000", "1c0d000000", "01", "0114", "1f011b", "2c02000000", "1104",
        "3c10000000", "0000000000407dc0", "0000000000406d40",
        "4400006a44",
        "5c0d000000", "1c08000000", "1f0002", "2400006a44",
    );
    let hx = hex::encode(&page);
    let block = format!("95000000000101{}{payload}", "07");
    assert!(hx.contains(&block), "root text block not found in {hx}");
    // Between the SceneTreeMove and the first SceneTreeNode.
    let f = crate::lines::File::read(&page).unwrap();
    let tags: Vec<u8> = f.blocks.iter().map(|b| b.tag).collect();
    assert_eq!(tags, [0x09, 0x00, 0x0a, 0x0d, 0x01, 0x07, 0x02, 0x02, 0x04]);
    let stats = f.blocks.iter().find_map(|b| match &b.body {
        crate::lines::BlockBody::PageStats(p) => Some(p.fields),
        _ => None,
    });
    assert_eq!(stats.unwrap()[..4], [Some(1), Some(0), Some(12), Some(3)]);
}

/// The format map's list order (docs/traces/root-text-edit.md section 6): five one-letter
/// bullets from clock 1:14 key their styles 0:0, 1:16, 1:19, 1:22, 1:25, in buckets 5, 4, 7, 2
/// and 5 of 8, so 1:25 goes in front of 0:0.
#[test]
fn format_entries_go_out_in_the_maps_list_order() {
    let blocks: Vec<Block> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|t| Block { kind: Kind::Bullet, lines: vec![vec![word("-", 0.0, 0.0, 1.0, 1.0), word(" ", 0.0, 0.0, 0.0, 0.0), word(t, 0.0, 0.0, 1.0, 1.0)]] })
        .collect();
    let (rt, _, _) = apply::root_text(&blocks, crate::lines::Id { author: 1, counter: 14 }, 936.0);
    let keys: Vec<(u16, u64)> = rt.text.unwrap().formats.unwrap().entries.iter().map(|e| (e.char_id.author, e.char_id.counter)).collect();
    assert_eq!(keys, [(1, 25), (0, 0), (1, 16), (1, 19), (1, 22)]);
}

#[test]
fn text_is_normalised_before_the_insert() {
    assert_eq!(apply::normalise("a\r\nb\rc\u{2029}d\u{feff}e\u{fffe}"), "a\nb\nc\nde");
    assert_eq!(apply::normalise("plain\n"), "plain\n");
}

/// FUN_14018f1b0's order: sorted by y; up to 16 elements only the insertion sort runs, so
/// ties keep their order; from 17 the partition swaps ends, so 17 equal values (pivot the
/// middle one, every swap pairs k with 16 - k, stopping at the middle) come out reversed.
#[test]
fn elements_sort_in_the_apps_order() {
    let mut small: Vec<(f64, usize)> = (0..16).map(|i| (1.0, i)).collect();
    sort_by_y(&mut small, |e| e.0);
    assert_eq!(small.iter().map(|e| e.1).collect::<Vec<_>>(), (0..16).collect::<Vec<_>>());

    let mut ties: Vec<(f64, usize)> = (0..17).map(|i| (1.0, i)).collect();
    sort_by_y(&mut ties, |e| e.0);
    assert_eq!(ties.iter().map(|e| e.1).collect::<Vec<_>>(), (0..17).rev().collect::<Vec<_>>());

    // Many sizes and tie patterns, including a depth-limited heapsort: always sorted, never
    // losing an element.
    let mut seed = 12345u64;
    for n in [0, 1, 2, 17, 18, 33, 100, 1000] {
        for buckets in [1u64, 3, 1000] {
            let mut v: Vec<(f64, usize)> = (0..n)
                .map(|i| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (((seed >> 33) % buckets) as f64, i)
                })
                .collect();
            sort_by_y(&mut v, |e| e.0);
            assert!(v.windows(2).all(|w| w[0].0 <= w[1].0), "n={n} buckets={buckets}");
            let mut ids: Vec<usize> = v.iter().map(|e| e.1).collect();
            ids.sort();
            assert_eq!(ids, (0..n).collect::<Vec<_>>());
        }
    }
    let mut deep: Vec<(f64, usize)> = (0..40).map(|i| ((i % 2) as f64, i)).collect();
    introsort_loop(&mut deep, 0, |e| e.0);
    let mut ids: Vec<usize> = deep.iter().map(|e| e.1).collect();
    ids.sort();
    assert_eq!(ids, (0..40).collect::<Vec<_>>());
    assert!(deep.windows(2).all(|w| w[0].0 <= w[1].0), "the heapsort sorts on its own");
}
