//! `.rm` pages in the legacy versions 3, 4 and 5 (docs/app/lines-format.md, Legacy versions),
//! read as reMarkable.exe reads them: readSceneFile (FUN_1405b7890) accepts 3 to 6
//! (FUN_1405b7560), and FUN_140a067b0 sends 3 to 5 to readLegacyLines (FUN_140a7f790, one call
//! of readLegacyLine, FUN_140a804f0, per line), whose result FUN_140a817a0 puts into a version 6
//! scene. Points come out as version 2 points, converted as version 1 points are
//! (lines::Points::v2).

use anyhow::{Context, Result, bail, ensure};

use crate::lines::{MAGIC, MAX_POINTS, Point, Points};

/// The app's per-check bounds (the std::function checks passed to the field readers).
pub const MAX_LAYERS: i32 = 10;
pub const MAX_LINES: i32 = 0x1ffff;
/// Points across the page so far plus this line's must stay below this (FUN_140a804f0).
pub const MAX_PAGE_POINTS: u64 = 0x724924;

/// The Line enum's meta-object (0x140e8f640): Tool and Color must be keys of it.
const TOOLS: u32 = 25;
const COLORS: u32 = 18;

/// Tools FUN_1408c2cd0 leaves out of the scene: EraseSection, ClearPage, ZoomTool,
/// SelectionTool, MaskedEraser.
pub const DROPPED_TOOLS: [u32; 5] = [8, 9, 10, 11, 22];

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub tool: u32,
    pub color: u32,
    /// 8 bytes read as a little-endian f64 and checked `>= 0` (FUN_140a7da50). Some community
    /// write-ups read 4 unused bytes and an f32 here, which agrees only when the low 4 bytes
    /// are zero (both give 2.0 for every line in rmapi's samples).
    pub thickness_scale: f64,
    /// Version 5 only; 0.0 before that.
    pub starting_length: f32,
    pub points: Vec<Point>,
}

impl Line {
    /// Whether FUN_1408c2cd0 puts this line into the scene.
    pub fn kept(&self) -> bool {
        !DROPPED_TOOLS.contains(&self.tool)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub version: u32,
    /// Lines per layer, in file order. Version 3 lines with fewer than 3 points are already
    /// left out, as the app does ("invisible line ... is deliberately skipped").
    pub layers: Vec<Vec<Line>>,
    /// Bytes after the last layer; the app reads no further.
    pub trailing: usize,
}

impl Page {
    /// The layers as FUN_140a817a0 builds the scene: the lines it keeps, per layer. Layers past
    /// the scene's first get new, unnamed layer groups.
    pub fn scene_layers(&self) -> Vec<Vec<&Line>> {
        self.layers.iter().map(|l| l.iter().filter(|x| x.kept()).collect()).collect()
    }
}

/// The header's version when it is a legacy one (3, 4 or 5).
pub fn legacy_version(b: &[u8]) -> Option<u32> {
    let h = b.get(..43)?;
    if &h[..32] != MAGIC {
        return None;
    }
    let v: u32 = std::str::from_utf8(&h[32..]).ok()?.trim_end_matches(' ').parse().ok()?;
    (3..=5).contains(&v).then_some(v)
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl R<'_> {
    fn take(&mut self, n: usize, what: &str) -> Result<&[u8]> {
        let s = self.b.get(self.p..self.p + n).with_context(|| format!("{what} cut off at {}", self.p))?;
        self.p += n;
        Ok(s)
    }
    fn i32(&mut self, what: &str) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }
    fn f32(&mut self, what: &str) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }
    fn f64(&mut self, what: &str) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8, what)?.try_into().unwrap()))
    }
}

/// Reads a version 3, 4 or 5 page. Any failed check fails the whole page, as in the app.
pub fn read(b: &[u8]) -> Result<Page> {
    let Some(version) = legacy_version(b) else { bail!("not a version 3 to 5 lines file") };
    let mut r = R { b, p: 43 };
    let n_layers = r.i32("number of layers")?;
    ensure!((0..=MAX_LAYERS).contains(&n_layers), "Failed to read the number of layers ({n_layers})");
    let mut page_points = 0u64;
    let mut layers = Vec::with_capacity(n_layers as usize);
    for layer in 0..n_layers {
        let n_lines = r.i32("number of lines")?;
        ensure!(
            (0..=MAX_LINES).contains(&n_lines),
            "Failed to read the number of lines in layer {layer} ({n_lines})"
        );
        let mut lines = Vec::new();
        for i in 0..n_lines {
            let line = read_line(&mut r, version, page_points).with_context(|| format!("Failed to consume line #{i} (layer {layer})"))?;
            page_points += line.points.len() as u64;
            if version < 4 && line.points.len() < 3 {
                continue;
            }
            lines.push(line);
        }
        layers.push(lines);
    }
    Ok(Page { version, layers, trailing: b.len() - r.p })
}

fn read_line(r: &mut R, version: u32, page_points: u64) -> Result<Line> {
    let tool = r.i32("tool")? as u32;
    ensure!(tool < TOOLS, "Failed to read a valid line tool ({tool})");
    let color = r.i32("color")? as u32;
    ensure!(color < COLORS, "Failed to read a valid line color ({color})");
    let thickness_scale = r.f64("thickness")?;
    ensure!(thickness_scale >= 0.0, "Failed to read a valid thickness ({thickness_scale})");
    let starting_length = if version > 4 { r.f32("starting length")? } else { 0.0 };
    let n = r.i32("number of points")?;
    ensure!((0..=MAX_POINTS as i32).contains(&n), "Invalid number of points ({n})");
    ensure!(n as u64 + page_points < MAX_PAGE_POINTS, "too many points on the page");
    let raw = r.take(n as usize * 24, "points")?;
    let v1 = raw
        .chunks_exact(24)
        .map(|c| std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap())))
        .collect();
    Ok(Line { tool, color, thickness_scale, starting_length, points: Points::V1(v1).v2() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(v: u32) -> Vec<u8> {
        format!("reMarkable .lines file, version={v:<11}").into_bytes()
    }

    fn line(b: &mut Vec<u8>, v: u32, tool: i32, points: usize) {
        b.extend(tool.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        b.extend(2.0f64.to_le_bytes());
        if v > 4 {
            b.extend(7.5f32.to_le_bytes());
        }
        b.extend((points as i32).to_le_bytes());
        for i in 0..points {
            for f in [i as f32, 2.0, 1.0, std::f32::consts::PI, 3.0, 0.5] {
                b.extend(f.to_le_bytes());
            }
        }
    }

    #[test]
    fn reads_each_version_as_the_app() {
        for v in [3, 4, 5] {
            let mut b = header(v);
            b.extend(2i32.to_le_bytes());
            b.extend(2i32.to_le_bytes());
            line(&mut b, v, 15, 4);
            line(&mut b, v, 2, 2);
            b.extend(1i32.to_le_bytes());
            line(&mut b, v, 8, 3);
            let p = read(&b).unwrap();
            assert_eq!((p.version, p.trailing), (v, 0));
            let l = &p.layers[0][0];
            assert_eq!((l.tool, l.color, l.thickness_scale, l.starting_length), (15, 1, 2.0, if v == 5 { 7.5 } else { 0.0 }));
            assert_eq!(l.points[1], Point { x: 1.0, y: 2.0, speed: 4, width: 12, direction: 128, pressure: 128 });
            // Version 3 skips the 2-point line; the eraser-section line is read but not kept.
            assert_eq!(p.layers[0].len(), if v == 3 { 1 } else { 2 });
            assert_eq!(p.layers[1].len(), 1);
            assert!(p.scene_layers()[1].is_empty());
        }
    }

    #[test]
    fn checks_fail_the_page() {
        let mut b = header(5);
        b.extend(11i32.to_le_bytes());
        assert!(read(&b).is_err());
        let mut b = header(5);
        b.extend(1i32.to_le_bytes());
        b.extend(1i32.to_le_bytes());
        line(&mut b, 5, 25, 1);
        assert!(read(&b).is_err());
        assert!(read(&header(6)).is_err());
    }

    /// Real version 3 and 5 pages, when a checkout of rmapi (AGPL: its test files are read,
    /// never copied) is at RMAPI_DIR or /media/Data3/Packages/rmapi.
    #[test]
    fn reads_rmapi_samples() {
        let dir = std::env::var("RMAPI_DIR").unwrap_or_else(|_| "/media/Data3/Packages/rmapi".into());
        for (name, v) in [("test_v3.rm", 3), ("test_v5.rm", 5)] {
            let Ok(b) = std::fs::read(format!("{dir}/encoding/rm/{name}")) else {
                eprintln!("skipping {name}: no rmapi checkout");
                continue;
            };
            let p = read(&b).unwrap();
            assert_eq!((p.version, p.trailing), (v, 0), "{name}");
            let lines: usize = p.layers.iter().map(Vec::len).sum();
            assert!(lines > 0, "{name}");
            for l in p.layers.iter().flatten() {
                assert!(l.thickness_scale >= 0.0 && l.points.len() <= MAX_POINTS, "{name}: {l:?}");
            }
            eprintln!("{name}: {} layers, {lines} lines", p.layers.len());
        }
    }
}
