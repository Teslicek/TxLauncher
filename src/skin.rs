//! Player skins: the 8x8 head shown next to accounts, and uploading a new skin.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;

use crate::mods::Icon;
use crate::net::{self, Body};
use crate::paths;

/// A cached skin is fetched again after this long, to pick up changes made elsewhere.
const MAX_AGE: Duration = Duration::from_secs(24 * 3600);
/// Mojang rejects bigger files; checked here so the error is clear.
const MAX_UPLOAD: u64 = 24 * 1024;

fn cache_file(uuid: &str) -> PathBuf {
    paths::cache()
        .join("skins")
        .join(format!("{}.png", crate::util::sanitize_name(uuid)))
}

/// The face plus the hat layer from a skin PNG, as 8x8 RGBA.
pub fn head_from_skin(png: &[u8]) -> Option<Icon> {
    let skin = crate::icon_art::decode_png(png).ok()?;
    if skin.width < 64 || skin.height < 32 || skin.width % 64 != 0 {
        return None;
    }
    // HD skins are 128x128 etc.; everything scales with the width.
    let s = skin.width / 64;
    let get_pixel = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * skin.width + x) * 4) as usize;
        skin.pixels[i..i + 4].try_into().unwrap()
    };
    let mut out = Vec::with_capacity(8 * 8 * 4);
    for y in 0..8 {
        for x in 0..8 {
            let face = get_pixel((8 + x) * s, (8 + y) * s);
            let hat = get_pixel((40 + x) * s, (8 + y) * s);
            // The hat layer covers the face where it isn't transparent.
            let a = hat[3] as u32;
            let px: [u8; 4] = std::array::from_fn(|i| {
                if i == 3 {
                    255
                } else {
                    ((hat[i] as u32 * a + face[i] as u32 * (255 - a)) / 255) as u8
                }
            });
            out.extend_from_slice(&px);
        }
    }
    Some(Icon {
        size: [8, 8],
        rgba: out,
    })
}

/// Steve's face, for offline accounts and accounts whose skin can't be loaded.
pub fn default_head() -> Icon {
    const H: [u8; 3] = [0x2f, 0x20, 0x0f]; // hair
    const S: [u8; 3] = [0xb4, 0x84, 0x6d]; // skin
    const D: [u8; 3] = [0x9c, 0x6a, 0x52]; // nose shade
    const W: [u8; 3] = [0xff, 0xff, 0xff]; // eye white
    const E: [u8; 3] = [0x52, 0x3d, 0x89]; // eye
    const M: [u8; 3] = [0x6a, 0x40, 0x30]; // mouth
    let rows: [[[u8; 3]; 8]; 8] = [
        [H; 8],
        [H; 8],
        [H, S, S, S, S, S, S, H],
        [S; 8],
        [S, W, E, S, S, E, W, S],
        [S, S, S, D, D, S, S, S],
        [S, S, M, M, M, M, S, S],
        [S, S, M, S, S, M, S, S],
    ];
    let rgba = rows
        .iter()
        .flatten()
        .flat_map(|c| [c[0], c[1], c[2], 255])
        .collect();
    Icon { size: [8, 8], rgba }
}

#[derive(Deserialize)]
struct SessionProfile {
    #[serde(default)]
    properties: Vec<Property>,
}

#[derive(Deserialize)]
struct Property {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct Textures {
    textures: TextureMap,
}

#[derive(Deserialize)]
struct TextureMap {
    #[serde(rename = "SKIN")]
    skin: Option<Texture>,
}

#[derive(Deserialize)]
struct Texture {
    url: String,
}

/// Skin URL from Mojang's public session server; None when the player has no custom skin.
fn skin_url(uuid: &str) -> Result<Option<String>> {
    let resp = net::send(
        false,
        format!("https://sessionserver.mojang.com/session/minecraft/profile/{uuid}"),
        None,
        Body::Empty,
    )?;
    // 204/404: no such profile.
    if resp.status == 204 || resp.status == 404 {
        return Ok(None);
    }
    let profile: SessionProfile = resp.error_for_status()?.json()?;
    let Some(p) = profile.properties.iter().find(|p| p.name == "textures") else {
        return Ok(None);
    };
    let json = base64_decode(&p.value).context("bad textures property")?;
    let t: Textures = serde_json::from_slice(&json)?;
    Ok(t.textures
        .skin
        .map(|s| s.url.replace("http://", "https://")))
}

fn download_skin(url: &str, uuid: &str) -> Result<Vec<u8>> {
    let bytes = net::send(false, url, None, Body::Empty)?
        .error_for_status()?
        .body;
    let file = cache_file(uuid);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&file, &bytes);
    Ok(bytes)
}

/// The account's head. Uses the cached skin while it's fresh (or when offline), otherwise asks
/// Mojang. Falls back to Steve.
pub fn head(uuid: &str) -> Icon {
    let file = cache_file(uuid);
    let cached = std::fs::read(&file).ok();
    let fresh = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < MAX_AGE);
    if !fresh {
        match skin_url(uuid) {
            Ok(Some(url)) => {
                if let Ok(bytes) = download_skin(&url, uuid)
                    && let Some(h) = head_from_skin(&bytes)
                {
                    return h;
                }
            }
            // Default skin now: forget the old one.
            Ok(None) => {
                let _ = std::fs::remove_file(&file);
                return default_head();
            }
            Err(_) => {}
        }
    }
    cached
        .and_then(|b| head_from_skin(&b))
        .unwrap_or_else(default_head)
}

/// Checks a skin file before uploading; returns its bytes.
pub fn check_skin_file(path: &std::path::Path) -> Result<Vec<u8>> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("can't read {}", path.display()))?
        .len();
    if size > MAX_UPLOAD {
        bail!(
            "The skin file is {} KB; Minecraft accepts at most {} KB.",
            size / 1024,
            MAX_UPLOAD / 1024
        );
    }
    let bytes = std::fs::read(path)?;
    let img = crate::icon_art::decode_png(&bytes)
        .map_err(|_| anyhow::anyhow!("That file is not a PNG image."))?;
    if !(img.width == 64 && (img.height == 64 || img.height == 32)) {
        bail!(
            "A skin must be 64x64 or 64x32 pixels; this image is {}x{}.",
            img.width,
            img.height
        );
    }
    Ok(bytes)
}

#[derive(Deserialize)]
struct McProfile {
    #[serde(default)]
    skins: Vec<McSkin>,
}

#[derive(Deserialize)]
struct McSkin {
    state: String,
    url: String,
}

/// Uploads a skin for a Microsoft account and returns the new head.
pub fn upload(token: &str, uuid: &str, png: Vec<u8>, slim: bool) -> Result<Icon> {
    let boundary = format!("----txlauncher{}", crate::util::unix_millis());
    let mut body = Vec::with_capacity(png.len() + 512);
    let variant = if slim { "slim" } else { "classic" };
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"variant\"\r\n\r\n{variant}\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"skin.png\"\r\n\
             Content-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&png);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let resp = net::send(
        true,
        "https://api.minecraftservices.com/minecraft/profile/skins",
        Some(token.to_string()),
        Body::Raw {
            content_type: format!("multipart/form-data; boundary={boundary}"),
            bytes: body,
        },
    )?;
    match resp.status {
        401 => bail!("Minecraft rejected the login. Remove the account and add it again."),
        400 => bail!("Minecraft rejected the skin: {}", resp.text().trim()),
        429 => bail!("Too many skin changes. Wait a minute and try again."),
        _ => {}
    }
    let profile: McProfile = resp.error_for_status()?.json()?;
    // Save the uploaded file as the cached skin; the reply's URL is only a fallback check.
    let file = cache_file(uuid);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&file, &png);
    if !profile
        .skins
        .iter()
        .any(|s| s.state == "ACTIVE" && !s.url.is_empty())
    {
        bail!("Minecraft accepted the upload but reports no active skin.");
    }
    Ok(head_from_skin(&png).unwrap_or_else(default_head))
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("eyJhIjoxfQ==").unwrap(), br#"{"a":1}"#);
        assert!(base64_decode("a$b").is_none());
    }

    struct Img(crate::icon_art::Rgba);
    impl Img {
        fn new(w: u32, h: u32) -> Img {
            Img(crate::icon_art::Rgba {
                width: w,
                height: h,
                pixels: vec![0; (w * h * 4) as usize],
            })
        }
        fn put_pixel(&mut self, x: u32, y: u32, p: [u8; 4]) {
            let i = ((y * self.0.width + x) * 4) as usize;
            self.0.pixels[i..i + 4].copy_from_slice(&p);
        }
    }
    fn png(img: &Img) -> Vec<u8> {
        crate::icon_art::png_bytes(&img.0).unwrap()
    }

    #[test]
    fn head_uses_face_and_hat() {
        let mut img = Img::new(64, 64);
        for y in 8..16 {
            for x in 8..16 {
                img.put_pixel(x, y, [10, 20, 30, 255]);
            }
        }
        // Opaque hat pixel at the face's top-left, transparent elsewhere.
        img.put_pixel(40, 8, [200, 100, 0, 255]);
        let head = head_from_skin(&png(&img)).unwrap();
        assert_eq!(head.size, [8, 8]);
        assert_eq!(&head.rgba[0..4], &[200, 100, 0, 255]);
        assert_eq!(&head.rgba[4..8], &[10, 20, 30, 255]);
        // Legacy 64x32 skins work too; tiny images don't.
        assert!(head_from_skin(&png(&Img::new(64, 32))).is_some());
        assert!(head_from_skin(&png(&Img::new(16, 16))).is_none());
        assert_eq!(default_head().rgba.len(), 256);
    }

    #[test]
    fn skin_file_checks() {
        let dir = std::env::temp_dir().join(format!("tx-skin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.png");
        std::fs::write(&good, png(&Img::new(64, 64))).unwrap();
        assert!(check_skin_file(&good).is_ok());
        let wrong = dir.join("wrong.png");
        std::fs::write(&wrong, png(&Img::new(32, 32))).unwrap();
        assert!(format!("{:#}", check_skin_file(&wrong).unwrap_err()).contains("64x64"));
        let text = dir.join("text.png");
        std::fs::write(&text, b"hello").unwrap();
        assert!(format!("{:#}", check_skin_file(&text).unwrap_err()).contains("not a PNG"));
        assert!(check_skin_file(&dir.join("missing.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
