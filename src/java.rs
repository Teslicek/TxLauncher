//! Java detection, and downloads of the runtimes Mojang publishes for each game version.

use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::json::{FromJson, Value};
use crate::{net, paths};

const RUNTIMES_URL: &str = "https://piston-meta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

#[derive(Clone, Debug, PartialEq)]
pub struct JavaInstall {
    pub path: PathBuf,
    pub version: String,
    pub major: u32,
    pub arch: String,
    pub managed: bool,
}

/// The executable to launch the game with. javaw on Windows so no console window appears.
pub fn exe_in_home(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("bin").join("javaw.exe")
    } else {
        home.join("bin").join("java")
    }
}

fn probe_exe(launch_exe: &Path) -> PathBuf {
    // javaw has no console attached; java.exe next to it is more reliable for reading -version output.
    if cfg!(windows) {
        let java = launch_exe.with_file_name("java.exe");
        if java.exists() {
            return java;
        }
    }
    launch_exe.to_path_buf()
}

pub fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

pub fn parse_major(version: &str) -> u32 {
    let mut parts = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    match parts.next().and_then(|p| p.parse().ok()) {
        Some(1) => parts.next().and_then(|p| p.parse().ok()).unwrap_or(1),
        Some(n) => n,
        None => 0,
    }
}

pub fn probe(exe: &Path) -> Option<JavaInstall> {
    let mut cmd = std::process::Command::new(probe_exe(exe));
    cmd.args(["-XshowSettings:properties", "-version"]);
    // Options in the environment are for the game; a wrong one mustn't make Java look broken.
    cmd.env_remove("JDK_JAVA_OPTIONS").env_remove("JAVA_TOOL_OPTIONS");
    no_window(&mut cmd);
    let out = crate::util::output_with_timeout(cmd, std::time::Duration::from_secs(10))?;
    let text = String::from_utf8_lossy(&out.stderr);
    let prop = |key: &str| {
        text.lines().find_map(|l| {
            l.trim()
                .strip_prefix(key)
                .and_then(|r| r.trim_start().strip_prefix('='))
                .map(|v| v.trim().to_string())
        })
    };
    let version = prop("java.version")?;
    Some(JavaInstall {
        path: exe.to_path_buf(),
        major: parse_major(&version),
        version,
        arch: prop("os.arch").unwrap_or_default(),
        managed: exe.starts_with(paths::java()),
    })
}

fn candidates() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = Vec::new();
    let mut add_children = |dir: PathBuf, depth: usize| {
        let mut stack = vec![(dir, 0)];
        while let Some((d, level)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_dir() {
                    continue;
                }
                if exe_in_home(&p).exists() {
                    homes.push(p);
                } else if level + 1 < depth {
                    stack.push((p, level + 1));
                }
            }
        }
    };

    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
            if let Some(pf) = std::env::var_os(var) {
                for vendor in [
                    "Java",
                    "Eclipse Adoptium",
                    "Eclipse Foundation",
                    "AdoptOpenJDK",
                    "Zulu",
                    "Microsoft",
                    "BellSoft",
                    "Amazon Corretto",
                    "Semeru",
                    "GraalVM",
                ] {
                    add_children(PathBuf::from(&pf).join(vendor), 1);
                }
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let appdata = PathBuf::from(appdata);
            add_children(appdata.join(".minecraft").join("runtime"), 4);
            add_children(appdata.join("PrismLauncher").join("java"), 2);
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            add_children(
                PathBuf::from(local)
                    .join("Packages")
                    .join("Microsoft.4297127D64EC6_8wekyb3d8bbwe")
                    .join("LocalCache")
                    .join("Local")
                    .join("runtime"),
                4,
            );
        }
    } else {
        add_children(PathBuf::from("/usr/lib/jvm"), 1);
        add_children(PathBuf::from("/usr/lib64/jvm"), 1);
        add_children(PathBuf::from("/opt"), 2);
    }
    add_children(paths::java(), 1);
    #[cfg(windows)]
    homes.extend(registry::java_homes());

    let mut exes: Vec<PathBuf> = homes.iter().map(|h| exe_in_home(h)).collect();
    if let Some(jh) = std::env::var_os("JAVA_HOME") {
        exes.push(exe_in_home(Path::new(&jh)));
    }
    if let Some(path) = std::env::var_os("PATH") {
        let name = if cfg!(windows) { "javaw.exe" } else { "java" };
        for dir in std::env::split_paths(&path) {
            exes.push(dir.join(name));
        }
    }
    let mut seen = HashSet::new();
    exes.into_iter()
        .filter(|p| p.exists())
        .filter(|p| seen.insert(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())))
        .collect()
}

/// Java installs recorded in the Windows registry. Installers from Oracle, Adoptium, Azul and
/// Microsoft register their home folder there, which finds installs in non-standard folders.
#[cfg(windows)]
mod registry {
    use crate::registry::{Key, open};
    use std::path::PathBuf;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };

    /// Vendor keys under SOFTWARE, and the value holding the install folder.
    const VENDORS: &[(&str, &str)] = &[
        (r"SOFTWARE\JavaSoft\JDK", "JavaHome"),
        (r"SOFTWARE\JavaSoft\JRE", "JavaHome"),
        (r"SOFTWARE\JavaSoft\Java Development Kit", "JavaHome"),
        (r"SOFTWARE\JavaSoft\Java Runtime Environment", "JavaHome"),
        (r"SOFTWARE\Eclipse Adoptium\JDK", "Path"),
        (r"SOFTWARE\Eclipse Adoptium\JRE", "Path"),
        (r"SOFTWARE\Eclipse Foundation\JDK", "Path"),
        (r"SOFTWARE\AdoptOpenJDK\JDK", "Path"),
        (r"SOFTWARE\AdoptOpenJDK\JRE", "Path"),
        (r"SOFTWARE\Microsoft\JDK", "Path"),
        (r"SOFTWARE\Azul Systems\Zulu", "InstallationPath"),
        (r"SOFTWARE\BellSoft\Liberica", "InstallationPath"),
    ];

    /// Looks for `value` on the key and on its children up to two levels down
    /// (e.g. `Eclipse Adoptium\JDK\21.0.5.11\hotspot\MSI\Path`).
    fn collect(key: &Key, value: &str, depth: u32, out: &mut Vec<PathBuf>) {
        if let Some(path) = key.string_value(value).filter(|p| !p.trim().is_empty()) {
            out.push(PathBuf::from(path.trim()));
        }
        if depth == 0 {
            return;
        }
        for name in key.subkeys() {
            let Some(child) = key.open_child(&name) else {
                continue;
            };
            collect(&child, value, depth - 1, out);
        }
    }

    pub fn java_homes() -> Vec<PathBuf> {
        let mut homes = Vec::new();
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            // Both registry views: 32-bit installers write to WOW6432Node.
            for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
                for (path, value) in VENDORS {
                    if let Some(key) = open(root, path, view) {
                        collect(&key, value, 3, &mut homes);
                    }
                }
            }
        }
        homes
    }
}

pub fn scan() -> Vec<JavaInstall> {
    let exes = candidates();
    // Probe all candidates at once; each probe waits on its own `java -version` process.
    let mut list: Vec<JavaInstall> = std::thread::scope(|s| {
        let probes: Vec<_> = exes.iter().map(|exe| s.spawn(|| probe(exe))).collect();
        probes
            .into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    });
    list.sort_by(|a, b| b.major.cmp(&a.major).then(a.path.cmp(&b.path)));
    list
}

// ---- Mojang runtimes ----

type RuntimeIndex = HashMap<String, HashMap<String, Vec<RuntimeEntry>>>;

struct RuntimeEntry {
    manifest: ManifestRef,
    version: RuntimeVersion,
}

impl FromJson for RuntimeEntry {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            manifest: o.field("manifest")?,
            version: o.field("version")?,
        })
    }
}

struct ManifestRef {
    url: String,
}

impl FromJson for ManifestRef {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { url: value.object()?.field("url")? })
    }
}

struct RuntimeVersion {
    name: String,
}

impl FromJson for RuntimeVersion {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { name: value.object()?.field("name")? })
    }
}

struct RuntimeManifest {
    files: BTreeMap<String, RuntimeFile>,
}

impl FromJson for RuntimeManifest {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { files: value.object()?.field("files")? })
    }
}

struct RuntimeFile {
    /// "type" in the file: file, directory or link.
    kind: String,
    executable: bool,
    downloads: Option<RuntimeDownloads>,
    target: Option<String>,
}

impl FromJson for RuntimeFile {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            kind: o.field("type")?,
            executable: o.or_default("executable")?,
            downloads: o.optional("downloads")?,
            target: o.optional("target")?,
        })
    }
}

struct RuntimeDownloads {
    raw: RawDownload,
}

impl FromJson for RuntimeDownloads {
    fn from_json(value: &Value) -> Result<Self> {
        Ok(Self { raw: value.object()?.field("raw")? })
    }
}

struct RawDownload {
    url: String,
    sha1: String,
    size: u64,
}

impl FromJson for RawDownload {
    fn from_json(value: &Value) -> Result<Self> {
        let o = value.object()?;
        Ok(Self {
            url: o.field("url")?,
            sha1: o.field("sha1")?,
            size: o.field("size")?,
        })
    }
}

fn platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "windows-x64",
        ("windows", "aarch64") => "windows-arm64",
        ("windows", _) => "windows-x86",
        ("macos", "aarch64") => "mac-os-arm64",
        ("macos", _) => "mac-os",
        (_, "x86") => "linux-i386",
        _ => "linux",
    }
}

pub fn runtime_home(component: &str) -> PathBuf {
    paths::java().join(component)
}

/// Default component when an old version JSON has no `javaVersion`.
pub fn component_for(major: u32) -> &'static str {
    match major {
        0..=8 => "jre-legacy",
        9..=16 => "java-runtime-alpha",
        17 => "java-runtime-gamma",
        _ => "java-runtime-delta",
    }
}

/// Returns the runtime's executable, downloading it first if it isn't installed.
pub fn ensure_runtime(component: &str, progress: &net::Progress, verify: bool) -> Result<PathBuf> {
    let home = runtime_home(component);
    let exe = exe_in_home(&home);
    let marker = home.join(".complete");
    if !verify && marker.exists() && exe.exists() {
        return Ok(exe);
    }
    progress.stage(format!("Downloading Java ({component})"));
    let index: RuntimeIndex =
        net::get_json_cached(RUNTIMES_URL, &paths::cache().join("java-runtimes.json"))?;
    let entry = index
        .get(platform_key())
        .and_then(|p| p.get(component))
        .and_then(|v| v.first())
        .with_context(|| format!("Mojang has no {component} runtime for {}", platform_key()))?;
    let manifest: RuntimeManifest = net::get_json(&entry.manifest.url)?;

    let mut downloads = Vec::new();
    let mut executables = Vec::new();
    for (rel, f) in &manifest.files {
        let path = home.join(rel);
        match f.kind.as_str() {
            "directory" => std::fs::create_dir_all(&path)?,
            "file" => {
                let raw = &f
                    .downloads
                    .as_ref()
                    .context("runtime file without download")?
                    .raw;
                downloads.push(net::Dl::new(
                    &raw.url,
                    path.clone(),
                    Some(raw.sha1.clone()),
                    Some(raw.size),
                ));
                if f.executable {
                    executables.push(path);
                }
            }
            "link" => {
                #[cfg(unix)]
                if let Some(target) = &f.target {
                    let _ = std::fs::remove_file(&path);
                    if let Some(p) = path.parent() {
                        std::fs::create_dir_all(p)?;
                    }
                    let _ = std::os::unix::fs::symlink(target, &path);
                }
                #[cfg(not(unix))]
                let _ = &f.target;
            }
            _ => {}
        }
    }
    net::download_many(downloads, progress, verify)?;
    #[cfg(unix)]
    for p in executables {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    drop(executables);

    if !exe.exists() {
        bail!(
            "runtime {component} downloaded but {} is missing",
            exe.display()
        );
    }
    std::fs::write(&marker, &entry.version.name)?;
    Ok(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mojang's runtime list and a runtime's file list, cut down.
    #[test]
    fn reads_runtime_lists() {
        let index: RuntimeIndex = crate::json::from_str(
            r#"{"gamecore":{},"windows-x64":{"java-runtime-delta":[{"availability":{"group":1,"progress":100},
                "manifest":{"sha1":"ab","size":1,"url":"https://piston-meta.mojang.com/x/manifest.json"},
                "version":{"name":"21.0.7","released":"2025-04-15T00:00:00+00:00"}}],"jre-legacy":[]}}"#,
        )
        .unwrap();
        let entry = &index["windows-x64"]["java-runtime-delta"][0];
        assert_eq!((entry.manifest.url.as_str(), entry.version.name.as_str()), ("https://piston-meta.mojang.com/x/manifest.json", "21.0.7"));
        assert!(index["windows-x64"]["jre-legacy"].is_empty());
        let manifest: RuntimeManifest = crate::json::from_str(
            r#"{"files":{"bin":{"type":"directory"},
                "bin/java.exe":{"type":"file","executable":true,"downloads":{"lzma":{"sha1":"l","size":1,"url":"u"},"raw":{"sha1":"cd","size":42,"url":"https://x/java.exe"}}},
                "legal/LICENSE":{"type":"link","target":"../LICENSE"}}}"#,
        )
        .unwrap();
        assert_eq!(manifest.files.len(), 3);
        let exe = &manifest.files["bin/java.exe"];
        let raw = &exe.downloads.as_ref().unwrap().raw;
        assert_eq!((exe.kind.as_str(), exe.executable, raw.url.as_str(), raw.sha1.as_str(), raw.size), ("file", true, "https://x/java.exe", "cd", 42));
        let dir = &manifest.files["bin"];
        assert!(dir.kind == "directory" && !dir.executable && dir.downloads.is_none() && dir.target.is_none());
        assert_eq!(manifest.files["legal/LICENSE"].target.as_deref(), Some("../LICENSE"));
        assert!(crate::json::from_str::<RuntimeManifest>(r#"{"files":{"a":{"executable":true}}}"#).is_err(), "a file without a type");
    }

    #[test]
    fn majors() {
        assert_eq!(parse_major("1.8.0_392"), 8);
        assert_eq!(parse_major("17.0.9"), 17);
        assert_eq!(parse_major("21"), 21);
        assert_eq!(parse_major("25-ea"), 25);
    }
}
