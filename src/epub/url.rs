//! The part of QUrl (qtbase/src/corelib/io/qurl.cpp, Qt 6.10.3) the app's EPUB code resolves
//! resource references with: `doc.baseUrl().resolved(QUrl(src)).path(QUrl::FullyDecoded)`, the
//! base being QUrl(spine item href) (docs/traces/epub-svg-toc.md 1.3, epub-css-matcher.md 8).
//! Parsing follows QUrlPrivate::parse; resolved() follows QUrl::resolved with mergePaths and the
//! URL-mode normalization (a base without the `file` scheme is never a local file). Not ported:
//! TolerantMode's recoding of the stored parts, which only changes how they are
//! percent-encoded; the path is decoded once at the end. Inferred: that no %XX is decoded before
//! the dot segments are removed, so `%2E%2E` is not a `..`.

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Url {
    scheme: Option<String>,
    authority: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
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
        if let Some(c) = colon {
            if valid_scheme(&url[..c]) {
                u.scheme = Some(url[..c].to_ascii_lowercase());
                hier_start = c + 1;
            }
        }
        let hier_end = question.unwrap_or(url.len()).min(hash.unwrap_or(url.len()));
        let hier = &url[hier_start..hier_end.max(hier_start)];
        if let Some(rest) = hier.strip_prefix("//") {
            let end = rest.find('/').unwrap_or(rest.len());
            u.authority = Some(rest[..end].to_string());
            u.path = rest[end..].to_string();
        } else {
            u.path = hier.to_string();
        }
        if let Some(q) = question {
            u.query = Some(url[q + 1..hash.unwrap_or(url.len())].to_string());
        }
        if let Some(h) = hash {
            u.fragment = Some(url[h + 1..].to_string());
        }
        u
    }

    fn host_empty(&self) -> bool {
        self.authority.as_deref().is_none_or(|a| {
            let a = a.rsplit_once('@').map_or(a, |(_, h)| h);
            a.split(':').next().unwrap_or("").is_empty()
        })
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
        }
        t.fragment = rel.fragment.clone();
        t.path = super::path::normalize_url_path(&t.path);
        if t.authority.is_none() && t.path.starts_with('/') {
            // fixupNonAuthorityPath: at most one leading slash.
            let n = t.path.len() - t.path.trim_start_matches('/').len();
            t.path.replace_range(..n - 1, "");
        }
        t
    }

    /// path(QUrl::FullyDecoded): every %XX decoded, the bytes read as UTF-8.
    pub fn path_fully_decoded(&self) -> String {
        percent_decode(&self.path)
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

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The archive path a reference in a spine item names: QUrl(href).resolved(QUrl(src))
/// .path(FullyDecoded).
pub fn resource_path(href: &str, src: &str) -> String {
    Url::parse(href).resolved(&Url::parse(src)).path_fully_decoded()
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

    #[test]
    fn epub_references() {
        assert_eq!(resource_path("OEBPS/Text/c.xhtml", "../Images/a.png"), "OEBPS/Images/a.png");
        assert_eq!(resource_path("OEBPS/Text/c.xhtml", "a%20b.png#x"), "OEBPS/Text/a b.png");
        assert_eq!(resource_path("c.xhtml", "img/a.png?v=1"), "img/a.png");
        assert_eq!(resource_path("OEBPS/c.xhtml", "../../a.png"), "a.png");
        assert_eq!(resource_path("OEBPS/c.xhtml", "/a.png"), "/a.png");
        // A scheme keeps the reference whole; the container is asked for its path.
        assert_eq!(resource_path("OEBPS/c.xhtml", "data:image/png;base64,AAAA"), "image/png;base64,AAAA");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }
}
