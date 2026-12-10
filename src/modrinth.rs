use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::json::{self, FromJson, Value};
use crate::net;

const MODRINTH: &str = "https://api.modrinth.com/v2";

/// Modrinth's API root. Debug builds can point it at a local mock server for UI tests.
fn api() -> &'static str {
    #[cfg(debug_assertions)]
    {
        static BASE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            std::env::var("TXLAUNCHER_MODRINTH_API").unwrap_or_else(|_| MODRINTH.to_string())
        });
        BASE.as_str()
    }
    #[cfg(not(debug_assertions))]
    MODRINTH
}

#[derive(Clone, Debug)]
pub struct SearchResponse {
    pub hits: Vec<Hit>,
    pub total_hits: u64,
}

impl FromJson for SearchResponse {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            hits: o.field("hits")?,
            total_hits: o.field("total_hits")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub downloads: u64,
    pub follows: u64,
    pub author: String,
    pub icon_url: Option<String>,
    pub display_categories: Vec<String>,
}

impl FromJson for Hit {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            project_id: o.field("project_id")?,
            slug: o.field("slug")?,
            title: o.field("title")?,
            description: o.field("description")?,
            downloads: o.field("downloads")?,
            follows: o.or_default("follows")?,
            author: o.or_default("author")?,
            icon_url: o.optional("icon_url")?,
            display_categories: o.or_default("display_categories")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Version {
    pub id: String,
    pub project_id: String,
    pub version_number: String,
    pub files: Vec<VersionFile>,
    pub dependencies: Vec<Dependency>,
    /// Markdown, can be long; only project version lists carry it.
    pub changelog: Option<String>,
    /// release, beta or alpha.
    pub version_type: String,
    pub date_published: String,
}

impl FromJson for Version {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            id: o.field("id")?,
            project_id: o.field("project_id")?,
            version_number: o.field("version_number")?,
            files: o.field("files")?,
            dependencies: o.or_default("dependencies")?,
            changelog: o.optional("changelog")?,
            version_type: o.or_default("version_type")?,
            date_published: o.or_default("date_published")?,
        })
    }
}

/// Search result order, as Modrinth's `index` parameter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Relevance,
    Downloads,
    Follows,
    Newest,
    Updated,
}

impl Sort {
    pub const ALL: [Sort; 5] = [
        Sort::Relevance,
        Sort::Downloads,
        Sort::Follows,
        Sort::Newest,
        Sort::Updated,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Sort::Relevance => "Relevance",
            Sort::Downloads => "Downloads",
            Sort::Follows => "Follows",
            Sort::Newest => "Newest",
            Sort::Updated => "Last updated",
        }
    }
    fn index(self) -> &'static str {
        match self {
            Sort::Relevance => "relevance",
            Sort::Downloads => "downloads",
            Sort::Follows => "follows",
            Sort::Newest => "newest",
            Sort::Updated => "updated",
        }
    }
}

#[derive(Clone, Debug)]
struct Category {
    name: String,
    project_type: String,
    header: String,
}

impl FromJson for Category {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            name: o.field("name")?,
            project_type: o.field("project_type")?,
            header: o.or_default("header")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Project {
    pub id: String,
    pub title: String,
}

impl FromJson for Project {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            id: o.field("id")?,
            title: o.field("title")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct VersionFile {
    pub url: String,
    pub filename: String,
    pub primary: bool,
    pub hashes: HashMap<String, String>,
    pub size: u64,
}

impl FromJson for VersionFile {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            url: o.field("url")?,
            filename: o.field("filename")?,
            primary: o.or_default("primary")?,
            hashes: o.field("hashes")?,
            size: o.field("size")?,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Dependency {
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub dependency_type: String,
}

impl FromJson for Dependency {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            project_id: o.optional("project_id")?,
            version_id: o.optional("version_id")?,
            dependency_type: o.field("dependency_type")?,
        })
    }
}

impl Version {
    pub fn primary_file(&self) -> Option<&VersionFile> {
        self.files.iter().find(|f| f.primary).or(self.files.first())
    }
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Searches projects of `project_type` (mod, resourcepack, shader) for a game version. `loader`
/// narrows it to one mod loader; packs work with any.
pub fn search(
    query: &str,
    project_type: &str,
    game_version: &str,
    loader: Option<&str>,
    sort: Sort,
    category: Option<&str>,
    offset: u32,
) -> Result<SearchResponse> {
    let mut facets = vec![
        json::array([format!("project_type:{project_type}")]),
        json::array([format!("versions:{game_version}")]),
    ];
    if let Some(l) = loader {
        facets.push(json::array([format!("categories:{l}")]));
    }
    if let Some(c) = category {
        facets.push(json::array([format!("categories:{c}")]));
    }
    let url = format!(
        "{}/search?query={}&facets={}&limit=30&offset={offset}&index={}",
        api(),
        encode(query),
        encode(&Value::Array(facets).to_string()),
        sort.index()
    );
    net::get_json(&url)
}

/// Categories of a project type (not loaders, features or resolutions), sorted by name.
pub fn categories(project_type: &str) -> Result<Vec<String>> {
    let all: Vec<Category> = net::get_json(&format!("{}/tag/category", api()))?;
    let mut names: Vec<String> = all
        .into_iter()
        .filter(|c| c.project_type == project_type && c.header == "categories")
        .map(|c| c.name)
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// Titles of several projects in one request.
pub fn projects(ids: &[String]) -> Result<Vec<Project>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    net::get_json(&format!(
        "{}/projects?ids={}",
        api(),
        encode(&json::array(ids).to_string())
    ))
}

/// Raw bytes of a small file such as a project icon.
pub fn fetch_bytes(url: &str) -> Result<Vec<u8>> {
    Ok(net::send(net::Method::Get, url, None, net::Body::Empty)?
        .error_for_status()?
        .body)
}

/// Compatible versions of a project, newest first. `loader` is for mods; packs have none.
pub fn project_versions(
    project: &str,
    game_version: &str,
    loader: Option<&str>,
) -> Result<Vec<Version>> {
    let mut url = format!(
        "{}/project/{project}/version?game_versions={}",
        api(),
        encode(&json::array([game_version]).to_string())
    );
    if let Some(l) = loader {
        url.push_str(&format!("&loaders={}", encode(&json::array([l]).to_string())));
    }
    net::get_json(&url)
}

pub fn version(id: &str) -> Result<Version> {
    net::get_json(&format!("{}/version/{id}", api()))
}

/// Newest compatible version for each sha1 hash that Modrinth knows.
pub fn latest_for_hashes(
    hashes: &[String],
    game_version: &str,
    loader: &str,
) -> Result<HashMap<String, Version>> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    net::post_json(
        &format!("{}/version_files/update", api()),
        json::object([
            ("hashes", json::array(hashes)),
            ("algorithm", "sha1".into()),
            ("loaders", json::array([loader])),
            ("game_versions", json::array([game_version])),
        ]),
    )
}

/// Modrinth versions for installed files, keyed by sha1.
pub fn versions_for_hashes(hashes: &[String]) -> Result<HashMap<String, Version>> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    net::post_json(
        &format!("{}/version_files", api()),
        json::object([("hashes", json::array(hashes)), ("algorithm", "sha1".into())]),
    )
}

/// Downloads a version's file into `dir`. Its name comes from whoever uploaded it, so a name
/// that isn't a plain file name (a path, a drive) is refused instead of written elsewhere.
pub fn download_file(file: &VersionFile, dir: &Path) -> Result<()> {
    let name = crate::zipread::safe_relative(&file.filename)
        .filter(|p| p.components().count() == 1)
        .with_context(|| format!("Modrinth names the file \"{}\", which isn't a plain file name", file.filename))?;
    let dl = net::Dl::new(
        &file.url,
        dir.join(name),
        file.hashes.get("sha1").cloned(),
        Some(file.size),
    );
    net::download_one(&dl)
}

/// Installs projects into `dir` (at a chosen version, or the newest compatible one) plus their
/// required dependencies. `installed` holds project ids already present in the instance and is
/// extended with what gets installed. Returns installed file names.
pub fn install(
    wanted: &[(String, Option<String>)],
    game_version: &str,
    loader: Option<&str>,
    dir: &Path,
    installed: &mut HashSet<String>,
) -> Result<Vec<String>> {
    let mut done = Vec::new();
    let mut queue: Vec<(String, Option<String>)> = wanted.iter().rev().cloned().collect();
    while let Some((project_id, version_id)) = queue.pop() {
        if installed.contains(&project_id) {
            continue;
        }
        let v = match version_id {
            Some(id) => version(&id)?,
            None => project_versions(&project_id, game_version, loader)?
                .into_iter()
                .next()
                .with_context(|| {
                    format!(
                        "{project_id} has no version for {} {game_version}",
                        loader.unwrap_or("Minecraft")
                    )
                })?,
        };
        let file = v.primary_file().context("version has no files")?;
        download_file(file, dir).with_context(|| format!("downloading {}", file.filename))?;
        installed.insert(v.project_id.clone());
        installed.insert(project_id);
        done.push(file.filename.clone());
        for dep in v
            .dependencies
            .iter()
            .filter(|d| d.dependency_type == "required")
        {
            match (&dep.project_id, &dep.version_id) {
                (Some(p), _) if installed.contains(p) => {}
                (Some(p), vid) => queue.push((p.clone(), vid.clone())),
                (None, Some(vid)) => {
                    let dv = version(vid)?;
                    queue.push((dv.project_id, Some(vid.clone())));
                }
                (None, None) => {}
            }
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resource and shader packs: search, versions without a loader, and installing one; mods
    /// by loader. Needs internet access; run with --ignored.
    #[test]
    #[ignore]
    fn real_modrinth() {
        for kind in ["resourcepack", "shader"] {
            let found = search("", kind, "1.21.8", None, Sort::Downloads, None, 0).unwrap();
            assert!(!found.hits.is_empty(), "no {kind} for 1.21.8");
            let project = &found.hits[0].project_id;
            let versions = project_versions(project, "1.21.8", None).unwrap();
            assert!(!versions.is_empty(), "{kind} {project} has no 1.21.8 version");
            assert!(!categories(kind).unwrap().is_empty());
        }
        // Mods still go by loader.
        let mods = search("sodium", "mod", "1.21.8", Some("fabric"), Sort::Relevance, None, 0)
            .unwrap();
        let versions = project_versions(&mods.hits[0].project_id, "1.21.8", Some("fabric")).unwrap();
        assert!(!versions.is_empty());
        let dir = std::env::temp_dir().join(format!("tx-modrinth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pack = search("", "resourcepack", "1.21.8", None, Sort::Downloads, None, 0).unwrap();
        let wanted = [(pack.hits[0].project_id.clone(), None)];
        let files = install(&wanted, "1.21.8", None, &dir, &mut HashSet::new()).unwrap();
        assert!(dir.join(&files[0]).is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
