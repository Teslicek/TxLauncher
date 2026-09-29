//! Mods already in an instance's mods folder.

use anyhow::Result;
use serde::Deserialize;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::util;

#[derive(Clone, Debug)]
pub struct ModEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub enabled: bool,
    pub name: String,
    pub version: String,
    pub mod_id: String,
    pub sha1: String,
    pub authors: String,
    pub description: String,
    /// The jar's icon scaled down to ICON_SIZE, as RGBA.
    pub icon: Option<std::sync::Arc<Icon>>,
}

pub const ICON_SIZE: u32 = 32;

#[derive(Debug)]
pub struct Icon {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

impl Icon {
    /// Decodes PNG/WebP/GIF bytes and shrinks the image to at most `max` pixels per side.
    pub fn decode(bytes: &[u8], max: u32) -> Option<Icon> {
        let img = image::load_from_memory(bytes).ok()?;
        let img = if img.width() > max || img.height() > max {
            img.resize(max, max, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let rgba = img.into_rgba8();
        Some(Icon {
            size: [rgba.width() as usize, rgba.height() as usize],
            rgba: rgba.into_raw(),
        })
    }
}

#[derive(Deserialize)]
struct FabricModJson {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    authors: Vec<Person>,
    #[serde(default)]
    icon: Option<IconField>,
}

/// fabric.mod.json allows a plain name or an object with a name.
#[derive(Deserialize)]
#[serde(untagged)]
enum Person {
    Name(String),
    Full { name: String },
    Other(serde::de::IgnoredAny),
}

/// A single path, or paths keyed by pixel size.
#[derive(Deserialize)]
#[serde(untagged)]
enum IconField {
    Path(String),
    Sizes(std::collections::BTreeMap<String, String>),
}

impl IconField {
    /// The smallest icon that is still at least ICON_SIZE wide, else the largest there is.
    fn pick(&self) -> Option<&str> {
        match self {
            IconField::Path(p) => Some(p),
            IconField::Sizes(map) => {
                let mut sizes: Vec<(u32, &str)> = map
                    .iter()
                    .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str())))
                    .collect();
                sizes.sort();
                sizes
                    .iter()
                    .find(|(s, _)| *s >= ICON_SIZE)
                    .or(sizes.last())
                    .map(|(_, p)| *p)
            }
        }
    }
}

fn parse_fabric_meta(s: &str) -> Option<FabricModJson> {
    // Some mods put raw newlines inside strings, which strict JSON rejects.
    serde_json::from_str(s)
        .ok()
        .or_else(|| serde_json::from_str(&s.replace(['\n', '\r'], " ")).ok())
}

/// fabric.mod.json and the icon it points to, both from one open of the jar.
fn read_fabric_meta(path: &Path) -> Option<(FabricModJson, Option<Icon>)> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let meta = {
        let mut entry = zip.by_name("fabric.mod.json").ok()?;
        let mut s = String::new();
        entry.read_to_string(&mut s).ok()?;
        parse_fabric_meta(&s)?
    };
    let icon = meta.icon.as_ref().and_then(IconField::pick).and_then(|p| {
        let mut entry = zip.by_name(p.trim_start_matches('/')).ok()?;
        // A mod icon is small; refuse anything absurd rather than decode it.
        if entry.size() > 4 << 20 {
            return None;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes).ok()?;
        Icon::decode(&bytes, ICON_SIZE)
    });
    Some((meta, icon))
}

/// Lists `.jar` and `.jar.disabled` files with the name/version from fabric.mod.json.
/// Hashes are left empty (see `with_hashes`). Blocking; call from spawn_blocking.
pub fn list(dir: &Path) -> Vec<ModEntry> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            p.is_file() && (n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        })
        .collect();

    let mut mods: Vec<ModEntry> = std::thread::scope(|s| {
        let handles: Vec<_> = files
            .chunks(files.len().div_ceil(8).max(1))
            .map(|chunk| s.spawn(move || chunk.iter().map(|p| entry(p)).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    mods.sort_by_key(|m| m.name.to_lowercase());
    mods
}

fn entry(path: &Path) -> ModEntry {
    let file_name = path.file_name().unwrap().to_string_lossy().to_string();
    let enabled = !file_name.to_lowercase().ends_with(".disabled");
    let (meta, icon) = read_fabric_meta(path).unzip();
    let base = file_name
        .trim_end_matches(".disabled")
        .trim_end_matches(".jar")
        .to_string();
    let authors = meta
        .as_ref()
        .map(|m| {
            m.authors
                .iter()
                .filter_map(|p| match p {
                    Person::Name(n) | Person::Full { name: n } => Some(n.trim()),
                    Person::Other(_) => None,
                })
                .filter(|n| !n.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    ModEntry {
        path: path.to_path_buf(),
        enabled,
        name: meta
            .as_ref()
            .and_then(|m| m.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or(base),
        version: meta.as_ref().map(|m| m.version.clone()).unwrap_or_default(),
        description: meta
            .as_ref()
            .map(|m| {
                m.description
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default(),
        authors,
        mod_id: meta.map(|m| m.id).unwrap_or_default(),
        icon: icon.flatten().map(std::sync::Arc::new),
        sha1: String::new(),
        file_name,
    }
}

impl ModEntry {
    /// Key used in InstanceConfig::pinned_mods.
    pub fn pin_key(&self) -> String {
        if self.mod_id.is_empty() {
            self.file_name.trim_end_matches(".disabled").to_string()
        } else {
            self.mod_id.clone()
        }
    }
}

/// sha1 per (path, size, modified time), so a jar is only hashed again after it changes.
type HashKey = (PathBuf, u64, Option<std::time::SystemTime>);
static HASH_CACHE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<HashKey, String>>,
> = std::sync::LazyLock::new(Default::default);

/// The entries with `sha1` filled in, needed for Modrinth lookups. Hashes in parallel and reuses
/// earlier results for unchanged files. Blocking; call from spawn_blocking.
pub fn with_hashes(entries: &[ModEntry]) -> Vec<ModEntry> {
    let key = |p: &Path| -> Option<HashKey> {
        let meta = std::fs::metadata(p).ok()?;
        Some((p.to_path_buf(), meta.len(), meta.modified().ok()))
    };
    let mut out: Vec<ModEntry> = entries.to_vec();
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    std::thread::scope(|s| {
        for chunk in out.chunks_mut(entries.len().div_ceil(threads).max(1)) {
            s.spawn(move || {
                for m in chunk {
                    let Some(k) = key(&m.path) else { continue };
                    if let Some(h) = HASH_CACHE.lock().unwrap().get(&k) {
                        m.sha1 = h.clone();
                        continue;
                    }
                    if let Ok(h) = util::sha1_file(&m.path) {
                        HASH_CACHE.lock().unwrap().insert(k, h.clone());
                        m.sha1 = h;
                    }
                }
            });
        }
    });
    out
}

pub fn set_enabled(m: &ModEntry, enabled: bool) -> Result<()> {
    if m.enabled == enabled {
        return Ok(());
    }
    let new_name = if enabled {
        m.file_name.trim_end_matches(".disabled").to_string()
    } else {
        format!("{}.disabled", m.file_name)
    };
    std::fs::rename(&m.path, m.path.with_file_name(new_name))?;
    Ok(())
}

pub fn delete(m: &ModEntry) -> Result<()> {
    Ok(std::fs::remove_file(&m.path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fabric_meta_fields() {
        let m = parse_fabric_meta(
            r#"{"id":"x","version":"1","description":"A\nmod","authors":["Ann",{"name":"Bob","contact":{}},5],
               "icon":{"16":"a16.png","64":"a64.png","32":"a32.png"}}"#,
        )
        .unwrap();
        assert_eq!(m.authors.len(), 3);
        assert!(matches!(&m.authors[1], Person::Full { name } if name == "Bob"));
        assert_eq!(m.icon.as_ref().unwrap().pick(), Some("a32.png"));
        let m = parse_fabric_meta(r#"{"id":"y","icon":"assets/y/icon.png"}"#).unwrap();
        assert_eq!(m.icon.unwrap().pick(), Some("assets/y/icon.png"));
    }

    #[test]
    fn icon_is_scaled_down() {
        let mut png = Vec::new();
        image::RgbaImage::new(128, 64)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let icon = Icon::decode(&png, 32).unwrap();
        assert_eq!(icon.size, [32, 16]);
        assert_eq!(icon.rgba.len(), 32 * 16 * 4);
        assert!(Icon::decode(b"not an image", 32).is_none());
    }

    #[test]
    fn hashes_are_cached_until_the_file_changes() {
        let dir = std::env::temp_dir().join(format!("tx-mods-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.jar");
        std::fs::write(&path, b"abc").unwrap();
        let listed = list(&dir);
        assert_eq!(listed.len(), 1);
        assert!(listed[0].sha1.is_empty(), "listing must not hash");
        let hashed = with_hashes(&listed);
        assert_eq!(hashed[0].sha1, "a9993e364706816aba3e25717850c26c9cd0d89d"); // sha1("abc")
        std::fs::write(&path, b"abcd").unwrap();
        let rehashed = with_hashes(&list(&dir));
        assert_eq!(rehashed[0].sha1, "81fe8bfe87576c3ecb22426f8e57847382917acf"); // sha1("abcd")
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
