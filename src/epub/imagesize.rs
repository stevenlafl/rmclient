//! QImageReader(QBuffer).size() for the image formats the app's Qt reads, as FUN_140710b40
//! asks it for an `<img>` missing a width or height (docs/traces/epub-css-matcher.md 8 step 3).
//! The app ships Qt's gif, ico, jpeg and svg plugins (extracted/<version>/app/imageformats);
//! PNG and BMP are built into Qt6Gui. Each handler answers the Size option from its header
//! (qimagereader.cpp:822): PNG from libpng's IHDR, JPEG from libjpeg's output size after
//! jpeg_read_header, GIF from the first image descriptor (QGIFFormat::scan), BMP from the info
//! header (qbmphandler.cpp:72-215). A failed header, or data no handler takes, gives QSize(),
//! that is (-1, -1).
//!
//! Not built: SVG (qsvg's Size is QSvgRenderer::defaultSize), ICO and Qt's XPM, PPM and XBM
//! readers; they give (-1, -1) here. libpng's and libjpeg's header checks are the ones that
//! decide a size; their other errors are not all reproduced.

pub const INVALID: (i32, i32) = (-1, -1);

pub fn qimage_size(data: &[u8]) -> (i32, i32) {
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        png(data)
    } else if data.starts_with(&[0xff, 0xd8]) {
        jpeg(data)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        gif(data)
    } else if data.starts_with(b"BM") {
        bmp(data)
    } else {
        INVALID
    }
}

fn be32(b: &[u8], i: usize) -> Option<u32> {
    b.get(i..i + 4).map(|s| u32::from_be_bytes(s.try_into().unwrap()))
}

/// libpng png_read_info as Qt's readPngHeader runs it: IHDR first and valid
/// (png_check_IHDR, user limits 1,000,000 from pnglibconf.h:224), critical chunks with a good
/// CRC, a PLTE before IDAT for palette images, and an IDAT reached.
fn png(b: &[u8]) -> (i32, i32) {
    let crc_ok = |start: usize, len: usize| {
        let mut c = flate2::Crc::new();
        c.update(&b[start + 4..start + 8 + len]);
        be32(b, start + 8 + len) == Some(c.sum())
    };
    let mut i = 8;
    let (Some(13), Some(b"IHDR")) = (be32(b, i), b.get(i + 4..i + 8).map(|s| <&[u8; 4]>::try_from(s).unwrap())) else {
        return INVALID;
    };
    if b.len() < i + 25 || !crc_ok(i, 13) {
        return INVALID;
    }
    let (w, h) = (be32(b, 16).unwrap(), be32(b, 20).unwrap());
    let (depth, color, comp, filter, interlace) = (b[24], b[25], b[26], b[27], b[28]);
    let depth_ok = match color {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        _ => false,
    };
    if w == 0 || h == 0 || w > 1_000_000 || h > 1_000_000 || !depth_ok || comp != 0 || filter != 0 || interlace > 1 {
        return INVALID;
    }
    i += 25;
    let mut plte = false;
    loop {
        let Some(len) = be32(b, i) else { return INVALID };
        let len = len as usize;
        let Some(kind) = b.get(i + 4..i + 8) else { return INVALID };
        if kind == b"IDAT" {
            break;
        }
        if b.len() < i + 12 + len {
            return INVALID;
        }
        // An ancillary chunk's bad CRC is only a warning (bit 5 of the first byte set).
        if kind[0] & 0x20 == 0 {
            if !crc_ok(i, len) || kind == b"IHDR" || kind == b"IEND" {
                return INVALID;
            }
            if kind == b"PLTE" {
                plte = true;
            }
        }
        i += 12 + len;
    }
    if color == 3 && !plte {
        return INVALID;
    }
    (w as i32, h as i32)
}

/// jpeg_read_header(TRUE) then jpeg_calc_output_dimensions at scale 1: the frame header's
/// size, once a start of scan follows. Hierarchical frames (SOF5-7, 13-15) are refused, as are
/// an empty image and a stream that ends first.
fn jpeg(b: &[u8]) -> (i32, i32) {
    let mut i = 2;
    let mut size = None;
    loop {
        // next_marker: skip anything up to an 0xFF, then fill bytes.
        while i < b.len() && b[i] != 0xff {
            i += 1;
        }
        while i < b.len() && b[i] == 0xff {
            i += 1;
        }
        let Some(&m) = b.get(i) else { return INVALID };
        i += 1;
        match m {
            0xd8 | 0xd9 => return INVALID,
            0x01 | 0xd0..=0xd7 => continue,
            _ => {}
        }
        let Some(len) = b.get(i..i + 2).map(|s| u16::from_be_bytes([s[0], s[1]]) as usize) else { return INVALID };
        if len < 2 || b.len() < i + len {
            return INVALID;
        }
        match m {
            0xc0..=0xc3 | 0xc9..=0xcb => {
                if size.is_some() || len < 8 {
                    return INVALID;
                }
                let h = u16::from_be_bytes([b[i + 3], b[i + 4]]) as i32;
                let w = u16::from_be_bytes([b[i + 5], b[i + 6]]) as i32;
                let comps = b[i + 7] as usize;
                if w == 0 || h == 0 || comps == 0 || len != 8 + comps * 3 {
                    return INVALID;
                }
                size = Some((w, h));
            }
            0xc5..=0xc7 | 0xcd..=0xcf => return INVALID,
            0xda => return size.unwrap_or(INVALID),
            _ => {}
        }
        i += len;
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

/// QBmpHandler::readHeader: the file header, then the info header (40, 64, 108 or 124 bytes, or
/// any other size read as the old 12-byte form), checked by read_dib_infoheader. The height is
/// returned as stored, negative for a top-down bitmap.
fn bmp(b: &[u8]) -> (i32, i32) {
    let le32 = |i: usize| b.get(i..i + 4).map(|s| i32::from_le_bytes(s.try_into().unwrap()));
    let le16 = |i: usize| b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let Some(size) = le32(14) else { return INVALID };
    let (w, h, planes, bits, comp);
    if matches!(size, 40 | 64 | 108 | 124) {
        if b.len() < 14 + size as usize {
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

#[cfg(test)]
mod tests {
    use super::*;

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
        b[28] = 2;
        assert_eq!(qimage_size(&b), INVALID);
        assert_eq!(qimage_size(b"not an image"), INVALID);
    }
}
