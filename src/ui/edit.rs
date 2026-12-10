//! The selected instance, shown in the main window: a header with the launch controls and the
//! running copies, then Prism's page list (Version, Mods, logs, Settings) and the page itself.

use egui::{self, Color32, RichText};
use std::collections::HashSet;
use std::io::Read;
use std::path::PathBuf;

use super::dialogs::{page_row, table_header, table_row};
use super::{Action, App, Msg, err_str, theme};
use crate::fabric::LoaderInfo;
use crate::instance::{Instance, Loader};
use crate::launch::{self, Level};
use crate::packs::Kind;
use crate::{modrinth, util, validate};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditPage {
    Version,
    Mods,
    ResourcePacks,
    ShaderPacks,
    Worlds,
    Servers,
    Log,
    OtherLogs,
    Settings,
}

const PAGES: &[(EditPage, &str)] = &[
    (EditPage::Version, "🗋  Version"),
    (EditPage::Mods, "🔧  Mods"),
    (EditPage::ResourcePacks, "🖼  Resource packs"),
    (EditPage::ShaderPacks, "☀  Shader packs"),
    (EditPage::Worlds, "🌍  Worlds"),
    (EditPage::Servers, "🔗  Servers"),
    (EditPage::Log, "🖹  Minecraft log"),
    (EditPage::OtherLogs, "🗐  Other logs"),
    (EditPage::Settings, "⚙  Settings"),
];

pub struct VersionDraft {
    game: String,
    fabric: bool,
    loader: String,
    snapshots: bool,
}

pub struct EditState {
    pub page: EditPage,
    /// Which run's output the Minecraft Log page shows.
    pub log_run: Option<u64>,
    mod_filter: String,
    selected_mods: HashSet<PathBuf>,
    /// Selection and filter on the Resource/Shader Packs and Worlds pages.
    pub selected_files: HashSet<PathBuf>,
    pub files_filter: String,
    log_filter: String,
    log_follow: bool,
    /// "Bottom" was clicked: the next frame scrolls the log to its end.
    log_jump: bool,
    log_file: Option<LoadedLog>,
    /// The log file last picked on Other Logs; it's read in the background.
    log_request: Option<PathBuf>,
    log_files: Option<Vec<PathBuf>>,
    log_generation: u64,
    live_filter: FilterCache,
    file_filter: FilterCache,
    /// What's selected in the Minecraft log and in Other logs.
    live_selection: LogSelection,
    file_selection: LogSelection,
    version: Option<VersionDraft>,
    /// The Servers page's list, read on each visit.
    pub servers: Option<Result<crate::servers::ServerList, String>>,
    pub selected_server: Option<usize>,
}

impl Default for EditState {
    fn default() -> Self {
        Self {
            page: EditPage::Version,
            log_run: None,
            mod_filter: String::new(),
            selected_mods: HashSet::new(),
            selected_files: HashSet::new(),
            files_filter: String::new(),
            log_filter: String::new(),
            log_follow: true,
            log_jump: false,
            log_file: None,
            log_request: None,
            log_files: None,
            log_generation: 0,
            live_filter: FilterCache::default(),
            file_filter: FilterCache::default(),
            live_selection: LogSelection::default(),
            file_selection: LogSelection::default(),
            version: None,
            servers: None,
            selected_server: None,
        }
    }
}

impl EditState {
    /// Clears per-instance state when another instance is selected; the open page stays.
    pub fn reset(&mut self) {
        let page = self.page;
        *self = Self {
            page,
            ..Self::default()
        };
    }

    /// Shows a log file read in the background, unless another one was picked since.
    pub fn log_file_read(&mut self, path: PathBuf, result: Result<Vec<(String, Level)>, String>) {
        if self.log_request.as_ref() != Some(&path) {
            return;
        }
        let lines = match result {
            Ok(lines) => lines,
            Err(e) => vec![(format!("Couldn't read this log: {e}"), Level::Error)],
        };
        self.log_generation += 1;
        self.log_file = Some(LoadedLog {
            name: file_name(&path),
            lines,
            generation: self.log_generation,
        });
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string()
}

/// The kind of files a page lists, if it lists files.
pub fn page_kind(page: EditPage) -> Option<Kind> {
    match page {
        EditPage::Mods => Some(Kind::Mods),
        EditPage::ResourcePacks => Some(Kind::ResourcePacks),
        EditPage::ShaderPacks => Some(Kind::ShaderPacks),
        EditPage::Worlds => Some(Kind::Worlds),
        _ => None,
    }
}

pub fn loaders_arrived(app: &mut App, game: &str, list: &[LoaderInfo]) {
    if let Some(d) = app.edit.version.as_mut()
        && d.game == game
        && d.loader.is_empty()
    {
        d.loader = list
            .iter()
            .find(|l| l.stable)
            .or(list.first())
            .map(|l| l.version.clone())
            .unwrap_or_default();
    }
}

pub fn page_title(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).size(17.0).strong());
    ui.separator();
}

/// Full-width button for the right-hand button column used on several pages.
pub fn side_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(text).min_size(egui::vec2(ui.available_width(), theme::BUTTON_HEIGHT)),
    )
    .clicked()
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some(inst) = app
        .selected
        .as_deref()
        .and_then(|id| app.instance(id))
        .cloned()
    else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Use \"Add instance\" to create an instance.").color(theme::DIM_TEXT),
            )
        });
        return;
    };
    header(app, ui, &inst);
    ui.add_space(4.0);

    egui::SidePanel::left("pages")
        .exact_width(160.0)
        .frame(
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .inner_margin(4),
        )
        .show_inside(ui, |ui| {
            theme::no_gaps(ui);
            let fabric = matches!(inst.cfg.loader, Loader::Fabric { .. });
            for (page, label) in PAGES {
                if *page == EditPage::Mods && !fabric {
                    continue;
                }
                if page_row(ui, app.edit.page == *page, label).clicked() {
                    if app.edit.page != *page {
                        app.edit.selected_files.clear();
                        app.edit.files_filter.clear();
                        // Files may have changed outside the launcher since the last visit.
                        if let Some(kind) = page_kind(*page) {
                            app.refresh_kind(&inst, kind);
                        }
                    }
                    app.edit.page = *page;
                    // Re-read log files and servers on each visit; the game changes them.
                    app.edit.log_files = None;
                    app.edit.servers = None;
                }
            }
        });
    if app.edit.page == EditPage::Mods && !matches!(inst.cfg.loader, Loader::Fabric { .. }) {
        app.edit.page = EditPage::Version;
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::new().inner_margin(egui::Margin {
            left: 10,
            ..Default::default()
        }))
        .show_inside(ui, |ui| match app.edit.page {
            EditPage::Version => version_page(app, ui, &inst),
            EditPage::Mods => mods_page(app, ui, &inst),
            EditPage::Log => log_page(app, ui, &inst),
            EditPage::OtherLogs => other_logs_page(app, ui, &inst),
            EditPage::Settings => settings_page(app, ui, &inst),
            EditPage::ResourcePacks => super::files::page(app, ui, &inst, Kind::ResourcePacks),
            EditPage::ShaderPacks => super::files::page(app, ui, &inst, Kind::ShaderPacks),
            EditPage::Worlds => super::files::page(app, ui, &inst, Kind::Worlds),
            EditPage::Servers => super::servers::page(app, ui, &inst),
        });
}

/// Icon, name and version on the left; Launch / Launch as on the right; running copies below.
fn header(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    let mut action = None;
    ui.horizontal(|ui| {
        let tex = app.icons.get(ui.ctx(), &inst.cfg.icon);
        let img = egui::Image::new((tex, egui::vec2(48.0, 48.0)));
        if ui
            .add(egui::Button::image(img).frame(false))
            .on_hover_text("Change icon")
            .clicked()
        {
            action = Some(Action::Icon);
        }
        ui.vertical(|ui| {
            ui.add_space(4.0);
            if ui
                .add(
                    egui::Label::new(RichText::new(&inst.cfg.name).size(19.0).strong())
                        .sense(egui::Sense::click()),
                )
                .on_hover_text("Rename")
                .clicked()
            {
                action = Some(Action::Rename);
            }
            ui.label(
                RichText::new(format!(
                    "Minecraft {}  ·  {}",
                    inst.cfg.game_version,
                    inst.cfg.loader.label()
                ))
                .color(theme::DIM_TEXT),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let accounts = app.account_heads();
            ui.menu_button(RichText::new("Launch as  ⏷").size(15.0), |ui| {
                theme::no_gaps(ui);
                if let Some(a) = super::launch_as_menu(ui, &accounts) {
                    action = Some(a);
                }
            });
            let mut open = None;
            ui.menu_button(RichText::new("📂  Folders  ⏷").size(15.0), |ui| {
                theme::no_gaps(ui);
                for (label, rel) in super::files::FOLDERS {
                    if ui.button(*label).clicked() {
                        open = Some(inst.game_dir().join(rel));
                    }
                }
                ui.separator();
                if ui.button("Instance folder").clicked() {
                    open = Some(inst.dir());
                }
            });
            if let Some(path) = open {
                super::files::open_folder(app, path);
            }
            let launch =
                egui::Button::new(RichText::new("▶  Launch").size(15.0).color(Color32::BLACK))
                    .fill(theme::HIGHLIGHT);
            let tip = app
                .accounts
                .selected()
                .map(|a| format!("Launch as {}", a.name))
                .unwrap_or_default();
            if ui
                .add(launch.min_size(egui::vec2(110.0, 30.0)))
                .on_hover_text(tip)
                .clicked()
            {
                action = Some(Action::Launch(None));
            }
        });
    });

    // One line per running copy, each with its own Kill button.
    // (run, account, pid, progress label, progress fraction)
    type RunLine = (u64, String, Option<u32>, String, Option<f32>);
    let runs: Vec<RunLine> = app
        .sessions
        .iter()
        .filter(|s| s.inst == inst.id && s.running)
        .map(|s| {
            (
                s.run,
                s.account.clone(),
                s.pid,
                s.progress.label(),
                s.progress.fraction(),
            )
        })
        .collect();
    let mut kill = None;
    let mut show_log = None;
    for (run, account, pid, label, fraction) in &runs {
        egui::Frame::new()
            .fill(theme::BASE)
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("▶ {account}"))
                            .color(theme::HIGHLIGHT)
                            .strong(),
                    );
                    if pid.is_some() {
                        ui.label(RichText::new("running").color(theme::DIM_TEXT));
                    } else {
                        ui.add(
                            egui::ProgressBar::new(fraction.unwrap_or(0.0))
                                .text(label.as_str())
                                .animate(fraction.is_none())
                                .desired_width(300.0),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(pid.is_some(), egui::Button::new("Kill"))
                            .clicked()
                        {
                            kill = Some(*run);
                        }
                        if ui.button("Log").clicked() {
                            show_log = Some(*run);
                        }
                    });
                });
            });
    }
    if let Some(r) = kill {
        app.kill(r);
    }
    if let Some(r) = show_log {
        app.edit.page = EditPage::Log;
        app.edit.log_run = Some(r);
    }
    if let Some(a) = action {
        app.run_action(&inst.id, a);
    }
}

// ---- Version ----

fn version_page(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    page_title(ui, "Version");
    let running = app.running_count(&inst.id) > 0;
    let mut action = None;
    egui::SidePanel::right("version_buttons")
        .exact_width(170.0)
        .show_inside(ui, |ui| {
            let fabric = matches!(inst.cfg.loader, Loader::Fabric { .. });
            if side_button(ui, "Change version...", !running) {
                action = Some("change");
            }
            if side_button(ui, "Install Fabric", !running && !fabric) {
                action = Some("fabric");
            }
            if side_button(ui, "Remove loader", !running && fabric) {
                action = Some("remove");
            }
            ui.add_space(8.0);
            if side_button(ui, "Repair and launch", !running) {
                action = Some("repair");
            }
            if side_button(ui, "Open .minecraft", true) {
                util::open_path(&inst.game_dir());
            }
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| {
            let mut dragged = false;
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (widths, d) = table_header(
                        ui,
                        &mut app.cfg,
                        "version",
                        &[],
                        &["Name", "Version"],
                        1,
                        &[220.0],
                    );
                    dragged = d;
                    table_row(ui, false, &["Minecraft", &inst.cfg.game_version], &widths);
                    if let Loader::Fabric { version } = &inst.cfg.loader {
                        table_row(ui, false, &["Fabric Loader", version], &widths);
                        table_row(
                            ui,
                            false,
                            &["Intermediary Mappings", &inst.cfg.game_version],
                            &widths,
                        );
                    }
                });
            if dragged {
                app.save_config();
            }
            ui.add_space(10.0);
            version_editor(app, ui, inst);
        });

    let Some(action) = action else { return };
    if action == "change" {
        app.ensure_manifest();
    }
    let edit = &mut app.edit;
    match action {
        "change" | "fabric" => {
            let (fabric, loader) = match &inst.cfg.loader {
                Loader::Fabric { version } => (true, version.clone()),
                Loader::Vanilla => (action == "fabric", String::new()),
            };
            edit.version = Some(VersionDraft {
                game: inst.cfg.game_version.clone(),
                fabric,
                loader,
                snapshots: false,
            });
        }
        "remove" => app.update_instance(&inst.id, |c| c.loader = Loader::Vanilla),
        "repair" => app.launch(&inst.id, None, true, None),
        _ => {}
    }
}

fn version_editor(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    let Some(draft) = app.edit.version.as_mut() else {
        return;
    };
    let mut want_loaders = None;
    let mut apply = false;
    let mut cancel = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(RichText::new("Change version").strong());
        egui::Grid::new("ver_edit")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                ui.label("Minecraft");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("ver_game")
                        .selected_text(&draft.game)
                        .height(300.0)
                        .show_ui(ui, |ui| {
                            theme::no_gaps(ui);
                            if let Some(m) = &app.manifest {
                                for v in m.versions.iter().filter(|v| {
                                    v.kind == "release" || (draft.snapshots && v.kind == "snapshot")
                                }) {
                                    if ui.selectable_label(draft.game == v.id, &v.id).clicked() {
                                        draft.game = v.id.clone();
                                        draft.loader.clear();
                                    }
                                }
                            }
                        });
                    theme::checkbox(ui, &mut draft.snapshots, "Snapshots");
                });
                ui.end_row();
                ui.label("Loader");
                ui.horizontal(|ui| {
                    ui.radio_value(&mut draft.fabric, false, "None");
                    ui.radio_value(&mut draft.fabric, true, "Fabric");
                });
                ui.end_row();
                if draft.fabric {
                    ui.label("Fabric version");
                    match app.fabric_loaders.get(&draft.game) {
                        Some(Ok(list)) if list.is_empty() => {
                            ui.label(
                                RichText::new("Not supported for this version")
                                    .color(Color32::LIGHT_RED),
                            );
                        }
                        Some(Ok(list)) => {
                            egui::ComboBox::from_id_salt("ver_loader")
                                .selected_text(&draft.loader)
                                .show_ui(ui, |ui| {
                                    theme::no_gaps(ui);
                                    for l in list.iter().take(50) {
                                        ui.selectable_value(
                                            &mut draft.loader,
                                            l.version.clone(),
                                            l.label(),
                                        );
                                    }
                                });
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new(e).color(Color32::LIGHT_RED));
                        }
                        None => {
                            want_loaders = Some(draft.game.clone());
                            ui.spinner();
                        }
                    }
                    ui.end_row();
                }
            });
        if inst.cfg.game_version != draft.game
            && app.mods.get(&inst.id).is_some_and(|m| !m.is_empty())
        {
            ui.label(
                RichText::new("Installed mods may not work on the new version.")
                    .color(Color32::from_rgb(230, 190, 80)),
            );
        }
        ui.horizontal(|ui| {
            apply = ui
                .add_enabled(
                    !draft.fabric || !draft.loader.is_empty(),
                    egui::Button::new("Apply"),
                )
                .clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });
    if let Some(g) = want_loaders {
        app.request_fabric_loaders(&g);
    }
    if apply {
        let draft = app.edit.version.take().unwrap();
        app.update_instance(&inst.id, |c| {
            c.game_version = draft.game;
            c.loader = if draft.fabric {
                Loader::Fabric {
                    version: draft.loader,
                }
            } else {
                Loader::Vanilla
            };
        });
    } else if cancel {
        app.edit.version = None;
    }
}

// ---- Mods ----

pub fn loader_name(inst: &Instance) -> &'static str {
    match inst.cfg.loader {
        Loader::Fabric { .. } => "fabric",
        Loader::Vanilla => "minecraft",
    }
}

fn mods_page(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    if app.browse.open && app.browse.kind == Kind::Mods {
        return super::browse::page(app, ui, inst);
    }
    page_title(ui, "Mods");
    if !app.mods.contains_key(&inst.id) {
        app.refresh_mods(inst);
    }
    let busy = app.update_busy.contains(&inst.id);
    // A running game keeps its mod jars open (and locked on Windows).
    let running = app.running_count(&inst.id) > 0;
    let list = app.mods.get(&inst.id).cloned().unwrap_or_default();
    let edit = &mut app.edit;
    let selected: Vec<_> = list
        .iter()
        .filter(|m| edit.selected_mods.contains(&m.path))
        .cloned()
        .collect();

    let mut action = None;
    let mut toggle_error = None;
    let mut resized = false;
    egui::SidePanel::right("mod_buttons")
        .exact_width(170.0)
        .show_inside(ui, |ui| {
            for (label, key, enabled) in [
                ("Download mods", "download", true),
                ("Add file...", "add", true),
                ("Delete", "remove", !running && !selected.is_empty()),
                ("Enable", "enable", !running && !selected.is_empty()),
                ("Disable", "disable", !running && !selected.is_empty()),
                ("Open folder", "folder", true),
                ("Check for updates", "check", !busy && !list.is_empty()),
                ("Refresh", "refresh", true),
            ] {
                if side_button(ui, label, enabled) {
                    action = Some(key);
                }
            }
            if busy || app.mods_loading.contains(&inst.id) {
                ui.spinner();
            }
            if running {
                ui.label(
                    RichText::new("Close the game to delete, enable or disable mods.")
                        .color(theme::DIM_TEXT),
                );
            }
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| {
            if let Some(updates) = app.updates.get(&inst.id).filter(|u| !u.is_empty()).cloned() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("{} updates available", updates.len())).strong(),
                    );
                    for (m, v) in updates.iter().take(6) {
                        ui.label(format!("{}  {} -> {}", m.name, m.version, v.version_number));
                    }
                    if updates.len() > 6 {
                        ui.label(format!("and {} more", updates.len() - 6));
                    }
                    if ui
                        .add_enabled(!busy && !running, egui::Button::new("Update all"))
                        .clicked()
                    {
                        action = Some("update");
                    }
                });
                ui.add_space(4.0);
            }
            let edit = &mut app.edit;
            ui.horizontal(|ui| {
                ui.label("Filter:");
                ui.add(
                    theme::text_field(&mut edit.mod_filter).desired_width(f32::INFINITY),
                );
            });
            let filter = edit.mod_filter.to_lowercase();
            let icons = &mut app.mod_icons;
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // Checkbox and icon, then Name (which takes the rest), Version and Authors.
                    let (widths, dragged) = table_header(
                        ui,
                        &mut app.cfg,
                        "mods",
                        &[28.0, 40.0],
                        &["Name", "Version", "Authors"],
                        0,
                        &[110.0, 140.0],
                    );
                    resized = dragged;
                    let widths: [f32; 5] = widths
                        .try_into()
                        .expect("two fixed and three titled columns");
                    let shown: Vec<&crate::mods::ModEntry> = list
                        .iter()
                        .filter(|m| {
                            filter.is_empty()
                                || m.name.to_lowercase().contains(&filter)
                                || m.file_name.to_lowercase().contains(&filter)
                                || m.authors.to_lowercase().contains(&filter)
                        })
                        .collect();
                    if list.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("  No mods. Use \"Download mods\" or \"Add file...\".")
                                .color(theme::DIM_TEXT),
                        );
                    }
                    egui::ScrollArea::vertical().auto_shrink(false).show_rows(
                        ui,
                        MOD_ROW,
                        shown.len(),
                        |ui, range| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for m in &shown[range] {
                                let is_sel = edit.selected_mods.contains(&m.path);
                                let resp = mod_row(ui, icons, m, is_sel, &widths);
                                if resp.clicked() {
                                    let on_box = resp
                                        .interact_pointer_pos()
                                        .is_some_and(|pos| pos.x < resp.rect.left() + 28.0);
                                    if on_box && running {
                                        toggle_error = Some(
                                            "Close the game before enabling or disabling mods."
                                                .into(),
                                        );
                                    } else if on_box {
                                        match crate::util::set_file_enabled(&m.path, !m.enabled) {
                                            // Renamed to or from .disabled: a selected mod stays
                                            // selected under its new name.
                                            Ok(path) => {
                                                if edit.selected_mods.remove(&m.path) {
                                                    edit.selected_mods.insert(path);
                                                }
                                            }
                                            Err(e) => toggle_error = Some(format!("{e:#}")),
                                        }
                                        action = Some("refresh");
                                    } else if ui.input(|i| i.modifiers.command) {
                                        if !edit.selected_mods.remove(&m.path) {
                                            edit.selected_mods.insert(m.path.clone());
                                        }
                                    } else {
                                        edit.selected_mods.clear();
                                        edit.selected_mods.insert(m.path.clone());
                                    }
                                }
                            }
                        },
                    );
                });
        });

    if let Some(e) = toggle_error {
        app.toast(e, true);
    }
    if resized {
        app.save_config();
    }
    match action {
        Some("download") => super::browse::open(app, inst, Kind::Mods),
        Some("add") => {
            let files = crate::sysdialog::pick_files("Add mod files", Some(("Mod", &["jar"])));
            app.add_files(inst, Some(Kind::Mods), files);
        }
        Some("remove") => {
            for m in &selected {
                if let Err(e) = crate::mods::delete(m) {
                    app.toast(format!("{e:#}"), true);
                }
            }
            app.edit.selected_mods.clear();
            app.refresh_mods(inst);
        }
        Some(a @ ("enable" | "disable")) => {
            for m in &selected {
                match crate::util::set_file_enabled(&m.path, a == "enable") {
                    // Renamed to or from .disabled; it stays selected under its new name.
                    Ok(path) => {
                        app.edit.selected_mods.remove(&m.path);
                        app.edit.selected_mods.insert(path);
                    }
                    Err(e) => app.toast(format!("{e:#}"), true),
                }
            }
            app.refresh_mods(inst);
        }
        Some("folder") => util::open_path(&inst.mods_dir()),
        Some("check") => check_updates(app, inst, list),
        Some("update") => apply_updates(app, inst),
        Some("refresh") => app.refresh_mods(inst),
        _ => {}
    }
}

const MOD_ROW: f32 = 38.0;

/// One row of the installed mods table: enabled box, icon, name over description, version and
/// authors.
fn mod_row(
    ui: &mut egui::Ui,
    icons: &mut std::collections::HashMap<
        usize,
        (std::sync::Arc<crate::mods::Icon>, egui::TextureHandle),
    >,
    m: &crate::mods::ModEntry,
    selected: bool,
    widths: &[f32; 5],
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), MOD_ROW),
        egui::Sense::click(),
    );
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 0.0, theme::HIGHLIGHT);
    } else if resp.hovered() {
        painter.rect_filled(rect, 0.0, Color32::from_white_alpha(12));
    }
    let (main, dim) = if selected {
        (Color32::BLACK, Color32::from_gray(40))
    } else if m.enabled {
        (theme::TEXT, theme::DIM_TEXT)
    } else {
        (Color32::from_gray(120), Color32::from_gray(95))
    };

    theme::check_box(
        &painter,
        egui::pos2(rect.left() + 14.0, rect.center().y),
        m.enabled,
        false,
    );

    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + widths[0] + 18.0, rect.center().y),
        egui::vec2(32.0, 32.0),
    );
    match &m.icon {
        Some(icon) => {
            let key = std::sync::Arc::as_ptr(icon) as usize;
            let tex = &icons
                .entry(key)
                .or_insert_with(|| {
                    let t = ui.ctx().load_texture(
                        format!("mod-icon-{key}"),
                        egui::ColorImage::from_rgba_unmultiplied(icon.size, &icon.rgba),
                        egui::TextureOptions::NEAREST,
                    );
                    (icon.clone(), t)
                })
                .1;
            // Keep the aspect ratio of non-square icons.
            let [w, h] = icon.size.map(|v| v as f32);
            let r = egui::Rect::from_center_size(
                icon_rect.center(),
                egui::vec2(32.0 * (w / h).min(1.0), 32.0 * (h / w).min(1.0)),
            );
            let tint = if m.enabled {
                Color32::WHITE
            } else {
                Color32::from_gray(110)
            };
            painter.image(
                tex.id(),
                r,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                tint,
            );
        }
        None => {
            painter.rect_filled(icon_rect.shrink(2.0), 3.0, Color32::from_gray(55));
        }
    }

    let mut x = rect.left() + widths[0] + widths[1] + 4.0;
    let name_clip = egui::Rect::from_min_max(
        egui::pos2(x, rect.top()),
        egui::pos2(x + widths[2] - 8.0, rect.bottom()),
    );
    let name_painter = painter.with_clip_rect(name_clip);
    name_painter.text(
        egui::pos2(x, rect.top() + 11.0),
        egui::Align2::LEFT_CENTER,
        &m.name,
        egui::FontId::proportional(13.5),
        main,
    );
    let second = if m.description.is_empty() {
        &m.file_name
    } else {
        &m.description
    };
    name_painter.text(
        egui::pos2(x, rect.top() + 27.0),
        egui::Align2::LEFT_CENTER,
        second,
        egui::FontId::proportional(11.5),
        dim,
    );
    x += widths[2];
    for (text, w) in [(&m.version, widths[3]), (&m.authors, widths[4])] {
        let clip = egui::Rect::from_min_max(
            egui::pos2(x, rect.top()),
            egui::pos2(x + w - 8.0, rect.bottom()),
        );
        painter.with_clip_rect(clip).text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(12.5),
            main,
        );
        x += w;
    }
    let tip = if m.description.is_empty() {
        m.file_name.clone()
    } else {
        format!("{}\n\n{}", m.description, m.file_name)
    };
    resp.on_hover_text(tip)
}

fn check_updates(app: &mut App, inst: &Instance, list: std::sync::Arc<Vec<crate::mods::ModEntry>>) {
    app.update_busy.insert(inst.id.clone());
    let (id, game, loader) = (
        inst.id.clone(),
        inst.cfg.game_version.clone(),
        loader_name(inst),
    );
    app.spawn(move || {
        let result = (|| {
            let list = crate::mods::with_hashes(&list);
            let hashes: Vec<String> = list
                .iter()
                .filter(|m| !m.sha1.is_empty())
                .map(|m| m.sha1.clone())
                .collect();
            let latest = modrinth::latest_for_hashes(&hashes, &game, loader)?;
            Ok(list
                .into_iter()
                .filter_map(|m| {
                    let v = latest.get(&m.sha1)?;
                    let file = v.primary_file()?;
                    (file.hashes.get("sha1") != Some(&m.sha1)).then(|| (m, v.clone()))
                })
                .collect())
        })();
        Msg::Updates {
            inst: id,
            result: result.map_err(err_str),
        }
    });
}

fn apply_updates(app: &mut App, inst: &Instance) {
    let Some(updates) = app.updates.get(&inst.id).cloned() else {
        return;
    };
    app.update_busy.insert(inst.id.clone());
    let (id, dir) = (inst.id.clone(), inst.mods_dir());
    app.spawn(move || {
        let result = (|| {
            let mut n = 0;
            for (m, v) in updates {
                let Some(file) = v.primary_file() else {
                    continue;
                };
                modrinth::download_file(file, &dir)?;
                if dir.join(&file.filename) != m.path {
                    let _ = std::fs::remove_file(&m.path);
                    if !m.enabled {
                        let new = dir.join(&file.filename);
                        let _ = std::fs::rename(
                            &new,
                            new.with_file_name(format!("{}.disabled", file.filename)),
                        );
                    }
                }
                n += 1;
            }
            anyhow::Ok(n)
        })();
        Msg::UpdatesApplied {
            inst: id,
            result: result.map_err(err_str),
        }
    });
}

// ---- Logs ----

fn level_color(level: Level) -> Color32 {
    match level {
        Level::Launcher => Color32::from_rgb(120, 170, 255),
        Level::Info => theme::TEXT,
        Level::Warn => Color32::from_rgb(230, 190, 80),
        Level::Error => Color32::from_rgb(255, 110, 110),
    }
}

/// Draws a log with only the visible rows laid out. `row(i)` gives the text and level of the
/// i-th shown line; nothing is copied per frame. `follow` keeps the view on new lines while it
/// is at the end; `jump` moves it to the end first (after the user scrolled up, egui stops
/// following until the view is back at the end).
fn log_view<'a>(
    ui: &mut egui::Ui,
    sel: &mut LogSelection,
    source: u64,
    count: usize,
    follow: bool,
    jump: bool,
    row: impl Fn(usize) -> (&'a str, Level),
) {
    // A cleared log, or a search whose matches went with the oldest lines, can leave fewer lines
    // than the selection reaches.
    if sel.source != source || sel.anchor.0.max(sel.head.0) >= count {
        *sel = LogSelection { source, ..LogSelection::default() };
    }
    egui::Frame::new()
        .fill(theme::BASE)
        .stroke(egui::Stroke::new(1.0, theme::BORDER))
        .inner_margin(4)
        .show(ui, |ui| {
            // Solid bars take their own space beside the text instead of floating over it. Solid
            // bars ignore egui's opacities and draw the handle in the widget fill of its state,
            // so the log sets fills that stand out from the dark log background.
            let mut scroll = egui::style::ScrollStyle::solid();
            scroll.bar_width = 8.0;
            ui.spacing_mut().scroll = scroll;
            let visuals = ui.visuals_mut();
            visuals.extreme_bg_color = theme::ALT_BASE;
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(90, 90, 90);
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(130, 130, 130);
            visuals.widgets.active.bg_fill = theme::DIM_TEXT;
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
            let height = ui.available_height() - 36.0;
            // Selecting stops the view from following new lines, so it doesn't run away.
            let mut area = egui::ScrollArea::both()
                .auto_shrink(false)
                .max_height(height)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                // Dragging over the text selects it; the bars and the wheel scroll.
                .scroll_source(egui::scroll_area::ScrollSource { drag: false, ..Default::default() })
                .stick_to_bottom(follow && !sel.dragging);
            if jump {
                // The content's full height; the scroll area clamps it to the last screen.
                let spacing = ui.spacing().item_spacing.y;
                area = area.vertical_scroll_offset(count as f32 * (row_height + spacing));
            }
            area.show_rows(ui, row_height, count, |ui, range| {
                // A search that matches nothing.
                if count == 0 {
                    return;
                }
                let pitch = row_height + ui.spacing().item_spacing.y;
                let top = ui.max_rect().top();
                let left = ui.max_rect().left();
                let painter = ui.painter().clone();
                let galleys: Vec<_> = range
                    .clone()
                    .map(|i| {
                        let (text, level) = row(i);
                        painter.layout_no_wrap(text.to_string(), font.clone(), level_color(level))
                    })
                    .collect();
                let char_width = painter.layout_no_wrap("0".into(), font.clone(), Color32::WHITE).size().x;
                let width = galleys.iter().map(|g| g.size().x).fold(ui.available_width(), f32::max);
                let rect = egui::Rect::from_min_size(
                    egui::pos2(left, top),
                    egui::vec2(width, range.len() as f32 * pitch),
                );
                let resp = ui.interact(rect, egui::Id::new("log_view_text"), egui::Sense::click_and_drag());
                ui.allocate_rect(rect, egui::Sense::hover());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                }

                // A point in the view as (line, character); lines above or below the screen count too,
                // so a drag past the edge keeps selecting while the view scrolls.
                let at = |p: egui::Pos2| -> (usize, usize) {
                    let line = (range.start as f32 + ((p.y - top) / pitch).floor()).clamp(0.0, (count - 1) as f32) as usize;
                    let chars = row(line).0.chars().count();
                    let column = match line.checked_sub(range.start).and_then(|k| galleys.get(k)) {
                        Some(g) => g.cursor_from_pos(egui::vec2(p.x - left, row_height / 2.0)).index,
                        None => ((p.x - left) / char_width).round().max(0.0) as usize,
                    };
                    (line, column.min(chars))
                };
                let pointer = ui.input(|i| i.pointer.interact_pos());
                if resp.is_pointer_button_down_on() && !sel.dragging && let Some(p) = pointer {
                    let here = at(p);
                    if !ui.input(|i| i.modifiers.shift) {
                        sel.anchor = here;
                    }
                    sel.head = here;
                    sel.dragging = true;
                    resp.request_focus();
                }
                if sel.dragging {
                    if !ui.input(|i| i.pointer.primary_down()) {
                        sel.dragging = false;
                    } else if let Some(p) = pointer {
                        sel.head = at(p);
                        // Past the top or bottom edge: scroll that way, faster the further out.
                        let view = ui.clip_rect();
                        let past = if p.y < view.top() { p.y - view.top() } else if p.y > view.bottom() { p.y - view.bottom() } else { 0.0 };
                        if past != 0.0 {
                            ui.scroll_with_delta(egui::vec2(0.0, -past.clamp(-80.0, 80.0) * 0.5));
                            ui.ctx().request_repaint();
                        }
                    }
                }
                if resp.has_focus() {
                    let (all, copy) = ui.input_mut(|i| {
                        (
                            i.consume_key(egui::Modifiers::COMMAND, egui::Key::A),
                            i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                        )
                    });
                    if all {
                        sel.anchor = (0, 0);
                        sel.head = (count - 1, row(count - 1).0.chars().count());
                    }
                    if copy && let Some((from, to)) = sel.range() {
                        ui.ctx().copy_text(selected_text(from, to, &row));
                    }
                }

                let shade = theme::HIGHLIGHT.gamma_multiply(0.35);
                for (k, g) in galleys.iter().enumerate() {
                    let line = range.start + k;
                    let y = top + k as f32 * pitch;
                    if let Some((from, to)) = sel.range()
                        && (from.0..=to.0).contains(&line)
                    {
                        let first = if line == from.0 { from.1 } else { 0 };
                        let last = if line == to.0 { to.1 } else { g.job.text.chars().count() };
                        let x0 = g.pos_from_cursor(egui::text::CCursor::new(first)).min.x;
                        // A selected line break shows as one character's width past the end.
                        let x1 = g.pos_from_cursor(egui::text::CCursor::new(last)).min.x
                            + if line < to.0 { char_width } else { 0.0 };
                        painter.rect_filled(
                            egui::Rect::from_min_max(egui::pos2(left + x0, y), egui::pos2(left + x1, y + row_height)),
                            0.0,
                            shade,
                        );
                    }
                    painter.galley(egui::pos2(left, y), g.clone(), theme::TEXT);
                }
            });
        });
}

/// A selection in a log view, by line and character of the lines shown (after the search filter),
/// so it can take in lines off screen: drag to select (past an edge scrolls), shift+click to
/// extend, Ctrl+A for everything, Ctrl+C to copy.
#[derive(Default)]
pub struct LogSelection {
    /// The log and search it belongs to; another one starts with nothing selected.
    source: u64,
    /// Where the mouse went down and where the selection now ends, as (line, character).
    anchor: (usize, usize),
    head: (usize, usize),
    dragging: bool,
}

impl LogSelection {
    /// Start and end in reading order; None when nothing is selected.
    fn range(&self) -> Option<((usize, usize), (usize, usize))> {
        (self.anchor != self.head).then(|| (self.anchor.min(self.head), self.anchor.max(self.head)))
    }
}

/// Identifies a log and its search, for `LogSelection::source`.
fn selection_source(log: u64, filter: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (log, filter).hash(&mut h);
    h.finish()
}

/// The text from `from` to `to` (line, character), lines joined with newlines.
fn selected_text<'a>(from: (usize, usize), to: (usize, usize), row: &impl Fn(usize) -> (&'a str, Level)) -> String {
    let chars = |s: &str, a: usize, b: usize| -> String { s.chars().skip(a).take(b.saturating_sub(a)).collect() };
    (from.0..=to.0)
        .map(|line| {
            let text = row(line).0;
            let first = if line == from.0 { from.1 } else { 0 };
            let last = if line == to.0 { to.1 } else { text.chars().count() };
            chars(text, first, last)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Indices of the lines matching the search box, recomputed only when the log or the search
/// text changes. `source` identifies the log (run number / loaded file); `version` its content.
#[derive(Default)]
pub struct FilterCache {
    key: Option<(u64, u64, String)>,
    rows: Vec<usize>,
}

impl FilterCache {
    fn rows<'a>(
        &mut self,
        source: u64,
        version: u64,
        filter: &str,
        lines: impl Iterator<Item = &'a str>,
    ) -> &[usize] {
        let key = (source, version, filter.to_string());
        if self.key.as_ref() != Some(&key) {
            let needle = filter.to_lowercase();
            self.rows = lines
                .enumerate()
                .filter(|(_, l)| contains_ignoring_case(l, &needle))
                .map(|(i, _)| i)
                .collect();
            self.key = Some(key);
        }
        &self.rows
    }
}

/// Whether `line` contains `needle` (lowercase), ignoring case. Plain-text searches compare
/// bytes in place, instead of making a lowercase copy of every line in a big log.
fn contains_ignoring_case(line: &str, needle: &str) -> bool {
    if !needle.is_ascii() {
        return line.to_lowercase().contains(needle);
    }
    let (line, needle) = (line.as_bytes(), needle.as_bytes());
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    let Some(last_start) = line.len().checked_sub(needle.len()) else {
        return false;
    };
    // Only where the first letter matches is the rest compared.
    (0..=last_start).any(|i| {
        line[i].to_ascii_lowercase() == first
            && line[i + 1..i + needle.len()].eq_ignore_ascii_case(rest)
    })
}

fn log_page(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    page_title(ui, "Minecraft log");
    // Runs of this instance, newest first. With several accounts running, pick whose log to see.
    let runs: Vec<(u64, &str, bool)> = app
        .sessions
        .iter()
        .rev()
        .filter(|s| s.inst == inst.id)
        .map(|s| (s.run, s.account.as_str(), s.running))
        .collect();
    let edit = &mut app.edit;
    if edit
        .log_run
        .is_none_or(|r| !runs.iter().any(|(run, ..)| *run == r))
    {
        edit.log_run = runs.first().map(|(r, ..)| *r);
    }
    if runs.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for (run, account, running) in &runs {
                let label = if *running {
                    format!("▶ {account}")
                } else {
                    format!("{account} (exited)")
                };
                if ui
                    .selectable_label(edit.log_run == Some(*run), label)
                    .clicked()
                {
                    edit.log_run = Some(*run);
                }
            }
        });
    }
    let session = edit
        .log_run
        .and_then(|r| app.sessions.iter().find(|s| s.run == r));
    if let Some(err) = session.and_then(|s| s.error.as_ref()) {
        egui::Frame::new()
            .fill(Color32::from_rgb(70, 30, 30))
            .stroke(egui::Stroke::new(1.0, theme::ERROR))
            .inner_margin(8)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(RichText::new(format!("⚠ {err}")).color(Color32::WHITE))
                        .wrap(),
                );
            });
        ui.add_space(4.0);
    }
    match session {
        Some(s) => {
            let lines = s.log.lines.lock().unwrap();
            if edit.log_filter.is_empty() {
                let source = selection_source(s.run, "");
                log_view(ui, &mut edit.live_selection, source, lines.len(), edit.log_follow, edit.log_jump, |i| {
                    (lines[i].text.as_str(), lines[i].level)
                });
            } else {
                // Dropped + version change whenever lines are added or rotated out.
                let version = s.log.version.load(std::sync::atomic::Ordering::Relaxed);
                let rows = edit.live_filter.rows(
                    s.run,
                    version,
                    &edit.log_filter,
                    lines.iter().map(|l| l.text.as_str()),
                );
                let source = selection_source(s.run, &edit.log_filter);
                log_view(ui, &mut edit.live_selection, source, rows.len(), edit.log_follow, edit.log_jump, |i| {
                    (lines[rows[i]].text.as_str(), lines[rows[i]].level)
                });
            }
        }
        None => log_view(ui, &mut LogSelection::default(), 0, 1, false, false, |_| {
            (
                "Launch the instance to see its log here. Older logs are under \"Other logs\".",
                Level::Launcher,
            )
        }),
    }
    edit.log_jump = false;
    ui.horizontal(|ui| {
        theme::checkbox(ui, &mut edit.log_follow, "Keep updating");
        if ui.button("Copy").clicked()
            && let Some(s) = session
        {
            let lines = s.log.lines.lock().unwrap();
            let text: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
            ui.ctx().copy_text(text.join("\n"));
        }
        if ui.button("Clear").clicked()
            && let Some(s) = session
        {
            s.log.lines.lock().unwrap().clear();
            s.log
                .version
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        ui.separator();
        ui.label("Search:");
        ui.add(theme::text_field(&mut edit.log_filter).desired_width(200.0));
        if ui.button("Bottom").clicked() {
            edit.log_follow = true;
            edit.log_jump = true;
            ui.ctx().request_repaint();
        }
    });
}

/// Reads a log (plain or .gz) and colours each line once.
fn read_log_file(path: &std::path::Path) -> std::io::Result<Vec<(String, Level)>> {
    let bytes = std::fs::read(path)?;
    let text = if path.extension().is_some_and(|e| e == "gz") {
        let mut s = String::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_string(&mut s)?;
        s
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let mut prev = Level::Info;
    Ok(text
        .lines()
        .map(|l| {
            prev = launch::classify(l, prev);
            (l.to_string(), prev)
        })
        .collect())
}

fn log_files(inst: &Instance) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(inst.game_dir().join("logs"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    if let Some(i) = files
        .iter()
        .position(|p| p.file_name().is_some_and(|n| n == "latest.log"))
    {
        let latest = files.remove(i);
        files.insert(0, latest);
    }
    // Launcher output of the last run per account (launcher-<account>.log).
    if let Ok(rd) = std::fs::read_dir(inst.dir()) {
        let mut own: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("launcher-"))
            })
            .collect();
        own.sort();
        files.extend(own);
    }
    // Crash reports, newest first.
    if let Ok(rd) = std::fs::read_dir(inst.game_dir().join("crash-reports")) {
        let mut crashes: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        crashes.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
        files.extend(crashes);
    }
    files
}

pub struct LoadedLog {
    name: String,
    lines: Vec<(String, Level)>,
    /// Changes on every load so the filter cache knows the content changed.
    generation: u64,
}

fn other_logs_page(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    page_title(ui, "Other logs");
    let edit = &mut app.edit;
    // The folder is listed once per visit (and on Reload), not every frame.
    let files = edit
        .log_files
        .get_or_insert_with(|| log_files(inst))
        .clone();
    // The newest log is shown first; big ones take a moment to read, so that happens off the UI.
    let mut choice = edit.log_request.is_none().then(|| files.first().cloned()).flatten();
    let mut reload = false;
    ui.horizontal(|ui| {
        let current = edit
            .log_file
            .as_ref()
            .map(|l| l.name.clone())
            .unwrap_or_else(|| "No logs".into());
        egui::ComboBox::from_id_salt("other_log")
            .selected_text(&current)
            .width(300.0)
            .show_ui(ui, |ui| {
                theme::no_gaps(ui);
                for f in files.iter().take(80) {
                    let name = f.file_name().unwrap_or_default().to_string_lossy();
                    if ui
                        .selectable_label(name == current, name.as_ref())
                        .clicked()
                    {
                        choice = Some(f.clone());
                    }
                }
            });
        if ui.button("Refresh").clicked() {
            reload = true;
            choice = files
                .iter()
                .find(|f| {
                    f.file_name()
                        .is_some_and(|n| n.to_string_lossy() == current)
                })
                .cloned();
        }
        if ui.button("Copy").clicked()
            && let Some(log) = &edit.log_file
        {
            let text: Vec<&str> = log.lines.iter().map(|(t, _)| t.as_str()).collect();
            ui.ctx().copy_text(text.join("\n"));
        }
        if ui.button("Open folder").clicked() {
            util::open_path(&inst.game_dir().join("logs"));
        }
    });
    if reload {
        edit.log_files = None;
    }
    match &edit.log_file {
        Some(log) if !edit.log_filter.is_empty() => {
            let rows = edit.file_filter.rows(
                log.generation,
                0,
                &edit.log_filter,
                log.lines.iter().map(|(t, _)| t.as_str()),
            );
            let source = selection_source(log.generation, &edit.log_filter);
            log_view(ui, &mut edit.file_selection, source, rows.len(), false, false, |i| {
                (log.lines[rows[i]].0.as_str(), log.lines[rows[i]].1)
            });
        }
        Some(log) => {
            let source = selection_source(log.generation, "");
            log_view(ui, &mut edit.file_selection, source, log.lines.len(), false, false, |i| {
                (log.lines[i].0.as_str(), log.lines[i].1)
            });
        }
        None if edit.log_request.is_some() => {
            log_view(ui, &mut LogSelection::default(), 0, 1, false, false, |_| ("Loading...", Level::Launcher));
        }
        None => log_view(ui, &mut LogSelection::default(), 0, 1, false, false, |_| ("No log files yet.", Level::Launcher)),
    }
    ui.horizontal(|ui| {
        ui.label("Search:");
        ui.add(theme::text_field(&mut edit.log_filter).desired_width(200.0));
    });
    if let Some(path) = choice {
        edit.log_request = Some(path.clone());
        app.spawn(move || {
            let result = read_log_file(&path).map_err(|e| e.to_string());
            Msg::LogFileRead { path, result }
        });
    }
}

// ---- Settings ----

fn settings_page(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    page_title(ui, "Settings");
    if !app.java_scanned {
        app.scan_java();
    }
    let javas = &app.javas;
    let global = (app.cfg.min_memory_mb, app.cfg.max_memory_mb);
    let mut cfg = inst.cfg.clone();
    let mut action = None;
    let mut browse_java = None;
    let total_ram = app.total_ram;
    let launcher_java = app.cfg.java_path.clone();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label(RichText::new("Java").strong());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new("inst_java")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Installation");
                    let unset = match &launcher_java {
                        Some(p) => format!("Launcher setting ({})", p.display()),
                        None => "Automatic (Mojang runtime)".into(),
                    };
                    browse_java = java_picker(ui, "inst_java_sel", &mut cfg.java_path, javas, &unset);
                    ui.end_row();
                    ui.label("Memory");
                    ui.horizontal(|ui| {
                        let mut custom = cfg.max_memory_mb.is_some();
                        if theme::checkbox(ui, &mut custom, "Override").changed() {
                            cfg.min_memory_mb = custom.then_some(global.0);
                            cfg.max_memory_mb = custom.then_some(global.1);
                        }
                        match (&mut cfg.min_memory_mb, &mut cfg.max_memory_mb) {
                            (Some(min), Some(max)) => {
                                ui.label("Min");
                                ui.add(
                                    egui::DragValue::new(min)
                                        .range(256..=65536)
                                        .speed(64)
                                        .suffix(" MiB"),
                                );
                                ui.label("Max");
                                ui.add(
                                    egui::DragValue::new(max)
                                        .range(512..=65536)
                                        .speed(64)
                                        .suffix(" MiB"),
                                );
                            }
                            _ => {
                                ui.label(
                                    RichText::new(format!(
                                        "Global: {} - {} MiB",
                                        global.0, global.1
                                    ))
                                    .color(theme::DIM_TEXT),
                                );
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("JVM arguments");
                    ui.add(
                        theme::text_field(&mut cfg.jvm_args)
                            .hint_text(theme::hint("for example -XX:+UseG1GC"))
                            .desired_width(420.0),
                    );
                    ui.end_row();
                });
            let (min, max) = (
                cfg.min_memory_mb.unwrap_or(global.0),
                cfg.max_memory_mb.unwrap_or(global.1),
            );
            theme::notice(ui, &validate::memory(min, max, total_ram));
            theme::error_notice(ui, &validate::jvm_args(&cfg.jvm_args).map(|_| ()));
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Game window").strong());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let mut custom = cfg.width.is_some();
                if theme::checkbox(ui, &mut custom, "Custom window size").changed() {
                    cfg.width = custom.then_some(1280);
                    cfg.height = custom.then_some(720);
                }
                if let (Some(w), Some(h)) = (&mut cfg.width, &mut cfg.height) {
                    ui.add(egui::DragValue::new(w).range(320..=7680));
                    ui.label("x");
                    ui.add(egui::DragValue::new(h).range(240..=4320));
                }
            });
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Launch").strong());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label("Join server on launch:");
                ui.add(
                    theme::text_field(&mut cfg.join_server)
                        .hint_text(theme::hint("host[:port]"))
                        .desired_width(260.0),
                );
            });
            theme::error_notice(ui, &validate::server_address(&cfg.join_server));
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Instance").strong());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let group = inst.cfg.group.clone().unwrap_or_else(|| "none".into());
                if ui.button(format!("Change group... ({group})")).clicked() {
                    action = Some(Action::Group);
                }
                if ui.button("Copy...").clicked() {
                    action = Some(Action::Copy);
                }
                if ui.button("Open folder").clicked() {
                    action = Some(Action::Folder);
                }
                if ui.button("Create shortcut...").clicked() {
                    action = Some(Action::Shortcut);
                }
                if ui
                    .button(RichText::new("Delete").color(Color32::from_rgb(255, 120, 120)))
                    .clicked()
                {
                    action = Some(Action::Delete);
                }
            });
        });
    });
    if let Some(a) = action {
        app.run_action(&inst.id, a);
    }
    if let Some(path) = browse_java {
        app.check_java(Some(&inst.id), path);
    }
    // Settings apply as they are changed, like Prism.
    if cfg != inst.cfg {
        app.update_instance(&inst.id, |c| *c = cfg);
    }
}

/// Choice of Java: `unset` (None) or a found installation in a dropdown, and Browse... for any
/// other. Returns a file picked with Browse, to be checked (`App::check_java`) before it's used.
pub fn java_picker(
    ui: &mut egui::Ui,
    id: &str,
    choice: &mut Option<PathBuf>,
    javas: &[crate::java::JavaInstall],
    unset: &str,
) -> Option<PathBuf> {
    let mut picked = None;
    ui.horizontal(|ui| {
        let label = choice
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| unset.to_string());
        egui::ComboBox::from_id_salt(id)
            .selected_text(label)
            .width(360.0)
            .show_ui(ui, |ui| {
                theme::no_gaps(ui);
                ui.selectable_value(choice, None, unset);
                for j in javas {
                    ui.selectable_value(
                        choice,
                        Some(j.path.clone()),
                        format!("Java {} ({})  {}", j.version, j.arch, j.path.display()),
                    );
                }
            });
        if ui.button("Browse...").clicked() {
            picked = pick_java_file();
        }
    });
    picked
}

/// File picker for a Java executable.
pub fn pick_java_file() -> Option<PathBuf> {
    let filter: Option<crate::sysdialog::Filter> = if cfg!(windows) {
        Some(("Java", &["exe"]))
    } else {
        None
    };
    crate::sysdialog::pick_file("Select java.exe or javaw.exe", filter)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real view with simulated mouse and keys: dragging past the bottom edge scrolls and keeps
    /// selecting, Ctrl+C copies what's selected, Ctrl+A selects every line.
    #[test]
    fn mouse_and_keys_select_in_the_log() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions().unwrap());
        theme::apply(&ctx);
        let lines: Vec<String> = (0..300).map(|i| format!("line {i}")).collect();
        let row = |i: usize| (lines[i].as_str(), Level::Info);
        let mut sel = LogSelection::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
        let frame = |events: Vec<egui::Event>, sel: &mut LogSelection| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| log_view(ui, sel, 1, lines.len(), false, false, row));
            })
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(Vec::new(), &mut sel);
        let start = egui::pos2(40.0, 30.0);
        frame(vec![egui::Event::PointerMoved(start), button(start, true)], &mut sel);
        assert!(sel.dragging);
        let below = egui::pos2(40.0, 395.0);
        for _ in 0..40 {
            frame(vec![egui::Event::PointerMoved(below)], &mut sel);
        }
        frame(vec![button(below, false)], &mut sel);
        assert!(!sel.dragging);
        let (from, to) = sel.range().expect("something is selected");
        assert!(to.0 > from.0 + 30, "the view scrolled down while selecting: {from:?}..{to:?}");

        let out = frame(vec![egui::Event::Copy], &mut sel);
        let copied = out.platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        });
        let copied = copied.expect("Ctrl+C copied the selection");
        assert_eq!(copied.lines().count(), to.0 - from.0 + 1);
        assert!(copied.lines().last().is_some_and(|l| lines[to.0].starts_with(l)));

        let ctrl_a = egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        frame(vec![ctrl_a], &mut sel);
        assert_eq!(sel.range(), Some(((0, 0), (299, "line 299".len()))));
    }

    /// After Clear the log has fewer lines than the selection reached: copying must not read past
    /// the end.
    #[test]
    fn a_shorter_log_drops_the_selection() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions().unwrap());
        let lines: Vec<String> = (0..3).map(|i| format!("line {i}")).collect();
        let mut sel = LogSelection { source: 1, anchor: (10, 0), head: (40, 2), dragging: false };
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
        let input = egui::RawInput { screen_rect: Some(screen), events: vec![egui::Event::Copy], ..Default::default() };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                log_view(ui, &mut sel, 1, lines.len(), false, false, |i| (lines[i].as_str(), Level::Info))
            });
        });
        assert_eq!(sel.range(), None);
    }

    #[test]
    fn copies_a_selection_across_lines() {
        let lines = ["first line", "second", "third line"];
        let row = |i: usize| (lines[i], Level::Info);
        assert_eq!(selected_text((0, 6), (2, 5), &row), "line\nsecond\nthird");
        assert_eq!(selected_text((1, 0), (1, 3), &row), "sec");
        let sel = LogSelection { source: 0, anchor: (2, 1), head: (0, 4), dragging: false };
        assert_eq!(sel.range(), Some(((0, 4), (2, 1))), "backwards drags read forwards");
        assert_eq!(LogSelection::default().range(), None);
    }

    #[test]
    fn search_ignores_case() {
        assert!(contains_ignoring_case("[Render thread/WARN]: Missing Sound", "missing sound"));
        assert!(contains_ignoring_case("anything", ""));
        assert!(!contains_ignoring_case("Loaded 12 recipes", "advancements"));
        // Needles outside ASCII still match through a lowercase copy.
        assert!(contains_ignoring_case("Welt ÄNDERN", "ändern"));
    }
}
