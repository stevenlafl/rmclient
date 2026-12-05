//! The part of QUrl (qtbase/src/corelib/io/qurl.cpp, Qt 6.10.3) the app's EPUB code resolves
//! resource references with: `doc.baseUrl().resolved(QUrl(src)).path(QUrl::FullyDecoded)`, the
//! base being QUrl(spine item href) (docs/traces/epub-svg-toc.md 1.3, epub-css-matcher.md 8).
//! Parsing follows QUrlPrivate::parse in TolerantMode, which stores every part recoded to its
//! PrettyDecoded form (recodeFromUser, qt_urlRecode in qurlrecode.cpp): an unreserved %XX such
//! as `%2E` is decoded there, before resolved() removes dot segments, so `%2E%2E` is a `..`; a
//! `%` without two hex digits makes every `%` in that part a `%25`; a %XX run that is valid
//! UTF-8 becomes the character. resolved() follows QUrl::resolved with mergePaths, and
//! path(FullyDecoded) is qurlrecode.cpp's decode(): each remaining %XX becomes its byte, U+FFFD
//! from 0x80 up. Checked against the app's Qt6Core by scripts/compare-epub-qt.sh url.
//!
//! A `file` or `webdavs` URL (a local file on Windows) is normalized with UrlNormalizationMode
//! alone, which keeps a leading `..` and folds repeated slashes (normalize_local_url_path).
//!
//! Not ported: host validation (IPv6 literals,
//! qt_ACE_do's IDNA and STD3 checks) is not ported either: any host text but a `[` without its
//! `]` counts as a host, which only matters to mergePaths for a base with an empty path.

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Url {
    scheme: Option<String>,
    /// The raw authority; only toString in the tests and the host test read it.
    authority: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
    /// QUrlPrivate::IsLocalFile: set by a `file` or (on Windows) `webdavs` scheme.
    local_file: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Decode,
    Leave,
    Encode,
}

/// qurlrecode.cpp defaultActionTable, for ' ' to DEL, with one of qurl.cpp's InIsolation lists
/// (the characters set to decode on top of it).
fn action_table(decode: &[u8]) -> [Act; 96] {
    let mut t = [Act::Leave; 96];
    for (i, a) in t.iter_mut().enumerate() {
        let c = i as u8 + b' ';
        *a = match c {
            b' ' | b'-' | b'.' | b'_' | b'~' => Act::Decode,
            _ if c.is_ascii_alphanumeric() => Act::Decode,
            b'"' | b'%' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' | 0x7f => Act::Encode,
            _ => Act::Leave,
        };
    }
    for &c in decode {
        t[(c - b' ') as usize] = Act::Decode;
    }
    t
}

/// qurl.cpp userNameInIsolation from its offsets: pathInIsolation (+5), queryInIsolation (+6),
/// fragmentInIsolation (+7).
const IN_ISOLATION: &[u8] = b":@][/?#\"<>^\\|{}";

fn hex_value(c: char) -> Option<u32> {
    c.to_digit(16)
}

/// QChar::isNonCharacter.
fn non_character(u: u32) -> bool {
    (0xfdd0..=0xfdef).contains(&u) || u & 0xfffe == 0xfffe
}

/// QUtf8Functions::fromUtf8 with QUrlUtf8Traits, over %XX triplets: `s` starts at the `%`
/// whose byte `b` (0x80 or more) leads the sequence. Returns the character and the byte count,
/// or None for anything invalid or cut short (Qt's Error and EndOfString alike).
fn utf8_from_percent(s: &[char], b: u32) -> Option<(char, usize)> {
    let (need, min, mut uc) = match b {
        0..=0xc1 => return None,
        0xc2..=0xdf => (2, 0x80, b & 0x1f),
        0xe0..=0xef => (3, 0x800, b & 0x0f),
        0xf0..=0xf4 => (4, 0x10000, b & 0x07),
        _ => return None,
    };
    // peekByte: a triplet that is not %XX reads as 0 or 0xff, never a continuation byte.
    let peek = |n: usize| -> u32 {
        let p = &s[3 + n * 3..];
        match (p[0], hex_value(p[1]), hex_value(p[2])) {
            ('%', Some(h), Some(l)) => h << 4 | l,
            ('%', _, _) => 0xff,
            _ => 0,
        }
    };
    if (s.len() - 3) / 3 < need - 1 {
        return None;
    }
    for n in 0..need - 1 {
        let x = peek(n);
        if x & 0xc0 != 0x80 {
            return None;
        }
        uc = uc << 6 | (x & 0x3f);
    }
    if uc < min || (0xd800..=0xdfff).contains(&uc) || uc > 0x10ffff || non_character(uc) {
        return None;
    }
    Some((char::from_u32(uc)?, need))
}

fn push_upper_hex(out: &mut String, c: char) {
    out.push(c.to_ascii_uppercase());
}

/// qt_urlRecode(output, input, PrettyDecoded, table), qurlrecode.cpp recode(): what
/// recodeFromUser stores for a part parsed in TolerantMode.
fn recode(input: &str, table: &[Act; 96]) -> String {
    let s: Vec<char> = input.chars().collect();
    recode_pass(&s, table, false).unwrap_or_else(|| recode_pass(&s, table, true).unwrap())
}

/// One recode() run; None asks for the retry where every `%` is written as `%25`.
fn recode_pass(s: &[char], table: &[Act; 96], retry_bad_encoding: bool) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    // Like Qt's, the action outlives the character that set it: a %XX below 0x20 keeps
    // the '%' entry's Encode.
    let mut action = Act::Encode;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let u = c as u32;
        if u < 0x20 {
            action = Act::Encode;
        } else if u < 0x80 {
            action = table[(u - 0x20) as usize];
            if action != Act::Encode {
                out.push(c);
                i += 1;
                continue;
            }
        }
        if c == '%' && retry_bad_encoding {
            out.push_str("%25");
            i += 1;
            continue;
        }
        if c == '%' {
            let (Some(h), Some(l)) = (s.get(i + 1).and_then(|&c| hex_value(c)), s.get(i + 2).and_then(|&c| hex_value(c))) else {
                return None;
            };
            let decoded = h << 4 | l;
            if decoded >= 0x80 {
                if let Some((ch, n)) = utf8_from_percent(&s[i..], decoded) {
                    out.push(ch);
                    i += 3 * n;
                    continue;
                }
                action = Act::Leave;
            } else if decoded >= 0x20 {
                action = table[(decoded - 0x20) as usize];
            }
            if action == Act::Decode {
                out.push(char::from_u32(decoded).unwrap());
            } else {
                // Left encoded, with the hex uppercased.
                out.push('%');
                push_upper_hex(&mut out, s[i + 1]);
                push_upper_hex(&mut out, s[i + 2]);
            }
            i += 3;
            continue;
        }
        if u >= 0x80 {
            out.push(c);
        } else {
            out.push_str(&format!("%{u:02X}"));
        }
        i += 1;
    }
    Some(out)
}

/// qurlrecode.cpp decode(), the FullyDecoded case: %XX becomes the character, U+FFFD from 0x80
/// up; any `%` without two hex digits after it leaves the whole input undecoded.
fn fully_decoded(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let s: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] != '%' {
            out.push(s[i]);
            i += 1;
            continue;
        }
        let (Some(h), Some(l)) = (s.get(i + 1).and_then(|&c| hex_value(c)), s.get(i + 2).and_then(|&c| hex_value(c))) else {
            return input.to_string();
        };
        let v = h << 4 | l;
        out.push(if v >= 0x80 { char::REPLACEMENT_CHARACTER } else { char::from_u32(v).unwrap() });
        i += 3;
    }
    out
}

/// QUrlPrivate::setScheme's check: ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ).
fn valid_scheme(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.iter().enumerate().all(|(i, &c)| c.is_ascii_alphabetic() || (i > 0 && (c.is_ascii_digit() || c == b'+' || c == b'-' || c == b'.')))
}

impl Url {
    /// QUrl(string), QUrlPrivate::parse: the first `#` ends the scan, and a `:` or `?` counts
    /// only before the first `?`. An invalid scheme is not an error: the whole is then a path.
    pub fn parse(url: &str) -> Url {
        let (mut colon, mut question, mut hash) = (None, None, None);
        for (i, c) in url.char_indices() {
            if c == '#' {
                hash = Some(i);
                break;
            }
            if question.is_none() {
                if c == ':' && colon.is_none() {
                    colon = Some(i);
                } else if c == '?' {
                    question = Some(i);
                }
            }
        }
        let mut u = Url::default();
        let mut hier_start = 0;
        if let Some(c) = colon
            && valid_scheme(&url[..c])
        {
            let scheme = url[..c].to_ascii_lowercase();
            u.local_file = scheme == "file" || scheme == "webdavs";
            u.scheme = Some(scheme);
            hier_start = c + 1;
        }
        let path_table = action_table(&IN_ISOLATION[5..]);
        let hier_end = question.unwrap_or(url.len()).min(hash.unwrap_or(url.len()));
        let hier = &url[hier_start..hier_end.max(hier_start)];
        if let Some(rest) = hier.strip_prefix("//") {
            let end = rest.find('/').unwrap_or(rest.len());
            u.authority = Some(rest[..end].to_string());
            u.path = recode(&rest[end..], &path_table);
        } else {
            u.path = recode(hier, &path_table);
        }
        if let Some(q) = question
            && hash.is_none_or(|h| q < h)
        {
            u.query = Some(recode(&url[q + 1..hash.unwrap_or(url.len())], &action_table(&IN_ISOLATION[6..])));
        }
        if let Some(h) = hash {
            u.fragment = Some(recode(&url[h + 1..], &action_table(&IN_ISOLATION[7..])));
        }
        u
    }

    /// The scheme, lowercased, if the URL has a valid one.
    pub fn scheme(&self) -> Option<&str> {
        self.scheme.as_deref()
    }

    /// fragment(QUrl::PrettyDecoded): the fragment as parse stored it (appendToUser returns the
    /// stored form unchanged for PrettyDecoded), None when the URL has no `#`.
    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    /// host.isEmpty() after QUrlPrivate::setAuthority: the user info ends at the first `@`, a
    /// port starts at the last `:` (unless it falls inside a leading `[...]`), and setHost
    /// leaves the host empty when it fails. Of its failures only the missing `]` is ported.
    fn host_empty(&self) -> bool {
        let Some(a) = self.authority.as_deref() else { return true };
        let a = a.split_once('@').map_or(a, |(_, h)| h);
        let mut colon = a.rfind(':');
        if let Some(c) = colon
            && a.starts_with('[')
            && a.find(']').is_none_or(|b| b > c)
        {
            colon = None;
        }
        let host = &a[..colon.unwrap_or(a.len())];
        host.is_empty() || (host.starts_with('[') && !host.ends_with(']'))
    }

    /// QUrlPrivate::mergePaths.
    fn merge_paths(&self, relative: &str) -> String {
        if !self.host_empty() && self.path.is_empty() {
            return format!("/{relative}");
        }
        match self.path.rfind('/') {
            None => relative.to_string(),
            Some(i) => format!("{}{relative}", &self.path[..=i]),
        }
    }

    /// QUrl::resolved.
    pub fn resolved(&self, rel: &Url) -> Url {
        let mut t;
        if rel.scheme.is_some() {
            t = rel.clone();
        } else {
            if rel.authority.is_some() {
                t = rel.clone();
            } else {
                t = Url { authority: self.authority.clone(), ..Url::default() };
                if rel.path.is_empty() {
                    t.path = self.path.clone();
                    t.query = if rel.query.is_some() { rel.query.clone() } else { self.query.clone() };
                } else {
                    t.path = if rel.path.starts_with('/') { rel.path.clone() } else { self.merge_paths(&rel.path) };
                    t.query = rel.query.clone();
                }
            }
            t.scheme = self.scheme.clone();
            t.local_file |= self.local_file;
        }
        t.fragment = rel.fragment.clone();
        // normalizePathSegments: UrlNormalizationMode, plus RemotePath unless a local file.
        t.path = if t.local_file { normalize_local_url_path(&t.path) } else { super::path::normalize_url_path(&t.path) };
        if t.authority.is_none() && !(t.local_file && t.path.starts_with('/')) && t.path.starts_with('/') {
            // fixupNonAuthorityPath: at most one leading slash.
            let n = t.path.len() - t.path.trim_start_matches('/').len();
            t.path.replace_range(..n - 1, "");
        }
        t
    }

    /// path(QUrl::FullyDecoded).
    pub fn path_fully_decoded(&self) -> String {
        fully_decoded(&self.path)
    }

    #[cfg(test)]
    fn to_url_string(&self) -> String {
        let mut s = String::new();
        if let Some(x) = &self.scheme {
            s += x;
            s.push(':');
        }
        if let Some(a) = &self.authority {
            s += "//";
            s += a;
        }
        s += &self.path;
        if let Some(q) = &self.query {
            s.push('?');
            s += q;
        }
        if let Some(f) = &self.fragment {
            s.push('#');
            s += f;
        }
        s
    }
}

/// The archive path a reference in a spine item names: QUrl(href).resolved(QUrl(src))
/// .path(FullyDecoded).
/// qt_normalizePathSegments (qdir.cpp:2272-2391) for a local-file URL: UrlNormalizationMode
/// without RemotePath. rootLength takes a drive ("c:", "/c:/") but no UNC server, repeated
/// slashes fold into one, a `..` above the start is kept, and an empty result is ".". path.rs
/// has only the cleanPath and remote modes, so this one lives here.
fn normalize_local_url_path(path: &str) -> String {
    let mut p: Vec<char> = path.chars().collect();
    let n = p.len();
    let at = |p: &[char], k: usize| p.get(k).copied().unwrap_or('\0');
    // rootLength, Windows rules in URL mode.
    let prefix = {
        let (first, mut second, mut drive) = (at(&p, 0), at(&p, 1), 2);
        if first == '/' && n > 2 && p[2] == ':' {
            drive += 1;
            second = ':';
        }
        if second == ':' {
            if n > drive && p[drive] == '/' { drive + 1 } else { drive }
        } else {
            usize::from(first == '/')
        }
    };
    // findStartOfNonNormalizedPath, not remote.
    let mut i = prefix;
    let mut last_was_slash = true;
    while i < n {
        if last_was_slash && p[i] == '.' && (at(&p, i + 1) == '/' || i + 1 == n || (p[i + 1] == '.' && (i + 2 == n || at(&p, i + 2) == '/'))) {
            break;
        }
        if last_was_slash && p[i] == '/' && i > 0 {
            i -= 1;
            break;
        }
        last_was_slash = p[i] == '/';
        i += 1;
    }
    if i == n {
        return path.to_string();
    }
    let (end, mut start, mut out, mut inp) = (n, prefix, i, i);
    loop {
        if at(&p, inp) == '/' {
            p[out] = '/';
            out += 1;
            inp += 1;
            while inp < end && p[inp] == '/' {
                inp += 1;
            }
        }
        let dot = at(&p, inp) == '.' && (inp + 1 == end || at(&p, inp + 1) == '/');
        let dotdot = !dot && at(&p, inp) == '.' && at(&p, inp + 1) == '.' && (inp + 2 == end || at(&p, inp + 2) == '/');
        if !dot && !dotdot {
            while inp < end && p[inp] != '/' {
                p[out] = p[inp];
                out += 1;
                inp += 1;
            }
        } else if dotdot && out == start {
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
        } else {
            if dotdot {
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
                if inp != end && at(&p, inp) == '/' {
                    inp += 1;
                }
                while prefix == 0 && inp != end && at(&p, inp) == '/' {
                    inp += 1;
                }
            }
        }
        if inp >= end {
            break;
        }
    }
    p.truncate(out);
    if p.is_empty() { ".".into() } else { p.into_iter().collect() }
}

/// QByteArray::fromBase64 with the default options (qbytearray.cpp fromBase64_helper): every
/// character outside the alphabet, `=` included, is skipped; leftover bits are dropped.
pub fn qt_from_base64(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let (mut buf, mut nbits) = (0u32, 0);
    for &ch in input {
        let d = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        buf = (buf << 6) | d as u32;
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push((buf >> nbits) as u8);
            buf &= (1 << nbits) - 1;
        }
    }
    out
}

/// The bytes loadResource gives a `data` URL (FUN_140713cc0): path(FullyDecoded) as UTF-8, cut
/// after its first `;`; when what follows starts with `base64,`, everything after the path's
/// first `,` decoded; otherwise nothing ("unable to decode data:, no ;" or "unknown encoding").
pub fn data_url_bytes(url: &Url) -> Vec<u8> {
    let path = url.path_fully_decoded().into_bytes();
    let Some(semi) = path.iter().position(|&c| c == b';') else {
        log::warn!("unable to decode data:, no ;");
        return Vec::new();
    };
    let rest = &path[semi + 1..];
    if !rest.starts_with(b"base64,") {
        log::warn!("unable to decode data:, unknown encoding");
        return Vec::new();
    }
    let comma = path.iter().position(|&c| c == b',').unwrap_or(semi);
    qt_from_base64(&path[comma + 1..])
}

pub fn resource_path(href: &str, src: &str) -> String {
    Url::parse(href).resolved(&Url::parse(src)).path_fully_decoded()
}

/// What EPubFragmentDocument::loadResource (FUN_140713f70) does with `src` resolved against
/// `href`: a URL whose scheme is "data" (UTF-16 literal at 0x140d28bc8) is decoded in place by
/// FUN_140713cc0 and never reaches the archive; anything else is the archive path
/// (`resource_path`). epub-svg-toc.md 1.3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resource {
    Data(Vec<u8>),
    Path(String),
}

pub fn resource(href: &str, src: &str) -> Resource {
    let url = Url::parse(href).resolved(&Url::parse(src));
    if url.scheme.as_deref() == Some("data") {
        Resource::Data(data_url_bytes(&url))
    } else {
        Resource::Path(url.path_fully_decoded())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qt_tst_qurl_resolving_rows() {
        // tst_qurl.cpp resolving_data (qtbase/tests/auto/corelib/io/qurl), every row but the
        // commented-out "http:g [for backward compatibility]" and "javascript", which tests toString's encoding of a quote.
        for (name, base, rel, want) in [
            ("empty-on-empty", "http://a", "", "http://a"),
            ("empty-on-/", "http://a/", "", "http://a/"),
            ("empty-on-//", "http://a//", "", "http://a//"),
            ("empty-on-/.", "http://a/.", "", "http://a/"),
            ("empty-on-/./", "http://a/./", "", "http://a/"),
            ("empty-on-/..", "http://a/..", "", "http://a/"),
            ("empty-on-/../", "http://a/../", "", "http://a/"),
            ("/-on-empty-with-authority", "http://a", "/", "http://a/"),
            (".-on-empty-with-authority", "http://a", ".", "http://a/"),
            ("./-on-empty-with-authority", "http://a", "./", "http://a/"),
            (".//-on-empty-with-authority", "http://a", ".//", "http://a//"),
            ("..-on-empty-with-authority", "http://a", "..", "http://a/"),
            ("../-on-empty-with-authority", "http://a", "../", "http://a/"),
            ("/-on-empty-no-authority", "scheme:", "/", "scheme:/"),
            (".-on-empty-no-authority", "scheme:", ".", "scheme:"),
            ("./-on-empty-no-authority", "scheme:", "./", "scheme:"),
            (".//-on-empty-no-authority", "scheme:", ".//", "scheme:"),
            ("..-on-empty-no-authority", "scheme:", "..", "scheme:"),
            ("../-on-empty-no-authority", "scheme:", "../", "scheme:"),
            ("scheme-change", "http://a", "https://b", "https://b"),
            ("scheme-change-path", "http://a/", "scheme:", "scheme:"),
            ("g:h", "http://a/b/c/d;p?q", "g:h", "g:h"),
            ("g", "http://a/b/c/d;p?q", "g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/d;p?q", "./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/d;p?q", "g/", "http://a/b/c/g/"),
            ("/g", "http://a/b/c/d;p?q", "/g", "http://a/g"),
            ("//g", "http://a/b/c/d;p?q", "//g", "http://g"),
            ("?y", "http://a/b/c/d;p?q", "?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/d;p?q", "g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q", "#s", "http://a/b/c/d;p?q#s"),
            ("g#s", "http://a/b/c/d;p?q", "g#s", "http://a/b/c/g#s"),
            ("g?y#s", "http://a/b/c/d;p?q", "g?y#s", "http://a/b/c/g?y#s"),
            (";x", "http://a/b/c/d;p?q", ";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/d;p?q", "g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/d;p?q", "g;x?y#s", "http://a/b/c/g;x?y#s"),
            ("[empty]", "http://a/b/c/d;p?q", "", "http://a/b/c/d;p?q"),
            (".", "http://a/b/c/d;p?q", ".", "http://a/b/c/"),
            ("./", "http://a/b/c/d;p?q", "./", "http://a/b/c/"),
            (".//", "http://a/b/c/d;p?q", ".//", "http://a/b/c//"),
            ("..", "http://a/b/c/d;p?q", "..", "http://a/b/"),
            ("../", "http://a/b/c/d;p?q", "../", "http://a/b/"),
            ("..//", "http://a/b/c/d;p?q", "..//", "http://a/b//"),
            ("../g", "http://a/b/c/d;p?q", "../g", "http://a/b/g"),
            ("..//g", "http://a/b/c/d;p?q", "..//g", "http://a/b//g"),
            ("../..", "http://a/b/c/d;p?q", "../..", "http://a/"),
            ("../../", "http://a/b/c/d;p?q", "../../", "http://a/"),
            ("../..//", "http://a/b/c/d;p?q", "../..//", "http://a//"),
            ("../../g", "http://a/b/c/d;p?q", "../../g", "http://a/g"),
            ("../..//g", "http://a/b/c/d;p?q", "../..//g", "http://a//g"),
            ("g:h-on-/", "http://a/b/c/;p?q", "g:h", "g:h"),
            ("g-on-/", "http://a/b/c/;p?q", "g", "http://a/b/c/g"),
            ("./g-on-/", "http://a/b/c/;p?q", "./g", "http://a/b/c/g"),
            ("g/-on-/", "http://a/b/c/;p?q", "g/", "http://a/b/c/g/"),
            ("/g-on-/", "http://a/b/c/;p?q", "/g", "http://a/g"),
            ("//g-on-/", "http://a/b/c/;p?q", "//g", "http://g"),
            ("?y-on-/", "http://a/b/c/;p?q", "?y", "http://a/b/c/;p?y"),
            ("g?y-on-/", "http://a/b/c/;p?q", "g?y", "http://a/b/c/g?y"),
            ("#s-on-/", "http://a/b/c/;p?q", "#s", "http://a/b/c/;p?q#s"),
            ("g#s-on-/", "http://a/b/c/;p?q", "g#s", "http://a/b/c/g#s"),
            ("g?y#s-on-/", "http://a/b/c/;p?q", "g?y#s", "http://a/b/c/g?y#s"),
            (";x-on-/", "http://a/b/c/;p?q", ";x", "http://a/b/c/;x"),
            ("g;x-on-/", "http://a/b/c/;p?q", "g;x", "http://a/b/c/g;x"),
            ("g;x?y#s-on-/", "http://a/b/c/;p?q", "g;x?y#s", "http://a/b/c/g;x?y#s"),
            ("[empty]-on-/", "http://a/b/c/;p?q", "", "http://a/b/c/;p?q"),
            (".-on-/", "http://a/b/c/;p?q", ".", "http://a/b/c/"),
            ("./-on-/", "http://a/b/c/;p?q", "./", "http://a/b/c/"),
            (".//-on-/", "http://a/b/c/;p?q", ".//", "http://a/b/c//"),
            ("..-on-/", "http://a/b/c/;p?q", "..", "http://a/b/"),
            ("../-on-/", "http://a/b/c/;p?q", "../", "http://a/b/"),
            ("..//-on-/", "http://a/b/c/;p?q", "..//", "http://a/b//"),
            ("../g-on-/", "http://a/b/c/;p?q", "../g", "http://a/b/g"),
            ("..//g-on-/", "http://a/b/c/;p?q", "..//g", "http://a/b//g"),
            ("../..-on-/", "http://a/b/c/;p?q", "../..", "http://a/"),
            ("../../-on-/", "http://a/b/c/;p?q", "../../", "http://a/"),
            ("../..//-on-/", "http://a/b/c/;p?q", "../..//", "http://a//"),
            ("../../g-on-/", "http://a/b/c/;p?q", "../../g", "http://a/g"),
            ("../..//g-on-/", "http://a/b/c/;p?q", "../..//g", "http://a//g"),
            (".-on-//", "http://a/b/c//", ".", "http://a/b/c//"),
            ("./-on-//", "http://a/b/c//", "./", "http://a/b/c//"),
            ("..-on-//", "http://a/b/c//", "..", "http://a/b/c/"),
            ("../-on-//", "http://a/b/c//", "../", "http://a/b/c/"),
            ("..//-on-//", "http://a/b/c//", "..//", "http://a/b/c//"),
            ("../g-on-//", "http://a/b/c//", "../g", "http://a/b/c/g"),
            ("..//g-on-//", "http://a/b/c//", "..//g", "http://a/b/c//g"),
            ("../..-on-//", "http://a/b/c//", "../..", "http://a/b/"),
            ("../../-on-//", "http://a/b/c//", "../../", "http://a/b/"),
            ("../..//-on-//", "http://a/b/c//", "../..//", "http://a/b//"),
            ("../../g-on-//", "http://a/b/c//", "../../g", "http://a/b/g"),
            ("../..//g-on-//", "http://a/b/c//", "../..//g", "http://a/b//g"),
            ("../../../", "http://a/b/c/d;p?q", "../../../", "http://a/"),
            ("../../../..", "http://a/b/c/d;p?q", "../../../..", "http://a/"),
            ("../../../..//", "http://a/b/c/d;p?q", "../../../..//", "http://a//"),
            ("../../../../..", "http://a/b/c/d;p?q", "../../../../..", "http://a/"),
            ("../../../../../", "http://a/b/c/d;p?q", "../../../../../", "http://a/"),
            ("../../../g", "http://a/b/c/d;p?q", "../../../g", "http://a/g"),
            ("../../..//g", "http://a/b/c/d;p?q", "../../..//g", "http://a//g"),
            ("../../../../g", "http://a/b/c/d;p?q", "../../../../g", "http://a/g"),
            ("../../../..//g", "http://a/b/c/d;p?q", "../../../..//g", "http://a//g"),
            ("/./g", "http://a/b/c/d;p?q", "/./g", "http://a/g"),
            ("/../g", "http://a/b/c/d;p?q", "/../g", "http://a/g"),
            ("g.", "http://a/b/c/d;p?q", "g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/d;p?q", ".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/d;p?q", "g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/d;p?q", "..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/c/d;p?q", "./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/d;p?q", "./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/d;p?q", "g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/d;p?q", "g/../h", "http://a/b/c/h"),
            ("g;x=1/./y", "http://a/b/c/d;p?q", "g;x=1/./y", "http://a/b/c/g;x=1/y"),
            ("g;x=1/../y", "http://a/b/c/d;p?q", "g;x=1/../y", "http://a/b/c/y"),
            ("g?y/./x", "http://a/b/c/d;p?q", "g?y/./x", "http://a/b/c/g?y/./x"),
            ("g?y/../x", "http://a/b/c/d;p?q", "g?y/../x", "http://a/b/c/g?y/../x"),
            ("g#s/./x", "http://a/b/c/d;p?q", "g#s/./x", "http://a/b/c/g#s/./x"),
            ("g#s/../x", "http://a/b/c/d;p?q", "g#s/../x", "http://a/b/c/g#s/../x"),
            ("http:g", "http://a/b/c/d;p?q", "http:g", "http:g"),
            ("data:subpage", "data:text/plain, main page", "data:text/plain, subpage", "data:text/plain, subpage"),
            ("../a (1)", "b", "../a", "a"),
            ("../a (2)", "b/a", "../a", "a"),
            ("../a (3)", "b/c/a", "../a", "b/a"),
            ("../a (4)", "b", "/a", "/a"),
            ("relative+.", "scheme:", ".", "scheme:"),
            ("relative+./", "scheme:", "./", "scheme:"),
            ("relative+.//", "scheme:", ".//", "scheme:"),
            ("relative+.///", "scheme:", ".///", "scheme:"),
            ("relative+./.", "scheme:", "./.", "scheme:"),
            ("relative+././", "scheme:", "././", "scheme:"),
            ("relative+..", "scheme:", "..", "scheme:"),
            ("relative+../", "scheme:", "../", "scheme:"),
            ("relative+..//", "scheme:", "..//", "scheme:"),
            ("relative+..///", "scheme:", "..///", "scheme:"),
            ("relative+../.", "scheme:", "../.", "scheme:"),
            ("relative+.././", "scheme:", ".././", "scheme:"),
            ("relative+.././/", "scheme:", ".././/", "scheme:"),
            ("relative+.././//", "scheme:", ".././//", "scheme:"),
            ("relative+../../../..", "scheme:b/c/d", "../../../..", "scheme:"),
            ("relative+../../../../", "scheme:b/c/d", "../../../../", "scheme:"),
            ("relative+../../../..//", "scheme:b/c/d", "../../../..//", "scheme:"),
            ("relative+../../d/../..", "scheme:b/c/d", "../../d/../..", "scheme:"),
            ("relative+../../d/../../", "scheme:b/c/d", "../../d/../../", "scheme:"),
            ("relative+endslash+../../../..", "scheme:b/c/d/", "../../../..", "scheme:"),
            ("relative+endslash+../../../../", "scheme:b/c/d/", "../../../../", "scheme:"),
            ("relative+endslash+../../../..//", "scheme:b/c/d/", "../../../..//", "scheme:"),
            ("../a (5)", "/b", "../a", "/a"),
            ("../a (6)", "/b/a", "../a", "/a"),
            ("../a (7)", "/b/c/a", "../a", "/b/a"),
            ("../a (8)", "/b", "/a", "/a"),
            ("noauthority+.", "scheme:/a/b", ".", "scheme:/a/"),
            ("noauthority+./", "scheme:/a/b", "./", "scheme:/a/"),
            ("noauthority+.//", "scheme:/a/b", ".//", "scheme:/a//"),
            ("noauthority+./d", "scheme:/a/b", "./d", "scheme:/a/d"),
            ("noauthority+.//d", "scheme:/a/b", ".//d", "scheme:/a//d"),
            ("noauthority+..", "scheme:/a/b", "..", "scheme:/"),
            ("noauthority+../", "scheme:/a/b", "../", "scheme:/"),
            ("noauthority+..//", "scheme:/a/b", "..//", "scheme:/"),
            ("noauthority+../d", "scheme:/a/b", "../d", "scheme:/d"),
            ("noauthority+../..", "scheme:/a/b", "../..", "scheme:/"),
            ("noauthority+../../", "scheme:/a/b", "../../", "scheme:/"),
            ("noauthority+../..//", "scheme:/a/b", "../..//", "scheme:/"),
            ("noauthority+../../d", "scheme:/a/b", "../../d", "scheme:/d"),
            ("brackets", "http://www.calorieking.com/personal/diary/", "/personal/diary/rpc.php?C=jsrs1&F=getDiaryDay&P0=[2006-3-8]&U=1141858921458", "http://www.calorieking.com/personal/diary/rpc.php?C=jsrs1&F=getDiaryDay&P0=[2006-3-8]&U=1141858921458"),
        ] {
            assert_eq!(Url::parse(base).resolved(&Url::parse(rel)).to_url_string(), want, "{name}");
        }
    }


    /// fragment(PrettyDecoded), as a TOC href's anchor is looked up: unreserved escapes, spaces
    /// and UTF-8 runs decoded; a delimiter's escape and `%25` kept; a stray `%` becomes `%25`.
    #[test]
    fn toc_fragments_are_pretty_decoded() {
        let f = |u: &str| Url::parse(u).fragment().map(str::to_string);
        assert_eq!(f("c.xhtml#ch%2D1"), Some("ch-1".into()));
        assert_eq!(f("c.xhtml#a%20b"), Some("a b".into()));
        assert_eq!(f("c.xhtml#caf%C3%A9"), Some("caf\u{e9}".into()));
        assert_eq!(f("c.xhtml#a%23b%25c"), Some("a%23b%25c".into()));
        assert_eq!(f("c.xhtml#50%"), Some("50%25".into()));
        assert_eq!(f("c.xhtml#"), Some(String::new()));
        assert_eq!(f("c.xhtml"), None);
    }

    /// FUN_140713cc0: `data:<type>;base64,<data>` decoded leniently; no `;` or no `base64,`
    /// gives nothing.
    #[test]
    fn data_urls_decode_as_the_app_does() {
        let d = |u: &str| data_url_bytes(&Url::parse(u));
        assert_eq!(d("data:image/png;base64,aGVs bG8="), b"hello");
        assert_eq!(d("data:text/plain;charset=utf-8;base64,aGk="), b"", "the text after the first ; must start with base64,");
        assert_eq!(d("data:image/png,aGk="), b"");
        assert_eq!(d("data:;base64,aG%6B="), b"hi", "path(FullyDecoded) decodes escapes first");
        assert_eq!(Url::parse("DATA:x;base64,").scheme(), Some("data"));
    }

    #[test]
    fn epub_references() {
        assert_eq!(resource_path("OEBPS/Text/c.xhtml", "../Images/a.png"), "OEBPS/Images/a.png");
        assert_eq!(resource_path("OEBPS/Text/c.xhtml", "a%20b.png#x"), "OEBPS/Text/a b.png");
        assert_eq!(resource_path("c.xhtml", "img/a.png?v=1"), "img/a.png");
        assert_eq!(resource_path("OEBPS/c.xhtml", "../../a.png"), "a.png");
        assert_eq!(resource_path("OEBPS/c.xhtml", "/a.png"), "/a.png");
        // A scheme keeps the reference whole; the container is asked for its path.
        assert_eq!(resource_path("OEBPS/c.xhtml", "data:image/png;base64,AAAA"), "image/png;base64,AAAA");
        assert_eq!(resource("OEBPS/c.xhtml", "../Images/a.png"), Resource::Path("Images/a.png".into()));
        // FUN_140713cc0: base64 decoded leniently (whitespace, missing padding), the media type
        // ignored; no `;` or another encoding gives no bytes.
        assert_eq!(resource("OEBPS/c.xhtml", "data:image/png;base64,iVA="), Resource::Data(vec![0x89, b'P']));
        assert_eq!(resource("OEBPS/c.xhtml", "DATA:x;base64,iV%20A"), Resource::Data(vec![0x89, b'P']));
        assert_eq!(resource("OEBPS/c.xhtml", "data:image/svg+xml,<svg/>"), Resource::Data(Vec::new()));
        assert_eq!(resource("OEBPS/c.xhtml", "data:text/plain;charset=utf-8,hi"), Resource::Data(Vec::new()));
        // Qt's answers (compare-epub-qt.sh url): %2E is decoded at parse time, so it makes a dot
        // segment; %2F is left encoded until path(FullyDecoded), after the dot segments go.
        assert_eq!(resource_path("OEBPS/c.xhtml", "%2e%2e/b.png"), "b.png");
        assert_eq!(resource_path("OEBPS/c.xhtml", "%2E%2E"), "");
        assert_eq!(resource_path("OEBPS/c.xhtml", "//h/%2E%2E/a.png"), "/a.png");
        assert_eq!(resource_path("OEBPS/%2E%2E/c.xhtml", "%2Fa.png"), "/a.png");
        // A bad % turns every % in the part into %25.
        assert_eq!(resource_path("chapter.xhtml", "%%41.png"), "%%41.png");
        // A cut UTF-8 sequence stays encoded, one U+FFFD per byte.
        assert_eq!(resource_path("a/c.xhtml", "%F0%9F%98.png"), "a/\u{fffd}\u{fffd}\u{fffd}.png");
        assert_eq!(resource_path("a/c.xhtml", "%F0%9F%98%80.png"), "a/\u{1f600}.png");
        assert_eq!(fully_decoded("%zz%4"), "%zz%4");
        // Local files (file, webdavs): slashes fold, a leading .. stays, empty is ".".
        for (base, rel, path) in [
            ("file:a.png", "../x.png", "../x.png"),
            ("file:OEBPS/c.xhtml", "..", "."),
            ("file:OEBPS/c.xhtml", "a//b/../c.png", "OEBPS/a/c.png"),
            ("OEBPS/c.xhtml", "file:a//b/./../c.png", "a/c.png"),
            ("webdavs://h/OEBPS/c.xhtml", "a//b/../c.png", "/OEBPS/a/c.png"),
            ("file:/c:/book/c.xhtml", "../../../a.png", "/c:/../../a.png"),
            ("file:c:a/c.xhtml", "../../a.png", "c:../a.png"),
            ("file:../a//b/c.xhtml", "..//..//a.png", "../a.png"),
            ("file:", ".", "."),
        ] {
            assert_eq!(resource_path(base, rel), path, "{base} + {rel}");
        }
    }
}
