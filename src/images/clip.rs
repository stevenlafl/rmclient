//! The system clipboard as the app's Clipboard reads it for a paste on a page
//! (transferDataFromSystemClipboard FUN_140607f30, docs/traces/images.md 5.3): a picture to
//! place, text, or nothing.

use super::place::Picture;
use base64::Engine;
use std::path::PathBuf;

/// What the system clipboard offers (QMimeData).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Offer {
    pub text: Option<String>,
    pub html: Option<String>,
    /// QClipboard::image() when hasImage.
    pub image: Option<Picture>,
    /// The urls, local files only.
    pub files: Vec<PathBuf>,
}

/// What a paste on a page does with it.
#[derive(Debug, PartialEq)]
pub enum Content {
    /// pasteClipboardContentAsFloatingSceneImage: a picture with no text and no list.
    Image(Picture),
    /// pasteClipboardData's text paths: the text, else the HTML (Offer::clip_text reads them).
    Text(String),
    Empty,
}

impl Offer {
    /// The clipboard as arboard reads it. APPROX: arboard gives the image as RGBA, so whether
    /// Qt's QImage would carry an alpha channel (which picks PNG or JPEG for the stored file)
    /// is taken from whether any pixel is not opaque; and the app's scan of every image/* and
    /// other format (FUN_140606a80) is not made, arboard reading only its own image formats.
    pub fn read() -> Offer {
        // Unit tests never read the desktop's clipboard; they set this thread's offer.
        #[cfg(test)]
        return TEST_OFFER.with(|o| o.borrow().clone()).unwrap_or_default();
        #[cfg(not(test))]
        Self::read_system()
    }

    /// The clipboard's text/plain alone, for a text field's paste (ui::clipboard_events).
    pub fn read_text() -> Option<String> {
        #[cfg(test)]
        return TEST_OFFER.with(|o| o.borrow().as_ref().and_then(|o| o.text.clone()));
        #[cfg(not(test))]
        arboard::Clipboard::new().ok()?.get_text().ok()
    }

    #[cfg(not(test))]
    fn read_system() -> Offer {
        let Ok(mut cb) = arboard::Clipboard::new() else { return Offer::default() };
        let text = cb.get().text().ok().filter(|t| !t.is_empty());
        let html = cb.get().html().ok().filter(|t| !t.is_empty());
        let files = cb.get().file_list().unwrap_or_default();
        let image = cb.get().image().ok().and_then(|i| {
            let (w, h) = (i.width as u32, i.height as u32);
            let rgba = i.bytes.into_owned();
            (w > 0 && h > 0 && rgba.len() == w as usize * h as usize * 4).then(|| {
                let alpha = rgba.chunks_exact(4).any(|p| p[3] != 255);
                Picture { w, h, rgba, alpha }
            })
        });
        Offer { text, html, image, files }
    }

    /// Clipboard.hasText in system mode with image pasting on (FUN_140606400): HTML, text, an
    /// image or urls. FUN_140606610's further test was not traced.
    pub fn has_text(&self) -> bool {
        self.text.is_some() || self.html.is_some() || self.image.is_some() || !self.files.is_empty()
    }

    /// A fingerprint of the offer, to tell whether the clipboard changed since an item copy
    /// (Clipboard's lastCopiedType goes to Text on systemClipboardDataChanged).
    pub fn mark(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.text.hash(&mut h);
        self.html.hash(&mut h);
        self.files.hash(&mut h);
        self.image.as_ref().map(|p| (p.w, p.h, &p.rgba)).hash(&mut h);
        h.finish()
    }

    /// FUN_140607f30 with image pasting on (desktop): the picture from the first local file
    /// url that loads (QImage(path), no EXIF rotation), else QClipboard::image(), else an HTML
    /// `<img src="data:image/...;base64,...">`. The picture wins over the text when it came
    /// from a file or the HTML, when there are urls, when there is an image and HTML but no
    /// text, or when the text is an http(s) link and the HTML holds an `<img`. A picture is
    /// placed when there is then no text.
    pub fn content(&self) -> Content {
        let has_text = self.text.as_ref().is_some_and(|t| !t.is_empty());
        let has_html = self.html.is_some();
        let mut from_file = false;
        let mut from_html = false;
        let mut image = None;
        for f in &self.files {
            if let Ok(p) = Picture::from_file(f, false) {
                image = Some(p);
                from_file = true;
                break;
            }
        }
        if image.is_none() {
            image = self.image.clone();
        }
        if image.is_none()
            && let Some(p) = self.html.as_deref().and_then(html_image)
        {
            image = Some(p);
            from_html = true;
        }
        let link = self.text.as_deref().map(str::trim).is_some_and(|t| t.starts_with("http://") || t.starts_with("https://"));
        let prefer = image.is_some()
            && (from_file
                || from_html
                || !self.files.is_empty()
                || (self.image.is_some() && has_html && !has_text)
                || (has_text && has_html && link && self.html.as_deref().is_some_and(|h| h.contains("<img"))));
        let text = if prefer { String::new() } else { self.text.clone().or_else(|| self.html.clone()).unwrap_or_default() };
        match image {
            Some(p) if text.is_empty() => Content::Image(p),
            _ if !text.is_empty() => Content::Text(text),
            _ => Content::Empty,
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_OFFER: std::cell::RefCell<Option<Offer>> = const { std::cell::RefCell::new(None) };
}

/// What Offer::read gives on this thread in tests.
#[cfg(test)]
pub fn set_test_offer(o: Option<Offer>) {
    TEST_OFFER.with(|t| *t.borrow_mut() = o);
}

impl Offer {
    /// The text side of transferDataFromSystemClipboard (FUN_140607f30) when no picture is
    /// preferred: the paragraphs from the HTML, kept from the in-memory copy `mem` (Clipboard
    /// +0x28) when the HTML is what clipHtml writes for it, else parseHtml (FUN_140a14270); the
    /// plain text from text/plain. The page id comes with the in-memory copy. APPROX: the app
    /// also keeps its copy whole while it owns the clipboard (ownsClipboard), which arboard
    /// cannot tell; the HTML comparison stands in for it.
    pub fn clip_text(&self, mem: Option<&crate::textedit::ClipText>) -> crate::textedit::ClipText {
        let mut c = crate::textedit::ClipText::default();
        if let Some(h) = self.html.as_deref() {
            match mem.filter(|m| !m.paras.is_empty() && crate::textedit::clip_html(&m.paras) == h) {
                Some(m) => {
                    c.paras = m.paras.clone();
                    c.page = m.page.clone();
                }
                None => c.paras = crate::textedit::parse_clip_html(h),
            }
        }
        c.text = self.text.clone().unwrap_or_default();
        c
    }
}

/// The picture of the first `<img[^>]*src\s*=\s*["']data:image/[^;"']+;base64,([^"']+)["']`
/// in `html`, its base64 with whitespace removed.
pub fn html_image(html: &str) -> Option<Picture> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"<img[^>]*src\s*=\s*["']data:image/[^;"']+;base64,([^"']+)["']"#).expect("pattern"));
    let b64: String = re.captures(html)?.get(1)?.as_str().chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    Picture::decode(&bytes, false).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let mut out = Vec::new();
        image::ImageEncoder::write_image(image::codecs::png::PngEncoder::new(&mut out), &[1, 2, 3, 255, 4, 5, 6, 0], 2, 1, image::ExtendedColorType::Rgba8).unwrap();
        out
    }

    #[test]
    fn an_image_wins_over_text_only_where_the_app_prefers_it() {
        let pic = Picture { w: 1, h: 1, rgba: vec![0, 0, 0, 255], alpha: false };
        let only = Offer { image: Some(pic.clone()), ..Default::default() };
        assert_eq!(only.content(), Content::Image(pic.clone()));
        // Image and text, no HTML: the text.
        let both = Offer { image: Some(pic.clone()), text: Some("hi".into()), ..Default::default() };
        assert_eq!(both.content(), Content::Text("hi".into()));
        // Image and HTML without text: the image.
        let web = Offer { image: Some(pic.clone()), html: Some("<b>x</b>".into()), ..Default::default() };
        assert_eq!(web.content(), Content::Image(pic.clone()));
        // A link with an <img in the HTML: the image.
        let link = Offer { image: Some(pic.clone()), text: Some(" https://x/y.png".into()), html: Some("<img src=\"https://x/y.png\">".into()), ..Default::default() };
        assert_eq!(link.content(), Content::Image(pic));
        assert_eq!(Offer::default().content(), Content::Empty);
    }

    #[test]
    fn a_data_url_in_html_is_a_picture() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(png());
        let (a, b) = b64.split_at(8);
        let html = format!("<p>t</p><img alt='x' src = 'data:image/png;base64,{a}\n {b}'>");
        let p = html_image(&html).unwrap();
        assert_eq!((p.w, p.h, p.alpha), (2, 1, true));
        let o = Offer { text: Some("t".into()), html: Some(html), ..Default::default() };
        assert!(matches!(o.content(), Content::Image(_)));
        assert!(html_image("<img src='https://x'>").is_none());
    }

    #[test]
    fn a_file_url_that_loads_wins() {
        let dir = std::env::temp_dir().join(format!("rmclient-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.png");
        std::fs::write(&f, png()).unwrap();
        let o = Offer { text: Some("/tmp/a.png".into()), files: vec![dir.join("missing.png"), f], ..Default::default() };
        assert!(matches!(o.content(), Content::Image(p) if p.w == 2));
        assert_ne!(o.mark(), Offer::default().mark());
        std::fs::remove_dir_all(&dir).ok();
    }
}
