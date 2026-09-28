use eframe::egui::{self, Color32, RichText};
use std::collections::HashSet;
use std::io::Read;

use super::{App, InstTab, Msg, err_str};
use crate::instance::{Instance, Loader};
use crate::launch::Level;
use crate::{launch, modrinth, util};

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some(inst) = app
        .selected
        .as_deref()
        .and_then(|id| app.instance(id))
        .cloned()
    else {
        ui.centered_and_justified(|ui| ui.label("Create an instance to get started."));
        return;
    };
    header(app, ui, &inst);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let fabric = matches!(inst.cfg.loader, Loader::Fabric { .. });
        for (tab, label, enabled) in [
            (InstTab::Overview, "Overview", true),
            (InstTab::Mods, "Mods", fabric),
            (InstTab::Browse, "Get mods", fabric),
            (InstTab::Logs, "Logs", true),
            (InstTab::Settings, "Settings", true),
        ] {
            if ui
                .add_enabled(enabled, egui::Button::selectable(app.tab == tab, label))
                .clicked()
            {
                app.tab = tab;
                if tab == InstTab::Mods && !app.mods.contains_key(&inst.id) {
                    app.refresh_mods(&inst);
                }
                if tab == InstTab::Browse && app.search_results.is_none() {
                    start_search(app, &inst, 0);
                }
            }
        }
    });
    if !matches!(inst.cfg.loader, Loader::Fabric { .. })
        && matches!(app.tab, InstTab::Mods | InstTab::Browse)
    {
        app.tab = InstTab::Overview;
    }
    ui.separator();
    match app.tab {
        InstTab::Overview => overview(app, ui, &inst),
        InstTab::Mods => mods(app, ui, &inst),
        InstTab::Browse => browse(app, ui, &inst),
        InstTab::Logs => logs(app, ui, &inst),
        InstTab::Settings => settings(app, ui, &inst),
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.heading(&inst.cfg.name);
            ui.label(
                RichText::new(format!(
                    "Minecraft {}  ·  {}",
                    inst.cfg.game_version,
                    inst.cfg.loader.label()
                ))
                .weak(),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let session = app.sessions.get(&inst.id);
            let running = session.is_some_and(|s| s.running);
            if running {
                let pid = session.and_then(|s| s.pid);
                if ui
                    .add_sized(
                        [110.0, 36.0],
                        egui::Button::new(RichText::new("Kill").size(16.0)),
                    )
                    .clicked()
                    && let Some(pid) = pid
                {
                    launch::kill(pid);
                }
                if let Some(s) = session {
                    if s.pid.is_none() {
                        ui.add(
                            egui::ProgressBar::new(s.progress.fraction().unwrap_or(0.0))
                                .text(s.progress.label())
                                .desired_width(260.0)
                                .animate(s.progress.fraction().is_none()),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "Playing  {}",
                                util::format_duration(s.started.elapsed().as_secs())
                            ))
                            .color(Color32::LIGHT_GREEN),
                        );
                    }
                }
            } else {
                let play = egui::Button::new(RichText::new("Play").size(18.0).strong())
                    .fill(Color32::from_rgb(40, 130, 60));
                if ui.add_sized([110.0, 36.0], play).clicked() {
                    app.launch(&inst.id, false);
                }
            }
        });
    });
}

fn overview(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    egui::Grid::new("overview")
        .num_columns(2)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            ui.label("Play time");
            ui.label(util::format_duration(inst.cfg.play_time_secs));
            ui.end_row();
            ui.label("Last played");
            ui.label(
                inst.cfg
                    .last_played
                    .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_else(|| "never".into()),
            );
            ui.end_row();
            ui.label("Folder");
            ui.label(RichText::new(inst.dir().to_string_lossy()).monospace());
            ui.end_row();
        });
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        let running = app.is_running(&inst.id);
        if ui.button("Open game folder").clicked() {
            util::open_path(&inst.game_dir());
        }
        if ui.button("Open mods folder").clicked() {
            util::open_path(&inst.mods_dir());
        }
        if ui
            .add_enabled(!running, egui::Button::new("Repair and play"))
            .on_hover_text("Re-hash every file and re-download anything damaged")
            .clicked()
        {
            app.launch(&inst.id, true);
        }
        if cfg!(windows) && ui.button("Create desktop shortcut").clicked() {
            match create_shortcut(inst) {
                Ok(()) => app.toast("Shortcut created on the desktop", false),
                Err(e) => app.toast(format!("{e:#}"), true),
            }
        }
        if ui.button("Duplicate").clicked() {
            match inst.duplicate() {
                Ok(copy) => {
                    app.reload_instances();
                    app.selected = Some(copy.id);
                }
                Err(e) => app.toast(format!("{e:#}"), true),
            }
        }
        if ui
            .add_enabled(
                !running,
                egui::Button::new(RichText::new("Delete").color(Color32::LIGHT_RED)),
            )
            .clicked()
        {
            app.confirm_delete = Some(inst.id.clone());
        }
    });
}

/// Desktop shortcut that runs `launcher.exe --launch <instance>`, skipping the window entirely.
fn create_shortcut(inst: &Instance) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let esc = |s: &str| s.replace('\'', "''");
    let script = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut([Environment]::GetFolderPath('Desktop')+'\\{}.lnk');$s.TargetPath='{}';$s.Arguments='--launch \"{}\"';$s.WorkingDirectory='{}';$s.Save()",
        esc(&util::sanitize_name(&inst.cfg.name)),
        esc(&exe.to_string_lossy()),
        esc(&inst.id),
        esc(&exe
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()),
    );
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output()?;
    if !out.status.success() {
        anyhow::bail!(
            "PowerShell failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

fn loader_name(inst: &Instance) -> &'static str {
    match inst.cfg.loader {
        Loader::Fabric { .. } => "fabric",
        Loader::Vanilla => "minecraft",
    }
}

fn mods(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    let busy = app.update_busy.contains(&inst.id);
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.mod_filter)
                .hint_text("Filter")
                .desired_width(200.0),
        );
        if ui.button("Refresh").clicked() {
            app.refresh_mods(inst);
        }
        if ui.button("Open folder").clicked() {
            util::open_path(&inst.mods_dir());
        }
        if ui.button("Add jar...").clicked()
            && let Some(files) = rfd::FileDialog::new()
                .add_filter("Mod", &["jar"])
                .pick_files()
        {
            let dir = inst.mods_dir();
            let _ = std::fs::create_dir_all(&dir);
            for f in files {
                if let Some(name) = f.file_name()
                    && let Err(e) = std::fs::copy(&f, dir.join(name))
                {
                    app.toast(format!("{e:#}"), true);
                }
            }
            app.refresh_mods(inst);
        }
        if ui
            .add_enabled(!busy, egui::Button::new("Check for updates"))
            .clicked()
        {
            check_updates(app, inst);
        }
        if busy || app.mods_loading.contains(&inst.id) {
            ui.spinner();
        }
    });

    if let Some(updates) = app.updates.get(&inst.id).filter(|u| !u.is_empty()).cloned() {
        ui.add_space(4.0);
        let mut apply = false;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(RichText::new(format!("{} updates available", updates.len())).strong());
            for (m, v) in updates.iter().take(8) {
                ui.label(format!("{}  {} -> {}", m.name, m.version, v.version_number));
            }
            if updates.len() > 8 {
                ui.label(format!("and {} more", updates.len() - 8));
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Update all"))
                .clicked()
            {
                apply = true;
            }
        });
        if apply {
            apply_updates(app, inst);
        }
    }

    ui.add_space(4.0);
    let Some(list) = app.mods.get(&inst.id).cloned() else {
        ui.spinner();
        return;
    };
    if list.is_empty() {
        ui.label("No mods installed. Use \"Get mods\" or drop jars into the mods folder.");
        return;
    }
    let filter = app.mod_filter.to_lowercase();
    let mut changed = false;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            egui::Grid::new("mods")
                .striped(true)
                .num_columns(4)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    for m in list.iter().filter(|m| {
                        filter.is_empty()
                            || m.name.to_lowercase().contains(&filter)
                            || m.file_name.to_lowercase().contains(&filter)
                    }) {
                        let mut enabled = m.enabled;
                        if ui.checkbox(&mut enabled, "").changed() {
                            if let Err(e) = crate::mods::set_enabled(m, enabled) {
                                app.toast(format!("{e:#}"), true);
                            }
                            changed = true;
                        }
                        let name = RichText::new(&m.name);
                        ui.label(if m.enabled { name } else { name.weak() })
                            .on_hover_text(&m.file_name);
                        ui.label(RichText::new(&m.version).weak());
                        if ui.small_button("Delete").clicked() {
                            if let Err(e) = crate::mods::delete(m) {
                                app.toast(format!("{e:#}"), true);
                            }
                            changed = true;
                        }
                        ui.end_row();
                    }
                });
        });
    if changed {
        app.refresh_mods(inst);
    }
}

fn check_updates(app: &mut App, inst: &Instance) {
    let Some(list) = app.mods.get(&inst.id).cloned() else {
        return;
    };
    app.update_busy.insert(inst.id.clone());
    let (id, game, loader) = (
        inst.id.clone(),
        inst.cfg.game_version.clone(),
        loader_name(inst),
    );
    app.spawn(async move {
        let result = async {
            let hashes: Vec<String> = list
                .iter()
                .filter(|m| !m.sha1.is_empty())
                .map(|m| m.sha1.clone())
                .collect();
            let latest = modrinth::latest_for_hashes(&hashes, &game, loader).await?;
            Ok(list
                .into_iter()
                .filter_map(|m| {
                    let v = latest.get(&m.sha1)?;
                    let file = v.primary_file()?;
                    (file.hashes.get("sha1") != Some(&m.sha1)).then(|| (m, v.clone()))
                })
                .collect())
        }
        .await;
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
    app.spawn(async move {
        let result = async {
            let mut n = 0;
            for (m, v) in updates {
                let Some(file) = v.primary_file() else {
                    continue;
                };
                modrinth::download_file(file, &dir).await?;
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
        }
        .await;
        Msg::UpdatesApplied {
            inst: id,
            result: result.map_err(err_str),
        }
    });
}

fn start_search(app: &mut App, inst: &Instance, offset: u32) {
    app.search_generation += 1;
    app.search_offset = offset;
    app.search_for = inst.id.clone();
    let generation = app.search_generation;
    let (query, game, loader) = (
        app.search_query.trim().to_string(),
        inst.cfg.game_version.clone(),
        loader_name(inst),
    );
    app.spawn(async move {
        Msg::Search {
            generation,
            result: modrinth::search(&query, &game, loader, offset)
                .await
                .map_err(err_str),
        }
    });
}

fn browse(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    if app.search_for != inst.id {
        app.search_results = None;
        start_search(app, inst, 0);
    }
    if !app.mods.contains_key(&inst.id) {
        app.refresh_mods(inst);
    }
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut app.search_query)
                .hint_text("Search Modrinth")
                .desired_width(280.0),
        );
        if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button("Search").clicked()
        {
            start_search(app, inst, 0);
        }
        ui.label(RichText::new(format!("Fabric · {}", inst.cfg.game_version)).weak());
    });
    ui.add_space(4.0);

    let installed_ids: HashSet<String> = app
        .mods
        .get(&inst.id)
        .map(|l| l.iter().map(|m| m.mod_id.clone()).collect())
        .unwrap_or_default();
    let results = match &app.search_results {
        None => {
            ui.spinner();
            return;
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(Color32::LIGHT_RED));
            return;
        }
        Some(Ok(r)) => r.clone(),
    };
    let mut install = None;
    let mut page = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            for hit in &results.hits {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&hit.title).strong());
                                ui.label(
                                    RichText::new(format!(
                                        "by {}  ·  {} downloads",
                                        hit.author, hit.downloads
                                    ))
                                    .small()
                                    .weak(),
                                );
                            });
                            ui.label(&hit.description);
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // fabric.mod.json ids usually match the Modrinth slug.
                            let present = installed_ids.contains(&hit.slug)
                                || installed_ids.contains(&hit.slug.replace('-', "_"));
                            if app.installing.contains(&hit.project_id) {
                                ui.spinner();
                            } else if present {
                                ui.label(RichText::new("Installed").color(Color32::LIGHT_GREEN));
                            } else if ui.button("Install").clicked() {
                                install = Some(hit.project_id.clone());
                            }
                            if ui.small_button("Page").clicked() {
                                let _ = open::that_detached(format!(
                                    "https://modrinth.com/mod/{}",
                                    hit.slug
                                ));
                            }
                        });
                    });
                });
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(app.search_offset > 0, egui::Button::new("Previous"))
                    .clicked()
                {
                    page = Some(app.search_offset.saturating_sub(30));
                }
                let shown_to = app.search_offset as u64 + results.hits.len() as u64;
                ui.label(format!(
                    "{}-{} of {}",
                    app.search_offset + 1,
                    shown_to,
                    results.total_hits
                ));
                if ui
                    .add_enabled(shown_to < results.total_hits, egui::Button::new("Next"))
                    .clicked()
                {
                    page = Some(app.search_offset + 30);
                }
            });
        });
    if let Some(offset) = page {
        start_search(app, inst, offset);
    }
    if let Some(project) = install {
        app.installing.insert(project.clone());
        let (id, dir, game, loader) = (
            inst.id.clone(),
            inst.mods_dir(),
            inst.cfg.game_version.clone(),
            loader_name(inst),
        );
        let known: Vec<String> = app
            .mods
            .get(&inst.id)
            .map(|l| l.iter().map(|m| m.sha1.clone()).collect())
            .unwrap_or_default();
        app.spawn(async move {
            let result = async {
                // Project ids of what's already installed, so dependencies aren't downloaded twice.
                let mut installed: HashSet<String> = modrinth::versions_for_hashes(&known)
                    .await
                    .unwrap_or_default()
                    .into_values()
                    .map(|v| v.project_id)
                    .collect();
                std::fs::create_dir_all(&dir)?;
                modrinth::install(&project, &game, loader, &dir, &mut installed).await
            }
            .await;
            Msg::ModsInstalled {
                inst: id,
                project,
                result: result.map_err(err_str),
            }
        });
    }
}

fn level_color(level: Level, ui: &egui::Ui) -> Color32 {
    match level {
        Level::Launcher => Color32::from_rgb(120, 170, 255),
        Level::Info => ui.visuals().text_color(),
        Level::Warn => Color32::from_rgb(230, 190, 80),
        Level::Error => Color32::from_rgb(255, 110, 110),
    }
}

fn read_log_file(path: &std::path::Path) -> std::io::Result<Vec<String>> {
    let bytes = std::fs::read(path)?;
    let text = if path.extension().is_some_and(|e| e == "gz") {
        let mut s = String::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_string(&mut s)?;
        s
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok(text.lines().map(String::from).collect())
}

fn logs(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.log_filter)
                .hint_text("Filter")
                .desired_width(220.0),
        );
        ui.checkbox(&mut app.log_follow, "Follow");

        let current = app
            .log_file
            .as_ref()
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| "Current session".into());
        let mut choice: Option<Option<std::path::PathBuf>> = None;
        egui::ComboBox::from_id_salt("logfile")
            .selected_text(current)
            .width(220.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(app.log_file.is_none(), "Current session")
                    .clicked()
                {
                    choice = Some(None);
                }
                if ui
                    .selectable_label(false, "launcher.log (last launch)")
                    .clicked()
                {
                    choice = Some(Some(inst.launch_log()));
                }
                let mut files: Vec<_> = std::fs::read_dir(inst.game_dir().join("logs"))
                    .map(|rd| {
                        rd.flatten()
                            .map(|e| e.path())
                            .filter(|p| p.is_file())
                            .collect()
                    })
                    .unwrap_or_default();
                files.sort_by(|a: &std::path::PathBuf, b| b.file_name().cmp(&a.file_name()));
                if let Some(i) = files
                    .iter()
                    .position(|p| p.file_name().is_some_and(|n| n == "latest.log"))
                {
                    let latest = files.remove(i);
                    files.insert(0, latest);
                }
                for f in files.iter().take(50) {
                    if ui
                        .selectable_label(false, f.file_name().unwrap().to_string_lossy())
                        .clicked()
                    {
                        choice = Some(Some(f.clone()));
                    }
                }
            });
        match choice {
            Some(None) => app.log_file = None,
            Some(Some(p)) => match read_log_file(&p) {
                Ok(lines) => {
                    app.log_file =
                        Some((p.file_name().unwrap().to_string_lossy().to_string(), lines))
                }
                Err(e) => app.toast(format!("{e}"), true),
            },
            None => {}
        }

        if ui.button("Copy").clicked() {
            let text = match &app.log_file {
                Some((_, lines)) => lines.join("\n"),
                None => app
                    .sessions
                    .get(&inst.id)
                    .map(|s| {
                        s.log
                            .lines
                            .lock()
                            .unwrap()
                            .iter()
                            .map(|l| l.text.as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default(),
            };
            ui.ctx().copy_text(text);
        }
        if ui.button("Logs folder").clicked() {
            util::open_path(&inst.game_dir().join("logs"));
        }
    });
    ui.separator();

    let filter = app.log_filter.to_lowercase();
    let lines: Vec<(String, Level)> = match &app.log_file {
        Some((_, lines)) => {
            let mut prev = Level::Info;
            lines
                .iter()
                .map(|l| {
                    prev = launch::classify(l, prev);
                    (l.clone(), prev)
                })
                .filter(|(l, _)| filter.is_empty() || l.to_lowercase().contains(&filter))
                .collect()
        }
        None => match app.sessions.get(&inst.id) {
            Some(s) => s
                .log
                .lines
                .lock()
                .unwrap()
                .iter()
                .filter(|l| filter.is_empty() || l.text.to_lowercase().contains(&filter))
                .map(|l| (l.text.clone(), l.level))
                .collect(),
            None => {
                ui.label("Not launched in this session yet. Pick a file above to read older logs.");
                return;
            }
        },
    };

    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both()
        .auto_shrink(false)
        .stick_to_bottom(app.log_follow && app.log_file.is_none())
        .show_rows(ui, row_height, lines.len(), |ui, range| {
            for (text, level) in &lines[range] {
                ui.add(
                    egui::Label::new(
                        RichText::new(text)
                            .monospace()
                            .color(level_color(*level, ui)),
                    )
                    .extend(),
                );
            }
        });
}

fn settings(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    if app.edit.as_ref().is_none_or(|(id, _)| id != &inst.id) {
        app.edit = Some((inst.id.clone(), inst.cfg.clone()));
    }
    let javas = app.javas.clone();
    let global = (app.cfg.min_memory_mb, app.cfg.max_memory_mb);
    let loaders = match &app.edit.as_ref().unwrap().1.loader {
        Loader::Fabric { .. } => app.fabric_loaders.get(&inst.cfg.game_version).cloned(),
        Loader::Vanilla => None,
    };
    let mut want_loaders = false;
    let mut scan = false;
    let (_, cfg) = app.edit.as_mut().unwrap();

    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("inst_settings")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut cfg.name);
                ui.end_row();

                ui.label("Minecraft version");
                ui.label(&cfg.game_version)
                    .on_hover_text("Create a new instance to change the game version");
                ui.end_row();

                if let Loader::Fabric { version } = &mut cfg.loader {
                    ui.label("Fabric loader");
                    match &loaders {
                        Some(Ok(list)) => {
                            egui::ComboBox::from_id_salt("edit_loader")
                                .selected_text(version.as_str())
                                .show_ui(ui, |ui| {
                                    for l in list.iter().take(40) {
                                        ui.selectable_value(version, l.version.clone(), &l.version);
                                    }
                                });
                        }
                        _ => {
                            want_loaders = true;
                            ui.label(version.as_str());
                        }
                    }
                    ui.end_row();
                }

                ui.label("Java");
                ui.horizontal(|ui| {
                    let label = cfg
                        .java_path
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|| "Automatic".into());
                    egui::ComboBox::from_id_salt("edit_java")
                        .selected_text(label)
                        .width(320.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut cfg.java_path,
                                None,
                                "Automatic (Mojang runtime)",
                            );
                            for j in &javas {
                                ui.selectable_value(
                                    &mut cfg.java_path,
                                    Some(j.path.clone()),
                                    format!(
                                        "Java {} ({})  {}",
                                        j.version,
                                        j.arch,
                                        j.path.display()
                                    ),
                                );
                            }
                        });
                    if ui.button("Browse...").clicked()
                        && let Some(p) = rfd::FileDialog::new().pick_file()
                    {
                        cfg.java_path = Some(p);
                    }
                    if javas.is_empty() && ui.button("Scan").clicked() {
                        scan = true;
                    }
                });
                ui.end_row();

                ui.label("Memory (MB)");
                ui.horizontal(|ui| {
                    let mut custom = cfg.max_memory_mb.is_some();
                    if ui.checkbox(&mut custom, "Override").changed() {
                        cfg.min_memory_mb = custom.then_some(global.0);
                        cfg.max_memory_mb = custom.then_some(global.1);
                    }
                    match (&mut cfg.min_memory_mb, &mut cfg.max_memory_mb) {
                        (Some(min), Some(max)) => {
                            ui.label("min");
                            ui.add(egui::DragValue::new(min).range(256..=65536).speed(64));
                            ui.label("max");
                            ui.add(egui::DragValue::new(max).range(512..=65536).speed(64));
                        }
                        _ => {
                            ui.label(
                                RichText::new(format!("global: {} - {}", global.0, global.1))
                                    .weak(),
                            );
                        }
                    }
                });
                ui.end_row();

                ui.label("JVM arguments");
                ui.add(egui::TextEdit::singleline(&mut cfg.jvm_args).desired_width(420.0));
                ui.end_row();

                ui.label("Window size");
                ui.horizontal(|ui| {
                    let mut custom = cfg.width.is_some();
                    if ui.checkbox(&mut custom, "Custom").changed() {
                        cfg.width = custom.then_some(1280);
                        cfg.height = custom.then_some(720);
                    }
                    if let (Some(w), Some(h)) = (&mut cfg.width, &mut cfg.height) {
                        ui.add(egui::DragValue::new(w).range(320..=7680));
                        ui.label("x");
                        ui.add(egui::DragValue::new(h).range(240..=4320));
                    }
                });
                ui.end_row();

                ui.label("Join server on launch");
                ui.add(
                    egui::TextEdit::singleline(&mut cfg.join_server)
                        .hint_text("host[:port]")
                        .desired_width(260.0),
                );
                ui.end_row();
            });
    });

    let dirty = app.edit.as_ref().is_some_and(|(_, c)| {
        serde_json::to_string(c).ok() != serde_json::to_string(&inst.cfg).ok()
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.add_enabled(dirty, egui::Button::new("Save")).clicked() {
            let (_, cfg) = app.edit.clone().unwrap();
            if cfg.name.trim().is_empty() {
                app.toast("Name cannot be empty", true);
            } else {
                let updated = Instance {
                    id: inst.id.clone(),
                    cfg,
                };
                match updated.save() {
                    Ok(()) => {
                        if let Some(i) = app.instances.iter_mut().find(|i| i.id == inst.id) {
                            *i = updated;
                        }
                        app.toast("Saved", false);
                    }
                    Err(e) => app.toast(format!("{e:#}"), true),
                }
            }
        }
        if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
            app.edit = None;
        }
    });

    if want_loaders {
        app.request_fabric_loaders(&inst.cfg.game_version);
    }
    if scan {
        app.scan_java();
    }
}
