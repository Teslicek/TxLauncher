use eframe::egui::{self, RichText};

use super::{App, InstTab, LoginState, Msg, Page, err_str};
use crate::accounts::{self, Account};
use crate::instance::{Instance, InstanceConfig, Loader};
use crate::{java, net, paths, util};

pub fn accounts(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Accounts");
    ui.add_space(8.0);

    let mut remove = None;
    let mut select = None;
    egui::Grid::new("accounts")
        .striped(true)
        .num_columns(4)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            for a in &app.accounts.accounts {
                let selected = app.accounts.selected().is_some_and(|s| s.uuid == a.uuid);
                if ui
                    .radio(selected, RichText::new(&a.name).strong())
                    .clicked()
                {
                    select = Some(a.uuid.clone());
                }
                ui.label(if a.is_microsoft() {
                    "Microsoft"
                } else {
                    "Offline"
                });
                ui.label(RichText::new(&a.uuid).monospace().weak());
                if ui.button("Remove").clicked() {
                    remove = Some(a.uuid.clone());
                }
                ui.end_row();
            }
        });
    if app.accounts.accounts.is_empty() {
        ui.label("No accounts yet.");
    }
    if let Some(u) = select {
        app.accounts.selected = Some(u);
        app.save_accounts();
    }
    if let Some(u) = remove {
        app.accounts.remove(&u);
        app.save_accounts();
    }

    ui.add_space(16.0);
    ui.separator();
    ui.label(RichText::new("Microsoft account").strong());
    match &app.login {
        LoginState::Idle => {
            if app.cfg.msa_client_id.trim().is_empty() {
                ui.label("Set a Microsoft client ID in Settings to enable Microsoft login.");
                if ui.button("Open settings").clicked() {
                    app.page = Page::Settings;
                }
            } else if ui.button("Log in with Microsoft").clicked() {
                app.login = LoginState::Requesting;
                let client_id = app.cfg.msa_client_id.clone();
                app.spawn(async move {
                    Msg::DeviceCode(
                        accounts::start_device_login(&client_id)
                            .await
                            .map_err(err_str),
                    )
                });
            }
        }
        LoginState::Requesting => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Contacting Microsoft...");
            });
        }
        LoginState::Waiting(code) => {
            ui.label("A browser tab was opened. Enter this code there (it is already on your clipboard):");
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&code.user_code)
                        .monospace()
                        .size(22.0)
                        .strong(),
                );
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(code.user_code.clone());
                }
                if ui.button("Open page").clicked() {
                    let _ = open::that_detached(&code.verification_uri);
                }
            });
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!(
                    "Waiting for you to finish signing in at {}",
                    code.verification_uri
                ));
            });
        }
    }

    ui.add_space(16.0);
    ui.separator();
    ui.label(RichText::new("Offline account").strong());
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.offline_name)
                .hint_text("Username")
                .desired_width(180.0),
        );
        let valid = accounts::valid_offline_name(&app.offline_name);
        if ui.add_enabled(valid, egui::Button::new("Add")).clicked() {
            app.accounts
                .upsert(Account::offline(app.offline_name.trim()));
            app.offline_name.clear();
            app.save_accounts();
        }
        if !app.offline_name.is_empty() && !valid {
            ui.label(RichText::new("3-16 characters: letters, digits, _").weak());
        }
    });
    ui.label(RichText::new("Offline accounts only work on servers with online-mode=false.").weak());
}

pub fn java(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.heading("Java");
        ui.add_space(12.0);
        if ui
            .add_enabled(!app.java_scanning, egui::Button::new("Rescan"))
            .clicked()
        {
            app.scan_java();
        }
        if ui.button("Open Java folder").clicked() {
            util::open_path(&paths::java());
        }
        if app.java_scanning {
            ui.spinner();
        }
    });
    ui.label(RichText::new("Instances use the runtime Mojang specifies for their version automatically. Pick one here only to override it per instance.").weak());
    ui.add_space(8.0);

    egui::Grid::new("javas")
        .striped(true)
        .num_columns(4)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            ui.label(RichText::new("Version").strong());
            ui.label(RichText::new("Arch").strong());
            ui.label(RichText::new("Source").strong());
            ui.label(RichText::new("Path").strong());
            ui.end_row();
            for j in &app.javas {
                ui.label(&j.version);
                ui.label(&j.arch);
                ui.label(if j.managed { "Downloaded" } else { "System" });
                ui.label(RichText::new(j.path.to_string_lossy()).monospace());
                ui.end_row();
            }
        });
    if app.javas.is_empty() && !app.java_scanning {
        ui.label("No Java installations found.");
    }

    ui.add_space(16.0);
    ui.separator();
    ui.label(RichText::new("Download a Mojang runtime").strong());
    ui.horizontal(|ui| {
        for (label, component) in [
            ("Java 8", "jre-legacy"),
            ("Java 17", "java-runtime-gamma"),
            ("Java 21", "java-runtime-delta"),
            ("Java 25", "java-runtime-epsilon"),
        ] {
            let installed = java::exe_in_home(&java::runtime_home(component)).exists();
            let text = if installed {
                format!("{label} (installed)")
            } else {
                label.to_string()
            };
            if ui
                .add_enabled(!app.java_installing && !installed, egui::Button::new(text))
                .clicked()
            {
                app.java_installing = true;
                app.spawn(async move {
                    let progress = net::Progress::default();
                    Msg::JavaInstalled(
                        java::ensure_runtime(component, &progress, false)
                            .await
                            .map(|_| ())
                            .map_err(err_str),
                    )
                });
            }
        }
        if app.java_installing {
            ui.spinner();
        }
    });
}

pub fn settings(app: &mut App, ui: &mut egui::Ui) {
    ui.heading("Settings");
    ui.add_space(8.0);
    let mut changed = false;
    egui::Grid::new("settings")
        .num_columns(2)
        .spacing([16.0, 10.0])
        .show(ui, |ui| {
            ui.label("Microsoft client ID");
            changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut app.cfg.msa_client_id)
                        .hint_text("Azure application (client) ID")
                        .desired_width(320.0),
                )
                .changed();
            ui.end_row();

            ui.label("Minimum memory (MB)");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut app.cfg.min_memory_mb)
                        .range(256..=65536)
                        .speed(64),
                )
                .changed();
            ui.end_row();

            ui.label("Maximum memory (MB)");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut app.cfg.max_memory_mb)
                        .range(512..=65536)
                        .speed(64),
                )
                .changed();
            ui.end_row();

            ui.label("Extra JVM arguments");
            changed |= ui
                .add(egui::TextEdit::singleline(&mut app.cfg.jvm_args).desired_width(420.0))
                .changed();
            ui.end_row();

            ui.label("");
            changed |= ui
                .checkbox(
                    &mut app.cfg.close_on_launch,
                    "Close the launcher when the game starts",
                )
                .changed();
            ui.end_row();
        });
    if changed {
        app.save_config();
    }
    ui.add_space(8.0);
    ui.label(RichText::new(
        "The client ID must belong to an Azure app that Mojang has approved for the Minecraft API. It is stored in config.json.",
    ).weak());
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.label(format!("Data folder: {}", paths::root().display()));
        if ui.button("Open").clicked() {
            util::open_path(paths::root());
        }
    });
}

pub fn new_instance_window(app: &mut App, ctx: &egui::Context) {
    let Some(ni) = app.new_instance.as_mut() else {
        return;
    };
    let mut open = true;
    let mut create = false;
    let mut want_loaders = None;

    egui::Window::new("New instance")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .default_width(440.0)
        .show(ctx, |ui| {
            egui::Grid::new("new_inst")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut ni.name).hint_text(
                        if ni.version.is_empty() {
                            "My instance".to_string()
                        } else {
                            ni.version.clone()
                        },
                    ));
                    ui.end_row();

                    ui.label("Version");
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut ni.filter)
                                    .hint_text("Filter")
                                    .desired_width(140.0),
                            );
                            ui.checkbox(&mut ni.snapshots, "Snapshots");
                        });
                        match (&app.manifest, &app.manifest_error) {
                            (Some(m), _) => {
                                egui::ScrollArea::vertical()
                                    .min_scrolled_height(200.0)
                                    .max_height(200.0)
                                    .show(ui, |ui| {
                                        for v in m.versions.iter().filter(|v| {
                                            (ni.snapshots || v.kind == "release")
                                                && v.id.contains(ni.filter.trim())
                                        }) {
                                            if ui
                                                .selectable_label(
                                                    ni.version == v.id,
                                                    format!(
                                                        "{}  {}",
                                                        v.id,
                                                        if v.kind == "release" {
                                                            ""
                                                        } else {
                                                            &v.kind
                                                        }
                                                    ),
                                                )
                                                .clicked()
                                            {
                                                ni.version = v.id.clone();
                                                ni.loader_version.clear();
                                            }
                                        }
                                    });
                            }
                            (None, Some(e)) => {
                                ui.label(
                                    RichText::new(format!("Could not load versions: {e}"))
                                        .color(egui::Color32::LIGHT_RED),
                                );
                            }
                            (None, None) => {
                                ui.spinner();
                            }
                        }
                    });
                    ui.end_row();

                    ui.label("Loader");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut ni.fabric, false, "Vanilla");
                        ui.radio_value(&mut ni.fabric, true, "Fabric");
                    });
                    ui.end_row();

                    if ni.fabric && !ni.version.is_empty() {
                        ui.label("Fabric loader");
                        match app.fabric_loaders.get(&ni.version) {
                            Some(Ok(list)) if list.is_empty() => {
                                ui.label(
                                    RichText::new("Fabric does not support this version")
                                        .color(egui::Color32::LIGHT_RED),
                                );
                            }
                            Some(Ok(list)) => {
                                egui::ComboBox::from_id_salt("loader_ver")
                                    .selected_text(&ni.loader_version)
                                    .show_ui(ui, |ui| {
                                        for l in list.iter().take(40) {
                                            let label = if l.stable {
                                                l.version.clone()
                                            } else {
                                                format!("{} (beta)", l.version)
                                            };
                                            ui.selectable_value(
                                                &mut ni.loader_version,
                                                l.version.clone(),
                                                label,
                                            );
                                        }
                                    });
                            }
                            Some(Err(e)) => {
                                ui.label(RichText::new(e).color(egui::Color32::LIGHT_RED));
                            }
                            None => {
                                want_loaders = Some(ni.version.clone());
                                ui.spinner();
                            }
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(8.0);
            let ready = !ni.version.is_empty() && (!ni.fabric || !ni.loader_version.is_empty());
            if ui.add_enabled(ready, egui::Button::new("Create")).clicked() {
                create = true;
            }
        });

    if let Some(v) = want_loaders {
        app.request_fabric_loaders(&v);
    }
    if create {
        let ni = app.new_instance.take().unwrap();
        let name = if ni.name.trim().is_empty() {
            ni.version.clone()
        } else {
            ni.name.trim().to_string()
        };
        let loader = if ni.fabric {
            Loader::Fabric {
                version: ni.loader_version,
            }
        } else {
            Loader::Vanilla
        };
        match Instance::create(InstanceConfig {
            name,
            game_version: ni.version,
            loader,
            ..Default::default()
        }) {
            Ok(inst) => {
                app.reload_instances();
                app.selected = Some(inst.id);
                app.page = Page::Instance;
                app.tab = InstTab::Overview;
                app.edit = None;
            }
            Err(e) => app.toast(format!("{e:#}"), true),
        }
    } else if !open {
        app.new_instance = None;
    }
}

pub fn confirm_delete_window(app: &mut App, ctx: &egui::Context) {
    let Some(id) = app.confirm_delete.clone() else {
        return;
    };
    let Some(inst) = app.instance(&id).cloned() else {
        app.confirm_delete = None;
        return;
    };
    let mut close = false;
    egui::Window::new("Delete instance")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(format!(
                "Delete \"{}\" and all its worlds, mods and settings? This cannot be undone.",
                inst.cfg.name
            ));
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("Delete").color(egui::Color32::LIGHT_RED))
                    .clicked()
                {
                    match inst.delete() {
                        Ok(()) => {
                            app.sessions.remove(&id);
                            app.mods.remove(&id);
                            app.reload_instances();
                        }
                        Err(e) => app.toast(format!("{e:#}"), true),
                    }
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
    if close {
        app.confirm_delete = None;
    }
}
