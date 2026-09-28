//! Modal dialogs: new instance, change group, rename, copy, delete, icon picker, launch progress.

use eframe::egui::{self, Color32, RichText};

use super::{App, EditPage, icons, theme};
use crate::fabric::LoaderInfo;
use crate::instance::{Instance, InstanceConfig, Loader};
use crate::{paths, util};

pub struct NewInstance {
    pub name: String,
    pub group: String,
    pub icon: String,
    pub version: String,
    pub filter: String,
    pub releases: bool,
    pub snapshots: bool,
    pub old: bool,
    pub fabric: bool,
    pub loader_version: String,
}

pub enum Dialog {
    NewInstance(Box<NewInstance>),
    Group { inst: String, group: String },
    Rename { inst: String, name: String },
    Copy { inst: String, name: String },
    Delete { inst: String },
    Icon { inst: String },
}

impl Dialog {
    pub fn new_instance(app: &App) -> Dialog {
        Dialog::NewInstance(Box::new(NewInstance {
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
        }))
    }
}

pub fn loaders_arrived(app: &mut App, game: &str, list: &[LoaderInfo]) {
    if let Some(Dialog::NewInstance(ni)) = app.dialog.as_mut()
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

fn groups(app: &App) -> Vec<String> {
    let mut g: Vec<String> = app
        .instances
        .iter()
        .filter_map(|i| i.cfg.group.clone())
        .filter(|g| !g.is_empty())
        .collect();
    g.sort();
    g.dedup();
    g
}

/// A clickable table row with Prism's green selection. Returns the row's response.
pub fn table_row(
    ui: &mut egui::Ui,
    selected: bool,
    cells: &[&str],
    widths: &[f32],
) -> egui::Response {
    let height = 20.0;
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click(),
    );
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 0.0, theme::HIGHLIGHT);
    } else if resp.hovered() {
        painter.rect_filled(rect, 0.0, Color32::from_white_alpha(12));
    }
    let color = if selected {
        Color32::BLACK
    } else {
        theme::TEXT
    };
    let mut x = rect.left() + 6.0;
    for (i, text) in cells.iter().enumerate() {
        painter.text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            *text,
            egui::FontId::proportional(13.0),
            color,
        );
        x += widths.get(i).copied().unwrap_or(150.0);
    }
    resp
}

/// OK / Cancel row, right-aligned like Qt dialogs. Returns (ok, cancel).
fn ok_cancel(ui: &mut egui::Ui, ok_label: &str, ok_enabled: bool) -> (bool, bool) {
    let mut out = (false, false);
    ui.add_space(6.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        out.1 = ui
            .add(egui::Button::new("Cancel").min_size(egui::vec2(80.0, 24.0)))
            .clicked();
        out.0 = ui
            .add_enabled(
                ok_enabled,
                egui::Button::new(ok_label).min_size(egui::vec2(80.0, 24.0)),
            )
            .clicked();
    });
    out
}

fn modal(
    id: &str,
    title: &str,
    ctx: &egui::Context,
    width: f32,
    content: impl FnOnce(&mut egui::Ui),
) -> bool {
    let resp = egui::Modal::new(egui::Id::new(id)).show(ctx, |ui| {
        ui.set_width(width);
        ui.label(RichText::new(title).strong().size(15.0));
        ui.separator();
        content(ui);
    });
    resp.should_close()
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    launch_progress(app, ctx);
    let Some(mut dialog) = app.dialog.take() else {
        return;
    };
    let keep = match &mut dialog {
        Dialog::NewInstance(ni) => new_instance(app, ctx, ni),
        Dialog::Group { inst, group } => change_group(app, ctx, inst, group),
        Dialog::Rename { inst, name } => {
            let mut done = false;
            let closed = modal("rename", "Rename instance", ctx, 320.0, |ui| {
                let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                r.request_focus();
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let (ok, cancel) = ok_cancel(ui, "OK", !name.trim().is_empty());
                if (ok || enter) && !name.trim().is_empty() {
                    let n = name.trim().to_string();
                    app.update_instance(inst, |c| c.name = n);
                    done = true;
                }
                done |= cancel;
            });
            !(done || closed)
        }
        Dialog::Copy { inst, name } => {
            let mut done = false;
            let closed = modal("copy", "Copy instance", ctx, 340.0, |ui| {
                ui.label("Name of the copy:");
                ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                ui.label(
                    RichText::new("Worlds, mods, configs and settings are copied.")
                        .color(theme::DIM_TEXT),
                );
                let (ok, cancel) = ok_cancel(ui, "Copy", !name.trim().is_empty());
                if ok {
                    if let Some(src) = app.instance(inst).cloned() {
                        match src.duplicate() {
                            Ok(mut copy) => {
                                copy.cfg.name = name.trim().to_string();
                                let _ = copy.save();
                                app.reload_instances();
                                app.selected = Some(copy.id);
                            }
                            Err(e) => app.toast(format!("{e:#}"), true),
                        }
                    }
                    done = true;
                }
                done |= cancel;
            });
            !(done || closed)
        }
        Dialog::Delete { inst } => {
            let mut done = false;
            let name = app
                .instance(inst)
                .map(|i| i.cfg.name.clone())
                .unwrap_or_default();
            let closed = modal("delete", "Delete instance", ctx, 360.0, |ui| {
                ui.label(format!(
                    "Delete \"{name}\"? Its worlds, mods and settings are removed permanently."
                ));
                let (ok, cancel) = ok_cancel(ui, "Delete", true);
                if ok {
                    if let Some(i) = app.instance(inst).cloned() {
                        match i.delete() {
                            Ok(()) => {
                                app.sessions.remove(inst.as_str());
                                app.mods.remove(inst.as_str());
                                app.reload_instances();
                            }
                            Err(e) => app.toast(format!("{e:#}"), true),
                        }
                    }
                    done = true;
                }
                done |= cancel;
            });
            !(done || closed)
        }
        Dialog::Icon { inst } => {
            let current = app
                .instance(inst)
                .map(|i| i.cfg.icon.clone())
                .unwrap_or_default();
            match icon_picker(app, ctx, &current) {
                IconPick::Picked(icon) => {
                    app.update_instance(inst, |c| c.icon = icon);
                    false
                }
                IconPick::Closed => false,
                IconPick::Open => true,
            }
        }
    };
    if keep && app.dialog.is_none() {
        app.dialog = Some(dialog);
    }
}

enum IconPick {
    Open,
    Closed,
    Picked(String),
}

fn icon_grid(app: &mut App, ui: &mut egui::Ui, current: &str) -> Option<String> {
    let mut picked = None;
    let mut keys: Vec<String> = icons::BUILTIN.iter().map(|s| s.to_string()).collect();
    keys.extend(icons::custom_icons());
    ui.horizontal_wrapped(|ui| {
        for key in keys {
            let tex = app.icons.get(ui.ctx(), &key);
            let img = egui::Image::new((tex, egui::vec2(48.0, 48.0)));
            let resp = ui
                .add(egui::Button::image(img).selected(key == current))
                .on_hover_text(key.trim_start_matches("file:"));
            if resp.clicked() {
                picked = Some(key);
            }
        }
    });
    picked
}

fn add_custom_icon(app: &mut App) -> Option<String> {
    let file = rfd::FileDialog::new()
        .add_filter("PNG image", &["png"])
        .pick_file()?;
    let name = file.file_name()?.to_string_lossy().to_string();
    std::fs::create_dir_all(paths::icons()).ok()?;
    if let Err(e) = std::fs::copy(&file, paths::icons().join(&name)) {
        app.toast(format!("{e}"), true);
        return None;
    }
    let key = format!("file:{name}");
    app.icons.forget(&key);
    Some(key)
}

fn icon_picker(app: &mut App, ctx: &egui::Context, current: &str) -> IconPick {
    let mut result = IconPick::Open;
    let closed = modal("icons", "Choose icon", ctx, 460.0, |ui| {
        if let Some(k) = icon_grid(app, ui, current) {
            result = IconPick::Picked(k);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Add Icon...").clicked()
                && let Some(k) = add_custom_icon(app)
            {
                result = IconPick::Picked(k);
            }
            if ui.button("View Folder").clicked() {
                util::open_path(&paths::icons());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    result = IconPick::Closed;
                }
            });
        });
    });
    if closed && matches!(result, IconPick::Open) {
        IconPick::Closed
    } else {
        result
    }
}

fn change_group(app: &mut App, ctx: &egui::Context, inst: &str, group: &mut String) -> bool {
    let existing = groups(app);
    let mut done = false;
    let closed = modal("group", "Change group", ctx, 320.0, |ui| {
        ui.label("Enter a new group name, pick an existing one, or leave empty for no group:");
        ui.add(
            egui::TextEdit::singleline(group)
                .hint_text("No group")
                .desired_width(f32::INFINITY),
        );
        if !existing.is_empty() {
            egui::Frame::new()
                .fill(theme::BASE)
                .inner_margin(4)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for g in &existing {
                        if ui.selectable_label(group == g, g).clicked() {
                            *group = g.clone();
                        }
                    }
                });
        }
        let (ok, cancel) = ok_cancel(ui, "OK", true);
        if ok {
            let g = group.trim().to_string();
            app.update_instance(inst, |c| c.group = (!g.is_empty()).then_some(g));
            done = true;
        }
        done |= cancel;
    });
    !(done || closed)
}

fn new_instance(app: &mut App, ctx: &egui::Context, ni: &mut NewInstance) -> bool {
    let mut done = false;
    let mut create = false;
    let mut want_loaders = None;
    let mut pick_icon = false;
    let existing_groups = groups(app);

    let closed = modal("new_instance", "New Instance", ctx, 680.0, |ui| {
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
                        egui::TextEdit::singleline(&mut ni.name)
                            .hint_text(ni.version.as_str())
                            .desired_width(480.0),
                    );
                    ui.end_row();
                    ui.label("Group:");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut ni.group)
                                .hint_text("No group")
                                .desired_width(380.0),
                        );
                        egui::ComboBox::from_id_salt("ni_groups")
                            .selected_text("")
                            .width(90.0)
                            .show_ui(ui, |ui| {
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

        // Version table with filters on the right.
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(520.0);
                egui::Frame::new()
                    .fill(theme::BASE)
                    .stroke(egui::Stroke::new(1.0, theme::BORDER))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::Grid::new("ni_ver_head")
                            .num_columns(3)
                            .min_col_width(150.0)
                            .show(ui, |ui| {
                                ui.label(RichText::new("Version").strong());
                                ui.label(RichText::new("Released").strong());
                                ui.label(RichText::new("Type").strong());
                                ui.end_row();
                            });
                        ui.separator();
                        match (&app.manifest, &app.manifest_error) {
                            (Some(m), _) => {
                                egui::ScrollArea::vertical()
                                    .min_scrolled_height(220.0)
                                    .max_height(220.0)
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
                                                &[150.0, 150.0, 150.0],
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
                    egui::TextEdit::singleline(&mut ni.filter)
                        .hint_text("Search")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.vertical(|ui| {
                ui.label(RichText::new("Filter").strong());
                ui.checkbox(&mut ni.releases, "Releases");
                ui.checkbox(&mut ni.snapshots, "Snapshots");
                ui.checkbox(&mut ni.old, "Old versions");
                ui.add_space(8.0);
                if ui.button("Refresh").clicked() {
                    app.load_manifest();
                }
            });
        });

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
                                for l in list.iter().take(50) {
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
                        ui.label(RichText::new(e).color(Color32::LIGHT_RED));
                    }
                    None => {
                        want_loaders = Some(ni.version.clone());
                        ui.spinner();
                    }
                }
            }
        });

        let ready = !ni.version.is_empty() && (!ni.fabric || !ni.loader_version.is_empty());
        let (ok, cancel) = ok_cancel(ui, "OK", ready);
        create = ok;
        done = cancel;
    });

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
    if create {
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
                app.reload_instances();
                app.selected = Some(inst.id);
            }
            Err(e) => app.toast(format!("{e:#}"), true),
        }
        return false;
    }
    !(done || closed)
}

/// Prism shows a small modal while the game is being prepared.
fn launch_progress(app: &mut App, ctx: &egui::Context) {
    let Some((id, session)) = app
        .sessions
        .iter()
        .find(|(_, s)| s.running && s.pid.is_none())
    else {
        return;
    };
    let name = app
        .instance(id)
        .map(|i| i.cfg.name.clone())
        .unwrap_or_default();
    let (fraction, label) = (session.progress.fraction(), session.progress.label());
    let id = id.clone();
    let mut open_log = false;
    egui::Modal::new(egui::Id::new("launching")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(RichText::new(format!("Launching {name}")).strong());
        ui.add_space(4.0);
        ui.label(&label);
        ui.add(
            egui::ProgressBar::new(fraction.unwrap_or(0.0))
                .animate(fraction.is_none())
                .desired_width(380.0),
        );
        ui.add_space(4.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Show log").clicked() {
                open_log = true;
            }
        });
    });
    if open_log {
        app.open_edit(&id, EditPage::Log);
    }
}

/// Desktop shortcut that runs `txlauncher.exe --launch <instance>`, skipping the window entirely.
pub fn create_shortcut(inst: &Instance) -> anyhow::Result<()> {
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
