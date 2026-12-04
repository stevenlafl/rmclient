//! The Qt path helpers the app's EPUB code joins archive paths with, as they behave in the
//! Windows build (Q_OS_WIN): QDir::cleanPath (qtbase/src/corelib/io/qdir.cpp:2219-2431, with
//! rootLength :56-90) and QFileInfo::path (QFileSystemEntry::path). The paths here are archive
//! paths, but the Windows rules still apply: backslashes become slashes, and a drive letter or
//! a leading `//server/` counts as a root.

/// QDir::cleanPath.
pub fn clean_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let mut buf: Vec<char> = from_native_separators(path);
    normalize_segments(&mut buf, Mode::Local);
    // Strip the last slash except for root directories (and "c:/").
    if buf.len() > 1 && buf.last() == Some(&'/') && !(buf.len() == 3 && buf[1] == ':') {
        buf.pop();
    }
    buf.into_iter().collect()
}

/// QDir::fromNativeSeparators on Windows: QFileSystemEntry::removeUncOrLongPathPrefix
/// (qfilesystementry.cpp:264-290) drops a leading `//?/` or `/??/` (either slash kind, the same
/// one throughout) and turns a following `UNC/` into `//`, then backslashes become slashes.
fn from_native_separators(path: &str) -> Vec<char> {
    let mut c: Vec<char> = path.chars().collect();
    if c.len() >= 4 && (c[0] == '\\' || c[0] == '/') {
        let slash = c[0];
        if c[2] == '?' && c[3] == slash && (c[1] == slash || c[1] == '?') {
            c.drain(..4);
            if c.len() >= 4 && c[0] == 'U' && c[1] == 'N' && c[2] == 'C' && c[3] == slash {
                c[2] = slash;
                c.drain(..2);
            }
        }
    }
    c.into_iter().map(|x| if x == '\\' { '/' } else { x }).collect()
}

/// The two normalizations the app reaches: cleanPath's (DefaultNormalization) and a QUrl path
/// that is not a local file's (UrlNormalizationMode | RemotePath, qurl.cpp:571-577), as
/// QUrl::resolved runs it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Local,
    RemoteUrl,
}

/// rootLength with the Windows rules (qdir.cpp:56-90).
fn root_length(name: &[char], mode: Mode) -> usize {
    let len = name.len();
    let first = name.first().copied().unwrap_or('\0');
    let mut second = name.get(1).copied().unwrap_or('\0');
    let url = mode == Mode::RemoteUrl;
    if first == '/' && second == '/' && !url {
        // A UNC server name, '//server/', is part of the prefix.
        return name.iter().skip(2).position(|&c| c == '/').map_or(len, |p| p + 2 + 1);
    }
    let mut drive = 2;
    if first == '/' && url && len > 2 && name[2] == ':' {
        // "/c:" in a URL path.
        drive += 1;
        second = ':';
    }
    if second == ':' {
        return if len > drive && name[drive] == '/' { drive + 1 } else { drive };
    }
    usize::from(first == '/')
}

/// QUrl's path normalization for a URL that is not a local file: dot segments removed as RFC
/// 3986 5.2.4 says, slashes kept, nothing put in place of an empty result.
pub fn normalize_url_path(path: &str) -> String {
    let mut buf: Vec<char> = path.chars().collect();
    normalize_segments(&mut buf, Mode::RemoteUrl);
    buf.into_iter().collect()
}

fn find_start_of_non_normalized(s: &[char], mut i: usize, remote: bool) -> usize {
    let n = s.len();
    let mut last_was_slash = true;
    while i < n {
        if last_was_slash && s[i] == '.' {
            if i + 1 == n || s[i + 1] == '/' {
                break;
            }
            if s[i + 1] == '.' && (i + 2 == n || s[i + 2] == '/') {
                break;
            }
        }
        if !remote && last_was_slash && s[i] == '/' && i > 0 {
            i -= 1;
            break;
        }
        last_was_slash = s[i] == '/';
        i += 1;
    }
    i
}

/// qt_normalizePathSegments (qdir.cpp:2273-2390), in place: `out` writes over the buffer behind
/// `inp`, as Qt's pointers do. Reading at the end gives '\0', which Qt relies on.
fn normalize_segments(p: &mut Vec<char>, mode: Mode) {
    let remote = mode == Mode::RemoteUrl;
    let prefix = root_length(p, mode);
    let n = p.len();
    let i = find_start_of_non_normalized(p, prefix, remote);
    if i == n {
        return;
    }
    let at = |p: &Vec<char>, k: usize| p.get(k).copied().unwrap_or('\0');
    let end = n;
    let mut start = prefix;
    let mut out = i;
    let mut inp = i;
    loop {
        if at(p, inp) == '/' {
            p[out] = p[inp];
            out += 1;
            inp += 1;
            while inp < end && p[inp] == '/' {
                if remote {
                    p[out] = p[inp];
                    out += 1;
                }
                inp += 1;
            }
        }
        #[derive(PartialEq)]
        enum T {
            Nothing,
            Dot,
            DotDot,
        }
        let mut t = T::Nothing;
        if at(p, inp) == '.' {
            if inp + 1 == end || at(p, inp + 1) == '/' {
                t = T::Dot;
            } else if at(p, inp + 1) == '.' && (inp + 2 == end || at(p, inp + 2) == '/') {
                t = T::DotDot;
            }
        }
        if t == T::Nothing {
            while inp < end && p[inp] != '/' {
                p[out] = p[inp];
                out += 1;
                inp += 1;
            }
            if inp < end {
                continue;
            }
            break;
        }
        if t == T::DotDot {
            if out == start && !remote {
                // Can't go further up: "re-root" without cleaning this segment.
                p[out] = '.';
                p[out + 1] = '.';
                out += 2;
                if inp + 2 != end {
                    p[out] = '/';
                    out += 1;
                    inp += 1;
                }
                start = out;
                inp += 2;
                if inp < end {
                    continue;
                }
                break;
            }
            if out > start {
                out -= 1;
            }
            while out > start && p[out - 1] != '/' {
                out -= 1;
            }
            inp += 2;
        } else {
            inp += 1;
        }
        if inp != end && out > start && p[out - 1] == '/' {
            out -= 1;
        }
        if out == start {
            if inp != end && at(p, inp) == '/' {
                inp += 1;
            }
            while prefix == 0 && inp != end && at(p, inp) == '/' {
                inp += 1;
            }
        }
        if inp >= end {
            break;
        }
    }
    p.truncate(out);
    if !remote && p.is_empty() {
        p.push('.');
    }
}

/// QFileInfo(path).path(): the part before the last '/', "." when there is none, "/" for a file
/// at the root; a drive prefix ("c:" or "c:/") is kept whole.
pub fn file_info_path(path: &str) -> String {
    let c: Vec<char> = path.chars().map(|c| if c == '\\' { '/' } else { c }).collect();
    let drive = c.len() >= 2 && c[1] == ':';
    match c.iter().rposition(|&x| x == '/') {
        None if drive => c[..2].iter().collect(),
        None => ".".into(),
        Some(0) => "/".into(),
        Some(2) if drive => c[..3].iter().collect(),
        Some(k) => c[..k].iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qt_tst_qdir_windows_rows() {
        // tst_qdir.cpp cleanPath_data (qtbase/tests/auto/corelib/io/qdir), the rows a Windows
        // build runs.
        for (i, o) in [
            ("/Users/sam/troll/qt4.0//..", "/Users/sam/troll"),
            ("/Users/sam////troll/qt4.0//..", "/Users/sam/troll"),
            ("/", "/"),
            ("/path/..", "/"),
            ("/..", "/.."),
            ("../.", ".."),
            ("../..", "../.."),
            ("d:\\a\\bc\\def\\..", "d:/a/bc"),
            ("d:\\a\\bc\\def\\../../..", "d:/"),
            (".//file1.txt", "file1.txt"),
            ("/foo/bar/..//file1.txt", "/foo/file1.txt"),
            ("//", "/"),
            ("c:\\", "c:/"),
            ("//foo//bar", "//foo/bar"),
            ("ab/a/", "ab/a"),
            ("c://", "c:/"),
            ("c://foo", "c:/foo"),
            ("//c:/foo", "//c:/foo"),
            ("A:/path/..", "A:/"),
            ("A:/..", "A:/.."),
            ("//server/path/..", "//server"),
            ("//server/..", "//server/.."),
            ("\\\\?\\d:\\", "d:/"),
            ("//?/d:/", "d:/"),
            ("//?/d:\\", "d:/"),
            ("\\\\?\\d:/", "d:/"),
            ("\\\\?\\UNC\\localhost\\c$\\tmp.txt", "//localhost/c$/tmp.txt"),
            ("//?/UNC/localhost/c$/tmp.txt", "//localhost/c$/tmp.txt"),
            ("//?/UNC/localhost\\c$\\tmp.txt", "//localhost/c$/tmp.txt"),
            ("\\\\?\\UNC\\localhost/c$/tmp.txt", "//localhost/c$/tmp.txt"),
            ("foo/..", "."),
            ("foo/../", "."),
            ("/foo/./bar", "/foo/bar"),
            ("./foo/..", "."),
            ("./foo/../", "."),
            (":/prefix/foo.bar", ":/prefix/foo.bar"),
            ("://prefix/..//prefix/foo.bar", ":/prefix/foo.bar"),
        ] {
            assert_eq!(clean_path(i), o, "{i}");
        }
    }

    #[test]
    fn clean_path_as_qt() {
        // Qt's own examples (qdir.cpp docs) and tst_qdir cleanPath cases that apply to Windows.
        for (i, o) in [
            ("./local", "local"),
            ("local/../bin", "bin"),
            ("/local/usr/../bin", "/local/bin"),
            ("OEBPS/Styles/../Fonts/a.ttf", "OEBPS/Fonts/a.ttf"),
            ("./fonts/a.ttf", "fonts/a.ttf"),
            ("a//b///c", "a/b/c"),
            ("a/./b/.", "a/b"),
            ("a/b/", "a/b"),
            ("../a", "../a"),
            ("a/../../b", "../b"),
            ("..", ".."),
            (".", "."),
            ("a/..", "."),
            ("/", "/"),
            ("/..", "/.."),
            ("a\\b\\..\\c", "a/c"),
            ("c:/", "c:/"),
            ("c:/a/../..", "c:/.."),
            ("//server/share/../x", "//server/x"),
            ("OEBPS/Text/ch01.xhtml", "OEBPS/Text/ch01.xhtml"),
            (".//a", "a"),
            ("", ""),
        ] {
            assert_eq!(clean_path(i), o, "{i}");
        }
    }

    #[test]
    fn file_info_path_as_qt() {
        assert_eq!(file_info_path("OEBPS/Styles/main.css"), "OEBPS/Styles");
        assert_eq!(file_info_path("main.css"), ".");
        assert_eq!(file_info_path("/main.css"), "/");
        assert_eq!(file_info_path("c:/x.css"), "c:/");
    }
}
