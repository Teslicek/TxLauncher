//! Instance icons: 16x16 pixel-art blocks drawn in code, plus user PNGs from the icons folder.

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;

use crate::paths;

pub use crate::icon_art::BUILTIN;

fn builtin_image(key: &str) -> ColorImage {
    let mut img = ColorImage::filled([16, 16], Color32::TRANSPARENT);
    for y in 0..16 {
        for x in 0..16 {
            let [r, g, b] = crate::icon_art::pixel(key, x, y);
            img.pixels[y * 16 + x] = Color32::from_rgb(r, g, b);
        }
    }
    img
}

fn file_image(name: &str) -> Option<ColorImage> {
    let img = crate::icon_art::load_png(&paths::icons().join(name)).ok()?;
    // Icons are drawn at 64 px at most; keeping a bigger texture only costs memory.
    let img = if img.width > 64 || img.height > 64 {
        crate::icon_art::resize(&img, 64)
    } else {
        img
    };
    Some(ColorImage::from_rgba_unmultiplied(
        [img.width as usize, img.height as usize],
        &img.pixels,
    ))
}

/// Custom icons the user added (PNG files in the icons folder).
pub fn custom_icons() -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(paths::icons()) else {
        return Vec::new();
    };
    let mut list: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.to_lowercase().ends_with(".png"))
        .map(|n| format!("file:{n}"))
        .collect();
    list.sort();
    list
}

#[derive(Default)]
pub struct IconCache {
    textures: HashMap<String, TextureHandle>,
}

impl IconCache {
    pub fn get(&mut self, ctx: &egui::Context, key: &str) -> egui::TextureId {
        if let Some(t) = self.textures.get(key) {
            return t.id();
        }
        let image = match key.strip_prefix("file:") {
            Some(name) => file_image(name).unwrap_or_else(|| builtin_image("stone")),
            None => builtin_image(key),
        };
        // Nearest filtering keeps pixel art sharp when scaled up.
        let tex = ctx.load_texture(format!("icon-{key}"), image, TextureOptions::NEAREST);
        let id = tex.id();
        self.textures.insert(key.to_string(), tex);
        id
    }

    pub fn forget(&mut self, key: &str) {
        self.textures.remove(key);
    }
}
