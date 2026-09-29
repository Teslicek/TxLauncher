//! Single-window UI styled after Prism Launcher's Dark theme: toolbar on top, instances listed on
//! the left, and the selected instance's pages (or the settings) filling the rest of the window.

mod browse;
mod dialogs;
mod edit;
mod files;
mod icons;
mod settings;
mod theme;

use egui::{self, Color32, RichText};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use crate::accounts::{self, Account, AccountStore, DeviceCode};
use crate::config::Config;
use crate::fabric::LoaderInfo;
use crate::instance::{Instance, InstanceConfig};
use crate::java::JavaInstall;
use crate::launch::{self, LogBuffer};
use crate::modrinth::{SearchResponse, Version};
use crate::mods::{Icon, ModEntry};
use crate::mojang::VersionManifest;
use crate::net::Progress;

pub use edit::EditPage;
pub use settings::SettingsPage;

type Res<T> = Result<T, String>;

fn err_str(e: anyhow::Error) -> String {
    crate::net::describe(&e)
}

pub enum Msg {
    Manifest(Res<VersionManifest>),
    FabricLoaders {
        game: String,
        result: Res<Vec<LoaderInfo>>,
    },
    JavaScan(Vec<JavaInstall>),
    JavaChecked {
        inst: String,
        path: std::path::PathBuf,
        result: Option<JavaInstall>,
    },
    JavaInstalled(Res<()>),
    DeviceCode(Res<DeviceCode>),
    Login(Res<Account>),
    AccountRefreshed(Account),
    Search {
        generation: u64,
        result: Res<SearchResponse>,
    },
    ModList {
        inst: String,
        mods: Vec<ModEntry>,
    },
    ModsInstalled {
        inst: String,
        result: Res<Vec<String>>,
    },
    RemoteIcon {
        url: String,
        icon: Option<Icon>,
    },
    Versions {
        project: String,
        result: Res<Vec<Version>>,
    },
    DepNames {
        project: String,
        names: Vec<(String, String)>,
    },
    Categories(Res<Vec<String>>),
    PackList {
        inst: String,
        kind: crate::packs::Kind,
        entries: Vec<crate::packs::Entry>,
    },
    FilesAdded {
        inst: String,
        added: Vec<(crate::packs::Kind, String)>,
        errors: Vec<String>,
    },
    Head {
        uuid: String,
        icon: Icon,
    },
    SkinUploaded {
        uuid: String,
        result: Res<Icon>,
    },
    Updates {
        inst: String,
        result: Res<Vec<(ModEntry, Version)>>,
    },
    UpdatesApplied {
        inst: String,
        result: Res<usize>,
    },
    Started {
        run: u64,
        pid: u32,
    },
    Exited {
        run: u64,
        result: Res<launch::Exit>,
    },
}

/// One launch. An instance can have several at once (one per test account).
/// Kept after the game exits so its log stays viewable.
pub struct Session {
    pub run: u64,
    pub inst: String,
    pub account: String,
    pub progress: Arc<Progress>,
    pub log: Arc<LogBuffer>,
    pub pid: Option<u32>,
    pub running: bool,
    /// Stopped with Kill, so exiting isn't treated as a crash.
    pub killed: bool,
    /// Why the launch failed or the game crashed, shown above the log.
    pub error: Option<String>,
}

pub enum LoginState {
    Idle,
    Requesting,
    Waiting(DeviceCode),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Instance,
    Settings(SettingsPage),
}

pub struct Toast {
    text: String,
    error: bool,
    at: Instant,
}

pub struct App {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,

    pub cfg: Config,
    pub accounts: AccountStore,
    /// Shared so the UI can hold one while it edits the app (cloning is a refcount bump).
    pub instances: Vec<Arc<Instance>>,
    pub selected: Option<String>,
    pub view: View,
    pub icons: icons::IconCache,

    pub manifest: Option<VersionManifest>,
    pub manifest_error: Option<String>,
    manifest_pending: bool,
    pub fabric_loaders: HashMap<String, Res<Vec<LoaderInfo>>>,
    fabric_pending: HashSet<String>,

    pub javas: Vec<JavaInstall>,
    pub java_scanning: bool,
    /// Set after the first scan so an empty result doesn't trigger another scan every frame.
    pub java_scanned: bool,
    /// Physical RAM in MiB, for memory checks.
    pub total_ram: Option<u64>,
    pub java_installing: bool,

    pub sessions: Vec<Session>,
    /// True while a Minecraft Log page is on screen; new log lines only redraw then.
    log_visible: Arc<std::sync::atomic::AtomicBool>,
    next_run: u64,

    pub edit: edit::EditState,
    pub dialog: Option<dialogs::Dialog>,

    pub login: LoginState,
    pub offline_name: String,

    pub mods: HashMap<String, Arc<Vec<ModEntry>>>,
    pub mods_loading: HashSet<String>,
    pub updates: HashMap<String, Vec<(ModEntry, Version)>>,
    pub update_busy: HashSet<String>,

    pub browse: browse::BrowseState,
    pub remote_icons: HashMap<String, browse::RemoteIcon>,
    /// Textures of mod jar icons, keyed by the icon's address; the Arc keeps that address taken.
    pub mod_icons: files::IconTextures,
    /// Resource packs, shader packs and worlds per (instance, kind).
    pub packs: HashMap<(String, crate::packs::Kind), Arc<Vec<crate::packs::Entry>>>,
    pub packs_loading: HashSet<(String, crate::packs::Kind)>,
    /// Player heads by account uuid; None while loading.
    heads: HashMap<String, Option<egui::TextureHandle>>,
    pub skin_uploading: Option<String>,

    toasts: Vec<Toast>,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        theme::apply(ctx);
        let (tx, rx) = channel();
        let (instances, mut warnings) = Instance::load_all_checked();
        let (cfg, cfg_warning) = Config::load_checked();
        let (accounts, accounts_warning) = AccountStore::load_checked();
        warnings.extend(cfg_warning);
        warnings.extend(accounts_warning);
        let mut app = Self {
            tx,
            rx,
            ctx: ctx.clone(),
            cfg,
            accounts,
            selected: instances.first().map(|i| i.id.clone()),
            instances: instances.into_iter().map(Arc::new).collect(),
            view: View::Instance,
            icons: icons::IconCache::default(),
            manifest: None,
            manifest_error: None,
            manifest_pending: false,
            fabric_loaders: HashMap::new(),
            fabric_pending: HashSet::new(),
            javas: Vec::new(),
            java_scanning: false,
            java_scanned: false,
            total_ram: crate::validate::total_memory_mb(),
            java_installing: false,
            sessions: Vec::new(),
            log_visible: Arc::default(),
            next_run: 1,
            edit: edit::EditState::default(),
            dialog: None,
            login: LoginState::Idle,
            offline_name: String::new(),
            mods: HashMap::new(),
            mods_loading: HashSet::new(),
            updates: HashMap::new(),
            update_busy: HashSet::new(),
            browse: browse::BrowseState::default(),
            remote_icons: HashMap::new(),
            mod_icons: HashMap::new(),
            packs: HashMap::new(),
            packs_loading: HashSet::new(),
            heads: HashMap::new(),
            skin_uploading: None,
            toasts: Vec::new(),
        };
        for w in warnings {
            app.toast(w, true);
        }
        app
    }

    /// Runs `job` on its own thread and delivers its message to the UI thread. Jobs are network
    /// requests, disk work and child processes, so a plain thread per job is the whole scheduler;
    /// the thread ends with the job.
    pub fn spawn(&self, job: impl FnOnce() -> Msg + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let started = std::thread::Builder::new()
            .name("job".into())
            .spawn(move || {
                let _ = tx.send(job());
                ctx.request_repaint();
            });
        if let Err(e) = started {
            eprintln!("could not start a thread: {e}");
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toasts.push(Toast {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    /// Fetches Mojang's version list. Only the New Instance dialog and Change Version need it,
    /// so it isn't loaded at startup.
    pub fn load_manifest(&mut self) {
        if self.manifest_pending {
            return;
        }
        self.manifest_pending = true;
        self.manifest_error = None;
        self.spawn(|| Msg::Manifest(crate::mojang::manifest().map_err(err_str)));
    }

    pub fn ensure_manifest(&mut self) {
        if self.manifest.is_none() && self.manifest_error.is_none() {
            self.load_manifest();
        }
    }

    pub fn request_fabric_loaders(&mut self, game: &str) {
        if self.fabric_loaders.contains_key(game) || !self.fabric_pending.insert(game.to_string()) {
            return;
        }
        let game = game.to_string();
        self.spawn(move || {
            let result = crate::fabric::loader_versions(&game).map_err(err_str);
            Msg::FabricLoaders { game, result }
        });
    }

    pub fn scan_java(&mut self) {
        if self.java_scanning {
            return;
        }
        self.java_scanning = true;
        self.java_scanned = true;
        self.spawn(|| Msg::JavaScan(crate::java::scan()));
    }

    /// Tests a Java picked with Browse before saving it to the instance.
    pub fn check_java(&mut self, inst: &str, path: std::path::PathBuf) {
        let inst = inst.to_string();
        self.spawn(move || {
            let result = crate::java::probe(&path);
            Msg::JavaChecked { inst, path, result }
        });
    }

    pub fn save_accounts(&mut self) {
        if let Err(e) = self.accounts.save() {
            self.toast(format!("Could not save accounts: {e:#}"), true);
        }
    }

    pub fn save_config(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.toast(format!("Could not save settings: {e:#}"), true);
        }
    }

    pub fn reload_instances(&mut self) {
        let (instances, problems) = Instance::load_all_checked();
        self.instances = instances.into_iter().map(Arc::new).collect();
        for p in problems {
            self.toast(p, true);
        }
        if self
            .selected
            .as_ref()
            .is_none_or(|s| !self.instances.iter().any(|i| &i.id == s))
        {
            self.selected = self.instances.first().map(|i| i.id.clone());
            self.edit.reset();
        }
    }

    pub fn instance(&self, id: &str) -> Option<&Arc<Instance>> {
        self.instances.iter().find(|i| i.id == id)
    }

    pub fn select(&mut self, id: &str) {
        if self.selected.as_deref() != Some(id) {
            self.edit.reset();
        }
        self.selected = Some(id.to_string());
        self.view = View::Instance;
    }

    /// Changes an instance's config and saves it.
    pub fn update_instance(&mut self, id: &str, f: impl FnOnce(&mut InstanceConfig)) {
        let Some(inst) = self.instances.iter_mut().find(|i| i.id == id) else {
            return;
        };
        let inst = Arc::make_mut(inst);
        f(&mut inst.cfg);
        if let Err(e) = inst.save() {
            let msg = format!("{e:#}");
            self.toast(msg, true);
        }
    }

    /// Moves every instance of group `old` to `new`; an empty `new` removes the group.
    pub fn rename_group(&mut self, old: &str, new: &str) {
        let new = new.trim();
        let ids: Vec<String> = self
            .instances
            .iter()
            .filter(|i| i.cfg.group.as_deref() == Some(old))
            .map(|i| i.id.clone())
            .collect();
        let target = (!new.is_empty()).then(|| new.to_string());
        for id in ids {
            let target = target.clone();
            self.update_instance(&id, |c| c.group = target);
        }
        let was_collapsed = self.cfg.collapsed_groups.iter().any(|g| g == old);
        self.cfg.collapsed_groups.retain(|g| g != old);
        if was_collapsed
            && let Some(t) = target
            && !self.cfg.collapsed_groups.contains(&t)
        {
            self.cfg.collapsed_groups.push(t);
        }
        self.save_config();
    }

    /// The account's head as a texture, loaded in the background on first use. Offline
    /// accounts always get Steve, as in game.
    pub fn head(&mut self, account: &Account) -> Option<egui::TextureId> {
        let key = if account.is_microsoft() {
            account.uuid.as_str()
        } else {
            "offline"
        };
        if let Some(slot) = self.heads.get(key) {
            return slot.as_ref().map(|t| t.id());
        }
        if !account.is_microsoft() {
            self.set_head("offline".into(), &crate::skin::default_head());
            return self.heads.get(key).and_then(|t| t.as_ref()).map(|t| t.id());
        }
        self.heads.insert(key.to_string(), None);
        let uuid = key.to_string();
        self.spawn(move || {
            let icon = crate::skin::head(&uuid);
            Msg::Head { uuid, icon }
        });
        None
    }

    fn set_head(&mut self, uuid: String, icon: &Icon) {
        let tex = self.ctx.load_texture(
            format!("head-{uuid}"),
            egui::ColorImage::from_rgba_unmultiplied(icon.size, &icon.rgba),
            // Pixel art: keep the pixels sharp when scaled up.
            egui::TextureOptions::NEAREST,
        );
        self.heads.insert(uuid, Some(tex));
    }

    /// Uploads a skin for a Microsoft account, refreshing its login first if needed.
    pub fn upload_skin(&mut self, uuid: &str, png: Vec<u8>, slim: bool) {
        let Some(account) = self
            .accounts
            .accounts
            .iter()
            .find(|a| a.uuid == uuid)
            .cloned()
        else {
            return;
        };
        self.skin_uploading = Some(uuid.to_string());
        let (client_id, tx) = (self.cfg.msa_client_id.clone(), self.tx.clone());
        let uuid = uuid.to_string();
        self.spawn(move || {
            let result = (|| {
                let mut account = account;
                if account.needs_refresh() {
                    account = accounts::refresh(&client_id, &account)?;
                    let _ = tx.send(Msg::AccountRefreshed(account.clone()));
                }
                crate::skin::upload(account.access_token(), &account.uuid, png, slim)
            })();
            Msg::SkinUploaded {
                uuid,
                result: result.map_err(err_str),
            }
        });
    }

    pub fn running_count(&self, id: &str) -> usize {
        self.sessions
            .iter()
            .filter(|s| s.inst == id && s.running)
            .count()
    }

    pub fn refresh_mods(&mut self, inst: &Instance) {
        if !self.mods_loading.insert(inst.id.clone()) {
            return;
        }
        let dir = inst.mods_dir();
        let id = inst.id.clone();
        self.spawn(move || {
            let mods = crate::mods::list(&dir);
            Msg::ModList { inst: id, mods }
        });
    }

    /// Starts the instance as the account with this uuid (the default account when None).
    /// An instance can run several times in parallel; each run is its own `Session`.
    pub fn launch(&mut self, id: &str, account: Option<&str>, verify: bool) {
        let Some(inst) = self.instance(id).cloned() else {
            return;
        };
        let account = match account {
            Some(uuid) => self
                .accounts
                .accounts
                .iter()
                .find(|a| a.uuid == uuid)
                .cloned(),
            None => self.accounts.selected().cloned(),
        };
        let Some(account) = account else {
            self.toast("Add an account first.", true);
            self.view = View::Settings(SettingsPage::Accounts);
            return;
        };
        let run = self.next_run;
        self.next_run += 1;
        // A second copy running as the same account gets its own log file.
        let same = self
            .sessions
            .iter()
            .filter(|s| s.inst == id && s.account == account.name && s.running)
            .count();
        let log_name = if same == 0 {
            account.name.clone()
        } else {
            format!("{}-{}", account.name, same + 1)
        };
        let session = Session {
            run,
            inst: id.to_string(),
            account: account.name.clone(),
            progress: Arc::new(Progress::default()),
            log: Arc::new(LogBuffer::with_file(&inst.launch_log(&log_name))),
            pid: None,
            running: true,
            killed: false,
            error: None,
        };
        let (progress, log) = (session.progress.clone(), session.log.clone());
        // Redraw when output arrives; egui merges these requests, so a chatty game costs
        // at most ~10 redraws a second and an idle one none.
        let (repaint, visible) = (self.ctx.clone(), self.log_visible.clone());
        log.on_change(move || {
            if visible.load(std::sync::atomic::Ordering::Relaxed) {
                repaint.request_repaint_after(Duration::from_millis(100));
            }
        });
        self.forget_old_sessions(id);
        self.sessions.push(session);
        if self.selected.as_deref() == Some(id) {
            self.edit.log_run = Some(run);
        }

        let cfg = self.cfg.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.spawn(move || {
            let result = (|| {
                let mut account = account;
                if account.needs_refresh() {
                    progress.stage("Refreshing login");
                    account = accounts::refresh(&cfg.msa_client_id, &account)?;
                    let _ = tx.send(Msg::AccountRefreshed(account.clone()));
                }
                log.launcher(format!(
                    "Launching {} ({} {}) as {}",
                    inst.cfg.name,
                    inst.cfg.game_version,
                    inst.cfg.loader.label(),
                    account.name
                ));
                let prepared = launch::prepare(&inst, &account, &cfg, &progress, &log, verify)?;
                progress.stage("Running");
                launch::run(prepared, log.clone(), move |pid| {
                    let _ = tx.send(Msg::Started { run, pid });
                    ctx.request_repaint();
                })
            })();
            if let Err(e) = &result {
                log.push(
                    format!("Launch failed: {}", crate::net::describe(e)),
                    launch::Level::Error,
                );
                log.flush();
            }
            Msg::Exited {
                run,
                result: result.map_err(err_str),
            }
        });
    }

    /// Keeps the two most recent finished runs of an instance in memory; older logs stay on disk.
    fn forget_old_sessions(&mut self, id: &str) {
        let mut finished = 0;
        let mut keep = vec![true; self.sessions.len()];
        for (i, s) in self.sessions.iter().enumerate().rev() {
            if s.inst == id && !s.running {
                finished += 1;
                keep[i] = finished <= 2;
            }
        }
        let mut it = keep.into_iter();
        self.sessions.retain(|_| it.next().unwrap_or(true));
    }

    pub fn kill(&mut self, run: u64) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.run == run)
            && let Some(pid) = s.pid
        {
            s.killed = true;
            launch::kill(pid);
        }
    }

    fn handle(&mut self, msg: Msg, ctx: &egui::Context) {
        match msg {
            Msg::Manifest(Ok(m)) => {
                self.manifest_pending = false;
                self.manifest = Some(m);
            }
            Msg::Manifest(Err(e)) => {
                self.manifest_pending = false;
                self.manifest_error = Some(e);
            }
            Msg::FabricLoaders { game, result } => {
                self.fabric_pending.remove(&game);
                if let Ok(list) = &result {
                    dialogs::loaders_arrived(self, &game, list);
                    edit::loaders_arrived(self, &game, list);
                }
                self.fabric_loaders.insert(game, result);
            }
            Msg::JavaChecked { inst, path, result } => match result {
                Some(j) => {
                    self.toast(format!("Using Java {} ({})", j.version, j.arch), false);
                    if !self.javas.iter().any(|x| x.path == j.path) {
                        self.javas.push(j);
                    }
                    self.update_instance(&inst, |c| c.java_path = Some(path));
                }
                None => self.toast(
                    format!("{} is not a working Java. Pick java.exe or javaw.exe from a Java installation's bin folder.", path.display()),
                    true,
                ),
            },
            Msg::JavaScan(list) => {
                self.java_scanning = false;
                self.javas = list;
            }
            Msg::JavaInstalled(r) => {
                self.java_installing = false;
                match r {
                    Ok(()) => {
                        self.toast("Java installed", false);
                        self.scan_java();
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            Msg::DeviceCode(Ok(code)) => {
                ctx.copy_text(code.user_code.clone());
                crate::util::open_url(&code.verification_uri);
                let client_id = self.cfg.msa_client_id.clone();
                let c = code.clone();
                self.spawn(move || {
                    Msg::Login(
                        accounts::finish_device_login(&client_id, &c)
                            .map_err(err_str),
                    )
                });
                self.login = LoginState::Waiting(code);
            }
            Msg::DeviceCode(Err(e)) => {
                self.login = LoginState::Idle;
                self.toast(e, true);
            }
            Msg::Login(r) => {
                self.login = LoginState::Idle;
                match r {
                    Ok(acc) => {
                        self.toast(format!("Logged in as {}", acc.name), false);
                        self.accounts.upsert(acc);
                        self.save_accounts();
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            Msg::AccountRefreshed(acc) => {
                let selected = self.accounts.selected.clone();
                self.accounts.upsert(acc);
                self.accounts.selected = selected;
                self.save_accounts();
            }
            Msg::Search { generation, result } => {
                if generation == self.browse.generation {
                    self.browse.results = Some(result.map(Arc::new));
                }
            }
            Msg::ModList { inst, mods } => {
                self.mods_loading.remove(&inst);
                self.mods.insert(inst, Arc::new(mods));
                // Drop textures of icons no list refers to any more.
                self.mod_icons.retain(|_, (icon, _)| Arc::strong_count(icon) > 1);
            }
            Msg::ModsInstalled { inst, result } => {
                self.browse.installing = false;
                match result {
                    Ok(files) => {
                        if self.browse.for_inst == inst {
                            self.browse.queue.clear();
                        }
                        self.toast(format!("Installed {}", files.join(", ")), false)
                    }
                    Err(e) => self.toast(e, true),
                }
                if let Some(i) = self.instance(&inst).cloned() {
                    self.refresh_mods(&i);
                }
            }
            Msg::RemoteIcon { url, icon } => self.remote_icon_arrived(url, icon),
            Msg::Versions { project, result } => self.versions_arrived(project, result),
            Msg::DepNames { project, names } => self.dep_names_arrived(project, names),
            Msg::Categories(r) => self.browse.categories = Some(r),
            Msg::PackList {
                inst,
                kind,
                entries,
            } => {
                let key = (inst, kind);
                self.packs_loading.remove(&key);
                self.packs.insert(key, Arc::new(entries));
                self.mod_icons.retain(|_, (icon, _)| Arc::strong_count(icon) > 1);
            }
            Msg::FilesAdded {
                inst,
                added,
                errors,
            } => self.files_added(inst, added, errors),
            Msg::Head { uuid, icon } => self.set_head(uuid, &icon),
            Msg::SkinUploaded { uuid, result } => {
                self.skin_uploading = None;
                match result {
                    Ok(icon) => {
                        self.toast("Skin changed", false);
                        self.set_head(uuid, &icon);
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            Msg::Updates { inst, result } => {
                self.update_busy.remove(&inst);
                match result {
                    Ok(list) => {
                        if list.is_empty() {
                            self.toast("All mods are up to date", false);
                        }
                        self.updates.insert(inst, list);
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            Msg::UpdatesApplied { inst, result } => {
                self.update_busy.remove(&inst);
                self.updates.remove(&inst);
                match result {
                    Ok(n) => self.toast(format!("Updated {n} mods"), false),
                    Err(e) => self.toast(e, true),
                }
                if let Some(i) = self.instance(&inst).cloned() {
                    self.refresh_mods(&i);
                }
            }
            Msg::Started { run, pid } => {
                let Some(s) = self.sessions.iter_mut().find(|s| s.run == run) else {
                    return;
                };
                s.pid = Some(pid);
                let inst = s.inst.clone();
                if self.cfg.show_log_on_launch {
                    self.select(&inst);
                    self.edit.page = EditPage::Log;
                    self.edit.log_run = Some(run);
                }
                if self.cfg.close_on_launch {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Msg::Exited { run, result } => {
                let Some(s) = self.sessions.iter_mut().find(|s| s.run == run) else {
                    return;
                };
                s.running = false;
                s.pid = None;
                let (inst, account, killed) = (s.inst.clone(), s.account.clone(), s.killed);
                let mut error = None;
                let failed = !killed
                    && match result {
                        Err(e) => {
                            self.toast(e.clone(), true);
                            error = Some(e);
                            true
                        }
                        Ok(exit) if exit.code != 0 => {
                            let reason = exit.diagnosis.unwrap_or_else(|| format!("game exited with code {}", exit.code));
                            self.toast(format!("{account}: {reason}"), true);
                            error = Some(reason);
                            true
                        }
                        Ok(_) => false,
                    };
                if let Some(s) = self.sessions.iter_mut().find(|s| s.run == run) {
                    s.error = error;
                }
                // Like Prism, show the log when something went wrong.
                if failed {
                    self.select(&inst);
                    self.edit.page = EditPage::Log;
                    self.edit.log_run = Some(run);
                }
            }
        }
    }

    // ---- layout ----

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        // Flat toolbar buttons that only show a frame on hover, as in Prism.
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.weak_bg_fill = Color32::TRANSPARENT;
        w.inactive.bg_stroke = egui::Stroke::NONE;
        ui.horizontal(|ui| {
            if ui.button("➕  Add Instance").clicked() {
                self.ensure_manifest();
                self.dialog = Some(dialogs::Dialog::new_instance(self));
            }
            ui.separator();
            let settings_open = matches!(self.view, View::Settings(_));
            if ui.selectable_label(settings_open, "⚙  Settings").clicked() {
                self.view = if settings_open {
                    View::Instance
                } else {
                    View::Settings(SettingsPage::Launcher)
                };
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let selected = self.accounts.selected().cloned();
                let head = selected.as_ref().and_then(|a| self.head(a));
                let mut pick = None;
                let mut manage = false;
                let menu = |ui: &mut egui::Ui| {
                    ui.label(RichText::new("Default account").color(theme::DIM_TEXT));
                    for a in &self.accounts.accounts {
                        let selected = self.accounts.selected().is_some_and(|s| s.uuid == a.uuid);
                        let text = if a.is_microsoft() {
                            a.name.clone()
                        } else {
                            format!("{} (offline)", a.name)
                        };
                        if ui.radio(selected, text).clicked() {
                            pick = Some(a.uuid.clone());
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.button("Manage Accounts...").clicked() {
                        manage = true;
                        ui.close();
                    }
                };
                match (&selected, head) {
                    (Some(a), Some(tex)) => {
                        let img = egui::Image::new((tex, egui::vec2(18.0, 18.0)));
                        ui.menu_image_text_button(img, &a.name, menu);
                    }
                    (Some(a), None) => {
                        ui.menu_button(format!("👤  {}", a.name), menu);
                    }
                    (None, _) => {
                        ui.menu_button("👤  Accounts", menu);
                    }
                }
                if let Some(uuid) = pick {
                    self.accounts.selected = Some(uuid);
                    self.save_accounts();
                }
                if manage {
                    self.view = View::Settings(SettingsPage::Accounts);
                }
            });
        });
    }

    fn instance_list(&mut self, ui: &mut egui::Ui) {
        // Ungrouped instances first, then each group under a collapsible header.
        let mut groups: BTreeMap<Option<String>, Vec<usize>> = BTreeMap::new();
        for (i, inst) in self.instances.iter().enumerate() {
            groups
                .entry(inst.cfg.group.clone().filter(|g| !g.is_empty()))
                .or_default()
                .push(i);
        }
        // Sorted here too, since renames don't reload the list.
        for list in groups.values_mut() {
            list.sort_by(|&a, &b| {
                crate::util::natural_cmp(&self.instances[a].cfg.name, &self.instances[b].cfg.name)
            });
        }

        let mut select = None;
        let mut launch = None;
        let mut toggle_group = None;
        let mut menu_action = None;
        let mut group_menu = None;
        // (instance id, target group) when a dragged row is dropped.
        let mut dropped: Option<(String, Option<String>)> = None;
        let dragging = egui::DragAndDrop::payload::<DragInst>(ui.ctx());
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (group, list) in &groups {
                    let collapsed = group
                        .as_ref()
                        .is_some_and(|g| self.cfg.collapsed_groups.contains(g));
                    if let Some(name) = group {
                        ui.add_space(4.0);
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 22.0),
                            egui::Sense::click(),
                        );
                        let painter = ui.painter_at(rect);
                        if resp.dnd_hover_payload::<DragInst>().is_some() {
                            painter.rect_stroke(
                                rect.shrink(1.0),
                                2.0,
                                egui::Stroke::new(1.5, theme::HIGHLIGHT),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if let Some(p) = resp.dnd_release_payload::<DragInst>() {
                            dropped = Some((p.0.clone(), Some(name.clone())));
                        }
                        let arrow = if collapsed { "⏵" } else { "⏷" };
                        let text = painter.text(
                            egui::pos2(rect.left() + 4.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            format!("{arrow} {name}"),
                            egui::FontId::proportional(13.5),
                            if resp.hovered() {
                                theme::HIGHLIGHT
                            } else {
                                theme::DIM_TEXT
                            },
                        );
                        painter.hline(
                            text.right() + 6.0..=rect.right() - 4.0,
                            rect.center().y,
                            egui::Stroke::new(1.0, Color32::from_gray(70)),
                        );
                        if resp.clicked() {
                            toggle_group = Some(name.clone());
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Rename group...").clicked() {
                                group_menu = Some((name.clone(), true));
                                ui.close();
                            }
                            if ui
                                .button("Remove group")
                                .on_hover_text("The instances stay, they just leave the group.")
                                .clicked()
                            {
                                group_menu = Some((name.clone(), false));
                                ui.close();
                            }
                        });
                    }
                    if collapsed {
                        continue;
                    }
                    for &i in list {
                        let inst = self.instances[i].clone();
                        let resp = self.list_row(ui, &inst);
                        resp.dnd_set_drag_payload(DragInst(inst.id.clone()));
                        if dragging.as_ref().is_some_and(|d| d.0 != inst.id)
                            && resp.dnd_hover_payload::<DragInst>().is_some()
                        {
                            ui.painter().rect_stroke(
                                resp.rect.shrink(1.0),
                                2.0,
                                egui::Stroke::new(1.5, theme::HIGHLIGHT),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if let Some(p) = resp.dnd_release_payload::<DragInst>() {
                            dropped = Some((p.0.clone(), group.clone()));
                        }
                        if resp.clicked() {
                            select = Some(inst.id.clone());
                        }
                        if resp.double_clicked() {
                            launch = Some(inst.id.clone());
                        }
                        resp.context_menu(|ui| {
                            select = Some(inst.id.clone());
                            if let Some(a) = instance_menu(ui, &self.accounts) {
                                menu_action = Some((inst.id.clone(), a));
                                ui.close();
                            }
                        });
                    }
                }
                if self.instances.is_empty() {
                    ui.add_space(20.0);
                    ui.label(RichText::new("  No instances yet.").color(theme::DIM_TEXT));
                }
                // The free space below the list takes drops that remove the group.
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), ui.available_height().max(48.0)),
                    egui::Sense::hover(),
                );
                if dragging.is_some() && resp.dnd_hover_payload::<DragInst>().is_some() {
                    ui.painter().text(
                        rect.center_top() + egui::vec2(0.0, 16.0),
                        egui::Align2::CENTER_CENTER,
                        "Drop here to remove from group",
                        egui::FontId::proportional(12.0),
                        theme::HIGHLIGHT,
                    );
                }
                if let Some(p) = resp.dnd_release_payload::<DragInst>() {
                    dropped = Some((p.0.clone(), None));
                }
            });

        // Name of the dragged instance follows the pointer.
        if let Some(d) = &dragging
            && let Some(pos) = ui.ctx().pointer_interact_pos()
            && let Some(inst) = self.instance(&d.0)
        {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("drag_inst"),
            ));
            let galley = painter.layout_no_wrap(
                inst.cfg.name.clone(),
                egui::FontId::proportional(13.0),
                theme::TEXT,
            );
            let r =
                egui::Rect::from_min_size(pos + egui::vec2(12.0, 8.0), galley.size()).expand(4.0);
            painter.rect_filled(r, 3.0, Color32::from_gray(45));
            painter.galley(r.min + egui::vec2(4.0, 4.0), galley, theme::TEXT);
        }

        if let Some((id, group)) = dropped
            && self.instance(&id).is_some_and(|i| i.cfg.group != group)
        {
            self.update_instance(&id, |c| c.group = group);
        }
        match group_menu {
            Some((old, true)) => {
                self.dialog = Some(dialogs::Dialog::RenameGroup {
                    new: old.clone(),
                    old,
                })
            }
            Some((old, false)) => self.rename_group(&old, ""),
            None => {}
        }
        if let Some(g) = toggle_group {
            if let Some(pos) = self.cfg.collapsed_groups.iter().position(|x| *x == g) {
                self.cfg.collapsed_groups.remove(pos);
            } else {
                self.cfg.collapsed_groups.push(g);
            }
            self.save_config();
        }
        if let Some(id) = select {
            self.select(&id);
        }
        if let Some(id) = launch {
            self.launch(&id, None, false);
        }
        if let Some((id, action)) = menu_action {
            self.run_action(&id, action);
        }
    }

    fn list_row(&mut self, ui: &mut egui::Ui, inst: &Instance) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), 42.0),
            egui::Sense::click_and_drag(),
        );
        let selected =
            self.selected.as_deref() == Some(inst.id.as_str()) && self.view == View::Instance;
        let painter = ui.painter_at(rect);
        if selected {
            painter.rect_filled(rect, 2.0, theme::HIGHLIGHT);
        } else if resp.hovered() {
            painter.rect_filled(rect, 2.0, Color32::from_white_alpha(12));
        }
        let icon = egui::Rect::from_min_size(
            rect.left_top() + egui::vec2(6.0, 5.0),
            egui::vec2(32.0, 32.0),
        );
        let tex = self.icons.get(ui.ctx(), &inst.cfg.icon);
        painter.image(
            tex,
            icon,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        let (main, dim) = if selected {
            (Color32::BLACK, Color32::from_gray(40))
        } else {
            (theme::TEXT, theme::DIM_TEXT)
        };
        let x = icon.right() + 8.0;
        painter.text(
            egui::pos2(x, rect.top() + 13.0),
            egui::Align2::LEFT_CENTER,
            &inst.cfg.name,
            egui::FontId::proportional(14.0),
            main,
        );
        painter.text(
            egui::pos2(x, rect.top() + 30.0),
            egui::Align2::LEFT_CENTER,
            format!("{}  {}", inst.cfg.game_version, inst.cfg.loader.label()),
            egui::FontId::proportional(11.5),
            dim,
        );
        let running = self.running_count(&inst.id);
        if running > 0 {
            let badge = if running == 1 {
                "▶".to_string()
            } else {
                format!("▶ {running}")
            };
            painter.text(
                egui::pos2(rect.right() - 8.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                badge,
                egui::FontId::proportional(13.0),
                if selected {
                    Color32::from_rgb(0, 90, 0)
                } else {
                    theme::HIGHLIGHT
                },
            );
        }
        resp
    }

    pub fn run_action(&mut self, id: &str, action: Action) {
        let Some(inst) = self.instance(id).cloned() else {
            return;
        };
        match action {
            Action::Launch(account) => self.launch(id, account.as_deref(), false),
            Action::KillAll => {
                let runs: Vec<u64> = self
                    .sessions
                    .iter()
                    .filter(|s| s.inst == id && s.running)
                    .map(|s| s.run)
                    .collect();
                for r in runs {
                    self.kill(r);
                }
            }
            Action::Rename => {
                self.dialog = Some(dialogs::Dialog::Rename {
                    inst: id.to_string(),
                    name: inst.cfg.name.clone(),
                })
            }
            Action::Icon => {
                self.dialog = Some(dialogs::Dialog::Icon {
                    inst: id.to_string(),
                })
            }
            Action::Group => {
                self.dialog = Some(dialogs::Dialog::Group {
                    inst: id.to_string(),
                    group: inst.cfg.group.clone().unwrap_or_default(),
                })
            }
            Action::Folder => crate::util::open_path(&inst.game_dir()),
            Action::Copy => {
                self.dialog = Some(dialogs::Dialog::Copy {
                    inst: id.to_string(),
                    name: format!("{} (copy)", inst.cfg.name),
                    parts: crate::instance::CopyParts::default(),
                })
            }
            Action::Delete => {
                self.dialog = Some(dialogs::Dialog::Delete {
                    inst: id.to_string(),
                })
            }
            Action::Shortcut => {
                self.dialog = Some(dialogs::Dialog::Shortcut {
                    inst: id.to_string(),
                    account: None,
                    desktop: true,
                    start_menu: cfg!(windows),
                })
            }
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        self.toasts
            .retain(|t| t.at.elapsed() < Duration::from_secs(if t.error { 12 } else { 4 }));
        if self.toasts.is_empty() {
            return;
        }
        let mut dismiss = None;
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -12.0])
            .show(ctx, |ui| {
                for (i, t) in self.toasts.iter().enumerate() {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width(420.0);
                        let color = if t.error {
                            Color32::from_rgb(255, 120, 120)
                        } else {
                            theme::TEXT
                        };
                        if ui
                            .add(
                                egui::Label::new(RichText::new(&t.text).color(color))
                                    .wrap()
                                    .sense(egui::Sense::click()),
                            )
                            .clicked()
                        {
                            dismiss = Some(i);
                        }
                    });
                }
            });
        if let Some(i) = dismiss {
            self.toasts.remove(i);
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

/// Drag-and-drop payload: the id of an instance being dragged to another group.
struct DragInst(String);

#[derive(Clone)]
pub enum Action {
    /// Launch as the account with this uuid, or the default account.
    Launch(Option<String>),
    KillAll,
    Rename,
    Icon,
    Group,
    Folder,
    Copy,
    Delete,
    Shortcut,
}

/// Right-click menu of an instance in the list.
fn instance_menu(ui: &mut egui::Ui, accounts: &AccountStore) -> Option<Action> {
    let mut picked = None;
    if ui.button("▶  Launch").clicked() {
        picked = Some(Action::Launch(None));
    }
    ui.menu_button("▶  Launch as", |ui| {
        for a in &accounts.accounts {
            if ui.button(&a.name).clicked() {
                picked = Some(Action::Launch(Some(a.uuid.clone())));
            }
        }
    });
    if ui.button("⏹  Kill all").clicked() {
        picked = Some(Action::KillAll);
    }
    ui.separator();
    for (label, action) in [
        ("✏  Rename...", Action::Rename),
        ("🖼  Change Icon...", Action::Icon),
        ("🗀  Change Group...", Action::Group),
        ("📂  Open Folder", Action::Folder),
        ("🗐  Copy...", Action::Copy),
    ] {
        if ui.button(label).clicked() {
            picked = Some(action);
        }
    }
    if ui.button("🔗  Create Shortcut...").clicked() {
        picked = Some(Action::Shortcut);
    }
    ui.separator();
    if ui.button("🗑  Delete").clicked() {
        picked = Some(Action::Delete);
    }
    picked
}

/// Called by the window for every frame: first `logic`, then `ui`.
impl App {
    pub fn logic(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg, ctx);
        }
        // Only a launch that is still preparing (progress bar) needs timed redraws; running
        // games trigger redraws through their log output.
        if self.sessions.iter().any(|s| s.running && s.pid.is_none()) {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.log_visible.store(
            self.view == View::Instance && self.edit.page == EditPage::Log,
            std::sync::atomic::Ordering::Relaxed,
        );
        let ctx = ui.ctx().clone();
        egui::TopBottomPanel::top("toolbar")
            .frame(
                egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 6)),
            )
            .show_inside(ui, |ui| self.toolbar(ui));
        egui::SidePanel::left("instances")
            .resizable(true)
            .default_width(240.0)
            .width_range(180.0..=420.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BASE)
                    .inner_margin(egui::Margin::same(4)),
            )
            .show_inside(ui, |ui| self.instance_list(ui));
        egui::CentralPanel::default().show_inside(ui, |ui| match self.view {
            View::Settings(page) => settings::show(self, ui, page),
            View::Instance => edit::show(self, ui),
        });
        dialogs::show(self, &ctx);
        self.handle_dropped_files(&ctx);
        self.toasts(&ctx);
    }
}
