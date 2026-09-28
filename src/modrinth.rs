use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::net;

const API: &str = "https://api.modrinth.com/v2";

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
    pub author: String,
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
    offset: u32,
) -> Result<SearchResponse> {
    let facets = json!([
        ["project_type:mod"],
        [format!("categories:{loader}")],
        [format!("versions:{game_version}")]
    ])
    .to_string();
    let url = format!(
        "{API}/search?query={}&facets={}&limit=30&offset={offset}&index={}",
        encode(query),
        encode(&facets),
        if query.is_empty() {
            "downloads"
        } else {
            "relevance"
        }
    );
    net::get_json(&url).await
}

/// Compatible versions of a project, newest first.
pub async fn project_versions(
    project: &str,
    game_version: &str,
    loader: &str,
) -> Result<Vec<Version>> {
    let url = format!(
        "{API}/project/{project}/version?loaders={}&game_versions={}",
        encode(&json!([loader]).to_string()),
        encode(&json!([game_version]).to_string())
    );
    net::get_json(&url).await
}

pub async fn version(id: &str) -> Result<Version> {
    net::get_json(&format!("{API}/version/{id}")).await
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
    let resp = net::client()
        .post(format!("{API}/version_files/update"))
        .json(&json!({"hashes": hashes, "algorithm": "sha1", "loaders": [loader], "game_versions": [game_version]}))
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.json().await?)
}

/// Modrinth versions for installed files, keyed by sha1.
pub async fn versions_for_hashes(hashes: &[String]) -> Result<HashMap<String, Version>> {
    if hashes.is_empty() {
        return Ok(HashMap::new());
    }
    let resp = net::client()
        .post(format!("{API}/version_files"))
        .json(&json!({"hashes": hashes, "algorithm": "sha1"}))
        .send()
        .await?
        .error_for_status()?;
    Ok(resp.json().await?)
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

/// Installs a project plus its required dependencies. `installed` holds project ids already
/// present in the instance and is extended with what gets installed. Returns installed file names.
pub async fn install(
    project: &str,
    game_version: &str,
    loader: &str,
    mods_dir: &Path,
    installed: &mut HashSet<String>,
) -> Result<Vec<String>> {
    let mut done = Vec::new();
    let mut queue = vec![(project.to_string(), None::<String>)];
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
        download_file(file, mods_dir).await?;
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
