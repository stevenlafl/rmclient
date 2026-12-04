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
