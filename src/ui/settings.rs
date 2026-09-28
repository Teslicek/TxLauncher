//! Launcher settings window with Launcher, Java and Accounts pages.

use eframe::egui::{self, Color32, RichText};

use super::dialogs::table_row;
use super::{App, LoginState, Msg, err_str, theme};
use crate::accounts::{self, Account};
use crate::{java, net, paths, util};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    Launcher,
    Java,
    Accounts,
}

const PAGES: &[(SettingsPage, &str)] = &[
    (SettingsPage::Launcher, "🚀  Launcher"),
    (SettingsPage::Java, "☕  Java"),
    (SettingsPage::Accounts, "👤  Accounts"),
];

fn side_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(text).min_size(egui::vec2(ui.available_width(), 24.0)),
    )
    .clicked()
}

pub fn window(app: &mut App, ctx: &egui::Context) {
    let Some(page) = app.settings else { return };
    let builder = egui::ViewportBuilder::default()
        .with_title(format!("{} Settings", paths::APP_NAME))
        .with_inner_size([820.0, 540.0])
        .with_min_inner_size([600.0, 380.0]);
    let mut close = false;
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("settings"),
        builder,
        |ui, _class| {
            if ui.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            egui::Panel::left("settings_pages")
                .exact_size(160.0)
                .frame(egui::Frame::new().fill(theme::BASE).inner_margin(6))
                .show(ui, |ui| {
                    for (p, label) in PAGES {
                        if table_row(ui, page == *p, &[label], &[150.0]).clicked() {
                            app.settings = Some(*p);
                            if *p == SettingsPage::Java && app.javas.is_empty() {
                                app.scan_java();
                            }
                        }
                    }
                });
            egui::Panel::bottom("settings_bottom")
                .exact_size(38.0)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new("Close").min_size(egui::vec2(80.0, 24.0)))
                            .clicked()
                        {
                            close = true;
                        }
                    });
                    ui.add_space(4.0);
                });
            egui::CentralPanel::default().show(ui, |ui| match page {
                SettingsPage::Launcher => launcher_page(app, ui),
                SettingsPage::Java => java_page(app, ui),
                SettingsPage::Accounts => accounts_page(app, ui),
            });
        },
    );
    if close {
        app.settings = None;
    }
}

fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(17.0).strong());
    ui.separator();
}

fn launcher_page(app: &mut App, ui: &mut egui::Ui) {
    title(ui, "Launcher");
    let mut changed = false;
    ui.label(RichText::new("Behaviour").strong());
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        changed |= ui
            .checkbox(
                &mut app.cfg.close_on_launch,
                "Close the launcher after the game starts",
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut app.cfg.show_log_on_launch,
                "Show the log window when the game starts",
            )
            .changed();
        changed |= ui
            .checkbox(
                &mut app.cfg.show_snapshots,
                "Show snapshots in the new instance dialog by default",
            )
            .changed();
    });
    ui.add_space(8.0);
    ui.label(RichText::new("Folders").strong());
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label("Data folder:");
            ui.label(RichText::new(paths::root().to_string_lossy()).monospace());
            if ui.button("Open").clicked() {
                util::open_path(paths::root());
            }
        });
        ui.label(
            RichText::new(
                "Put an empty portable.txt next to the exe to keep all data beside it instead.",
            )
            .color(theme::DIM_TEXT),
        );
    });
    if changed {
        app.save_config();
    }
}

fn java_page(app: &mut App, ui: &mut egui::Ui) {
    title(ui, "Java");
    let mut changed = false;
    ui.label(RichText::new("Memory and arguments (all instances)").strong());
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::Grid::new("java_mem")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Minimum memory");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut app.cfg.min_memory_mb)
                            .range(256..=65536)
                            .speed(64)
                            .suffix(" MiB"),
                    )
                    .changed();
                ui.end_row();
                ui.label("Maximum memory");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut app.cfg.max_memory_mb)
                            .range(512..=65536)
                            .speed(64)
                            .suffix(" MiB"),
                    )
                    .changed();
                ui.end_row();
                ui.label("JVM arguments");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut app.cfg.jvm_args).desired_width(420.0))
                    .changed();
                ui.end_row();
            });
    });
    if changed {
        app.save_config();
    }

    ui.add_space(8.0);
    ui.label(RichText::new("Installations").strong());
    ui.label(
        RichText::new("Instances use the runtime Mojang lists for their version unless one is picked in the instance's settings.")
            .color(theme::DIM_TEXT),
    );
    let mut rescan = false;
    let mut download = None;
    egui::Panel::right("java_buttons")
        .exact_size(160.0)
        .show(ui, |ui| {
            rescan = side_button(ui, "Rescan", !app.java_scanning);
            if side_button(ui, "Open Java folder", true) {
                util::open_path(&paths::java());
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Download").strong());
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
                if side_button(ui, &text, !app.java_installing && !installed) {
                    download = Some(component);
                }
            }
            if app.java_scanning || app.java_installing {
                ui.spinner();
            }
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show(ui, |ui| {
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let widths = [90.0, 70.0, 90.0, 400.0];
                    table_row(ui, false, &["Version", "Arch", "Source", "Path"], &widths);
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            for j in &app.javas {
                                let path = j.path.to_string_lossy();
                                table_row(
                                    ui,
                                    false,
                                    &[
                                        &j.version,
                                        &j.arch,
                                        if j.managed { "Downloaded" } else { "System" },
                                        &path,
                                    ],
                                    &widths,
                                );
                            }
                            if app.javas.is_empty() && !app.java_scanning {
                                ui.label(
                                    RichText::new("  No Java installations found.")
                                        .color(theme::DIM_TEXT),
                                );
                            }
                        });
                });
        });
    if rescan {
        app.scan_java();
    }
    if let Some(component) = download {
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

fn accounts_page(app: &mut App, ui: &mut egui::Ui) {
    title(ui, "Accounts");
    let selected_uuid = app.accounts.selected().map(|a| a.uuid.clone());
    let mut action = None;
    egui::Panel::right("account_buttons")
        .exact_size(170.0)
        .show(ui, |ui| {
            if side_button(ui, "Add Microsoft", matches!(app.login, LoginState::Idle)) {
                action = Some("ms");
            }
            ui.add_space(4.0);
            ui.add(egui::TextEdit::singleline(&mut app.offline_name).hint_text("Offline username"));
            if side_button(
                ui,
                "Add Offline",
                accounts::valid_offline_name(&app.offline_name),
            ) {
                action = Some("offline");
            }
            ui.add_space(8.0);
            if side_button(ui, "Remove", selected_uuid.is_some()) {
                action = Some("remove");
            }
        });
    egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
        let widths = [30.0, 200.0, 110.0, 300.0];
        egui::Frame::new().fill(theme::BASE).stroke(egui::Stroke::new(1.0, theme::BORDER)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(140.0);
            table_row(ui, false, &["", "Username", "Type", "UUID"], &widths);
            let mut pick = None;
            for a in &app.accounts.accounts {
                let is_default = Some(&a.uuid) == selected_uuid.as_ref();
                let kind = if a.is_microsoft() { "Microsoft" } else { "Offline" };
                let mark = if is_default { "★" } else { "" };
                if table_row(ui, is_default, &[mark, &a.name, kind, &a.uuid], &widths).clicked() {
                    pick = Some(a.uuid.clone());
                }
            }
            if let Some(u) = pick {
                app.accounts.selected = Some(u);
                app.save_accounts();
            }
        });
        ui.add_space(10.0);

        match &app.login {
            LoginState::Idle => {}
            LoginState::Requesting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Contacting Microsoft...");
                });
            }
            LoginState::Waiting(code) => {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label("A browser tab opened. Enter this code there (it is already on your clipboard):");
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&code.user_code).monospace().size(22.0).strong().color(theme::HIGHLIGHT));
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(code.user_code.clone());
                        }
                        if ui.button("Open page").clicked() {
                            let _ = open::that_detached(&code.verification_uri);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Waiting for sign-in at {}", code.verification_uri));
                    });
                });
            }
        }

        ui.add_space(10.0);
        ui.label(RichText::new("Microsoft client ID").strong());
        if ui
            .add(egui::TextEdit::singleline(&mut app.cfg.msa_client_id).hint_text("Azure application (client) ID").desired_width(360.0))
            .changed()
        {
            app.save_config();
        }
        ui.label(
            RichText::new("Needed for Microsoft login. It must be an Azure app approved for the Minecraft API. Offline accounts work without it.")
                .color(theme::DIM_TEXT),
        );
        if app.cfg.msa_client_id.trim().is_empty() && action == Some("ms") {
            ui.label(RichText::new("Enter a client ID first.").color(Color32::LIGHT_RED));
        }
    });

    match action {
        Some("ms") => {
            if app.cfg.msa_client_id.trim().is_empty() {
                app.toast(
                    "Enter a Microsoft client ID first (below the account list).",
                    true,
                );
            } else {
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
        Some("offline") => {
            let name = app.offline_name.trim().to_string();
            app.accounts.upsert(Account::offline(&name));
            app.offline_name.clear();
            app.save_accounts();
        }
        Some("remove") => {
            if let Some(u) = selected_uuid {
                app.accounts.remove(&u);
                app.save_accounts();
            }
        }
        _ => {}
    }
}
