//! Resolves a version, downloads what's missing, and starts the game.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::{HashMap, VecDeque};
use std::io::Write as _;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::accounts::Account;
use crate::config::Config;
use crate::instance::{Instance, Loader};
use crate::mojang::{self, Argument, AssetIndex, Features, StringOrVec, VersionJson};
use crate::{fabric, java, net, paths, util, validate};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Launcher,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub text: String,
    pub level: Level,
}

const MAX_LOG_LINES: usize = 50_000;

/// In-memory log of one launch, shared between the reader tasks and the UI.
#[derive(Default)]
pub struct LogBuffer {
    pub lines: Mutex<VecDeque<LogLine>>,
    file: Mutex<Option<std::io::BufWriter<std::fs::File>>>,
    /// Bumped on every push so the UI knows the log changed.
    pub version: AtomicU64,
    /// Lines dropped from the front once the buffer is full; `dropped + index` is a stable line number.
    pub dropped: AtomicU64,
    /// Called after new lines arrive (the UI uses it to schedule a redraw).
    notify: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl LogBuffer {
    pub fn with_file(path: &Path) -> Self {
        let buf = Self::default();
        *buf.file.lock().unwrap() = std::fs::File::create(path)
            .ok()
            .map(|f| std::io::BufWriter::with_capacity(32 * 1024, f));
        buf
    }

    pub fn on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        let _ = self.notify.set(Box::new(f));
    }

    pub fn push(&self, text: impl Into<String>, level: Level) {
        let text = text.into();
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{text}");
        }
        {
            let mut lines = self.lines.lock().unwrap();
            if lines.len() >= MAX_LOG_LINES {
                lines.pop_front();
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            lines.push_back(LogLine { text, level });
        }
        self.version.fetch_add(1, Ordering::Relaxed);
        if let Some(f) = self.notify.get() {
            f();
        }
    }

    pub fn launcher(&self, text: impl Into<String>) {
        self.push(text, Level::Launcher);
    }

    /// Writes buffered output to disk; called when the game exits.
    pub fn flush(&self) {
        if let Some(f) = self.file.lock().unwrap().as_mut() {
            let _ = f.flush();
        }
    }
}

pub fn classify(line: &str, previous: Level) -> Level {
    // Only the prefix holds the level; cut on a char boundary so non-ASCII chat can't panic.
    let end = line.char_indices().nth(120).map_or(line.len(), |(i, _)| i);
    let head = &line[..end];
    if head.contains("/ERROR]")
        || head.contains("[ERROR]")
        || head.contains("/FATAL]")
        || line.starts_with("Exception")
    {
        Level::Error
    } else if head.contains("/WARN]") || head.contains("[WARN]") {
        Level::Warn
    } else if previous != Level::Launcher && !line.is_empty() && !line.starts_with('[') {
        // Lines without a "[time] [thread/LEVEL]" prefix continue the previous entry (stack traces).
        previous
    } else {
        Level::Info
    }
}

pub struct Prepared {
    pub java: PathBuf,
    pub args: Vec<String>,
    pub game_dir: PathBuf,
    /// Arguments with the access token blanked, for the log.
    pub display: String,
}

pub fn resolve_version(inst: &Instance, refresh: bool) -> Result<VersionJson> {
    match &inst.cfg.loader {
        Loader::Vanilla => mojang::vanilla_version(&inst.cfg.game_version, refresh),
        Loader::Fabric { version } => fabric::version(&inst.cfg.game_version, version, refresh),
    }
}

/// Downloads everything the instance needs and builds the command line.
/// `verify` re-hashes existing files and re-fetches version JSONs (the "Repair" button).
pub fn prepare(
    inst: &Instance,
    account: &Account,
    cfg: &Config,
    progress: &net::Progress,
    log: &LogBuffer,
    verify: bool,
) -> Result<Prepared> {
    // Each run gets its own natives folder so a second copy of the instance can start while the
    // first one still has its DLLs loaded.
    let run_tag = format!("{}-{}", account.name, util::unix_millis());

    // Settings the user typed are checked before anything is downloaded.
    let min = inst.cfg.min_memory_mb.unwrap_or(cfg.min_memory_mb);
    let max = inst.cfg.max_memory_mb.unwrap_or(cfg.max_memory_mb);
    if let Some(warning) =
        validate::memory(min, max, validate::total_memory_mb()).map_err(anyhow::Error::msg)?
    {
        log.push(format!("Warning: {warning}"), Level::Warn);
    }
    let global_args =
        validate::jvm_args(&cfg.jvm_args).map_err(|e| anyhow!("Global JVM arguments: {e}"))?;
    let instance_args = validate::jvm_args(&inst.cfg.jvm_args)
        .map_err(|e| anyhow!("Instance JVM arguments: {e}"))?;
    validate::server_address(&inst.cfg.join_server).map_err(|e| anyhow!("Join server: {e}"))?;

    progress.stage("Resolving version");
    let version = resolve_version(inst, verify).with_context(|| {
        format!(
            "Couldn't load Minecraft {} ({})",
            inst.cfg.game_version,
            inst.cfg.loader.label()
        )
    })?;
    let required_java = version.java_version.as_ref().map_or(8, |j| j.major_version);
    let jar_id = version.jar.clone().unwrap_or_else(|| version.id.clone());

    // Java first: the runtime download can run alongside nothing else, so do it before game files.
    let java = match &inst.cfg.java_path {
        Some(p) => {
            if !p.exists() {
                bail!(
                    "The Java set for this instance doesn't exist: {}. Pick another one or set Java to Automatic.",
                    p.display()
                );
            }
            let info = java::probe(p).ok_or_else(|| {
                anyhow!("{} doesn't run as Java. Pick a java/javaw executable or set Java to Automatic.", p.display())
            })?;
            if info.major < required_java {
                bail!(
                    "Minecraft {} needs Java {required_java} or newer, but the selected Java is {}. Set Java to Automatic or pick a newer one.",
                    inst.cfg.game_version,
                    info.version
                );
            }
            if matches!(info.arch.as_str(), "x86" | "i386" | "i686") && max > 1400 {
                bail!(
                    "The selected Java is 32-bit and can't use more than about 1400 MiB. Lower the maximum memory or pick a 64-bit Java."
                );
            }
            p.clone()
        }
        None => {
            let component = version
                .java_version
                .as_ref()
                .and_then(|j| j.component.clone())
                .unwrap_or_else(|| {
                    java::component_for(
                        version.java_version.as_ref().map_or(8, |j| j.major_version),
                    )
                    .to_string()
                });
            java::ensure_runtime(&component, progress, verify)
                .with_context(|| format!("Couldn't get Java {required_java} ({component})"))?
        }
    };

    // Libraries, natives and the client jar.
    let mut downloads = Vec::new();
    let mut classpath = Vec::new();
    let mut natives = Vec::new();
    for lib in version.libraries.iter().filter(|l| l.allowed()) {
        if let Some(a) = lib.artifact() {
            classpath.push(a.path.clone());
            downloads.push(a.dl());
        }
        if let Some(n) = lib.native() {
            natives.push((
                n.path.clone(),
                lib.extract.clone().unwrap_or_default().exclude,
            ));
            downloads.push(n.dl());
        }
    }
    let client_jar = paths::versions()
        .join(&jar_id)
        .join(format!("{jar_id}.jar"));
    let client = version
        .downloads
        .as_ref()
        .and_then(|d| d.client.as_ref())
        .context("version has no client download")?;
    downloads.push(net::Dl::new(
        &client.url,
        client_jar.clone(),
        client.sha1.clone(),
        client.size,
    ));
    classpath.push(client_jar);

    // Log4j config (also carries Mojang's Log4Shell fix for old versions).
    let mut log_arg = None;
    if let Some(lc) = version.logging.as_ref().and_then(|l| l.client.as_ref()) {
        let path = paths::assets().join("log_configs").join(&lc.file.id);
        downloads.push(net::Dl::new(
            &lc.file.url,
            path.clone(),
            Some(lc.file.sha1.clone()),
            Some(lc.file.size),
        ));
        log_arg = Some((lc.argument.clone(), path));
    }

    progress.stage("Downloading libraries");
    net::download_many(downloads, progress, verify)?;

    // Assets.
    let asset_ref = version
        .asset_index
        .as_ref()
        .context("version has no asset index")?;
    let index_path = paths::assets()
        .join("indexes")
        .join(format!("{}.json", asset_ref.id));
    net::download_many(
        vec![net::Dl::new(
            &asset_ref.url,
            index_path.clone(),
            Some(asset_ref.sha1.clone()),
            Some(asset_ref.size),
        )],
        progress,
        verify,
    )?;
    let index: AssetIndex = util::read_json(&index_path)?;
    let objects = paths::assets().join("objects");
    progress.stage("Downloading assets");
    let asset_dls = index
        .objects
        .values()
        .map(|o| {
            net::Dl::new(
                format!("{}{}", mojang::RESOURCES_URL, o.rel_path()),
                objects.join(o.rel_path()),
                Some(o.hash.clone()),
                Some(o.size),
            )
        })
        .collect();
    net::download_many(asset_dls, progress, verify)?;

    progress.stage("Preparing");
    let game_dir = inst.game_dir();
    std::fs::create_dir_all(&game_dir)?;
    let game_assets = legacy_assets(&index, &asset_ref.id, &game_dir)?;

    let natives_dir = inst.natives_dir().join(util::sanitize_name(&run_tag));
    clean_old_natives(&inst.natives_dir());
    extract_natives(&natives, &natives_dir)?;

    let log_config = log_arg.and_then(|(arg, path)| {
        plain_log_config(&path).map(|p| arg.replace("${path}", &p.to_string_lossy()))
    });

    // Argument substitution.
    let sep = util::classpath_separator();
    let cp = classpath
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join(sep);
    let (width, height) = (inst.cfg.width, inst.cfg.height);
    let features = Features {
        custom_resolution: width.is_some() && height.is_some(),
    };
    let token = account.access_token().to_string();
    let vars: HashMap<&str, String> = HashMap::from([
        ("auth_player_name", account.name.clone()),
        ("version_name", version.id.clone()),
        ("game_directory", game_dir.to_string_lossy().into()),
        ("assets_root", paths::assets().to_string_lossy().into()),
        ("game_assets", game_assets.to_string_lossy().into()),
        ("assets_index_name", asset_ref.id.clone()),
        ("auth_uuid", account.uuid.clone()),
        ("auth_access_token", token.clone()),
        ("auth_session", format!("token:{token}:{}", account.uuid)),
        ("auth_xuid", "0".into()),
        ("clientid", "0".into()),
        ("user_type", account.user_type().into()),
        ("user_properties", "{}".into()),
        (
            "version_type",
            version.kind.clone().unwrap_or_else(|| "release".into()),
        ),
        ("natives_directory", natives_dir.to_string_lossy().into()),
        ("launcher_name", paths::APP_NAME.into()),
        ("launcher_version", paths::APP_VERSION.into()),
        ("classpath", cp),
        ("classpath_separator", sep.into()),
        (
            "library_directory",
            paths::libraries().to_string_lossy().into(),
        ),
        ("resolution_width", width.unwrap_or(854).to_string()),
        ("resolution_height", height.unwrap_or(480).to_string()),
    ]);
    let subst = |s: &str| -> String {
        let mut out = s.to_string();
        while let Some(start) = out.find("${") {
            let Some(len) = out[start..].find('}') else {
                break;
            };
            let key = &out[start + 2..start + len];
            let val = vars.get(key).cloned().unwrap_or_default();
            out.replace_range(start..start + len + 1, &val);
            if val.contains("${") {
                break;
            }
        }
        out
    };
    let expand = |list: &[Argument], out: &mut Vec<String>| {
        for a in list {
            match a {
                Argument::Plain(s) => out.push(subst(s)),
                Argument::Ruled { rules, value } if mojang::rules_allow(rules, &features) => {
                    match value {
                        StringOrVec::One(s) => out.push(subst(s)),
                        StringOrVec::Many(v) => out.extend(v.iter().map(|s| subst(s))),
                    }
                }
                Argument::Ruled { .. } => {}
            }
        }
    };

    let mut args = vec![format!("-Xms{min}M"), format!("-Xmx{max}M")];
    args.extend(global_args);
    args.extend(instance_args);
    match &log_config {
        Some(a) => args.push(a.clone()),
        None => args.push("-Dlog4j2.formatMsgNoLookups=true".into()),
    }

    let mut game_args = Vec::new();
    match &version.arguments {
        Some(a) if !a.jvm.is_empty() => {
            expand(&a.jvm, &mut args);
            expand(&a.game, &mut game_args);
        }
        other => {
            args.push(subst("-Djava.library.path=${natives_directory}"));
            args.push("-cp".into());
            args.push(subst("${classpath}"));
            if let Some(a) = other {
                expand(&a.game, &mut game_args);
            }
        }
    }
    if let Some(legacy) = &version.minecraft_arguments {
        game_args.extend(legacy.split_whitespace().map(subst));
        if features.custom_resolution {
            game_args.extend([
                "--width".into(),
                width.unwrap().to_string(),
                "--height".into(),
                height.unwrap().to_string(),
            ]);
        }
    }
    let server = inst.cfg.join_server.trim();
    if !server.is_empty() {
        let quick_play = version.arguments.as_ref().is_some_and(|a| {
            a.game.iter().any(|g| matches!(g, Argument::Ruled { value: StringOrVec::Many(v), .. } if v.iter().any(|s| s == "--quickPlayMultiplayer")))
        });
        if quick_play {
            game_args.extend(["--quickPlayMultiplayer".into(), server.to_string()]);
        } else {
            let (host, port) = validate::split_server(server);
            let port = if port.is_empty() { "25565" } else { port };
            game_args.extend([
                "--server".into(),
                host.to_string(),
                "--port".into(),
                port.to_string(),
            ]);
        }
    }

    args.push(version.main_class.clone());
    args.extend(game_args);

    let display = args
        .iter()
        .map(|a| {
            if !token.is_empty() && token != "0" && a.contains(&token) {
                a.replace(&token, "<token>")
            } else {
                a.clone()
            }
        })
        .map(|a| {
            if a.len() > 300 {
                format!("{}... ({} chars)", &a[..120], a.len())
            } else {
                a
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    log.launcher(format!("Java: {}", java.display()));
    Ok(Prepared {
        java,
        args,
        game_dir,
        display,
    })
}

/// Pre-1.7 asset layouts expect real file names instead of hashed objects.
fn legacy_assets(index: &AssetIndex, id: &str, game_dir: &Path) -> Result<PathBuf> {
    let target = if index.map_to_resources {
        game_dir.join("resources")
    } else if index.is_virtual {
        paths::assets().join("virtual").join(id)
    } else {
        return Ok(paths::assets());
    };
    let objects = paths::assets().join("objects");
    for (name, obj) in &index.objects {
        let dest = target.join(name);
        if dest
            .metadata()
            .map(|m| m.len() == obj.size)
            .unwrap_or(false)
        {
            continue;
        }
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(objects.join(obj.rel_path()), &dest)?;
    }
    Ok(target)
}

/// Removes natives folders of earlier runs. Folders still in use by a running game fail to
/// delete on Windows and are simply left for next time.
fn clean_old_natives(root: &Path) {
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn extract_natives(natives: &[(PathBuf, Vec<String>)], dir: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    for (jar, exclude) in natives {
        let mut zip = crate::zipread::Zip::open(jar)?;
        for i in 0..zip.entries.len() {
            let entry = &zip.entries[i];
            let name = &entry.name;
            if entry.is_dir()
                || name.starts_with("META-INF")
                || exclude.iter().any(|e| name.starts_with(e.as_str()))
            {
                continue;
            }
            let Some(rel) = entry.safe_path() else {
                continue;
            };
            let out = dir.join(rel);
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            let mut file = std::io::BufWriter::new(std::fs::File::create(&out)?);
            zip.extract(i, &mut file, 512 << 20)
                .with_context(|| format!("extracting {}", jar.display()))?;
            std::io::Write::flush(&mut file)?;
        }
    }
    Ok(())
}

/// Mojang's configs print XML events to stdout. Swap the console layout for the file
/// appender's plain pattern so the log view is readable. Returns None if the layout is unexpected.
fn plain_log_config(path: &Path) -> Option<PathBuf> {
    let xml = std::fs::read_to_string(path).ok()?;
    let start = xml.find("<PatternLayout")?;
    let end = start + xml[start..].find("/>")? + 2;
    let pattern = &xml[start..end];
    let mut replaced = false;
    let mut out = xml.clone();
    for tag in [
        "<XMLLayout />",
        "<XMLLayout/>",
        "<LegacyXMLLayout />",
        "<LegacyXMLLayout/>",
    ] {
        if out.contains(tag) {
            out = out.replace(tag, pattern);
            replaced = true;
        }
    }
    if !replaced {
        return None;
    }
    let plain = path.with_extension("plain.xml");
    std::fs::write(&plain, out).ok()?;
    Some(plain)
}

/// Starts the game, streams its output into `log`, and resolves when it exits.
pub fn run(prepared: Prepared, log: Arc<LogBuffer>, on_start: impl FnOnce(u32)) -> Result<Exit> {
    log.launcher(format!(
        "Command: {} {}",
        prepared.java.display(),
        prepared.display
    ));
    let mut cmd = std::process::Command::new(&prepared.java);
    cmd.args(&prepared.args)
        .current_dir(&prepared.game_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    java::no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {}", prepared.java.display()))?;
    on_start(child.id());

    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    // Last lines of output, used to explain an early exit.
    let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
    let (tail1, tail2) = (tail.clone(), tail.clone());
    let l1 = log.clone();
    let t1 = std::thread::spawn(move || {
        let mut prev = Level::Info;
        for line in lines_lossy(out) {
            prev = classify(&line, prev);
            push_tail(&tail1, &line);
            l1.push(line, prev);
        }
    });
    let l2 = log.clone();
    let t2 = std::thread::spawn(move || {
        let mut prev = Level::Warn;
        for line in lines_lossy(err) {
            let lvl = classify(&line, prev);
            prev = if lvl == Level::Info { Level::Warn } else { lvl };
            push_tail(&tail2, &line);
            l2.push(line, prev);
        }
    });
    let status = child.wait()?;
    let _ = t1.join();
    let _ = t2.join();
    let code = status.code().unwrap_or(-1);
    log.launcher(format!("Game exited with code {code}"));
    log.flush();
    let diagnosis = if code != 0 {
        let lines: Vec<String> = tail.lock().unwrap().iter().cloned().collect();
        validate::diagnose(&lines)
    } else {
        None
    };
    if let Some(d) = &diagnosis {
        log.push(d.clone(), Level::Error);
    }
    Ok(Exit { code, diagnosis })
}

pub struct Exit {
    pub code: i32,
    /// Plain-language reason when the output shows why the game stopped.
    pub diagnosis: Option<String>,
}

/// Lines of a pipe until it closes. Invalid UTF-8 (a mod printing in the system code page)
/// is replaced instead of ending the log.
fn lines_lossy(pipe: impl std::io::Read) -> impl Iterator<Item = String> {
    let mut reader = BufReader::new(pipe);
    let mut buf = Vec::new();
    std::iter::from_fn(move || {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => None,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                Some(line.trim_end_matches(['\n', '\r']).to_string())
            }
        }
    })
}

fn push_tail(tail: &Mutex<VecDeque<String>>, line: &str) {
    let mut t = tail.lock().unwrap();
    if t.len() >= 400 {
        t.pop_front();
    }
    t.push_back(line.to_string());
}

/// Starts the game with output going straight to `log_file`, for when the launcher exits right away.
pub fn spawn_detached(prepared: Prepared, log_file: &Path) -> Result<std::process::Child> {
    let out = std::fs::File::create(log_file)?;
    let err = out.try_clone()?;
    let mut cmd = std::process::Command::new(&prepared.java);
    cmd.args(&prepared.args)
        .current_dir(&prepared.game_dir)
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn()
        .with_context(|| format!("starting {}", prepared.java.display()))
}

pub fn kill(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(
            classify("[12:00:00] [Render thread/WARN]: x", Level::Info),
            Level::Warn
        );
        assert_eq!(
            classify("[12:00:00] [main/ERROR]: boom", Level::Info),
            Level::Error
        );
        assert_eq!(
            classify("\tat net.minecraft.Foo", Level::Error),
            Level::Error
        );
        assert_eq!(
            classify("[12:00:00] [main/INFO]: hi", Level::Error),
            Level::Info
        );
    }

    #[test]
    fn log_config() {
        let dir = std::env::temp_dir().join("rl-logcfg-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("client-1.12.xml");
        std::fs::write(
            &p,
            r#"<Configuration><Appenders><Console name="SysOut" target="SYSTEM_OUT"><XMLLayout /></Console>
<RollingRandomAccessFile name="File"><PatternLayout pattern="[%d{HH:mm:ss}] [%t/%level]: %msg{nolookups}%n" /></RollingRandomAccessFile></Appenders></Configuration>"#,
        )
        .unwrap();
        let out = std::fs::read_to_string(plain_log_config(&p).unwrap()).unwrap();
        assert!(!out.contains("XMLLayout"));
        assert_eq!(out.matches("PatternLayout").count(), 2);
    }
}
