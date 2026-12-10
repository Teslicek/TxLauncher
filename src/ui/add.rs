//! The Add Instance page: name, group and icon, the Minecraft version and the mod loader. It fills
//! the main area like Settings, next to the instance list.

use egui::{self, Color32, RichText};

use super::dialogs::{groups, ok_cancel, table_header, table_row};
use super::{App, View, icons, theme};
use crate::fabric::LoaderInfo;
use crate::instance::{Instance, InstanceConfig, Loader};
use crate::validate;

pub struct NewInstance {
    name: String,
    group: String,
    icon: String,
    version: String,
    filter: String,
    releases: bool,
    snapshots: bool,
    old: bool,
    fabric: bool,
    loader_version: String,
}

/// Opens the page with an empty form, the latest release picked.
pub fn open(app: &mut App) {
    app.ensure_manifest();
    app.adding = Some(NewInstance {
        name: String::new(),
        group: String::new(),
        icon: "grass".into(),
        version: app
            .manifest
            .as_ref()
            .map(|m| m.latest.release.clone())
            .unwrap_or_default(),
        filter: String::new(),
        releases: true,
        snapshots: app.cfg.show_snapshots,
        old: false,
        fabric: false,
        loader_version: String::new(),
    });
    app.view = View::AddInstance;
}

/// Leaves the page, dropping the form.
fn close(app: &mut App) {
    app.adding = None;
    app.view = View::Instance;
}

/// Picks the latest release once the version list arrives, if the page opened before it did.
pub fn manifest_arrived(app: &mut App) {
    if let (Some(ni), Some(m)) = (app.adding.as_mut(), &app.manifest)
        && ni.version.is_empty()
    {
        ni.version = m.latest.release.clone();
    }
}

pub fn loaders_arrived(app: &mut App, game: &str, list: &[LoaderInfo]) {
    if let Some(ni) = app.adding.as_mut()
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
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let mut ni = app
        .adding
        .take()
        .expect("the Add Instance page is opened with its form");
    let mut import = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new("➕").size(30.0));
        ui.vertical(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("New instance").size(19.0).strong());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Import .mrpack...").on_hover_text("Make an instance from a Modrinth modpack").clicked() {
                import = crate::sysdialog::pick_file("Import a Modrinth modpack", Some(("Modrinth modpack", &["mrpack"])));
            }
        });
    });
    if let Some(file) = import {
        app.import_modpack(file);
    }
    ui.separator();
    if form(app, ui, &mut ni) {
        app.adding = Some(ni);
    }
}

/// Draws the form; false once it's done (created or cancelled).
fn form(app: &mut App, ui: &mut egui::Ui, ni: &mut NewInstance) -> bool {
    let mut pick_icon = false;
    let existing_groups = groups(app);

    // Header: icon on the left, name and group on the right (as in Prism).
    ui.horizontal(|ui| {
        let tex = app.icons.get(ui.ctx(), &ni.icon);
        if ui
            .add(egui::Button::image(egui::Image::new((
                tex,
                egui::vec2(56.0, 56.0),
            ))))
            .on_hover_text("Change icon")
            .clicked()
        {
            pick_icon = true;
        }
        egui::Grid::new("ni_head")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label("Name:");
                ui.add(
                    theme::text_field(&mut ni.name)
                        .hint_text(theme::hint(ni.version.as_str()))
                        .desired_width(480.0),
                );
                ui.end_row();
                ui.label("Group:");
                ui.horizontal(|ui| {
                    ui.add(
                        theme::text_field(&mut ni.group)
                            .hint_text(theme::hint("No group"))
                            .desired_width(380.0),
                    );
                    egui::ComboBox::from_id_salt("ni_groups")
                        .selected_text("")
                        .width(90.0)
                        .show_ui(ui, |ui| {
                            theme::no_gaps(ui);
                            for g in &existing_groups {
                                if ui.selectable_label(&ni.group == g, g).clicked() {
                                    ni.group = g.clone();
                                }
                            }
                        });
                });
                ui.end_row();
            });
    });
    ui.add_space(6.0);

    // Version table with filters on the right; the table takes the height the page has left
    // above the mod loader and the buttons.
    let table_height = (ui.available_height() - 210.0).max(120.0);
    let mut want_loaders = None;
    let mut resized = false;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width() - 140.0);
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (widths, dragged) = table_header(
                        ui,
                        &mut app.cfg,
                        "add_versions",
                        &[],
                        &["Version", "Released", "Type"],
                        2,
                        &[150.0, 150.0],
                    );
                    resized = dragged;
                    match (&app.manifest, &app.manifest_error) {
                        (Some(m), _) => {
                            egui::ScrollArea::vertical()
                                .min_scrolled_height(table_height)
                                .max_height(table_height)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let filter = ni.filter.trim();
                                    for v in m.versions.iter().filter(|v| {
                                        let kind_ok = match v.kind.as_str() {
                                            "release" => ni.releases,
                                            "snapshot" => ni.snapshots,
                                            _ => ni.old,
                                        };
                                        kind_ok && v.id.contains(filter)
                                    }) {
                                        let selected = ni.version == v.id;
                                        let date = v.release_time.get(..10).unwrap_or("");
                                        let r = table_row(
                                            ui,
                                            selected,
                                            &[&v.id, date, &v.kind],
                                            &widths,
                                        );
                                        if r.clicked() {
                                            ni.version = v.id.clone();
                                            ni.loader_version.clear();
                                        }
                                    }
                                });
                        }
                        (None, Some(e)) => {
                            ui.label(
                                RichText::new(format!("Could not load versions: {e}"))
                                    .color(Color32::LIGHT_RED),
                            );
                        }
                        (None, None) => {
                            ui.spinner();
                        }
                    }
                });
            ui.add(
                theme::text_field(&mut ni.filter)
                    .hint_text(theme::hint("Search"))
                    .desired_width(f32::INFINITY),
            );
        });
        ui.vertical(|ui| {
            ui.label(RichText::new("Filter").strong());
            theme::checkbox(ui, &mut ni.releases, "Releases");
            theme::checkbox(ui, &mut ni.snapshots, "Snapshots");
            theme::checkbox(ui, &mut ni.old, "Old versions");
            ui.add_space(8.0);
            if ui.button("Refresh").clicked() {
                app.load_manifest();
            }
        });
    });
    if resized {
        app.save_config();
    }

    ui.add_space(8.0);
    ui.label(RichText::new("Mod loader").strong());
    ui.horizontal(|ui| {
        ui.radio_value(&mut ni.fabric, false, "None");
        ui.radio_value(&mut ni.fabric, true, "Fabric");
        if ni.fabric && !ni.version.is_empty() {
            ui.add_space(20.0);
            match app.fabric_loaders.get(&ni.version) {
                Some(Ok(list)) if list.is_empty() => {
                    ui.label(
                        RichText::new(format!("Fabric does not support {}", ni.version))
                            .color(Color32::LIGHT_RED),
                    );
                }
                Some(Ok(list)) => {
                    ui.label("Loader version:");
                    egui::ComboBox::from_id_salt("ni_loader")
                        .selected_text(&ni.loader_version)
                        .show_ui(ui, |ui| {
                            theme::no_gaps(ui);
                            for l in list.iter().take(50) {
                                ui.selectable_value(
                                    &mut ni.loader_version,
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
                    want_loaders = Some(ni.version.clone());
                    ui.spinner();
                }
            }
        }
    });

    // An empty name falls back to the version, so only a non-empty one needs checking.
    let name_ok = if ni.name.trim().is_empty() {
        Ok(())
    } else {
        validate::instance_name(&ni.name)
    };
    theme::error_notice(ui, &name_ok);
    if ni.version.is_empty() {
        ui.label(RichText::new("Pick a Minecraft version.").color(theme::DIM_TEXT));
    }
    let ready = name_ok.is_ok()
        && !ni.version.is_empty()
        && (!ni.fabric || !ni.loader_version.is_empty());
    let (create, cancel) = ok_cancel(ui, "OK", ready);

    if pick_icon {
        // Cycle through the built-in icons; the full picker is on the main window's icon button.
        let pos = icons::BUILTIN
            .iter()
            .position(|k| *k == ni.icon)
            .map_or(0, |p| (p + 1) % icons::BUILTIN.len());
        ni.icon = icons::BUILTIN[pos].to_string();
    }
    if let Some(v) = want_loaders {
        app.request_fabric_loaders(&v);
    }
    if cancel {
        close(app);
        return false;
    }
    if !create {
        return true;
    }
    let name = if ni.name.trim().is_empty() {
        ni.version.clone()
    } else {
        ni.name.trim().to_string()
    };
    let loader = if ni.fabric {
        Loader::Fabric {
            version: ni.loader_version.clone(),
        }
    } else {
        Loader::Vanilla
    };
    let group = ni.group.trim();
    let cfg = InstanceConfig {
        name,
        game_version: ni.version.clone(),
        loader,
        icon: ni.icon.clone(),
        group: (!group.is_empty()).then(|| group.to_string()),
        ..Default::default()
    };
    match Instance::create(cfg) {
        Ok(inst) => {
            close(app);
            app.reload_instances();
            app.select(&inst.id);
            false
        }
        Err(e) => {
            // The form stays, so nothing typed is lost.
            app.toast(format!("{e:#}"), true);
            true
        }
    }
}
