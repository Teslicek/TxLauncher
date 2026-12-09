//! Mojang version manifest, version JSON format and rule evaluation.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::{net, paths, util};

pub const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
pub const LIBRARIES_URL: &str = "https://libraries.minecraft.net/";
pub const RESOURCES_URL: &str = "https://resources.download.minecraft.net/";

const VULNERABLE_FREETYPE: &str = "org.lwjgl:lwjgl-freetype:3.3.3:";
const PATCHED_FREETYPE_VERSION: &str = "3.4.1-mojang-2.15.0.3";
const PATCHED_FREETYPE_NATIVES: [(&str, &str, u64); 6] = [
    ("natives-linux", "0a6df23d807a883883eda82941b7d0dc31813259", 1423205),
    ("natives-macos", "5491169c04d6fd9088d7c0e1efa58820ad26d303", 1225021),
    ("natives-macos-arm64", "8f1c52741cbb1ba5f5a9af7ec122dea7e3f68946", 1125234),
    ("natives-windows", "c9d78fd1df6e7ff7eff4db0126786755a6a19cd9", 1190827),
    ("natives-windows-arm64", "c97ff519f79011208e5fb8be9bed7743d3b6da51", 1043882),
    ("natives-windows-x86", "cae34fec6b4622218af1e3b14af90fef58df3013", 1000778),
];

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct VersionManifest {
    pub latest: Latest,
    pub versions: Vec<ManifestEntry>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Latest {
    pub release: String,
    pub snapshot: String,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ManifestEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub release_time: String,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct VersionJson {
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub main_class: String,
    #[serde(default)]
    pub inherits_from: Option<String>,
    #[serde(default)]
    pub minecraft_arguments: Option<String>,
    #[serde(default)]
    pub arguments: Option<Arguments>,
    #[serde(default)]
    pub asset_index: Option<AssetIndexRef>,
    #[serde(default)]
    pub assets: Option<String>,
    #[serde(default)]
    pub downloads: Option<VersionDownloads>,
    #[serde(default)]
    pub libraries: Vec<Library>,
    #[serde(default)]
    pub java_version: Option<JavaVersion>,
    #[serde(default)]
    pub logging: Option<Logging>,
    /// Id of the vanilla version whose client jar is used. Set by `merge`; not part of Mojang's format.
    #[serde(skip)]
    pub jar: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Arguments {
    #[serde(default)]
    pub game: Vec<Argument>,
    #[serde(default)]
    pub jvm: Vec<Argument>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(untagged)]
pub enum Argument {
    Plain(String),
    Ruled {
        rules: Vec<Rule>,
        value: StringOrVec,
    },
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(untagged)]
pub enum StringOrVec {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AssetIndexRef {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct VersionDownloads {
    pub client: Option<Artifact>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Artifact {
    #[serde(default)]
    pub path: Option<String>,
    pub url: String,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct JavaVersion {
    #[serde(default)]
    pub component: Option<String>,
    pub major_version: u32,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Logging {
    pub client: Option<LoggingClient>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct LoggingClient {
    pub argument: String,
    pub file: LogFile,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct LogFile {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Library {
    pub name: String,
    #[serde(default)]
    pub downloads: Option<LibraryDownloads>,
    #[serde(default)]
    pub rules: Option<Vec<Rule>>,
    #[serde(default)]
    pub natives: Option<HashMap<String, String>>,
    #[serde(default)]
    pub extract: Option<Extract>,
    /// Maven repository base (Fabric-style libraries).
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct LibraryDownloads {
    #[serde(default)]
    pub artifact: Option<Artifact>,
    #[serde(default)]
    pub classifiers: Option<HashMap<String, Artifact>>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
pub struct Extract {
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct Rule {
    pub action: String,
    #[serde(default)]
    pub os: Option<OsRule>,
    #[serde(default)]
    pub features: Option<HashMap<String, bool>>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct OsRule {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
}

/// Launcher features referenced by argument rules. Anything not listed counts as off.
#[derive(Default, Clone)]
pub struct Features {
    pub custom_resolution: bool,
}

impl Features {
    fn get(&self, key: &str) -> bool {
        match key {
            "has_custom_resolution" => self.custom_resolution,
            _ => false,
        }
    }
}

// The cfg! values differ per target, so clippy's matches! suggestion only holds on x86-64.
#[allow(clippy::match_like_matches_macro)]
fn arch_matches(arch: &str) -> bool {
    match arch {
        "x86" => cfg!(target_arch = "x86"),
        "arm64" => cfg!(target_arch = "aarch64"),
        _ => true,
    }
}

pub fn rules_allow(rules: &[Rule], features: &Features) -> bool {
    if rules.is_empty() {
        return true;
    }
    let mut allowed = false;
    for rule in rules {
        let os_ok = rule.os.as_ref().is_none_or(|os| {
            os.name.as_deref().is_none_or(|n| n == util::os_name())
                && os.arch.as_deref().is_none_or(arch_matches)
        });
        let feat_ok = rule
            .features
            .as_ref()
            .is_none_or(|f| f.iter().all(|(k, v)| features.get(k) == *v));
        if os_ok && feat_ok {
            allowed = rule.action == "allow";
        }
    }
    allowed
}

pub struct LibFile {
    pub url: String,
    pub path: PathBuf,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

impl LibFile {
    pub fn dl(&self) -> net::Dl {
        net::Dl::new(
            self.url.clone(),
            self.path.clone(),
            self.sha1.clone(),
            self.size,
        )
    }
}

impl Library {
    pub fn allowed(&self) -> bool {
        self.rules
            .as_deref()
            .is_none_or(|r| rules_allow(r, &Features::default()))
    }

    /// The jar that goes on the classpath, if this library has one.
    pub fn artifact(&self) -> Option<LibFile> {
        if let Some(a) = self.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
            let rel = a
                .path
                .clone()
                .unwrap_or_else(|| util::maven_path(&self.name));
            return Some(LibFile {
                url: a.url.clone(),
                path: paths::libraries().join(rel),
                sha1: a.sha1.clone(),
                size: a.size,
            });
        }
        // Old-style natives-only entries (lwjgl-platform) have classifiers but no main artifact.
        if self.natives.is_some()
            || self
                .downloads
                .as_ref()
                .is_some_and(|d| d.classifiers.is_some())
        {
            return None;
        }
        let rel = util::maven_path(&self.name);
        let base = self
            .url
            .clone()
            .unwrap_or_else(|| LIBRARIES_URL.to_string());
        let base = if base.ends_with('/') {
            base
        } else {
            format!("{base}/")
        };
        Some(LibFile {
            url: format!("{base}{rel}"),
            path: paths::libraries().join(&rel),
            sha1: self.sha1.clone(),
            size: self.size,
        })
    }

    /// Pre-1.19 native jar that must be extracted before launch.
    pub fn native(&self) -> Option<LibFile> {
        let classifier = self.natives.as_ref()?.get(util::os_name())?;
        let arch = if cfg!(target_pointer_width = "64") {
            "64"
        } else {
            "32"
        };
        let classifier = classifier.replace("${arch}", arch);
        let a = self
            .downloads
            .as_ref()?
            .classifiers
            .as_ref()?
            .get(&classifier)?;
        let rel = a
            .path
            .clone()
            .unwrap_or_else(|| util::maven_path(&format!("{}:{classifier}", self.name)));
        Some(LibFile {
            url: a.url.clone(),
            path: paths::libraries().join(rel),
            sha1: a.sha1.clone(),
            size: a.size,
        })
    }
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct AssetIndex {
    pub objects: HashMap<String, AssetObject>,
    #[serde(default, rename = "virtual")]
    pub is_virtual: bool,
    #[serde(default)]
    pub map_to_resources: bool,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

impl AssetObject {
    pub fn rel_path(&self) -> String {
        format!("{}/{}", &self.hash[..2], self.hash)
    }
}

pub fn manifest() -> Result<VersionManifest> {
    net::get_json_cached(
        MANIFEST_URL,
        &paths::cache().join("version_manifest_v2.json"),
    )
}

pub fn version_json_path(id: &str) -> PathBuf {
    paths::versions().join(id).join(format!("{id}.json"))
}

/// Vanilla version JSON. The copy on disk is used while its SHA-1 matches the manifest, so a
/// version Mojang re-issues is downloaded again; without the manifest the copy is used as-is.
pub fn vanilla_version(id: &str, refresh: bool) -> Result<VersionJson> {
    let path = version_json_path(id);
    let entry = match manifest() {
        Ok(manifest) => manifest.versions.into_iter().find(|v| v.id == id),
        Err(_) if !refresh && path.exists() => None,
        Err(e) => return Err(e),
    };
    let current = !refresh
        && path.exists()
        && entry
            .as_ref()
            .and_then(|e| e.sha1.as_deref())
            .is_none_or(|sha1| util::sha1_file(&path).is_ok_and(|h| h.eq_ignore_ascii_case(sha1)));
    if !current {
        let entry = entry
            .with_context(|| format!("Minecraft version {id} not found in the manifest"))?;
        let dl = net::Dl::new(&entry.url, path.clone(), entry.sha1.clone(), None);
        let _ = std::fs::remove_file(&path);
        net::download_one(&dl)?;
    }
    let mut version = util::read_json(&path)?;
    patch_freetype(&mut version);
    Ok(version)
}

fn patch_freetype(version: &mut VersionJson) {
    for library in &mut version.libraries {
        let Some(classifier) = library.name.strip_prefix(VULNERABLE_FREETYPE) else {
            continue;
        };
        let Some(&(classifier, sha1, size)) = PATCHED_FREETYPE_NATIVES
            .iter()
            .find(|(patched, _, _)| *patched == classifier)
        else {
            continue;
        };
        let path = format!(
            "org/lwjgl/lwjgl-freetype/{PATCHED_FREETYPE_VERSION}/lwjgl-freetype-{PATCHED_FREETYPE_VERSION}-{classifier}.jar"
        );
        library.name = format!("org.lwjgl:lwjgl-freetype:{PATCHED_FREETYPE_VERSION}:{classifier}");
        library.downloads = Some(LibraryDownloads {
            artifact: Some(Artifact {
                url: format!("{LIBRARIES_URL}{path}"),
                path: Some(path),
                sha1: Some(sha1.to_string()),
                size: Some(size),
            }),
            classifiers: None,
        });
    }
}

/// Applies a loader profile (`child`, which has `inheritsFrom`) on top of the vanilla version.
pub fn merge(parent: VersionJson, child: VersionJson) -> VersionJson {
    let mut seen = HashSet::new();
    let libraries = child
        .libraries
        .into_iter()
        .chain(parent.libraries)
        .filter(|l| seen.insert(util::maven_key(&l.name)))
        .collect();
    let arguments = match (parent.arguments, child.arguments) {
        (Some(mut p), Some(c)) => {
            p.jvm.extend(c.jvm);
            p.game.extend(c.game);
            Some(p)
        }
        (p, c) => p.or(c),
    };
    VersionJson {
        jar: Some(parent.jar.unwrap_or_else(|| parent.id.clone())),
        id: child.id,
        kind: parent.kind,
        main_class: if child.main_class.is_empty() {
            parent.main_class
        } else {
            child.main_class
        },
        inherits_from: None,
        minecraft_arguments: child.minecraft_arguments.or(parent.minecraft_arguments),
        arguments,
        asset_index: parent.asset_index,
        assets: parent.assets,
        downloads: parent.downloads,
        libraries,
        java_version: parent.java_version,
        logging: parent.logging,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let win_only: Vec<Rule> =
            serde_json::from_str(r#"[{"action":"allow","os":{"name":"windows"}}]"#).unwrap();
        assert_eq!(rules_allow(&win_only, &Features::default()), cfg!(windows));
        let not_osx: Vec<Rule> = serde_json::from_str(
            r#"[{"action":"allow"},{"action":"disallow","os":{"name":"osx"}}]"#,
        )
        .unwrap();
        assert!(rules_allow(&not_osx, &Features::default()));
        let res: Vec<Rule> = serde_json::from_str(
            r#"[{"action":"allow","features":{"has_custom_resolution":true}}]"#,
        )
        .unwrap();
        assert!(!rules_allow(&res, &Features::default()));
        assert!(rules_allow(
            &res,
            &Features {
                custom_resolution: true
            }
        ));
    }

    #[test]
    fn parse_args() {
        let a: Arguments = serde_json::from_str(
            r#"{"game":["--username","${auth_player_name}",{"rules":[{"action":"allow","features":{"is_demo_user":true}}],"value":"--demo"}],
               "jvm":[{"rules":[{"action":"allow","os":{"name":"osx"}}],"value":["-XstartOnFirstThread"]},"-cp","${classpath}"]}"#,
        )
        .unwrap();
        assert_eq!(a.game.len(), 3);
        assert_eq!(a.jvm.len(), 3);
    }

    #[test]
    fn swaps_vulnerable_freetype_natives() {
        let mut version: VersionJson = serde_json::from_str(
            r#"{"id":"1.21.11","libraries":[
                {"name":"org.lwjgl:lwjgl-freetype:3.3.3","downloads":{"artifact":{"path":"org/lwjgl/lwjgl-freetype/3.3.3/lwjgl-freetype-3.3.3.jar","url":"https://libraries.minecraft.net/org/lwjgl/lwjgl-freetype/3.3.3/lwjgl-freetype-3.3.3.jar","sha1":"bindings","size":1}}},
                {"name":"org.lwjgl:lwjgl-freetype:3.3.3:natives-windows","downloads":{"artifact":{"path":"org/lwjgl/lwjgl-freetype/3.3.3/lwjgl-freetype-3.3.3-natives-windows.jar","url":"https://libraries.minecraft.net/org/lwjgl/lwjgl-freetype/3.3.3/lwjgl-freetype-3.3.3-natives-windows.jar","sha1":"old","size":2}},"rules":[{"action":"allow","os":{"name":"windows"}}]},
                {"name":"org.lwjgl:lwjgl-freetype:3.3.3:natives-macos-patch","downloads":{"artifact":{"path":"p","url":"u","sha1":"mac","size":3}}},
                {"name":"org.lwjgl:lwjgl-freetype:3.4.3:natives-windows","downloads":{"artifact":{"path":"q","url":"v","sha1":"new","size":4}}}
            ]}"#,
        )
        .unwrap();
        patch_freetype(&mut version);
        let names: Vec<&str> = version.libraries.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "org.lwjgl:lwjgl-freetype:3.3.3",
                "org.lwjgl:lwjgl-freetype:3.4.1-mojang-2.15.0.3:natives-windows",
                "org.lwjgl:lwjgl-freetype:3.3.3:natives-macos-patch",
                "org.lwjgl:lwjgl-freetype:3.4.3:natives-windows",
            ]
        );
        let natives = version.libraries[1].artifact().unwrap();
        assert_eq!(
            natives.url,
            "https://libraries.minecraft.net/org/lwjgl/lwjgl-freetype/3.4.1-mojang-2.15.0.3/lwjgl-freetype-3.4.1-mojang-2.15.0.3-natives-windows.jar"
        );
        assert_eq!(natives.sha1.as_deref(), Some("c9d78fd1df6e7ff7eff4db0126786755a6a19cd9"));
        assert_eq!(natives.size, Some(1190827));
        assert!(version.libraries[1].rules.is_some());
        assert_eq!(
            version.libraries[0].artifact().unwrap().sha1.as_deref(),
            Some("bindings")
        );
    }
}
