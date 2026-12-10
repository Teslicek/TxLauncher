//! Resource packs, shader packs and worlds of an instance: listing them, and sorting dropped
//! files into the right folder.

use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::json::Value;
use crate::mods::{ICON_SIZE, Icon};
use crate::nbt::{self, Tag};
use crate::zipread::Zip;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Mods,
    ResourcePacks,
    ShaderPacks,
    Worlds,
}

impl Kind {
    pub fn folder(self) -> &'static str {
        match self {
            Kind::Mods => "mods",
            Kind::ResourcePacks => "resourcepacks",
            Kind::ShaderPacks => "shaderpacks",
            Kind::Worlds => "saves",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Mods => "Mods",
            Kind::ResourcePacks => "Resource packs",
            Kind::ShaderPacks => "Shader packs",
            Kind::Worlds => "Worlds",
        }
    }
    /// One item of this kind, lowercase ("resource pack").
    pub fn singular(self) -> &'static str {
        match self {
            Kind::Mods => "mod",
            Kind::ResourcePacks => "resource pack",
            Kind::ShaderPacks => "shader pack",
            Kind::Worlds => "world",
        }
    }
    /// Modrinth's project type for this kind; worlds aren't on Modrinth.
    pub fn modrinth_type(self) -> Option<&'static str> {
        match self {
            Kind::Mods => Some("mod"),
            Kind::ResourcePacks => Some("resourcepack"),
            Kind::ShaderPacks => Some("shader"),
            Kind::Worlds => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub file_name: String,
    pub name: String,
    pub enabled: bool,
    pub description: String,
    pub icon: Option<Arc<Icon>>,
    /// Worlds: last played, as unix milliseconds.
    pub last_played: Option<i64>,
    /// Worlds: Survival, Creative...
    pub mode: String,
}

/// Lists the entries of `dir` for `kind` (not mods; those have their own list). Blocking.
pub fn list(dir: &Path, kind: Kind) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    let mut out: Vec<Entry> = std::thread::scope(|s| {
        let handles: Vec<_> = paths
            .chunks(paths.len().div_ceil(8).max(1))
            .map(|chunk| {
                s.spawn(move || {
                    chunk
                        .iter()
                        .filter_map(|p| match kind {
                            Kind::Worlds => world(p),
                            _ => pack(p, kind),
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    match kind {
        // Most recently played first, like the game's world list.
        Kind::Worlds => out.sort_by(|a, b| b.last_played.cmp(&a.last_played)),
        _ => out.sort_by(|a, b| crate::util::natural_cmp(&a.name, &b.name)),
    }
    out
}

fn pack(path: &Path, kind: Kind) -> Option<Entry> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let lower = file_name.to_lowercase();
    let enabled = !lower.ends_with(".disabled");
    let base = lower.trim_end_matches(".disabled");
    let is_dir = path.is_dir();
    if !is_dir && !base.ends_with(".zip") {
        return None;
    }
    let name = file_name
        .trim_end_matches(".disabled")
        .trim_end_matches(".zip")
        .to_string();
    let (mcmeta, png) = if kind == Kind::ResourcePacks {
        read_pack_files(path, is_dir)
    } else {
        (None, None)
    };
    Some(Entry {
        path: path.to_path_buf(),
        description: mcmeta.as_deref().map(pack_description).unwrap_or_default(),
        icon: png.and_then(|b| Icon::decode(&b, ICON_SIZE)).map(Arc::new),
        file_name,
        name,
        enabled,
        last_played: None,
        mode: String::new(),
    })
}

/// pack.mcmeta and pack.png from a zip or a folder.
fn read_pack_files(path: &Path, is_dir: bool) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    if is_dir {
        let small = |name: &str| {
            let p = path.join(name);
            (std::fs::metadata(&p).ok()?.len() < 4 << 20)
                .then(|| std::fs::read(p).ok())
                .flatten()
        };
        return (small("pack.mcmeta"), small("pack.png"));
    }
    let Ok(mut zip) = Zip::open(path) else {
        return (None, None);
    };
    (
        zip.read("pack.mcmeta", 1 << 20).ok().flatten(),
        zip.read("pack.png", 4 << 20).ok().flatten(),
    )
}

/// The "description" of pack.mcmeta: a string or a text component (object or list).
pub fn pack_description(mcmeta: &[u8]) -> String {
    fn text(v: &Value, out: &mut String) {
        match v {
            Value::String(s) => out.push_str(s),
            Value::Array(a) => a.iter().for_each(|x| text(x, out)),
            Value::Object(o) => {
                if let Some(t) = o.get("text").or(o.get("translate")) {
                    text(t, out);
                }
                if let Some(extra) = o.get("extra") {
                    text(extra, out);
                }
            }
            Value::Int(_) | Value::Uint(_) | Value::Float(_) => out.push_str(&v.to_string()),
            Value::Null | Value::Bool(_) => {}
        }
    }
    let text_in = String::from_utf8_lossy(mcmeta);
    // Some packs start with a byte order mark.
    let Ok(v) = crate::json::parse(text_in.trim_start_matches('\u{feff}').as_bytes()) else {
        return String::new();
    };
    let mut out = String::new();
    if let Some(d) = v.get("pack").and_then(|p| p.get("description")) {
        text(d, &mut out);
    }
    strip_formatting(&out)
}

/// Removes Minecraft's § colour/format codes and folds whitespace.
pub fn strip_formatting(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn world(path: &Path) -> Option<Entry> {
    if !path.is_dir() {
        return None;
    }
    let level = path.join("level.dat");
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let info = std::fs::read(&level).ok().and_then(|b| level_info(&b));
    // Not a world folder (no level.dat at all): skip it.
    if info.is_none() && !level.exists() {
        return None;
    }
    let info = info.unwrap_or_default();
    let icon = std::fs::read(path.join("icon.png"))
        .ok()
        .and_then(|b| Icon::decode(&b, ICON_SIZE))
        .map(Arc::new);
    let modified = std::fs::metadata(&level)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    Some(Entry {
        path: path.to_path_buf(),
        name: info
            .name
            .filter(|n| !n.trim().is_empty())
            .map(|n| strip_formatting(&n))
            .unwrap_or_else(|| file_name.clone()),
        file_name,
        enabled: true,
        description: String::new(),
        icon,
        last_played: info.last_played.or(modified),
        mode: match info.game_type {
            Some(0) => "Survival",
            Some(1) => "Creative",
            Some(2) => "Adventure",
            Some(3) => "Spectator",
            _ => "",
        }
        .to_string()
            + if info.hardcore { " (Hardcore)" } else { "" },
    })
}

#[derive(Default, Debug, PartialEq)]
pub struct LevelInfo {
    pub name: Option<String>,
    pub last_played: Option<i64>,
    pub game_type: Option<i32>,
    pub hardcore: bool,
}

/// Reads LevelName, LastPlayed, GameType and hardcore from a gzipped level.dat.
pub fn level_info(gz: &[u8]) -> Option<LevelInfo> {
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(gz)
        .take(64 << 20)
        .read_to_end(&mut raw)
        .ok()?;
    let root = nbt::read(&raw).ok()?;
    let Some(Tag::Compound(data)) = nbt::get(&root, "Data") else {
        return None;
    };
    let mut info = LevelInfo::default();
    for (name, tag) in data {
        match (name.as_str(), tag) {
            ("LevelName", Tag::String(s)) => info.name = Some(s.clone()),
            ("LastPlayed", Tag::Long(v)) => info.last_played = Some(*v),
            ("GameType", Tag::Int(v)) => info.game_type = Some(*v),
            ("hardcore", Tag::Byte(v)) => info.hardcore = *v != 0,
            _ => {}
        }
    }
    Some(info)
}

/// Where a dropped file or folder belongs, judged by what's inside it.
pub fn classify(path: &Path) -> Option<Kind> {
    let lower = path.file_name()?.to_string_lossy().to_lowercase();
    if path.is_dir() {
        if path.join("level.dat").is_file() {
            return Some(Kind::Worlds);
        }
        if path.join("pack.mcmeta").is_file() {
            return Some(Kind::ResourcePacks);
        }
        if path.join("shaders").is_dir() {
            return Some(Kind::ShaderPacks);
        }
        return None;
    }
    if lower.ends_with(".jar") {
        return Some(Kind::Mods);
    }
    if !lower.ends_with(".zip") {
        return None;
    }
    let zip = Zip::open(path).ok()?;
    let names = || zip.entries.iter().map(|e| e.name.as_str());
    if names().any(|n| n == "level.dat" || n.split('/').nth(1) == Some("level.dat")) {
        Some(Kind::Worlds)
    } else if names().any(|n| n == "pack.mcmeta") {
        Some(Kind::ResourcePacks)
    } else if names().any(|n| n.starts_with("shaders/")) {
        Some(Kind::ShaderPacks)
    } else if names().any(|n| n == "fabric.mod.json") {
        Some(Kind::Mods)
    } else {
        None
    }
}

/// A free name in `dir` based on `name`: "name", "name (2)", ...
pub fn unique(dir: &Path, name: &str) -> PathBuf {
    let mut p = dir.join(name);
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{name} ({n})"));
        n += 1;
    }
    p
}

/// Adds a file or folder to the instance's folder for `kind`. Packs and mods replace a file of
/// the same name; worlds never replace one and get a free name instead. Returns the new name.
pub fn add(game_dir: &Path, kind: Kind, src: &Path) -> Result<String> {
    let dir = game_dir.join(kind.folder());
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = src
        .file_name()
        .context("dropped item has no name")?
        .to_string_lossy()
        .into_owned();
    if src.parent() == Some(dir.as_path()) {
        bail!("{name} is already in {}", kind.label().to_lowercase());
    }
    if kind == Kind::Worlds {
        if src.is_dir() {
            let dest = unique(&dir, &name);
            crate::util::copy_dir(src, &dest)?;
            return Ok(dest.file_name().unwrap().to_string_lossy().into_owned());
        }
        return extract_world(src, &dir);
    }
    let dest = dir.join(&name);
    if src.is_dir() {
        if dest.exists() {
            std::fs::remove_dir_all(&dest)?;
        }
        crate::util::copy_dir(src, &dest)?;
    } else {
        // Copy to a temporary name first so a failed copy never leaves half a file.
        let tmp = dir.join(format!(".{name}.part"));
        std::fs::copy(src, &tmp).with_context(|| format!("copying {name}"))?;
        std::fs::rename(&tmp, &dest).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
    }
    Ok(name)
}

/// Unpacks a zipped world. The zip holds level.dat at its root or inside one folder.
fn extract_world(src: &Path, saves: &Path) -> Result<String> {
    let mut zip = Zip::open(src)?;
    let root = zip
        .entries
        .iter()
        .find_map(|e| match e.name.as_str() {
            "level.dat" => Some(String::new()),
            n => n
                .strip_suffix("/level.dat")
                .filter(|p| !p.contains('/'))
                .map(|p| format!("{p}/")),
        })
        .context("this zip has no level.dat, so it isn't a world")?;
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "World".into());
    let folder = if root.is_empty() {
        stem
    } else {
        root.trim_end_matches('/').to_string()
    };
    // The folder's name comes from the zip: "..\..\x" or "C:" would put the world elsewhere.
    if crate::zipread::safe_relative(&folder).is_none_or(|p| p.components().count() != 1) {
        bail!("the world's folder in this zip, \"{folder}\", isn't a plain folder name");
    }
    let dest = unique(saves, &folder);
    if let Err(e) = zip.extract_dir(&root, &dest) {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(e.context("unpacking the world failed"));
    }
    Ok(dest.file_name().unwrap().to_string_lossy().into_owned())
}

pub fn delete(e: &Entry) -> Result<()> {
    if e.path.is_dir() {
        std::fs::remove_dir_all(&e.path)?;
    } else {
        std::fs::remove_file(&e.path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn descriptions() {
        assert_eq!(
            pack_description(
                r#"{"pack":{"pack_format":34,"description":"§aFaithful §732x"}}"#.as_bytes()
            ),
            "Faithful 32x"
        );
        assert_eq!(
            pack_description(
                br#"{"pack":{"description":[{"text":"Fresh "},{"text":"Animations","extra":[" v1"]}]}}"#
            ),
            "Fresh Animations v1"
        );
        assert_eq!(
            pack_description(b"\xef\xbb\xbf{\"pack\":{\"description\":\"bom\"}}"),
            "bom"
        );
        assert_eq!(pack_description(b"garbage"), "");
    }

    /// level.dat with Data { LevelName, LastPlayed, GameType, a nested list, hardcore }.
    fn level_dat() -> Vec<u8> {
        let mut n = Vec::new();
        let s = |v: &mut Vec<u8>, t: &str| {
            v.extend((t.len() as u16).to_be_bytes());
            v.extend(t.as_bytes());
        };
        n.push(10);
        s(&mut n, "");
        n.push(10);
        s(&mut n, "Data");
        n.push(9); // a list of compounds before the wanted values, to be skipped
        s(&mut n, "Players");
        n.push(10);
        n.extend(1i32.to_be_bytes());
        n.push(8);
        s(&mut n, "LevelName");
        s(&mut n, "not this one");
        n.push(0);
        n.push(8);
        s(&mut n, "LevelName");
        s(&mut n, "My World");
        n.push(4);
        s(&mut n, "LastPlayed");
        n.extend(1_700_000_000_000i64.to_be_bytes());
        n.push(3);
        s(&mut n, "GameType");
        n.extend(1i32.to_be_bytes());
        n.push(1);
        s(&mut n, "hardcore");
        n.push(1);
        n.push(0);
        n.push(0);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&n).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn reads_level_dat() {
        let info = level_info(&level_dat()).unwrap();
        assert_eq!(
            info,
            LevelInfo {
                name: Some("My World".into()),
                last_played: Some(1_700_000_000_000),
                game_type: Some(1),
                hardcore: true,
            }
        );
        let mut cut = level_dat();
        cut.truncate(cut.len() / 2);
        assert!(level_info(&cut).is_none());
        assert!(level_info(b"not gzip").is_none());
    }

    #[test]
    fn lists_classifies_and_adds() {
        let root = std::env::temp_dir().join(format!("tx-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("game");
        let incoming = root.join("in");
        std::fs::create_dir_all(incoming.join("MyWorld")).unwrap();
        std::fs::write(incoming.join("MyWorld/level.dat"), level_dat()).unwrap();
        std::fs::create_dir_all(incoming.join("FolderPack")).unwrap();
        std::fs::write(
            incoming.join("FolderPack/pack.mcmeta"),
            br#"{"pack":{"description":"folder pack"}}"#,
        )
        .unwrap();
        std::fs::write(incoming.join("notes.txt"), b"x").unwrap();
        std::fs::write(incoming.join("a.jar"), b"x").unwrap();

        assert_eq!(classify(&incoming.join("MyWorld")), Some(Kind::Worlds));
        assert_eq!(
            classify(&incoming.join("FolderPack")),
            Some(Kind::ResourcePacks)
        );
        assert_eq!(classify(&incoming.join("a.jar")), Some(Kind::Mods));
        assert_eq!(classify(&incoming.join("notes.txt")), None);

        assert_eq!(
            add(&game, Kind::Worlds, &incoming.join("MyWorld")).unwrap(),
            "MyWorld"
        );
        // Worlds are never replaced.
        assert_eq!(
            add(&game, Kind::Worlds, &incoming.join("MyWorld")).unwrap(),
            "MyWorld (2)"
        );
        add(&game, Kind::ResourcePacks, &incoming.join("FolderPack")).unwrap();
        add(&game, Kind::Mods, &incoming.join("a.jar")).unwrap();
        assert!(game.join("mods/a.jar").is_file());

        let worlds = list(&game.join("saves"), Kind::Worlds);
        assert_eq!(worlds.len(), 2);
        assert_eq!(worlds[0].name, "My World");
        assert_eq!(worlds[0].mode, "Creative (Hardcore)");
        let packs = list(&game.join("resourcepacks"), Kind::ResourcePacks);
        assert_eq!(packs.len(), 1);
        assert_eq!(packs[0].description, "folder pack");
        crate::util::set_file_enabled(&packs[0].path, false).unwrap();
        let packs = list(&game.join("resourcepacks"), Kind::ResourcePacks);
        assert!(!packs[0].enabled);
        delete(&packs[0]).unwrap();
        assert!(list(&game.join("resourcepacks"), Kind::ResourcePacks).is_empty());

        // A zipped world names its own folder; one that climbs out of saves is refused.
        let level = level_dat();
        let zipped = incoming.join("Zipped.zip");
        std::fs::write(&zipped, crate::zipread::stored_zip(&[("Nice World/level.dat", &level)])).unwrap();
        assert_eq!(add(&game, Kind::Worlds, &zipped).unwrap(), "Nice World");
        let evil = incoming.join("Evil.zip");
        let files: [(&str, &[u8]); 2] = [(r"..\..\escaped/level.dat", &level), (r"..\..\escaped/x.txt", b"x")];
        std::fs::write(&evil, crate::zipread::stored_zip(&files)).unwrap();
        assert!(add(&game, Kind::Worlds, &evil).is_err());
        assert!(!root.join("escaped").exists() && !game.join("escaped").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
