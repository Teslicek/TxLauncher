use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::{paths, util};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Loader {
    Vanilla,
    Fabric { version: String },
}

impl Loader {
    pub fn label(&self) -> String {
        match self {
            Loader::Vanilla => "Vanilla".into(),
            Loader::Fabric { version } => format!("Fabric {version}"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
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
    /// Mods left alone by "Check for updates" (fabric.mod.json id, or file name for other jars).
    pub pinned_mods: Vec<String>,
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
            pinned_mods: Vec::new(),
        }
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
