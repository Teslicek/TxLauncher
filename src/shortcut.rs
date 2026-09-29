//! Shortcuts that start an instance directly (`txlauncher --launch <id> [--account <name>]`).
//! Windows: .lnk files with the instance's icon on the Desktop and/or in the Start menu (from
//! where Windows lets you pin them to the taskbar). Linux: .desktop files.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

use crate::instance::Instance;
use crate::{icon_art, paths, util};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Desktop,
    StartMenu,
}

/// Arguments the shortcut passes to the launcher.
pub fn arguments(inst: &Instance, account: Option<&str>) -> Vec<String> {
    let mut args = vec!["--launch".to_string(), inst.id.clone()];
    if let Some(a) = account {
        args.push("--account".into());
        args.push(a.to_string());
    }
    args
}

/// File name (without extension) of the shortcut.
pub fn link_name(inst: &Instance, account: Option<&str>) -> String {
    let name = match account {
        Some(a) => format!("{} ({a})", inst.cfg.name),
        None => inst.cfg.name.clone(),
    };
    util::sanitize_name(&name)
}

/// Creates the shortcuts and returns where they were written.
pub fn create(inst: &Instance, account: Option<&str>, places: &[Place]) -> Result<Vec<PathBuf>> {
    if places.is_empty() {
        bail!("Choose at least one place for the shortcut.");
    }
    let exe = std::env::current_exe().context("finding the launcher executable")?;
    let dir = paths::icons().join("shortcuts");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    platform::create(inst, account, places, &exe, &dir)
}

#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows shortcut code
/// Quotes one argument for a Windows command line (CommandLineToArgvW rules).
pub fn windows_quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows shortcut code
/// PowerShell script that writes the .lnk files and prints their paths.
pub fn powershell_script(
    inst: &Instance,
    account: Option<&str>,
    places: &[Place],
    exe: &Path,
    icon: &Path,
) -> String {
    let lit = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let args: Vec<String> = arguments(inst, account)
        .iter()
        .map(|a| windows_quote(a))
        .collect();
    let mut script =
        String::from("$ErrorActionPreference='Stop';$sh=New-Object -ComObject WScript.Shell;");
    for place in places {
        let folder = match place {
            Place::Desktop => "[Environment]::GetFolderPath('Desktop')".to_string(),
            Place::StartMenu => format!(
                "(Join-Path ([Environment]::GetFolderPath('Programs')) {})",
                lit(paths::APP_NAME)
            ),
        };
        script.push_str(&format!(
            "$d={folder};New-Item -ItemType Directory -Force -Path $d | Out-Null;$p=Join-Path $d {name};\
             $s=$sh.CreateShortcut($p);$s.TargetPath={exe};$s.Arguments={args};$s.WorkingDirectory={wd};\
             $s.IconLocation={icon};$s.Description={desc};$s.Save();Write-Output $p;",
            name = lit(&format!("{}.lnk", link_name(inst, account))),
            exe = lit(&exe.to_string_lossy()),
            args = lit(&args.join(" ")),
            wd = lit(&exe.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()),
            icon = lit(&format!("{},0", icon.to_string_lossy())),
            desc = lit(&format!("Launch {} with {}", inst.cfg.name, paths::APP_NAME)),
        ));
    }
    script
}

/// Contents of a Linux .desktop entry.
#[cfg_attr(windows, allow(dead_code))] // used by the Linux shortcut code
pub fn desktop_entry(inst: &Instance, account: Option<&str>, exe: &Path, icon: &Path) -> String {
    // Desktop Entry spec: quote each argument and escape ", `, $ and \ inside quotes.
    let quote = |s: &str| {
        let escaped: String = s
            .chars()
            .flat_map(|c| {
                if "\"`$\\".contains(c) {
                    vec!['\\', c]
                } else {
                    vec![c]
                }
            })
            .collect();
        format!("\"{escaped}\"")
    };
    let mut exec = vec![quote(&exe.to_string_lossy())];
    exec.extend(arguments(inst, account).iter().map(|a| quote(a)));
    // In the Exec key a literal % must be doubled.
    let exec = exec.join(" ").replace('%', "%%");
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment=Launch {} with {}\nExec={exec}\nIcon={}\nTerminal=false\nCategories=Game;\n",
        link_name(inst, account),
        inst.cfg.name,
        paths::APP_NAME,
        icon.display()
    )
}

#[cfg(windows)]
mod platform {
    use super::*;

    pub fn create(
        inst: &Instance,
        account: Option<&str>,
        places: &[Place],
        exe: &Path,
        dir: &Path,
    ) -> Result<Vec<PathBuf>> {
        let icon = dir.join(format!("{}.ico", util::sanitize_name(&inst.id)));
        std::fs::write(&icon, icon_art::ico_bytes(&inst.cfg.icon)?)
            .with_context(|| format!("writing {}", icon.display()))?;
        let script = powershell_script(inst, account, places, exe, &icon);
        let mut cmd = std::process::Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ]);
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd
            .output()
            .context("running PowerShell to create the shortcut")?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!(
                "Windows refused to create the shortcut: {}",
                err.lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("unknown error")
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| PathBuf::from(l.trim()))
            .collect())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub fn create(
        inst: &Instance,
        account: Option<&str>,
        places: &[Place],
        exe: &Path,
        dir: &Path,
    ) -> Result<Vec<PathBuf>> {
        let icon = dir.join(format!("{}.png", util::sanitize_name(&inst.id)));
        std::fs::write(
            &icon,
            icon_art::png_bytes(&icon_art::render(&inst.cfg.icon, 256)?)?,
        )?;
        let home = directories::BaseDirs::new().context("no home folder")?;
        let entry = desktop_entry(inst, account, exe, &icon);
        let file = format!(
            "{}-{}.desktop",
            paths::APP_NAME.to_lowercase(),
            link_name(inst, account).replace(' ', "_")
        );
        let mut written = Vec::new();
        for place in places {
            let folder = match place {
                Place::Desktop => directories::UserDirs::new()
                    .and_then(|u| u.desktop_dir().map(Path::to_path_buf))
                    .unwrap_or_else(|| home.home_dir().join("Desktop")),
                Place::StartMenu => home.data_dir().join("applications"),
            };
            std::fs::create_dir_all(&folder)
                .with_context(|| format!("creating {}", folder.display()))?;
            let path = folder.join(&file);
            std::fs::write(&path, &entry).with_context(|| format!("writing {}", path.display()))?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            written.push(path);
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::InstanceConfig;

    fn inst(name: &str) -> Instance {
        Instance {
            id: name.to_string(),
            cfg: InstanceConfig {
                name: name.to_string(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(windows_quote("simple"), "simple");
        assert_eq!(windows_quote("two words"), "\"two words\"");
        assert_eq!(windows_quote("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(
            windows_quote("C:\\dir with space\\"),
            "\"C:\\dir with space\\\\\""
        );
        assert_eq!(windows_quote(""), "\"\"");
    }

    #[test]
    fn script() {
        let i = inst("Tom's PvP (1.8)");
        let s = powershell_script(
            &i,
            Some("Alt User"),
            &[Place::Desktop, Place::StartMenu],
            Path::new("C:\\Tx\\txlauncher.exe"),
            Path::new("C:\\ic.ico"),
        );
        // Single quotes inside PowerShell literals are doubled.
        // The file name is sanitised for Windows; the instance id in the arguments is kept as is.
        assert!(s.contains("'Tom_s PvP (1.8) (Alt User).lnk'"));
        assert!(s.contains("$s.Arguments='--launch \"Tom''s PvP (1.8)\" --account \"Alt User\"'"));
        assert!(s.contains("GetFolderPath('Programs')"));
        assert_eq!(s.matches("$s.Save()").count(), 2);
    }

    #[test]
    fn desktop_file() {
        let i = inst("100% \"fun\"");
        let e = desktop_entry(
            &i,
            None,
            Path::new("/opt/tx/txlauncher"),
            Path::new("/i.png"),
        );
        assert!(e.contains("Exec=\"/opt/tx/txlauncher\" \"--launch\" \"100%% \\\"fun\\\"\""));
    }
}
