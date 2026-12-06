//! The app's zip code: KDE KArchive's KZip, linked statically (logging category "kf.archive";
//! docs/traces/epub.md 2.3). KZip::openArchive (FUN_140736280) walks the file front to back
//! rather than reading the end record, so a zip64 or truncated archive fails as a whole, while a
//! damaged member (an unknown method, a bad CRC, a corrupt deflate stream) only loses that
//! member or the tail of its data. EPUB and `.rmdoc` import read through `open`; the bundle
//! import adds checkArchive (`check`) and KArchiveDirectory::copyTo (`copy_to`), and the bundle
//! export writes through `Writer` (docs/traces/bundle.md).

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::time::SystemTime;

use super::css::from_local_8bit;
use super::path::clean_path;

#[derive(Debug)]
pub enum Node {
    Dir(HashMap<String, Node>),
    /// The decoded data (None for an unsupported method, which reads as missing), the stored
    /// uncompressed size, and what checkArchive and copyTo read.
    File(Option<Vec<u8>>, u32, Meta),
}

/// A file entry's KZipFileEntry fields beyond its data.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    /// The central directory's name, a trailing '/' cut (KZipFileEntry::path, FUN_140738130).
    pub path: String,
    /// The local data offset (KArchiveFile::position), copyTo's sort key.
    pub pos: u32,
    /// 0o100644 unless made-by is Unix, then the external attributes' high 16 bits.
    pub mode: u32,
    /// symLinkTarget: set only for a Unix S_IFLNK entry whose bytes the local pass kept (`open`).
    pub symlink: Option<String>,
    /// The central directory's CRC-32. KZip keeps it but nothing in the app checks it.
    pub crc: u32,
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
/// bytes; method 8 is raw deflate (windowBits -15) through KCompressionDevice and KGzipFilter,
/// no CRC checked. Other methods give no device.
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
    Some(inflate_read_all(data))
}

/// What KGzipFilter::uncompress (FUN_14073ae60) returns: Ok on zlib's Z_OK, End once the input
/// is used up at a stream's end, Error on anything else.
#[derive(PartialEq)]
enum Filter {
    Ok,
    End,
    Error,
}

/// QIODevice::readAll over the deflate device, byte for byte as the app keeps a damaged
/// stream. readAll (qiodevice.cpp 1238, Qt 6.10) asks readData for 16384 bytes at a time (the
/// buffer's chunk size, read straight into the result) until a call gives fewer.
/// KCompressionDevice::readData (FUN_140739f20) fills that request: whenever the filter's input
/// is used up it reads 0x2000 bytes of the member (the limited device) and runs the filter
/// again on what is left of the request; it counts what each filter call produced, except the
/// call that returns Error, which ends the read and is dropped, and the next readData returns
/// -1. So a corrupt stream keeps exactly the output of the filter calls before the one that
/// met the damage: everything that decoded from the 0x2000-byte input chunks (or 16384-byte
/// output requests) before it. At a stream's end with member bytes left, the filter starts a
/// new stream on the rest (FUN_14073ae60 in the same call, readData's init FUN_14073abf0 at a
/// chunk boundary).
fn inflate_read_all(data: &[u8]) -> Vec<u8> {
    use flate2::{Decompress, FlushDecompress, Status};
    // KGzipFilter::uncompress: inflate(Z_SYNC_FLUSH) while input is left; Z_OK returns Ok, a
    // stream end with input left re-inits (windowBits -15) and goes on with that input.
    fn uncompress(z: &mut Decompress, input: &mut &[u8], out: &mut [u8]) -> (Filter, usize) {
        let mut made = 0;
        while !input.is_empty() {
            let (i0, o0) = (z.total_in(), z.total_out());
            let r = z.decompress(input, &mut out[made..], FlushDecompress::Sync);
            *input = &input[(z.total_in() - i0) as usize..];
            made += (z.total_out() - o0) as usize;
            match r {
                Ok(Status::Ok) => return (Filter::Ok, made),
                Ok(Status::StreamEnd) => {
                    if input.is_empty() {
                        return (Filter::End, made);
                    }
                    *z = Decompress::new(false);
                }
                Ok(Status::BufError) | Err(_) => return (Filter::Error, made),
            }
        }
        (Filter::End, made)
    }
    const REQUEST: usize = 16384;
    const CHUNK: usize = 0x2000;
    let mut z = Decompress::new(false);
    let mut device = data;
    let mut input: &[u8] = &[];
    let mut out = Vec::new();
    loop {
        let mut buf = vec![0u8; REQUEST];
        let mut got = 0;
        let mut failed = false;
        while got < REQUEST {
            if input.is_empty() {
                let n = device.len().min(CHUNK);
                if n == 0 {
                    break;
                }
                (input, device) = device.split_at(n);
            }
            let (state, made) = uncompress(&mut z, &mut input, &mut buf[got..]);
            if state == Filter::Error {
                failed = true;
                break;
            }
            got += made;
            if state == Filter::End {
                if device.is_empty() {
                    break;
                }
                z = Decompress::new(false);
            }
        }
        out.extend_from_slice(&buf[..got]);
        if failed || got < REQUEST {
            return out;
        }
    }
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
    if let Some(Node::File(_, size, _)) = lookup(root, path) {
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
    // Per raw name (FUN_140731ec0): the local extra field's length, and the member's bytes when
    // the local pass read them (stored, no descriptor, 1 to 4095 bytes), else empty. A later
    // local header with the same name replaces both.
    let mut local: HashMap<&[u8], (u32, &[u8])> = HashMap::new();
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
            let mut saved: &[u8] = &[];
            let mut check = true;
            if flags & 8 != 0 {
                let (at, _) = find(bytes, p, &[DESCRIPTOR]).ok_or("Could not seek to next header token")?;
                p = at + 16;
                check = false;
            } else if method == 0 && usize_ > 0 && usize_ < 0x1000 {
                if p + usize_ > bytes.len() {
                    return Err("Invalid ZIP file. Name not completely read (#5)".into());
                }
                saved = &bytes[p..p + usize_];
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
            local.insert(name, (elen as u32, saved));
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
            let (made_by, method, crc, csize, usize_, nlen, elen, clen, ext, offset) =
                (le16(h, 0) >> 8, le16(h, 6), le32(h, 12), le32(h, 16), le32(h, 20), le16(h, 24) as usize, le16(h, 26) as usize, le16(h, 28) as usize, le32(h, 34), le32(h, 38));
            p += 42;
            if nlen == 0 {
                return Err("Invalid ZIP file, file path name length smaller or equal to zero".into());
            }
            let raw = bytes.get(p..p + nlen).ok_or("Invalid ZIP file. Unexpected end of file.")?;
            let mut name = from_local_8bit(raw);
            let (extra, saved) = local.get(raw).copied().unwrap_or((0, &[]));
            let pos = offset.wrapping_add(30).wrapping_add(nlen as u32).wrapping_add(extra);
            // Directories get mode | 0x41c0 (Unix) or 0x41ed; nothing reads a directory's mode.
            let mode = if made_by == 3 { ext >> 16 } else { 0o100644 };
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
                    let symlink = (mode & 0xf000 == 0xa000 && !saved.is_empty()).then(|| from_local_8bit(saved));
                    let meta = Meta { path: name.clone(), pos, mode, symlink, crc };
                    dir.insert(own.to_string(), Node::File(data, usize_, meta));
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

/// A directory's names in a fixed order. The app walks a QHash, whose order changes with the
/// per-process seed; sorting keeps rmclient's runs repeatable and picks one of the app's orders.
fn names(dir: &HashMap<String, Node>) -> Vec<&String> {
    let mut v: Vec<&String> = dir.keys().collect();
    v.sort();
    v
}

/// checkArchive's path test (FUN_1404f1f20 for a directory, FUN_1404f2300 for a file): the path
/// as a Windows std::filesystem::path, lexically_normal ('/' to '\', "." and ".." folded), is
/// refused when its first element is ".." or ".", or when it is absolute: a drive letter with
/// a separator after it, or a root name as MSVC's _Find_root_name_end (FUN_1403bd520) finds it
/// (`\\server`, `\\?\`, `\\.\`, `\??\`). So `/x` and `C:x` pass, `C:/x` and `//host/x` do not.
fn escapes(p: &str) -> bool {
    let s: Vec<char> = p.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    let sep = |i: usize| s.get(i) == Some(&'\\');
    if s.len() >= 2 && s[0].is_ascii_alphabetic() && s[1] == ':' {
        // The root name "X:" is the first element; only "X:\" is absolute.
        return sep(2);
    }
    if sep(0) && sep(3) && ((sep(1) && (s[2] == '?' || s[2] == '.')) || (s[1] == '?' && s[2] == '?')) {
        return true;
    }
    if sep(0) && sep(1) && s.len() >= 3 && !sep(2) {
        return true;
    }
    if sep(0) {
        // The root directory is the first element.
        return false;
    }
    let mut parts: Vec<&str> = Vec::new();
    let text: String = s.iter().collect();
    for part in text.split('\\').filter(|x| !x.is_empty()) {
        match part {
            "." => {}
            ".." if parts.last().is_some_and(|l| *l != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    matches!(parts.first().copied().unwrap_or("."), "." | "..")
}

/// checkArchive (FUN_1404f36d0 -> FUN_1404f30d0, documentimporter.cpp): the tree walked depth
/// first from the root with base "zip-toplevel". A child that is a symlink fails; a directory
/// fails when `base/name` escapes (base growing as cleanPath(base/dirname), so only a climb
/// above the root counts); a file fails when its stored path escapes. The first failure is
/// returned, its message naming the entry. The app's other messages ("zip {:?} is not open for
/// reading", "Failed to retrieve archive content", "Unable to access entry {:?}", "Failed to
/// check file {:?}", "Failed to check subdir {:?}") cannot happen on this tree, and neither can
/// a directory's own "Symlink found in zip for: {:?} ...": a directory's mode is or-ed with
/// 0x41c0 or 0x41ed, never S_IFLNK.
pub fn check(root: &HashMap<String, Node>) -> Result<(), String> {
    check_dir(root, "zip-toplevel")
}

fn check_dir(dir: &HashMap<String, Node>, base: &str) -> Result<(), String> {
    for name in names(dir) {
        match &dir[name] {
            Node::File(_, _, m) => {
                if let Some(t) = &m.symlink {
                    return Err(format!("Symlink found in zip for {name:?} (pointing to {t:?})"));
                }
                if escapes(&m.path) {
                    return Err(format!("Parent directory reference found: {name:?}"));
                }
            }
            Node::Dir(d) => {
                let joined = format!("{base}/{name}");
                if escapes(&joined) {
                    return Err(format!("Parent directory reference found: {name:?}"));
                }
                check_dir(d, &clean_path(&joined))?;
            }
        }
    }
    Ok(())
}

/// KArchiveDirectory::copyTo(dest, recursive) (FUN_14072b200): every directory created (a
/// failure fails the copy), one whose absolute path does not start with the destination's
/// redirected to the destination, then every file written in data-position order. Err carries
/// what failed; the app's copyTo only returns false.
pub fn copy_to(root: &HashMap<String, Node>, dest: &Path) -> Result<(), String> {
    let abs = std::path::absolute(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let dest_dir = clean_path(&abs.to_string_lossy());
    let mut files: Vec<(u32, &str, Option<&[u8]>, u32)> = Vec::new();
    // A QMap from position to folder, as the app keeps it: two entries at one position both
    // go to the folder seen last.
    let mut folder: HashMap<u32, String> = HashMap::new();
    let mut stack = vec![(root, dest_dir.clone())];
    while let Some((dir, mut cur)) = stack.pop() {
        if !clean_path(&cur).starts_with(&dest_dir) {
            log::warn!(
                "Attempted export into folder {cur:?} which is outside of the extraction root folder {dest_dir:?} . Changing export of contained files to extraction root folder."
            );
            cur = dest_dir.clone();
        }
        // QDir::mkpath on Windows fails for a folder name Windows cannot create.
        if let Some(bad) = cur.strip_prefix(&dest_dir).and_then(|rest| rest.split('/').find(|c| !c.is_empty() && !windows_can_create(c))) {
            return Err(format!("{cur}: {bad:?} is not a name Windows can create"));
        }
        std::fs::create_dir_all(&cur).map_err(|e| format!("{cur}: {e}"))?;
        for name in names(dir) {
            match &dir[name] {
                // The app makes a link here (QFile::link, a .lnk on Windows). The bundle import
                // never gets this far with one: check refuses symlinks first.
                Node::File(_, _, m) if m.symlink.is_some() => {}
                Node::File(d, size, m) => {
                    files.push((m.pos, name, d.as_deref(), *size));
                    folder.insert(m.pos, cur.clone());
                }
                Node::Dir(d) => stack.push((d, format!("{cur}/{name}"))),
            }
        }
    }
    files.sort_by_key(|f| f.0);
    for (pos, name, data, size) in files {
        copy_file(&folder[&pos], name, data, size)?;
    }
    Ok(())
}

/// KArchiveFile::copyTo (FUN_14072c120): `dir/name` opened ReadWrite|Truncate; no device (an
/// unsupported method) removes it and fails. Then exactly `size` bytes (the central directory's
/// uncompressed size) in 1 MiB chunks, each written whole whatever the read returned, so a
/// short stream leaves the buffer's earlier bytes in the tail; no CRC is checked. Write errors
/// are ignored, as the app ignores QFile::write's result.
/// UX-FIX(FUN_14072c120 0x14072c2e0): app resizes its QByteArray without filling it, so a
/// short member's first chunk ends in whatever the heap held; we zero-fill because stale heap
/// bytes in a user's file help nobody and cannot be reproduced anyway. The .rmdoc import
/// refuses such a member before this by its CRC (crc_mismatch).
/// The exec bits of the entry's mode go through QFile::setPermissions, which on Windows only
/// maps the write bits to the read-only attribute, so they change nothing there; rmclient
/// leaves the file's permissions as created.
/// A name Windows cannot create makes QFile::open fail there, and copyTo returns false at
/// once, failing the whole copy (FUN_14072c120 0x14072c1e0: open false -> return 0; the
/// directory copy FUN_14072b200 returns 0 on the first file that fails); files written before
/// it stay. Linux accepts these names, so rmclient refuses them itself.
fn copy_file(dir: &str, name: &str, data: Option<&[u8]>, size: u32) -> Result<(), String> {
    const CHUNK: usize = 1 << 20;
    let path = format!("{dir}/{name}");
    if !windows_can_create(name) {
        return Err(format!("{path}: {name:?} is not a name Windows can create"));
    }
    let mut f = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).map_err(|e| format!("{path}: {e}"))?;
    let Some(data) = data else {
        drop(f);
        std::fs::remove_file(&path).ok();
        return Err(format!("{path}: unsupported compression method"));
    };
    let mut buf = vec![0u8; (size as usize).min(CHUNK)];
    let (mut left, mut at) = (size as usize, 0usize);
    while left > 0 {
        let n = left.min(CHUNK);
        let got = &data[at.min(data.len())..(at + n).min(data.len())];
        buf[..got.len()].copy_from_slice(got);
        let _ = f.write_all(&buf[..n]);
        at += n;
        left -= n;
    }
    Ok(())
}

/// The first file, in data-position order, whose bytes as copyTo writes them (the decoded
/// data cut or zero-padded to the stored size) do not match its CRC-32. Not in the app:
/// KArchiveFile::copyTo (FUN_14072c120) never checks a CRC; the .rmdoc import uses this to
/// refuse a damaged bundle (library.rs import_rmdoc, UX-FIX there). Members with an
/// unsupported method are skipped: copy_to fails on them anyway.
pub fn crc_mismatch(root: &HashMap<String, Node>) -> Option<String> {
    fn walk<'a>(dir: &'a HashMap<String, Node>, out: &mut Vec<(&'a Meta, &'a [u8], u32)>) {
        for n in dir.values() {
            match n {
                Node::File(Some(d), size, m) if m.symlink.is_none() => out.push((m, d, *size)),
                Node::File(..) => {}
                Node::Dir(d) => walk(d, out),
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    files.sort_by_key(|f| f.0.pos);
    files.into_iter().find_map(|(m, d, size)| {
        let n = size as usize;
        let mut crc = flate2::Crc::new();
        crc.update(&d[..n.min(d.len())]);
        if n > d.len() {
            crc.update(&vec![0; n - d.len()]);
        }
        (crc.sum() != m.crc).then(|| format!("{}: CRC {:08x}, stored {:08x}", m.path, crc.sum(), m.crc))
    })
}

/// Whether Windows can create a file or folder with this name (one KZip path component, which
/// may hold backslashes: KZip splits on '/' only). Inferred from Microsoft's "Naming Files,
/// Paths, and Namespaces" rules, not from a run of the app: no `< > : " / \ | ? *`, no
/// character below 0x20, no trailing dot or space, and not a reserved device name (CON, PRN,
/// AUX, NUL, COM0-9, LPT0-9 and their superscript-digit forms, alone or before a dot), case
/// ignored. Open: Qt opens through GetFullPathName and the `\\?\` prefix, which could instead
/// redirect a trailing dot, a backslash path or a `:` stream rather than fail; only a Windows
/// run can say.
pub fn windows_can_create(name: &str) -> bool {
    if name.is_empty() || name.ends_with('.') || name.ends_with(' ') {
        return false;
    }
    if name.chars().any(|c| (c as u32) < 0x20 || "<>:\"/\\|?*".contains(c)) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.chars().count() == 4
            && stem.chars().nth(3).is_some_and(|c| c.is_ascii_digit() || "\u{b9}\u{b2}\u{b3}".contains(c)));
    !reserved
}

/// The MS-DOS time and date fields (FUN_140738c70): `second>>1 | minute<<5 | hour<<11` and
/// `day | month<<5 | (year-1980)<<9`, each cut to 16 bits.
pub fn dos_fields(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> (u16, u16) {
    ((second >> 1 | minute << 5 | hour << 11) as u16, (day | month << 5 | (year - 1980) << 9) as u16)
}

/// A time as DOS fields in local time, as the QDateTime the app passes is (whole seconds).
pub fn dos_time(t: SystemTime) -> (u16, u16) {
    let secs = match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs_f64().ceil() as i64),
    };
    let (y, mo, d, h, mi, s) = local_time(secs);
    dos_fields(y, mo, d, h, mi, s)
}

/// Seconds since 1970 as local year, month, day, hour, minute and second, through the C
/// library's localtime: localtime_r on Unix, localtime_s on Windows (which leaves the fields at
/// zero for a time before 1970).
pub(crate) fn local_time(secs: i64) -> (i32, i32, i32, i32, i32, i32) {
    let tt = secs as libc::time_t;
    // SAFETY: both write only into the tm they are given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    #[cfg(unix)]
    unsafe {
        libc::localtime_r(&tt, &mut tm)
    };
    #[cfg(windows)]
    unsafe {
        libc::localtime_s(&mut tm, &tt)
    };
    (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

struct Written {
    name: Vec<u8>,
    mode: u32,
    mtime: Option<SystemTime>,
    crc: u32,
    csize: u32,
    usize: u32,
    offset: u32,
}

/// KZip's write side as BundleExporter uses it (docs/traces/bundle.md 2.2): the constructor's
/// compression 8 and NoExtraField, so every entry, an empty one included, is raw deflate at
/// zlib level 6 (memLevel 8, default strategy: flate2's zlib backend, the same zlib 1.3.1),
/// with no extra field, no UTF-8 flag and no data descriptor. KZip writes placeholders for the
/// CRC and sizes and patches them at close; here they are known before the header is written,
/// and the file comes out the same.
pub struct Writer<W: Write> {
    out: W,
    at: u64,
    entries: Vec<Written>,
}

fn put16(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&(x as u16).to_le_bytes());
}

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

impl<W: Write> Writer<W> {
    pub fn new(out: W) -> Self {
        Writer { out, at: 0, entries: Vec::new() }
    }

    /// writeFile / addLocalFile through doPrepareWriting (FUN_140734ea0). `mode` goes into the
    /// central record's external attributes; `mtime` None is an invalid QDateTime, which the
    /// DOS conversion replaces with now, here and again at `finish`. An earlier entry with the
    /// same name is dropped from the central directory, its bytes left in the file.
    /// UX-FIX(FUN_14072a3ad area, addLocalFile FUN_140729ed0): app writes names and opens the
    /// files through QFile::encodeName, the ANSI code page on Windows, so a library path the
    /// code page cannot encode (a non-Latin user name) makes every `_stat64` fail and the
    /// bundle drops every file; we write and open names as UTF-8, because dropping a user's
    /// files for their user name's script is a defect. Every name the exporter makes is ASCII,
    /// so the bytes match the app's wherever its export works.
    pub fn add(&mut self, name: &str, data: &[u8], mode: u32, mtime: Option<SystemTime>) -> std::io::Result<()> {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(6));
        e.write_all(data)?;
        let body = e.finish()?;
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let (time, date) = dos_time(mtime.unwrap_or_else(SystemTime::now));
        let w = Written { name: name.as_bytes().to_vec(), mode, mtime, crc: crc.sum(), csize: body.len() as u32, usize: data.len() as u32, offset: self.at as u32 };
        let mut h = Vec::with_capacity(30 + w.name.len());
        h.extend_from_slice(LOCAL);
        put16(&mut h, 0x0014);
        put16(&mut h, 0);
        put16(&mut h, 8);
        put16(&mut h, time.into());
        put16(&mut h, date.into());
        put32(&mut h, w.crc);
        put32(&mut h, w.csize);
        put32(&mut h, w.usize);
        put16(&mut h, w.name.len() as u32);
        put16(&mut h, 0);
        h.extend_from_slice(&w.name);
        self.out.write_all(&h)?;
        self.out.write_all(&body)?;
        self.at += (h.len() + body.len()) as u64;
        self.entries.retain(|x| x.name != w.name);
        self.entries.push(w);
        Ok(())
    }

    /// closeArchive (FUN_140733be0): one central record per entry in the order added (made by
    /// 0x0314, external attributes `(mode & 0xffff) << 16`), then the end record. Fields are
    /// cut to their width; there are no zip64 records.
    pub fn finish(mut self) -> std::io::Result<W> {
        let start = self.at;
        let mut c = Vec::new();
        for w in &self.entries {
            let (time, date) = dos_time(w.mtime.unwrap_or_else(SystemTime::now));
            c.extend_from_slice(CENTRAL);
            put16(&mut c, 0x0314);
            put16(&mut c, 0x0014);
            put16(&mut c, 0);
            put16(&mut c, 8);
            put16(&mut c, time.into());
            put16(&mut c, date.into());
            put32(&mut c, w.crc);
            put32(&mut c, w.csize);
            put32(&mut c, w.usize);
            put16(&mut c, w.name.len() as u32);
            put16(&mut c, 0);
            put16(&mut c, 0);
            put16(&mut c, 0);
            put16(&mut c, 0);
            put32(&mut c, (w.mode & 0xffff) << 16);
            put32(&mut c, w.offset);
            c.extend_from_slice(&w.name);
        }
        let size = c.len() as u32;
        c.extend_from_slice(EOCD);
        put16(&mut c, 0);
        put16(&mut c, 0);
        put16(&mut c, self.entries.len() as u32);
        put16(&mut c, self.entries.len() as u32);
        put32(&mut c, size);
        put32(&mut c, start as u32);
        put16(&mut c, 0);
        self.out.write_all(&c)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A hand-made archive: (raw name, data, method), then the central directory.
    pub fn zip(entries: &[(&[u8], &[u8], u16)]) -> Vec<u8> {
        let v: Vec<_> = entries.iter().map(|&(n, d, m)| (n, d, m, None, None)).collect();
        zip_with(&v)
    }

    /// (raw name, data, method, Unix mode, stored uncompressed size).
    pub type Entry<'a> = (&'a [u8], &'a [u8], u16, Option<u32>, Option<u32>);

    /// `zip` with, per entry, a Unix mode (made-by 3, the mode in the external attributes'
    /// high half) and a stored uncompressed size other than the data's. The CRC is the data's.
    pub fn zip_with(entries: &[Entry]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data, method, unix, usize_) in entries {
            let off = out.len() as u32;
            let body = if method == 8 {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                std::io::Write::write_all(&mut e, data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let mut c = flate2::Crc::new();
            c.update(data);
            let crc = c.sum();
            let mut h = Vec::new();
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&method.to_le_bytes());
            h.extend_from_slice(&[0; 4]);
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(body.len() as u32).to_le_bytes());
            h.extend_from_slice(&usize_.unwrap_or(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(LOCAL);
            out.extend_from_slice(&h);
            out.extend_from_slice(name);
            out.extend_from_slice(&body);
            central.extend_from_slice(CENTRAL);
            central.extend_from_slice(&(if unix.is_some() { 0x0314u16 } else { 20 }).to_le_bytes());
            central.extend_from_slice(&h);
            central.extend_from_slice(&[0; 6]);
            central.extend_from_slice(&(unix.unwrap_or(0) << 16).to_le_bytes());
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
            Node::File(d, ..) => d.as_deref(),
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
        assert!(matches!(r.get("a.bin"), Some(Node::File(None, ..))));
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
        // The member is read, damaged, with no error. What decodes just before inflate notices
        // the damage may itself be wrong, so only the front is checked.
        assert!(got.len() >= 1000 && got.len() < text.len());
        assert_eq!(&got[..1000], &text[..1000]);
    }

    /// Raw deflate of stored blocks of `n` bytes each (BTYPE 00), the last one final.
    fn stored_blocks(data: &[u8], n: usize) -> Vec<u8> {
        let mut v = Vec::new();
        let parts: Vec<&[u8]> = data.chunks(n).collect();
        for (k, p) in parts.iter().enumerate() {
            let len = p.len() as u16;
            v.push(u8::from(k + 1 == parts.len()));
            v.extend_from_slice(&len.to_le_bytes());
            v.extend_from_slice(&(!len).to_le_bytes());
            v.extend_from_slice(p);
        }
        v
    }

    /// A corrupt stream keeps exactly what the filter calls before the failing one produced:
    /// the first 0x2000-byte input chunk here (three 5-byte block headers in it), not the two
    /// whole blocks that decoded in the failing chunk before the bad header.
    #[test]
    fn a_corrupt_stream_keeps_the_output_of_the_calls_before_the_error() {
        let text: Vec<u8> = (0..30000u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut d = stored_blocks(&text, 3000);
        // Block 4's header starts at 4 * 3005 = 12020, inside the second input chunk.
        d[12020 + 3] ^= 0xff;
        let got = inflate_read_all(&d);
        assert_eq!(got.len(), 0x2000 - 3 * 5);
        assert_eq!(&got[..], &text[..got.len()]);
        // Undamaged, it all comes back, across several 16384-byte requests.
        assert_eq!(inflate_read_all(&stored_blocks(&text, 3000)), text);
        // Two streams back to back are both read.
        let mut two = stored_blocks(&text[..100], 3000);
        two.extend(stored_blocks(&text[100..200], 3000));
        assert_eq!(inflate_read_all(&two), &text[..200]);
    }

    #[test]
    fn a_file_used_as_a_folder_fails_unless_empty() {
        assert!(open(&zip(&[(b"OEBPS", b"x", 0), (b"OEBPS/a", b"y", 0)])).unwrap_err().contains("is actually a file"));
        let r = open(&zip(&[(b"OEBPS", b"", 0), (b"OEBPS/a", b"y", 0)])).unwrap();
        assert_eq!(file(&r, "OEBPS/a"), Some(&b"y"[..]));
    }

    fn raw_deflate(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::new(6));
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn dos_fields_pack_as_the_app() {
        // 2026-12-04 13:45:58: 58>>1 | 45<<5 | 13<<11, 4 | 12<<5 | 46<<9.
        assert_eq!(dos_fields(2026, 12, 4, 13, 45, 58), (0x6dbd, 0x5d84));
        assert_eq!(dos_fields(1980, 1, 1, 0, 0, 1), (0, 0x21));
    }

    /// Every header field of section 2.2 by offset, for a fixed mtime.
    #[test]
    fn writer_bytes() {
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_764_855_958);
        let (time, date) = dos_time(t);
        let meta = br#"{"visibleName":"x"}"#;
        let mut w = Writer::new(Vec::new());
        w.add("11111111-1111-4111-8111-111111111111.metadata", meta, 0o100644, Some(t)).unwrap();
        w.add("d/e.rm", b"", 0o100666, Some(t)).unwrap();
        let z = w.finish().unwrap();
        let body = raw_deflate(meta);
        assert_eq!(body, [0xab, 0x56, 0x2a, 0xcb, 0x2c, 0xce, 0x4c, 0xca, 0x49, 0xf5, 0x4b, 0xcc, 0x4d, 0x55, 0xb2, 0x52, 0xaa, 0x50, 0xaa, 0x05, 0x00]);
        let mut crc = flate2::Crc::new();
        crc.update(meta);
        let name = b"11111111-1111-4111-8111-111111111111.metadata";
        // Local header 1.
        assert_eq!(&z[0..4], LOCAL);
        assert_eq!((le16(&z, 4), le16(&z, 6), le16(&z, 8)), (0x14, 0, 8));
        assert_eq!((le16(&z, 10), le16(&z, 12)), (time.into(), date.into()));
        assert_eq!((le32(&z, 14), le32(&z, 18), le32(&z, 22)), (crc.sum(), body.len() as u32, meta.len() as u32));
        assert_eq!((le16(&z, 26), le16(&z, 28)), (name.len() as u32, 0));
        assert_eq!(&z[30..30 + name.len()], name);
        let d1 = 30 + name.len();
        assert_eq!(&z[d1..d1 + body.len()], &body[..]);
        // Local header 2: an empty entry is method 8 with the stream 03 00.
        let l2 = d1 + body.len();
        assert_eq!(&z[l2..l2 + 4], LOCAL);
        assert_eq!((le16(&z, l2 + 6), le16(&z, l2 + 8)), (0, 8));
        assert_eq!((le32(&z, l2 + 14), le32(&z, l2 + 18), le32(&z, l2 + 22)), (0, 2, 0));
        assert_eq!(&z[l2 + 30..l2 + 36], b"d/e.rm");
        assert_eq!(&z[l2 + 36..l2 + 38], [3, 0]);
        // Central records, in the order added.
        let c1 = l2 + 38;
        assert_eq!(&z[c1..c1 + 4], CENTRAL);
        assert_eq!((le16(&z, c1 + 4), le16(&z, c1 + 6), le16(&z, c1 + 8), le16(&z, c1 + 10)), (0x0314, 0x14, 0, 8));
        assert_eq!((le16(&z, c1 + 12), le16(&z, c1 + 14)), (time.into(), date.into()));
        assert_eq!((le32(&z, c1 + 16), le32(&z, c1 + 20), le32(&z, c1 + 24)), (crc.sum(), body.len() as u32, meta.len() as u32));
        assert_eq!((le16(&z, c1 + 28), le16(&z, c1 + 30), le16(&z, c1 + 32)), (name.len() as u32, 0, 0));
        assert_eq!((le16(&z, c1 + 34), le16(&z, c1 + 36)), (0, 0));
        assert_eq!((le32(&z, c1 + 38), le32(&z, c1 + 42)), (0o100644 << 16, 0));
        let c2 = c1 + 46 + name.len();
        assert_eq!((le32(&z, c2 + 38), le32(&z, c2 + 42)), (0o100666 << 16, l2 as u32));
        assert_eq!(&z[c2 + 46..c2 + 52], b"d/e.rm");
        // End record.
        let e = c2 + 52;
        assert_eq!(&z[e..e + 4], EOCD);
        assert_eq!((le16(&z, e + 4), le16(&z, e + 6), le16(&z, e + 8), le16(&z, e + 10)), (0, 0, 2, 2));
        assert_eq!((le32(&z, e + 12), le32(&z, e + 16), le16(&z, e + 20)), ((e - c1) as u32, c1 as u32, 0));
        assert_eq!(z.len(), e + 22);
        // And it reads back.
        let r = open(&z).unwrap();
        assert_eq!(file(&r, std::str::from_utf8(name).unwrap()), Some(&meta[..]));
        let Some(Node::File(Some(d), 0, m)) = lookup(&r, "d/e.rm") else { panic!() };
        assert!(d.is_empty());
        assert_eq!((m.path.as_str(), m.pos, m.mode, m.symlink.is_none()), ("d/e.rm", (l2 + 36) as u32, 0o100666, true));
    }

    /// An entry with "now" for its time: the local and the central header each take their own.
    #[test]
    fn writer_now_and_duplicates() {
        let before = dos_time(SystemTime::now()).1;
        let mut w = Writer::new(Vec::new());
        w.add("a", b"1", 0o100644, None).unwrap();
        w.add("a", b"2", 0o100644, None).unwrap();
        let z = w.finish().unwrap();
        let after = dos_time(SystemTime::now()).1;
        assert!([before, after].contains(&(le16(&z, 12) as u16)), "the local date is today's");
        // The first "a" stays in the file but leaves the central directory.
        let e = z.len() - 22;
        assert_eq!(le16(&z, e + 10), 1);
        assert_eq!(file(&open(&z).unwrap(), "a"), Some(&b"2"[..]));
    }

    #[test]
    fn check_rejects() {
        let msg = |names: &[&[u8]]| {
            let v: Vec<_> = names.iter().map(|n| (*n, &b"x"[..], 0u16)).collect();
            check(&open(&zip(&v)).unwrap())
        };
        for bad in [&b"../evil"[..], b"a/../../x", b"C:/x", b"//host/x", b"../", b"..\\x", b"a/.."] {
            let e = msg(&[bad]).expect_err(&String::from_utf8_lossy(bad));
            assert!(e.starts_with("Parent directory reference found: "), "{e}");
        }
        for good in [&b"/x"[..], b"C:x", b"a/../b", b"a/b/../c", b"./x", b"zip/x"] {
            msg(&[good]).unwrap_or_else(|e| panic!("{}: {e}", String::from_utf8_lossy(good)));
        }
        assert_eq!(msg(&[b"ok", b"../evil"]).unwrap_err(), "Parent directory reference found: \"..\"");
        // A symlink: made-by Unix, S_IFLNK, stored, no descriptor, 1 to 4095 bytes.
        let link = |data: &[u8], method| check(&open(&zip_with(&[(b"l", data, method, Some(0o120777), None)])).unwrap());
        assert_eq!(link(b"t", 0).unwrap_err(), "Symlink found in zip for \"l\" (pointing to \"t\")");
        link(b"t", 8).unwrap();
        link(b"", 0).unwrap();
        // A plain Unix file passes.
        check(&open(&zip_with(&[(b"f", b"t", 0, Some(0o100755), None)])).unwrap()).unwrap();
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rmclient-kzip-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        d
    }

    #[test]
    fn copy_to_sizes() {
        let d = scratch("sizes");
        // A stored member whose usize is past its data: the tail is the buffer's, zero in the
        // first chunk, the previous chunk's bytes after it.
        let big = (1 << 20) + 20;
        let z = zip_with(&[(b"s.bin", b"0123456789", 0, None, Some(big)), (b"dir/t.bin", b"abc", 0, None, Some(5000))]);
        copy_to(&open(&z).unwrap(), &d).unwrap();
        let s = std::fs::read(d.join("s.bin")).unwrap();
        assert_eq!(s.len(), big as usize);
        assert_eq!(&s[..10], b"0123456789");
        assert!(s[10..1 << 20].iter().all(|&b| b == 0));
        assert_eq!(&s[1 << 20..], b"0123456789\0\0\0\0\0\0\0\0\0\0");
        let t = std::fs::read(d.join("dir/t.bin")).unwrap();
        assert_eq!((t.len(), &t[..3]), (5000, &b"abc"[..]));
        // A corrupt deflate keeps its decoded prefix and is usize long; copyTo never checks
        // the CRC.
        let text: Vec<u8> = (0..20000u32).map(|i| b"abcdefghij"[(i * 7 % 10) as usize] ^ (i / 997) as u8).collect();
        let mut z = zip(&[(b"c.txt", &text, 8)]);
        let mid = 36 + (z.len() - 36) / 2;
        z[mid..mid + 40].fill(0xff);
        copy_to(&open(&z).unwrap(), &d).unwrap();
        let c = std::fs::read(d.join("c.txt")).unwrap();
        assert_eq!(c.len(), text.len());
        assert_eq!(&c[..1000], &text[..1000]);
        // An unsupported method anywhere fails the copy, and its file is removed.
        let z = zip(&[(b"a.txt", b"a", 0), (b"m.bin", b"x", 12)]);
        assert!(copy_to(&open(&z).unwrap(), &d).is_err());
        assert!(!d.join("m.bin").exists());
        std::fs::remove_dir_all(&d).ok();
    }

    /// A folder outside the destination is redirected into it (copyTo's own guard).
    #[test]
    fn copy_to_stays_inside() {
        let base = scratch("inside");
        let d = base.join("out");
        copy_to(&open(&zip(&[(b"../x", b"1", 0), (b"a/../../y", b"2", 0)])).unwrap(), &d).unwrap();
        assert_eq!(std::fs::read(d.join("x")).unwrap(), b"1");
        assert_eq!(std::fs::read(d.join("y")).unwrap(), b"2");
        assert!(!base.join("x").exists() && !base.join("y").exists());
        std::fs::remove_dir_all(&base).ok();
    }
}
