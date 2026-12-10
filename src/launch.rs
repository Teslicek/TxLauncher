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
    /// Arguments as the log shows them; they hold the token placeholder, never the token.
    pub display: String,
    /// Sent to the game through standard input, so it is never in the command line.
    token: String,
    /// Set when this start records the startup cache, which is built once the game has closed.
    recording: Option<CacheBuild>,
}

/// Stands in for the access token in the command line; `txlauncher.TokenHandoff` swaps the real
/// token in, read from standard input, before it starts the game.
const TOKEN_PLACEHOLDER: &str = "TXLAUNCHER-ACCESS-TOKEN";
const TOKEN_HANDOFF_CLASS: &str = "txlauncher.TokenHandoff";
/// Built from java/txlauncher/TokenHandoff.java with `javac --release 8`, so every game version's Java
/// runs it. A jar, not a folder: Java's startup cache refuses non-empty folders on the class path and
/// then exits with code 1 when the game closes.
const TOKEN_HANDOFF_JAR: &[u8] = include_bytes!("../assets/TokenHandoff.jar");

/// Writes the token handoff jar where the game's class path can reach it and returns its path.
fn write_token_handoff() -> Result<PathBuf> {
    let jar = paths::libraries().join("txlauncher").join("token-handoff.jar");
    if std::fs::read(&jar).ok().as_deref() != Some(TOKEN_HANDOFF_JAR) {
        std::fs::create_dir_all(jar.parent().expect("the handoff jar has a parent folder"))
            .with_context(|| format!("creating the folder for {}", jar.display()))?;
        std::fs::write(&jar, TOKEN_HANDOFF_JAR).with_context(|| format!("writing {}", jar.display()))?;
    }
    Ok(jar)
}

/// Starts the game and sends it the access token through standard input.
fn start_game(mut cmd: std::process::Command, prepared: &Prepared) -> Result<std::process::Child> {
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {}", prepared.java.display()))?;
    let mut stdin = child.stdin.take().expect("the game's standard input is piped");
    stdin
        .write_all(format!("{}\n", prepared.token).as_bytes())
        .context("sending the access token to the game")?;
    Ok(child)
}

impl Prepared {
    /// The command, as the log shows it.
    pub fn command_line(&self) -> String {
        format!("Command: {} {}", log_argument(&self.java.to_string_lossy()), self.display)
    }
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
    let mut steps = Steps::start();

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
    steps.done("version");
    let required_java = version.java_version.as_ref().map_or(8, |j| j.major_version);
    let jar_id = version.jar.clone().unwrap_or_else(|| version.id.clone());

    // Java first: the runtime download can run alongside nothing else, so do it before game files.
    // The instance's own Java, else the launcher's, else Mojang's runtime for the version.
    let (java, java_major) = match inst.cfg.java_path.as_ref().or(cfg.java_path.as_ref()) {
        Some(p) => {
            if !p.exists() {
                bail!(
                    "The selected Java doesn't exist: {}. Pick another one in the instance's or the launcher's Java settings.",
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
            (p.clone(), info.major)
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
            // Mojang's runtime for a version is the Java it asks for.
            let exe = java::ensure_runtime(&component, progress, verify)
                .with_context(|| format!("Couldn't get Java {required_java} ({component})"))?;
            (exe, required_java)
        }
    };

    steps.done("java");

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
    let client_index = classpath.len();
    classpath.push(client_jar.clone());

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
    if let Some(sha1) = &client.sha1 {
        match unpacked_jar(&client_jar, sha1) {
            Ok(unpacked) => classpath[client_index] = unpacked,
            Err(e) => log.push(format!("Using the packed Minecraft jar: {e:#}"), Level::Warn),
        }
    }
    steps.done("libraries");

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
    steps.done("assets");

    progress.stage("Preparing");
    let game_dir = inst.game_dir();
    std::fs::create_dir_all(&game_dir)?;
    let game_assets = legacy_assets(&index, &asset_ref.id, &game_dir)?;

    let natives_dir = inst.natives_dir().join(util::sanitize_name(&run_tag));
    clean_old_natives(&inst.natives_dir());
    extract_natives(&natives, &natives_dir)?;
    steps.done("natives");

    let log_config = log_arg.and_then(|(arg, path)| {
        plain_log_config(&path).map(|p| arg.replace("${path}", &p.to_string_lossy()))
    });

    // Argument substitution.
    let sep = util::classpath_separator();
    let handoff = write_token_handoff()?;
    let cp = classpath
        .iter()
        .chain(std::iter::once(&handoff))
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
        ("auth_access_token", TOKEN_PLACEHOLDER.into()),
        ("auth_session", format!("token:{TOKEN_PLACEHOLDER}:{}", account.uuid)),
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
    // Before the user's arguments, so theirs win.
    if java_major >= 12 {
        args.extend(RETURN_UNUSED_HEAP.iter().map(|a| a.to_string()));
    }
    if java_major >= 17 {
        args.push(NO_BASE64_INTRINSICS.into());
    }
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
    drop_labels(&mut args, &mut game_args);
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

    let mut recording = None;
    let aot = match java_major >= 25 {
        true => cache_name(&java, &args, &natives_dir)
            .and_then(|name| startup_cache(&paths::cache().join("aot"), &name, &util::sanitize_name(&run_tag)))
            .map(Some),
        false => Ok(None),
    };
    match aot {
        Ok(Some(Aot::Use(cache))) => {
            args.push(format!("-XX:AOTCache={}", cache.display()));
            log.launcher("Startup cache: used");
        }
        Ok(Some(Aot::Build { config, cache })) => {
            progress.stage("Building the startup cache");
            let build = CacheBuild { java: java.clone(), jvm_args: args.clone(), config, cache };
            match build.run() {
                Ok(took) => {
                    args.push(format!("-XX:AOTCache={}", build.cache.display()));
                    match took {
                        Some(t) => log.launcher(format!("Startup cache: built from an earlier start's recording in {:.1} s, and used", t.as_secs_f64())),
                        None => log.launcher("Startup cache: used"),
                    }
                }
                Err(e) => log.push(format!("Startup cache not built: {e:#}"), Level::Warn),
            }
        }
        Ok(Some(Aot::Record { config, cache })) => {
            let build = CacheBuild { java: java.clone(), jvm_args: args.clone(), config, cache };
            args.push("-XX:AOTMode=record".into());
            args.push(format!("-XX:AOTConfiguration={}", build.config.display()));
            log.launcher("Startup cache: recording this start; the cache is built from it after the game closes, and later starts are faster");
            recording = Some(build);
        }
        Ok(Some(Aot::Busy)) => log.launcher("Startup cache: not used; an earlier start's cache is still being made"),
        Ok(None) => log.launcher(format!("Startup cache: not used, it needs Java 25 or newer (this is Java {java_major})")),
        Err(e) => log.push(format!("Startup cache not used: {e:#}"), Level::Warn),
    }

    args.push(TOKEN_HANDOFF_CLASS.into());
    args.push(version.main_class.clone());
    args.extend(game_args);

    if !token.is_empty() && token != "0" && args.iter().any(|a| a.contains(&token)) {
        bail!("The access token ended up in the game's command line; the game was not started");
    }

    let display = args
        .iter()
        .map(|a| log_argument(a))
        .collect::<Vec<_>>()
        .join(" ");
    steps.done("arguments");
    log.launcher(format!("Java: {}", java.display()));
    log.launcher(steps.summary());
    Ok(Prepared {
        java,
        args,
        game_dir,
        display,
        token,
        recording,
    })
}

/// JVM arguments from version files that only label the launch or target other hardware.
/// HeapDumpPath: Mojang puts "minecraft.exe" in the command line so Intel's graphics driver
/// recognises the game; heap dumps are never written there.
const DROPPED_JVM_ARGS: [&str; 3] = [
    "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance",
    "-Dminecraft.launcher.brand=",
    "-Dminecraft.launcher.version=",
];

/// Game arguments (each followed by its value) that the official launcher fills for telemetry,
/// Xbox and its own labels; this launcher only ever had placeholders for them.
const DROPPED_GAME_ARGS: [&str; 3] = ["--clientId", "--xuid", "--versionType"];

/// Leaves out the arguments above, so the command holds only what the game uses.
fn drop_labels(jvm: &mut Vec<String>, game: &mut Vec<String>) {
    jvm.retain(|a| !DROPPED_JVM_ARGS.iter().any(|d| a.starts_with(d)));
    let mut kept = Vec::with_capacity(game.len());
    let mut args = std::mem::take(game).into_iter();
    while let Some(a) = args.next() {
        if DROPPED_GAME_ARGS.contains(&a.as_str()) {
            args.next();
            continue;
        }
        kept.push(a);
    }
    *game = kept;
}

/// An argument as the log shows it: quoted when it has a space, so the line reads as the
/// separate arguments Java got, and cut short past 300 characters (the class path).
fn log_argument(arg: &str) -> String {
    let count = arg.chars().count();
    let (text, note) = if count > 300 {
        (arg.chars().take(120).collect(), format!("... ({count} chars)"))
    } else {
        (arg.to_string(), String::new())
    };
    if arg.contains(' ') || arg.is_empty() {
        format!("\"{text}\"{note}")
    } else {
        format!("{text}{note}")
    }
}

enum Aot {
    Use(PathBuf),
    /// A recording an earlier start left, taken by this start to build the cache from first.
    Build { config: PathBuf, cache: PathBuf },
    /// This start records into `config`; the cache is built from it after the game closes.
    Record { config: PathBuf, cache: PathBuf },
    /// An earlier start's recording is still being written, or its cache built.
    Busy,
}

/// The startup cache's name. Java 25+ can save what a start loaded, linked and found hot in an AOT
/// cache, and reuse it (measured on 26.3 with 73 mods, with `unpacked_jar`: 6.8 s to the title
/// screen, 5.2 s). Java only uses a cache made by the same Java build, with the same class path (the
/// Minecraft version and loader) and the JVM options that shape it (`cache_key_arg`), so it is named
/// by those alone: instances with the same version and loader share it, and like downloaded
/// libraries it is kept, so going back to an earlier Java or setting finds its cache again. Mods
/// aren't on the class path, so they don't count.
fn cache_name(java: &Path, jvm_args: &[String], natives_dir: &Path) -> Result<String> {
    let meta = std::fs::metadata(java).with_context(|| format!("reading {}", java.display()))?;
    let modified = meta.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_secs();
    // The natives folder is new for every run, so it isn't part of the name.
    let natives = natives_dir.to_string_lossy();
    let mut key = format!("{}\n{}\n{modified}", java.display(), meta.len());
    for a in jvm_args.iter().filter(|a| !a.contains(natives.as_ref())).filter_map(|a| cache_key_arg(a)) {
        key.push('\n');
        key.push_str(&a);
    }
    Ok(util::hex(&crate::hash::sha1(key.as_bytes()))[..16].to_string())
}

/// What this start does with the startup cache `name` in `dir`. A start without one records, and
/// once its game has closed the launcher builds the cache from that in a Java of its own
/// (`CacheBuild`). Java can build it in the game's process as it closes (`-XX:AOTCacheOutput`),
/// but on 26.3 that kept the process open 19 s after the game stopped, and Minecraft writes a crash
/// report and exits with code -8 when its process is still open 15 s after the game stopped. Loading
/// 26.3's 11,383 classes, recording took 3.7 s as Java closed, and building took 3.5 s.
///
/// A recording whose game closed after the launcher did, or that a shortcut started, is built by
/// the next start. Copies started together each record; once one became the cache, the rest are
/// removed.
fn startup_cache(dir: &Path, name: &str, run: &str) -> Result<Aot> {
    let cache = dir.join(format!("{name}.aot"));
    // A build's output is open until it is done; one that isn't was left by a launcher that closed.
    let building = leftovers(dir, name, ".aot.part")
        .iter()
        .filter(|p| std::fs::remove_file(p).is_err())
        .count()
        > 0;
    let recorded = leftovers(dir, name, ".aotconf");
    if cache.exists() {
        for config in recorded {
            let _ = std::fs::remove_file(config);
        }
        return Ok(Aot::Use(cache));
    }
    if building {
        return Ok(Aot::Busy);
    }
    let config = dir.join(format!("{name}.{run}.aotconf"));
    // Java writes a recording as its game closes, and it can't be renamed before it is complete.
    if recorded.iter().any(|r| std::fs::rename(r, &config).is_ok()) {
        return Ok(Aot::Build { config, cache });
    }
    if !recorded.is_empty() {
        return Ok(Aot::Busy);
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(Aot::Record { config, cache })
}

/// Files of the startup cache `name` ending in `ending`, left by earlier starts.
fn leftovers(dir: &Path, name: &str, ending: &str) -> Vec<PathBuf> {
    let prefix = format!("{name}.");
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|f| f.to_str())
                        .is_some_and(|f| f.starts_with(&prefix) && f.ends_with(ending))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Builds the startup cache from a start's recording (`startup_cache`).
struct CacheBuild {
    java: PathBuf,
    /// The recording start's JVM options, which the cache is made for.
    jvm_args: Vec<String>,
    config: PathBuf,
    cache: PathBuf,
}

impl CacheBuild {
    /// Builds the cache in a Java of its own and returns how long that took, or None when another
    /// start built it first.
    fn run(&self) -> Result<Option<std::time::Duration>> {
        if self.cache.exists() {
            let _ = std::fs::remove_file(&self.config);
            return Ok(None);
        }
        if !self.config.is_file() {
            bail!("there is no recording to build it from, as the game didn't close normally");
        }
        let started = std::time::Instant::now();
        // Renamed once complete, so no start uses a cache half written.
        let part = self.config.with_extension("aot.part");
        let mut cmd = std::process::Command::new(&self.java);
        cmd.args(&self.jvm_args)
            .arg("-XX:AOTMode=create")
            .arg(format!("-XX:AOTConfiguration={}", self.config.display()))
            .arg(format!("-XX:AOTCache={}", part.display()));
        java::no_window(&mut cmd);
        let output = cmd.output().with_context(|| format!("starting {}", self.java.display()));
        let _ = std::fs::remove_file(&self.config);
        let output = output?;
        if !output.status.success() {
            let _ = std::fs::remove_file(&part);
            bail!(
                "Java exited with code {}:\n{}{}",
                output.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        if let Err(e) = std::fs::rename(&part, &self.cache) {
            let _ = std::fs::remove_file(&part);
            // Another start's build of the same cache finished first, and a game has it open.
            if !self.cache.exists() {
                return Err(e).with_context(|| format!("saving {}", self.cache.display()));
            }
        }
        Ok(Some(started.elapsed()))
    }
}

/// What a JVM option adds to the startup cache's name. Tested on Java 27: a cache made with 4 GB
/// was used with 2 or 8 GB, other memory tuning and other -D properties, and refused with a
/// different garbage collector, a heap of 32 GB or more (objects are laid out differently) or
/// different module options. So memory counts only as over or under 32 GB, the others that
/// didn't matter are left out, and anything else is kept.
fn cache_key_arg(arg: &str) -> Option<String> {
    if arg.starts_with("-Xms") || arg.starts_with("-XX:G1PeriodicGCInterval=") || arg.contains("HeapFreeRatio=") {
        return None;
    }
    if let Some(max) = arg.strip_prefix("-Xmx") {
        return match heap_bytes(max) {
            Some(bytes) if bytes < 32 << 30 => None,
            Some(_) => Some("heap of 32 GB or more".into()),
            None => Some(arg.to_string()),
        };
    }
    if arg.starts_with("-D") && !arg.starts_with("-Djdk.module.") {
        return None;
    }
    Some(arg.to_string())
}

/// A -Xmx size (4096M, 4g, 1073741824) in bytes.
fn heap_bytes(size: &str) -> Option<u64> {
    let (digits, unit) = match size.char_indices().last()? {
        (i, c) if c.is_ascii_alphabetic() => (&size[..i], c.to_ascii_lowercase()),
        _ => (size, 'b'),
    };
    let shift = match unit {
        'b' => 0,
        'k' => 10,
        'm' => 20,
        'g' => 30,
        't' => 40,
        _ => return None,
    };
    digits.parse::<u64>().ok()?.checked_mul(1 << shift)
}

/// An uncompressed, unsigned copy of the Minecraft jar, made once per jar (by its SHA-1). The
/// game reads about 11,000 classes from it at startup: unpacking each cost ~0.3 s of a 7 s start.
/// Mojang signs the jar, so Java also checked every class against a SHA-384 digest in a 5 MB
/// manifest, and recording the startup cache (`startup_cache`) took 26 s over the signed jar.
/// Nothing needs the signature, so the copy keeps only the manifest's main section.
fn unpacked_jar(jar: &Path, sha1: &str) -> Result<PathBuf> {
    let dir = paths::cache().join("unpacked-jars");
    let path = dir.join(format!("{sha1}.unsigned.jar"));
    if path.exists() {
        return Ok(path);
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    // Another launch may be writing the same copy: each writes its own file, the rename is atomic.
    let tmp = dir.join(format!("{sha1}.{}.part", std::process::id()));
    let made = crate::zipread::stored_copy(jar, &tmp, unsigned).and_then(|()| Ok(std::fs::rename(&tmp, &path)?));
    if made.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    made.with_context(|| format!("unpacking {}", jar.display()))?;
    Ok(path)
}

/// Leaves a jar's signature out: the signature files, and the per-file digests after the
/// manifest's main section.
fn unsigned(name: &str, data: Vec<u8>) -> Option<Vec<u8>> {
    let upper = name.to_ascii_uppercase();
    if let Some(file) = upper.strip_prefix("META-INF/")
        && !file.contains('/')
    {
        if [".SF", ".RSA", ".DSA", ".EC"].iter().any(|ext| file.ends_with(ext)) {
            return None;
        }
        if file == "MANIFEST.MF" {
            let text = String::from_utf8_lossy(&data);
            let main = text.split("\r\n\r\n").next().unwrap_or("").split("\n\n").next().unwrap_or("");
            return Some(format!("{}\r\n\r\n", main.trim_end()).into_bytes());
        }
    }
    Some(data)
}

/// G1 grows the heap fast while the game loads and keeps it: at the title screen 1.5 GB of heap
/// held about 250 MB of live data. These make it hand unused heap back to Windows (measured on
/// 26.3 with 73 mods: 2.6 GB private memory down to 1.55 GB, startup time unchanged). The first
/// needs Java 12.
const RETURN_UNUSED_HEAP: [&str; 3] = [
    "-XX:G1PeriodicGCInterval=10000",
    "-XX:MinHeapFreeRatio=10",
    "-XX:MaxHeapFreeRatio=30",
];

/// Turns off Java's CPU-specific Base64 code: its AVX-512 version (Ryzen 7000 and 9000) mis-decodes
/// input, a security hole (hosting advisory of 2026-11-18). Java 17 and newer have that code; the
/// flag is safe to drop once every Java in use is patched.
const NO_BASE64_INTRINSICS: &str = "-XX:-UseBASE64Intrinsics";

/// How long each step of `prepare` took, for the log.
struct Steps {
    started: std::time::Instant,
    last: std::time::Instant,
    done: Vec<(&'static str, std::time::Duration)>,
}

impl Steps {
    fn start() -> Self {
        let now = std::time::Instant::now();
        Self { started: now, last: now, done: Vec::new() }
    }

    fn done(&mut self, step: &'static str) {
        let now = std::time::Instant::now();
        self.done.push((step, now - self.last));
        self.last = now;
    }

    /// "Prepared in 412 ms (version 3 ms, java 150 ms, ...)".
    fn summary(&self) -> String {
        let parts: Vec<String> = self
            .done
            .iter()
            .map(|(step, d)| format!("{step} {} ms", d.as_millis()))
            .collect();
        format!("Prepared in {} ms ({})", self.started.elapsed().as_millis(), parts.join(", "))
    }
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
/// delete on Windows and are simply left for next time. A game started moments ago may not have
/// loaded its DLLs yet, so recent folders are left alone too: a second copy launched right after
/// the first would otherwise pull the natives out from under it.
fn clean_old_natives(root: &Path) {
    const KEEP_RECENT: std::time::Duration = std::time::Duration::from_secs(10 * 60);
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let recent = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < KEEP_RECENT));
            if !recent {
                let _ = std::fs::remove_dir_all(e.path());
            }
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

/// The game process without its output wiring. The OBS Vulkan layer is registered as an
/// implicit layer and would otherwise sit in every present call.
fn game_command(prepared: &Prepared) -> std::process::Command {
    let mut cmd = std::process::Command::new(&prepared.java);
    cmd.args(&prepared.args)
        .current_dir(&prepared.game_dir)
        .stdin(std::process::Stdio::piped())
        .env("DISABLE_VULKAN_OBS_CAPTURE", "1");
    cmd
}

/// Starts the game, streams its output into `log`, and resolves when it exits.
pub fn run(prepared: Prepared, log: Arc<LogBuffer>, on_start: impl FnOnce(u32)) -> Result<Exit> {
    log.launcher(prepared.command_line());
    let mut cmd = game_command(&prepared);
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    java::no_window(&mut cmd);
    let mut child = start_game(cmd, &prepared)?;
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
    if let Some(build) = &prepared.recording {
        match build.run() {
            Ok(Some(took)) => log.launcher(format!("Startup cache: built in {:.1} s; later starts use it", took.as_secs_f64())),
            Ok(None) => log.launcher("Startup cache: another start already built it"),
            Err(e) => log.push(format!("Startup cache not built: {e:#}"), Level::Warn),
        }
    }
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

/// Starts the game with its output added to `log_file`, for when the launcher exits right away.
pub fn spawn_detached(prepared: Prepared, log_file: &Path) -> Result<std::process::Child> {
    let out = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(log_file)
        .with_context(|| format!("opening {}", log_file.display()))?;
    let err = out.try_clone()?;
    let mut cmd = game_command(&prepared);
    cmd.stdout(out).stderr(err);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    start_game(cmd, &prepared)
}

pub fn kill(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new(util::system32().join("taskkill.exe"))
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
    fn cache_name_ignores_what_java_ignores() {
        for same in ["-Xms512M", "-Xmx4096M", "-Xmx8g", "-XX:G1PeriodicGCInterval=10000", "-XX:MaxHeapFreeRatio=30", "-Dlog4j.configurationFile=x.xml"] {
            assert_eq!(cache_key_arg(same), None, "{same}");
        }
        assert_eq!(cache_key_arg("-Xmx40G").as_deref(), Some("heap of 32 GB or more"));
        assert_eq!(cache_key_arg("-Xmx32768m").as_deref(), Some("heap of 32 GB or more"));
        for kept in ["-XX:+UseZGC", "--add-exports", "java.base/jdk.internal.misc=ALL-UNNAMED", "-Djdk.module.showModuleResolution=true", "-Xmxnonsense"] {
            assert_eq!(cache_key_arg(kept).as_deref(), Some(kept));
        }
        assert_eq!(heap_bytes("1073741824"), Some(1 << 30));
        assert_eq!(heap_bytes("4096M"), Some(4096 << 20));
    }

    #[test]
    fn startup_cache_records_builds_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("tx-aot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let name = "0123456789abcdef";
        let file = |f: &str| dir.join(format!("{name}.{f}"));

        match startup_cache(&dir, name, "Steve-1").unwrap() {
            Aot::Record { config, cache } => {
                assert_eq!(config, file("Steve-1.aotconf"));
                assert_eq!(cache, file("aot"));
            }
            _ => panic!("a start without a cache records one"),
        }
        assert!(dir.is_dir(), "the folder is made for Java to record into");

        std::fs::write(file("Steve-1.aotconf"), b"recorded").unwrap();
        let other = dir.join("fedcba9876543210.Alex-9.aotconf");
        std::fs::write(&other, b"another cache's recording").unwrap();
        match startup_cache(&dir, name, "Alex-2").unwrap() {
            Aot::Build { config, cache } => {
                assert_eq!(config, file("Alex-2.aotconf"));
                assert_eq!(std::fs::read(&config).unwrap(), b"recorded");
                assert_eq!(cache, file("aot"));
            }
            _ => panic!("a recording no launcher built is built by the next start"),
        }
        assert!(!file("Steve-1.aotconf").exists());

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_SHARE_READ: u32 = 1;
            let writing = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .share_mode(FILE_SHARE_READ)
                .open(file("Alex-2.aot.part"))
                .unwrap();
            assert!(matches!(startup_cache(&dir, name, "Bob-3").unwrap(), Aot::Busy), "a build still writing is left alone");
            drop(writing);
        }

        std::fs::write(file("aot"), b"cache").unwrap();
        std::fs::write(file("Bob-3.aot.part"), b"left by a launcher that closed").unwrap();
        assert!(matches!(startup_cache(&dir, name, "Bob-4").unwrap(), Aot::Use(p) if p == file("aot")));
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, [format!("{name}.aot"), "fedcba9876543210.Alex-9.aotconf".to_string()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_natives_a_starting_game_needs() {
        let root = std::env::temp_dir().join(format!("tx-natives-{}", std::process::id()));
        let run = root.join("Steve-1");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("lwjgl.dll"), b"x").unwrap();
        clean_old_natives(&root);
        assert!(run.join("lwjgl.dll").is_file(), "a folder made moments ago is still being started");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn drops_label_arguments() {
        let strs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut jvm = strs(&[
            "-Xmx4G",
            "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump",
            "-Dminecraft.launcher.brand=TxLauncher",
            "-XX:StackShadowPages=32",
        ]);
        let mut game = strs(&["--username", "Steve", "--clientId", "0", "--xuid", "0", "--versionType", "release", "--uuid", "u"]);
        drop_labels(&mut jvm, &mut game);
        assert_eq!(jvm, strs(&["-Xmx4G", "-XX:StackShadowPages=32"]));
        assert_eq!(game, strs(&["--username", "Steve", "--uuid", "u"]));
    }

    #[test]
    fn logged_arguments() {
        assert_eq!(log_argument("-Xmx4096M"), "-Xmx4096M");
        assert_eq!(log_argument(r"-Dp=C:\26.3 Mods\x"), r#""-Dp=C:\26.3 Mods\x""#);
        assert_eq!(log_argument(""), "\"\"");
        // Cut by characters, so a long path with accents doesn't split one.
        let long = "č".repeat(400);
        assert_eq!(log_argument(&long), format!("{}... (400 chars)", "č".repeat(120)));
    }

    #[test]
    fn leaves_the_signature_out() {
        let manifest = b"Manifest-Version: 1.0\r\nMain-Class: net.minecraft.client.Main\r\n\r\nName: a.class\r\nSHA-384-Digest: abc\r\n\r\n";
        let kept = unsigned("META-INF/MANIFEST.MF", manifest.to_vec()).unwrap();
        assert_eq!(kept, b"Manifest-Version: 1.0\r\nMain-Class: net.minecraft.client.Main\r\n\r\n");
        assert!(unsigned("META-INF/MOJANGCS.SF", b"x".to_vec()).is_none());
        assert!(unsigned("META-INF/MOJANGCS.RSA", b"x".to_vec()).is_none());
        // Only the jar's own signature: files deeper in META-INF and classes stay.
        assert!(unsigned("META-INF/versions/9/a.SF", b"x".to_vec()).is_some());
        assert_eq!(unsigned("a/B.class", b"cafe".to_vec()).unwrap(), b"cafe");
    }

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
