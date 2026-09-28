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

#[derive(Serialize, Deserialize, Clone, Debug)]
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
    pub last_played: Option<i64>,
    pub play_time_secs: u64,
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
            last_played: None,
            play_time_secs: 0,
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
    pub fn launch_log(&self) -> PathBuf {
        self.dir().join("launcher.log")
    }
    fn config_path(&self) -> PathBuf {
        self.dir().join("instance.json")
    }

    pub fn save(&self) -> Result<()> {
        util::write_json(&self.config_path(), &self.cfg)
    }

    pub fn load_all() -> Vec<Instance> {
        let Ok(rd) = std::fs::read_dir(paths::instances()) else {
            return Vec::new();
        };
        let mut list: Vec<Instance> = rd
            .flatten()
            .filter_map(|e| {
                let id = e.file_name().to_string_lossy().to_string();
                let cfg = util::read_json(&e.path().join("instance.json")).ok()?;
                Some(Instance { id, cfg })
            })
            .collect();
        list.sort_by(|a, b| {
            b.cfg
                .last_played
                .cmp(&a.cfg.last_played)
                .then_with(|| a.cfg.name.to_lowercase().cmp(&b.cfg.name.to_lowercase()))
        });
        list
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

    pub fn duplicate(&self) -> Result<Instance> {
        let mut cfg = self.cfg.clone();
        cfg.name = format!("{} (copy)", cfg.name);
        cfg.play_time_secs = 0;
        cfg.last_played = None;
        let copy = Instance {
            id: Self::unique_id(&cfg.name),
            cfg,
        };
        util::copy_dir(&self.game_dir(), &copy.game_dir())?;
        copy.save()?;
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
