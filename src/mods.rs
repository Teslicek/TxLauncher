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
        sha1: String::new(),
        file_name,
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
