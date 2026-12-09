use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::{paths, util};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Azure application (client) ID used for Microsoft login.
    pub msa_client_id: String,
    /// Java for instances that don't pick their own; None uses Mojang's runtime for each version.
    pub java_path: Option<PathBuf>,
    pub min_memory_mb: u32,
    pub max_memory_mb: u32,
    pub jvm_args: String,
    /// Close the launcher window once the game has started.
    pub close_on_launch: bool,
    pub show_snapshots: bool,
    /// Instance groups folded shut in the main window.
    pub collapsed_groups: Vec<String>,
    /// Switch to the instance's log when it is launched, like Prism's console.
    pub show_log_on_launch: bool,
    /// Instance selected last time, selected again on startup.
    pub last_instance: Option<String>,
    /// Column widths of each table (by its id), set by dragging the column borders; the
    /// column that fills the rest isn't stored.
    pub columns: BTreeMap<String, Vec<f32>>,
    /// Prism Launcher's data folder, to share logins with it (see `prism`); None looks in
    /// Prism's usual place.
    pub prism_dir: Option<PathBuf>,
    /// Where the window was when the launcher closed; None opens it at the default size.
    pub window: Option<WindowPlacement>,
}

/// The window's normal (not maximized) position and size in screen pixels, and whether it was
/// maximized.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            msa_client_id: String::new(),
            java_path: None,
            min_memory_mb: 512,
            max_memory_mb: 4096,
            jvm_args: String::new(),
            close_on_launch: false,
            show_snapshots: false,
            collapsed_groups: Vec::new(),
            show_log_on_launch: true,
            last_instance: None,
            columns: BTreeMap::new(),
            prism_dir: None,
            window: None,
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
    /// The saved window placement, read before the window opens. A missing or damaged file gives
    /// None here; the app reports a damaged one when it loads the settings right after.
    pub fn saved_window() -> Option<WindowPlacement> {
        util::read_json::<Config>(&paths::config_file()).ok()?.window
    }
}
