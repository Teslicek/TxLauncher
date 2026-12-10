//! A Microsoft account's Minecraft profile: the 8x8 head shown next to accounts, and changing
//! the skin, the cape and the name.

use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use std::time::Duration;

use crate::icon_art::Rgba;
use crate::json::{self, FromJson, Value};
use crate::mods::Icon;
use crate::net::{self, Body};
use crate::paths;

/// A cached skin is fetched again after this long, to pick up changes made elsewhere.
const MAX_AGE: Duration = Duration::from_secs(24 * 3600);
/// Mojang rejects bigger files; checked here so the error is clear.
const MAX_UPLOAD: u64 = 24 * 1024;
const PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";

fn cache_file(uuid: &str) -> PathBuf {
    paths::cache()
        .join("skins")
        .join(format!("{}.png", crate::util::sanitize_name(uuid)))
}

/// The face plus the hat layer from a skin PNG, as 8x8 RGBA.
pub fn head_from_skin(png: &[u8]) -> Option<Icon> {
    head_from_picture(&crate::icon_art::decode_png(png).ok()?)
}

/// The face plus the hat layer from a decoded skin.
pub fn head_from_picture(skin: &Rgba) -> Option<Icon> {
    if skin.width < 64 || skin.width % 64 != 0 {
        return None;
    }
    // HD skins are 128x128 etc.; everything scales with the width.
    let s = skin.width / 64;
    if skin.height < 32 * s {
        return None;
    }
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

struct SessionProfile {
    properties: Vec<Property>,
}

impl FromJson for SessionProfile {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { properties: value.object()?.or_default("properties")? })
    }
}

struct Property {
    name: String,
    value: String,
}

impl FromJson for Property {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            name: o.field("name")?,
            value: o.field("value")?,
        })
    }
}

struct Textures {
    textures: TextureMap,
}

impl FromJson for Textures {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { textures: value.object()?.field("textures")? })
    }
}

struct TextureMap {
    /// "SKIN" in the reply.
    skin: Option<Texture>,
}

impl FromJson for TextureMap {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { skin: value.object()?.optional("SKIN")? })
    }
}

struct Texture {
    url: String,
}

impl FromJson for Texture {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { url: value.object()?.field("url")? })
    }
}

/// Skin URL from Mojang's public session server; None when the player has no custom skin.
fn skin_url(uuid: &str) -> Result<Option<String>> {
    let resp = net::send(
        net::Method::Get,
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
    let json = crate::util::base64_decode(&p.value).context("bad textures property")?;
    let t: Textures = json::from_slice(&json)?;
    Ok(t.textures
        .skin
        .map(|s| s.url.replace("http://", "https://")))
}

fn download_skin(url: &str, uuid: &str) -> Result<Vec<u8>> {
    let bytes = net::send(net::Method::Get, url, None, Body::Empty)?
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

/// The profile as its owner sees it: the name, skins and the capes they own.
#[derive(Clone, Debug)]
pub struct Profile {
    pub name: String,
    pub skins: Vec<ProfileSkin>,
    pub capes: Vec<Cape>,
}

impl FromJson for Profile {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            name: o.field("name")?,
            skins: o.or_default("skins")?,
            capes: o.or_default("capes")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ProfileSkin {
    pub state: String,
    pub url: String,
    /// CLASSIC or SLIM.
    pub variant: String,
}

impl FromJson for ProfileSkin {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            state: o.field("state")?,
            url: o.field("url")?,
            variant: o.or_default("variant")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Cape {
    pub id: String,
    pub state: String,
    pub url: String,
    pub alias: String,
}

impl FromJson for Cape {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            id: o.field("id")?,
            state: o.field("state")?,
            url: o.field("url")?,
            alias: o.field("alias")?,
        })
    }
}

impl Profile {
    pub fn active_skin(&self) -> Option<&ProfileSkin> {
        self.skins.iter().find(|s| s.state == "ACTIVE")
    }
    pub fn active_cape(&self) -> Option<&Cape> {
        self.capes.iter().find(|c| c.state == "ACTIVE")
    }
}

/// Reads a reply to a profile request, turning Mojang's refusals into plain messages.
fn profile_reply(resp: net::Response, what: &str) -> Result<Profile> {
    match resp.status {
        401 => bail!("Minecraft rejected the login. Use \"Refresh login\", or add the account again."),
        403 => bail!("Minecraft doesn't allow {what} right now: {}", resp.text().trim()),
        400 => bail!("Minecraft refused {what}: {}", resp.text().trim()),
        429 => bail!("Minecraft is limiting requests for this account (too many in a short time). Wait a minute and try again."),
        _ => {}
    }
    resp.error_for_status()?.json().with_context(|| format!("reading Minecraft's reply to {what}"))
}

/// The account's profile: name, skins and owned capes.
pub fn profile(token: &str) -> Result<Profile> {
    let resp = net::send(net::Method::Get, PROFILE_URL, Some(token.to_string()), Body::Empty)?;
    profile_reply(resp, "reading the profile")
}

/// When the name may be changed again; Minecraft allows a change once every 30 days.
#[derive(Clone, Debug)]
pub struct NameChange {
    pub name_change_allowed: bool,
    /// When the name was last changed, e.g. 2026-09-01T12:00:00Z; absent if never.
    pub changed_at: Option<String>,
}

impl FromJson for NameChange {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            name_change_allowed: o.field("nameChangeAllowed")?,
            changed_at: o.optional("changedAt")?,
        })
    }
}

pub fn name_change(token: &str) -> Result<NameChange> {
    net::send(net::Method::Get, format!("{PROFILE_URL}/namechange"), Some(token.to_string()), Body::Empty)?
        .error_for_status()?
        .json()
        .context("reading when the name may be changed")
}

/// Whether `name` could be taken: Ok(None) if it's free, Ok(Some(reason)) if not.
pub fn name_available(token: &str, name: &str) -> Result<Option<String>> {
    if !crate::accounts::valid_offline_name(name) {
        return Ok(Some("A name has 3 to 16 letters, digits or _.".into()));
    }
    let reply: Value = net::send(
        net::Method::Get,
        format!("{PROFILE_URL}/name/{name}/available"),
        Some(token.to_string()),
        Body::Empty,
    )?
    .error_for_status()?
    .json()?;
    let status: String = reply.object()?.field("status")?;
    Ok(match status.as_str() {
        "AVAILABLE" => None,
        "DUPLICATE" => Some(format!("{name} is taken.")),
        "NOT_ALLOWED" => Some(format!("Minecraft doesn't allow the name {name}.")),
        other => bail!("Minecraft answered \"{other}\" about the name {name}"),
    })
}

/// Changes the account's name. Minecraft allows this once every 30 days.
pub fn change_name(token: &str, name: &str) -> Result<ProfileUpdate> {
    let resp = net::send(net::Method::Put, format!("{PROFILE_URL}/name/{name}"), Some(token.to_string()), Body::Empty)?;
    Ok(ProfileUpdate::same_skin(profile_reply(resp, "the name change")?))
}

/// Wears the cape with this id, or none.
pub fn set_cape(token: &str, cape: Option<&str>) -> Result<ProfileUpdate> {
    let url = format!("{PROFILE_URL}/capes/active");
    let resp = match cape {
        Some(id) => net::send(net::Method::Put, url, Some(token.to_string()), Body::Json(json::object([("capeId", id.into())])))?,
        None => net::send(net::Method::Delete, url, Some(token.to_string()), Body::Empty)?,
    };
    Ok(ProfileUpdate::same_skin(profile_reply(resp, "changing the cape")?))
}

/// Goes back to the default skin.
pub fn reset_skin(token: &str, uuid: &str) -> Result<ProfileUpdate> {
    let resp = net::send(net::Method::Delete, format!("{PROFILE_URL}/skins/active"), Some(token.to_string()), Body::Empty)?;
    let profile = profile_reply(resp, "resetting the skin")?;
    forget_cached_skin(uuid)?;
    let picture = skin_picture(&profile)?;
    let head = picture.as_ref().and_then(head_from_picture).unwrap_or_else(default_head);
    Ok(ProfileUpdate { profile, skin: Some(picture), head: Some(head) })
}

/// The pictures behind a profile: its skin and every cape it owns, decoded.
pub struct Pictures {
    pub skin: Option<Rgba>,
    pub capes: std::collections::HashMap<String, Rgba>,
    /// Why some picture is missing, if one couldn't be loaded.
    pub problem: Option<String>,
}

/// Downloads the profile's skin and capes. A picture that can't be loaded is left out and named
/// in `problem`; the rest of the dialog works without it.
pub fn pictures(profile: &Profile) -> Pictures {
    let mut problems = Vec::new();
    let skin = skin_picture(profile).unwrap_or_else(|e| {
        problems.push(format!("the skin: {e:#}"));
        None
    });
    let capes = profile
        .capes
        .iter()
        .filter_map(|c| match texture(&c.url) {
            Ok(img) => Some((c.id.clone(), img)),
            Err(e) => {
                problems.push(format!("the {} cape: {e:#}", c.alias));
                None
            }
        })
        .collect();
    let problem = (!problems.is_empty()).then(|| format!("Couldn't load {}", problems.join("; ")));
    Pictures { skin, capes, problem }
}

/// A skin or cape picture from Minecraft's texture server (which doesn't count towards the
/// profile API's request limit).
fn texture(url: &str) -> Result<Rgba> {
    let bytes = net::send(net::Method::Get, url.replace("http://", "https://"), None, Body::Empty)?
        .error_for_status()?
        .body;
    crate::icon_art::decode_png(&bytes)
}

/// The profile's active skin picture; None without one.
pub fn skin_picture(profile: &Profile) -> Result<Option<Rgba>> {
    profile.active_skin().map(|s| texture(&s.url)).transpose()
}

/// A profile after a change, with what the change did to the pictures.
pub struct ProfileUpdate {
    pub profile: Profile,
    /// The new skin picture (Some(None): none any more); None when the skin didn't change.
    pub skin: Option<Option<Rgba>>,
    /// The new head, when the skin changed.
    pub head: Option<Icon>,
}

impl ProfileUpdate {
    /// A change that left the skin alone (the name, the cape).
    pub fn same_skin(profile: Profile) -> Self {
        Self { profile, skin: None, head: None }
    }
}

/// A face of a box in a Minecraft texture: the box starts at (u, v) and is w wide, h high and d
/// deep; its front face is at (u+d, v+d) and its back face at (u+2d+w, v+d).
fn face(u: u32, v: u32, w: u32, h: u32, d: u32, back: bool) -> (u32, u32, u32, u32) {
    let x = if back { u + 2 * d + w } else { u + d };
    (x, v + d, w, h)
}

/// Copies an area of `src` into `dst` at (dx, dy), mirrored left to right if asked. An overlay
/// only puts down its visible pixels.
fn blit(src: &Rgba, (sx, sy, w, h): (u32, u32, u32, u32), dst: &mut Rgba, (dx, dy): (u32, u32), mirror: bool, overlay: bool) {
    for y in 0..h {
        for x in 0..w {
            let from = (sx + if mirror { w - 1 - x } else { x }, sy + y);
            if from.0 >= src.width || from.1 >= src.height {
                continue;
            }
            let i = ((from.1 * src.width + from.0) * 4) as usize;
            let px = &src.pixels[i..i + 4];
            if overlay && px[3] == 0 {
                continue;
            }
            let o = (((dy + y) * dst.width + dx + x) * 4) as usize;
            dst.pixels[o..o + 4].copy_from_slice(px);
        }
    }
}

/// The player seen from the front or the back, 16x32 pixels, drawn from a 64x64 skin (or an old
/// 64x32 one: its left arm and leg are the right ones mirrored, and it has only the hat as an
/// overlay). From the back the cape, if any, hangs over the body.
pub fn body(skin: &Rgba, slim: bool, back: bool, cape: Option<&Rgba>) -> Rgba {
    let mut out = Rgba { width: 16, height: 32, pixels: vec![0; 16 * 32 * 4] };
    let arm = if slim { 3 } else { 4 };
    let modern = skin.height >= 64;
    // Seen from the back the player's right side is on the viewer's right.
    let (right_arm_x, left_arm_x) = if back { (12, 4 - arm) } else { (4 - arm, 12) };
    let (right_leg_x, left_leg_x) = if back { (8, 4) } else { (4, 8) };
    // (texture box u, v, its size w, h, d, where it goes, its overlay box u, v)
    let parts = [
        ((0, 0), (8, 8, 8), (4, 0), Some((32, 0))),
        ((16, 16), (8, 12, 4), (4, 8), Some((16, 32))),
        ((40, 16), (arm, 12, 4), (right_arm_x, 8), Some((40, 32))),
        ((0, 16), (4, 12, 4), (right_leg_x, 20), Some((0, 32))),
    ];
    for ((u, v), (w, h, d), at, overlay) in parts {
        blit(skin, face(u, v, w, h, d, back), &mut out, at, false, false);
        if let Some((ou, ov)) = overlay
            && (modern || ou == 32)
        {
            blit(skin, face(ou, ov, w, h, d, back), &mut out, at, false, true);
        }
    }
    if modern {
        blit(skin, face(32, 48, arm, 12, 4, back), &mut out, (left_arm_x, 8), false, false);
        blit(skin, face(48, 48, arm, 12, 4, back), &mut out, (left_arm_x, 8), false, true);
        blit(skin, face(16, 48, 4, 12, 4, back), &mut out, (left_leg_x, 20), false, false);
        blit(skin, face(0, 48, 4, 12, 4, back), &mut out, (left_leg_x, 20), false, true);
    } else {
        blit(skin, face(40, 16, arm, 12, 4, back), &mut out, (left_arm_x, 8), true, false);
        blit(skin, face(0, 16, 4, 12, 4, back), &mut out, (left_leg_x, 20), true, false);
    }
    if back && let Some(cape) = cape {
        blit(&cape_face(cape), (0, 0, 10, 16), &mut out, (3, 8), false, true);
    }
    out
}

/// The outside of a cape, 10x16 pixels (capes come as 64x32 textures, or larger at the same layout).
pub fn cape_face(cape: &Rgba) -> Rgba {
    let scale = (cape.width / 64).max(1);
    let (x, y, w, h) = face(0, 0, 10 * scale, 16 * scale, scale, false);
    let mut full = Rgba { width: w, height: h, pixels: vec![0; (w * h * 4) as usize] };
    blit(cape, (x, y, w, h), &mut full, (0, 0), false, false);
    // A larger cape shrinks to 10x16, which keeps its shape.
    crate::icon_art::fit(full, 16)
}

/// Drops the cached skin, so the head is fetched again.
pub fn forget_cached_skin(uuid: &str) -> Result<()> {
    match std::fs::remove_file(cache_file(uuid)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context("deleting the cached skin"),
        _ => Ok(()),
    }
}

/// Uploads a skin for a Microsoft account.
pub fn upload(token: &str, uuid: &str, png: Vec<u8>, slim: bool) -> Result<ProfileUpdate> {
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
        net::Method::Post,
        format!("{PROFILE_URL}/skins"),
        Some(token.to_string()),
        Body::Raw {
            content_type: format!("multipart/form-data; boundary={boundary}"),
            bytes: body,
        },
    )?;
    let profile = profile_reply(resp, "the skin")?;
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
    let picture = crate::icon_art::decode_png(&png)?;
    let head = head_from_picture(&picture).unwrap_or_else(default_head);
    Ok(ProfileUpdate { profile, skin: Some(Some(picture)), head: Some(head) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Replies shaped like the ones Minecraft's profile and session servers send.
    #[test]
    fn reads_profile_replies() {
        let profile: Profile = json::from_str(
            r#"{"id":"9a76","name":"Steve","profileActions":{},
                "skins":[{"id":"s1","state":"ACTIVE","url":"http://textures.minecraft.net/texture/aa","textureKey":"aa","variant":"SLIM"},
                         {"id":"s2","state":"INACTIVE","url":"http://textures.minecraft.net/texture/bb"}],
                "capes":[{"id":"c1","state":"ACTIVE","url":"http://textures.minecraft.net/texture/cc","alias":"Migrator"}]}"#,
        )
        .unwrap();
        assert_eq!(profile.name, "Steve");
        let skin = profile.active_skin().unwrap();
        assert_eq!((skin.url.as_str(), skin.variant.as_str()), ("http://textures.minecraft.net/texture/aa", "SLIM"));
        assert_eq!(profile.skins[1].variant, "");
        let cape = profile.active_cape().unwrap();
        assert_eq!((cape.id.as_str(), cape.alias.as_str()), ("c1", "Migrator"));
        let bare: Profile = json::from_str(r#"{"id":"9a76","name":"Alex"}"#).unwrap();
        assert!(bare.skins.is_empty() && bare.capes.is_empty());
        assert!(json::from_str::<Profile>(r#"{"name":"x","capes":[{"id":"c1","state":"ACTIVE","url":"u"}]}"#).is_err(), "a cape without alias");

        let change: NameChange = json::from_str(r#"{"changedAt":"2026-09-01T12:00:00Z","createdAt":"c","nameChangeAllowed":false}"#).unwrap();
        assert_eq!((change.name_change_allowed, change.changed_at.as_deref()), (false, Some("2026-09-01T12:00:00Z")));
        let never: NameChange = json::from_str(r#"{"createdAt":"c","nameChangeAllowed":true}"#).unwrap();
        assert_eq!((never.name_change_allowed, never.changed_at), (true, None));

        let session: SessionProfile =
            json::from_str(r#"{"id":"9a76","name":"Steve","properties":[{"name":"textures","value":"e30="}],"profileActions":[]}"#).unwrap();
        assert_eq!((session.properties[0].name.as_str(), session.properties[0].value.as_str()), ("textures", "e30="));
        assert!(json::from_str::<SessionProfile>(r#"{"id":"9a76"}"#).unwrap().properties.is_empty());
        let textures: Textures = json::from_str(
            r#"{"timestamp":1,"profileId":"9a76","profileName":"Steve","textures":{"SKIN":{"url":"http://textures.minecraft.net/texture/aa","metadata":{"model":"slim"}},"CAPE":{"url":"c"}}}"#,
        )
        .unwrap();
        assert_eq!(textures.textures.skin.unwrap().url, "http://textures.minecraft.net/texture/aa");
        assert!(json::from_str::<Textures>(r#"{"textures":{}}"#).unwrap().textures.skin.is_none());
    }

    /// A skin where every pixel says where it came from: red = x, green = y.
    fn coded(height: u32) -> Rgba {
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..64 {
                pixels.extend([x as u8, y as u8, 0, 255]);
            }
        }
        Rgba { width: 64, height, pixels }
    }

    fn at(img: &Rgba, x: u32, y: u32) -> (u8, u8, u8) {
        let i = ((y * img.width + x) * 4) as usize;
        (img.pixels[i], img.pixels[i + 1], img.pixels[i + 3])
    }

    /// Draws the default account's real skin and capes into PNGs in TX_PREVIEW_DIR, to look at.
    /// Read-only. LAUNCHER_HOME=<data folder> TX_PREVIEW_DIR=<folder> cargo test -- --ignored draws_the_real_profile
    #[test]
    #[ignore]
    fn draws_the_real_profile() {
        let dir = std::path::PathBuf::from(std::env::var("TX_PREVIEW_DIR").expect("TX_PREVIEW_DIR"));
        let store = crate::accounts::AccountStore::load();
        let account = store.selected().expect("an account").clone();
        let profile = profile(account.access_token()).unwrap();
        let pics = pictures(&profile);
        assert!(pics.problem.is_none(), "{:?}", pics.problem);
        let slim = profile.active_skin().is_some_and(|s| s.variant.eq_ignore_ascii_case("slim"));
        let cape = profile.active_cape().and_then(|c| pics.capes.get(&c.id));
        let skin = pics.skin.as_ref().expect("a custom skin");
        let big = |img: &Rgba| crate::icon_art::resize(img, 32 * 8);
        for (name, img) in [("front", body(skin, slim, false, None)), ("back", body(skin, slim, true, cape))] {
            // Square for `resize`: the 16x32 body centred in 32x32.
            let mut square = Rgba { width: 32, height: 32, pixels: vec![0; 32 * 32 * 4] };
            blit(&img, (0, 0, 16, 32), &mut square, (8, 0), false, false);
            std::fs::write(dir.join(format!("{name}.png")), crate::icon_art::png_bytes(&big(&square)).unwrap()).unwrap();
        }
        for c in &profile.capes {
            let mut square = Rgba { width: 16, height: 16, pixels: vec![0; 16 * 16 * 4] };
            blit(&cape_face(&pics.capes[&c.id]), (0, 0, 10, 16), &mut square, (3, 0), false, false);
            let file = dir.join(format!("cape-{}.png", c.alias.replace(' ', "_")));
            std::fs::write(file, crate::icon_art::png_bytes(&crate::icon_art::resize(&square, 64)).unwrap()).unwrap();
        }
    }

    #[test]
    fn draws_the_body_from_the_skin() {
        let skin = coded(64);
        let front = body(&skin, false, false, None);
        // Overlays are fully opaque in this skin, so they cover the base layer.
        assert_eq!(at(&front, 4, 0), (40, 8, 255), "hat over the face, front at (40, 8)");
        assert_eq!(at(&front, 4, 8), (20, 36, 255), "jacket front at (20, 36)");
        assert_eq!(at(&front, 0, 8), (44, 36, 255), "right sleeve, on the viewer's left");
        assert_eq!(at(&front, 12, 8), (52, 52, 255), "left sleeve, on the viewer's right");
        let back = body(&skin, false, true, None);
        assert_eq!(at(&back, 4, 0), (56, 8, 255), "hat back at (56, 8)");
        assert_eq!(at(&back, 12, 8), (52, 36, 255), "right sleeve back, on the viewer's right");
        let slim = body(&skin, true, false, None);
        assert_eq!(at(&slim, 0, 8).2, 0, "slim arms leave the outer column empty");
        assert_eq!(at(&slim, 1, 8), (44, 36, 255));
    }

    #[test]
    fn old_skins_mirror_the_right_limbs() {
        let front = body(&coded(32), false, false, None);
        assert_eq!(at(&front, 12, 8), (47, 20, 255), "the left arm is the right arm's front, mirrored");
        assert_eq!(at(&front, 8, 20), (7, 20, 255), "the left leg is the right leg's front, mirrored");
    }

    #[test]
    fn the_cape_hangs_over_the_back() {
        let mut cape = coded(32);
        cape.pixels[((1 * 64 + 1) * 4) as usize] = 200;
        let face = cape_face(&cape);
        assert_eq!((face.width, face.height), (10, 16));
        assert_eq!(at(&face, 0, 0).0, 200, "the cape's outside starts at (1, 1)");
        let back = body(&coded(64), false, true, Some(&cape));
        assert_eq!(at(&back, 3, 8).0, 200, "it covers the back from the shoulders");
    }

    /// Read-only calls on the launcher's default account (only changes nothing): its profile,
    /// whether its name may change, and that its own name counts as taken. Prints no token.
    /// LAUNCHER_HOME=<data folder> cargo test -- --ignored reads_a_real_profile --nocapture
    #[test]
    #[ignore]
    fn reads_a_real_profile() {
        let store = crate::accounts::AccountStore::load();
        let account = store.selected().expect("an account").clone();
        assert!(!account.needs_refresh(), "refresh the login in the launcher first");
        let token = account.access_token();
        let profile = profile(token).unwrap();
        assert_eq!(profile.name, account.name);
        let capes: Vec<&str> = profile.capes.iter().map(|c| c.alias.as_str()).collect();
        println!("name {}, skin {:?}, capes {capes:?}, wearing {:?}", profile.name, profile.active_skin().map(|s| &s.variant), profile.active_cape().map(|c| &c.alias));
        let names = name_change(token).unwrap();
        println!("name change allowed: {}, last changed: {:?}", names.name_change_allowed, names.changed_at);
        assert!(name_available(token, &account.name).unwrap().is_some(), "its own name is taken");
        assert!(name_available(token, "a").unwrap().is_some(), "too short, refused without asking");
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
        // Wide but short: the face would be read below the picture.
        assert!(head_from_skin(&png(&Img::new(640, 32))).is_none());
        assert!(head_from_skin(&png(&Img::new(128, 64))).is_some());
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
