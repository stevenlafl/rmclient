//! appres on synthetic inputs (no network: the download tests talk to a server on 127.0.0.1),
//! and, ignored, the real installer from a checkout's input/.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use super::qrc::tests::{qcompress, rcc, zstd_raw};
use super::*;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rmclient-appres-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    d
}

const SEC_VA: u32 = 0x1000;
const SEC_RO: u32 = 0x200;
const BASE: u64 = 0x1_4000_0000;

/// A minimal PE32+ with one executable section that imports qRegisterResourceData and calls
/// it three times: `call [rip]` with tree 1, again with tree 1 (cleanup), and `call rel32`
/// through a `jmp [rip]` thunk with tree 2.
fn synthetic_exe(tree1: &(Vec<u8>, Vec<u8>, Vec<u8>), tree2: &(Vec<u8>, Vec<u8>, Vec<u8>)) -> Vec<u8> {
    let mut s = vec![0u8; 0x200];
    let rva = |o: usize| SEC_VA + o as u32;
    let put32 = |s: &mut Vec<u8>, o: usize, v: u32| s[o..o + 4].copy_from_slice(&v.to_le_bytes());
    // Import descriptor (ilt, time, chain, name, iat), then a zero one.
    put32(&mut s, 0, rva(0x100));
    put32(&mut s, 12, rva(0x180));
    put32(&mut s, 16, rva(0x140));
    let hint_name = rva(0x1a0) as u64;
    s[0x100..0x108].copy_from_slice(&hint_name.to_le_bytes());
    s[0x140..0x148].copy_from_slice(&hint_name.to_le_bytes());
    s[0x180..0x18c].copy_from_slice(b"Qt6Core.dll\0");
    let n = b"?qRegisterResourceData@@YA_NHPEBE00@Z\0";
    s[0x1a2..0x1a2 + n.len()].copy_from_slice(n);
    let slot = rva(0x140) as i64;
    // Data blobs after the code.
    let data_at = 0x400usize;
    let mut blobs = Vec::new();
    let place = |b: &[u8], blobs: &mut Vec<u8>| -> u32 {
        let o = data_at + blobs.len();
        blobs.extend_from_slice(b);
        while blobs.len() % 8 != 0 {
            blobs.push(0);
        }
        rva(o)
    };
    let t1 = (place(&tree1.0, &mut blobs), place(&tree1.1, &mut blobs), place(&tree1.2, &mut blobs));
    let t2 = (place(&tree2.0, &mut blobs), place(&tree2.1, &mut blobs), place(&tree2.2, &mut blobs));
    // Code.
    let mut code: Vec<u8> = Vec::new();
    let code_at = 0x200usize;
    let rel = |code: &Vec<u8>, len: usize, target: u32| -> [u8; 4] { ((target as i64 - rva(code_at + code.len() + len) as i64) as i32).to_le_bytes() };
    let args = |code: &mut Vec<u8>, t: (u32, u32, u32)| {
        code.extend([0xb9, 3, 0, 0, 0]);
        for (op, target) in [([0x48, 0x8d, 0x15], t.0), ([0x4c, 0x8d, 0x05], t.1), ([0x4c, 0x8d, 0x0d], t.2)] {
            let r = rel(code, 7, target);
            code.extend(op);
            code.extend(r);
        }
    };
    for _ in 0..2 {
        args(&mut code, t1);
        let r = ((slot - rva(code_at + code.len() + 6) as i64) as i32).to_le_bytes();
        code.extend([0xff, 0x15]);
        code.extend(r);
        code.extend([0x90; 64]);
    }
    // The thunk, then a call to it.
    let thunk = rva(code_at + code.len());
    let r = ((slot - rva(code_at + code.len() + 6) as i64) as i32).to_le_bytes();
    code.extend([0xff, 0x25]);
    code.extend(r);
    code.extend([0x90; 64]);
    args(&mut code, t2);
    let r = rel(&code, 5, thunk);
    code.push(0xe8);
    code.extend(r);
    code.extend([0xc3]);
    assert!(code_at + code.len() <= data_at);
    s.resize(data_at, 0);
    s[code_at..code_at + code.len()].copy_from_slice(&code);
    s.extend(blobs);
    while s.len() % 0x200 != 0 {
        s.push(0);
    }
    // Headers.
    let mut h = vec![0u8; SEC_RO as usize];
    h[0..2].copy_from_slice(b"MZ");
    h[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    h[0x40..0x44].copy_from_slice(b"PE\0\0");
    let pe = 0x40;
    h[pe + 4..pe + 6].copy_from_slice(&0x8664u16.to_le_bytes());
    h[pe + 6..pe + 8].copy_from_slice(&1u16.to_le_bytes());
    h[pe + 20..pe + 22].copy_from_slice(&240u16.to_le_bytes());
    let opt = pe + 24;
    h[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
    h[opt + 24..opt + 32].copy_from_slice(&BASE.to_le_bytes());
    h[opt + 120..opt + 124].copy_from_slice(&SEC_VA.to_le_bytes());
    let sec = opt + 240;
    h[sec..sec + 5].copy_from_slice(b".text");
    let size = s.len() as u32;
    for (o, v) in [(8, size), (12, SEC_VA), (16, size), (20, SEC_RO), (36, 0x6000_0020)] {
        h[sec + o..sec + o + 4].copy_from_slice(&v.to_le_bytes());
    }
    [h, s].concat()
}

fn trees() -> ((Vec<u8>, Vec<u8>, Vec<u8>), (Vec<u8>, Vec<u8>, Vec<u8>)) {
    let z = qcompress(b"zlib body");
    let zs = zstd_raw(b"zstd body");
    let t1 = rcc(&[("a.txt", 0, (1, 0), b"plain"), ("d/b.txt", 1, (0, 0), &z), ("d/c.txt", 4, (1, 0), &zs), ("d/a.txt", 0, (2, 3), b"localized")]);
    let t2 = rcc(&[("a.txt", 0, (1, 0), b"other plain"), ("d/b.txt", 0, (0, 0), b"zlib body")]);
    (t1, t2)
}

#[test]
fn registrations_follow_the_script() {
    let (t1, t2) = trees();
    let exe = synthetic_exe(&t1, &t2);
    let pe = qrc::Pe::parse(&exe).unwrap();
    let regs = qrc::registrations(&pe).unwrap();
    assert_eq!(regs.len(), 3, "{regs:?}");
}

#[test]
fn extracts_the_tree_and_manifest_as_the_script_does() {
    let (t1, t2) = trees();
    let exe = synthetic_exe(&t1, &t2);
    let out = tmp("qrc");
    assert_eq!(qrc::extract(&exe, &out).unwrap(), 6);
    let read = |p: &str| std::fs::read(out.join(p)).unwrap();
    assert_eq!(read("a.txt"), b"plain");
    assert_eq!(read("a.txt.dup1"), b"other plain");
    assert_eq!(read("d/b.txt"), b"zlib body");
    assert_eq!(read("d/c.txt"), b"zstd body");
    assert_eq!(read("d/a.txt.locale-2-3"), b"localized");
    let m = String::from_utf8(read("manifest.tsv")).unwrap();
    let tree1 = BASE + u64::from(SEC_VA) + 0x400;
    let first = format!("0\t{tree1:#x}\t/a.txt\t0\t5\t5\t1234");
    let lines: Vec<&str> = m.lines().collect();
    assert_eq!(lines[0], "registration\ttree VA\tpath\tflags\tstored size\tsize\tmtime ms");
    assert_eq!(lines[1], first);
    assert!(lines[2].starts_with("0\t") && lines[2].contains("\t/d/b.txt\t1\t"), "{m}");
    // The cleanup call (registration 1) is the same tree; the thunk call is registration 2.
    assert!(lines[5].starts_with("2\t") && lines[5].contains("\t/a.txt.dup1\t0\t11\t11\t"), "{m}");
    assert!(lines[6].starts_with("2\t") && lines[6].contains("\t/d/b.txt\t0\t"), "{m}");
    assert!(m.ends_with('\n') && lines.len() == 7);
    std::fs::remove_dir_all(out).ok();
}

/// A Qt Installer Framework stand-in: installerbase bytes holding a stray signature, an
/// archive without the exe (part00), then a solid LZMA archive with the exe second.
fn synthetic_installer(exe: &[u8]) -> Vec<u8> {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod, SourceReader};
    let archive = |files: &[(&str, &[u8])]| {
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderConfiguration::new(EncoderMethod::LZMA)]);
        let entries = files.iter().map(|(n, _)| ArchiveEntry::new_file(n)).collect();
        let readers = files.iter().map(|(_, b)| SourceReader::new(std::io::Cursor::new(b.to_vec()))).collect();
        w.push_archive_entries(entries, readers).unwrap();
        w.finish().unwrap().into_inner()
    };
    let mut v = b"MZ installerbase ".to_vec();
    v.extend(SIG);
    v.extend(b" not an archive ");
    v.extend(archive(&[("mime/packages/freedesktop.org.xml", b"<mime-info/>")]));
    v.extend(archive(&[("Qt6Core.dll", &[7u8; 5000]), ("reMarkable.exe", exe)]));
    v.extend(b"trailing metadata");
    v
}

#[test]
fn installs_from_an_installer_into_a_marked_version_folder() {
    let (t1, t2) = trees();
    let exe = synthetic_exe(&t1, &t2);
    let dir = tmp("install");
    let installer = dir.join("reMarkable-9.9.9.9-win64.exe");
    std::fs::write(&installer, synthetic_installer(&exe)).unwrap();
    assert_eq!(read_remarkable_exe(&installer).unwrap(), exe);
    let root = dir.join("app-resources");
    let ours = format!(".tmp-9.9.9.9-{}", std::process::id());
    std::fs::create_dir_all(root.join(&ours).join("qrc")).unwrap();
    std::fs::create_dir_all(root.join(".tmp-9.9.9.9-1/qrc")).unwrap();
    std::fs::create_dir_all(root.join("9.9.9.9/qrc")).unwrap();
    assert_eq!(installed_in(&root), None, "a folder with no marker is not an install");
    let src = Source { version: "9.9.9.9".into(), url: "https://downloads.remarkable.com/x/reMarkable-9.9.9.9-win64.exe".into(), length: 0, sha256: None };
    let q = install(&installer, &src, &root).unwrap();
    assert_eq!(q, root.join("9.9.9.9/qrc"));
    assert_eq!(installed_in(&root), Some(q.clone()));
    assert_eq!(std::fs::read(q.join("d/c.txt")).unwrap(), b"zstd body");
    assert!(!root.join(&ours).exists(), "our own leftovers are cleared");
    assert!(root.join(".tmp-9.9.9.9-1").exists(), "a fresh one may be another rmclient's");
    let m: Marker = serde_json::from_slice(&std::fs::read(root.join("9.9.9.9/installed.json")).unwrap()).unwrap();
    assert_eq!((m.version.as_str(), m.verified, m.files), ("9.9.9.9", false, 6));
    assert_eq!(m.sha256, sha256_file(&installer).unwrap());
    // The pinned version wins over a newer one.
    std::fs::create_dir_all(root.join(PINNED.version).join("qrc")).unwrap();
    std::fs::write(root.join(PINNED.version).join("installed.json"), "{}").unwrap();
    assert_eq!(installed_in(&root), Some(root.join(PINNED.version).join("qrc")));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn an_installer_without_the_exe_is_refused() {
    let dir = tmp("noexe");
    let p = dir.join("x.exe");
    std::fs::write(&p, b"no archives at all").unwrap();
    assert!(read_remarkable_exe(&p).unwrap_err().to_string().contains("no 7z archives"));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn signatures_are_found_across_read_chunks() {
    let dir = tmp("sigs");
    let p = dir.join("x");
    let mut v = vec![0u8; (1 << 20) - 3];
    v.extend(SIG);
    v.extend([0u8; 10]);
    v.extend(SIG);
    std::fs::write(&p, &v).unwrap();
    let mut f = std::fs::File::open(&p).unwrap();
    assert_eq!(signatures(&mut f).unwrap(), [(1 << 20) - 3, (1 << 20) - 3 + 16]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn installer_urls_and_the_feed_are_checked_like_fetch_sh() {
    assert_eq!(installer_name(PINNED.url, HOST).unwrap(), ("reMarkable-3.29.0.1804-win64.exe".into(), "3.29.0.1804".into()));
    for bad in ["http://downloads.remarkable.com/a/reMarkable-1.2-win64.exe", "https://evil.example/reMarkable-1.2-win64.exe", "https://downloads.remarkable.com/a/reMarkable-..-win64.exe", "https://downloads.remarkable.com/a/setup.exe"] {
        assert!(installer_name(bad, HOST).is_err(), "{bad}");
    }
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle"><channel><item><title>reMarkableWindows 1804.0</title><enclosure url="https://downloads.remarkable.com/desktop/production/win/reMarkable-3.29.0.1804-win64.exe" sparkle:version="1804.0" sparkle:shortVersionString="3.29.0.1804" length="100005368" type="application/octet-stream"></enclosure></item></channel></rss>"#;
    let s = parse_feed(xml, HOST).unwrap();
    assert_eq!((s.version.as_str(), s.length, s.sha256), ("3.29.0.1804", 100_005_368, None));
}

// --- downloads against a local server ---

#[derive(Clone)]
enum Reply {
    /// Honour Range; send at most this many bytes then close (None: all).
    Serve(Option<usize>),
    /// Honour Range, send this many bytes, then hold the connection open, silent.
    Stall(usize),
    /// Ignore Range: 200 with the whole body.
    Whole,
    Status(u16, &'static str),
}

/// Serves `body` at any path, one scripted reply per connection (the last repeats). Returns
/// the base URL and the Range headers seen.
async fn server(body: Vec<u8>, script: Vec<Reply>) -> (String, Arc<std::sync::Mutex<Vec<Option<String>>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    let n = Arc::new(AtomicUsize::new(0));
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let (body, script, seen, n) = (body.clone(), script.clone(), seen2.clone(), n.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let k = c.read(&mut buf).await.unwrap();
                let head = String::from_utf8_lossy(&buf[..k]).to_lowercase();
                let range = head.lines().find_map(|l| l.strip_prefix("range: bytes=")).map(|r| r.trim_end_matches('-').to_owned());
                seen.lock().unwrap().push(range.clone());
                let i = n.fetch_add(1, Ordering::SeqCst).min(script.len() - 1);
                let out = match &script[i] {
                    Reply::Status(code, extra) => format!("HTTP/1.1 {code} X\r\ncontent-length: 0\r\nconnection: close\r\n{extra}\r\n").into_bytes(),
                    Reply::Whole => [format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len()).into_bytes(), body.clone()].concat(),
                    Reply::Stall(n) => {
                        let start: usize = range.as_deref().map_or(0, |r| r.parse().unwrap());
                        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len() - start);
                        c.write_all(&[head.into_bytes(), body[start..start + n].to_vec()].concat()).await.ok();
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    Reply::Serve(cut) => {
                        let start: usize = range.as_deref().map_or(0, |r| r.parse().unwrap());
                        let rest = &body[start..];
                        let head = if range.is_some() {
                            format!("HTTP/1.1 206 Partial\r\ncontent-length: {}\r\ncontent-range: bytes {start}-{}/{}\r\nconnection: close\r\n\r\n", rest.len(), body.len() - 1, body.len())
                        } else {
                            format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", rest.len())
                        };
                        let send = cut.map_or(rest.len(), |c| c.min(rest.len()));
                        [head.into_bytes(), rest[..send].to_vec()].concat()
                    }
                };
                c.write_all(&out).await.ok();
                c.shutdown().await.ok();
            });
        }
    });
    (base, seen)
}

fn cfg(base: &str) -> fetch::Config {
    fetch::Config {
        attempts: 4,
        first_backoff: Duration::from_millis(1),
        max_wait: Duration::from_millis(50),
        pinned: Source { version: "0".into(), url: format!("{base}/pinned/reMarkable-0-win64.exe"), length: 1, sha256: None },
        feed_url: format!("{base}/appcast.xml"),
        host: format!("{base}/"),
        stall: Duration::from_millis(300),
    }
}

fn source(base: &str, body: &[u8], hash: bool) -> Source {
    use sha2::Digest;
    Source {
        version: "1.2.3.4".into(),
        url: format!("{base}/desktop/reMarkable-1.2.3.4-win64.exe"),
        length: body.len() as u64,
        sha256: hash.then(|| hex::encode(Sha256::digest(body))),
    }
}

async fn get(base: &str, src: &Source, dir: &Path) -> Result<PathBuf> {
    let http = reqwest::Client::new();
    fetch::download(&http, src, dir, &cfg(base), &AtomicBool::new(false), &|_, _| {}).await
}

#[tokio::test]
async fn a_download_resumes_its_part_file_with_a_range() {
    let body: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
    let (base, seen) = server(body.clone(), vec![Reply::Serve(None)]).await;
    let dir = tmp("resume");
    std::fs::write(dir.join("reMarkable-1.2.3.4-win64.exe.part"), &body[..12_345]).unwrap();
    let p = get(&base, &source(&base, &body, true), &dir).await.unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), body);
    assert_eq!(*seen.lock().unwrap(), [Some("12345".to_string())]);
    assert!(!dir.join("reMarkable-1.2.3.4-win64.exe.part").exists());
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn a_cut_connection_continues_and_a_200_starts_over() {
    let body: Vec<u8> = (0..40_000u32).map(|i| (i % 13) as u8).collect();
    let (base, seen) = server(body.clone(), vec![Reply::Serve(Some(10_000)), Reply::Whole]).await;
    let dir = tmp("cut");
    let p = get(&base, &source(&base, &body, true), &dir).await.unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), body);
    assert_eq!(*seen.lock().unwrap(), [None, Some("10000".to_string())]);
    std::fs::remove_dir_all(dir).ok();
}

/// A connection that goes quiet without closing is dropped after Config::stall and resumed.
#[tokio::test]
async fn a_stalled_connection_is_retried() {
    let body: Vec<u8> = (0..30_000u32).map(|i| (i % 7) as u8).collect();
    let (base, seen) = server(body.clone(), vec![Reply::Stall(5_000), Reply::Serve(None)]).await;
    let dir = tmp("stall");
    let p = get(&base, &source(&base, &body, true), &dir).await.unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), body);
    assert_eq!(*seen.lock().unwrap(), [None, Some("5000".to_string())]);
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn too_many_requests_waits_and_retries() {
    let body = b"installer bytes".to_vec();
    let (base, seen) = server(body.clone(), vec![Reply::Status(429, "retry-after: 0\r\n"), Reply::Status(503, ""), Reply::Serve(None)]).await;
    let dir = tmp("429");
    get(&base, &source(&base, &body, true), &dir).await.unwrap();
    assert_eq!(seen.lock().unwrap().len(), 3);
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn a_missing_installer_is_gone() {
    let (base, _) = server(Vec::new(), vec![Reply::Status(404, "")]).await;
    let dir = tmp("gone");
    let e = get(&base, &source(&base, b"xyz", true), &dir).await.unwrap_err();
    assert!(matches!(e.downcast_ref::<fetch::Error>(), Some(fetch::Error::Gone(_))), "{e:#}");
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn a_wrong_hash_downloads_once_more_then_fails() {
    let body = b"the wrong bytes!".to_vec();
    let (base, seen) = server(body.clone(), vec![Reply::Serve(None)]).await;
    let dir = tmp("hash");
    let mut src = source(&base, &body, true);
    src.sha256 = Some("00".repeat(32));
    let e = get(&base, &src, &dir).await.unwrap_err();
    assert!(e.to_string().contains("sha256"), "{e:#}");
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "nothing is left behind");
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn cancel_keeps_the_part_file() {
    let body = vec![1u8; 1000];
    let (base, _) = server(body.clone(), vec![Reply::Serve(Some(100))]).await;
    let dir = tmp("cancel");
    let http = reqwest::Client::new();
    let cancel = AtomicBool::new(false);
    let e = fetch::download(&http, &source(&base, &body, true), &dir, &cfg(&base), &cancel, &|got, _| {
        if got >= 100 {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .await
    .unwrap_err();
    assert!(matches!(e.downcast_ref::<fetch::Error>(), Some(fetch::Error::Cancelled)), "{e:#}");
    assert_eq!(std::fs::metadata(dir.join("reMarkable-1.2.3.4-win64.exe.part")).unwrap().len(), 100);
    std::fs::remove_dir_all(dir).ok();
}

/// The pinned URL answering 404 sends ensure to the feed: its build is downloaded (length
/// checked), unpacked, marked unverified, and the installer deleted.
#[tokio::test]
async fn a_gone_pin_falls_back_to_the_feed_build() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (t1, t2) = trees();
    let installer = synthetic_installer(&synthetic_exe(&t1, &t2));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let feed = format!(r#"<rss><channel><item><enclosure url="{base}/win/reMarkable-9.9.9.9-win64.exe" length="{}"/></item></channel></rss>"#, installer.len());
    let paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = paths.clone();
    tokio::spawn(async move {
        loop {
            let (mut c, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let k = c.read(&mut buf).await.unwrap();
            let path = String::from_utf8_lossy(&buf[..k]).split(' ').nth(1).unwrap_or_default().to_owned();
            seen.lock().unwrap().push(path.clone());
            let body: Option<&[u8]> = match path.as_str() {
                "/appcast.xml" => Some(feed.as_bytes()),
                "/win/reMarkable-9.9.9.9-win64.exe" => Some(&installer),
                _ => None,
            };
            let out = match body {
                Some(b) => [format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", b.len()).into_bytes(), b.to_vec()].concat(),
                None => b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
            };
            c.write_all(&out).await.ok();
            c.shutdown().await.ok();
        }
    });
    let root = tmp("fallback");
    let steps = std::sync::Mutex::new(Vec::new());
    let q = ensure(&reqwest::Client::new(), &root, &cfg(&base), &AtomicBool::new(false), &|s| steps.lock().unwrap().push(s)).await.unwrap();
    assert_eq!(q, root.join("9.9.9.9/qrc"));
    assert_eq!(std::fs::read(q.join("a.txt")).unwrap(), b"plain");
    let m: Marker = serde_json::from_slice(&std::fs::read(root.join("9.9.9.9/installed.json")).unwrap()).unwrap();
    assert!(!m.verified);
    assert_eq!(*paths.lock().unwrap(), ["/pinned/reMarkable-0-win64.exe", "/appcast.xml", "/win/reMarkable-9.9.9.9-win64.exe"]);
    assert_eq!(steps.lock().unwrap().last(), Some(&Step::Unpack));
    assert!(std::fs::read_dir(root.join("download")).unwrap().next().is_none(), "the installer is deleted");
    // A second run reuses the install without a request.
    ensure(&reqwest::Client::new(), &root, &cfg(&base), &AtomicBool::new(false), &|_| {}).await.unwrap();
    assert_eq!(paths.lock().unwrap().len(), 3);
    std::fs::remove_dir_all(root).ok();
}

/// The real installer from the main checkout's input/ unpacks to exactly what
/// scripts/extract.sh wrote into extracted/3.29.0.1804/qrc: the same manifest.tsv and the same
/// bytes for every file it lists. Ignored: it needs those gitignored files and takes a while.
#[test]
#[ignore]
fn the_real_installer_unpacks_as_extract_sh_does() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let installer = std::env::var_os("RMCLIENT_TEST_INSTALLER").map(PathBuf::from).unwrap_or_else(|| repo.join("input/reMarkable-3.29.0.1804-win64.exe"));
    let want = repo.join("extracted/3.29.0.1804/qrc");
    if !installer.is_file() || !want.join("manifest.tsv").is_file() {
        eprintln!("skipped: no {} or no {}", installer.display(), want.display());
        return;
    }
    assert_eq!(sha256_file(&installer).unwrap(), PINNED.sha256);
    let root = tmp("real");
    let q = install(&installer, &Source::pinned(), &root).unwrap();
    compare_trees(&q, &want);
    std::fs::remove_dir_all(root).ok();
}

/// Every path manifest.tsv lists (and the manifest itself) has the same bytes in both trees,
/// and `got` has nothing else.
pub(crate) fn compare_trees(got: &Path, want: &Path) {
    let m = std::fs::read_to_string(want.join("manifest.tsv")).unwrap();
    assert_eq!(std::fs::read_to_string(got.join("manifest.tsv")).unwrap(), m, "manifest.tsv differs");
    let mut paths: Vec<&str> = m.lines().skip(1).map(|l| l.split('\t').nth(2).unwrap()).collect();
    paths.sort();
    paths.dedup();
    for p in &paths {
        let rel = p.trim_start_matches('/');
        assert_eq!(sha256_file(&got.join(rel)).unwrap(), sha256_file(&want.join(rel)).unwrap(), "{p}");
    }
    let mut count = 0;
    let mut stack = vec![got.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                count += 1;
            }
        }
    }
    assert_eq!(count, paths.len() + 1, "files beyond the manifest");
    eprintln!("{} files match {}", paths.len(), want.display());
}
