//! QImageReader(QBuffer).size() for the image formats the app's Qt reads, as FUN_140710b40
//! asks it for an `<img>` missing a width or height (docs/traces/epub-css-matcher.md 8 step 3).
//! With no format given, QImageReader::createReadHandler (qimagereader.cpp:296-390) asks the
//! plugins the app ships (extracted/<version>/app/imageformats: gif, ico, jpeg, svg, in that
//! order) whether they can read the data, then the handlers built into Qt6Gui in their enum
//! order: PNG, BMP, PPM/PGM/PBM, XBM, XPM. The first taker answers the Size option from its
//! header (qimagereader.cpp:822); a failed header, or data nobody takes, gives QSize(), that is
//! (-1, -1). Checked against the app's own DLLs by scripts/compare-epub-qt.sh image.
//!
//! PNG and JPEG are sized by the libraries Qt bundles, and the DLLs carry the same versions
//! (the version strings in Qt6Gui.dll and qjpeg.dll): libpng 1.6.56 runs png_read_info up to
//! the first IDAT, libjpeg-turbo 3.1.4 runs jpeg_read_header then jpeg_calc_output_dimensions.
//! Only their fatal errors are ported; warnings and benign errors (the defaults when reading)
//! never stop a header.
//!
//! The svg plugin takes data QSvgTinyDocument::isLikelySvg accepts and answers
//! QSvgRenderer::defaultSize (svg::default_size). Not ported: gzip-compressed SVG, and a root
//! whose size would come from its content's bounds; `qimage_size_checked` gives Err for those
//! and `qimage_size` (-1, -1).

pub const INVALID: (i32, i32) = (-1, -1);

/// QSvgTinyDocument::isLikelySvg (qsvgtinydocument.cpp:550) without the gzip branch:
/// at least 8 bytes, and the first 4096 read as text (QTextStream: UTF-8 unless a BOM says
/// otherwise; UTF-16 is not ported), trimmed, starting with `<svg` or `<!DOCTYPE svg`, or with
/// `<?xml` or `<!--` and containing either (hasSvgHeader, line 50).
fn likely_svg(data: &[u8]) -> bool {
    if data.len() < 8 {
        return false;
    }
    let head = &data[..data.len().min(4096)];
    let head = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    let text = String::from_utf8_lossy(head);
    let t = text.trim_matches(|c: char| super::dom::qt_is_space(c));
    if t.starts_with("<svg") || t.starts_with("<!DOCTYPE svg") {
        return true;
    }
    (t.starts_with("<?xml") || t.starts_with("<!--")) && (t.contains("<!DOCTYPE svg") || t.contains("<svg"))
}

pub fn qimage_size(data: &[u8]) -> (i32, i32) {
    qimage_size_checked(data).unwrap_or(INVALID)
}

/// QImageReader::size() with the app's handlers in their order; Err where the svg plugin would
/// take the data and the port cannot size it.
pub fn qimage_size_checked(data: &[u8]) -> Result<(i32, i32), &'static str> {
    if data.starts_with(&[0x1f, 0x8b]) && data.len() >= 8 {
        // The gif, ico and jpeg plugins pass on it; isLikelySvg would inflate it.
        return Err("a gzip-compressed SVG");
    }
    Ok(if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        gif(data)
    } else if let Some(size) = ico(data) {
        size
    } else if data.starts_with(&[0xff, 0xd8]) {
        jpeg(data).unwrap_or(INVALID)
    } else if likely_svg(data) {
        super::svg::default_size(data)?
    } else if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        png(data).unwrap_or(INVALID)
    } else if data.starts_with(b"BM") {
        bmp(data)
    } else if data.len() >= 2 && data[0] == b'P' && (b'1'..=b'6').contains(&data[1]) {
        ppm(data).unwrap_or(INVALID)
    } else if let Some(size) = xbm(data) {
        size
    } else if data.starts_with(b"/* XPM") {
        xpm(data).unwrap_or(INVALID)
    } else {
        INVALID
    })
}

/// A read cursor over the buffer, as QBuffer's read/getChar/readLine see it.
struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(s)
    }

    fn be32(&mut self) -> Option<u32> {
        self.take(4).map(|s| u32::from_be_bytes(s.try_into().unwrap()))
    }

    fn get(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }

    /// QIODevice::readLine(buf, max): up to max - 1 bytes, through the first '\n'; None at the end.
    fn read_line(&mut self, max: usize) -> Option<&'a [u8]> {
        let rest = &self.b[self.i..];
        if rest.is_empty() {
            return None;
        }
        let n = rest.iter().take(max - 1).position(|&c| c == b'\n').map_or(rest.len().min(max - 1), |p| p + 1);
        self.take(n)
    }
}

/// QtMiscUtils / ascii_isspace: \t \n \v \f \r and space.
fn ascii_space(c: u8) -> bool {
    matches!(c, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
}

/// The PNG chunks libpng 1.6.56 has a handler for (pngpriv.h PNG_KNOWN_CHUNKS, all compiled in
/// per Qt's pnglibconf.h), less acTL, fcTL and fdAT, whose handlers are NULL: those go to
/// png_handle_unknown, like an unknown chunk.
const PNG_HANDLED: [&[u8; 4]; 25] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"bKGD", b"cHRM", b"cICP", b"cLLI", b"eXIf", b"gAMA", b"hIST", b"iCCP", b"iTXt",
    b"mDCV", b"oFFs", b"pCAL", b"pHYs", b"sBIT", b"sCAL", b"sPLT", b"sRGB", b"tEXt", b"tIME", b"tRNS", b"zTXt",
];

/// libpng png_read_info as Qt's readPngHeader runs it, up to the first IDAT's header. Qt's read
/// callback (iod_read_fn) png_errors on a short read, so every chunk before IDAT must be whole.
/// The fatal cases (pngrutil.c png_read_chunk_header, png_handle_chunk, png_handle_IHDR and
/// PLTE, png_check_IHDR, png_set_PLTE): a length over 2^31-1; a chunk name that is not four
/// letters with an uppercase third; a critical chunk with a bad CRC; any critical chunk but
/// IHDR, PLTE and IDAT before the first IDAT (IEND is out of place there, others unhandled);
/// a known chunk before IHDR; a second IHDR; IDAT without IHDR, or without PLTE in a palette
/// image; a PLTE that is bad in a palette image or empty in any image. Ancillary chunks only
/// warn, but a non-palette image drops its PLTE when a good tRNS or bKGD came first.
fn png(b: &[u8]) -> Option<(i32, i32)> {
    let mut r = Cursor { b, i: 8 };
    let crc = |name: &[u8], data: &[u8]| {
        let mut c = flate2::Crc::new();
        c.update(name);
        c.update(data);
        c.sum()
    };
    // (width, height, bit depth, colour type) once IHDR is read.
    let mut ihdr: Option<(u32, u32, u8, u8)> = None;
    let (mut plte, mut trns, mut bkgd) = (false, false, false);
    loop {
        let len = r.be32()?;
        let name = r.take(4)?;
        if len > 0x7fff_ffff {
            return None;
        }
        // check_chunk_name: bytes 1, 2 and 4 any-case letters, byte 3 uppercase.
        if !name.iter().enumerate().all(|(k, &c)| if k == 2 { c.is_ascii_uppercase() } else { c.is_ascii_alphabetic() }) {
            return None;
        }
        let critical = name[0] & 0x20 == 0;
        if name == b"IDAT" {
            let (w, h, _, color) = ihdr?;
            if color == 3 && !plte {
                return None;
            }
            return Some((w as i32, h as i32));
        }
        let data = r.take(len as usize)?;
        let crc_ok = r.be32()? == crc(name, data);
        let known = PNG_HANDLED.iter().any(|k| *k == name);
        if critical && !(name == b"IHDR" || name == b"PLTE") {
            // IEND before IDAT is out of place; any other critical chunk is unhandled.
            return None;
        }
        if !known {
            continue;
        }
        if name == b"IHDR" {
            if ihdr.is_some() || len != 13 || !crc_ok {
                return None;
            }
            let (w, h) = (u32::from_be_bytes(data[0..4].try_into().unwrap()), u32::from_be_bytes(data[4..8].try_into().unwrap()));
            let (depth, color, comp, filter, interlace) = (data[8], data[9], data[10], data[11], data[12]);
            let depth_ok = match color {
                0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
                3 => matches!(depth, 1 | 2 | 4 | 8),
                2 | 4 | 6 => matches!(depth, 8 | 16),
                _ => false,
            };
            // png_get_uint_31, then png_check_IHDR with the 1,000,000 user limits
            // (pnglibconf.h PNG_USER_WIDTH_MAX, PNG_USER_HEIGHT_MAX).
            if w == 0 || h == 0 || w > 1_000_000 || h > 1_000_000 || !depth_ok || comp != 0 || filter != 0 || interlace > 1 {
                return None;
            }
            ihdr = Some((w, h, depth, color));
            continue;
        }
        let (_, _, depth, color) = ihdr?;
        match name {
            b"PLTE" => {
                let bad = plte || color & 2 == 0 || len > 768 || len % 3 != 0;
                if color == 3 {
                    // Every PLTE error is fatal in a palette image, and so is its CRC.
                    if bad || !crc_ok || len == 0 {
                        return None;
                    }
                    plte = true;
                } else if !(bad || trns || bkgd) {
                    // png_set_PLTE refuses an empty palette whatever the image.
                    if len == 0 {
                        return None;
                    }
                    plte = true;
                }
            }
            // Counted as seen only when handled without error (png_file_add_chunk).
            b"tRNS" if !trns && crc_ok => trns = (color == 0 && len == 2) || (color == 2 && len == 6),
            b"bKGD" if !bkgd && crc_ok && color != 3 => {
                let ok = if color & 2 != 0 {
                    len == 6 && (depth > 8 || (data[0] == 0 && data[2] == 0 && data[4] == 0))
                } else {
                    len == 2 && (depth > 8 || (data[0] == 0 && u32::from(data[1]) < 1 << depth))
                };
                bkgd = ok;
            }
            _ => {}
        }
    }
}

/// The byte stream libjpeg reads through Qt's source manager (qjpeghandler.cpp): the whole
/// buffer, then a fake EOI (FF D9) for every refill after the end, so past the data the bytes
/// are FF D9 FF D9 ... and a skip runs on into them.
struct JpegStream<'a> {
    b: &'a [u8],
    i: usize,
}

impl JpegStream<'_> {
    fn byte(&mut self) -> u8 {
        let v = match self.b.get(self.i) {
            Some(&v) => v,
            None if (self.i - self.b.len()).is_multiple_of(2) => 0xff,
            None => 0xd9,
        };
        self.i += 1;
        v
    }

    fn be16(&mut self) -> i32 {
        let hi = self.byte() as i32;
        hi << 8 | self.byte() as i32
    }

    fn skip(&mut self, n: i32) {
        if n > 0 {
            self.i += n as usize;
        }
    }
}

/// What get_sof keeps: the components as (id, sampling factors).
struct Frame {
    lossless: bool,
    precision: i32,
    h: i32,
    w: i32,
    comps: Vec<(u8, u8)>,
}

/// libjpeg-turbo 3.1.4 jpeg_read_header(TRUE) (jdmarker.c read_markers, jdinput.c
/// consume_markers and initial_setup), then jpeg_calc_output_dimensions at scale 1, which
/// gives the frame size. Every ERREXIT on the way is ported; warnings are not errors.
fn jpeg(b: &[u8]) -> Option<(i32, i32)> {
    let mut s = JpegStream { b, i: 0 };
    // first_marker: SOI with nothing before it.
    if s.byte() != 0xff || s.byte() != 0xd8 {
        return None;
    }
    let mut sof: Option<Frame> = None;
    loop {
        // next_marker: skip non-FF bytes, then fill FFs; FF 00 is stuffing.
        let mut c = s.byte();
        let m = loop {
            while c != 0xff {
                c = s.byte();
            }
            while c == 0xff {
                c = s.byte();
            }
            if c != 0 {
                break c;
            }
            c = s.byte();
        };
        match m {
            // A second SOI, an EOI before SOS (JERR_SOF_NO_SOS or JERR_NO_IMAGE), the
            // unsupported SOFs (5-7, 13-15) and JPG.
            0xd8 | 0xd9 | 0xc5..=0xc8 | 0xcd..=0xcf => return None,
            0xc0..=0xc3 | 0xc9..=0xcb => {
                if sof.is_some() {
                    return None;
                }
                let len = s.be16();
                let precision = s.byte() as i32;
                let (h, w) = (s.be16(), s.be16());
                let n = s.byte() as i32;
                if h == 0 || w == 0 || n == 0 || len - 8 != n * 3 {
                    return None;
                }
                let comps = (0..n)
                    .map(|_| {
                        let id = s.byte();
                        let sampling = s.byte();
                        s.byte();
                        (id, sampling)
                    })
                    .collect();
                sof = Some(Frame { lossless: matches!(m, 0xc3 | 0xcb), precision, h, w, comps });
            }
            0xda => {
                let Frame { lossless, precision, h, w, comps } = sof?;
                let len = s.be16();
                let n = s.byte() as i32;
                if len != n * 2 + 6 || !(1..=4).contains(&n) {
                    return None;
                }
                // get_sos finds a component among the first four whose *scan slot of the same
                // index* is still free, then refuses one already in the scan.
                let mut cur: [Option<usize>; 4] = [None; 4];
                for i in 0..n as usize {
                    let cc = s.byte();
                    s.byte();
                    let ci = (0..comps.len().min(4)).find(|&ci| comps[ci].0 == cc && cur[ci].is_none())?;
                    cur[i] = Some(ci);
                    if cur[..i].contains(&Some(ci)) {
                        return None;
                    }
                }
                // initial_setup.
                if h > 65500 || w > 65500 {
                    return None;
                }
                if (lossless && !(2..=16).contains(&precision)) || (!lossless && precision != 8 && precision != 12) {
                    return None;
                }
                if comps.len() > 10 || comps.iter().any(|&(_, f)| !(1..=4).contains(&(f >> 4)) || !(1..=4).contains(&(f & 15))) {
                    return None;
                }
                return Some((w, h));
            }
            0xcc => {
                // get_dac
                let mut len = s.be16() - 2;
                while len > 0 {
                    let (index, value) = (s.byte(), s.byte());
                    len -= 2;
                    if index >= 32 || (index < 16 && (value & 15) > (value >> 4)) {
                        return None;
                    }
                }
                if len != 0 {
                    return None;
                }
            }
            0xc4 => {
                // get_dht
                let mut len = s.be16() - 2;
                while len > 16 {
                    let mut index = s.byte();
                    let count: i32 = (0..16).map(|_| s.byte() as i32).sum();
                    len -= 17;
                    if count > 256 || count > len {
                        return None;
                    }
                    s.skip(count);
                    len -= count;
                    if index & 0x10 != 0 {
                        index -= 0x10;
                    }
                    if index >= 4 {
                        return None;
                    }
                }
                if len != 0 {
                    return None;
                }
            }
            0xdb => {
                // get_dqt
                let mut len = s.be16() - 2;
                while len > 0 {
                    let n = s.byte();
                    if n & 15 >= 4 {
                        return None;
                    }
                    let wide = n >> 4 != 0;
                    s.skip(if wide { 128 } else { 64 });
                    len -= if wide { 129 } else { 65 };
                }
                if len != 0 {
                    return None;
                }
            }
            0xdd => {
                // get_dri
                if s.be16() != 4 {
                    return None;
                }
                s.be16();
            }
            // APPn and COM (saved, examined or skipped, all reading length - 2 bytes) and DNL.
            0xe0..=0xef | 0xfe | 0xdc => {
                let len = s.be16();
                s.skip(len - 2);
            }
            // RSTn and TEM have no parameters.
            0xd0..=0xd7 | 0x01 => {}
            // JERR_UNKNOWN_MARKER: DHP, EXP, JPGn, reserved.
            _ => return None,
        }
    }
}

/// QGIFFormat::scan (qgifhandler.cpp) up to the first image descriptor: the logical screen
/// size, replaced by the frame's right and bottom edge when it is 0 or more than ten times the
/// frame (and over 200).
fn gif(b: &[u8]) -> (i32, i32) {
    let le = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]) as i32);
    let (Some(mut w), Some(mut h), Some(&flags)) = (le(6), le(8), b.get(10)) else { return INVALID };
    let mut i = 13;
    if flags & 0x80 != 0 {
        i += 3 * (2usize << (flags & 7));
    }
    loop {
        match b.get(i) {
            Some(0x2c) => {
                let (Some(left), Some(top), Some(fw), Some(fh), Some(_)) = (le(i + 1), le(i + 3), le(i + 5), le(i + 7), b.get(i + 9)) else {
                    return INVALID;
                };
                if w / 10 > fw.max(200) {
                    w = -1;
                }
                if h / 10 > fh.max(200) {
                    h = -1;
                }
                if w <= 0 {
                    w = left + fw;
                }
                if h <= 0 {
                    h = top + fh;
                }
                return (w, h);
            }
            Some(0x21) => {
                i += 2;
                loop {
                    let Some(&n) = b.get(i) else { return INVALID };
                    i += 1 + n as usize;
                    if n == 0 {
                        break;
                    }
                }
            }
            _ => return INVALID,
        }
    }
}

/// QBmpHandler::readHeader: the file header, then the info header (a size of 40, 64, 108 or 124,
/// of which the QDataStream reads 40, 40, 108 and 124 bytes; any other size is the old 12-byte
/// form), checked by read_dib_infoheader. The height is returned as stored, negative for a
/// top-down bitmap.
fn bmp(b: &[u8]) -> (i32, i32) {
    let le32 = |i: usize| b.get(i..i + 4).map(|s| i32::from_le_bytes(s.try_into().unwrap()));
    let le16 = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let Some(size) = le32(14) else { return INVALID };
    let (w, h, planes, bits, comp);
    if matches!(size, 40 | 64 | 108 | 124) {
        // The OS/2 header's 64 bytes are read as the 40 of BMP_WIN.
        if b.len() < 14 + if size == 64 { 40 } else { size as usize } {
            return INVALID;
        }
        (w, h, planes, bits, comp) = (le32(18).unwrap(), le32(22).unwrap(), le16(26).unwrap(), le16(28).unwrap(), le32(30).unwrap());
    } else {
        if b.len() < 26 {
            return INVALID;
        }
        let s16 = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]) as i32;
        (w, h, planes, bits, comp) = (s16(18), s16(20), le16(22).unwrap(), le16(24).unwrap(), 0);
    }
    if !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) || planes != 1 || comp > 3 {
        return INVALID;
    }
    if !(comp == 0 || (bits == 4 && comp == 2) || (bits == 8 && comp == 1) || (matches!(bits, 16 | 32) && comp == 3)) {
        return INVALID;
    }
    if h == i32::MIN || w <= 0 || h == 0 || (w as u64) * (h.unsigned_abs() as u64) > 16384 * 16384 {
        return INVALID;
    }
    (w, h)
}


/// The ico plugin (qicohandler.cpp ICOReader::canRead, then option(Size) for icon 0). ICO has
/// no magic, so canRead checks the directory and its first entry; the size is that entry's,
/// 0 meaning 256.
fn ico(b: &[u8]) -> Option<(i32, i32)> {
    let le16 = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    if b.len() < 22 {
        return None;
    }
    let (reserved, kind) = (le16(0), le16(2));
    let (planes, bits) = (le16(10), le16(12));
    let bytes_in_res = u32::from_le_bytes(b[14..18].try_into().unwrap());
    let probably_ico = reserved == 0
        && (kind == 1 || kind == 2)
        && b[9] == 0
        && (planes <= 1 || kind == 2)
        && (bits <= 32 || kind == 2)
        && bytes_in_res >= 40;
    let side = |v: u8| if v == 0 { 256 } else { v as i32 };
    probably_ico.then(|| (side(b[6]), side(b[7])))
}

/// qppmhandler.cpp read_pbm_header: "P1" to "P6" and a space, then the width, the height and
/// (but for PBM) the maximum value, each read by read_pbm_int.
fn ppm(b: &[u8]) -> Option<(i32, i32)> {
    if b.len() < 3 || !b[1].is_ascii_digit() || !ascii_space(b[2]) {
        return None;
    }
    let mut c = Cursor { b, i: 3 };
    let mut ok = true;
    let w = read_pbm_int(&mut c, &mut ok);
    let h = read_pbm_int(&mut c, &mut ok);
    let mcc = if matches!(b[1], b'1' | b'4') { 1 } else { read_pbm_int(&mut c, &mut ok) };
    (ok && (1..=32767).contains(&w) && (1..=32767).contains(&h) && (1..=0xffff).contains(&mcc)).then_some((w, h))
}

/// discard_pbm_line: through the next '\n', or to the end.
fn discard_line(c: &mut Cursor) {
    while let Some(ch) = c.get() {
        if ch == b'\n' {
            break;
        }
    }
}

/// read_pbm_int: spaces and '#' comments before the number, digits, then one more character
/// eaten (a '#' there takes its line with it). Overflow gives -1.
fn read_pbm_int(c: &mut Cursor, ok: &mut bool) -> i32 {
    let mut val: i32 = -1;
    let mut overflow = false;
    while let Some(ch) = c.get() {
        let digit = ch.is_ascii_digit();
        if val != -1 {
            if digit {
                let d = (ch - b'0') as i32;
                if val <= (i32::MAX - d) / 10 {
                    val = 10 * val + d;
                } else {
                    overflow = true;
                }
                continue;
            }
            if ch == b'#' {
                discard_line(c);
            }
            break;
        }
        if digit {
            val = (ch - b'0') as i32;
        } else if ascii_space(ch) {
            continue;
        } else if ch == b'#' {
            discard_line(c);
        } else {
            break;
        }
    }
    if val < 0 {
        *ok = false;
    }
    if overflow { -1 } else { val }
}

/// QXbmHandler::canRead parses the whole image (read_xbm_image), so this does too:
/// read_xbm_header's two `#define` lines, then read_xbm_body's hex bytes, a short body being
/// fine. Lines are QIODevice::readLine's of at most 299 bytes, and strstr stops at a NUL.
fn xbm(b: &[u8]) -> Option<(i32, i32)> {
    const MAX_LINE: usize = 300;
    let mut c = Cursor { b, i: 0 };
    // Skip lines up to one starting with '#'; a long line or 4 KB of them means not XBM.
    let mut total = 0;
    let first = loop {
        let line = c.read_line(MAX_LINE)?;
        if line.len() >= MAX_LINE - 1 {
            return None;
        }
        total += line.len();
        if total >= 4096 {
            return None;
        }
        if line[0] == b'#' {
            break line;
        }
    };
    let w = parse_define(first);
    let h = c.read_line(MAX_LINE).map_or(0, parse_define);
    if !(1..=32767).contains(&w) || !(1..=32767).contains(&h) {
        return None;
    }
    // read_xbm_body: find the first line with "0x", then read bytes until h rows are full.
    let c_str = |line: &[u8], from: usize| -> Option<usize> {
        let end = line[from..].iter().position(|&ch| ch == 0).map_or(line.len(), |p| from + p);
        line[from..end].windows(2).position(|x| x == b"0x").map(|p| from + p)
    };
    let (mut line, mut p) = loop {
        let line = c.read_line(MAX_LINE)?;
        if let Some(p) = c_str(line, 0) {
            break (line, Some(p));
        }
    };
    let row_bytes = (w + 7) / 8;
    let (mut x, mut y) = (0, 0);
    while y < h {
        match p {
            Some(q) if q + 3 < line.len() => {
                let hex = |ch: u8| (ch as char).to_digit(16);
                if hex(line[q + 2]).is_none() || hex(line[q + 3]).is_none() {
                    return None;
                }
                x += 1;
                if x == row_bytes {
                    y += 1;
                    if y < h {
                        x = 0;
                    }
                }
                p = c_str(line, q + 2);
            }
            _ => {
                let Some(next) = c.read_line(MAX_LINE) else { break };
                line = next;
                p = c_str(line, 0);
            }
        }
    }
    Some((w, h))
}

/// read_xbm_header's parseDefine: "#define", blanks, a name of letters, digits, '_' and '.',
/// blanks, then QByteArray::toInt of the rest of the line less its last byte (the '\n').
/// The scans stop at a NUL, as the C string does; the number's bytes do not.
fn parse_define(line: &[u8]) -> i32 {
    let at = |i: usize| line.get(i).copied().filter(|&c| c != 0);
    if !line.starts_with(b"#define") {
        return 0;
    }
    let mut i = 7;
    while at(i).is_some_and(|c| c == b' ' || c == b'\t') {
        i += 1;
    }
    while at(i).is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'.') {
        i += 1;
    }
    while at(i).is_some_and(|c| c == b' ' || c == b'\t') {
        i += 1;
    }
    let end = line.len() - 1;
    if end < i {
        return 0;
    }
    qbytearray_to_int(&line[i..end])
}

/// QByteArray::toInt(): leading spaces, a sign, decimal digits, then only spaces until the end
/// or a NUL; anything else, or a value outside int, gives 0.
fn qbytearray_to_int(s: &[u8]) -> i32 {
    let mut i = 0;
    while i < s.len() && ascii_space(s[i]) {
        i += 1;
    }
    let negative = s.get(i) == Some(&b'-');
    if negative || s.get(i) == Some(&b'+') {
        i += 1;
    }
    let start = i;
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return 0;
    }
    let digits = &s[start..i];
    while i < s.len() && s[i] != 0 && ascii_space(s[i]) {
        i += 1;
    }
    if i < s.len() && s[i] != 0 {
        return 0;
    }
    let Some(v) = std::str::from_utf8(digits).ok().and_then(|d| d.parse::<i64>().ok()) else { return 0 };
    i32::try_from(if negative { -v } else { v }).unwrap_or(0)
}

/// qxpmhandler.cpp read_xpm_header: the first quoted string, read with
/// sscanf("%d %d %d %d") as a C string, then the sanity limits.
fn xpm(b: &[u8]) -> Option<(i32, i32)> {
    let open = b.iter().position(|&c| c == b'"')? + 1;
    let close = open + b[open..].iter().position(|&c| c == b'"')?;
    let s = &b[open..close];
    let s = &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())];
    let mut i = 0;
    let mut v = [0i32; 4];
    for x in &mut v {
        *x = scanf_int(s, &mut i)?;
    }
    let [w, h, ncols, cpp] = v;
    ((1..=32767).contains(&w) && (1..=32767).contains(&h) && (1..=64 * 64 * 64 * 64).contains(&ncols) && (1..=15).contains(&cpp))
        .then_some((w, h))
}

/// One "%d" of the MSVC runtime's sscanf: C-locale spaces, a sign, digits, accumulated modulo
/// 2^64 and stored as int (so modulo 2^32).
fn scanf_int(s: &[u8], i: &mut usize) -> Option<i32> {
    while *i < s.len() && (s[*i] == b' ' || (b'\t'..=b'\r').contains(&s[*i])) {
        *i += 1;
    }
    let negative = s.get(*i) == Some(&b'-');
    if negative || s.get(*i) == Some(&b'+') {
        *i += 1;
    }
    let start = *i;
    let mut v: u64 = 0;
    while *i < s.len() && s[*i].is_ascii_digit() {
        v = v.wrapping_mul(10).wrapping_add((s[*i] - b'0') as u64);
        *i += 1;
    }
    if *i == start {
        return None;
    }
    Some(if negative { v.wrapping_neg() } else { v } as u32 as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An SVG file as an img: qsvg's defaultSize (QSvgTinyDocument::size): width and height
    /// when both are positive (a pt length kept in points, a percentage of the viewBox),
    /// otherwise the viewBox's size; data the renderer cannot load is (-1, -1).
    #[test]
    fn svg_file_sizes() {
        let s = |t: &str| qimage_size_checked(t.as_bytes());
        let gz: &[u8] = &[0x1f, 0x8b, 8, 0, 0, 0, 0, 0];
        assert_eq!(s(r#"<svg width="120" height="80" viewBox="0 0 10 10"/>"#), Ok((120, 80)));
        assert_eq!(s(r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300.4 150.6"></svg>"#), Ok((300, 151)));
        assert_eq!(s(r#"<svg width="72pt" height="1in" viewBox="0 0 5 5"/>"#), Ok((72, 90)));
        assert_eq!(s(r#"<svg width="50%" height="20" viewBox="0 0 300 100"/>"#), Ok((150, 20)));
        assert_eq!(s(r#"<svg width="40" viewBox="0 0 300 100"/>"#), Ok((300, 100)), "one length alone is ignored");
        assert_eq!(s(r#"<svg width="40" height="30"/>"#), Ok((40, 30)));
        assert_eq!(s("  <!DOCTYPE svg><svg width='9' height='7'/>"), Ok((9, 7)));
        assert_eq!(s("<svg><unclosed"), Ok(INVALID), "not loadable");
        assert!(s("<svg><rect width='3' height='3'/></svg>").is_err(), "size from the content's bounds");
        assert_eq!(s("<html><body/></html>"), Ok(INVALID), "not taken by the svg plugin");
        assert!(qimage_size_checked(gz).is_err());
    }

    fn png_file(w: u32, h: u32, color: u8, depth: u8, extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let chunk = |kind: &[u8; 4], data: &[u8]| {
            let mut c = flate2::Crc::new();
            c.update(kind);
            c.update(data);
            let mut v = (data.len() as u32).to_be_bytes().to_vec();
            v.extend_from_slice(kind);
            v.extend_from_slice(data);
            v.extend_from_slice(&c.sum().to_be_bytes());
            v
        };
        let mut f = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[depth, color, 0, 0, 0]);
        f.extend(chunk(b"IHDR", &ihdr));
        for (k, d) in extra {
            f.extend(chunk(k, d));
        }
        f.extend(chunk(b"IDAT", &[0]));
        f
    }

    #[test]
    fn png_sizes() {
        // A real encoder's output, through the png crate.
        let mut real = Vec::new();
        {
            let mut e = png::Encoder::new(&mut real, 300, 120);
            e.set_color(png::ColorType::Rgb);
            e.write_header().unwrap().write_image_data(&vec![0; 300 * 120 * 3]).unwrap();
        }
        assert_eq!(qimage_size(&real), (300, 120));
        assert_eq!(qimage_size(&png_file(5, 7, 6, 8, &[])), (5, 7));
        assert_eq!(qimage_size(&png_file(1_000_001, 7, 6, 8, &[])), INVALID);
        assert_eq!(qimage_size(&png_file(5, 7, 2, 4, &[])), INVALID);
        assert_eq!(qimage_size(&png_file(5, 7, 3, 8, &[])), INVALID);
        assert_eq!(qimage_size(&png_file(5, 7, 3, 8, &[(b"PLTE", vec![0, 0, 0])])), (5, 7));
        let mut bad = png_file(5, 7, 6, 8, &[]);
        bad[29] ^= 1;
        assert_eq!(qimage_size(&bad), INVALID);
        assert_eq!(qimage_size(&png_file(5, 7, 6, 8, &[])[..33]), INVALID);
        // Qt's answers (compare-epub-qt.sh image): an unknown ancillary chunk may come first,
        // a known one may not; an unknown critical chunk or an early IEND stops the header.
        let mut first = png_file(5, 7, 6, 8, &[]);
        let ihdr: Vec<u8> = first.drain(8..33).collect();
        let mut late = png_file(5, 7, 6, 8, &[(b"abCd", vec![1])]);
        late.drain(8..33);
        late.splice(21..21, ihdr);
        assert_eq!(qimage_size(&late), (5, 7));
        assert_eq!(qimage_size(&png_file(5, 7, 6, 8, &[(b"ABCD", vec![1])])), INVALID);
        assert_eq!(qimage_size(&png_file(5, 7, 6, 8, &[(b"IEND", vec![])])), INVALID);
        assert_eq!(qimage_size(&png_file(5, 7, 6, 8, &[(b"abcd", vec![1])])), INVALID);
        // PLTE: fatal when empty, in any image; ignored in a grey one, even with a bad CRC.
        assert_eq!(qimage_size(&png_file(5, 7, 2, 8, &[(b"PLTE", vec![])])), INVALID);
        assert_eq!(qimage_size(&png_file(5, 7, 2, 8, &[(b"tRNS", vec![0; 6]), (b"PLTE", vec![])])), (5, 7));
        let mut grey = png_file(5, 7, 0, 8, &[(b"PLTE", vec![0, 0, 0])]);
        grey[47] ^= 1;
        assert_eq!(qimage_size(&grey), (5, 7));
        // A length over 2^31 - 1, here the IDAT's.
        let mut long = png_file(5, 7, 6, 8, &[]);
        long[33] = 0x80;
        assert_eq!(qimage_size(&long), INVALID);
    }

    #[test]
    fn jpeg_sizes() {
        let mut real = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut real).encode(&vec![128; 64 * 40 * 3], 64, 40, image::ExtendedColorType::Rgb8).unwrap();
        assert_eq!(qimage_size(&real), (64, 40));
        // Cut before the start of scan.
        let sos = real.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
        assert_eq!(qimage_size(&real[..sos]), INVALID);
        assert_eq!(qimage_size(&[0xff, 0xd8, 0xff, 0xd9]), INVALID);
        // Hand-built: SOI, SOF (precision, height, width, components), SOS (components).
        let jpeg = |prec: u8, ids: &[u8], scan: &[u8]| {
            let mut j = vec![0xff, 0xd8, 0xff, 0xc0, 0, 8 + 3 * ids.len() as u8, prec, 0, 4, 0, 6, ids.len() as u8];
            for &id in ids {
                j.extend_from_slice(&[id, 0x11, 0]);
            }
            j.extend_from_slice(&[0xff, 0xda, 0, 6 + 2 * scan.len() as u8, scan.len() as u8]);
            for &id in scan {
                j.extend_from_slice(&[id, 0]);
            }
            j.extend_from_slice(&[0, 63, 0]);
            j
        };
        assert_eq!(qimage_size(&jpeg(8, &[1, 2, 3], &[1, 2, 3])), (6, 4));
        assert_eq!(qimage_size(&jpeg(12, &[1], &[1])), (6, 4));
        // A DCT frame is 8 or 12 bits.
        assert_eq!(qimage_size(&jpeg(16, &[1], &[1])), INVALID);
        // get_sos checks the scan slot of the component's own index: 2 then 1 fails.
        assert_eq!(qimage_size(&jpeg(8, &[1, 2, 3], &[1, 3])), (6, 4));
        assert_eq!(qimage_size(&jpeg(8, &[1, 2, 3], &[3, 1])), INVALID);
        // Cut inside the SOF: the bytes after the end read as FF D9 FF D9 ...
        assert_eq!(qimage_size(&jpeg(8, &[1], &[1])[..9]), INVALID);
    }

    #[test]
    fn other_formats() {
        // ICO: the first directory entry, 0 meaning 256.
        let ico = |kind: u16, w: u8, size: u32| {
            let mut v = [0u16.to_le_bytes(), kind.to_le_bytes(), 1u16.to_le_bytes()].concat();
            v.extend_from_slice(&[w, 0, 0, 0, 1, 0, 32, 0]);
            v.extend_from_slice(&size.to_le_bytes());
            v.extend_from_slice(&22u32.to_le_bytes());
            v
        };
        assert_eq!(qimage_size(&ico(1, 16, 40)), (16, 256));
        assert_eq!(qimage_size(&ico(1, 16, 39)), INVALID);
        assert_eq!(qimage_size(&ico(3, 16, 40)), INVALID);
        // PBM/PGM/PPM, comments included.
        assert_eq!(qimage_size(b"P6\n4 3\n255\n"), (4, 3));
        assert_eq!(qimage_size(b"P2\n# c\n4# c\n3 255\n"), (4, 3));
        assert_eq!(qimage_size(b"P4 4 3 "), (4, 3));
        assert_eq!(qimage_size(b"P5 4 3 65536\n"), INVALID);
        assert_eq!(qimage_size(b"P2\n2147483648 3 255\n"), INVALID);
        assert_eq!(qimage_size(b"P7\n4 3\n"), INVALID);
        // XBM is parsed whole; a short body is fine, a bad hex digit is not.
        let xbm = b"/* c */\n#define x_width 9\n#define x_height 2\nstatic char x_bits[] = {\n0x01, 0x02,\n0x03 };\n";
        assert_eq!(qimage_size(xbm), (9, 2));
        assert_eq!(qimage_size(b"#define x_width 4 \n#define x_height 3\n0x0"), (4, 3));
        assert_eq!(qimage_size(b"#define x_width 4\n#define x_height 3\n0x0g\n"), INVALID);
        assert_eq!(qimage_size(b"#define x_width 4x\n#define x_height 3\n0x00\n"), INVALID);
        // XPM: the first quoted string, as sscanf reads it (overflow wraps modulo 2^32).
        assert_eq!(qimage_size(b"/* XPM */\n\"4 3 2 1\""), (4, 3));
        assert_eq!(qimage_size(b"/* XPM */\n\"4294967300 3 1 1\""), (4, 3));
        assert_eq!(qimage_size(b"/* XPM */\n\"4 3 2 16\""), INVALID);
    }

    #[test]
    fn gif_sizes() {
        let mut g = b"GIF89a".to_vec();
        g.extend_from_slice(&[20, 0, 10, 0, 0x80, 0, 0]);
        g.extend_from_slice(&[0; 6]);
        g.extend_from_slice(&[0x21, 0xf9, 4, 0, 0, 0, 0, 0]);
        g.extend_from_slice(&[0x2c, 0, 0, 0, 0, 20, 0, 10, 0, 0]);
        assert_eq!(qimage_size(&g), (20, 10));
        // A zero screen size takes the frame's edge.
        let mut z = b"GIF87a".to_vec();
        z.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0x2c, 3, 0, 4, 0, 20, 0, 10, 0, 0]);
        assert_eq!(qimage_size(&z), (23, 14));
        assert_eq!(qimage_size(b"GIF89a\x14\x00\x0a\x00\x00\x00\x00\x3b"), INVALID);
    }

    #[test]
    fn bmp_sizes() {
        let mut b = b"BM".to_vec();
        b.extend_from_slice(&[0; 12]);
        b.extend_from_slice(&40i32.to_le_bytes());
        b.extend_from_slice(&30i32.to_le_bytes());
        b.extend_from_slice(&(-12i32).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        assert_eq!(qimage_size(&b), (30, -12));
        // An OS/2 header says 64 bytes, but only 40 are read.
        b[14] = 64;
        assert_eq!(qimage_size(&b), (30, -12));
        b[14] = 108;
        assert_eq!(qimage_size(&b), INVALID);
        b[14] = 40;
        b[28] = 2;
        assert_eq!(qimage_size(&b), INVALID);
        assert_eq!(qimage_size(b"not an image"), INVALID);
    }
}
