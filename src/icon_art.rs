//! Built-in instance icons: 16x16 pixel-art blocks drawn in code, shared by the UI and the
//! icons written for desktop shortcuts.

use anyhow::{Context, Result};
use std::io::Cursor;
use std::path::Path;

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

pub fn pixel(key: &str, x: usize, y: usize) -> [u8; 3] {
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

/// 16x16 RGBA pixels of a built-in icon.
pub fn builtin_rgba(key: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            let [r, g, b] = pixel(key, x, y);
            out.extend_from_slice(&[r, g, b, 255]);
        }
    }
    out
}

/// An 8-bit RGBA image.
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Largest icon accepted; bigger files are almost certainly not meant as icons.
const MAX_ICON_SIDE: u32 = 4096;

/// Decodes any PNG (palette, grey, 16-bit...) to 8-bit RGBA.
pub fn decode_png(bytes: &[u8]) -> Result<Rgba> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().context("not a PNG image")?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w > MAX_ICON_SIDE || h > MAX_ICON_SIDE {
        anyhow::bail!("image is {w}x{h}; icons can be at most {MAX_ICON_SIDE}x{MAX_ICON_SIDE}");
    }
    let mut buf = vec![0; reader.output_buffer_size().context("image too large")?];
    let frame = reader.next_frame(&mut buf).context("damaged PNG")?;
    let data = &buf[..frame.buffer_size()];
    let pixels = match frame.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => data
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        // EXPAND turns palette images into RGB(A), so this can't happen.
        png::ColorType::Indexed => anyhow::bail!("unsupported palette PNG"),
    };
    Ok(Rgba {
        width: frame.width,
        height: frame.height,
        pixels,
    })
}

/// Decodes PNG, WebP or GIF (first frame) to RGBA, as served for Modrinth project icons.
pub fn decode_any(bytes: &[u8]) -> Result<Rgba> {
    let too_big = |w: u32, h: u32| w > MAX_ICON_SIDE || h > MAX_ICON_SIDE || w == 0 || h == 0;
    if bytes.starts_with(b"\x89PNG") {
        return decode_png(bytes);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let mut d = image_webp::WebPDecoder::new(Cursor::new(bytes)).context("damaged WebP")?;
        let (w, h) = d.dimensions();
        if too_big(w, h) {
            anyhow::bail!("image is {w}x{h}");
        }
        let mut buf = vec![0; d.output_buffer_size().context("image too large")?];
        d.read_image(&mut buf).context("damaged WebP")?;
        let pixels = if d.has_alpha() {
            buf
        } else {
            buf.chunks_exact(3)
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect()
        };
        return Ok(Rgba {
            width: w,
            height: h,
            pixels,
        });
    }
    if bytes.starts_with(b"GIF8") {
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut d = opts.read_info(Cursor::new(bytes)).context("damaged GIF")?;
        let (w, h) = (d.width() as u32, d.height() as u32);
        if too_big(w, h) {
            anyhow::bail!("image is {w}x{h}");
        }
        let frame = d
            .read_next_frame()
            .context("damaged GIF")?
            .context("GIF has no frames")?;
        // The first frame can cover only part of the canvas.
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let (fw, fh) = (frame.width as usize, frame.height as usize);
        for y in 0..fh {
            let cy = y + frame.top as usize;
            if cy >= h as usize {
                break;
            }
            for x in 0..fw {
                let cx = x + frame.left as usize;
                if cx >= w as usize {
                    break;
                }
                let s = (y * fw + x) * 4;
                let t = (cy * w as usize + cx) * 4;
                if let (Some(src), Some(dst)) =
                    (frame.buffer.get(s..s + 4), pixels.get_mut(t..t + 4))
                {
                    dst.copy_from_slice(src);
                }
            }
        }
        return Ok(Rgba {
            width: w,
            height: h,
            pixels,
        });
    }
    anyhow::bail!("not a PNG, WebP or GIF image")
}

/// Shrinks to fit in `max`x`max`, keeping the aspect ratio; smaller images are left alone.
pub fn fit(img: Rgba, max: u32) -> Rgba {
    if img.width <= max && img.height <= max {
        return img;
    }
    let scale = max as f32 / img.width.max(img.height) as f32;
    let (w, h) = (
        ((img.width as f32 * scale).round() as u32).max(1),
        ((img.height as f32 * scale).round() as u32).max(1),
    );
    let (sw, sh) = (img.width as usize, img.height as usize);
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h as usize {
        let y0 = y * sh / h as usize;
        let y1 = ((y + 1) * sh).div_ceil(h as usize).clamp(y0 + 1, sh);
        for x in 0..w as usize {
            let x0 = x * sw / w as usize;
            let x1 = ((x + 1) * sw).div_ceil(w as usize).clamp(x0 + 1, sw);
            let mut acc = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = (sy * sw + sx) * 4;
                    for (a, &p) in acc.iter_mut().zip(&img.pixels[i..i + 4]) {
                        *a += p as u32;
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            let o = (y * w as usize + x) * 4;
            for (dst, a) in out[o..o + 4].iter_mut().zip(acc) {
                *dst = (a / count) as u8;
            }
        }
    }
    Rgba {
        width: w,
        height: h,
        pixels: out,
    }
}

pub fn load_png(path: &Path) -> Result<Rgba> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    decode_png(&bytes)
}

/// Scales to `size`x`size`. Upscaling repeats pixels (keeps pixel art sharp); downscaling
/// averages the covered source pixels.
pub fn resize(img: &Rgba, size: u32) -> Rgba {
    let (sw, sh) = (img.width.max(1) as usize, img.height.max(1) as usize);
    let n = size as usize;
    let mut out = vec![0u8; n * n * 4];
    for y in 0..n {
        let (y0, y1) = (
            y * sh / n,
            ((y + 1) * sh).div_ceil(n).max(y * sh / n + 1).min(sh),
        );
        for x in 0..n {
            let (x0, x1) = (
                x * sw / n,
                ((x + 1) * sw).div_ceil(n).max(x * sw / n + 1).min(sw),
            );
            let mut acc = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = (sy * sw + sx) * 4;
                    for (a, &p) in acc.iter_mut().zip(&img.pixels[i..i + 4]) {
                        *a += p as u32;
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            let o = (y * n + x) * 4;
            for (dst, a) in out[o..o + 4].iter_mut().zip(acc) {
                *dst = (a / count) as u8;
            }
        }
    }
    Rgba {
        width: size,
        height: size,
        pixels: out,
    }
}

/// The icon (built-in key or `file:<name>`) as a `size`x`size` image.
pub fn render(key: &str, size: u32) -> Result<Rgba> {
    let img = match key.strip_prefix("file:") {
        Some(name) => load_png(&paths::icons().join(name))?,
        None => Rgba {
            width: 16,
            height: 16,
            pixels: builtin_rgba(key),
        },
    };
    Ok(resize(&img, size))
}

pub fn png_bytes(img: &Rgba) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&img.pixels)?;
    writer.finish()?;
    Ok(out)
}

/// Sizes in an .ico. Windows picks the nearest one for each place it shows the icon, and
/// shrinking the 256 one itself would blur the pixel art.
const ICO_SIZES: [u32; 4] = [16, 32, 48, 256];

#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows shortcut code
/// A Windows .ico with the icon at each of `ICO_SIZES`, as PNGs (supported since Windows Vista).
pub fn ico_bytes(key: &str) -> Result<Vec<u8>> {
    let pngs = ICO_SIZES
        .iter()
        .map(|&size| png_bytes(&render(key, size)?))
        .collect::<Result<Vec<_>>>()?;
    let mut ico = vec![0, 0, 1, 0]; // reserved, type 1 = icon
    ico.extend_from_slice(&(pngs.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * pngs.len();
    for (size, png) in ICO_SIZES.iter().zip(&pngs) {
        // Width and height; 256 is stored as 0. Then no palette, reserved.
        let side = if *size == 256 { 0 } else { *size as u8 };
        ico.extend_from_slice(&[side, side, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += png.len();
    }
    for png in &pngs {
        ico.extend_from_slice(png);
    }
    Ok(ico)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3x2 test picture: red, green, blue / white, black, grey.
    const PIX: [[u8; 3]; 6] = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255; 3],
        [0; 3],
        [128; 3],
    ];

    fn check(img: &Rgba) {
        assert_eq!((img.width, img.height), (3, 2));
        for (i, p) in PIX.iter().enumerate() {
            assert_eq!(&img.pixels[i * 4..i * 4 + 3], p, "pixel {i}");
            assert_eq!(img.pixels[i * 4 + 3], 255);
        }
    }

    #[test]
    fn decodes_png_webp_gif() {
        let rgba: Vec<u8> = PIX.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
        let png = png_bytes(&Rgba {
            width: 3,
            height: 2,
            pixels: rgba.clone(),
        })
        .unwrap();
        check(&decode_any(&png).unwrap());

        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp)
            .encode(&rgba, 3, 2, image_webp::ColorType::Rgba8)
            .unwrap();
        check(&decode_any(&webp).unwrap());

        let mut gif_bytes = Vec::new();
        {
            let palette: Vec<u8> = PIX.iter().flatten().copied().collect();
            let mut enc = gif::Encoder::new(&mut gif_bytes, 3, 2, &palette).unwrap();
            let frame = gif::Frame {
                width: 3,
                height: 2,
                buffer: std::borrow::Cow::Owned(vec![0, 1, 2, 3, 4, 5]),
                ..Default::default()
            };
            enc.write_frame(&frame).unwrap();
        }
        check(&decode_any(&gif_bytes).unwrap());

        assert!(decode_any(b"plain text").is_err());
        assert!(decode_any(b"RIFF\0\0\0\0WEBPxxxx").is_err());
        assert!(decode_any(b"GIF89a").is_err());
    }

    #[test]
    fn fit_keeps_aspect() {
        let img = Rgba {
            width: 100,
            height: 50,
            pixels: vec![200; 100 * 50 * 4],
        };
        let small = fit(img, 32);
        assert_eq!((small.width, small.height), (32, 16));
        assert!(small.pixels.iter().all(|&p| p == 200));
    }

    #[test]
    fn ico_layout() {
        let ico = ico_bytes("grass").unwrap();
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 4, 0]);
        let mut end = 6 + 16 * 4;
        let mut images = Vec::new();
        for (i, size) in ICO_SIZES.iter().enumerate() {
            let entry = &ico[6 + 16 * i..6 + 16 * (i + 1)];
            let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
            let at = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
            assert_eq!(at, end, "images follow each other");
            let img = decode_png(&ico[at..at + len]).unwrap();
            assert_eq!((img.width, img.height), (*size, *size));
            images.push(img);
            end = at + len;
        }
        assert_eq!(ico.len(), end);
        let big = images.last().unwrap();
        // Nearest upscaling: each 16x16 source pixel becomes a 16x16 block.
        assert_eq!(&big.pixels[..4], &big.pixels[15 * 4..16 * 4]);
    }

    /// The exe's icon (assets/txlauncher.ico, put in by build.rs) is the grass block drawn here.
    /// After changing the art: cargo test -- --ignored write_app_icon
    #[test]
    fn app_icon_is_the_grass_block() {
        let file = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/txlauncher.ico")).unwrap();
        assert!(file == ico_bytes("grass").unwrap(), "assets/txlauncher.ico is out of date: cargo test -- --ignored write_app_icon");
    }

    #[test]
    #[ignore]
    fn write_app_icon() {
        std::fs::write(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/txlauncher.ico"), ico_bytes("grass").unwrap()).unwrap();
    }

    #[test]
    fn downscale_averages() {
        let img = Rgba {
            width: 2,
            height: 2,
            pixels: vec![
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
            ],
        };
        let small = resize(&img, 1);
        assert_eq!(small.pixels, vec![127, 127, 127, 255]);
    }
}
