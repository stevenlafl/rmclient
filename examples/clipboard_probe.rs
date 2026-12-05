//! Puts a generated picture, then an HTML data url, on the clipboard of the display it runs on
//! and reads each back the way a paste on a page does (images::clip::Offer). Run it inside a
//! nested compositor so the desktop's own clipboard is left alone:
//!   kwin_wayland --virtual --socket wayland-probe & WAYLAND_DISPLAY=wayland-probe target/release/examples/clipboard_probe
use base64::Engine;
use rmclient::images::clip::{Content, Offer};

fn main() -> anyhow::Result<()> {
    let mut cb = arboard::Clipboard::new()?;
    let (w, h) = (16usize, 8usize);
    let bytes: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 0, 255, if i % w < 4 { 0 } else { 255 }]).collect();
    cb.set_image(arboard::ImageData { width: w, height: h, bytes: bytes.into() })?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    let o = Offer::read();
    println!("image: has_text={} image={:?} text={:?} html={:?} files={:?}", o.has_text(), o.image.as_ref().map(|p| (p.w, p.h, p.alpha)), o.text, o.html.as_ref().map(|h| h.len()), o.files);
    match o.content() {
        Content::Image(p) => println!("image: content Image {} x {} alpha {}", p.w, p.h, p.alpha),
        c => println!("image: content {c:?}"),
    }
    let mut png = Vec::new();
    image::ImageEncoder::write_image(image::codecs::png::PngEncoder::new(&mut png), &[9, 9, 9, 255, 1, 2, 3, 255], 2, 1, image::ExtendedColorType::Rgba8)?;
    let html = format!("<p>x</p><img src=\"data:image/png;base64,{}\">", base64::engine::general_purpose::STANDARD.encode(&png));
    cb.set_html(html, Some("x".to_string()))?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    let o = Offer::read();
    match o.content() {
        Content::Image(p) => println!("html: content Image {} x {} (text {:?})", p.w, p.h, o.text),
        c => println!("html: content {c:?} (text {:?}, html {:?})", o.text, o.html.as_ref().map(|h| h.len())),
    }
    Ok(())
}
