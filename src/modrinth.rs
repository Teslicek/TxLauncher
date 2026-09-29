use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;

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

#[derive(Deserialize, Clone, Debug)]
pub struct SearchResponse {
    pub hits: Vec<Hit>,
    pub total_hits: u64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Hit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub downloads: u64,
    #[serde(default)]
    pub follows: u64,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub display_categories: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Version {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub version_number: String,
    pub files: Vec<VersionFile>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
    /// Markdown, can be long; only project version lists carry it.
    #[serde(default)]
    pub changelog: Option<String>,
    /// release, beta or alpha.
    #[serde(default)]
    pub version_type: String,
    #[serde(default)]
    pub date_published: String,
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

#[derive(Deserialize, Clone, Debug)]
struct Category {
    name: String,
    project_type: String,
    #[serde(default)]
    header: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Project {
    pub id: String,
    pub title: String,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct VersionFile {
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub primary: bool,
    pub hashes: HashMap<String, String>,
    pub size: u64,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Dependency {
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub dependency_type: String,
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

pub async fn search(
    query: &str,
    game_version: &str,
    loader: &str,
    sort: Sort,
    category: Option<&str>,
    offset: u32,
) -> Result<SearchResponse> {
    let mut facets = vec![
        json!(["project_type:mod"]),
        json!([format!("categories:{loader}")]),
        json!([format!("versions:{game_version}")]),
    ];
    if let Some(c) = category {
        facets.push(json!([format!("categories:{c}")]));
    }
    let url = format!(
        "{}/search?query={}&facets={}&limit=30&offset={offset}&index={}",
        api(),
        encode(query),
        encode(&serde_json::Value::from(facets).to_string()),
        sort.index()
    );
    net::get_json(&url).await
}

/// Mod categories (not loaders or resolutions), sorted by name.
pub async fn categories() -> Result<Vec<String>> {
    let all: Vec<Category> = net::get_json(&format!("{}/tag/category", api())).await?;
    let mut names: Vec<String> = all
        .into_iter()
        .filter(|c| c.project_type == "mod" && c.header == "categories")
        .map(|c| c.name)
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// Titles of several projects in one request.
pub async fn projects(ids: &[String]) -> Result<Vec<Project>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    net::get_json(&format!(
        "{}/projects?ids={}",
        api(),
        encode(&json!(ids).to_string())
    ))
    .await
}

/// Raw bytes of a small file such as a project icon.
pub async fn fetch_bytes(url: &str) -> Result<Vec<u8>> {
    Ok(net::send(false, url, None, net::Body::Empty)
        .await?
        .error_for_status()?
        .body)
}

/// Compatible versions of a project, newest first.
pub async fn project_versions(
    project: &str,
    game_version: &str,
    loader: &str,
) -> Result<Vec<Version>> {
    let url = format!(
        "{}/project/{project}/version?loaders={}&game_versions={}",
        api(),
        encode(&json!([loader]).to_string()),
        encode(&json!([game_version]).to_string())
    );
    net::get_json(&url).await
}

pub async fn version(id: &str) -> Result<Version> {
    net::get_json(&format!("{}/version/{id}", api())).await
}

/// Newest compatible version for each sha1 hash that Modrinth knows.
pub async fn latest_for_hashes(
    hashes: &[String],
    game_version: &str,
    loader: &str,
) -> Result<HashMap<String, Version>> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    net::post_json(
        &format!("{}/version_files/update", api()),
        json!({"hashes": hashes, "algorithm": "sha1", "loaders": [loader], "game_versions": [game_version]}),
    )
    .await
}

/// Modrinth versions for installed files, keyed by sha1.
pub async fn versions_for_hashes(hashes: &[String]) -> Result<HashMap<String, Version>> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    net::post_json(
        &format!("{}/version_files", api()),
        json!({"hashes": hashes, "algorithm": "sha1"}),
    )
    .await
}

pub async fn download_file(file: &VersionFile, dir: &Path) -> Result<()> {
    let dl = net::Dl::new(
        &file.url,
        dir.join(&file.filename),
        file.hashes.get("sha1").cloned(),
        Some(file.size),
    );
    net::download_one(&dl).await
}

/// Installs projects (at a chosen version, or the newest compatible one) plus their required
/// dependencies. `installed` holds project ids already present in the instance and is extended
/// with what gets installed. Returns installed file names.
pub async fn install(
    wanted: &[(String, Option<String>)],
    game_version: &str,
    loader: &str,
    mods_dir: &Path,
    installed: &mut HashSet<String>,
) -> Result<Vec<String>> {
    let mut done = Vec::new();
    let mut queue: Vec<(String, Option<String>)> = wanted.iter().rev().cloned().collect();
    while let Some((project_id, version_id)) = queue.pop() {
        if installed.contains(&project_id) {
            continue;
        }
        let v = match version_id {
            Some(id) => version(&id).await?,
            None => project_versions(&project_id, game_version, loader)
                .await?
                .into_iter()
                .next()
                .with_context(|| {
                    format!("{project_id} has no version for {loader} {game_version}")
                })?,
        };
        let file = v.primary_file().context("version has no files")?;
        download_file(file, mods_dir)
            .await
            .with_context(|| format!("downloading {}", file.filename))?;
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
                    let dv = version(vid).await?;
                    queue.push((dv.project_id, Some(vid.clone())));
                }
                (None, None) => {}
            }
        }
    }
    Ok(done)
}
