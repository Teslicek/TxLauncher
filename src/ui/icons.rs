//! Instance icons: 16x16 pixel-art blocks drawn in code, plus user PNGs from the icons folder.

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;

use crate::paths;

pub const BUILTIN: &[&str] = &[
    "grass",
    "dirt",
    "stone",
    "cobblestone",
    "planks",
    "bricks",
    "sand",
    "snow",
    "leaves",
    "coal",
    "iron",
    "gold",
    "redstone",
    "lapis",
    "diamond",
    "emerald",
    "netherrack",
    "obsidian",
    "tnt",
    "glowstone",
];

fn noise(x: usize, y: usize, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(374_761_393)
        ^ (y as u32).wrapping_mul(668_265_263)
        ^ seed.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0xffff) as f32 / 65535.0
}

/// Picks one of `shades` by noise, giving the grainy look of block textures.
fn pick(shades: &[[u8; 3]], x: usize, y: usize, seed: u32) -> [u8; 3] {
    shades[((noise(x, y, seed) * shades.len() as f32) as usize).min(shades.len() - 1)]
}

const DIRT: &[[u8; 3]] = &[[134, 96, 67], [121, 85, 58], [150, 108, 74], [104, 74, 51]];
const STONE: &[[u8; 3]] = &[
    [125, 125, 125],
    [116, 116, 116],
    [136, 136, 136],
    [106, 106, 106],
];
const GRASS: &[[u8; 3]] = &[[106, 170, 64], [94, 157, 52], [120, 184, 74], [84, 140, 46]];

/// Ore vein pixels, shared by every ore so they read as the same block family.
const ORE_SPOTS: &[(usize, usize)] = &[
    (3, 2),
    (4, 2),
    (3, 3),
    (4, 3),
    (5, 3),
    (10, 3),
    (11, 3),
    (11, 4),
    (12, 4),
    (2, 8),
    (3, 8),
    (3, 9),
    (8, 7),
    (9, 7),
    (8, 8),
    (9, 8),
    (10, 8),
    (13, 10),
    (13, 11),
    (12, 11),
    (5, 12),
    (6, 12),
    (6, 13),
    (7, 13),
    (10, 13),
    (11, 13),
];

fn ore(x: usize, y: usize, color: [u8; 3]) -> [u8; 3] {
    if ORE_SPOTS.contains(&(x, y)) {
        let light = noise(x, y, 99) > 0.5;
        if light {
            color.map(|c| c.saturating_add(40))
        } else {
            color
        }
    } else {
        pick(STONE, x, y, 7)
    }
}

fn pixel(key: &str, x: usize, y: usize) -> [u8; 3] {
    match key {
        "grass" => {
            let edge = 3 + usize::from(noise(x, 0, 3) > 0.5) + usize::from(noise(x, 1, 3) > 0.7);
            if y < edge {
                pick(GRASS, x, y, 1)
            } else {
                pick(DIRT, x, y, 2)
            }
        }
        "dirt" => pick(DIRT, x, y, 2),
        "stone" => pick(STONE, x, y, 7),
        "cobblestone" => {
            // Rounded stones separated by dark mortar.
            let cell = ((x + (y / 4) * 3) % 6, y % 4);
            if cell.0 == 5 || cell.1 == 3 {
                [70, 70, 70]
            } else {
                pick(
                    &[[140, 140, 140], [122, 122, 122], [105, 105, 105]],
                    x,
                    y,
                    8,
                )
            }
        }
        "planks" => {
            let board = y / 4;
            if y % 4 == 3 {
                [92, 70, 42]
            } else if (x + board * 5).is_multiple_of(16) {
                [110, 84, 51]
            } else {
                pick(
                    &[
                        [162, 130, 78],
                        [156, 125, 75],
                        [180, 144, 90],
                        [143, 115, 69],
                    ],
                    x,
                    y,
                    board as u32,
                )
            }
        }
        "bricks" => {
            let row = y / 4;
            let offset = if row.is_multiple_of(2) { 0 } else { 4 };
            if y % 4 == 3 || (x + offset) % 8 == 7 {
                [170, 165, 160]
            } else {
                pick(&[[150, 74, 58], [136, 66, 52], [165, 86, 68]], x, y, 9)
            }
        }
        "sand" => pick(
            &[[219, 207, 163], [212, 198, 152], [226, 216, 176]],
            x,
            y,
            10,
        ),
        "snow" => pick(
            &[[248, 252, 252], [236, 243, 245], [226, 234, 238]],
            x,
            y,
            11,
        ),
        "leaves" => {
            if noise(x, y, 12) < 0.18 {
                [28, 48, 20]
            } else {
                pick(&[[72, 128, 44], [60, 110, 36], [88, 146, 56]], x, y, 13)
            }
        }
        "coal" => ore(x, y, [36, 36, 36]),
        "iron" => ore(x, y, [196, 160, 128]),
        "gold" => ore(x, y, [226, 192, 40]),
        "redstone" => ore(x, y, [190, 20, 20]),
        "lapis" => ore(x, y, [30, 70, 180]),
        "diamond" => ore(x, y, [80, 210, 200]),
        "emerald" => ore(x, y, [30, 190, 80]),
        "netherrack" => pick(
            &[[112, 44, 44], [98, 36, 36], [128, 54, 54], [84, 30, 30]],
            x,
            y,
            14,
        ),
        "obsidian" => pick(
            &[[20, 18, 30], [34, 26, 50], [14, 12, 22], [52, 36, 80]],
            x,
            y,
            15,
        ),
        "tnt" => {
            if (5..11).contains(&y) {
                // White band with a dark stripe standing in for the label.
                if y == 7 || y == 8 {
                    if x % 3 == 1 {
                        [40, 40, 40]
                    } else {
                        [230, 230, 230]
                    }
                } else {
                    [230, 230, 230]
                }
            } else if x % 4 == 3 {
                [150, 30, 20]
            } else {
                pick(&[[200, 50, 30], [186, 44, 26]], x, y, 16)
            }
        }
        "glowstone" => pick(
            &[
                [240, 200, 110],
                [206, 160, 80],
                [252, 226, 150],
                [170, 120, 60],
            ],
            x,
            y,
            17,
        ),
        _ => pick(STONE, x, y, 7),
    }
}

fn builtin_image(key: &str) -> ColorImage {
    let mut img = ColorImage::filled([16, 16], Color32::TRANSPARENT);
    for y in 0..16 {
        for x in 0..16 {
            let [r, g, b] = pixel(key, x, y);
            img.pixels[y * 16 + x] = Color32::from_rgb(r, g, b);
        }
    }
    img
}

fn file_image(name: &str) -> Option<ColorImage> {
    let img = image::open(paths::icons().join(name)).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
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
