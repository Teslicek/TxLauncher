//! Modal dialogs: change group, rename, copy, delete, icon picker, launch progress.

use egui::{self, Color32, RichText};

use super::{App, icons, theme};
use crate::config::Config;
use crate::instance::CopyParts;
use crate::{paths, shortcut, util, validate};

pub enum Dialog {
    Group {
        inst: String,
        group: String,
    },
    Rename {
        inst: String,
        name: String,
    },
    Copy {
        inst: String,
        name: String,
        parts: CopyParts,
    },
    RenameGroup {
        old: String,
        new: String,
    },
    Delete {
        inst: String,
    },
    DeleteFiles {
        inst: String,
        kind: crate::packs::Kind,
        entries: Vec<crate::packs::Entry>,
    },
    Icon {
        inst: String,
        /// Every icon on offer, listed when the picker opens rather than on every frame.
        icons: Vec<String>,
    },
    Skin {
        account: String,
        name: String,
        file: String,
        png: Vec<u8>,
        slim: bool,
        preview: Option<egui::TextureHandle>,
    },
    Shortcut {
        inst: String,
        /// Account uuid; None uses whichever account is the default at launch time.
        account: Option<String>,
    },
}

/// Group names in use, sorted.
pub fn groups(app: &App) -> Vec<String> {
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
    selectable_row(ui, selected, cells, widths, 20.0)
}

/// An entry of a page list (Version, Mods, ... or the Settings pages), as tall as a button.
pub fn page_row(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    selectable_row(ui, selected, &[label], &[], theme::BUTTON_HEIGHT)
}

fn selectable_row(
    ui: &mut egui::Ui,
    selected: bool,
    cells: &[&str],
    widths: &[f32],
    height: f32,
) -> egui::Response {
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
        let width = widths.get(i).copied().unwrap_or(150.0);
        // Each cell stays in its column; the last one runs to the row's end.
        let right = if i + 1 == cells.len() {
            rect.right()
        } else {
            x + width - 6.0
        };
        let cell = egui::Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(right, rect.bottom()));
        painter.with_clip_rect(cell.intersect(rect)).text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            *text,
            egui::FontId::proportional(13.0),
            color,
        );
        x += width;
    }
    resp
}

/// Narrowest a table column can be dragged.
pub const MIN_COLUMN: f32 = 60.0;

/// A table's column titles; returns where it was drawn.
fn header_row(ui: &mut egui::Ui, cells: &[&str], widths: &[f32]) -> egui::Rect {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::WINDOW);
    let mut x = rect.left() + 6.0;
    for (text, width) in cells.iter().zip(widths) {
        painter.text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            *text,
            egui::FontId::proportional(13.0),
            theme::TEXT,
        );
        x += width;
    }
    rect
}

/// Header of a table whose column borders can be dragged, like Prism's. Returns every column's
/// width, and whether a border was dragged (the config then holds the new widths).
///
/// `fixed` are untitled leading columns that keep their width (a checkbox, an icon); `titles`
/// the resizable ones, of which `fill` takes the width the others leave. The others' widths are
/// kept in the config under `id`; `defaults` holds them until a border is first dragged.
pub fn table_header(
    ui: &mut egui::Ui,
    cfg: &mut Config,
    id: &str,
    fixed: &[f32],
    titles: &[&str],
    fill: usize,
    defaults: &[f32],
) -> (Vec<f32>, bool) {
    assert_eq!(defaults.len() + 1, titles.len(), "{id}: one default per column but the fill");
    let stored = cfg.columns.get(id).filter(|w| w.len() == defaults.len());
    let mut columns = stored.cloned().unwrap_or_else(|| defaults.to_vec());
    let fixed_w: f32 = fixed.iter().sum();
    let fill_w = (ui.available_width() - fixed_w - columns.iter().sum::<f32>()).max(MIN_COLUMN);
    columns.insert(fill, fill_w);

    let cells: Vec<&str> = fixed.iter().map(|_| "").chain(titles.iter().copied()).collect();
    let all: Vec<f32> = fixed.iter().chain(&columns).copied().collect();
    let header = header_row(ui, &cells, &all);
    let mut changed = false;
    let mut x = header.left() + fixed_w;
    for border in 0..titles.len() - 1 {
        x += columns[border];
        let grip = egui::Rect::from_center_size(
            egui::pos2(x, header.center().y),
            egui::vec2(8.0, header.height()),
        );
        let resp = ui.interact(grip, ui.id().with((id, border)), egui::Sense::drag());
        let active = resp.hovered() || resp.dragged();
        let color = if active {
            theme::HIGHLIGHT
        } else {
            Color32::from_gray(70)
        };
        ui.painter()
            .vline(x, header.y_range().shrink(4.0), egui::Stroke::new(1.0, color));
        if active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        // The column left of the border grows and the one right of it shrinks; the fill column
        // follows from the others. Neither side gets under MIN_COLUMN.
        let (left, right) = (border, border + 1);
        let (lo, hi) = (MIN_COLUMN - columns[left], columns[right] - MIN_COLUMN);
        let dx = if lo <= hi {
            resp.drag_delta().x.clamp(lo, hi)
        } else {
            0.0
        };
        if dx != 0.0 {
            columns[left] += dx;
            columns[right] -= dx;
            changed = true;
        }
    }
    if changed {
        let mut kept = columns.clone();
        kept.remove(fill);
        cfg.columns.insert(id.to_string(), kept);
    }
    (fixed.iter().chain(&columns).copied().collect(), changed)
}


/// Double-click on this row. egui counts any two clicks within 0.3 s as a double-click, even on
/// two different rows; this needs both clicks on the same one.
pub fn double_clicked(ui: &egui::Ui, resp: &egui::Response) -> bool {
    let last = egui::Id::new("last_clicked_row");
    let double =
        resp.double_clicked() && ui.data(|d| d.get_temp::<egui::Id>(last)) == Some(resp.id);
    if resp.clicked() {
        ui.data_mut(|d| d.insert_temp(last, resp.id));
    }
    double
}

/// OK / Cancel row, right-aligned like Qt dialogs. Returns (ok, cancel).
pub fn ok_cancel(ui: &mut egui::Ui, ok_label: &str, ok_enabled: bool) -> (bool, bool) {
    let mut out = (false, false);
    ui.add_space(6.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        out.1 = ui
            .add(egui::Button::new("Cancel").min_size(egui::vec2(80.0, theme::BUTTON_HEIGHT)))
            .clicked();
        out.0 = ui
            .add_enabled(
                ok_enabled,
                egui::Button::new(ok_label).min_size(egui::vec2(80.0, theme::BUTTON_HEIGHT)),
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
    let Some(mut dialog) = app.dialog.take() else {
        return;
    };
    let keep = match &mut dialog {
        Dialog::Group { inst, group } => change_group(app, ctx, inst, group),
        Dialog::Rename { inst, name } => {
            let mut done = false;
            let closed = modal("rename", "Rename instance", ctx, 320.0, |ui| {
                let r = ui.add(theme::text_field(name).desired_width(f32::INFINITY));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                // After the check: requesting focus first would hide that Enter just took it away.
                r.request_focus();
                let valid = validate::instance_name(name);
                theme::error_notice(ui, &valid);
                let (ok, cancel) = ok_cancel(ui, "OK", valid.is_ok());
                if (ok || enter) && valid.is_ok() {
                    let n = name.trim().to_string();
                    app.update_instance(inst, |c| c.name = n);
                    done = true;
                }
                done |= cancel;
            });
            !(done || closed)
        }
        Dialog::Skin {
            account,
            name,
            file,
            png,
            slim,
            preview,
        } => {
            let mut done = false;
            let closed = modal("skin", "Change skin", ctx, 340.0, |ui| {
                ui.horizontal(|ui| {
                    if let Some(t) = preview {
                        ui.image((t.id(), egui::vec2(48.0, 48.0)));
                    }
                    ui.vertical(|ui| {
                        ui.label(RichText::new(name.as_str()).strong());
                        ui.label(RichText::new(file.as_str()).color(theme::DIM_TEXT));
                    });
                });
                ui.add_space(4.0);
                ui.label("Arm model:");
                ui.radio_value(slim, false, "Classic (4 px arms, Steve)");
                ui.radio_value(slim, true, "Slim (3 px arms, Alex)");
                let (ok, cancel) = ok_cancel(ui, "Upload", true);
                if ok {
                    app.upload_skin(account, std::mem::take(png), *slim);
                    done = true;
                }
                done |= cancel;
            });
            !(done || closed)
        }
        Dialog::RenameGroup { old, new } => {
            let mut done = false;
            let closed = modal("rename_group", "Rename group", ctx, 320.0, |ui| {
                let r = ui.add(theme::text_field(new).desired_width(f32::INFINITY));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                // After the check: requesting focus first would hide that Enter just took it away.
                r.request_focus();
                let valid =
                    validate::instance_name(new).map_err(|e| e.replace("name", "group name"));
                theme::error_notice(ui, &valid);
                let (ok, cancel) = ok_cancel(ui, "OK", valid.is_ok());
                if (ok || enter) && valid.is_ok() {
                    app.rename_group(old, new.trim());
                    done = true;
                }
                done |= cancel;
            });
            !(done || closed)
        }
        Dialog::Copy { inst, name, parts } => {
            let mut done = false;
            let closed = modal("copy", "Copy instance", ctx, 360.0, |ui| {
                ui.label("Name of the copy:");
                let r = ui.add(theme::text_field(name).desired_width(f32::INFINITY));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(4.0);
                ui.label("Copy:");
                for (label, on) in parts.fields() {
                    theme::checkbox(ui, on, label);
                }
                ui.label(
                    RichText::new("The instance's settings are always copied.")
                        .color(theme::DIM_TEXT),
                );
                let valid = validate::instance_name(name);
                theme::error_notice(ui, &valid);
                let (ok, cancel) = ok_cancel(ui, "Copy", valid.is_ok());
                if (ok || enter) && valid.is_ok() {
                    if let Some(src) = app.instance(inst).cloned() {
                        match src.duplicate(name, parts) {
                            Ok(copy) => {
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
        Dialog::DeleteFiles {
            inst,
            kind,
            entries,
        } => {
            let mut done = false;
            let what = kind.label().to_lowercase();
            let closed = modal("delete_files", "Delete", ctx, 380.0, |ui| {
                let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
                ui.label(format!(
                    "Delete {}? This can't be undone.",
                    match names.as_slice() {
                        [one] => format!("\"{one}\""),
                        many => format!("{} {what}", many.len()),
                    }
                ));
                if names.len() > 1 {
                    for n in names.iter().take(8) {
                        ui.label(RichText::new(format!("  {n}")).color(theme::DIM_TEXT));
                    }
                }
                let (ok, cancel) = ok_cancel(ui, "Delete", true);
                if ok {
                    for e in entries.iter() {
                        if let Err(err) = crate::packs::delete(e) {
                            app.toast(
                                format!("{}: {err:#} (is the game still using it?)", e.name),
                                true,
                            );
                        }
                    }
                    app.edit.selected_files.clear();
                    if let Some(i) = app.instance(inst).cloned() {
                        app.refresh_packs(&i, *kind);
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
            let running = app.running_count(inst) > 0;
            let closed = modal("delete", "Delete instance", ctx, 360.0, |ui| {
                ui.label(format!(
                    "Delete \"{name}\"? Its worlds, mods and settings are removed permanently."
                ));
                if running {
                    ui.label(
                        RichText::new("Close or kill the running game first.").color(theme::ERROR),
                    );
                }
                let (ok, cancel) = ok_cancel(ui, "Delete", !running);
                if ok {
                    if let Some(i) = app.instance(inst).cloned() {
                        match i.delete() {
                            Ok(()) => {
                                app.sessions.retain(|s| s.inst != *inst);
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
        Dialog::Shortcut { inst, account } => shortcut_dialog(app, ctx, inst, account),
        Dialog::Icon { inst, icons } => {
            let current = app
                .instance(inst)
                .map(|i| i.cfg.icon.clone())
                .unwrap_or_default();
            match icon_picker(app, ctx, &current, icons) {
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

/// The built-in icons followed by the ones the user added.
pub fn icon_keys() -> Vec<String> {
    let mut keys: Vec<String> = icons::BUILTIN.iter().map(|s| s.to_string()).collect();
    keys.extend(icons::custom_icons());
    keys
}

fn icon_grid(app: &mut App, ui: &mut egui::Ui, current: &str, keys: &[String]) -> Option<String> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        for key in keys {
            let tex = app.icons.get(ui.ctx(), key);
            let img = egui::Image::new((tex, egui::vec2(48.0, 48.0)));
            let resp = ui
                .add(egui::Button::image(img).selected(key == current))
                .on_hover_text(key.trim_start_matches("file:"));
            if resp.clicked() {
                picked = Some(key.clone());
            }
        }
    });
    picked
}

fn add_custom_icon(app: &mut App) -> Option<String> {
    let file = crate::sysdialog::pick_file("Choose an icon", Some(("PNG image", &["png"])))?;
    let name = file.file_name()?.to_string_lossy().to_string();
    // Reject files that aren't readable images before copying them in.
    if let Err(e) = crate::icon_art::load_png(&file) {
        app.toast(format!("{name} can't be used as an icon: {e}"), true);
        return None;
    }
    if let Err(e) = std::fs::create_dir_all(paths::icons()) {
        app.toast(format!("Can't create the icons folder: {e}"), true);
        return None;
    }
    if let Err(e) = std::fs::copy(&file, paths::icons().join(&name)) {
        app.toast(format!("{e}"), true);
        return None;
    }
    let key = format!("file:{name}");
    app.icons.forget(&key);
    Some(key)
}

fn icon_picker(app: &mut App, ctx: &egui::Context, current: &str, keys: &[String]) -> IconPick {
    let mut result = IconPick::Open;
    let closed = modal("icons", "Choose icon", ctx, 460.0, |ui| {
        if let Some(k) = icon_grid(app, ui, current, keys) {
            result = IconPick::Picked(k);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Add icon...").clicked()
                && let Some(k) = add_custom_icon(app)
            {
                result = IconPick::Picked(k);
            }
            if ui.button("Open folder").clicked() {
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
        let r = ui.add(
            theme::text_field(group)
                .hint_text("No group")
                .desired_width(f32::INFINITY),
        );
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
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
        if ok || enter {
            let g = group.trim().to_string();
            app.update_instance(inst, |c| c.group = (!g.is_empty()).then_some(g));
            done = true;
        }
        done |= cancel;
    });
    !(done || closed)
}

fn shortcut_dialog(
    app: &mut App,
    ctx: &egui::Context,
    inst: &str,
    account: &mut Option<String>,
) -> bool {
    let Some(instance) = app.instance(inst).cloned() else {
        return false;
    };
    let accounts = app.account_heads();
    let mut done = false;
    let closed = modal("shortcut", "Create shortcut", ctx, 400.0, |ui| {
        ui.label(format!(
            "A Desktop shortcut that starts \"{}\" without opening the launcher.",
            instance.cfg.name
        ));
        ui.add_space(6.0);
        egui::Grid::new("shortcut_grid")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                ui.label("Account:");
                let current = accounts
                    .iter()
                    .find(|(a, _)| account.as_ref() == Some(&a.uuid))
                    .map(|(a, _)| super::account_label(a))
                    .unwrap_or_else(|| "Default account".into());
                egui::ComboBox::from_id_salt("shortcut_account")
                    .selected_text(current)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        theme::no_gaps(ui);
                        if super::account_row(ui, Some(account.is_none()), super::RowIcon::Glyph("👤"), "Default account").clicked() {
                            *account = None;
                            ui.close();
                        }
                        for (a, head) in &accounts {
                            let picked = account.as_ref() == Some(&a.uuid);
                            if super::account_row(ui, Some(picked), super::RowIcon::Head(*head), &super::account_label(a)).clicked() {
                                *account = Some(a.uuid.clone());
                                ui.close();
                            }
                        }
                    });
                ui.end_row();
            });
        let (ok, cancel) = ok_cancel(ui, "Create", true);
        if ok {
            let name = account
                .as_ref()
                .and_then(|u| app.accounts.accounts.iter().find(|a| &a.uuid == u))
                .map(|a| a.name.clone());
            // Drawing the icon and starting PowerShell take most of a second: not in the window's thread.
            let instance = instance.clone();
            app.spawn(move || {
                super::Msg::ShortcutCreated(shortcut::create(&instance, name.as_deref()).map_err(super::err_str))
            });
            done = true;
        }
        done |= cancel;
    });
    !(done || closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clicks the given rows (0 or 1) 0.1 s apart; returns whether each click was a
    /// double-click on its row.
    fn doubles(clicks: &[usize]) -> Vec<bool> {
        let ctx = egui::Context::default();
        let mut centers = [egui::Pos2::ZERO; 2];
        let mut out = Vec::new();
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>, centers: &mut [egui::Pos2; 2]| {
            time += 0.05;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 200.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut hit = false;
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for (i, center) in centers.iter_mut().enumerate() {
                        let resp = table_row(ui, false, &[&format!("row {i}")], &[150.0]);
                        *center = resp.rect.center();
                        hit |= double_clicked(ui, &resp);
                    }
                });
            });
            hit
        };
        frame(Vec::new(), &mut centers);
        for &row in clicks {
            let pos = centers[row];
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            frame(vec![egui::Event::PointerMoved(pos), button(true)], &mut centers);
            out.push(frame(vec![button(false)], &mut centers));
        }
        out
    }

    #[test]
    fn quick_clicks_on_two_rows_are_not_a_double_click() {
        assert_eq!(doubles(&[0, 1]), [false, false]);
        assert_eq!(doubles(&[1, 1]), [false, true]);
    }

    /// Drags border `border` of a table header by `dx` in an 800 px wide window and returns the
    /// widths the config keeps for it (or None when nothing was stored).
    fn drag_border(
        fixed: &[f32],
        titles: &[&str],
        fill: usize,
        defaults: &[f32],
        border: usize,
        dx: f32,
    ) -> Option<Vec<f32>> {
        let ctx = egui::Context::default();
        let mut cfg = Config::default();
        // One frame with `events`; returns where the border is (where the columns before it end).
        let mut frame = |events: Vec<egui::Event>| {
            let mut x = 0.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 200.0),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let (widths, _) =
                            table_header(ui, &mut cfg, "t", fixed, titles, fill, defaults);
                        x = widths[..fixed.len() + border + 1].iter().sum();
                    });
            });
            x
        };
        let at = egui::pos2(frame(Vec::new()), 11.0);
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        frame(vec![egui::Event::PointerMoved(at + egui::vec2(dx, 0.0))]);
        cfg.columns.get("t").cloned()
    }

    #[test]
    fn dragging_a_column_border_resizes_it() {
        // Mods: Name fills the middle; Version and Authors are kept.
        let mods = |border, dx| {
            drag_border(&[28.0, 40.0], &["Name", "Version", "Authors"], 0, &[110.0, 140.0], border, dx)
        };
        // After Name: Version's left edge moves, so Version gets narrower.
        assert_eq!(mods(0, 30.0), Some(vec![80.0, 140.0]));
        // After Version: Version gets wider and Authors narrower by the same amount.
        assert_eq!(mods(1, 30.0), Some(vec![140.0, 110.0]));
        // Never narrower than MIN_COLUMN.
        assert_eq!(mods(0, 200.0), Some(vec![MIN_COLUMN, 140.0]));

        // Last column fills: dragging widens the first, up to leaving MIN_COLUMN for the last.
        let two = |dx| drag_border(&[], &["Name", "Version"], 1, &[220.0], 0, dx);
        assert_eq!(two(30.0), Some(vec![250.0]));
        assert_eq!(two(5000.0), Some(vec![800.0 - MIN_COLUMN]));
    }
}
