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
        }
    }
}

impl Config {
    pub fn load() -> Self {
        util::read_json(&paths::config_file()).unwrap_or_default()
    }
    pub fn save(&self) -> anyhow::Result<()> {
        util::write_json(&paths::config_file(), self)
    }
}
