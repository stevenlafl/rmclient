//! The Qt resources (rcc) compiled into a Windows x64 Qt 6 executable: scripts/qrc-extract.py
//! in Rust, step for step, so the tree it writes is the one extracted/<version>/qrc holds.
//!
//! Every rcc-generated initializer calls qRegisterResourceData(version, tree, names, data). The
//! import's IAT slot is found by name; each `call [rip+x]` (FF 15) to it and each `call rel32`
//! (E8) to the linker's import thunk (`jmp [rip+x]`, FF 25) is a registration, and its three
//! pointers come from the `lea rdx/r8/r9, [rip+x]` before the call, the version from
//! `mov ecx, imm`. Init and cleanup pass the same pointers, so each is extracted once.
//!
//! rcc format (qtbase src/corelib/io/qresource.cpp): tree nodes of 14 bytes (version 1) or 22
//! (2 and 3, adding a u64 mtime): u32 name offset, u16 flags, then a directory's u32 child
//! count and u32 first child, or a file's u16 territory, u16 language, u32 data offset; all
//! big-endian, node 0 the root. Flags: 1 zlib, 2 directory, 4 zstd. Names: u16 length, u32
//! hash, UTF-16BE. Data: u32 BE size, then the bytes; zlib entries are qCompress (u32 BE size,
//! then a zlib stream), zstd entries a plain frame.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};

const REGISTER: &str = "?qRegisterResourceData@@YA_NHPEBE00@Z";

fn u16le(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32le(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn i32le(d: &[u8], o: usize) -> Option<i32> {
    Some(i32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64le(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}
fn u16be(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32be(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64be(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_be_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

struct Section {
    vs: u32,
    va: u32,
    rs: u32,
    ro: u32,
    ch: u32,
}

pub(crate) struct Pe<'a> {
    d: &'a [u8],
    base: u64,
    imp_rva: u32,
    secs: Vec<Section>,
}

impl<'a> Pe<'a> {
    pub(crate) fn parse(d: &'a [u8]) -> Result<Self> {
        let bad = || anyhow!("not a PE file");
        let pe = u32le(d, 0x3c).ok_or_else(bad)? as usize;
        let nsec = u16le(d, pe + 6).ok_or_else(bad)?;
        let osz = u16le(d, pe + 20).ok_or_else(bad)? as usize;
        let opt = pe + 24;
        let base = u64le(d, opt + 24).ok_or_else(bad)?;
        let imp_rva = u32le(d, opt + 112 + 8).ok_or_else(bad)?;
        let mut secs = Vec::new();
        for i in 0..nsec as usize {
            let o = opt + osz + i * 40;
            secs.push(Section {
                vs: u32le(d, o + 8).ok_or_else(bad)?,
                va: u32le(d, o + 12).ok_or_else(bad)?,
                rs: u32le(d, o + 16).ok_or_else(bad)?,
                ro: u32le(d, o + 20).ok_or_else(bad)?,
                ch: u32le(d, o + 36).ok_or_else(bad)?,
            });
        }
        Ok(Pe { d, base, imp_rva, secs })
    }

    fn off(&self, rva: u64) -> Result<usize> {
        for s in &self.secs {
            let (va, end) = (u64::from(s.va), u64::from(s.va) + u64::from(s.vs.max(s.rs)));
            if va <= rva && rva < end {
                return Ok((rva - va + u64::from(s.ro)) as usize);
            }
        }
        bail!("rva {rva:#x} not in a section")
    }

    fn iat_slot(&self, wanted: &str) -> Result<Option<u64>> {
        let d = self.d;
        let mut i = self.off(self.imp_rva.into())?;
        let short = || anyhow!("import table runs past the file");
        loop {
            let ilt = u32le(d, i).ok_or_else(short)?;
            let name = u32le(d, i + 12).ok_or_else(short)?;
            let iat = u32le(d, i + 16).ok_or_else(short)?;
            i += 20;
            if name == 0 {
                return Ok(None);
            }
            let t = self.off(u64::from(if ilt != 0 { ilt } else { iat }))?;
            let mut k = 0usize;
            loop {
                let e = u64le(d, t + 8 * k).ok_or_else(short)?;
                if e == 0 {
                    break;
                }
                if e >> 63 == 0 {
                    let o = self.off(e)? + 2;
                    let end = d[o..].iter().position(|&b| b == 0).ok_or_else(short)? + o;
                    if &d[o..end] == wanted.as_bytes() {
                        return Ok(Some(u64::from(iat) + 8 * k as u64));
                    }
                }
                k += 1;
            }
        }
    }

    /// (va, raw offset, size) of each executable section.
    fn code_sections(&self) -> impl Iterator<Item = (u64, usize, usize)> + '_ {
        self.secs.iter().filter(|s| s.ch & 0x2000_0000 != 0).map(|s| (u64::from(s.va), s.ro as usize, s.vs.min(s.rs) as usize))
    }

    fn section(&self, ro: usize, size: usize) -> &'a [u8] {
        let end = (ro + size).min(self.d.len());
        &self.d[ro.min(end)..end]
    }
}

/// One qRegisterResourceData call site's arguments (RVAs), as scan_args reads them.
#[derive(Default, Debug, Clone, PartialEq)]
pub(crate) struct Reg {
    call: u64,
    tree: Option<u64>,
    names: Option<u64>,
    data: Option<u64>,
    version: Option<u32>,
}

/// Every call site in the python's order: each code section's FF 15 hits, then the E8 calls
/// to a thunk.
pub(crate) fn registrations(pe: &Pe) -> Result<Vec<Reg>> {
    let slot = pe.iat_slot(REGISTER)?.context("qRegisterResourceData is not imported")?;
    let mut regs = Vec::new();
    let mut thunks = HashSet::new();
    let target = |sec: &[u8], va: u64, i: usize| i32le(sec, i + 2).map(|r| (va + i as u64 + 6).wrapping_add_signed(r.into()));
    for (va, ro, size) in pe.code_sections() {
        let sec = pe.section(ro, size);
        for i in find_all(sec, &[0xff, 0x15]) {
            if target(sec, va, i) == Some(slot) {
                regs.push(scan_args(pe, sec, va, i));
            }
        }
        for i in find_all(sec, &[0xff, 0x25]) {
            if target(sec, va, i) == Some(slot) {
                thunks.insert(va + i as u64);
            }
        }
    }
    for (va, ro, size) in pe.code_sections() {
        let sec = pe.section(ro, size);
        for i in find_all(sec, &[0xe8]) {
            if i + 5 <= sec.len()
                && let Some(r) = i32le(sec, i + 1)
                && thunks.contains(&(va + i as u64 + 5).wrapping_add_signed(r.into()))
            {
                regs.push(scan_args(pe, sec, va, i));
            }
        }
    }
    Ok(regs)
}

fn find_all<'s>(hay: &'s [u8], needle: &'s [u8]) -> impl Iterator<Item = usize> + 's {
    hay.windows(needle.len()).enumerate().filter(move |(_, w)| *w == needle).map(|(i, _)| i)
}

/// lea rdx/r8/r9 [rip+x] and mov ecx, imm in the 64 bytes before the call: the nearest of each,
/// scanning back from call-7 to call-63.
fn scan_args(pe: &Pe, sec: &[u8], va: u64, call: usize) -> Reg {
    let mut got = Reg { call: pe.base + va + call as u64, ..Default::default() };
    let call = call as i64;
    let stop = (call - 64).max(0);
    let mut j = call - 7;
    while j > stop {
        let ju = j as usize;
        let lea = |slot: &mut Option<u64>| {
            if slot.is_none()
                && let Some(r) = i32le(sec, ju + 3)
            {
                *slot = Some((va + ju as u64 + 7).wrapping_add_signed(r.into()));
            }
        };
        match sec.get(ju..ju + 3) {
            Some([0x48, 0x8d, 0x15]) => lea(&mut got.tree),
            Some([0x4c, 0x8d, 0x05]) => lea(&mut got.names),
            Some([0x4c, 0x8d, 0x0d]) => lea(&mut got.data),
            _ => {}
        }
        if sec.get(ju) == Some(&0xb9) && got.version.is_none() && j + 5 <= call {
            got.version = u32le(sec, ju + 1);
        }
        j -= 1;
    }
    got
}

/// One file of a registration's tree.
pub(crate) struct Entry<'a> {
    pub path: String,
    pub flags: u16,
    pub mtime: u64,
    pub territory: u16,
    pub language: u16,
    pub raw: &'a [u8],
}

/// The tree at the given file offsets, depth first, children in index order.
pub(crate) fn walk(d: &[u8], version: u32, tree: usize, names: usize, data: usize) -> Result<Vec<Entry<'_>>> {
    let nsize = if version == 1 { 14 } else { 22 };
    let short = || anyhow!("resource tree runs past the file");
    let name_at = |off: u32| -> Result<String> {
        let o = names + off as usize;
        let n = u16be(d, o).ok_or_else(short)? as usize;
        let b = d.get(o + 6..o + 6 + 2 * n).ok_or_else(short)?;
        let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16(&units).context("resource name is not UTF-16")
    };
    let mut out = Vec::new();
    // (node, parent path); a stack in reverse child order keeps the python's recursion order.
    let mut stack = vec![(0usize, String::new())];
    let mut visited = 0usize;
    while let Some((i, path)) = stack.pop() {
        visited += 1;
        if visited > 1_000_000 {
            bail!("resource tree does not end");
        }
        let o = tree + i * nsize;
        let name_off = u32be(d, o).ok_or_else(short)?;
        let flags = u16be(d, o + 4).ok_or_else(short)?;
        let mtime = if version >= 2 { u64be(d, o + 14).ok_or_else(short)? } else { 0 };
        let p = if i == 0 { String::new() } else { format!("{path}/{}", name_at(name_off)?) };
        if flags & 2 != 0 {
            let count = u32be(d, o + 6).ok_or_else(short)? as usize;
            let first = u32be(d, o + 10).ok_or_else(short)? as usize;
            for c in (first..first + count).rev() {
                stack.push((c, p.clone()));
            }
        } else {
            let territory = u16be(d, o + 6).ok_or_else(short)?;
            let language = u16be(d, o + 8).ok_or_else(short)?;
            let doff = data + u32be(d, o + 10).ok_or_else(short)? as usize;
            let size = u32be(d, doff).ok_or_else(short)? as usize;
            let raw = d.get(doff + 4..doff + 4 + size).ok_or_else(short)?;
            out.push(Entry { path: p, flags, mtime, territory, language, raw });
        }
    }
    Ok(out)
}

/// A file's bytes: zlib (qCompress, flag 1) before zstd (flag 4), else stored.
pub(crate) fn unpack(flags: u16, raw: &[u8]) -> Result<Vec<u8>> {
    if flags & 1 != 0 {
        let mut out = Vec::new();
        flate2::read::ZlibDecoder::new(raw.get(4..).unwrap_or_default()).read_to_end(&mut out).context("zlib entry")?;
        Ok(out)
    } else if flags & 4 != 0 {
        let mut out = Vec::new();
        ruzstd::decoding::StreamingDecoder::new(raw).map_err(|e| anyhow!("zstd entry: {e}"))?.read_to_end(&mut out).context("zstd entry")?;
        Ok(out)
    } else {
        Ok(raw.to_vec())
    }
}

/// A resource path as a relative path under the output folder, refusing anything that could
/// leave it or that Windows cannot name (the fallback installer is not hash-checked).
fn safe_rel(target: &str) -> Result<&str> {
    let rel = target.trim_start_matches('/');
    let ok = !rel.is_empty()
        && rel.split('/').all(|c| !c.is_empty() && c != "." && c != ".." && !c.contains(['\\', ':', '\0']));
    if ok { Ok(rel) } else { bail!("unsafe resource path {target:?}") }
}

/// Writes every registration's files under `out` and `out/manifest.tsv`, as qrc-extract.py
/// does; returns the number of files.
pub(crate) fn extract(exe: &[u8], out: &Path) -> Result<usize> {
    let pe = Pe::parse(exe)?;
    let regs = registrations(&pe)?;
    log::info!("qRegisterResourceData: {} call sites", regs.len());
    let mut seen: HashMap<String, [u8; 32]> = HashMap::new();
    let mut rows = Vec::new();
    let mut done = HashSet::new();
    for (n, reg) in regs.iter().enumerate() {
        let (Some(tree), Some(names), Some(data)) = (reg.tree, reg.names, reg.data) else {
            log::warn!("call {:#x}: arguments not found, skipped", reg.call);
            continue;
        };
        if !done.insert((tree, names, data)) {
            continue;
        }
        let version = reg.version.unwrap_or(3);
        for e in walk(exe, version, pe.off(tree)?, pe.off(names)?, pe.off(data)?)? {
            let body = unpack(e.flags, e.raw).with_context(|| e.path.clone())?;
            let hash: [u8; 32] = Sha256::digest(&body).into();
            let mut target = e.path.clone();
            if !matches!((e.language, e.territory), (0, 0) | (1, 0)) {
                target += &format!(".locale-{}-{}", e.language, e.territory);
            }
            if seen.get(&target).is_some_and(|h| *h != hash) {
                let mut k = 1;
                while seen.contains_key(&format!("{target}.dup{k}")) {
                    k += 1;
                }
                log::info!("duplicate path with different bytes: {target} (written as .dup{k})");
                target = format!("{target}.dup{k}");
            }
            seen.insert(target.clone(), hash);
            rows.push(format!("{n}\t{:#x}\t{target}\t{}\t{}\t{}\t{}", pe.base + tree, e.flags, e.raw.len(), body.len(), e.mtime));
            let dest = out.join(safe_rel(&target)?);
            std::fs::create_dir_all(dest.parent().unwrap())?;
            std::fs::write(&dest, &body).with_context(|| format!("writing {}", dest.display()))?;
        }
    }
    std::fs::create_dir_all(out)?;
    let mut m = String::from("registration\ttree VA\tpath\tflags\tstored size\tsize\tmtime ms\n");
    m += &rows.join("\n");
    m += "\n";
    std::fs::write(out.join("manifest.tsv"), m)?;
    log::info!("{} files from {} registrations", rows.len(), done.len());
    Ok(rows.len())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tiny rcc tree: `/a.txt` stored, `/d/b.txt` zlib, `/d/c.txt` zstd, `/d/a.txt` with
    /// language 2 territory 3. Returns (tree, names, data) byte blobs for version 3.
    pub(crate) fn rcc(payloads: &[(&str, u16, (u16, u16), &[u8])]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        // Group into the root and one subfolder per first path component.
        let mut names = Vec::new();
        let mut name_off = HashMap::new();
        let mut name = |n: &str| -> u32 {
            *name_off.entry(n.to_string()).or_insert_with(|| {
                let o = names.len() as u32;
                let u: Vec<u16> = n.encode_utf16().collect();
                names.extend((u.len() as u16).to_be_bytes());
                names.extend(0u32.to_be_bytes());
                for c in u {
                    names.extend(c.to_be_bytes());
                }
                o
            })
        };
        let mut data = Vec::new();
        let mut file_node = |n: u32, flags: u16, (lang, terr): (u16, u16), body: &[u8]| {
            let off = data.len() as u32;
            data.extend((body.len() as u32).to_be_bytes());
            data.extend(body);
            let mut v = Vec::new();
            v.extend(n.to_be_bytes());
            v.extend(flags.to_be_bytes());
            v.extend(terr.to_be_bytes());
            v.extend(lang.to_be_bytes());
            v.extend(off.to_be_bytes());
            v.extend(1234u64.to_be_bytes());
            v
        };
        let dir_node = |n: u32, count: u32, first: u32| {
            let mut v = Vec::new();
            v.extend(n.to_be_bytes());
            v.extend(2u16.to_be_bytes());
            v.extend(count.to_be_bytes());
            v.extend(first.to_be_bytes());
            v.extend(0u64.to_be_bytes());
            v
        };
        let top: Vec<_> = payloads.iter().filter(|p| !p.0.contains('/')).collect();
        let sub: Vec<_> = payloads.iter().filter(|p| p.0.starts_with("d/")).collect();
        let root_children = top.len() as u32 + u32::from(!sub.is_empty());
        let mut nodes = vec![dir_node(0, root_children, 1)];
        for p in &top {
            let n = name(p.0);
            nodes.push(file_node(n, p.1, p.2, p.3));
        }
        if !sub.is_empty() {
            let n = name("d");
            let first = 1 + root_children;
            nodes.push(dir_node(n, sub.len() as u32, first));
            for p in &sub {
                let n = name(&p.0[2..]);
                nodes.push(file_node(n, p.1, p.2, p.3));
            }
        }
        (nodes.concat(), names, data)
    }

    pub(crate) fn qcompress(b: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        let mut v = (b.len() as u32).to_be_bytes().to_vec();
        v.extend(e.finish().unwrap());
        v
    }

    /// A zstd frame holding `b` as one raw block (no encoder needed).
    pub(crate) fn zstd_raw(b: &[u8]) -> Vec<u8> {
        assert!(b.len() < 256);
        let mut v = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, b.len() as u8];
        let h = 1u32 | ((b.len() as u32) << 3);
        v.extend(&h.to_le_bytes()[..3]);
        v.extend(b);
        v
    }

    #[test]
    fn walks_and_unpacks_a_tree() {
        let z = qcompress(b"zlib body");
        let s = zstd_raw(b"zstd body");
        let (tree, names, data) = rcc(&[
            ("a.txt", 0, (1, 0), b"plain"),
            ("d/b.txt", 1, (0, 0), &z),
            ("d/c.txt", 4, (1, 0), &s),
            ("d/a.txt", 0, (2, 3), b"localized"),
        ]);
        let blob = [tree.clone(), names.clone(), data.clone()].concat();
        let got = walk(&blob, 3, 0, tree.len(), tree.len() + names.len()).unwrap();
        let paths: Vec<_> = got.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/a.txt", "/d/b.txt", "/d/c.txt", "/d/a.txt"]);
        let bodies: Vec<_> = got.iter().map(|e| unpack(e.flags, e.raw).unwrap()).collect();
        assert_eq!(bodies, [b"plain".to_vec(), b"zlib body".to_vec(), b"zstd body".to_vec(), b"localized".to_vec()]);
        assert_eq!((got[3].language, got[3].territory, got[0].mtime), (2, 3, 1234));
    }

    #[test]
    fn refuses_paths_that_leave_the_folder() {
        assert_eq!(safe_rel("/qml/a.qml").unwrap(), "qml/a.qml");
        for bad in ["/../x", "/a//b", "/a/./b", "/c:/x", "/a\\b", "/"] {
            assert!(safe_rel(bad).is_err(), "{bad}");
        }
    }
}
