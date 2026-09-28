mod instance_page;
mod pages;

use eframe::egui::{self, Color32, RichText};
use std::collections::{HashMap, HashSet};
use std::future::Future;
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
use crate::mods::ModEntry;
use crate::mojang::VersionManifest;
use crate::net::Progress;
use crate::paths;

type Res<T> = Result<T, String>;

fn err_str(e: anyhow::Error) -> String {
    format!("{e:#}")
}

pub enum Msg {
    Manifest(Res<VersionManifest>),
    FabricLoaders {
        game: String,
        result: Res<Vec<LoaderInfo>>,
    },
    JavaScan(Vec<JavaInstall>),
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
        project: String,
        result: Res<Vec<String>>,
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
        inst: String,
        pid: u32,
    },
    Exited {
        inst: String,
        result: Res<i32>,
    },
}

#[derive(PartialEq, Clone, Copy)]
pub enum Page {
    Instance,
    Accounts,
    Java,
    Settings,
}

#[derive(PartialEq, Clone, Copy)]
pub enum InstTab {
    Overview,
    Mods,
    Browse,
    Logs,
    Settings,
}

/// One launch of an instance. Kept after the game exits so its log stays viewable.
pub struct Session {
    pub progress: Arc<Progress>,
    pub log: Arc<LogBuffer>,
    pub pid: Option<u32>,
    pub started: Instant,
    pub running: bool,
}

pub struct NewInstance {
    pub name: String,
    pub version: String,
    pub fabric: bool,
    pub loader_version: String,
    pub filter: String,
    pub snapshots: bool,
}

pub enum LoginState {
    Idle,
    Requesting,
    Waiting(DeviceCode),
}

pub struct Toast {
    text: String,
    error: bool,
    at: Instant,
}

pub struct App {
    rt: tokio::runtime::Handle,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    ctx: egui::Context,

    pub cfg: Config,
    pub accounts: AccountStore,
    pub instances: Vec<Instance>,
    pub selected: Option<String>,
    pub page: Page,
    pub tab: InstTab,

    pub manifest: Option<VersionManifest>,
    pub manifest_error: Option<String>,
    pub fabric_loaders: HashMap<String, Res<Vec<LoaderInfo>>>,
    fabric_pending: HashSet<String>,

    pub javas: Vec<JavaInstall>,
    pub java_scanning: bool,
    pub java_installing: bool,

    pub sessions: HashMap<String, Session>,
    pub new_instance: Option<NewInstance>,
    pub edit: Option<(String, InstanceConfig)>,
    pub confirm_delete: Option<String>,

    pub login: LoginState,
    pub offline_name: String,

    pub mods: HashMap<String, Vec<ModEntry>>,
    pub mods_loading: HashSet<String>,
    pub mod_filter: String,
    pub updates: HashMap<String, Vec<(ModEntry, Version)>>,
    pub update_busy: HashSet<String>,

    pub search_query: String,
    pub search_for: String,
    pub search_results: Option<Res<SearchResponse>>,
    pub search_generation: u64,
    pub search_offset: u32,
    pub installing: HashSet<String>,

    pub log_filter: String,
    pub log_follow: bool,
    pub log_file: Option<(String, Vec<String>)>,

    toasts: Vec<Toast>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: tokio::runtime::Handle) -> Self {
        let (tx, rx) = channel();
        let instances = Instance::load_all();
        let mut app = Self {
            rt,
            tx,
            rx,
            ctx: cc.egui_ctx.clone(),
            cfg: Config::load(),
            accounts: AccountStore::load(),
            selected: instances.first().map(|i| i.id.clone()),
            instances,
            page: Page::Instance,
            tab: InstTab::Overview,
            manifest: None,
            manifest_error: None,
            fabric_loaders: HashMap::new(),
            fabric_pending: HashSet::new(),
            javas: Vec::new(),
            java_scanning: false,
            java_installing: false,
            sessions: HashMap::new(),
            new_instance: None,
            edit: None,
            confirm_delete: None,
            login: LoginState::Idle,
            offline_name: String::new(),
            mods: HashMap::new(),
            mods_loading: HashSet::new(),
            mod_filter: String::new(),
            updates: HashMap::new(),
            update_busy: HashSet::new(),
            search_query: String::new(),
            search_for: String::new(),
            search_results: None,
            search_generation: 0,
            search_offset: 0,
            installing: HashSet::new(),
            log_filter: String::new(),
            log_follow: true,
            log_file: None,
            toasts: Vec::new(),
        };
        app.load_manifest();
        app
    }

    /// Runs `fut` on the tokio runtime and delivers its message to the UI thread.
    pub fn spawn(&self, fut: impl Future<Output = Msg> + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let _ = tx.send(fut.await);
            ctx.request_repaint();
        });
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toasts.push(Toast {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    pub fn load_manifest(&mut self) {
        self.manifest_error = None;
        self.spawn(async { Msg::Manifest(crate::mojang::manifest().await.map_err(err_str)) });
    }

    pub fn request_fabric_loaders(&mut self, game: &str) {
        if self.fabric_loaders.contains_key(game) || !self.fabric_pending.insert(game.to_string()) {
            return;
        }
        let game = game.to_string();
        self.spawn(async move {
            let result = crate::fabric::loader_versions(&game).await.map_err(err_str);
            Msg::FabricLoaders { game, result }
        });
    }

    pub fn scan_java(&mut self) {
        if self.java_scanning {
            return;
        }
        self.java_scanning = true;
        self.spawn(async { Msg::JavaScan(crate::java::scan().await) });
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
        self.instances = Instance::load_all();
        if self
            .selected
            .as_ref()
            .is_none_or(|s| !self.instances.iter().any(|i| &i.id == s))
        {
            self.selected = self.instances.first().map(|i| i.id.clone());
        }
    }

    pub fn instance(&self, id: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.id == id)
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|s| s.running)
    }

    pub fn refresh_mods(&mut self, inst: &Instance) {
        if !self.mods_loading.insert(inst.id.clone()) {
            return;
        }
        let dir = inst.mods_dir();
        let id = inst.id.clone();
        self.spawn(async move {
            let mods = tokio::task::spawn_blocking(move || crate::mods::list(&dir))
                .await
                .unwrap_or_default();
            Msg::ModList { inst: id, mods }
        });
    }

    pub fn launch(&mut self, id: &str, verify: bool) {
        if self.is_running(id) {
            return;
        }
        let Some(inst) = self.instance(id).cloned() else {
            return;
        };
        let Some(account) = self.accounts.selected().cloned() else {
            self.toast("Add an account first (Accounts page).", true);
            self.page = Page::Accounts;
            return;
        };
        let session = Session {
            progress: Arc::new(Progress::default()),
            log: Arc::new(LogBuffer::with_file(&inst.launch_log())),
            pid: None,
            started: Instant::now(),
            running: true,
        };
        let (progress, log) = (session.progress.clone(), session.log.clone());
        self.sessions.insert(id.to_string(), session);
        self.log_file = None;

        let cfg = self.cfg.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let inst_id = id.to_string();
        self.spawn(async move {
            let result = async {
                let mut account = account;
                if account.needs_refresh() {
                    progress.stage("Refreshing login");
                    account = accounts::refresh(&cfg.msa_client_id, &account).await?;
                    let _ = tx.send(Msg::AccountRefreshed(account.clone()));
                }
                log.launcher(format!(
                    "Launching {} ({} {})",
                    inst.cfg.name,
                    inst.cfg.game_version,
                    inst.cfg.loader.label()
                ));
                let prepared =
                    launch::prepare(&inst, &account, &cfg, &progress, &log, verify).await?;
                progress.stage("Running");
                let started_id = inst_id.clone();
                launch::run(prepared, log.clone(), move |pid| {
                    let _ = tx.send(Msg::Started {
                        inst: started_id,
                        pid,
                    });
                    ctx.request_repaint();
                })
                .await
            }
            .await;
            if let Err(e) = &result {
                log.push(format!("Launch failed: {e:#}"), launch::Level::Error);
            }
            Msg::Exited {
                inst: inst_id,
                result: result.map_err(err_str),
            }
        });
    }

    fn handle(&mut self, msg: Msg, ctx: &egui::Context) {
        match msg {
            Msg::Manifest(Ok(m)) => self.manifest = Some(m),
            Msg::Manifest(Err(e)) => self.manifest_error = Some(e),
            Msg::FabricLoaders { game, result } => {
                self.fabric_pending.remove(&game);
                if let (Some(ni), Ok(list)) = (self.new_instance.as_mut(), &result)
                    && ni.version == game
                    && ni.loader_version.is_empty()
                {
                    ni.loader_version = list
                        .iter()
                        .find(|l| l.stable)
                        .or(list.first())
                        .map(|l| l.version.clone())
                        .unwrap_or_default();
                }
                self.fabric_loaders.insert(game, result);
            }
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
                let _ = open::that_detached(&code.verification_uri);
                let client_id = self.cfg.msa_client_id.clone();
                let c = code.clone();
                self.spawn(async move {
                    Msg::Login(
                        accounts::finish_device_login(&client_id, &c)
                            .await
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
                if generation == self.search_generation {
                    self.search_results = Some(result);
                }
            }
            Msg::ModList { inst, mods } => {
                self.mods_loading.remove(&inst);
                self.mods.insert(inst, mods);
            }
            Msg::ModsInstalled {
                inst,
                project,
                result,
            } => {
                self.installing.remove(&project);
                match result {
                    Ok(files) => self.toast(format!("Installed {}", files.join(", ")), false),
                    Err(e) => self.toast(e, true),
                }
                if let Some(i) = self.instance(&inst).cloned() {
                    self.refresh_mods(&i);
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
            Msg::Started { inst, pid } => {
                if let Some(s) = self.sessions.get_mut(&inst) {
                    s.pid = Some(pid);
                    s.started = Instant::now();
                }
                if let Some(i) = self.instances.iter_mut().find(|i| i.id == inst) {
                    i.cfg.last_played = Some(chrono::Utc::now().timestamp());
                    let _ = i.save();
                }
                if self.cfg.close_on_launch {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Msg::Exited { inst, result } => {
                let mut played = 0;
                if let Some(s) = self.sessions.get_mut(&inst) {
                    s.running = false;
                    if s.pid.is_some() {
                        played = s.started.elapsed().as_secs();
                    }
                    s.pid = None;
                }
                if let Some(i) = self.instances.iter_mut().find(|i| i.id == inst) {
                    i.cfg.play_time_secs += played;
                    let _ = i.save();
                }
                match result {
                    Err(e) => {
                        self.toast(e, true);
                        self.selected = Some(inst);
                        self.page = Page::Instance;
                        self.tab = InstTab::Logs;
                    }
                    Ok(code) if code != 0 => {
                        self.toast(format!("Game exited with code {code}. See Logs."), true);
                    }
                    Ok(_) => {}
                }
            }
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(paths::APP_NAME);
            ui.separator();
            for (page, label) in [
                (Page::Instance, "Instances"),
                (Page::Accounts, "Accounts"),
                (Page::Java, "Java"),
                (Page::Settings, "Settings"),
            ] {
                if ui.selectable_label(self.page == page, label).clicked() {
                    self.page = page;
                    if page == Page::Java && self.javas.is_empty() {
                        self.scan_java();
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let current = self
                    .accounts
                    .selected()
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "No account".into());
                let mut pick = None;
                egui::ComboBox::from_id_salt("account")
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for a in &self.accounts.accounts {
                            let label = if a.is_microsoft() {
                                a.name.clone()
                            } else {
                                format!("{} (offline)", a.name)
                            };
                            if ui
                                .selectable_label(
                                    self.accounts.selected().is_some_and(|s| s.uuid == a.uuid),
                                    label,
                                )
                                .clicked()
                            {
                                pick = Some(a.uuid.clone());
                            }
                        }
                        if ui.button("Manage accounts...").clicked() {
                            self.page = Page::Accounts;
                        }
                    });
                if let Some(uuid) = pick {
                    self.accounts.selected = Some(uuid);
                    self.save_accounts();
                }
            });
        });
    }

    fn instance_list(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        if ui
            .add_sized(
                [ui.available_width(), 28.0],
                egui::Button::new("+ New instance"),
            )
            .clicked()
        {
            let version = self
                .manifest
                .as_ref()
                .map(|m| m.latest.release.clone())
                .unwrap_or_default();
            self.new_instance = Some(NewInstance {
                name: String::new(),
                version,
                fabric: true,
                loader_version: String::new(),
                filter: String::new(),
                snapshots: self.cfg.show_snapshots,
            });
        }
        ui.add_space(4.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut clicked = None;
            let mut play = None;
            for inst in &self.instances {
                let running = self.is_running(&inst.id);
                let selected = self.selected.as_deref() == Some(inst.id.as_str())
                    && self.page == Page::Instance;
                let resp = egui::Frame::group(ui.style())
                    .fill(if selected {
                        ui.visuals().selection.bg_fill.gamma_multiply(0.4)
                    } else {
                        Color32::TRANSPARENT
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&inst.cfg.name).strong());
                                ui.label(
                                    RichText::new(format!(
                                        "{} {}",
                                        inst.cfg.game_version,
                                        inst.cfg.loader.label()
                                    ))
                                    .small()
                                    .weak(),
                                );
                            });
                            if running {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new("running")
                                                .small()
                                                .color(Color32::LIGHT_GREEN),
                                        );
                                    },
                                );
                            }
                        });
                    })
                    .response
                    .interact(egui::Sense::click());
                if resp.clicked() {
                    clicked = Some(inst.id.clone());
                }
                if resp.double_clicked() {
                    play = Some(inst.id.clone());
                }
            }
            if let Some(id) = clicked {
                if self.selected.as_ref() != Some(&id) {
                    self.edit = None;
                    self.log_file = None;
                }
                self.selected = Some(id);
                self.page = Page::Instance;
            }
            if let Some(id) = play {
                self.launch(&id, false);
            }
        });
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
                            ui.visuals().text_color()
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

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg, ctx);
        }
        if self.sessions.values().any(|s| s.running) {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::left("instances")
            .resizable(true)
            .default_size(230.0)
            .show(ui, |ui| self.instance_list(ui));
        egui::CentralPanel::default().show(ui, |ui| match self.page {
            Page::Instance => instance_page::show(self, ui),
            Page::Accounts => pages::accounts(self, ui),
            Page::Java => pages::java(self, ui),
            Page::Settings => pages::settings(self, ui),
        });
        pages::new_instance_window(self, &ctx);
        pages::confirm_delete_window(self, &ctx);
        self.toasts(&ctx);
    }
}
