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
}

#[derive(Deserialize)]
struct FabricModJson {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: String,
}

fn read_fabric_meta(path: &Path) -> Option<FabricModJson> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    let mut entry = zip.by_name("fabric.mod.json").ok()?;
    let mut s = String::new();
    entry.read_to_string(&mut s).ok()?;
    // Some mods put raw newlines inside strings, which strict JSON rejects.
    serde_json::from_str(&s)
        .ok()
        .or_else(|| serde_json::from_str(&s.replace(['\n', '\r'], " ")).ok())
}

/// Lists `.jar` and `.jar.disabled` files, reading fabric.mod.json and hashing each one.
/// Blocking; call from spawn_blocking.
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
    let meta = read_fabric_meta(path);
    let base = file_name
        .trim_end_matches(".disabled")
        .trim_end_matches(".jar")
        .to_string();
    ModEntry {
        path: path.to_path_buf(),
        enabled,
        name: meta
            .as_ref()
            .and_then(|m| m.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or(base),
        version: meta.as_ref().map(|m| m.version.clone()).unwrap_or_default(),
        mod_id: meta.map(|m| m.id).unwrap_or_default(),
        sha1: util::sha1_file(path).unwrap_or_default(),
        file_name,
    }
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
