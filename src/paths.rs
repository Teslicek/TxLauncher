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
        data_dir()
            .map(|d| d.join(APP_NAME))
            .unwrap_or_else(|| PathBuf::from(APP_NAME))
    })
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn home_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        env_dir("USERPROFILE")
    } else {
        env_dir("HOME")
    }
}

/// %APPDATA% on Windows, ~/Library/Application Support on macOS, $XDG_DATA_HOME or
/// ~/.local/share elsewhere.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        env_dir("APPDATA")
    } else if cfg!(target_os = "macos") {
        home_dir().map(|h| h.join("Library/Application Support"))
    } else {
        env_dir("XDG_DATA_HOME").or_else(|| home_dir().map(|h| h.join(".local/share")))
    }
}

/// The user's desktop folder on Linux: XDG_DESKTOP_DIR from ~/.config/user-dirs.dirs, else ~/Desktop.
#[cfg(not(windows))]
pub fn desktop_dir() -> Option<PathBuf> {
    let home = home_dir()?;
    let config = env_dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let from_file = std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|text| {
            text.lines().find_map(|l| {
                let value = l.strip_prefix("XDG_DESKTOP_DIR=")?.trim().trim_matches('"');
                Some(PathBuf::from(
                    value.replace("$HOME", &home.to_string_lossy()),
                ))
            })
        });
    Some(from_file.unwrap_or_else(|| home.join("Desktop")))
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
