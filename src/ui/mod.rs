//! Main window laid out like Prism Launcher: toolbar on top, instance icons in the middle,
//! instance actions on the right, status bar at the bottom.

mod dialogs;
mod edit;
mod icons;
mod settings;
mod theme;

use eframe::egui::{self, Color32, RichText};
use std::collections::{BTreeMap, HashMap, HashSet};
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
use crate::{paths, util};

pub use edit::EditPage;
pub use settings::SettingsPage;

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

/// One launch of an instance. Kept after the game exits so its log stays viewable.
pub struct Session {
    pub progress: Arc<Progress>,
    pub log: Arc<LogBuffer>,
    pub pid: Option<u32>,
    pub started: Instant,
    pub running: bool,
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
    pub icons: icons::IconCache,

    pub manifest: Option<VersionManifest>,
    pub manifest_error: Option<String>,
    pub fabric_loaders: HashMap<String, Res<Vec<LoaderInfo>>>,
    fabric_pending: HashSet<String>,

    pub javas: Vec<JavaInstall>,
    pub java_scanning: bool,
    pub java_installing: bool,

    pub sessions: HashMap<String, Session>,

    pub edit: Option<edit::EditState>,
    pub settings: Option<SettingsPage>,
    pub dialog: Option<dialogs::Dialog>,

    pub login: LoginState,
    pub offline_name: String,

    pub mods: HashMap<String, Vec<ModEntry>>,
    pub mods_loading: HashSet<String>,
    pub updates: HashMap<String, Vec<(ModEntry, Version)>>,
    pub update_busy: HashSet<String>,

    pub search_query: String,
    pub search_for: String,
    pub search_results: Option<Res<SearchResponse>>,
    pub search_generation: u64,
    pub search_offset: u32,
    pub installing: HashSet<String>,

    toasts: Vec<Toast>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: tokio::runtime::Handle) -> Self {
        theme::apply(&cc.egui_ctx);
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
            icons: icons::IconCache::default(),
            manifest: None,
            manifest_error: None,
            fabric_loaders: HashMap::new(),
            fabric_pending: HashSet::new(),
            javas: Vec::new(),
            java_scanning: false,
            java_installing: false,
            sessions: HashMap::new(),
            edit: None,
            settings: None,
            dialog: None,
            login: LoginState::Idle,
            offline_name: String::new(),
            mods: HashMap::new(),
            mods_loading: HashSet::new(),
            updates: HashMap::new(),
            update_busy: HashSet::new(),
            search_query: String::new(),
            search_for: String::new(),
            search_results: None,
            search_generation: 0,
            search_offset: 0,
            installing: HashSet::new(),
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
        if self
            .edit
            .as_ref()
            .is_some_and(|e| !self.instances.iter().any(|i| i.id == e.inst))
        {
            self.edit = None;
        }
    }

    pub fn instance(&self, id: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.id == id)
    }

    /// Changes an instance's config and saves it.
    pub fn update_instance(&mut self, id: &str, f: impl FnOnce(&mut InstanceConfig)) {
        let Some(inst) = self.instances.iter_mut().find(|i| i.id == id) else {
            return;
        };
        f(&mut inst.cfg);
        if let Err(e) = inst.save() {
            let msg = format!("{e:#}");
            self.toast(msg, true);
        }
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

    pub fn open_edit(&mut self, id: &str, page: EditPage) {
        self.edit = Some(edit::EditState::new(id, page));
    }

    pub fn launch(&mut self, id: &str, verify: bool) {
        if self.is_running(id) {
            return;
        }
        let Some(inst) = self.instance(id).cloned() else {
            return;
        };
        let Some(account) = self.accounts.selected().cloned() else {
            self.toast("Add an account first.", true);
            self.settings = Some(SettingsPage::Accounts);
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
                if let Ok(list) = &result {
                    dialogs::loaders_arrived(self, &game, list);
                    edit::loaders_arrived(self, &game, list);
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
                self.update_instance(&inst, |c| {
                    c.last_played = Some(chrono::Utc::now().timestamp())
                });
                if self.cfg.show_log_on_launch {
                    self.open_edit(&inst, EditPage::Log);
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
                self.update_instance(&inst, |c| c.play_time_secs += played);
                match result {
                    Err(e) => {
                        self.toast(e, true);
                        self.open_edit(&inst, EditPage::Log);
                    }
                    Ok(code) if code != 0 => {
                        self.toast(format!("Game exited with code {code}"), true);
                        self.open_edit(&inst, EditPage::Log);
                    }
                    Ok(_) => {}
                }
            }
        }
    }

    // ---- main window ----

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        // Flat toolbar buttons that only show a frame on hover, as in Prism.
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.weak_bg_fill = Color32::TRANSPARENT;
        w.inactive.bg_stroke = egui::Stroke::NONE;
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new("➕  Add Instance").frame(false))
                .clicked()
            {
                self.dialog = Some(dialogs::Dialog::new_instance(self));
            }
            ui.separator();
            ui.menu_button("📁  Folders", |ui| {
                if ui.button("View Instance Folder").clicked() {
                    util::open_path(&paths::instances());
                }
                if ui.button("View Launcher Root Folder").clicked() {
                    util::open_path(paths::root());
                }
                if ui.button("View Java Folder").clicked() {
                    util::open_path(&paths::java());
                }
                if ui.button("View Icons Folder").clicked() {
                    util::open_path(&paths::icons());
                }
            });
            ui.separator();
            if ui
                .add(egui::Button::new("⚙  Settings").frame(false))
                .clicked()
            {
                self.settings = Some(SettingsPage::Launcher);
            }
            ui.separator();
            ui.menu_button("❓  Help", |ui| {
                if ui.button("Source code").clicked() {
                    let _ = open::that_detached("https://github.com/Teslicek/TxLauncher");
                }
                if ui.button("Reload instances").clicked() {
                    self.reload_instances();
                }
                ui.label(
                    RichText::new(format!("{} {}", paths::APP_NAME, paths::APP_VERSION))
                        .color(theme::DIM_TEXT),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = match self.accounts.selected() {
                    Some(a) => format!("👤  {}", a.name),
                    None => "👤  Accounts".to_string(),
                };
                let mut pick = None;
                let mut manage = false;
                ui.menu_button(label, |ui| {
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
                    if !self.accounts.accounts.is_empty() {
                        ui.separator();
                    }
                    if ui.button("Manage Accounts...").clicked() {
                        manage = true;
                        ui.close();
                    }
                });
                if let Some(uuid) = pick {
                    self.accounts.selected = Some(uuid);
                    self.save_accounts();
                }
                if manage {
                    self.settings = Some(SettingsPage::Accounts);
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            match self.selected.as_deref().and_then(|id| self.instance(id)) {
                Some(inst) => match self.sessions.get(&inst.id).filter(|s| s.running) {
                    Some(s) if s.pid.is_some() => {
                        ui.label(format!(
                            "{} is running ({} this session).",
                            inst.cfg.name,
                            util::format_duration(s.started.elapsed().as_secs())
                        ));
                    }
                    Some(s) => {
                        ui.label(s.progress.label());
                    }
                    None => {
                        ui.label(format!(
                            "Minecraft {}, {}, played for {}.",
                            inst.cfg.game_version,
                            inst.cfg.loader.label(),
                            util::format_duration(inst.cfg.play_time_secs)
                        ));
                    }
                },
                None => {
                    ui.label("No instance selected");
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let total: u64 = self.instances.iter().map(|i| i.cfg.play_time_secs).sum();
                ui.label(format!("Total playtime: {}", util::format_duration(total)));
            });
        });
    }

    fn instance_grid(&mut self, ui: &mut egui::Ui) {
        // Ungrouped (None) sorts first, like Prism.
        let mut groups: BTreeMap<Option<String>, Vec<usize>> = BTreeMap::new();
        for (i, inst) in self.instances.iter().enumerate() {
            groups
                .entry(inst.cfg.group.clone().filter(|g| !g.is_empty()))
                .or_default()
                .push(i);
        }
        for list in groups.values_mut() {
            list.sort_by_key(|&i| self.instances[i].cfg.name.to_lowercase());
        }

        let mut select = None;
        let mut launch = None;
        let mut toggle_group = None;
        let mut menu_action = None;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.add_space(4.0);
                for (group, list) in &groups {
                    let collapsed = group
                        .as_ref()
                        .is_some_and(|g| self.cfg.collapsed_groups.contains(g));
                    if let Some(name) = group {
                        // One clickable strip for the whole header: arrow, name, then a rule to the edge.
                        let (rect, resp) =
                            ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
                        let painter = ui.painter_at(rect);
                        let arrow = if collapsed { "⏵" } else { "⏷" };
                        let text = painter.text(
                            egui::pos2(rect.left() + 4.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            format!("{arrow} {name}"),
                            egui::FontId::proportional(14.0),
                            if resp.hovered() { theme::HIGHLIGHT } else { theme::TEXT },
                        );
                        painter.hline(
                            text.right() + 8.0..=rect.right() - 8.0,
                            rect.center().y,
                            egui::Stroke::new(1.0, Color32::from_gray(80)),
                        );
                        if resp.clicked() {
                            toggle_group = Some(name.clone());
                        }
                    }
                    if collapsed {
                        continue;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                        for &i in list {
                            let inst = self.instances[i].clone();
                            let resp = self.tile(ui, &inst);
                            if resp.clicked() {
                                select = Some(inst.id.clone());
                            }
                            if resp.double_clicked() {
                                launch = Some(inst.id.clone());
                            }
                            let running = self.is_running(&inst.id);
                            resp.context_menu(|ui| {
                                select = Some(inst.id.clone());
                                if let Some(a) = instance_actions(ui, running, false) {
                                    menu_action = Some((inst.id.clone(), a));
                                    ui.close();
                                }
                            });
                        }
                    });
                    ui.add_space(8.0);
                }
                if self.instances.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("No instances yet. Use \"Add Instance\" to create one.")
                                .color(theme::DIM_TEXT),
                        );
                    });
                }
            });

        if let Some(g) = toggle_group {
            if let Some(pos) = self.cfg.collapsed_groups.iter().position(|x| *x == g) {
                self.cfg.collapsed_groups.remove(pos);
            } else {
                self.cfg.collapsed_groups.push(g);
            }
            self.save_config();
        }
        if let Some(id) = select {
            self.selected = Some(id);
        }
        if let Some(id) = launch {
            self.launch(&id, false);
        }
        if let Some((id, action)) = menu_action {
            self.run_action(&id, action);
        }
    }

    fn tile(&mut self, ui: &mut egui::Ui, inst: &Instance) -> egui::Response {
        const W: f32 = 100.0;
        const H: f32 = 94.0;
        const ICON: f32 = 48.0;
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(W, H), egui::Sense::click());
        let selected = self.selected.as_deref() == Some(inst.id.as_str());
        let painter = ui.painter_at(rect);
        if resp.hovered() && !selected {
            painter.rect_filled(rect, 3.0, Color32::from_white_alpha(10));
        }
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.center().x, rect.top() + 6.0 + ICON / 2.0),
            egui::vec2(ICON, ICON),
        );
        if selected {
            painter.rect_filled(
                icon_rect.expand(3.0),
                3.0,
                theme::HIGHLIGHT.gamma_multiply(0.45),
            );
        }
        let tex = self.icons.get(ui.ctx(), &inst.cfg.icon);
        painter.image(
            tex,
            icon_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        if self.is_running(&inst.id) {
            let c = icon_rect.right_bottom() - egui::vec2(6.0, 6.0);
            painter.circle(
                c,
                6.0,
                Color32::from_rgb(60, 200, 60),
                egui::Stroke::new(1.5, Color32::BLACK),
            );
        }

        let mut job = egui::text::LayoutJob::simple(
            inst.cfg.name.clone(),
            egui::FontId::proportional(13.0),
            if selected {
                Color32::BLACK
            } else {
                theme::TEXT
            },
            W - 6.0,
        );
        job.wrap.max_rows = 2;
        job.wrap.overflow_character = Some('…');
        job.halign = egui::Align::Center;
        let galley = painter.layout_job(job);
        let text_pos = egui::pos2(rect.center().x, icon_rect.bottom() + 7.0);
        if selected {
            let r = egui::Rect::from_center_size(
                egui::pos2(rect.center().x, text_pos.y + galley.size().y / 2.0),
                galley.size() + egui::vec2(6.0, 2.0),
            );
            painter.rect_filled(r, 2.0, theme::HIGHLIGHT);
        }
        painter.galley(text_pos, galley, theme::TEXT);
        resp.on_hover_text(format!(
            "{}\nMinecraft {} ({})",
            inst.cfg.name,
            inst.cfg.game_version,
            inst.cfg.loader.label()
        ))
    }

    fn instance_panel(&mut self, ui: &mut egui::Ui) {
        let Some(inst) = self
            .selected
            .as_deref()
            .and_then(|id| self.instance(id))
            .cloned()
        else {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No instance selected").color(theme::DIM_TEXT))
            });
            return;
        };
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            let tex = self.icons.get(ui.ctx(), &inst.cfg.icon);
            let img = egui::Image::new((tex, egui::vec2(64.0, 64.0)));
            if ui
                .add(egui::Button::image(img).frame(false))
                .on_hover_text("Change icon")
                .clicked()
            {
                self.dialog = Some(dialogs::Dialog::Icon {
                    inst: inst.id.clone(),
                });
            }
            if ui
                .add(
                    egui::Button::new(RichText::new(&inst.cfg.name).strong())
                        .frame(false)
                        .wrap(),
                )
                .on_hover_text("Rename")
                .clicked()
            {
                self.dialog = Some(dialogs::Dialog::Rename {
                    inst: inst.id.clone(),
                    name: inst.cfg.name.clone(),
                });
            }
        });
        ui.add_space(6.0);
        ui.separator();
        if let Some(action) = instance_actions(ui, self.is_running(&inst.id), true) {
            self.run_action(&inst.id, action);
        }
    }

    fn run_action(&mut self, id: &str, action: Action) {
        let Some(inst) = self.instance(id).cloned() else {
            return;
        };
        match action {
            Action::Launch => self.launch(id, false),
            Action::Kill => {
                if let Some(pid) = self.sessions.get(id).and_then(|s| s.pid) {
                    launch::kill(pid);
                }
            }
            Action::Edit => self.open_edit(id, EditPage::Version),
            Action::Group => {
                self.dialog = Some(dialogs::Dialog::Group {
                    inst: id.to_string(),
                    group: inst.cfg.group.clone().unwrap_or_default(),
                })
            }
            Action::Folder => util::open_path(&inst.game_dir()),
            Action::Copy => {
                self.dialog = Some(dialogs::Dialog::Copy {
                    inst: id.to_string(),
                    name: format!("{} (copy)", inst.cfg.name),
                })
            }
            Action::Delete => {
                self.dialog = Some(dialogs::Dialog::Delete {
                    inst: id.to_string(),
                })
            }
            Action::Shortcut => match dialogs::create_shortcut(&inst) {
                Ok(()) => self.toast("Shortcut created on the desktop", false),
                Err(e) => self.toast(format!("{e:#}"), true),
            },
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
            .anchor(egui::Align2::RIGHT_BOTTOM, [-190.0, -36.0])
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

#[derive(Clone, Copy)]
enum Action {
    Launch,
    Kill,
    Edit,
    Group,
    Folder,
    Copy,
    Delete,
    Shortcut,
}

/// The instance buttons, shared by the right-hand panel and the right-click menu.
fn instance_actions(ui: &mut egui::Ui, running: bool, full_width: bool) -> Option<Action> {
    let mut picked = None;
    let mut item = |ui: &mut egui::Ui, text: &str, enabled: bool, action: Action| {
        let mut button = egui::Button::new(text);
        if full_width {
            button = button.min_size(egui::vec2(ui.available_width(), 26.0));
        }
        if ui.add_enabled(enabled, button).clicked() {
            picked = Some(action);
        }
    };
    item(ui, "▶  Launch", !running, Action::Launch);
    item(ui, "⏹  Kill", running, Action::Kill);
    if full_width {
        ui.add_space(4.0);
    } else {
        ui.separator();
    }
    item(ui, "✏  Edit...", true, Action::Edit);
    item(ui, "🗀  Change Group...", true, Action::Group);
    item(ui, "📁  Folder", true, Action::Folder);
    item(ui, "🗐  Copy...", true, Action::Copy);
    item(ui, "🗑  Delete", !running, Action::Delete);
    if cfg!(windows) {
        item(ui, "🔗  Create Shortcut", true, Action::Shortcut);
    }
    picked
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
        egui::Panel::top("toolbar")
            .frame(
                egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(2.0);
            self.status_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::right("instance_panel")
            .exact_size(180.0)
            .show(ui, |ui| self.instance_panel(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BASE)
                    .inner_margin(egui::Margin::same(6)),
            )
            .show(ui, |ui| self.instance_grid(ui));

        edit::window(self, &ctx);
        settings::window(self, &ctx);
        dialogs::show(self, &ctx);
        self.toasts(&ctx);
    }
}
