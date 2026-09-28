use anyhow::Result;
use serde::Deserialize;

use crate::mojang::{self, VersionJson};
use crate::{net, paths, util};

const META: &str = "https://meta.fabricmc.net/v2";

#[derive(Deserialize, Clone, Debug)]
pub struct LoaderEntry {
    pub loader: LoaderInfo,
}

#[derive(Deserialize, Clone, Debug)]
pub struct LoaderInfo {
    pub version: String,
    #[serde(default)]
    pub stable: bool,
}

/// Loader versions for a game version, newest first. Empty if Fabric doesn't support it.
pub async fn loader_versions(game: &str) -> Result<Vec<LoaderInfo>> {
    let url = format!("{META}/versions/loader/{game}");
    let cache = paths::cache()
        .join("fabric")
        .join(format!("loaders-{}.json", util::sanitize_name(game)));
    let list: Vec<LoaderEntry> = net::get_json_cached(&url, &cache).await?;
    Ok(list.into_iter().map(|e| e.loader).collect())
}

pub fn profile_id(game: &str, loader: &str) -> String {
    format!("fabric-loader-{loader}-{game}")
}

/// Fabric profile merged onto the vanilla version. Both are cached under versions/.
pub async fn version(game: &str, loader: &str, refresh: bool) -> Result<VersionJson> {
    let id = profile_id(game, loader);
    let path = mojang::version_json_path(&id);
    let profile: VersionJson = match (!refresh && path.exists()).then(|| util::read_json(&path)) {
        Some(Ok(v)) => v,
        _ => {
            let url = format!("{META}/versions/loader/{game}/{loader}/profile/json");
            let v: VersionJson = net::get_json(&url).await?;
            util::write_json(&path, &v)?;
            v
        }
    };
    let parent = mojang::vanilla_version(game, refresh).await?;
    Ok(mojang::merge(parent, profile))
}
