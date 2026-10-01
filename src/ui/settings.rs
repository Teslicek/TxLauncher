//! Launcher settings window with Launcher, Java and Accounts pages.

use anyhow::Context as _;
use egui::{self, RichText};

use super::dialogs::{page_row, table_header, table_row};
use super::edit::side_button;
use super::{App, LoginState, Msg, View, err_str, theme};
use crate::accounts::{self, Account};
use crate::{java, net, paths, util, validate};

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

/// Settings fill the main area, with the same page list as an instance.
pub fn show(app: &mut App, ui: &mut egui::Ui, page: SettingsPage) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("⚙").size(30.0));
        ui.vertical(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("Settings").size(19.0).strong());
            ui.label(
                RichText::new(format!("{} {}", paths::APP_NAME, paths::APP_VERSION))
                    .color(theme::DIM_TEXT),
            );
        });
    });
    ui.add_space(4.0);
    egui::SidePanel::left("settings_pages")
        .exact_width(160.0)
        .frame(
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .inner_margin(4),
        )
        .show_inside(ui, |ui| {
            theme::no_gaps(ui);
            for (p, label) in PAGES {
                if page_row(ui, page == *p, label).clicked() {
                    app.view = View::Settings(*p);
                    if *p == SettingsPage::Java && !app.java_scanned {
                        app.scan_java();
                    }
                }
            }
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new().inner_margin(egui::Margin {
            left: 10,
            ..Default::default()
        }))
        .show_inside(ui, |ui| match page {
            SettingsPage::Launcher => launcher_page(app, ui),
            SettingsPage::Java => java_page(app, ui),
            SettingsPage::Accounts => accounts_page(app, ui),
        });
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
        changed |= theme::checkbox(
            ui,
            &mut app.cfg.close_on_launch,
            "Close the launcher after the game starts",
        )
        .changed();
        changed |= theme::checkbox(
            ui,
            &mut app.cfg.show_log_on_launch,
            "Show the log when launching",
        )
        .changed();
        changed |= theme::checkbox(
            ui,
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
                    .add(
                        theme::text_field(&mut app.cfg.jvm_args)
                            .hint_text("for example -XX:+UseG1GC")
                            .desired_width(420.0),
                    )
                    .changed();
                ui.end_row();
            });
        theme::notice(
            ui,
            &validate::memory(app.cfg.min_memory_mb, app.cfg.max_memory_mb, app.total_ram),
        );
        theme::error_notice(ui, &validate::jvm_args(&app.cfg.jvm_args).map(|_| ()));
        if let Some(total) = app.total_ram {
            ui.label(
                RichText::new(format!("This PC has {total} MiB of RAM.")).color(theme::DIM_TEXT),
            );
        }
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
    egui::SidePanel::right("java_buttons")
        .exact_width(160.0)
        .show_inside(ui, |ui| {
            rescan = side_button(ui, "Refresh", !app.java_scanning);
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
    let mut resized = false;
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| {
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (widths, dragged) = table_header(
                        ui,
                        &mut app.cfg,
                        "java",
                        &[],
                        &["Version", "Arch", "Source", "Path"],
                        3,
                        &[90.0, 70.0, 90.0],
                    );
                    resized = dragged;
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
    if resized {
        app.save_config();
    }
    if rescan {
        app.scan_java();
    }
    if let Some(component) = download {
        app.java_installing = true;
        app.spawn(move || {
            let progress = net::Progress::default();
            Msg::JavaInstalled(
                java::ensure_runtime(component, &progress, false)
                    .with_context(|| format!("Couldn't download Java ({component})"))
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
    egui::SidePanel::right("account_buttons")
        .exact_width(170.0)
        .show_inside(ui, |ui| {
            if side_button(ui, "Add Microsoft", matches!(app.login, LoginState::Idle)) {
                action = Some("ms");
            }
            ui.add_space(4.0);
            ui.add(theme::text_field(&mut app.offline_name).hint_text("Offline username"));
            let offline_ok = accounts::valid_offline_name(app.offline_name.trim());
            if !app.offline_name.is_empty() && !offline_ok {
                ui.label(
                    RichText::new("3-16 characters: letters, digits and _").color(theme::ERROR),
                );
            }
            if side_button(ui, "Add offline", offline_ok) {
                action = Some("offline");
            }
            ui.add_space(8.0);
            let microsoft = app.accounts.selected().is_some_and(|a| a.is_microsoft());
            let uploading = app.skin_uploading.is_some();
            if side_button(ui, "Change skin...", microsoft && !uploading) {
                action = Some("skin");
            }
            if uploading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Uploading skin...");
                });
            } else if !microsoft && selected_uuid.is_some() {
                ui.label(
                    RichText::new("Offline accounts use the default skin.").color(theme::DIM_TEXT),
                );
            }
            ui.add_space(8.0);
            if side_button(ui, "Remove", selected_uuid.is_some()) {
                action = Some("remove");
            }
        });
    egui::CentralPanel::default().frame(egui::Frame::new()).show_inside(ui, |ui| {
        let list = app.account_heads();
        let mut resized = false;
        egui::Frame::new().fill(theme::BASE).stroke(egui::Stroke::new(1.0, theme::BORDER)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(140.0);
            // Default mark and skin head, then Username, Type and UUID (which takes the rest).
            let (widths, dragged) = table_header(
                ui,
                &mut app.cfg,
                "accounts",
                &[30.0, 30.0],
                &["Username", "Type", "UUID"],
                2,
                &[200.0, 110.0],
            );
            resized = dragged;
            let mut pick = None;
            for (a, head) in list {
                let is_default = Some(&a.uuid) == selected_uuid.as_ref();
                let kind = if a.is_microsoft() { "Microsoft" } else { "Offline" };
                let mark = if is_default { "★" } else { "" };
                let resp = table_row(ui, is_default, &[mark, "", &a.name, kind, &a.uuid], &widths);
                if let Some(tex) = head {
                    let r = egui::Rect::from_center_size(
                        egui::pos2(resp.rect.left() + widths[0] + 14.0, resp.rect.center().y),
                        egui::vec2(16.0, 16.0),
                    );
                    ui.painter().image(
                        tex,
                        r,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                if resp.clicked() {
                    pick = Some(a.uuid.clone());
                }
            }
            if let Some(u) = pick {
                app.accounts.selected = Some(u);
                app.save_accounts();
            }
        });
        if resized {
            app.save_config();
        }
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
                            crate::util::open_url(&code.link());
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
            .add(theme::text_field(&mut app.cfg.msa_client_id).hint_text("Azure application (client) ID").desired_width(360.0))
            .changed()
        {
            app.save_config();
        }
        ui.label(
            RichText::new("Needed for Microsoft login. It must be an Azure app approved for the Minecraft API. Offline accounts work without it.")
                .color(theme::DIM_TEXT),
        );
        if !app.cfg.msa_client_id.trim().is_empty() {
            theme::error_notice(ui, &validate::client_id(&app.cfg.msa_client_id));
        }

        ui.add_space(10.0);
        ui.label(RichText::new("Prism Launcher").strong());
        let shared = crate::prism::accounts_file(&app.cfg);
        ui.horizontal(|ui| {
            match &shared {
                Some(path) => ui.label(format!("Logins are kept in step with {}", path.display())),
                None => ui.label(RichText::new("Not found, so logins aren't shared.").color(theme::DIM_TEXT)),
            };
            if ui.button("Choose accounts.json...").clicked()
                && let Some(file) = crate::sysdialog::pick_file("Prism Launcher's accounts.json", Some(("Accounts", &["json"])))
            {
                app.cfg.prism_dir = file.parent().map(std::path::Path::to_path_buf);
                app.save_config();
            }
        });
        ui.label(
            RichText::new("Accounts both launchers have use the newest login of the two, so refreshing in one never locks the other out.")
                .color(theme::DIM_TEXT),
        );
    });

    match action {
        Some("ms") => {
            if let Err(e) = validate::client_id(&app.cfg.msa_client_id) {
                app.toast(
                    format!("Enter a valid Microsoft client ID below the account list first. {e}"),
                    true,
                );
            } else {
                app.login = LoginState::Requesting;
                let client_id = app.cfg.msa_client_id.clone();
                app.spawn(move || {
                    Msg::DeviceCode(accounts::start_device_login(&client_id).map_err(err_str))
                });
            }
        }
        Some("offline") => {
            let name = app.offline_name.trim().to_string();
            app.accounts.upsert(Account::offline(&name));
            app.offline_name.clear();
            app.save_accounts();
        }
        Some("skin") => {
            let Some(acc) = app.accounts.selected().cloned() else {
                return;
            };
            let Some(path) =
                crate::sysdialog::pick_file("Choose a skin", Some(("Skin image", &["png"])))
            else {
                return;
            };
            match crate::skin::check_skin_file(&path) {
                Ok(png) => {
                    let preview = crate::skin::head_from_skin(&png).map(|h| {
                        ui.ctx().load_texture(
                            "skin-preview",
                            egui::ColorImage::from_rgba_unmultiplied(h.size, &h.rgba),
                            egui::TextureOptions::NEAREST,
                        )
                    });
                    app.dialog = Some(super::dialogs::Dialog::Skin {
                        account: acc.uuid,
                        name: acc.name,
                        file: path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        png,
                        slim: false,
                        preview,
                    });
                }
                Err(e) => app.toast(format!("{e:#}"), true),
            }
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
