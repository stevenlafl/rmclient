use super::*;
use crate::lines::{self, Id, ItemValue, Sub};

/// A fineliner (tool 15, factor 2) through `pts`, thickness scale 2: width 2 * 2 + 2 = 6, so
/// its rect grows by 3 each side and its stroke reach is 1.5.
fn line(pts: &[(f32, f32)]) -> Node {
    Node {
        id: Id::default(),
        left: Id::default(),
        right: Id::default(),
        deleted: 0,
        value: Some(Sub {
            v: ItemValue::Line(lines::Line {
                tool: Some(15),
                color: Some(0),
                thickness_scale: Some(2.0),
                starting_length: Some(0.0),
                points: Some(Sub { v: lines::Points::V2(pts.iter().map(|&(x, y)| lines::Point { x, y, speed: 0, width: 8, direction: 0, pressure: 100 }).collect()), extra: vec![] }),
                last_change_id: None,
                move_id: None,
                argb: None,
                source_id: None,
            }),
            extra: vec![],
        }),
        extra: vec![],
        tag: lines::tag::LINE_ITEM,
        version: 2,
        min_version: 2,
        image: None,
    }
}

#[test]
fn qt_rect_tests() {
    assert!(intersects((0.0, 0.0, 10.0, 10.0), (5.0, 5.0, 10.0, 10.0)));
    assert!(!intersects((0.0, 0.0, 10.0, 10.0), (10.0, 0.0, 10.0, 10.0)), "touching edges do not meet");
    assert!(!intersects((0.0, 0.0, 0.0, 10.0), (-5.0, 0.0, 10.0, 10.0)), "no width meets nothing");
    assert!(contains((0.0, 0.0, 10.0, 10.0), (10.0, 10.0)));
    assert!(!contains((0.0, 0.0, 10.0, 10.0), (10.1, 5.0)));
}

#[test]
fn winding_fill_counts_a_square_and_ignores_flat_edges() {
    let sq = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
    assert!(winding_contains(&sq, (5.0, 5.0)));
    assert!(!winding_contains(&sq, (15.0, 5.0)));
    // The bottom edge is half open: y == 10 is outside.
    assert!(!winding_contains(&sq, (5.0, 10.0)));
    assert!(winding_contains(&sq, (5.0, 0.0)));
}

#[test]
fn small_items_compare_as_discs_once_their_reach_meets() {
    // Two dots 10 apart: rects 6 x 6, radius 6 / (pi/2) + 1.5 = 5.32 each, so the discs are
    // near at any d; a's rect grown by 2d sideways must reach b's first: 3 + 2d > 7.
    let a = line(&[(0.0, 0.0)]);
    let b = line(&[(10.0, 0.0)]);
    assert!(!near(&a, &b, 1.9));
    assert!(near(&a, &b, 2.1));
    // Vertically the reach is d: 3 + d > 7.
    let c = line(&[(0.0, 10.0)]);
    assert!(!near(&a, &c, 3.9));
    assert!(near(&a, &c, 4.1));
    // Diagonal: the reach meets at d > 2 (sideways) and d > 4 (down); the discs, 14.14 apart
    // with |dx / D| = 0.707, need 14.14 < 1.707 d + 10.64, d > 2.05.
    let e = line(&[(10.0, 10.0)]);
    assert!(!near(&a, &e, 3.9));
    assert!(near(&a, &e, 4.1));
}

#[test]
fn long_strokes_compare_point_pairs_at_five_at_least() {
    // Two horizontal strokes 100 long, 12 apart: no radius (100 >= 89.37). Points pair within
    // (0 + 1) * max(5, d) + 1.5 + 1.5 vertically: 12 < 8 fails at d 0, 12 < d + 3 needs d > 9.
    let a = line(&[(0.0, 0.0), (100.0, 0.0)]);
    let b = line(&[(0.0, 12.0), (100.0, 12.0)]);
    assert!(!near(&a, &b, 0.0));
    assert!(!near(&a, &b, 8.9));
    assert!(near(&a, &b, 9.1));
}

#[test]
fn a_closed_loop_holds_what_it_encircles() {
    // A loop 200 wide around a short stroke far from its edge.
    let ring = line(&[(0.0, 0.0), (200.0, 0.0), (200.0, 200.0), (0.0, 200.0), (0.0, 1.0)]);
    let inner = line(&[(90.0, 100.0), (110.0, 100.0), (120.0, 100.0)]);
    assert!(near(&ring, &inner, 0.0));
    assert!(near(&inner, &ring, 0.0));
}

#[test]
fn clusters_join_merge_and_keep_input_order() {
    let a = line(&[(0.0, 0.0)]);
    let far = line(&[(500.0, 500.0)]);
    let b = line(&[(24.0, 0.0)]);
    let bridge = line(&[(12.0, 0.0)]);
    // At d 4, a and b are out of each other's reach (21 < 3 + 8 fails); the bridge, last of
    // the three equal bottoms, is near both and merges b's cluster into a's.
    let gs = clusters(&[&a, &far, &b, &bridge], 4.0);
    assert_eq!(gs.len(), 2, "{gs:?}");
    assert_eq!(gs[0].items, vec![0, 2, 3]);
    assert_eq!(gs[1].items, vec![1]);
    assert_eq!(gs[0].rect, (-3.0, -3.0, 30.0, 6.0));
    // Without the bridge they stay apart, made in bottom order (ties in input order).
    let gs = clusters(&[&a, &far, &b], 4.0);
    assert_eq!(gs.iter().map(|g| g.items.clone()).collect::<Vec<_>>(), vec![vec![0], vec![2], vec![1]]);
}
