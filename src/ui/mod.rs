//! Single-window UI styled after Prism Launcher's Dark theme: toolbar on top, instances listed on
//! the left, and the selected instance's pages (or the settings) filling the rest of the window.

mod add;
mod bedrock;
mod browse;
mod dialogs;
mod edit;
mod files;
mod icons;
mod servers;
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
    /// A log file for the Other Logs page, read in the background.
    LogFileRead {
        path: std::path::PathBuf,
        result: Res<Vec<(String, launch::Level)>>,
    },
    JavaChecked {
        /// The instance it was picked for; None for the launcher setting.
        inst: Option<String>,
        path: std::path::PathBuf,
        result: Option<JavaInstall>,
    },
    JavaInstalled(Res<()>),
    DeviceCode(Res<DeviceCode>),
    Login(Res<Account>),
    AccountRefreshed(Account),
    /// A refreshed login was written into Prism Launcher's accounts (or Prism was open).
    PrismShared(Res<()>),
    /// `refresh_logins` finished; the accounts it couldn't refresh.
    LoginsRefreshed(Vec<LoginFailure>),
    Search {
        generation: u64,
        result: Res<SearchResponse>,
    },
    ModList {
        inst: String,
        mods: Vec<ModEntry>,
    },
    /// Mods or packs from the Download page installed; the file names.
    Downloaded {
        inst: String,
        kind: crate::packs::Kind,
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
    Categories {
        kind: crate::packs::Kind,
        result: Res<Vec<String>>,
    },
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
    /// A desktop shortcut was written (or not).
    ShortcutCreated(Res<std::path::PathBuf>),
    /// "Refresh login" finished.
    LoginRefreshedByHand(Res<Account>),
    /// The profile dialog's account: its profile, when its name may change, and its pictures.
    ProfileLoaded {
        uuid: String,
        result: Res<dialogs::LoadedProfile>,
    },
    /// Whether a name is free: None if it is, else why not.
    NameChecked {
        uuid: String,
        name: String,
        result: Res<Option<String>>,
    },
    /// A change made in the profile dialog.
    ProfileChanged {
        uuid: String,
        what: dialogs::ProfileChange,
        result: Res<crate::skin::ProfileUpdate>,
    },
    /// A modpack was imported: (instance id, pack name).
    ModpackImported(Res<(String, String)>),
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
    BedrockList {
        kind: crate::bedrock::Kind,
        result: Res<Vec<crate::packs::Entry>>,
    },
    BedrockImported {
        added: Vec<(crate::bedrock::Kind, String)>,
        errors: Vec<String>,
    },
    BedrockStarted(Res<()>),
    /// The newest Bedrock release's package version.
    BedrockLatest(Res<String>),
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
    AddInstance,
    Bedrock,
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
    /// Set on startup so the list scrolls to the remembered instance once.
    scroll_to_selected: bool,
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
    /// Instances (ids) and launcher settings changed but not written yet; see `save_changes`.
    unsaved_instances: HashSet<String>,
    config_unsaved: bool,
    /// A `refresh_logins` job is running.
    logins_refreshing: bool,
    /// A modpack being imported: its file name, and how far it is.
    importing: Option<(String, Arc<Progress>)>,
    /// Accounts (uuids) refreshed this session, and those Microsoft refused this session; the
    /// refused ones aren't tried again until the launcher restarts or they are signed in again.
    logins_checked: HashSet<String>,
    logins_refused: HashSet<String>,
    /// When `refresh_logins` runs next; hourly, like Prism.
    next_login_check: std::time::Instant,

    pub sessions: Vec<Session>,
    /// True while a Minecraft Log page is on screen; new log lines only redraw then.
    log_visible: Arc<std::sync::atomic::AtomicBool>,
    next_run: u64,

    pub edit: edit::EditState,
    /// The Add Instance page's form while the page is open.
    adding: Option<add::NewInstance>,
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
    pub bedrock: bedrock::BedrockState,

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
        let selected = cfg
            .last_instance
            .clone()
            .filter(|id| instances.iter().any(|i| &i.id == id))
            .or_else(|| instances.first().map(|i| i.id.clone()));
        let mut app = Self {
            tx,
            rx,
            ctx: ctx.clone(),
            cfg,
            accounts,
            selected,
            scroll_to_selected: true,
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
            unsaved_instances: HashSet::new(),
            config_unsaved: false,
            logins_refreshing: false,
            importing: None,
            logins_checked: HashSet::new(),
            logins_refused: HashSet::new(),
            next_login_check: std::time::Instant::now() + LOGIN_CHECK,
            sessions: Vec::new(),
            log_visible: Arc::default(),
            next_run: 1,
            edit: edit::EditState::default(),
            adding: None,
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
            bedrock: bedrock::BedrockState::new(),
            toasts: Vec::new(),
        };
        for w in warnings {
            app.toast(w, true);
        }
        app.refresh_logins(None);
        app
    }

    /// Takes newer logins from a desktop shortcut's launch or from Prism Launcher, and saves
    /// them for in-game account switchers (txmods), which read accounts.json.
    fn take_newer_logins(&mut self) {
        let prism = crate::prism::accounts_file(&self.cfg);
        match self.accounts.take_newer_logins(prism.as_deref()) {
            Ok(true) => self.save_accounts(),
            Ok(false) => {}
            Err(e) => self.toast(format!("Couldn't read the other launchers' logins: {e:#}"), true),
        }
    }

    /// Refreshes Microsoft logins the way Prism does (AccountList::fillQueue and tryNext,
    /// MinecraftAccount::shouldRefresh): every account once per session and then any with less
    /// than 12 hours left, checked hourly; the default account first; one at a time, 20 seconds
    /// apart, which keeps Mojang from rate-limiting; never an account a running game uses (that
    /// breaks its session); not again this session once Microsoft refused it. Accounts Prism
    /// also has are left to Prism while it runs; their refreshed logins are taken from it instead.
    /// `skip` is the account a launch is refreshing itself.
    fn refresh_logins(&mut self, skip: Option<&str>) {
        if self.logins_refreshing {
            return;
        }
        self.take_newer_logins();
        let playing: HashSet<&str> = self
            .sessions
            .iter()
            .filter(|s| s.running)
            .map(|s| s.account.as_str())
            .collect();
        let default = self.accounts.selected().map(|a| a.uuid.clone());
        let mut stale: Vec<Account> = self
            .accounts
            .accounts
            .iter()
            .filter(|a| a.is_microsoft() && Some(a.uuid.as_str()) != skip)
            .filter(|a| !playing.contains(a.name.as_str()) && !self.logins_refused.contains(&a.uuid))
            .filter(|a| a.should_refresh() || !self.logins_checked.contains(&a.uuid))
            .cloned()
            .collect();
        stale.sort_by_key(|a| Some(&a.uuid) != default.as_ref());
        let prism = crate::prism::accounts_file(&self.cfg);
        if stale.is_empty() && prism.is_none() {
            return;
        }
        // One message instead of the same failure for every account.
        if !stale.is_empty()
            && let Err(e) = crate::validate::client_id(&self.cfg.msa_client_id)
        {
            self.toast(format!("Microsoft logins can't be refreshed: the client ID in Settings > Accounts is missing or wrong. {e}"), true);
            return;
        }
        self.logins_refreshing = true;
        let client_id = self.cfg.msa_client_id.clone();
        let ours = self.accounts.accounts.clone();
        let tx = self.tx.clone();
        self.spawn(move || {
            // While Prism is open it refreshes its accounts itself, and they're taken from it
            // later. While it is closed, it gets the logins that are newer here.
            let prism_owned = match &prism {
                Some(path) => crate::prism::running().and_then(|open| match open {
                    true => crate::prism::logins(path),
                    false => crate::prism::write_logins(path, &ours).map(|_| Vec::new()),
                }),
                None => Ok(Vec::new()),
            };
            let prism_owned = match prism_owned {
                Ok(list) => list,
                Err(e) => {
                    return Msg::LoginsRefreshed(vec![LoginFailure {
                        uuid: None,
                        name: "Prism Launcher".into(),
                        reason: format!("{e:#}"),
                        temporary: true,
                    }]);
                }
            };
            let mut failed = Vec::new();
            let queue: Vec<Account> = stale.into_iter().filter(|a| !prism_owned.iter().any(|p| p.uuid == a.uuid)).collect();
            for (i, a) in queue.into_iter().enumerate() {
                if i > 0 {
                    std::thread::sleep(LOGIN_SPACING);
                }
                match accounts::refresh(&client_id, &a) {
                    Ok(fresh) => {
                        let _ = tx.send(Msg::AccountRefreshed(fresh));
                    }
                    Err(e) => failed.push(LoginFailure {
                        uuid: Some(a.uuid),
                        name: a.name,
                        reason: crate::net::describe(&e),
                        temporary: crate::net::is_temporary(&e),
                    }),
                }
            }
            Msg::LoginsRefreshed(failed)
        });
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

    /// Fetches Mojang's version list. Only the Add instance page and Change version need it,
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

    /// Makes a new instance from a Modrinth modpack (.mrpack) in the background.
    pub fn import_modpack(&mut self, file: std::path::PathBuf) {
        if let Some((name, _)) = &self.importing {
            self.toast(format!("Still importing {name}; import the next one when it's done."), true);
            return;
        }
        let progress = Arc::new(Progress::default());
        progress.stage("Reading the modpack");
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.importing = Some((name, progress.clone()));
        self.spawn(move || {
            let result = crate::mrpack::read(&file).and_then(|pack| {
                let inst = crate::mrpack::install(&file, &pack, &progress)?;
                Ok((inst.id, pack.name))
            });
            Msg::ModpackImported(result.map_err(err_str))
        });
    }

    /// Tests a Java picked with Browse before saving it to the instance, or to the launcher's
    /// setting when `inst` is None.
    pub fn check_java(&mut self, inst: Option<&str>, path: std::path::PathBuf) {
        let inst = inst.map(str::to_string);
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

    /// Saves the launcher settings (after a drag, see `save_changes`).
    pub fn save_config(&mut self) {
        self.config_unsaved = true;
        self.save_changes();
    }

    /// Writes changed instances and settings to disk. While a value is being dragged (memory
    /// and the like) this waits until it's let go, instead of writing on every frame of the drag.
    pub fn save_changes(&mut self) {
        if self.ctx.dragged_id().is_none() {
            self.write_changes();
        }
    }

    /// Writes changed instances and settings to disk now.
    pub fn write_changes(&mut self) {
        for id in std::mem::take(&mut self.unsaved_instances) {
            if let Some(Err(e)) = self.instance(&id).map(|i| i.save()) {
                self.toast(format!("{e:#}"), true);
            }
        }
        if std::mem::take(&mut self.config_unsaved)
            && let Err(e) = self.cfg.save()
        {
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
            self.cfg.last_instance = Some(id.to_string());
            self.save_config();
        }
        self.selected = Some(id.to_string());
        self.view = View::Instance;
    }

    /// Changes an instance's config and saves it (after a drag, see `save_changes`).
    pub fn update_instance(&mut self, id: &str, f: impl FnOnce(&mut InstanceConfig)) {
        let Some(inst) = self.instances.iter_mut().find(|i| i.id == id) else {
            return;
        };
        f(&mut Arc::make_mut(inst).cfg);
        self.unsaved_instances.insert(id.to_string());
        self.save_changes();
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

    /// Every account with its head, for account menus and the accounts table.
    pub fn account_heads(&mut self) -> Vec<(Account, Option<egui::TextureId>)> {
        let list = self.accounts.accounts.clone();
        list.into_iter()
            .map(|a| {
                let head = self.head(&a);
                (a, head)
            })
            .collect()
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

    /// Runs `job` in the background with a working login for the account (refreshed first when
    /// it's about to run out), and hands its result to `done` for the UI.
    pub fn with_login<T: 'static>(
        &mut self,
        uuid: &str,
        job: impl FnOnce(&Account) -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(Res<T>) -> Msg + Send + 'static,
    ) {
        let Some(account) = self.accounts.accounts.iter().find(|a| a.uuid == uuid).cloned() else {
            self.toast("That account was removed.", true);
            return;
        };
        let (client_id, tx) = (self.cfg.msa_client_id.clone(), self.tx.clone());
        self.spawn(move || {
            let result = (|| {
                let mut account = account;
                if account.needs_refresh() {
                    account = accounts::refresh(&client_id, &account)?;
                    let _ = tx.send(Msg::AccountRefreshed(account.clone()));
                }
                job(&account)
            })();
            done(result.map_err(err_str))
        });
    }

    /// Renews the account's login now, whatever its age: picks up a changed name, and gets a
    /// login going again that Microsoft refused earlier.
    pub fn refresh_login_now(&mut self, uuid: &str) {
        let Some(account) = self.accounts.accounts.iter().find(|a| a.uuid == uuid).cloned() else {
            return;
        };
        let client_id = self.cfg.msa_client_id.clone();
        self.spawn(move || Msg::LoginRefreshedByHand(accounts::refresh(&client_id, &account).map_err(err_str)));
    }

    /// Opens the profile dialog for the account and loads its profile.
    pub fn open_profile(&mut self, uuid: &str) {
        let Some(account) = self.accounts.accounts.iter().find(|a| a.uuid == uuid) else {
            return;
        };
        self.dialog = Some(dialogs::Dialog::Profile(dialogs::ProfileEdit::new(account)));
        self.load_profile(uuid);
    }

    /// Loads (again) the profile shown in the profile dialog.
    fn load_profile(&mut self, uuid: &str) {
        let id = uuid.to_string();
        self.with_login(
            uuid,
            |a| {
                let profile = crate::skin::profile(a.access_token())?;
                let names = crate::skin::name_change(a.access_token())?;
                let pictures = crate::skin::pictures(&profile);
                Ok(dialogs::LoadedProfile::new(profile, names, pictures))
            },
            move |result| Msg::ProfileLoaded { uuid: id, result },
        );
    }

    /// Keeps a renewed login: saved, given to Prism, and counted as checked this session. Microsoft
    /// took it, so a refusal earlier this session no longer holds.
    fn take_refreshed_login(&mut self, acc: Account) {
        self.logins_refused.remove(&acc.uuid);
        self.logins_checked.insert(acc.uuid.clone());
        if let Some(existing) = self.accounts.accounts.iter_mut().find(|a| a.uuid == acc.uuid) {
            *existing = acc;
            self.save_accounts();
        }
        // Every login, not just this one: only the newer ones are written, and one that an
        // earlier write missed gets there too.
        if let Some(prism) = crate::prism::accounts_file(&self.cfg) {
            let all = self.accounts.accounts.clone();
            self.spawn(move || Msg::PrismShared(crate::prism::share(&prism, &all).map_err(err_str)));
        }
    }

    /// Shows the account's head again from Minecraft, after its skin changed.
    fn reload_head(&mut self, uuid: &str) {
        if let Err(e) = crate::skin::forget_cached_skin(uuid) {
            self.toast(format!("{e:#}"), true);
        }
        self.heads.remove(uuid);
    }

    /// The profile dialog, if it's open for this account.
    fn profile_dialog(&mut self, uuid: &str) -> Option<&mut dialogs::ProfileEdit> {
        match &mut self.dialog {
            Some(dialogs::Dialog::Profile(p)) if p.uuid == uuid => Some(p),
            _ => None,
        }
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

    /// Starts the instance as the account with this uuid (the default account when None),
    /// joining `server` instead of the instance's own join server when given.
    /// An instance can run several times in parallel; each run is its own `Session`.
    pub fn launch(&mut self, id: &str, account: Option<&str>, verify: bool, server: Option<&str>) {
        let Some(mut inst) = self.instance(id).cloned() else {
            return;
        };
        if let Some(address) = server {
            Arc::make_mut(&mut inst).cfg.join_server = address.to_string();
        }
        self.take_newer_logins();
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
        if self.cfg.show_log_on_launch {
            self.select(id);
            self.edit.page = EditPage::Log;
        }
        if self.selected.as_deref() == Some(id) {
            self.edit.log_run = Some(run);
        }

        // The other accounts too, so an in-game switcher finds them all logged in.
        self.refresh_logins(Some(&account.uuid));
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
                add::manifest_arrived(self);
            }
            Msg::Manifest(Err(e)) => {
                self.manifest_pending = false;
                self.manifest_error = Some(e);
            }
            Msg::FabricLoaders { game, result } => {
                self.fabric_pending.remove(&game);
                if let Ok(list) = &result {
                    add::loaders_arrived(self, &game, list);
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
                    match inst {
                        Some(id) => self.update_instance(&id, |c| c.java_path = Some(path)),
                        None => {
                            self.cfg.java_path = Some(path);
                            self.save_config();
                        }
                    }
                }
                None => self.toast(
                    format!("{} is not a working Java. Pick java.exe or javaw.exe from a Java installation's bin folder.", path.display()),
                    true,
                ),
            },
            Msg::LogFileRead { path, result } => self.edit.log_file_read(path, result),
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
                crate::util::open_url(&code.link());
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
                        // Signed in again: a login refused earlier this session is fine now.
                        self.logins_refused.remove(&acc.uuid);
                        self.logins_checked.insert(acc.uuid.clone());
                        self.accounts.upsert(acc);
                        self.save_accounts();
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            // An account removed while its refresh was running stays removed.
            Msg::AccountRefreshed(acc) => self.take_refreshed_login(acc),
            Msg::LoginRefreshedByHand(result) => match result {
                Ok(acc) => {
                    let before = self.accounts.accounts.iter().find(|a| a.uuid == acc.uuid).map(|a| a.name.clone());
                    let text = match before {
                        Some(old) if old != acc.name => format!("Login refreshed. {old} is now called {}.", acc.name),
                        _ => format!("Login refreshed for {}.", acc.name),
                    };
                    self.reload_head(&acc.uuid.clone());
                    self.take_refreshed_login(acc);
                    self.toast(text, false);
                }
                Err(e) => self.toast(format!("Couldn't refresh the login: {e}"), true),
            },
            Msg::ProfileLoaded { uuid, result } => {
                let Some(p) = self.profile_dialog(&uuid) else { return };
                // A failed reload keeps what's shown and says why.
                match (&p.loaded, result) {
                    (Some(Ok(_)), Err(e)) => self.toast(format!("Couldn't reload the profile: {e}"), true),
                    (_, result) => p.loaded = Some(result),
                }
            }
            Msg::NameChecked { uuid, name, result } => {
                if let Some(p) = self.profile_dialog(&uuid) {
                    p.checked = Some((name, result));
                }
            }
            Msg::ProfileChanged { uuid, what, result } => {
                if let Some(p) = self.profile_dialog(&uuid) {
                    p.busy = false;
                    p.confirm = false;
                }
                match result {
                    Ok(mut update) => {
                        if let Some(acc) = self.accounts.accounts.iter_mut().find(|a| a.uuid == uuid)
                            && acc.name != update.profile.name
                        {
                            acc.name = update.profile.name.clone();
                            self.save_accounts();
                        }
                        if let Some(head) = update.head.take() {
                            self.set_head(uuid.clone(), &head);
                        }
                        // Minecraft's reply is the changed profile: no second request for it.
                        if let Some(p) = self.profile_dialog(&uuid) {
                            p.account_name = update.profile.name.clone();
                            p.checked = None;
                            p.new_name.clear();
                            if let Some(Ok(loaded)) = &mut p.loaded {
                                loaded.apply(update);
                            }
                        }
                        self.toast(what.done(), false);
                    }
                    Err(e) => self.toast(format!("{}: {e}", what.failed()), true),
                }
            }
            Msg::ModpackImported(result) => {
                self.importing = None;
                match result {
                    Ok((id, name)) => {
                        self.reload_instances();
                        self.adding = None;
                        self.select(&id);
                        self.toast(format!("Imported the modpack {name}"), false);
                    }
                    Err(e) => self.toast(format!("Couldn't import the modpack: {e}"), true),
                }
            }
            Msg::ShortcutCreated(result) => match result {
                Ok(path) => self.toast(format!("Shortcut created:\n{}", path.display()), false),
                Err(e) => self.toast(format!("Couldn't create the shortcut: {e}"), true),
            },
            Msg::PrismShared(result) => {
                if let Err(e) = result {
                    self.toast(format!("Couldn't give the refreshed login to Prism Launcher: {e}"), true);
                }
            }
            Msg::LoginsRefreshed(failed) => {
                self.logins_refreshing = false;
                // One line per reason, naming every account it applies to.
                let mut by_reason: Vec<(String, Vec<String>)> = Vec::new();
                for f in failed {
                    let reason = match f.temporary {
                        true => format!("{}. It's tried again at the next hourly check.", f.reason),
                        false => {
                            if let Some(uuid) = f.uuid {
                                self.logins_refused.insert(uuid);
                            }
                            f.reason
                        }
                    };
                    match by_reason.iter_mut().find(|(r, _)| *r == reason) {
                        Some((_, names)) => names.push(f.name),
                        None => by_reason.push((reason, vec![f.name])),
                    }
                }
                for (reason, names) in by_reason {
                    self.toast(format!("Couldn't refresh the login of {}: {reason}", names.join(", ")), true);
                }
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
            Msg::Downloaded { inst, kind, result } => {
                self.browse.installing = false;
                match result {
                    Ok(files) => {
                        if self.browse.for_inst == inst && self.browse.kind == kind {
                            self.browse.queue.clear();
                        }
                        self.toast(format!("Installed {}", files.join(", ")), false)
                    }
                    Err(e) => self.toast(e, true),
                }
                if let Some(i) = self.instance(&inst).cloned() {
                    self.refresh_kind(&i, kind);
                }
            }
            Msg::RemoteIcon { url, icon } => self.remote_icon_arrived(url, icon),
            Msg::Versions { project, result } => self.versions_arrived(project, result),
            Msg::DepNames { project, names } => self.dep_names_arrived(project, names),
            // Categories asked for before switching to another kind are dropped.
            Msg::Categories { kind, result } => {
                if kind == self.browse.kind {
                    self.browse.categories = Some(result);
                }
            }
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
                if self.cfg.close_on_launch {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Msg::BedrockList { kind, result } => self.bedrock_listed(kind, result),
            Msg::BedrockImported { added, errors } => self.bedrock_imported(added, errors),
            Msg::BedrockStarted(result) => self.bedrock_started(result, ctx),
            Msg::BedrockLatest(result) => self.bedrock_latest(result),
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
            let adding = self.view == View::AddInstance;
            if ui.selectable_label(adding, "➕  Add instance").clicked() {
                if adding {
                    self.adding = None;
                    self.view = View::Instance;
                } else {
                    add::open(self);
                }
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
            if let Some((name, progress)) = &self.importing {
                ui.separator();
                let fraction = progress.fraction();
                ui.add(
                    egui::ProgressBar::new(fraction.unwrap_or(0.0))
                        .text(format!("Importing {name}: {}", progress.label()))
                        .animate(fraction.is_none())
                        .desired_width(340.0),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let selected = self.accounts.selected().cloned();
                let head = selected.as_ref().and_then(|a| self.head(a));
                let accounts = self.account_heads();
                let mut pick = None;
                let mut manage = false;
                let menu = |ui: &mut egui::Ui| {
                    theme::no_gaps(ui);
                    for (a, head) in &accounts {
                        let is_default = selected.as_ref().is_some_and(|s| s.uuid == a.uuid);
                        if account_row(ui, Some(is_default), RowIcon::Head(*head), &account_label(a)).clicked() {
                            pick = Some(a.uuid.clone());
                            ui.close();
                        }
                    }
                    ui.add_space(2.0);
                    ui.separator();
                    ui.add_space(2.0);
                    if account_row(ui, Some(false), RowIcon::Glyph("⚙"), "Manage accounts").clicked() {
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

        let accounts = self.account_heads();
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
                bedrock::list_entry(self, ui);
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
                            theme::no_gaps(ui);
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
                        if self.scroll_to_selected
                            && self.selected.as_deref() == Some(inst.id.as_str())
                        {
                            resp.scroll_to_me(Some(egui::Align::Center));
                        }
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
                        // Rows can be dragged into groups, so egui would only click them on
                        // release; they select on the press, like everything else.
                        if resp.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
                            select = Some(inst.id.clone());
                        }
                        if dialogs::double_clicked(ui, &resp) {
                            launch = Some(inst.id.clone());
                        }
                        resp.context_menu(|ui| {
                            theme::no_gaps(ui);
                            select = Some(inst.id.clone());
                            if let Some(a) = instance_menu(ui, &accounts) {
                                menu_action = Some((inst.id.clone(), a));
                                ui.close();
                            }
                        });
                    }
                }
                if self.instances.is_empty() && self.bedrock.version.is_none() {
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
        self.scroll_to_selected = false;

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
            self.launch(&id, None, false, None);
        }
        if let Some((id, action)) = menu_action {
            self.run_action(&id, action);
        }
    }

    fn list_row(&mut self, ui: &mut egui::Ui, inst: &Instance) -> egui::Response {
        let selected =
            self.selected.as_deref() == Some(inst.id.as_str()) && self.view == View::Instance;
        let tex = self.icons.get(ui.ctx(), &inst.cfg.icon);
        let subtitle = format!("{}  {}", inst.cfg.game_version, inst.cfg.loader.label());
        let resp = instance_row(ui, selected, tex, &inst.cfg.name, &subtitle, egui::Sense::click_and_drag());
        let (rect, painter) = (resp.rect, ui.painter_at(resp.rect));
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
            Action::Launch(account) => self.launch(id, account.as_deref(), false, None),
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
                    icons: dialogs::icon_keys(),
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

/// A row of the instance list: icon, name, and a second line below the name.
pub fn instance_row(ui: &mut egui::Ui, selected: bool, tex: egui::TextureId, title: &str, subtitle: &str, sense: egui::Sense) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), sense);
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 2.0, theme::HIGHLIGHT);
    } else if resp.hovered() {
        painter.rect_filled(rect, 2.0, Color32::from_white_alpha(12));
    }
    let icon = egui::Rect::from_min_size(rect.left_top() + egui::vec2(6.0, 5.0), egui::vec2(32.0, 32.0));
    painter.image(tex, icon, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    let (main, dim) = if selected {
        (Color32::BLACK, Color32::from_gray(40))
    } else {
        (theme::TEXT, theme::DIM_TEXT)
    };
    let x = icon.right() + 8.0;
    painter.text(egui::pos2(x, rect.top() + 13.0), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(14.0), main);
    painter.text(egui::pos2(x, rect.top() + 30.0), egui::Align2::LEFT_CENTER, subtitle, egui::FontId::proportional(11.5), dim);
    resp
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

/// What sits in the icon column of an account menu row.
pub enum RowIcon {
    /// A skin head, blank until it is loaded.
    Head(Option<egui::TextureId>),
    Glyph(&'static str),
}

pub fn account_label(account: &Account) -> String {
    if account.is_microsoft() {
        account.name.clone()
    } else {
        format!("{} (offline)", account.name)
    }
}

/// A row of the account menus, laid out by hand so every icon and name starts at the same x:
/// an optional check column (green ✔ on the default account), the icon, then the text.
/// Hovering highlights the whole row.
pub fn account_row(ui: &mut egui::Ui, checked: Option<bool>, icon: RowIcon, text: &str) -> egui::Response {
    const PAD: f32 = 8.0;
    const CHECK: f32 = 14.0;
    const ICON: f32 = 16.0;
    const GAP: f32 = 8.0;
    let galley = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button);
    let check_width = if checked.is_some() { CHECK + GAP } else { 0.0 };
    let width = PAD + check_width + ICON + GAP + galley.size().x + PAD * 2.0;
    let resp = ui.allocate_response(egui::vec2(width, theme::BUTTON_HEIGHT), egui::Sense::click());
    let rect = resp.rect;
    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(rect, 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let mut x = rect.left() + PAD;
    if checked == Some(true) {
        painter.text(egui::pos2(x + CHECK / 2.0, rect.center().y), egui::Align2::CENTER_CENTER, "✔", egui::FontId::proportional(12.0), theme::HIGHLIGHT);
    }
    x += check_width;
    let icon_rect = egui::Rect::from_min_size(egui::pos2(x, rect.center().y - ICON / 2.0), egui::vec2(ICON, ICON));
    match icon {
        RowIcon::Head(Some(tex)) => {
            painter.image(tex, icon_rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        RowIcon::Head(None) => {}
        RowIcon::Glyph(glyph) => {
            painter.text(icon_rect.center(), egui::Align2::CENTER_CENTER, glyph, egui::TextStyle::Button.resolve(ui.style()), theme::TEXT);
        }
    }
    x += ICON + GAP;
    painter.galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, theme::TEXT);
    resp
}

/// Launch-as entries, one per account.
pub fn launch_as_menu(ui: &mut egui::Ui, accounts: &[(Account, Option<egui::TextureId>)]) -> Option<Action> {
    if accounts.is_empty() {
        ui.label("No accounts");
    }
    let mut picked = None;
    for (a, head) in accounts {
        if account_row(ui, None, RowIcon::Head(*head), &account_label(a)).clicked() {
            picked = Some(Action::Launch(Some(a.uuid.clone())));
        }
    }
    picked
}

/// Right-click menu of an instance in the list.
fn instance_menu(ui: &mut egui::Ui, accounts: &[(Account, Option<egui::TextureId>)]) -> Option<Action> {
    let mut picked = None;
    if ui.button("▶  Launch").clicked() {
        picked = Some(Action::Launch(None));
    }
    ui.menu_button("▶  Launch as", |ui| {
        theme::no_gaps(ui);
        picked = launch_as_menu(ui, accounts);
    });
    if ui.button("⏹  Kill all").clicked() {
        picked = Some(Action::KillAll);
    }
    ui.separator();
    for (label, action) in [
        ("✏  Rename...", Action::Rename),
        ("🖼  Change icon...", Action::Icon),
        ("🗀  Change group...", Action::Group),
        ("📂  Open folder", Action::Folder),
        ("🗐  Copy...", Action::Copy),
    ] {
        if ui.button(label).clicked() {
            picked = Some(action);
        }
    }
    if ui.button("🔗  Create shortcut...").clicked() {
        picked = Some(Action::Shortcut);
    }
    ui.separator();
    if ui.button("🗑  Delete").clicked() {
        picked = Some(Action::Delete);
    }
    picked
}

/// How often logins are checked for refreshing while the launcher is open.
const LOGIN_CHECK: Duration = Duration::from_secs(3600);

/// Wait between two login refreshes, like Prism (AccountList::authSucceeded/authFailed).
const LOGIN_SPACING: Duration = Duration::from_secs(20);

/// An account `refresh_logins` couldn't refresh.
pub struct LoginFailure {
    /// None when the failure isn't about one account (reading Prism's accounts).
    uuid: Option<String>,
    name: String,
    reason: String,
    /// A busy server or no connection: tried again later. Otherwise Microsoft refused it.
    temporary: bool,
}

/// Called by the window for every frame: first `logic`, then `ui`.
impl App {
    pub fn logic(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg, ctx);
        }
        // Changes held back during a drag are written in the frame it ends.
        self.save_changes();
        // Only a launch that is still preparing (progress bar) needs timed redraws; running
        // games trigger redraws through their log output.
        if self.sessions.iter().any(|s| s.running && s.pid.is_none()) || self.importing.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        let now = std::time::Instant::now();
        if now >= self.next_login_check {
            self.next_login_check = now + LOGIN_CHECK;
            self.refresh_logins(None);
        }
        ctx.request_repaint_after(self.next_login_check - now);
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
            View::AddInstance => add::show(self, ui),
            View::Bedrock => bedrock::show(self, ui),
        });
        dialogs::show(self, &ctx);
        self.handle_dropped_files(&ctx);
        self.toasts(&ctx);
    }
}
