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

/// `icon` drawn `size` points square, centred on `at`, in `colour`; nothing without the
/// app's resources.
pub fn paint(ui: &egui::Ui, icon: &str, at: egui::Pos2, size: f32, colour: Color32) {
    if let Some(t) = ark(ui.ctx(), icon, size, colour) {
        let r = egui::Rect::from_center_size(at, egui::Vec2::splat(size));
        ui.painter().image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    /// Every ark icon the document view draws rasterizes to visible pixels with the path
    /// subset images::ark_icon reads (skipped without the app's resources).
    #[test]
    fn the_document_views_icons_rasterize() {
        if crate::text::resources_dir().is_none() {
            return;
        }
        for name in [
            "eye", "eye_closed", "arrow_up", "arrow_down", "merge", "trashcan", "plus_circle", "information_circle",
            "chevron_left", "angle_right", "typing", "selection_tool", "hwc", "layers", "page_overview", "page_add", "lens",
        ] {
            let pm = crate::images::ark_icon(name, 24, [0, 0, 0, 255]).unwrap_or_else(|| panic!("{name} does not read"));
            let ink = pm.pixels().iter().filter(|p| p.alpha() > 0).count();
            assert!(ink > 20, "{name}: {ink} pixels drawn");
        }
    }
}
