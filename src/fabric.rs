use anyhow::Result;

use crate::json::{FromJson, Value};
use crate::mojang::{self, VersionJson};
use crate::{net, paths, util};

const META: &str = "https://meta.fabricmc.net/v2";

#[derive(Clone, Debug)]
pub struct LoaderEntry {
    pub loader: LoaderInfo,
}

impl FromJson for LoaderEntry {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { loader: value.object()?.field("loader")? })
    }
}

#[derive(Clone, Debug)]
pub struct LoaderInfo {
    pub version: String,
    /// Fabric sets this on its newest release only (the recommended one), not to mark betas.
    pub stable: bool,
}

impl FromJson for LoaderInfo {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            version: o.field("version")?,
            stable: o.or_default("stable")?,
        })
    }
}

impl LoaderInfo {
    /// The version as a loader list shows it.
    pub fn label(&self) -> String {
        if self.stable {
            format!("{} (recommended)", self.version)
        } else {
            self.version.clone()
        }
    }
}

/// Loader versions for a game version, newest first. Empty if Fabric doesn't support it.
pub fn loader_versions(game: &str) -> Result<Vec<LoaderInfo>> {
    let url = format!("{META}/versions/loader/{game}");
    let cache = paths::cache()
        .join("fabric")
        .join(format!("loaders-{}.json", util::sanitize_name(game)));
    let list: Vec<LoaderEntry> = net::get_json_cached(&url, &cache)?;
    Ok(list.into_iter().map(|e| e.loader).collect())
}

pub fn profile_id(game: &str, loader: &str) -> String {
    format!("fabric-loader-{loader}-{game}")
}

/// Fabric profile merged onto the vanilla version. Both are cached under versions/.
pub fn version(game: &str, loader: &str, refresh: bool) -> Result<VersionJson> {
    let id = profile_id(game, loader);
    let path = mojang::version_json_path(&id);
    let profile: VersionJson = match (!refresh && path.exists()).then(|| util::read_json(&path)) {
        Some(Ok(v)) => v,
        _ => {
            let url = format!("{META}/versions/loader/{game}/{loader}/profile/json");
            let reply = net::send(net::Method::Get, url, None, net::Body::Empty)?.error_for_status()?;
            let v: VersionJson = reply.json()?;
            util::write_atomic(&path, &reply.body)?;
            v
        }
    };
    let parent = mojang::vanilla_version(game, refresh)?;
    Ok(mojang::merge(parent, profile))
}
