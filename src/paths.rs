use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const APP_NAME: &str = "TxLauncher";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Data root. Order: LAUNCHER_HOME env var, `portable.txt` next to the exe, then %APPDATA%\TxLauncher.
pub fn root() -> &'static Path {
    ROOT.get_or_init(|| {
        if let Some(p) = std::env::var_os("LAUNCHER_HOME") {
            return PathBuf::from(p);
        }
        if let Some(dir) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(Path::to_path_buf))
            && dir.join("portable.txt").exists()
        {
            return dir;
        }
        directories::BaseDirs::new()
            .map(|b| b.data_dir().join(APP_NAME))
            .unwrap_or_else(|| PathBuf::from(APP_NAME))
    })
}

pub fn instances() -> PathBuf {
    root().join("instances")
}
pub fn libraries() -> PathBuf {
    root().join("libraries")
}
pub fn assets() -> PathBuf {
    root().join("assets")
}
pub fn versions() -> PathBuf {
    root().join("versions")
}
pub fn java() -> PathBuf {
    root().join("java")
}
pub fn icons() -> PathBuf {
    root().join("icons")
}
pub fn cache() -> PathBuf {
    root().join("cache")
}
pub fn config_file() -> PathBuf {
    root().join("config.json")
}
pub fn accounts_file() -> PathBuf {
    root().join("accounts.json")
}
