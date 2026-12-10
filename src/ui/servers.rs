//! Servers page: the instance's multiplayer server list (servers.dat), like Prism's.

use egui::{Color32, RichText};

use super::dialogs::{double_clicked, table_header};
use super::edit::{page_title, side_button};
use super::files::icon_texture;
use super::{App, theme};
use crate::instance::Instance;
use crate::servers::{self, ResourcePacks, Server};
use crate::validate;

const ROW: f32 = 38.0;

pub fn page(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    page_title(ui, "Servers");
    let path = inst.game_dir().join("servers.dat");
    // Read once per visit (and on Refresh), not every frame.
    let loaded = app.edit.servers.take().unwrap_or_else(|| servers::load(&path).map_err(|e| format!("{e:#}")));
    let mut list = match loaded {
        Ok(list) => list,
        Err(e) => {
            ui.label(RichText::new(format!("⚠ {e}")).color(theme::ERROR));
            if !ui.button("Refresh").clicked() {
                app.edit.servers = Some(Err(e));
            }
            return;
        }
    };
    let selected = app.edit.selected_server.filter(|&i| i < list.servers.len());
    let mut action = None;
    let mut changed = false;

    egui::SidePanel::right("server_buttons")
        .exact_width(170.0)
        .show_inside(ui, |ui| {
            let last = list.servers.len().saturating_sub(1);
            for (label, key, enabled) in [
                ("Add server", "add", true),
                ("Delete", "delete", selected.is_some()),
                ("Move up", "up", selected.is_some_and(|i| i > 0)),
                ("Move down", "down", selected.is_some_and(|i| i < last)),
                ("Join", "join", selected.is_some_and(|i| !list.servers[i].address().trim().is_empty())),
                ("Refresh", "refresh", true),
            ] {
                if side_button(ui, label, enabled) {
                    action = Some(key);
                }
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new("The game reloads this list when you open its Multiplayer screen.")
                    .color(theme::DIM_TEXT),
            );
        });

    if let Some(i) = selected {
        egui::TopBottomPanel::bottom("server_editor")
            .frame(egui::Frame::new().inner_margin(egui::Margin { top: 8, ..Default::default() }))
            .show_inside(ui, |ui| {
                changed |= editor(ui, &mut list.servers[i]);
            });
    }

    let mut resized = false;
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| {
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // Icon, then Name (which takes the rest), Address and Resource packs.
                    let (widths, dragged) = table_header(
                        ui,
                        &mut app.cfg,
                        "servers",
                        &[44.0],
                        &["Name", "Address", "Resource packs"],
                        0,
                        &[220.0, 120.0],
                    );
                    resized = dragged;
                    if list.servers.is_empty() {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("  No servers yet. Use \"Add server\" to add one.")
                                .color(theme::DIM_TEXT),
                        );
                    }
                    let icons = &mut app.mod_icons;
                    egui::ScrollArea::vertical().auto_shrink(false).show_rows(
                        ui,
                        ROW,
                        list.servers.len(),
                        |ui, range| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for i in range {
                                let resp = row(ui, icons, &list.servers[i], selected == Some(i), &widths);
                                if resp.clicked() {
                                    app.edit.selected_server = Some(i);
                                }
                                if double_clicked(ui, &resp) {
                                    app.edit.selected_server = Some(i);
                                    action = Some("join");
                                }
                            }
                        },
                    );
                });
        });

    if resized {
        app.save_config();
    }
    let selected = app.edit.selected_server.filter(|&i| i < list.servers.len());
    let mut join = None;
    match (action, selected) {
        (Some("add"), _) => {
            list.servers.push(Server::new("Minecraft Server", ""));
            app.edit.selected_server = Some(list.servers.len() - 1);
            changed = true;
        }
        (Some("delete"), Some(i)) => {
            list.servers.remove(i);
            app.edit.selected_server = None;
            changed = true;
        }
        (Some("up"), Some(i)) if i > 0 => {
            list.servers.swap(i, i - 1);
            app.edit.selected_server = Some(i - 1);
            changed = true;
        }
        (Some("down"), Some(i)) if i + 1 < list.servers.len() => {
            list.servers.swap(i, i + 1);
            app.edit.selected_server = Some(i + 1);
            changed = true;
        }
        (Some("join"), Some(i)) => join = Some(list.servers[i].address().trim().to_string()),
        _ => {}
    }
    if changed && let Err(e) = servers::save(&path, &list) {
        app.toast(format!("Couldn't save the server list: {e:#}"), true);
    }
    if action == Some("refresh") {
        app.edit.selected_server = None;
    } else {
        app.edit.servers = Some(Ok(list));
    }
    if let Some(address) = join {
        match validate::server_address(&address) {
            Ok(()) => app.launch(&inst.id, None, false, Some(&address)),
            Err(e) => app.toast(e, true),
        }
    }
}

/// Name, address and resource pack choice of the selected server. Returns whether it changed.
fn editor(ui: &mut egui::Ui, server: &mut Server) -> bool {
    let mut changed = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::Grid::new("server_edit")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Name");
                let mut name = server.name().to_string();
                if ui.add(theme::text_field(&mut name).desired_width(320.0)).changed() {
                    server.set_name(&name);
                    changed = true;
                }
                ui.end_row();
                ui.label("Address");
                let mut address = server.address().to_string();
                if ui
                    .add(theme::text_field(&mut address).hint_text(theme::hint("host[:port]")).desired_width(320.0))
                    .changed()
                {
                    server.set_address(&address);
                    changed = true;
                }
                ui.end_row();
                ui.label("Resource packs");
                let mut packs = server.resource_packs();
                egui::ComboBox::from_id_salt("server_packs")
                    .selected_text(packs.label())
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        theme::no_gaps(ui);
                        for p in ResourcePacks::ALL {
                            ui.selectable_value(&mut packs, p, p.label());
                        }
                    });
                if packs != server.resource_packs() {
                    server.set_resource_packs(packs);
                    changed = true;
                }
                ui.end_row();
            });
        theme::error_notice(ui, &validate::server_address(server.address()));
    });
    changed
}

/// Icon, then name, address and resource pack choice, each in its column.
fn row(
    ui: &mut egui::Ui,
    icons: &mut super::files::IconTextures,
    server: &Server,
    selected: bool,
    widths: &[f32],
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 0.0, theme::HIGHLIGHT);
    } else if resp.hovered() {
        painter.rect_filled(rect, 0.0, Color32::from_white_alpha(12));
    }
    let color = if selected { Color32::BLACK } else { theme::TEXT };
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + widths[0] / 2.0, rect.center().y),
        egui::vec2(32.0, 32.0),
    );
    match &server.icon {
        Some(icon) => {
            let tex = icon_texture(ui, icons, icon);
            painter.image(
                tex,
                icon_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            painter.rect_filled(icon_rect.shrink(2.0), 3.0, Color32::from_gray(55));
        }
    }
    let mut x = rect.left() + widths[0] + 6.0;
    let cells = [server.name(), server.address(), server.resource_packs().label()];
    for (text, width) in cells.into_iter().zip(&widths[1..]) {
        let cell = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(x + width - 8.0, rect.bottom()));
        painter.with_clip_rect(cell.intersect(rect)).text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(13.0),
            color,
        );
        x += width;
    }
    resp
}
