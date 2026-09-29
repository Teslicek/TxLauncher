use serde::{Deserialize, Serialize};

use crate::{paths, util};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Azure application (client) ID used for Microsoft login.
    pub msa_client_id: String,
    pub min_memory_mb: u32,
    pub max_memory_mb: u32,
    pub jvm_args: String,
    /// Close the launcher window once the game has started.
    pub close_on_launch: bool,
    pub show_snapshots: bool,
    /// Instance groups folded shut in the main window.
    pub collapsed_groups: Vec<String>,
    /// Open the instance's log window when the game starts.
    pub show_log_on_launch: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            msa_client_id: String::new(),
            min_memory_mb: 512,
            max_memory_mb: 4096,
            jvm_args: String::new(),
            close_on_launch: false,
            show_snapshots: false,
            collapsed_groups: Vec::new(),
            show_log_on_launch: false,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        Self::load_checked().0
    }
    /// Like `load`, plus a warning when the file was damaged.
    pub fn load_checked() -> (Self, Option<String>) {
        util::load_or_default(&paths::config_file())
    }
    pub fn save(&self) -> anyhow::Result<()> {
        util::write_json(&paths::config_file(), self)
    }
}
