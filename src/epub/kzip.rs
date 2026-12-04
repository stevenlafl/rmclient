//! The app's zip reader: KDE KArchive's KZip, linked statically (logging category "kf.archive";
//! docs/traces/epub.md 2.3). KZip::openArchive (FUN_140736280) walks the file front to back
//! rather than reading the end record, so a zip64 or truncated archive fails as a whole, while a
//! damaged member (an unknown method, a bad CRC, a corrupt deflate stream) only loses that
//! member or the tail of its data.

use std::collections::HashMap;
use std::io::Read;

use super::css::from_local_8bit;
use super::path::clean_path;

#[derive(Debug)]
pub enum Node {
    Dir(HashMap<String, Node>),
    /// The decoded data (None for an unsupported method, which reads as missing) and the
    /// stored uncompressed size.
    File(Option<Vec<u8>>, u32),
}

fn le16(b: &[u8], i: usize) -> u32 {
    u32::from(b[i]) | u32::from(b[i + 1]) << 8
}

fn le32(b: &[u8], i: usize) -> u32 {
    le16(b, i) | le16(b, i + 2) << 16
}

const EOCD: &[u8] = b"PK\x05\x06";
const LOCAL: &[u8] = b"PK\x03\x04";
const CENTRAL: &[u8] = b"PK\x01\x02";
const DESCRIPTOR: &[u8] = b"PK\x07\x08";

fn find(bytes: &[u8], from: usize, sigs: &[&[u8]]) -> Option<(usize, usize)> {
    (from..bytes.len().saturating_sub(3)).find_map(|i| sigs.iter().position(|s| &bytes[i..i + 4] == *s).map(|k| (i, k)))
}

/// The local header's extra field, first 47 bytes at most (FUN_140737e60): only UT (0x5455)
/// and UX (0x5855) are checked; a UT of size 0, or with flag 1 and under 5 bytes, or a UX
/// under 8 bytes, breaks the archive.
fn extra_ok(mut e: &[u8]) -> bool {
    e = &e[..e.len().min(0x2f)];
    while e.len() >= 4 {
        let (id, size) = (le16(e, 0), le16(e, 2) as usize);
        e = &e[4..];
        match id {
            0x5455 if size == 0 || (e.first().is_some_and(|f| f & 1 != 0) && size < 5) => return false,
            0x5855 if size < 8 => return false,
            _ => {}
        }
        e = &e[size.min(e.len())..];
    }
    true
}

/// KZipFileEntry::createDevice (FUN_140734540) read through readAll: stored data is csize
/// bytes; method 8 is raw deflate (windowBits -15), keeping what decoded before an error or the
/// end of input, and restarting on bytes left after a stream's end; no CRC is checked. Other
/// methods give no device.
fn decode(bytes: &[u8], pos: usize, csize: usize, method: u32) -> Option<Vec<u8>> {
    let start = pos.min(bytes.len());
    let data = &bytes[start..pos.saturating_add(csize).min(bytes.len())];
    if method == 0 || csize == 0 {
        return Some(data.to_vec());
    }
    if method != 8 {
        log::error!("This zip file contains files compressed with method {method}, this method is currently not supported by KZip, please use a command-line tool to handle this file.");
        return None;
    }
    let mut out = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let mut d = flate2::bufread::DeflateDecoder::new(rest);
        let mut buf = [0u8; 0x2000];
        let ok = loop {
            match d.read(&mut buf) {
                Ok(0) => break true,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => break false,
            }
        };
        let used = d.total_in() as usize;
        if !ok || used == 0 || used >= rest.len() {
            break;
        }
        rest = &rest[used..];
    }
    Some(out)
}

/// KArchiveDirectory::findOrCreate (FUN_14072dea0) from the root.
fn find_or_create<'a>(root: &'a mut HashMap<String, Node>, path: &str, depth: u32) -> Option<&'a mut HashMap<String, Node>> {
    if path.is_empty() || path == "/" || path == "." {
        return Some(root);
    }
    if depth > 2500 {
        log::warn!("path recursion limit exceeded, bailing out");
        return None;
    }
    let (parent, name) = match path.rfind('/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => ("", path),
    };
    // Look the path up whole first, as the app does, then create it under its parent.
    if let Some(Node::File(_, size)) = lookup(root, path) {
        if *size > 0 {
            log::warn!("{path:?} is normal file, but there are file paths in the archive assuming it is a directory, bailing out");
            return None;
        }
    }
    let dir = find_or_create(root, parent, depth + 1)?;
    let slot = dir.entry(name.to_string()).or_insert_with(|| Node::Dir(HashMap::new()));
    if matches!(slot, Node::File(..)) {
        *slot = Node::Dir(HashMap::new());
    }
    match slot {
        Node::Dir(d) => Some(d),
        Node::File(..) => None,
    }
}

/// KArchiveDirectoryPrivate::entry (FUN_14072d610): cleanPath, one leading '/' stripped (a lone
/// "/" is the directory itself), a trailing '/' stripped, "a/b" walked part by part. Names
/// compare exactly (a QHash<QString>).
pub fn lookup<'a>(dir: &'a HashMap<String, Node>, name: &str) -> Option<&'a Node> {
    let mut n = clean_path(name);
    if n.starts_with('/') {
        if n.len() == 1 {
            return None;
        }
        n.remove(0);
    }
    if n.ends_with('/') {
        n.pop();
    }
    match n.split_once('/') {
        Some((first, rest)) => match dir.get(first)? {
            Node::Dir(d) => lookup(d, rest),
            Node::File(..) => None,
        },
        None => dir.get(&n),
    }
}

/// KZip::openArchive (FUN_140736280). Err carries KZip's error text, which the app never shows.
pub fn open(bytes: &[u8]) -> Result<HashMap<String, Node>, String> {
    let mut root = HashMap::new();
    let mut extra_len: HashMap<&[u8], u32> = HashMap::new();
    let mut p = 0usize;
    let mut first = true;
    loop {
        let Some(sig) = bytes.get(p..p + 4) else {
            return Err("Invalid ZIP file. Unexpected end of file. (Error code: 1)".into());
        };
        p += 4;
        if sig == EOCD {
            return Ok(root);
        } else if sig == LOCAL {
            let h = bytes.get(p + 2..p + 26).ok_or("Invalid ZIP file. Unexpected end of file. (Error code: 4)")?;
            let (flags, method, csize, usize_, nlen, elen) = (le16(h, 0), le16(h, 2), le32(h, 12) as usize, le32(h, 16) as usize, le16(h, 20) as usize, le16(h, 22) as usize);
            p += 26;
            if nlen == 0 {
                return Err("Invalid ZIP file. Negative name length".into());
            }
            let name = bytes.get(p..p + nlen).ok_or("Invalid ZIP file. Name not completely read (#2)")?;
            p += nlen;
            let extra = bytes.get(p..p + elen).unwrap_or(&bytes[p.min(bytes.len())..]);
            if !extra_ok(extra) {
                return Err("Invalid ZIP File. Broken ExtraField.".into());
            }
            p += elen;
            extra_len.insert(name, elen as u32);
            let mut check = true;
            if flags & 8 != 0 {
                let (at, _) = find(bytes, p, &[DESCRIPTOR]).ok_or("Could not seek to next header token")?;
                p = at + 16;
                check = false;
            } else if method == 0 && usize_ > 0 && usize_ < 0x1000 {
                if p + usize_ > bytes.len() {
                    return Err("Invalid ZIP file. Name not completely read (#5)".into());
                }
                p += usize_;
            } else if csize > bytes.len() {
                match find(bytes, p, &[DESCRIPTOR, CENTRAL, LOCAL]) {
                    Some((at, 0)) => p = at + 16,
                    Some((at, _)) => p = at,
                    None => return Err("Could not seek to next header token".into()),
                }
                check = false;
            } else {
                p += csize;
            }
            if check {
                let s = bytes.get(p..p + 4).ok_or("Invalid ZIP file. Unexpected end of file. (#1)")?;
                if s == DESCRIPTOR {
                    p += 16;
                } else if s != CENTRAL && s != LOCAL {
                    p += 12;
                }
            }
        } else if sig == CENTRAL {
            let start = p - 4;
            let h = bytes.get(p..p + 42).ok_or("Invalid ZIP file, central entry too short (not long enough for valid entry)")?;
            let (made_by, method, csize, usize_, nlen, elen, clen, local) =
                (le16(h, 0) >> 8, le16(h, 6), le32(h, 16), le32(h, 20), le16(h, 24) as usize, le16(h, 26) as usize, le16(h, 28) as usize, le32(h, 38));
            let _ = made_by;
            p += 42;
            if nlen == 0 {
                return Err("Invalid ZIP file, file path name length smaller or equal to zero".into());
            }
            let raw = bytes.get(p..p + nlen).ok_or("Invalid ZIP file. Unexpected end of file.")?;
            let mut name = from_local_8bit(raw);
            let pos = local.wrapping_add(30).wrapping_add(nlen as u32).wrapping_add(extra_len.get(raw).copied().unwrap_or(0));
            let is_dir = name.ends_with('/');
            if is_dir {
                name.pop();
            }
            let (folder, own) = match name.rfind('/') {
                Some(i) => (Some(&name[..i]), &name[i + 1..]),
                None => (None, name.as_str()),
            };
            if own.is_empty() {
                return Err("Invalid ZIP file, found empty entry name".into());
            }
            if is_dir {
                let path = clean_path(&name);
                if !matches!(lookup(&root, &path), Some(Node::Dir(_))) {
                    let _ = find_or_create(&mut root, &path, 0);
                }
            } else {
                let parent = folder.map(clean_path).unwrap_or_default();
                let data = decode(bytes, pos as usize, csize as usize, method);
                let dir = match folder {
                    None => &mut root,
                    Some(_) => find_or_create(&mut root, &parent, 0)
                        .ok_or_else(|| format!("File {own} is in folder {parent}, but {parent} is actually a file."))?,
                };
                if dir.contains_key(own) {
                    log::warn!("directory  {parent:?} has entry {own:?} already");
                } else {
                    dir.insert(own.to_string(), Node::File(data, usize_));
                }
            }
            p = start + 46 + nlen + elen + clen;
        } else if first {
            // A self-extractor prefix: scan for the first local header.
            let (at, _) = find(bytes, p - 4, &[LOCAL]).ok_or("Invalid ZIP file. Unexpected end of file.")?;
            p = at;
            continue;
        } else {
            return Err(format!("Invalid ZIP file. Unrecognized header at offset {}", p - 4));
        }
        first = false;
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A hand-made archive: (raw name, data, method, flags), then the central directory.
    pub fn zip(entries: &[(&[u8], &[u8], u16)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data, method) in entries {
            let off = out.len() as u32;
            let body = if method == 8 {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                std::io::Write::write_all(&mut e, data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let crc = 0u32;
            let mut h = Vec::new();
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&method.to_le_bytes());
            h.extend_from_slice(&[0; 4]);
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(body.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(LOCAL);
            out.extend_from_slice(&h);
            out.extend_from_slice(name);
            out.extend_from_slice(&body);
            central.extend_from_slice(CENTRAL);
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&h);
            central.extend_from_slice(&[0; 10]);
            central.extend_from_slice(&off.to_le_bytes());
            central.extend_from_slice(name);
        }
        out.extend_from_slice(&central);
        out.extend_from_slice(EOCD);
        out.extend_from_slice(&[0; 18]);
        out
    }

    fn file<'a>(root: &'a HashMap<String, Node>, path: &str) -> Option<&'a [u8]> {
        match lookup(root, path)? {
            Node::File(d, _) => d.as_deref(),
            Node::Dir(_) => None,
        }
    }

    #[test]
    fn names_are_exact_and_first_wins() {
        let z = zip(&[(b"OEBPS/Content.opf", b"a", 0), (b"OEBPS/Content.opf", b"b", 0), (b"x.html", b"deflated text", 8)]);
        let r = open(&z).unwrap();
        assert_eq!(file(&r, "OEBPS/Content.opf"), Some(&b"a"[..]));
        assert_eq!(file(&r, "OEBPS/content.opf"), None);
        assert_eq!(file(&r, "x.html"), Some(&b"deflated text"[..]));
    }

    /// Names decode as Qt's UTF-8, whatever flag 11 says, and only the folder part is cleaned.
    #[test]
    fn names_decode_and_folders_clean() {
        let z = zip(&[(b"caf\x82.html", b"1", 0), (b"OEBPS/./x/../a.html", b"2", 0), (b"../b.html", b"3", 0), (b"a\\b/c.html", b"4", 0), (b"OEBPS\\d.html", b"5", 0)]);
        let r = open(&z).unwrap();
        assert_eq!(file(&r, "caf\u{fffd}.html"), Some(&b"1"[..]));
        assert_eq!(file(&r, "OEBPS/a.html"), Some(&b"2"[..]));
        assert!(matches!(r.get(".."), Some(Node::Dir(_))));
        assert_eq!(file(&r, "a/b/c.html"), Some(&b"4"[..]));
        assert!(r.contains_key("OEBPS\\d.html"));
    }

    /// A damaged member loses itself only; the archive's framing failing fails it all.
    #[test]
    fn damage_is_per_member_framing_is_whole() {
        let mut z = zip(&[(b"a.bin", b"x", 12), (b"b.html", &[b'q'; 3000], 8)]);
        let r = open(&z).unwrap();
        assert!(matches!(r.get("a.bin"), Some(Node::File(None, _))));
        assert_eq!(file(&r, "b.html").map(|d| d.len()), Some(3000));
        // Cut before the end signature.
        assert!(open(&z[..z.len() - 22]).is_err());
        // A zip64 end record before PK\5\6.
        let at = z.len() - 22;
        z.splice(at..at, b"PK\x06\x06".iter().copied().chain([0; 52]));
        assert!(open(&z).unwrap_err().contains("Unrecognized header"));
    }

    #[test]
    fn stored_reads_csize_and_corrupt_deflate_keeps_a_prefix() {
        let text: Vec<u8> = (0..20000u32).map(|i| b"abcdefghij"[(i * 7 % 10) as usize] ^ (i / 997) as u8).collect();
        let mut z = zip(&[(b"t.html", &text, 8)]);
        let body_at = 30 + 6;
        let n = z.len();
        let mid = body_at + (n - body_at) / 2;
        for b in &mut z[mid..mid + 40] {
            *b = 0xff;
        }
        let r = open(&z).unwrap();
        let got = file(&r, "t.html").unwrap();
        // What comes out before inflate notices the damage may itself be wrong, so only the
        // front is checked: the member is read, damaged, with no error.
        assert!(got.len() >= 1000 && got.len() < text.len() + 0x2000);
        assert_eq!(&got[..1000], &text[..1000]);
    }

    #[test]
    fn a_file_used_as_a_folder_fails_unless_empty() {
        assert!(open(&zip(&[(b"OEBPS", b"x", 0), (b"OEBPS/a", b"y", 0)])).unwrap_err().contains("is actually a file"));
        let r = open(&zip(&[(b"OEBPS", b"", 0), (b"OEBPS/a", b"y", 0)])).unwrap();
        assert_eq!(file(&r, "OEBPS/a"), Some(&b"y"[..]));
    }
}
