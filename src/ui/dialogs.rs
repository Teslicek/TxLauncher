//! Modal dialogs: change group, rename, copy, delete, icon picker, launch progress.

use egui::{self, Color32, RichText};

use super::{App, icons, theme};
use crate::config::Config;
use crate::instance::CopyParts;
use crate::{paths, shortcut, util, validate};

pub enum Dialog {
    /// A Microsoft account's name, cape and skin.
    Profile(ProfileEdit),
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
        of: FilesOf,
        entries: Vec<crate::packs::Entry>,
    },
    Icon {
        inst: String,
        /// Every icon on offer, listed when the picker opens rather than on every frame.
        icons: Vec<String>,
    },
    Shortcut {
        inst: String,
        /// Account uuid; None uses whichever account is the default at launch time.
        account: Option<String>,
    },
}

/// Whose worlds or packs a DeleteFiles dialog deletes.
pub enum FilesOf {
    Instance(String, crate::packs::Kind),
    Bedrock(crate::bedrock::Kind),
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
    dialog_buttons(ui, |ui| {
        out.1 = ui.add(dialog_button("Cancel")).clicked();
        out.0 = ui.add_enabled(ok_enabled, dialog_button(ok_label)).clicked();
    });
    out
}

/// A single Close button, where OK and Cancel go in other dialogs.
pub fn close_button(ui: &mut egui::Ui) -> bool {
    let mut closed = false;
    dialog_buttons(ui, |ui| closed = ui.add(dialog_button("Close")).clicked());
    closed
}

/// The row of buttons at the bottom right of a dialog.
fn dialog_buttons(ui: &mut egui::Ui, buttons: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), buttons);
}

fn dialog_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(label).min_size(egui::vec2(80.0, theme::BUTTON_HEIGHT))
}

/// The profile dialog's state.
pub struct ProfileEdit {
    pub uuid: String,
    pub account_name: String,
    /// The profile, when the name may change, and the pictures; None while loading.
    pub loaded: Option<Result<LoadedProfile, String>>,
    pub new_name: String,
    /// The name last checked, and whether it's free (None) or why not.
    pub checked: Option<(String, Result<Option<String>, String>)>,
    /// "Change name" was clicked once; the second click changes it.
    pub confirm: bool,
    /// A change is on its way.
    pub busy: bool,
    /// A skin file picked to upload, waiting for its arm model and Upload.
    pub new_skin: Option<NewSkin>,
}

/// What the profile dialog shows, loaded in the background.
pub struct LoadedProfile {
    profile: crate::skin::Profile,
    names: crate::skin::NameChange,
    pictures: crate::skin::Pictures,
    /// Made from `pictures` the first time the dialog draws them.
    textures: Option<ProfileTextures>,
}

impl LoadedProfile {
    pub fn new(profile: crate::skin::Profile, names: crate::skin::NameChange, pictures: crate::skin::Pictures) -> Self {
        Self { profile, names, pictures, textures: None }
    }

    /// Takes a changed profile as Minecraft returned it; the pictures are redrawn from what's
    /// already loaded, plus the new skin when it changed.
    pub fn apply(&mut self, update: crate::skin::ProfileUpdate) {
        self.profile = update.profile;
        if let Some(skin) = update.skin {
            self.pictures.skin = skin;
        }
        self.textures = None;
    }
}

struct ProfileTextures {
    /// The player from the front and from the back (wearing the cape); None without a skin.
    front: Option<egui::TextureHandle>,
    back: Option<egui::TextureHandle>,
    capes: std::collections::HashMap<String, egui::TextureHandle>,
}

impl ProfileTextures {
    fn new(ctx: &egui::Context, l: &LoadedProfile) -> Self {
        let texture = |name: String, img: &crate::icon_art::Rgba| {
            ctx.load_texture(
                name,
                egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.pixels),
                egui::TextureOptions::NEAREST,
            )
        };
        let slim = l.profile.active_skin().is_some_and(|s| s.variant.eq_ignore_ascii_case("slim"));
        let cape = l.profile.active_cape().and_then(|c| l.pictures.capes.get(&c.id));
        let view = |back: bool| {
            l.pictures.skin.as_ref().map(|skin| {
                let side = if back { "back" } else { "front" };
                texture(format!("profile-{side}"), &crate::skin::body(skin, slim, back, cape))
            })
        };
        Self {
            front: view(false),
            back: view(true),
            capes: l
                .pictures
                .capes
                .iter()
                .map(|(id, img)| (id.clone(), texture(format!("cape-{id}"), &crate::skin::cape_face(img))))
                .collect(),
        }
    }
}

/// The player from the front and the back, in a dark panel.
fn skin_preview(ui: &mut egui::Ui, textures: &ProfileTextures, problem: Option<&str>) {
    egui::Frame::new()
        .fill(theme::BASE)
        .stroke(egui::Stroke::new(1.0, theme::BORDER))
        .corner_radius(3)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(170.0);
            ui.vertical_centered(|ui| {
                match (&textures.front, &textures.back) {
                    (Some(front), Some(back)) => {
                        ui.horizontal(|ui| {
                            ui.image((front.id(), egui::vec2(80.0, 160.0)));
                            ui.add_space(4.0);
                            ui.image((back.id(), egui::vec2(80.0, 160.0)));
                        });
                        ui.label(RichText::new("Front and back").color(theme::DIM_TEXT).small());
                    }
                    _ => {
                        ui.add_space(70.0);
                        ui.label(RichText::new("Default skin").color(theme::DIM_TEXT));
                        ui.add_space(70.0);
                    }
                }
                if let Some(problem) = problem {
                    ui.label(RichText::new(problem).color(theme::WARNING).small());
                }
            });
        });
}

/// A titled box in a dialog, like the groups on the Settings pages.
fn section(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.label(RichText::new(title).strong());
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        content(ui);
    });
    ui.add_space(4.0);
}

/// A yyyy-mm-dd date plus some days, as yyyy-mm-dd; None if `date` isn't one.
fn date_after(date: &str, days: i64) -> Option<String> {
    let mut parts = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days since 1970-01-01 and back (Howard Hinnant's civil date algorithms).
    let y0 = if m <= 2 { y - 1 } else { y };
    let era = y0.div_euclid(400);
    let yoe = y0 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let z = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 + days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// A cape to pick: its picture (or `None` written in it), green when it's worn.
fn cape_tile(ui: &mut egui::Ui, picture: Option<&egui::TextureHandle>, worn: bool, name: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(44.0, 60.0), egui::Sense::click());
    let painter = ui.painter();
    if worn {
        painter.rect_filled(rect, 3.0, theme::HIGHLIGHT.gamma_multiply(0.35));
        painter.rect_stroke(rect, 3.0, egui::Stroke::new(1.0, theme::HIGHLIGHT), egui::StrokeKind::Inside);
    } else if resp.hovered() {
        painter.rect_filled(rect, 3.0, Color32::from_white_alpha(18));
    }
    match picture {
        Some(t) => {
            let at = egui::Rect::from_center_size(rect.center(), egui::vec2(30.0, 48.0));
            painter.image(t.id(), at, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "None", egui::FontId::proportional(12.0), theme::DIM_TEXT);
        }
    }
    resp.on_hover_text(name)
}

pub struct NewSkin {
    file: String,
    png: Vec<u8>,
    slim: bool,
    preview: Option<egui::TextureHandle>,
}

impl ProfileEdit {
    pub fn new(account: &crate::accounts::Account) -> Self {
        Self {
            uuid: account.uuid.clone(),
            account_name: account.name.clone(),
            loaded: None,
            new_name: String::new(),
            checked: None,
            confirm: false,
            busy: false,
            new_skin: None,
        }
    }
}

fn profile_dialog(app: &mut App, ctx: &egui::Context, p: &mut ProfileEdit) -> bool {
    let mut done = false;
    let mut action: Option<ProfileAction> = None;
    if let Some(Ok(l)) = &mut p.loaded
        && l.textures.is_none()
    {
        l.textures = Some(ProfileTextures::new(ctx, l));
    }
    let closed = modal("profile", &format!("Profile of {}", p.account_name), ctx, 560.0, |ui| {
        let loaded = match &p.loaded {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading the profile...");
                });
                done = close_button(ui);
                return;
            }
            Some(Err(e)) => {
                theme::error_notice(ui, &Err(format!("Couldn't load the profile: {e}")));
                done = close_button(ui);
                return;
            }
            Some(Ok(loaded)) => loaded,
        };
        let (profile, names) = (&loaded.profile, &loaded.names);
        let textures = loaded.textures.as_ref().expect("made before the dialog is drawn");
        ui.horizontal_top(|ui| {
            skin_preview(ui, textures, loaded.pictures.problem.as_deref());
            ui.add_space(10.0);
            ui.vertical(|ui| {
                ui.add_enabled_ui(!p.busy, |ui| {
                    section(ui, "Name", |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Current:").color(theme::DIM_TEXT));
                            ui.label(RichText::new(&profile.name).strong());
                        });
                        if !names.name_change_allowed {
                            let last = names.changed_at.as_deref().and_then(|d| d.get(..10));
                            let text = match last.and_then(|d| date_after(d, 30).map(|next| (d, next))) {
                                Some((d, next)) => format!("Changed on {d}. Minecraft allows the next change on {next}."),
                                None => "Minecraft allows a new name once every 30 days.".into(),
                            };
                            ui.label(RichText::new(text).color(theme::DIM_TEXT));
                            return;
                        }
                        ui.horizontal(|ui| {
                            if ui.add(theme::text_field(&mut p.new_name).hint_text(theme::hint("New name")).desired_width(150.0)).changed() {
                                p.confirm = false;
                            }
                            let name = p.new_name.trim().to_string();
                            if ui.add_enabled(!name.is_empty(), egui::Button::new("Check")).clicked() {
                                action = Some(ProfileAction::Check(name.clone()));
                            }
                            let free = matches!(&p.checked, Some((n, Ok(None))) if *n == name);
                            let label = if p.confirm { "Yes, change it" } else { "Change name" };
                            if ui.add_enabled(free, egui::Button::new(label)).clicked() {
                                action = Some(if p.confirm { ProfileAction::Rename(name) } else { ProfileAction::Confirm });
                            }
                        });
                        match &p.checked {
                            Some((n, Ok(None))) if *n == p.new_name.trim() => {
                                ui.label(RichText::new(format!("{n} is free.")).color(theme::HIGHLIGHT));
                            }
                            Some((n, Ok(Some(why)))) if *n == p.new_name.trim() => {
                                theme::error_notice(ui, &Err(why.clone()));
                            }
                            Some((_, Err(e))) => theme::error_notice(ui, &Err(format!("Couldn't check the name: {e}"))),
                            _ => {}
                        }
                        let note = if p.confirm {
                            "Click again to change it. The name then can't change for 30 days."
                        } else {
                            "Minecraft allows a new name once every 30 days."
                        };
                        ui.label(RichText::new(note).color(theme::DIM_TEXT));
                    });

                    section(ui, "Cape", |ui| {
                        if profile.capes.is_empty() {
                            ui.label(RichText::new("This account owns no capes.").color(theme::DIM_TEXT));
                            return;
                        }
                        let active = profile.active_cape().map(|c| c.id.clone());
                        ui.horizontal_wrapped(|ui| {
                            if cape_tile(ui, None, active.is_none(), "No cape").clicked() && active.is_some() {
                                action = Some(ProfileAction::Cape(None));
                            }
                            for cape in &profile.capes {
                                let worn = active.as_ref() == Some(&cape.id);
                                if cape_tile(ui, textures.capes.get(&cape.id), worn, &cape.alias).clicked() && !worn {
                                    action = Some(ProfileAction::Cape(Some(cape.id.clone())));
                                }
                            }
                        });
                        let wearing = profile.active_cape().map_or("No cape".to_string(), |c| format!("Wearing {}", c.alias));
                        ui.label(RichText::new(wearing).color(theme::DIM_TEXT));
                    });

                    section(ui, "Skin", |ui| {
                        let current = match profile.active_skin() {
                            Some(s) if s.variant.eq_ignore_ascii_case("slim") => "Custom skin, slim arms",
                            Some(_) => "Custom skin, classic arms",
                            None => "Default skin",
                        };
                        ui.label(current);
                        let Some(skin) = &mut p.new_skin else {
                            ui.horizontal(|ui| {
                                if ui.button("Change skin...").clicked() {
                                    action = Some(ProfileAction::PickSkin);
                                }
                                if ui.add_enabled(profile.active_skin().is_some(), egui::Button::new("Reset to default")).clicked() {
                                    action = Some(ProfileAction::ResetSkin);
                                }
                            });
                            return;
                        };
                        ui.horizontal(|ui| {
                            if let Some(t) = &skin.preview {
                                ui.image((t.id(), egui::vec2(48.0, 48.0)));
                            }
                            ui.vertical(|ui| {
                                ui.label(RichText::new(skin.file.as_str()).color(theme::DIM_TEXT));
                                ui.radio_value(&mut skin.slim, false, "Classic arms (Steve)");
                                ui.radio_value(&mut skin.slim, true, "Slim arms (Alex)");
                            });
                        });
                        ui.horizontal(|ui| {
                            if ui.button("Upload").clicked() {
                                action = Some(ProfileAction::UploadSkin);
                            }
                            if ui.button("Cancel").clicked() {
                                action = Some(ProfileAction::DropSkin);
                            }
                        });
                    });
                });
            });
        });
        if p.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Sending the change to Minecraft...");
            });
        }
        done = close_button(ui);
    });
    let uuid = p.uuid.clone();
    match action {
        Some(ProfileAction::Check(name)) => {
            let id = uuid.clone();
            let checked = name.clone();
            app.with_login(
                &uuid,
                move |a| crate::skin::name_available(a.access_token(), &checked),
                move |result| super::Msg::NameChecked { uuid: id, name, result },
            );
        }
        Some(ProfileAction::Confirm) => p.confirm = true,
        Some(ProfileAction::Rename(name)) => {
            p.busy = true;
            profile_change(app, &uuid, ProfileChange::Name, move |token| crate::skin::change_name(token, &name));
        }
        Some(ProfileAction::Cape(cape)) => {
            p.busy = true;
            profile_change(app, &uuid, ProfileChange::Cape, move |token| crate::skin::set_cape(token, cape.as_deref()));
        }
        Some(ProfileAction::ResetSkin) => {
            p.busy = true;
            let id = uuid.clone();
            profile_change(app, &uuid, ProfileChange::SkinReset, move |token| crate::skin::reset_skin(token, &id));
        }
        Some(ProfileAction::PickSkin) => {
            if let Some(path) = crate::sysdialog::pick_file("Choose a skin", Some(("Skin image", &["png"]))) {
                match crate::skin::check_skin_file(&path) {
                    Ok(png) => {
                        let preview = crate::skin::head_from_skin(&png).map(|h| {
                            ctx.load_texture(
                                "skin-preview",
                                egui::ColorImage::from_rgba_unmultiplied(h.size, &h.rgba),
                                egui::TextureOptions::NEAREST,
                            )
                        });
                        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        p.new_skin = Some(NewSkin { file, png, slim: false, preview });
                    }
                    Err(e) => app.toast(format!("{e:#}"), true),
                }
            }
        }
        Some(ProfileAction::UploadSkin) => {
            if let Some(skin) = p.new_skin.take() {
                p.busy = true;
                let id = uuid.clone();
                profile_change(app, &uuid, ProfileChange::SkinUpload, move |token| {
                    crate::skin::upload(token, &id, skin.png, skin.slim)
                });
            }
        }
        Some(ProfileAction::DropSkin) => p.new_skin = None,
        None => {}
    }
    !(done || closed)
}

/// A change sent from the profile dialog.
#[derive(Clone, Copy, Debug)]
pub enum ProfileChange {
    Name,
    Cape,
    SkinUpload,
    SkinReset,
}

impl ProfileChange {
    pub fn done(self) -> &'static str {
        match self {
            ProfileChange::Name => "Name changed.",
            ProfileChange::Cape => "Cape changed.",
            ProfileChange::SkinUpload => "Skin changed.",
            ProfileChange::SkinReset => "Skin reset to the default.",
        }
    }
    pub fn failed(self) -> &'static str {
        match self {
            ProfileChange::Name => "Couldn't change the name",
            ProfileChange::Cape => "Couldn't change the cape",
            ProfileChange::SkinUpload => "Couldn't change the skin",
            ProfileChange::SkinReset => "Couldn't reset the skin",
        }
    }
}

enum ProfileAction {
    Check(String),
    Confirm,
    Rename(String),
    Cape(Option<String>),
    PickSkin,
    UploadSkin,
    DropSkin,
    ResetSkin,
}

/// Sends one change from the profile dialog.
fn profile_change(
    app: &mut App,
    uuid: &str,
    what: ProfileChange,
    change: impl FnOnce(&str) -> anyhow::Result<crate::skin::ProfileUpdate> + Send + 'static,
) {
    let id = uuid.to_string();
    app.with_login(uuid, move |a| change(a.access_token()), move |result| super::Msg::ProfileChanged { uuid: id, what, result });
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
        Dialog::Profile(p) => profile_dialog(app, ctx, p),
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
        Dialog::DeleteFiles { of, entries } => {
            let mut done = false;
            let what = match of {
                FilesOf::Instance(_, kind) => kind.label(),
                FilesOf::Bedrock(kind) => kind.label(),
            }
            .to_lowercase();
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
                    match of {
                        FilesOf::Instance(inst, kind) => {
                            app.edit.selected_files.clear();
                            if let Some(i) = app.instance(inst).cloned() {
                                app.refresh_packs(&i, *kind);
                            }
                        }
                        FilesOf::Bedrock(kind) => {
                            app.bedrock.selected.clear();
                            app.refresh_bedrock(*kind);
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
                .hint_text(theme::hint("No group"))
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

    #[test]
    fn dates_after() {
        assert_eq!(date_after("2026-10-29", 30).as_deref(), Some("2026-11-28"));
        assert_eq!(date_after("2026-12-15", 30).as_deref(), Some("2027-01-14"));
        assert_eq!(date_after("2028-02-01", 30).as_deref(), Some("2028-03-02"), "2028 is a leap year");
        assert_eq!(date_after("2026-02-01", 30).as_deref(), Some("2026-03-03"));
        assert_eq!(date_after("recently", 30), None);
        assert_eq!(date_after("2026-13-01", 30), None);
    }

    /// Runs the app for a few frames and paints it with the window's own painter, as RGBA.
    fn screenshot(app: &mut App, ctx: &egui::Context, size: [u32; 2]) -> crate::icon_art::Rgba {
        let (w, h) = (size[0] as usize, size[1] as usize);
        let mut painter = crate::soft::Painter::default();
        let mut buf = vec![0u32; w * h];
        for _ in 0..4 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                app.logic(ctx);
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| app.ui(ui));
            });
            painter.set_textures(&out.textures_delta.set);
            let primitives = ctx.tessellate(out.shapes, out.pixels_per_point);
            let area = crate::soft::Area { x0: 0, y0: 0, x1: w, y1: h };
            painter.paint(&mut buf, w, out.pixels_per_point, &primitives, [0, 0, 0], area);
            painter.free_textures(&out.textures_delta.free);
        }
        let pixels = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
        crate::icon_art::Rgba { width: size[0], height: size[1], pixels }
    }

    /// The profile dialog with the default account's real profile, as a PNG in TX_PREVIEW_DIR.
    /// Read-only towards Minecraft; the app runs on an empty data folder, so nothing is renewed
    /// or saved. TX_ACCOUNTS=<accounts.json> TX_PREVIEW_DIR=<folder> cargo test -- --ignored renders_the_profile_dialog
    #[test]
    #[ignore]
    fn renders_the_profile_dialog() {
        let out_dir = std::path::PathBuf::from(std::env::var("TX_PREVIEW_DIR").unwrap());
        let store: crate::accounts::AccountStore =
            crate::util::read_json(std::path::Path::new(&std::env::var("TX_ACCOUNTS").unwrap())).unwrap();
        // TX_ACCOUNT picks another account than the default one, by name.
        let account = match std::env::var("TX_ACCOUNT") {
            Ok(name) => store.accounts.iter().find(|a| a.name == name).unwrap().clone(),
            Err(_) => store.selected().unwrap().clone(),
        };
        assert!(!account.needs_refresh(), "refresh this login in the launcher first");
        let token = account.access_token();
        let profile = crate::skin::profile(token).unwrap();
        let names = crate::skin::name_change(token).unwrap();
        let pictures = crate::skin::pictures(&profile);

        let home = std::env::temp_dir().join(format!("tx-render-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        // SAFETY: set before anything reads the data root; this test runs on its own.
        unsafe { std::env::set_var("LAUNCHER_HOME", &home) };
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions().unwrap());
        let mut app = App::new(&ctx);
        let mut edit = ProfileEdit::new(&account);
        let mut loaded = LoadedProfile::new(profile.clone(), names, pictures);
        // TX_SWITCH_CAPE: apply a made-up reply that wears another cape, as after a cape change,
        // to see the dialog redraw from it (nothing is sent to Minecraft).
        if std::env::var("TX_SWITCH_CAPE").is_ok() {
            let mut changed = profile;
            let next = changed.capes.iter().position(|c| c.state != "ACTIVE").expect("another cape");
            for (i, c) in changed.capes.iter_mut().enumerate() {
                c.state = if i == next { "ACTIVE".into() } else { "INACTIVE".into() };
            }
            loaded.apply(crate::skin::ProfileUpdate::same_skin(changed));
        }
        edit.loaded = Some(Ok(loaded));
        app.dialog = Some(Dialog::Profile(edit));
        let shot = screenshot(&mut app, &ctx, [1000, 650]);
        std::fs::write(out_dir.join(format!("profile-{}.png", account.name)), crate::icon_art::png_bytes(&shot).unwrap()).unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The Bedrock page with this PC's real worlds and packs, as bedrock-<page>.png in
    /// TX_PREVIEW_DIR. Reads only. TX_PREVIEW_DIR=<folder> cargo test -- --ignored renders_bedrock
    #[test]
    #[ignore]
    fn renders_bedrock() {
        let out_dir = std::path::PathBuf::from(std::env::var("TX_PREVIEW_DIR").unwrap());
        let home = std::env::temp_dir().join(format!("tx-render-bedrock-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        // SAFETY: set before anything reads the data root; this test runs on its own.
        unsafe { std::env::set_var("LAUNCHER_HOME", &home) };
        // A new context per picture: `screenshot` starts its painter without textures.
        for kind in crate::bedrock::Kind::ALL {
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::fonts::definitions().unwrap());
            let mut app = App::new(&ctx);
            assert!(app.bedrock.version.is_some(), "Bedrock isn't installed");
            app.view = crate::ui::View::Bedrock;
            // TX_FAKE_UPDATE=<package version> shows the header as if that release were out.
            if let Ok(version) = std::env::var("TX_FAKE_UPDATE") {
                app.bedrock_latest(Ok(version));
            }
            app.bedrock_listed(kind, crate::bedrock::list(kind).map_err(crate::ui::err_str));
            app.bedrock.page = kind;
            let shot = screenshot(&mut app, &ctx, [1000, 650]);
            std::fs::write(out_dir.join(format!("bedrock-{kind:?}.png")), crate::icon_art::png_bytes(&shot).unwrap()).unwrap();
        }
        let _ = std::fs::remove_dir_all(&home);
    }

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
