//! lines_legacy::Pen against the desktop app's own stroke builder, run under Wine by
//! scripts/stroke-oracle.sh on generated samples (tests/data/stroke-oracle/). Every point must
//! match byte for byte.

use rmclient::lines_legacy::Pen;

fn u32_at(b: &[u8], o: &mut usize) -> u32 {
    let v = u32::from_le_bytes(b[*o..*o + 4].try_into().unwrap());
    *o += 4;
    v
}

#[test]
fn pen_matches_the_apps_stroke_builder() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/stroke-oracle");
    let dir = std::env::var_os("STROKE_ORACLE_DIR").map(std::path::PathBuf::from).unwrap_or(dir);
    let (Ok(cases), Ok(points)) = (std::fs::read(dir.join("cases.bin")), std::fs::read(dir.join("points.bin"))) else {
        panic!("no fixture in {}; run scripts/stroke-oracle.sh", dir.display());
    };
    let (mut c, mut p) = (0usize, 0usize);
    let (mut n_cases, mut n_points, mut bad) = (0, 0, Vec::new());
    let (mut n_bad, mut per_tool) = (0, std::collections::BTreeMap::new());
    while c < cases.len() {
        let tool = u32_at(&cases, &mut c);
        let thickness = f64::from_le_bytes(cases[c..c + 8].try_into().unwrap());
        c += 8;
        let n = u32_at(&cases, &mut c) as usize;
        let mut pen = Pen::new(tool, thickness);
        for _ in 0..n {
            let s: [f32; 5] = std::array::from_fn(|i| f32::from_le_bytes(cases[c + 4 * i..c + 4 * i + 4].try_into().unwrap()));
            c += 20;
            pen.add(s);
        }
        let want_n = u32_at(&points, &mut p) as usize;
        let mut got = Vec::new();
        for q in &pen.points {
            got.extend_from_slice(&q.x.to_le_bytes());
            got.extend_from_slice(&q.y.to_le_bytes());
            got.extend_from_slice(&q.speed.to_le_bytes());
            got.extend_from_slice(&q.width.to_le_bytes());
            got.extend_from_slice(&[q.direction, q.pressure]);
        }
        let want = &points[p..p + want_n * 14];
        p += want_n * 14;
        if got != want {
            n_bad += 1;
            per_tool.entry(tool).and_modify(|n| *n += 1).or_insert(1);
        }
        if got != want && bad.len() < 3 {
            bad.push(format!("case {n_cases} tool {tool} thickness {thickness}: app {:02x?}\n  ours {:02x?}", want, got));
        }
        n_cases += 1;
        n_points += want_n;
    }
    assert!(bad.is_empty(), "{n_bad} of {n_cases} cases differ, by tool {per_tool:?}:\n{}", bad.join("\n"));
    eprintln!("{n_cases} cases, {n_points} points match");
}
