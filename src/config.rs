use anyhow::Result;
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::json::{self, FromJson, ToJson, Value};
use crate::{paths, util};

/// Settings missing from config.json take their default.
#[derive(Clone, Debug)]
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl FromJson for WindowPlacement {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            x: o.field("x")?,
            y: o.field("y")?,
            width: o.field("width")?,
            height: o.field("height")?,
            maximized: o.field("maximized")?,
        })
    }
}

impl ToJson for WindowPlacement {
    fn to_json(&self) -> Value {
        json::object([
            ("x", self.x.to_json()),
            ("y", self.y.to_json()),
            ("width", self.width.to_json()),
            ("height", self.height.to_json()),
            ("maximized", self.maximized.to_json()),
        ])
    }
}

impl FromJson for Config {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        let d = Config::default();
        Ok(Self {
            msa_client_id: o.or("msa_client_id", d.msa_client_id)?,
            java_path: o.or("java_path", d.java_path)?,
            min_memory_mb: o.or("min_memory_mb", d.min_memory_mb)?,
            max_memory_mb: o.or("max_memory_mb", d.max_memory_mb)?,
            jvm_args: o.or("jvm_args", d.jvm_args)?,
            close_on_launch: o.or("close_on_launch", d.close_on_launch)?,
            show_snapshots: o.or("show_snapshots", d.show_snapshots)?,
            collapsed_groups: o.or("collapsed_groups", d.collapsed_groups)?,
            show_log_on_launch: o.or("show_log_on_launch", d.show_log_on_launch)?,
            last_instance: o.or("last_instance", d.last_instance)?,
            columns: o.or("columns", d.columns)?,
            prism_dir: o.or("prism_dir", d.prism_dir)?,
            window: o.or("window", d.window)?,
        })
    }
}

impl ToJson for Config {
    fn to_json(&self) -> Value {
        json::object([
            ("msa_client_id", self.msa_client_id.to_json()),
            ("java_path", self.java_path.to_json()),
            ("min_memory_mb", self.min_memory_mb.to_json()),
            ("max_memory_mb", self.max_memory_mb.to_json()),
            ("jvm_args", self.jvm_args.to_json()),
            ("close_on_launch", self.close_on_launch.to_json()),
            ("show_snapshots", self.show_snapshots.to_json()),
            ("collapsed_groups", self.collapsed_groups.to_json()),
            ("show_log_on_launch", self.show_log_on_launch.to_json()),
            ("last_instance", self.last_instance.to_json()),
            ("columns", self.columns.to_json()),
            ("prism_dir", self.prism_dir.to_json()),
            ("window", self.window.to_json()),
        ])
    }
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
    pub fn save(&self) -> Result<()> {
        util::write_json(&paths::config_file(), self)
    }
    /// The saved window placement, read before the window opens. A missing or damaged file gives
    /// None here; the app reports a damaged one when it loads the settings right after.
    pub fn saved_window() -> Option<WindowPlacement> {
        util::read_json::<Config>(&paths::config_file()).ok()?.window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// config.json keeps its layout, reads back the same, and settings it lacks take their default.
    #[test]
    fn config_file_round_trip() {
        let config = Config {
            msa_client_id: "id".into(),
            java_path: Some(PathBuf::from(r"C:\jdk\bin\javaw.exe")),
            collapsed_groups: vec!["Old".into()],
            columns: BTreeMap::from([("mods".to_string(), vec![187.5, 200.0, 0.1])]),
            window: Some(WindowPlacement { x: -8, y: 0, width: 1000, height: 650, maximized: true }),
            ..Default::default()
        };
        let text = json::pretty(&config.to_json());
        assert_eq!(
            text,
            r#"{
  "msa_client_id": "id",
  "java_path": "C:\\jdk\\bin\\javaw.exe",
  "min_memory_mb": 512,
  "max_memory_mb": 4096,
  "jvm_args": "",
  "close_on_launch": false,
  "show_snapshots": false,
  "collapsed_groups": [
    "Old"
  ],
  "show_log_on_launch": true,
  "last_instance": null,
  "columns": {
    "mods": [
      187.5,
      200.0,
      0.1
    ]
  },
  "prism_dir": null,
  "window": {
    "x": -8,
    "y": 0,
    "width": 1000,
    "height": 650,
    "maximized": true
  }
}"#
        );
        let back: Config = json::from_str(&text).unwrap();
        assert_eq!(back.to_json(), config.to_json());
        let sparse: Config = json::from_str(r#"{"max_memory_mb":8192,"gone_setting":true}"#).unwrap();
        assert_eq!((sparse.min_memory_mb, sparse.max_memory_mb, sparse.show_log_on_launch), (512, 8192, true));
        assert!(json::from_str::<Config>(r#"{"window":{"x":0,"y":0,"width":1}}"#).is_err(), "half a window placement");
        assert!(json::from_str::<Config>(r#"{"min_memory_mb":-1}"#).is_err());
        assert!(json::from_str::<Config>("[]").is_err());
    }
}
