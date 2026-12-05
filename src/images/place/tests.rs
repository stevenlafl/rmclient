use super::*;

fn pic(w: u32, h: u32, alpha: bool, f: impl Fn(u32, u32) -> [u8; 4]) -> Picture {
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend(f(x, y));
        }
    }
    Picture { w, h, rgba, alpha }
}

#[test]
fn qtransform_order_and_types() {
    let t = [1.0, 0.0, 0.0, 1.0, 10.0, 5.0];
    let s = [2.0, 0.0, 0.0, 3.0, 0.0, 0.0];
    // a * b: a first, then b.
    assert_eq!(map(&mul(&t, &s), (1.0, 1.0)), (22.0, 18.0));
    assert_eq!(map(&mul(&s, &t), (1.0, 1.0)), (12.0, 8.0));
    let r = [0.0, 1.0, -1.0, 0.0, 0.0, 0.0];
    let m = mul(&s, &r);
    let inv = inverted(&m).unwrap();
    let p = map(&inv, map(&m, (3.0, 4.0)));
    assert!((p.0 - 3.0).abs() < 1e-12 && (p.1 - 4.0).abs() < 1e-12);
    assert_eq!(map_rect(&[-1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [1.0, 2.0, 3.0, 4.0]), [-4.0, 2.0, 3.0, 4.0]);
}

#[test]
fn new_item_writes_the_rect_corners_and_reads_back() {
    let id = |c| Id { author: 2, counter: c };
    let mut it = Item::new([7; 16], id(12), id(11), (100, 50));
    assert_eq!(it.value().verts, vec![[-50.0, -25.0, 0.0, 0.0], [50.0, -25.0, 1.0, 0.0], [50.0, 25.0, 1.0, 1.0], [-50.0, 25.0, 0.0, 1.0]]);
    it.apply(&[1.0, 0.0, 0.0, 1.0, 200.0, 300.0], None);
    it.move_id = Some(id(3));
    let back = Item::read(&it.bytes()).unwrap();
    assert_eq!((back.key, back.key_ts, back.change, back.move_id), (it.key, id(12), id(11), Some(id(3))));
    assert_eq!(back.bounds(), [150.0, 275.0, 100.0, 50.0]);
    // The commit passes ID 0: field 2 stays.
    it.apply(&[2.0, 0.0, 0.0, 2.0, 0.0, 0.0], Some(Id { author: 2, counter: 0 }));
    assert_eq!(it.change, id(11));
    // A zero move ID is not written (field 5 absent).
    it.move_id = None;
    assert_eq!(crate::lines::image_ids(&it.bytes()).unwrap().2, None);
}

#[test]
fn hit_tests_follow_the_rect_and_the_alpha() {
    let it = Item::new([0; 16], Id::default(), Id::default(), (4, 2));
    assert!(it.contains((2.0, 1.0)) && it.contains((-2.0, -1.0)) && !it.contains((2.01, 0.0)));
    let p = pic(4, 2, true, |x, _| [0, 0, 0, if x < 2 { 0 } else { 255 }]);
    assert!(!it.opaque_at((-1.5, 0.0), Some((p.w, p.h, &p.rgba[..]))));
    assert!(it.opaque_at((0.5, 0.0), Some((p.w, p.h, &p.rgba[..]))));
    // Clamped at the far edge.
    assert!(it.opaque_at((2.0, 1.0), Some((p.w, p.h, &p.rgba[..]))));
    assert!(it.opaque_at((-1.5, 0.0), None));
    // QRectF(-2,-1,4,2).toRect is (-2,-1,4,2): it reaches x 1 and y 0.
    assert!(it.intersects((1, 0, 5, 5)) && !it.intersects((2, 0, 5, 5)));
    assert_eq!(to_rect([0.4, 0.6, 2.2, 2.2]), (0, 1, 2, 2));
}

#[test]
fn compress_keeps_alpha_as_png_and_flattens_the_rest_to_jpeg() {
    let a = pic(8, 8, true, |x, y| [x as u8 * 30, y as u8 * 30, 0, 128]);
    let (b, s) = compress(&a).unwrap();
    assert_eq!((s, &b[1..4]), ("png", &b"PNG"[..]));
    let o = pic(8, 8, false, |x, y| [x as u8 * 30, y as u8 * 30, 0, 255]);
    let (b, s) = compress(&o).unwrap();
    assert_eq!((s, &b[..2]), ("jpg", &[0xff, 0xd8][..]));
    assert_eq!(fit(6400, 1600), (3200, 800));
    assert_eq!(fit(1000, 4000), (800, 3200));
    assert_eq!(fit(3200, 10), (3200, 10));
    let (d, s) = sanitize(&o);
    assert_eq!((s, d.w, d.h, d.alpha), ("jpg", 8, 8, false));
}

#[test]
fn persist_writes_the_file_and_the_stale_marker() {
    let tmp = std::env::temp_dir().join(format!("rmclient-place-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let p = pic(3, 2, true, |_, _| [255, 0, 0, 255]);
    let got = persist(&tmp, "doc", "pg", &p).unwrap();
    assert!(got.name.ends_with(".png") && got.name.len() == 40, "{}", got.name);
    assert_eq!(got.size, (3, 2));
    assert!(tmp.join("doc/pg").join(&got.name).is_file());
    assert!(tmp.join("doc/pg.staleresources").is_file());
    // The key is a version 4 UUID stored reversed.
    assert_eq!(got.key[15 - 6] >> 4, 4);
    std::fs::remove_dir_all(&tmp).ok();
}

#[test]
fn table_add_appends_an_entry() {
    let ts = Id { author: 1, counter: 9 };
    let one = crate::lines::images_table_add(None, [1; 16], "a.png", ts, Default::default()).unwrap();
    assert_eq!(crate::lines::images_table(&one).unwrap(), vec![([1; 16], "a.png".to_string())]);
    let two = crate::lines::images_table_add(Some(&one), [2; 16], "b.jpg", ts, Default::default()).unwrap();
    assert_eq!(crate::lines::images_table(&two).unwrap(), vec![([1; 16], "a.png".to_string()), ([2; 16], "b.jpg".to_string())]);
    // Same bytes as the full writer for the same entries.
    assert_eq!(two, crate::lines::write_images_table(&[([1; 16], "a.png".into()), ([2; 16], "b.jpg".into())], ts));
}
