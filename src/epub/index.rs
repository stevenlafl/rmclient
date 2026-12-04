//! `<id>.epubindex`, the layout index EPubContext writes after every initialize and reads to skip
//! re-pagination (docs/traces/epub.md sections 2.1 and 2.2: FUN_1406ebf40 writes, FUN_1406e8600
//! reads). A QDataStream with Qt 6.10.3's defaults: big endian, doubles as IEEE 754, QString as a
//! byte length then UTF-16BE, a null QString as FF FF FF FF.

use anyhow::{Result, bail, ensure};

/// DAT_1412585d8.
pub const MAGIC: &str = "rM epub index";
pub const VERSION: i32 = 2;

/// One table of contents entry: the node's title and href, the absolute page (0-based) the
/// rebuild found for it, and the node's int at +0x5c.
#[derive(Debug, Clone, PartialEq)]
pub struct TocEntry {
    pub title: Option<String>,
    pub href: Option<String>,
    pub page: i32,
    pub level: i32,
}

/// One laid-out spine item.
#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    pub href: Option<String>,
    pub first_block: i32,
    pub block_count: i32,
    pub first_page: i32,
    pub page_count: i32,
}

/// The index. Strings are Option because the app writes null and empty QStrings differently
/// (fontName is null on a desktop import).
#[derive(Debug, Clone, PartialEq)]
pub struct Index {
    pub page_size: (f64, f64),
    pub text_scale: f64,
    pub margins: f64,
    pub line_height: f64,
    /// Qt::Alignment; 8 is AlignJustify.
    pub alignment: i32,
    pub font_name: Option<String>,
    pub toc: Vec<TocEntry>,
    pub fragments: Vec<Fragment>,
}

impl Index {
    /// The page count, FUN_1406e93a0: 0 without fragments, else the last one's first page plus
    /// its page count.
    pub fn page_count(&self) -> i32 {
        self.fragments.last().map_or(0, |f| f.first_page + f.page_count)
    }

    pub fn write(&self) -> Vec<u8> {
        let mut o = Vec::new();
        put_str(&mut o, Some(MAGIC));
        o.extend(VERSION.to_be_bytes());
        o.extend(self.page_size.0.to_be_bytes());
        o.extend(self.page_size.1.to_be_bytes());
        o.extend(self.text_scale.to_be_bytes());
        o.extend(self.margins.to_be_bytes());
        o.extend(self.line_height.to_be_bytes());
        o.extend(self.alignment.to_be_bytes());
        put_str(&mut o, self.font_name.as_deref());
        o.extend((self.toc.len() as i32).to_be_bytes());
        for t in &self.toc {
            put_str(&mut o, t.title.as_deref());
            put_str(&mut o, t.href.as_deref());
            o.extend(t.page.to_be_bytes());
            o.extend(t.level.to_be_bytes());
        }
        o.extend((self.fragments.len() as i32).to_be_bytes());
        for f in &self.fragments {
            put_str(&mut o, f.href.as_deref());
            for v in [f.first_block, f.block_count, f.first_page, f.page_count] {
                o.extend(v.to_be_bytes());
            }
        }
        o
    }

    /// loadIndex's checks, in its order: the magic, the version, then the page size against
    /// `page_size` with FUN_1400a6640's fuzzy compare. The text settings are returned as read;
    /// initialize compares them with the renderer's exactly. The error texts are the app's
    /// warnings, with the path left out.
    pub fn read(b: &[u8], page_size: (f64, f64)) -> Result<Index> {
        let mut r = Reader { b, pos: 0 };
        let magic = r.string();
        ensure!(magic.as_deref() == Some(MAGIC), "Invalid epub index file");
        let version = r.i32();
        ensure!(version == VERSION, "Invalid version={version} in index");
        let stored = (r.f64(), r.f64());
        if !fuzzy_equal(stored.0, page_size.0) || !fuzzy_equal(stored.1, page_size.1) {
            bail!(
                "Page size mismatch in index: stored={:.0}x{:.0} current={:.0}x{:.0}. Invalidating index for re-pagination.",
                stored.0, stored.1, page_size.0, page_size.1
            );
        }
        let (text_scale, margins, line_height) = (r.f64(), r.f64(), r.f64());
        let alignment = r.i32();
        let font_name = r.string();
        let mut toc = Vec::new();
        for _ in 0..r.i32().max(0) {
            ensure!(!r.at_end(), "Premature end in epub index (in toc)");
            toc.push(TocEntry { title: r.string(), href: r.string(), page: r.i32(), level: r.i32() });
        }
        let mut fragments = Vec::new();
        for _ in 0..r.i32().max(0) {
            ensure!(!r.at_end(), "Premature end in epub index (in fragments)");
            fragments.push(Fragment {
                href: r.string(),
                first_block: r.i32(),
                block_count: r.i32(),
                first_page: r.i32(),
                page_count: r.i32(),
            });
        }
        Ok(Index { page_size: stored, text_scale, margins, line_height, alignment, font_name, toc, fragments })
    }
}

/// FUN_1400a6640: with both values non-zero, |a - b| * 1e12 <= min(|a|, |b|) (qFuzzyCompare's
/// rule); otherwise qFuzzyIsNull(a - b), |a - b| <= 1e-12 (0x1400a665b-0x1400a667b, 1e-12 at
/// 0x14102b6d8). A file cut right after the version reads a stored size of 0 and takes it.
fn fuzzy_equal(a: f64, b: f64) -> bool {
    if a == 0.0 || b == 0.0 {
        return (a - b).abs() <= 1e-12;
    }
    (a - b).abs() * 1e12 <= a.abs().min(b.abs())
}

fn put_str(o: &mut Vec<u8>, s: Option<&str>) {
    match s {
        None => o.extend([0xff; 4]),
        Some(s) => {
            let u: Vec<u16> = s.encode_utf16().collect();
            o.extend(((u.len() * 2) as u32).to_be_bytes());
            for c in u {
                o.extend(c.to_be_bytes());
            }
        }
    }
}

/// QDataStream's reads as loadIndex sees them: it never checks status(), only atEnd() before
/// each list entry, so a read past the end does not fail. qint32 and double read what is left and
/// give 0 (qdatastream.cpp:847-859, 955-970); a QString whose length is cut off reads length 0
/// and is empty, one whose characters are cut off or whose byte length is odd is cleared to null
/// (qstring.cpp:9612-9660). Reading goes on from wherever the device stopped.
struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    /// QIODevice::read: up to n bytes; None when fewer were there (they are consumed anyway).
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let end = (self.pos + n).min(self.b.len());
        let s = &self.b[self.pos..end];
        self.pos = end;
        (s.len() == n).then_some(s)
    }
    fn at_end(&self) -> bool {
        self.pos >= self.b.len()
    }
    fn i32(&mut self) -> i32 {
        self.take(4).map_or(0, |b| i32::from_be_bytes(b.try_into().unwrap()))
    }
    fn f64(&mut self) -> f64 {
        self.take(8).map_or(0.0, |b| f64::from_be_bytes(b.try_into().unwrap()))
    }
    fn string(&mut self) -> Option<String> {
        // readQSizeType: a quint32; 0xffffffff is null. 0xfffffffe would announce a 64-bit
        // length, which no index the app writes reaches.
        let n = self.i32() as u32;
        if n == 0xffff_ffff {
            return None;
        }
        if n == 0 {
            return Some(String::new());
        }
        if n & 1 == 1 {
            return None;
        }
        let u: Vec<u16> = self.take(n as usize)?.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        Some(String::from_utf16_lossy(&u))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop() -> Index {
        Index {
            page_size: (1404.0, 1872.0),
            text_scale: 1.0,
            margins: 125.0,
            line_height: 100.0,
            alignment: 8,
            font_name: None,
            toc: Vec::new(),
            fragments: Vec::new(),
        }
    }

    #[test]
    fn header_bytes_match_the_trace() {
        // epub.md section 2.1's example: the 86 bytes before fragmentCount, then a 0 count.
        let hex = "0000001a0072004d002000650070007500620020\
                   0069006e0064006500780000000240 95f00000000000\
                   409d4000000000003ff0000000000000405f400000000000\
                   40590000000000000000000 8ffffffff0000000000000000"
            .replace([' ', '\n'], "");
        let want: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let got = desktop().write();
        assert_eq!(got.len(), 86 + 4);
        assert_eq!(got, want);
    }

    #[test]
    fn round_trip_and_page_count() {
        let mut i = desktop();
        i.font_name = Some(String::new());
        i.toc.push(TocEntry { title: Some("Chapter \u{e9}".into()), href: Some("OEBPS/ch1.xhtml#a".into()), page: 3, level: 1 });
        i.fragments.push(Fragment { href: Some("OEBPS/ch1.xhtml".into()), first_block: 0, block_count: 40, first_page: 0, page_count: 5 });
        i.fragments.push(Fragment { href: Some("OEBPS/ch2.xhtml".into()), first_block: 40, block_count: 12, first_page: 5, page_count: 2 });
        let b = i.write();
        assert_eq!(Index::read(&b, (1404.0, 1872.0)).unwrap(), i);
        assert_eq!(i.page_count(), 7);
        assert_eq!(desktop().page_count(), 0);
        // An empty non-null QString is 00 00 00 00.
        assert_eq!(&b[86 - 8..86 - 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn checks_in_the_app_order() {
        let b = desktop().write();
        let mut bad = b.clone();
        bad[5] = b'X';
        assert_eq!(Index::read(&bad, (1404.0, 1872.0)).unwrap_err().to_string(), "Invalid epub index file");
        let mut bad = b.clone();
        bad[33] = 3;
        assert_eq!(Index::read(&bad, (1404.0, 1872.0)).unwrap_err().to_string(), "Invalid version=3 in index");
        assert!(Index::read(&b, (1404.0, 1872.0000000001)).is_ok());
        assert!(Index::read(&b, (1404.0, 1873.0)).unwrap_err().to_string().starts_with("Page size mismatch in index: stored=1404x1872 current=1404x1873."));
        // A fragment count with nothing after it fails at atEnd().
        let mut short = b.clone();
        short.truncate(short.len() - 4);
        short.extend(1i32.to_be_bytes());
        assert_eq!(Index::read(&short, (1404.0, 1872.0)).unwrap_err().to_string(), "Premature end in epub index (in fragments)");
        // A fragment cut inside is accepted, as the app never checks status(): its href is read,
        // then the ints run out and read 0.
        let mut cut = b.clone();
        cut.truncate(cut.len() - 4);
        cut.extend(1i32.to_be_bytes());
        cut.extend(2u32.to_be_bytes());
        cut.extend([0, b'a', 0, 0]);
        let i = Index::read(&cut, (1404.0, 1872.0)).unwrap();
        assert_eq!(i.fragments, vec![Fragment { href: Some("a".into()), first_block: 0, block_count: 0, first_page: 0, page_count: 0 }]);
        // An empty file fails on the magic (an empty string).
        assert_eq!(Index::read(&[], (1404.0, 1872.0)).unwrap_err().to_string(), "Invalid epub index file");
    }
}
