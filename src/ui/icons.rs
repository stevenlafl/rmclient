//! The app's `:/ark/icons` drawn as egui textures, read at runtime from the extracted resources
//! (the icons are the app's and stay out of the repo). Without them nothing is drawn.

use eframe::egui::{self, Color32, TextureHandle};

/// `icon` drawn `size` points square in `colour`, cached per icon, pixel size and colour, so a
/// theme or state change draws it again in the new colour.
pub fn ark(ctx: &egui::Context, icon: &str, size: f32, colour: Color32) -> Option<TextureHandle> {
    let px = (size * ctx.pixels_per_point()).round() as u32;
    let id = egui::Id::unique(("ark-icon", icon, px, colour.to_array()));
    if let Some(t) = ctx.memory_mut(|m| m.data.get_temp::<Option<TextureHandle>>(id)) {
        return t;
    }
    let t = crate::images::ark_icon(icon, px, colour.to_array()).map(|pm| {
        let img = egui::ColorImage::from_rgba_premultiplied([px as usize, px as usize], pm.data());
        ctx.load_texture(format!("ark-icon-{icon}-{px}"), img, egui::TextureOptions::LINEAR)
    });
    ctx.memory_mut(|m| m.data.insert_temp(id, t.clone()));
    t
}
