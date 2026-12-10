use anyhow::{Result, bail};
use std::path::PathBuf;

use crate::json::{self, FromJson, ToJson, Value};
use crate::{paths, util};

/// In instance.json an object whose "type" is "vanilla" or "fabric".
#[derive(Clone, Debug, PartialEq)]
pub enum Loader {
    Vanilla,
    Fabric { version: String },
}

impl FromJson for Loader {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;

        match o.field::<String>("type")?.as_str() {
            "vanilla" => Ok(Loader::Vanilla),
            "fabric" => Ok(Loader::Fabric { version: o.field("version")? }),
            other => bail!("unknown loader \"{other}\""),
        }
    }
}

impl ToJson for Loader {
    fn to_json(&self) -> Value {
        match self {
            Loader::Vanilla => json::object([("type", "vanilla".into())]),
            Loader::Fabric { version } => json::object([("type", "fabric".into()), ("version", version.to_json())]),
        }
    }
}

impl Loader {
    pub fn label(&self) -> String {
        match self {
            Loader::Vanilla => "Vanilla".into(),
            Loader::Fabric { version } => format!("Fabric {version}"),
        }
    }
}

/// Settings missing from instance.json take their default.
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceConfig {
    pub name: String,
    pub game_version: String,
    pub loader: Loader,
    /// Overrides the automatically chosen Java.
    pub java_path: Option<PathBuf>,
    /// Overrides the global memory settings when set.
    pub min_memory_mb: Option<u32>,
    pub max_memory_mb: Option<u32>,
    pub jvm_args: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Server to join on launch (host or host:port).
    pub join_server: String,
    /// Built-in icon key, or `file:<name>` for a PNG in the icons folder.
    pub icon: String,
    pub group: Option<String>,
}

impl Default for InstanceConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            game_version: String::new(),
            loader: Loader::Vanilla,
            java_path: None,
            min_memory_mb: None,
            max_memory_mb: None,
            jvm_args: String::new(),
            width: None,
            height: None,
            join_server: String::new(),
            icon: "grass".into(),
            group: None,
        }
    }
}

impl FromJson for InstanceConfig {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        let d = InstanceConfig::default();
        Ok(Self {
            name: o.or("name", d.name)?,
            game_version: o.or("game_version", d.game_version)?,
            loader: o.or("loader", d.loader)?,
            java_path: o.or("java_path", d.java_path)?,
            min_memory_mb: o.or("min_memory_mb", d.min_memory_mb)?,
            max_memory_mb: o.or("max_memory_mb", d.max_memory_mb)?,
            jvm_args: o.or("jvm_args", d.jvm_args)?,
            width: o.or("width", d.width)?,
            height: o.or("height", d.height)?,
            join_server: o.or("join_server", d.join_server)?,
            icon: o.or("icon", d.icon)?,
            group: o.or("group", d.group)?,
        })
    }
}

impl ToJson for InstanceConfig {
    fn to_json(&self) -> Value {
        json::object([
            ("name", self.name.to_json()),
            ("game_version", self.game_version.to_json()),
            ("loader", self.loader.to_json()),
            ("java_path", self.java_path.to_json()),
            ("min_memory_mb", self.min_memory_mb.to_json()),
            ("max_memory_mb", self.max_memory_mb.to_json()),
            ("jvm_args", self.jvm_args.to_json()),
            ("width", self.width.to_json()),
            ("height", self.height.to_json()),
            ("join_server", self.join_server.to_json()),
            ("icon", self.icon.to_json()),
            ("group", self.group.to_json()),
        ])
    }
}

#[derive(Clone, Debug)]
pub struct Instance {
    /// Folder name under instances/.
    pub id: String,
    pub cfg: InstanceConfig,
}

impl Instance {
    pub fn dir(&self) -> PathBuf {
        paths::instances().join(&self.id)
    }
    pub fn game_dir(&self) -> PathBuf {
        self.dir().join("minecraft")
    }
    pub fn mods_dir(&self) -> PathBuf {
        self.game_dir().join("mods")
    }
    pub fn natives_dir(&self) -> PathBuf {
        self.dir().join("natives")
    }
    /// Output of the last launch with this account. One file per account so parallel runs don't clash.
    pub fn launch_log(&self, account: &str) -> PathBuf {
        self.dir()
            .join(format!("launcher-{}.log", util::sanitize_name(account)))
    }
    fn config_path(&self) -> PathBuf {
        self.dir().join("instance.json")
    }

    pub fn save(&self) -> Result<()> {
        util::write_json(&self.config_path(), &self.cfg)
    }

    pub fn load_all() -> Vec<Instance> {
        Self::load_all_checked().0
    }

    /// All instances, plus a message for each folder whose instance.json can't be read.
    pub fn load_all_checked() -> (Vec<Instance>, Vec<String>) {
        let Ok(rd) = std::fs::read_dir(paths::instances()) else {
            return (Vec::new(), Vec::new());
        };
        let mut problems = Vec::new();
        let mut list: Vec<Instance> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let id = e.file_name().to_string_lossy().to_string();
                let file = e.path().join("instance.json");
                if !file.exists() {
                    return None;
                }
                match util::read_json::<InstanceConfig>(&file) {
                    Ok(mut cfg) => {
                        if cfg.name.trim().is_empty() {
                            cfg.name = id.clone();
                        }
                        Some(Instance { id, cfg })
                    }
                    Err(e) => {
                        problems.push(format!("Instance folder \"{id}\" was skipped: {e:#}"));
                        None
                    }
                }
            })
            .collect();
        list.sort_by(|a, b| util::natural_cmp(&a.cfg.name, &b.cfg.name));
        (list, problems)
    }

    fn unique_id(name: &str) -> String {
        let base = util::sanitize_name(name);
        let mut id = base.clone();
        let mut n = 2;
        while paths::instances().join(&id).exists() {
            id = format!("{base} ({n})");
            n += 1;
        }
        id
    }

    pub fn create(cfg: InstanceConfig) -> Result<Instance> {
        if cfg.name.trim().is_empty() {
            bail!("Instance name is empty");
        }
        let inst = Instance {
            id: Self::unique_id(&cfg.name),
            cfg,
        };
        std::fs::create_dir_all(inst.mods_dir())?;
        inst.save()?;
        Ok(inst)
    }

    /// Copies the instance under a new name, with only the chosen parts of the game folder.
    /// A failed copy is removed again so no half-copied instance is left behind.
    pub fn duplicate(&self, name: &str, parts: &CopyParts) -> Result<Instance> {
        let mut cfg = self.cfg.clone();
        cfg.name = name.trim().to_string();
        let copy = Instance {
            id: Self::unique_id(&cfg.name),
            cfg,
        };
        let result = (|| {
            std::fs::create_dir_all(copy.mods_dir())?;
            let Ok(entries) = std::fs::read_dir(self.game_dir()) else {
                return copy.save();
            };
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().to_string();
                if !parts.includes(&name) {
                    continue;
                }
                let to = copy.game_dir().join(&name);
                if entry.file_type()?.is_dir() {
                    util::copy_dir(&entry.path(), &to)?;
                } else {
                    std::fs::copy(entry.path(), &to)?;
                }
            }
            copy.save()
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(copy.dir());
            return Err(e.context("Copying the instance failed (disk full or a file in use?)"));
        }
        Ok(copy)
    }

    pub fn delete(&self) -> Result<()> {
        Ok(std::fs::remove_dir_all(self.dir())?)
    }

    /// Finds an instance by folder id or display name (case-insensitive), for `--launch`.
    pub fn find(query: &str) -> Option<Instance> {
        let all = Self::load_all();
        let q = query.to_lowercase();
        all.iter()
            .find(|i| i.id == query)
            .or_else(|| all.iter().find(|i| i.cfg.name.to_lowercase() == q))
            .cloned()
    }
}

/// Which parts of the game folder a copy takes, by top-level file or folder name.
#[derive(Clone, Debug)]
pub struct CopyParts {
    pub worlds: bool,
    pub mods: bool,
    pub configs: bool,
    pub resource_packs: bool,
    pub shader_packs: bool,
    pub options: bool,
    pub screenshots: bool,
    pub logs: bool,
    pub other: bool,
}

impl Default for CopyParts {
    fn default() -> Self {
        Self {
            worlds: true,
            mods: true,
            configs: true,
            resource_packs: true,
            shader_packs: true,
            options: true,
            screenshots: false,
            logs: false,
            other: true,
        }
    }
}

impl CopyParts {
    /// The switches with their labels, for the Copy dialog.
    pub fn fields(&mut self) -> [(&'static str, &mut bool); 9] {
        [
            ("Worlds (saves)", &mut self.worlds),
            ("Mods", &mut self.mods),
            ("Mod configs (config)", &mut self.configs),
            ("Resource packs", &mut self.resource_packs),
            ("Shader packs", &mut self.shader_packs),
            ("Options, keybinds and server list", &mut self.options),
            ("Screenshots", &mut self.screenshots),
            ("Logs and crash reports", &mut self.logs),
            ("Everything else", &mut self.other),
        ]
    }

    pub fn includes(&self, top_level: &str) -> bool {
        match top_level.to_ascii_lowercase().as_str() {
            "saves" => self.worlds,
            "mods" => self.mods,
            "config" | "defaultconfigs" => self.configs,
            "resourcepacks" => self.resource_packs,
            "shaderpacks" => self.shader_packs,
            "options.txt" | "optionsof.txt" | "optionsshaders.txt" | "servers.dat"
            | "servers.dat_old" => self.options,
            "screenshots" => self.screenshots,
            "logs" | "crash-reports" => self.logs,
            _ => self.other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// instance.json keeps its layout, reads back the same, and settings it lacks take their default.
    #[test]
    fn instance_file_round_trip() {
        let cfg = InstanceConfig {
            name: "Pack".into(),
            game_version: "1.21.4".into(),
            loader: Loader::Fabric { version: "0.16.10".into() },
            java_path: Some(PathBuf::from(r"C:\java\bin\javaw.exe")),
            max_memory_mb: Some(6144),
            jvm_args: "-XX:+UseZGC".into(),
            group: Some("Mods".into()),
            ..Default::default()
        };
        let text = json::pretty(&cfg.to_json());
        assert_eq!(
            text,
            r#"{
  "name": "Pack",
  "game_version": "1.21.4",
  "loader": {
    "type": "fabric",
    "version": "0.16.10"
  },
  "java_path": "C:\\java\\bin\\javaw.exe",
  "min_memory_mb": null,
  "max_memory_mb": 6144,
  "jvm_args": "-XX:+UseZGC",
  "width": null,
  "height": null,
  "join_server": "",
  "icon": "grass",
  "group": "Mods"
}"#
        );
        assert_eq!(json::from_str::<InstanceConfig>(&text).unwrap(), cfg);
        let sparse: InstanceConfig = json::from_str(r#"{"name":"Old","game_version":"1.8.9","unknown":1}"#).unwrap();
        assert_eq!(sparse, InstanceConfig { name: "Old".into(), game_version: "1.8.9".into(), ..Default::default() });
        assert_eq!(json::from_str::<InstanceConfig>(r#"{"loader":{"type":"vanilla"}}"#).unwrap().loader, Loader::Vanilla);
        assert!(json::from_str::<InstanceConfig>(r#"{"loader":{"type":"forge"}}"#).is_err());
        assert!(json::from_str::<InstanceConfig>(r#"{"loader":{"type":"fabric"}}"#).is_err(), "Fabric without a version");
        assert!(json::from_str::<InstanceConfig>(r#"{"name":null}"#).is_err(), "null isn't a name");
        assert!(json::from_str::<InstanceConfig>(r#"{"max_memory_mb":"4096"}"#).is_err());
    }

    #[test]
    fn copy_parts() {
        let mut p = CopyParts::default();
        assert!(p.includes("saves") && p.includes("options.txt") && p.includes("journeymap"));
        assert!(!p.includes("logs") && !p.includes("screenshots"));
        p.worlds = false;
        p.other = false;
        assert!(!p.includes("Saves") && !p.includes("journeymap") && p.includes("mods"));
    }
}
