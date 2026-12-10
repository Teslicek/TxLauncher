//! Modrinth modpacks (.mrpack): a zip with modrinth.index.json, which names the Minecraft and loader
//! versions and lists the files to download, plus `overrides/` (and `client-overrides/`) copied
//! into the game folder. Format: https://support.modrinth.com/en/articles/8802351

use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::instance::{Instance, InstanceConfig, Loader};
use crate::json::{self, FromJson, Value};
use crate::net;
use crate::zipread::{Zip, safe_relative};

/// Hosts the format allows downloads from.
const ALLOWED_HOSTS: [&str; 4] = ["cdn.modrinth.com", "github.com", "raw.githubusercontent.com", "gitlab.com"];

struct Index {
    format_version: u32,
    game: String,
    name: String,
    files: Vec<IndexFile>,
    dependencies: BTreeMap<String, String>,
}

impl FromJson for Index {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            format_version: o.field("formatVersion")?,
            game: o.field("game")?,
            name: o.field("name")?,
            files: o.field("files")?,
            dependencies: o.field("dependencies")?,
        })
    }
}

struct IndexFile {
    path: String,
    hashes: HashMap<String, String>,
    env: Option<Env>,
    downloads: Vec<String>,
    file_size: u64,
}

impl FromJson for IndexFile {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            path: o.field("path")?,
            hashes: o.field("hashes")?,
            env: o.optional("env")?,
            downloads: o.field("downloads")?,
            file_size: o.field("fileSize")?,
        })
    }
}

struct Env {
    client: String,
}

impl FromJson for Env {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { client: value.object()?.field("client")? })
    }
}

/// A modpack's contents, checked and ready to install.
#[derive(Debug, PartialEq)]
pub struct Pack {
    pub name: String,
    pub minecraft: String,
    /// Fabric Loader version; None for a vanilla pack.
    pub fabric: Option<String>,
    files: Vec<PackFile>,
}

#[derive(Debug, PartialEq)]
struct PackFile {
    /// Inside the game folder.
    path: PathBuf,
    url: String,
    sha1: String,
    size: u64,
}

/// Reads and checks a modpack's index.
pub fn read(path: &Path) -> Result<Pack> {
    let mut zip = Zip::open(path)?;
    let index = zip
        .read("modrinth.index.json", 64 << 20)?
        .context("this file has no modrinth.index.json, so it isn't a Modrinth modpack")?;
    parse(&index)
}

fn parse(index: &[u8]) -> Result<Pack> {
    let index: Index = json::from_slice(index).context("reading modrinth.index.json")?;
    if index.format_version != 1 {
        bail!("the modpack uses format version {}; only version 1 exists so far", index.format_version);
    }
    if index.game != "minecraft" {
        bail!("the modpack is for \"{}\", not Minecraft", index.game);
    }
    let mut minecraft = None;
    let mut fabric = None;
    for (name, version) in &index.dependencies {
        match name.as_str() {
            "minecraft" => minecraft = Some(version.clone()),
            "fabric-loader" => fabric = Some(version.clone()),
            "forge" | "neoforge" | "quilt-loader" => bail!(
                "the modpack needs {name} {version}; TxLauncher runs Vanilla and Fabric only"
            ),
            other => bail!("the modpack needs \"{other}\", which isn't part of the format"),
        }
    }
    let minecraft = minecraft.context("the modpack doesn't say which Minecraft version it is for")?;
    // Versions name folders under versions/ (and parts of URLs), so they must be plain names.
    for version in std::iter::once(&minecraft).chain(&fabric) {
        if safe_relative(version).is_none_or(|p| p.components().count() != 1) {
            bail!("the modpack names the version \"{version}\", which isn't a version name");
        }
    }
    let mut files = Vec::new();
    for f in index.files {
        if f.env.is_some_and(|e| e.client == "unsupported") {
            continue;
        }
        let path = safe_relative(&f.path)
            .with_context(|| format!("the modpack lists a file outside the game folder: {}", f.path))?;
        let url = f
            .downloads
            .iter()
            .find(|u| ALLOWED_HOSTS.contains(&host(u)))
            .with_context(|| {
                format!("{}: no download from a host the format allows ({})", f.path, f.downloads.join(", "))
            })?
            .clone();
        let sha1 = f
            .hashes
            .get("sha1")
            .with_context(|| format!("{}: the modpack gives no SHA-1 to check it with", f.path))?
            .to_lowercase();
        files.push(PackFile { path, url, sha1, size: f.file_size });
    }
    Ok(Pack { name: index.name, minecraft, fabric, files })
}

/// The host part of an https URL; "" for anything else.
fn host(url: &str) -> &str {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or("")
}

/// Creates an instance from the modpack at `src`: downloads its files, checking each, and copies
/// its overrides. A failed install removes the half-made instance again.
pub fn install(src: &Path, pack: &Pack, progress: &net::Progress) -> Result<Instance> {
    let inst = Instance::create(InstanceConfig {
        name: pack.name.trim().to_string(),
        game_version: pack.minecraft.clone(),
        loader: match &pack.fabric {
            Some(version) => Loader::Fabric { version: version.clone() },
            None => Loader::Vanilla,
        },
        ..Default::default()
    })?;
    let game = inst.game_dir();
    let result = (|| {
        progress.stage(format!("Downloading {} files", pack.files.len()));
        let downloads = pack
            .files
            .iter()
            .map(|f| net::Dl::new(&f.url, game.join(&f.path), Some(f.sha1.clone()), Some(f.size)))
            .collect();
        net::download_many(downloads, progress, false)?;
        progress.stage("Copying the modpack's settings");
        let mut zip = Zip::open(src)?;
        // Client overrides go last: they replace the shared ones.
        zip.extract_dir("overrides/", &game)?;
        zip.extract_dir("client-overrides/", &game)?;
        anyhow::Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(inst.dir());
        return Err(e.context(format!("installing {} failed", pack.name)));
    }
    Ok(inst)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(dependencies: &str, files: &str) -> Vec<u8> {
        format!(
            r#"{{"formatVersion":1,"game":"minecraft","versionId":"1","name":"Pack","files":[{files}],"dependencies":{{{dependencies}}}}}"#
        )
        .into_bytes()
    }

    fn file(path: &str, url: &str, env: &str) -> String {
        format!(
            r#"{{"path":"{path}","hashes":{{"sha1":"ABC","sha512":"def"}},{env}"downloads":["{url}"],"fileSize":3}}"#
        )
    }

    #[test]
    fn reads_a_fabric_pack() {
        let files = [
            file("mods/a.jar", "https://cdn.modrinth.com/data/x/a.jar", ""),
            file("mods/server.jar", "https://cdn.modrinth.com/s.jar", r#""env":{"client":"unsupported","server":"required"},"#),
        ]
        .join(",");
        let pack = parse(&index(r#""minecraft":"1.21.4","fabric-loader":"0.16.10""#, &files)).unwrap();
        assert_eq!(pack.minecraft, "1.21.4");
        assert_eq!(pack.fabric.as_deref(), Some("0.16.10"));
        assert_eq!(
            pack.files,
            [PackFile {
                path: PathBuf::from("mods").join("a.jar"),
                url: "https://cdn.modrinth.com/data/x/a.jar".into(),
                sha1: "abc".into(),
                size: 3,
            }]
        );
    }

    /// Builds a pack around a real mod from Modrinth and installs it into a throwaway data folder:
    /// the download is checked, and client overrides replace the shared ones.
    /// cargo test -- --ignored installs_a_real_pack
    #[test]
    #[ignore]
    fn installs_a_real_pack() {
        let home = std::env::temp_dir().join(format!("tx-mrpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // SAFETY: this test runs alone (it is ignored by default), before anything reads the data root.
        unsafe { std::env::set_var("LAUNCHER_HOME", &home) };
        let versions = crate::modrinth::project_versions("modmenu", "1.21.4", Some("fabric")).unwrap();
        let file = versions[0].files.iter().find(|f| f.primary).unwrap_or(&versions[0].files[0]);
        let index = json::object([
            ("formatVersion", 1u32.into()),
            ("game", "minecraft".into()),
            ("versionId", "1".into()),
            ("name", "Test Pack".into()),
            (
                "files",
                json::array([json::object([
                    ("path", format!("mods/{}", file.filename).into()),
                    ("hashes", json::object(file.hashes.iter().map(|(name, hash)| (name.as_str(), hash.into())))),
                    ("downloads", json::array([&file.url])),
                    ("fileSize", file.size.into()),
                ])]),
            ),
            ("dependencies", json::object([("minecraft", "1.21.4".into()), ("fabric-loader", "0.16.10".into())])),
        ])
        .to_string()
        .into_bytes();
        let zip = crate::zipread::stored_zip(&[
            ("modrinth.index.json", &index),
            ("overrides/config/test.txt", b"shared"),
            ("overrides/options.txt", b"fov:0.5"),
            ("client-overrides/config/test.txt", b"client"),
        ]);
        std::fs::create_dir_all(&home).unwrap();
        let src = home.join("test.mrpack");
        std::fs::write(&src, zip).unwrap();

        let pack = read(&src).unwrap();
        let inst = install(&src, &pack, &net::Progress::default()).unwrap();
        let game = inst.game_dir();
        let jar = std::fs::read(game.join("mods").join(&file.filename)).unwrap();
        assert_eq!(crate::util::hex(&crate::hash::sha1(&jar)), file.hashes["sha1"]);
        assert_eq!(std::fs::read_to_string(game.join("config/test.txt")).unwrap(), "client");
        assert_eq!(std::fs::read_to_string(game.join("options.txt")).unwrap(), "fov:0.5");
        assert_eq!(inst.cfg.name, "Test Pack");
        assert_eq!(inst.cfg.loader, Loader::Fabric { version: "0.16.10".into() });
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn refuses_what_it_cant_install_safely() {
        let ok = file("mods/a.jar", "https://cdn.modrinth.com/a.jar", "");
        let forge = parse(&index(r#""minecraft":"1.20.1","forge":"47.2.0""#, &ok)).unwrap_err();
        assert!(format!("{forge:#}").contains("Vanilla and Fabric only"));
        let escape = file("../evil.jar", "https://cdn.modrinth.com/a.jar", "");
        assert!(parse(&index(r#""minecraft":"1.20.1""#, &escape)).is_err());
        let elsewhere = file("mods/a.jar", "https://example.com/a.jar", "");
        assert!(parse(&index(r#""minecraft":"1.20.1""#, &elsewhere)).is_err());
        let lookalike = file("mods/a.jar", "https://cdn.modrinth.com.evil.net/a.jar", "");
        assert!(parse(&index(r#""minecraft":"1.20.1""#, &lookalike)).is_err());
        assert!(parse(&index(r#""fabric-loader":"0.16.10""#, &ok)).is_err(), "no Minecraft version");
        assert!(parse(&index(r#""minecraft":"../../x""#, &ok)).is_err(), "a version that is a path");
        assert!(parse(&index(r#""minecraft":"1.21.4","fabric-loader":"0.16.10\\..\\..\\x""#, &ok)).is_err());
        assert!(parse(&index(r#""minecraft":"1.14 Pre-Release 2""#, &ok)).is_ok());
    }
}
