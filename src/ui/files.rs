//! Resource Packs, Shader Packs and Worlds pages, the instance's folder menu, and files
//! dropped onto the window from Explorer.

use egui::{Color32, RichText};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use super::edit::page_kind;
use super::{App, Msg, View, dialogs, theme};
use crate::instance::Instance;
use crate::mods::Icon;
use crate::packs::{self, Kind};

pub type IconTextures = HashMap<usize, (Arc<Icon>, egui::TextureHandle)>;

/// Texture for a decoded icon, created on first use and shared while the icon lives.
pub fn icon_texture(ui: &egui::Ui, icons: &mut IconTextures, icon: &Arc<Icon>) -> egui::TextureId {
    let key = Arc::as_ptr(icon) as usize;
    icons
        .entry(key)
        .or_insert_with(|| {
            let t = ui.ctx().load_texture(
                format!("file-icon-{key}"),
                egui::ColorImage::from_rgba_unmultiplied(icon.size, &icon.rgba),
                egui::TextureOptions::NEAREST,
            );
            (icon.clone(), t)
        })
        .1
        .id()
}

impl App {
    pub fn refresh_packs(&mut self, inst: &Instance, kind: Kind) {
        let key = (inst.id.clone(), kind);
        if !self.packs_loading.insert(key) {
            return;
        }
        let dir = inst.game_dir().join(kind.folder());
        let id = inst.id.clone();
        self.spawn(move || Msg::PackList {
            inst: id,
            kind,
            entries: packs::list(&dir, kind),
        });
    }

    /// Refreshes whichever list shows files of `kind`.
    pub fn refresh_kind(&mut self, inst: &Instance, kind: Kind) {
        match kind {
            Kind::Mods => self.refresh_mods(inst),
            _ => self.refresh_packs(inst, kind),
        }
    }

    /// Copies files dropped on the window (or picked with "Add file...") into the instance.
    /// `target` is the page's kind; None sorts each file by what it contains.
    pub fn add_files(&mut self, inst: &Instance, target: Option<Kind>, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if self.running_count(&inst.id) > 0 && target.is_none_or(|k| k == Kind::Mods) {
            // Mods are locked while the game runs; packs and worlds can still be added.
            let any_mods = files
                .iter()
                .any(|f| target == Some(Kind::Mods) || packs::classify(f) == Some(Kind::Mods));
            if any_mods {
                self.toast("Close the game before adding mods.", true);
                return;
            }
        }
        let fabric = matches!(inst.cfg.loader, crate::instance::Loader::Fabric { .. });
        let (id, game_dir) = (inst.id.clone(), inst.game_dir());
        self.spawn(move || {
            let mut added = Vec::new();
            let mut errors = Vec::new();
            for f in files {
                let name = f
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let kind = match packs::classify(&f) {
                    // A file clearly of another kind goes where it belongs, whatever page
                    // it was dropped on (a world zip dropped on Mods, for example).
                    Some(k) => k,
                    None => match target {
                        Some(k) if k != Kind::Worlds && k != Kind::Mods => k,
                        _ => {
                            errors.push(format!(
                                "{name}: not a mod, resource pack, shader pack or world"
                            ));
                            continue;
                        }
                    },
                };
                if kind == Kind::Mods && !fabric {
                    errors.push(format!(
                        "{name}: this instance has no mod loader. Install Fabric on the Version page first."
                    ));
                    continue;
                }
                match packs::add(&game_dir, kind, &f) {
                    Ok(n) => added.push((kind, n)),
                    Err(e) => errors.push(format!("{name}: {e:#}")),
                }
            }
            Msg::FilesAdded {
                inst: id,
                added,
                errors,
            }
        });
    }

    pub fn files_added(&mut self, inst: String, added: Vec<(Kind, String)>, errors: Vec<String>) {
        let Some(i) = self.instance(&inst).cloned() else {
            return;
        };
        let kinds: HashSet<Kind> = added.iter().map(|(k, _)| *k).collect();
        for k in &kinds {
            self.refresh_kind(&i, *k);
        }
        if !added.is_empty() {
            let text = if added.len() == 1 {
                format!(
                    "Added {} to {}",
                    added[0].1,
                    added[0].0.label().to_lowercase()
                )
            } else {
                let mut by_kind: Vec<String> = kinds
                    .iter()
                    .map(|k| {
                        let n = added.iter().filter(|(x, _)| x == k).count();
                        format!("{n} to {}", k.label().to_lowercase())
                    })
                    .collect();
                by_kind.sort();
                format!("Added {}", by_kind.join(", "))
            };
            self.toast(text, false);
        }
        for e in errors {
            self.toast(e, true);
        }
    }

    /// Handles files dragged from Explorer: an overlay while hovering, copying on drop.
    pub fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let (hovering, dropped) = ctx.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect::<Vec<_>>(),
            )
        });
        // Modpacks become instances of their own, whatever page they're dropped on.
        let (modpacks, dropped): (Vec<PathBuf>, Vec<PathBuf>) = dropped
            .into_iter()
            .partition(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mrpack")));
        for pack in modpacks {
            self.import_modpack(pack);
        }
        // Bedrock's own files go to Bedrock from any page; on its page, everything does.
        let bedrock_view = self.view == View::Bedrock;
        let (to_bedrock, dropped): (Vec<PathBuf>, Vec<PathBuf>) = dropped
            .into_iter()
            .partition(|p| bedrock_view || crate::bedrock::is_bedrock_file(p));
        self.import_bedrock(to_bedrock);
        let target_inst = match self.view {
            View::Instance => self
                .selected
                .as_deref()
                .and_then(|id| self.instance(id))
                .cloned(),
            View::Settings(_) | View::AddInstance | View::Bedrock => None,
        };
        let page_kind = page_kind(self.edit.page);
        if hovering {
            let text = match (&target_inst, page_kind) {
                _ if bedrock_view => "Drop .mcworld, .mcpack or .mcaddon files to add them to Minecraft Bedrock".to_string(),
                (None, _) => "Select an instance to add files to it".to_string(),
                (Some(i), Some(k)) => format!(
                    "Drop to add to {} of {}",
                    k.label().to_lowercase(),
                    i.cfg.name
                ),
                (Some(i), None) => {
                    format!("Drop mods, packs or worlds to add them to {}", i.cfg.name)
                }
            };
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            let rect = ctx.content_rect();
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(170));
            painter.rect_stroke(
                rect.shrink(12.0),
                8.0,
                egui::Stroke::new(2.0, theme::HIGHLIGHT),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(20.0),
                Color32::WHITE,
            );
        }
        if dropped.is_empty() {
            return;
        }
        match target_inst {
            Some(inst) => self.add_files(&inst, page_kind, dropped),
            None => self.toast("Select an instance first, then drop the files on it.", true),
        }
    }
}

/// The folders offered by the header's Folders menu: (label, path relative to .minecraft).
pub const FOLDERS: &[(&str, &str)] = &[
    (".minecraft", ""),
    ("Mods", "mods"),
    ("Resource packs", "resourcepacks"),
    ("Shader packs", "shaderpacks"),
    ("Worlds", "saves"),
    ("Screenshots", "screenshots"),
    ("Config", "config"),
    ("Logs", "logs"),
    ("Crash reports", "crash-reports"),
];

/// Opens a folder of the instance, creating it first so the button always works.
pub fn open_folder(app: &mut App, path: PathBuf) {
    if let Err(e) = std::fs::create_dir_all(&path) {
        app.toast(format!("Could not create {}: {e}", path.display()), true);
        return;
    }
    crate::util::open_path(&path);
}

/// "3 minutes ago", "5 days ago"; the local time zone doesn't matter for these.
fn ago(unix_ms: i64) -> String {
    let now = crate::util::unix_millis() as i64;
    let s = ((now - unix_ms) / 1000).max(0);
    let (n, unit) = match s {
        0..60 => return "just now".into(),
        60..3600 => (s / 60, "minute"),
        3600..86400 => (s / 3600, "hour"),
        86400..2_592_000 => (s / 86400, "day"),
        2_592_000..31_536_000 => (s / 2_592_000, "month"),
        _ => (s / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

const ROW: f32 = 38.0;

pub fn page(app: &mut App, ui: &mut egui::Ui, inst: &Instance, kind: Kind) {
    if app.browse.open && app.browse.kind == kind {
        return super::browse::page(app, ui, inst);
    }
    super::edit::page_title(ui, kind.label());
    let key = (inst.id.clone(), kind);
    if !app.packs.contains_key(&key) {
        app.refresh_packs(inst, kind);
    }
    let list = app.packs.get(&key).cloned().unwrap_or_default();
    let selected: Vec<packs::Entry> = list
        .iter()
        .filter(|e| app.edit.selected_files.contains(&e.path))
        .cloned()
        .collect();
    let worlds = kind == Kind::Worlds;
    let mut action = None;

    egui::SidePanel::right("file_buttons")
        .exact_width(170.0)
        .show_inside(ui, |ui| {
            let some = !selected.is_empty();
            let mut buttons = Vec::new();
            // Resource and shader packs are on Modrinth, like mods; worlds aren't.
            if kind.modrinth_type().is_some() {
                buttons.push(("Download packs", "download", true));
            }
            buttons.push(("Add file...", "add", true));
            if worlds {
                buttons.push(("Delete", "remove", some));
                buttons.push(("Open world folder", "open", selected.len() == 1));
            } else {
                buttons.extend([
                    ("Delete", "remove", some),
                    ("Enable", "enable", some),
                    ("Disable", "disable", some),
                ]);
            }
            buttons.extend([
                ("Open folder", "folder", true),
                ("Refresh", "refresh", true),
            ]);
            for (label, key, enabled) in buttons {
                if super::edit::side_button(ui, label, enabled) {
                    action = Some(key);
                }
            }
            if app.packs_loading.contains(&key) {
                ui.spinner();
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new("You can also drag files here from Explorer.").color(theme::DIM_TEXT),
            );
        });

    let events = egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| {
            let edit = &mut app.edit;
            file_list(ui, &mut app.mod_icons, &list, &mut edit.files_filter, &mut edit.selected_files, kind.label(), !worlds)
        })
        .inner;
    if events.opened && worlds {
        action = Some("open1");
    }
    let toggle = events.toggle;

    if let Some((path, on)) = toggle {
        set_enabled(app, &path, on);
        app.refresh_packs(inst, kind);
    }
    let now_selected: Vec<packs::Entry> = list
        .iter()
        .filter(|e| app.edit.selected_files.contains(&e.path))
        .cloned()
        .collect();
    match action {
        Some("download") => super::browse::open(app, inst, kind),
        Some("add") => {
            let filter: Option<crate::sysdialog::Filter> = match kind {
                Kind::Worlds => Some(("Zipped world", &["zip"])),
                _ => Some(("Pack", &["zip"])),
            };
            let files = crate::sysdialog::pick_files(
                &format!("Add {}", kind.label().to_lowercase()),
                filter,
            );
            app.add_files(inst, Some(kind), files);
        }
        Some("remove") if worlds => {
            app.dialog = Some(dialogs::Dialog::DeleteFiles {
                of: dialogs::FilesOf::Instance(inst.id.clone(), kind),
                entries: now_selected,
            });
        }
        Some("remove") => {
            for e in &now_selected {
                if let Err(err) = packs::delete(e) {
                    app.toast(format!("{}: {err:#}", e.file_name), true);
                }
            }
            app.edit.selected_files.clear();
            app.refresh_packs(inst, kind);
        }
        Some(a @ ("enable" | "disable")) => {
            for e in &now_selected {
                set_enabled(app, &e.path, a == "enable");
            }
            app.refresh_packs(inst, kind);
        }
        Some("open" | "open1") => {
            if let Some(e) = now_selected.first() {
                crate::util::open_path(&e.path);
            }
        }
        Some("folder") => open_folder(app, inst.game_dir().join(kind.folder())),
        Some("refresh") => app.refresh_packs(inst, kind),
        _ => {}
    }
}

/// What was done in a `file_list` this frame.
pub struct ListEvents {
    /// A check box was clicked: (the item's path, on or off).
    pub toggle: Option<(PathBuf, bool)>,
    /// An item was double-clicked; it's the only one selected now.
    pub opened: bool,
}

/// A filter box above a list of worlds or packs; clicks select, Ctrl+clicks add to the selection.
/// `what` names the items ("Worlds") for the empty list's hint. `checkbox` shows the on/off boxes.
pub fn file_list(
    ui: &mut egui::Ui,
    icons: &mut IconTextures,
    list: &[packs::Entry],
    filter: &mut String,
    selected: &mut HashSet<PathBuf>,
    what: &str,
    checkbox: bool,
) -> ListEvents {
    let mut events = ListEvents {
        toggle: None,
        opened: false,
    };
    ui.horizontal(|ui| {
        ui.label("Filter:");
        ui.add(theme::text_field(filter).desired_width(f32::INFINITY));
    });
    let needle = filter.to_lowercase();
    let shown: Vec<&packs::Entry> = list
        .iter()
        .filter(|e| {
            needle.is_empty()
                || e.name.to_lowercase().contains(&needle)
                || e.file_name.to_lowercase().contains(&needle)
                || e.description.to_lowercase().contains(&needle)
        })
        .collect();
    egui::Frame::new()
        .fill(theme::BASE)
        .stroke(egui::Stroke::new(1.0, theme::BORDER))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if list.is_empty() {
                ui.add_space(8.0);
                let what = what.to_lowercase();
                ui.label(
                    RichText::new(format!("  No {what} yet. Use \"Add file...\" or drop files here."))
                        .color(theme::DIM_TEXT),
                );
            }
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, ROW, shown.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for e in &shown[range] {
                    let resp = row(ui, icons, e, selected.contains(&e.path), checkbox);
                    if resp.clicked() {
                        let on_box = checkbox
                            && resp
                                .interact_pointer_pos()
                                .is_some_and(|p| p.x < resp.rect.left() + 28.0);
                        if on_box {
                            events.toggle = Some((e.path.clone(), !e.enabled));
                        } else if ui.input(|i| i.modifiers.command) {
                            if !selected.remove(&e.path) {
                                selected.insert(e.path.clone());
                            }
                        } else {
                            selected.clear();
                            selected.insert(e.path.clone());
                        }
                    }
                    if dialogs::double_clicked(ui, &resp) {
                        events.opened = true;
                        selected.clear();
                        selected.insert(e.path.clone());
                    }
                }
            });
        });
    events
}

/// Turns a pack on or off; a selected one stays selected under its new name.
fn set_enabled(app: &mut App, path: &std::path::Path, on: bool) {
    match crate::util::set_file_enabled(path, on) {
        Ok(new) => {
            if app.edit.selected_files.remove(path) {
                app.edit.selected_files.insert(new);
            }
        }
        Err(err) => app.toast(format!("{err:#}"), true),
    }
}

fn row(
    ui: &mut egui::Ui,
    icons: &mut IconTextures,
    e: &packs::Entry,
    selected: bool,
    checkbox: bool,
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 0.0, theme::HIGHLIGHT);
    } else if resp.hovered() {
        painter.rect_filled(rect, 0.0, Color32::from_white_alpha(12));
    }
    let (main, dim) = if selected {
        (Color32::BLACK, Color32::from_gray(40))
    } else if e.enabled {
        (theme::TEXT, theme::DIM_TEXT)
    } else {
        (Color32::from_gray(120), Color32::from_gray(95))
    };
    let mut x = rect.left();
    if checkbox {
        theme::check_box(&painter, egui::pos2(x + 14.0, rect.center().y), e.enabled, false);
        x += 28.0;
    } else {
        x += 6.0;
    }
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(x, rect.center().y - 16.0),
        egui::vec2(32.0, 32.0),
    );
    match &e.icon {
        Some(icon) => {
            let tex = icon_texture(ui, icons, icon);
            let tint = if e.enabled {
                Color32::WHITE
            } else {
                Color32::from_gray(110)
            };
            painter.image(
                tex,
                icon_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                tint,
            );
        }
        None => {
            painter.rect_filled(icon_rect.shrink(2.0), 3.0, Color32::from_gray(55));
        }
    }
    x = icon_rect.right() + 8.0;
    let right_w = (rect.width() * 0.25).clamp(90.0, 180.0);
    let clip = egui::Rect::from_min_max(
        egui::pos2(x, rect.top()),
        egui::pos2(rect.right() - right_w - 8.0, rect.bottom()),
    );
    let text = painter.with_clip_rect(clip);
    text.text(
        egui::pos2(x, rect.top() + 11.0),
        egui::Align2::LEFT_CENTER,
        &e.name,
        egui::FontId::proportional(13.5),
        main,
    );
    let second = if !e.mode.is_empty() {
        format!("{}  ·  {}", e.mode, e.file_name)
    } else if !e.description.is_empty() {
        e.description.clone()
    } else {
        e.file_name.clone()
    };
    text.text(
        egui::pos2(x, rect.top() + 27.0),
        egui::Align2::LEFT_CENTER,
        second,
        egui::FontId::proportional(11.5),
        dim,
    );
    let right = match e.last_played {
        Some(ms) => ago(ms),
        None if e.path.is_dir() => "Folder".into(),
        None => "Zip".into(),
    };
    painter.text(
        egui::pos2(rect.right() - right_w, rect.center().y),
        egui::Align2::LEFT_CENTER,
        right,
        egui::FontId::proportional(12.5),
        main,
    );
    let tip = if e.description.is_empty() {
        e.file_name.clone()
    } else {
        format!("{}\n\n{}", e.description, e.file_name)
    };
    resp.on_hover_text(tip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ago_texts() {
        let now = crate::util::unix_millis() as i64;
        assert_eq!(ago(now), "just now");
        assert_eq!(ago(now - 61_000), "1 minute ago");
        assert_eq!(ago(now - 3 * 86_400_000), "3 days ago");
        assert_eq!(ago(now + 50_000), "just now");
    }
}
