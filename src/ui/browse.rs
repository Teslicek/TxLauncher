//! "Download mods / resource packs / shader packs": Modrinth search with icons, sorting and
//! categories, a detail panel for picking a version (with its changelog and optional
//! dependencies), and a queue installed in one go.

use egui::{self, Color32, RichText};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{App, Msg, Res, err_str, theme};
use crate::instance::Instance;
use crate::modrinth::{self, Hit, SearchResponse, Sort, Version};
use crate::mods::Icon;
use crate::packs::Kind;

/// Remote icons are shown at most this big, so they're decoded at this size.
const REMOTE_ICON: u32 = 48;
/// Upper bound on cached remote icons (about 9 KiB each); the cache is emptied past it.
const REMOTE_ICON_CAP: usize = 400;
/// Height of a search result: title, description and categories.
const ROW_H: f32 = 64.0;

pub struct BrowseState {
    pub open: bool,
    /// What is being browsed: mods, resource packs or shader packs.
    pub kind: Kind,
    /// Instance the results and the queue belong to.
    pub for_inst: String,
    pub query: String,
    pub sort: Sort,
    pub category: Option<String>,
    pub results: Option<Res<Arc<SearchResponse>>>,
    pub generation: u64,
    pub offset: u32,
    pub detail: Option<Detail>,
    pub queue: Vec<Queued>,
    pub installing: bool,
    pub categories: Option<Res<Vec<String>>>,
}

impl Default for BrowseState {
    fn default() -> Self {
        Self {
            open: false,
            kind: Kind::Mods,
            for_inst: String::new(),
            query: String::new(),
            sort: Sort::Relevance,
            category: None,
            results: None,
            generation: 0,
            offset: 0,
            detail: None,
            queue: Vec::new(),
            installing: false,
            categories: None,
        }
    }
}

/// The project shown in the right-hand panel.
pub struct Detail {
    pub hit: Hit,
    pub versions: Option<Res<Vec<Version>>>,
    pub pick: usize,
    /// Dependency project id -> title.
    pub dep_names: HashMap<String, String>,
    pub optional: HashSet<String>,
}

pub struct Queued {
    pub project: String,
    pub title: String,
    /// (version id, version number); None installs the newest compatible version.
    pub version: Option<(String, String)>,
    /// Optional dependencies chosen to be installed along with it.
    pub optional: Vec<String>,
}

pub enum RemoteIcon {
    Loading,
    /// Tried again once this much time has passed.
    Failed(std::time::Instant),
    Ready(egui::TextureHandle),
}

const ICON_RETRY: std::time::Duration = std::time::Duration::from_secs(20);

impl App {
    /// Texture for a Modrinth icon URL, fetched in the background the first time it's asked for.
    pub fn remote_icon(&mut self, url: &str) -> Option<egui::TextureId> {
        match self.remote_icons.get(url) {
            Some(RemoteIcon::Ready(t)) => return Some(t.id()),
            Some(RemoteIcon::Failed(at)) if at.elapsed() >= ICON_RETRY => {}
            Some(RemoteIcon::Failed(at)) => {
                // Come back when the retry is due, even if nothing else redraws.
                self.ctx
                    .request_repaint_after(ICON_RETRY.saturating_sub(at.elapsed()));
                return None;
            }
            Some(RemoteIcon::Loading) => return None,
            None => {}
        }
        if self.remote_icons.len() >= REMOTE_ICON_CAP {
            self.remote_icons.clear();
        }
        self.remote_icons
            .insert(url.to_string(), RemoteIcon::Loading);
        let url = url.to_string();
        self.spawn(move || {
            let icon = match modrinth::fetch_bytes(&url) {
                Ok(bytes) => Icon::decode(&bytes, REMOTE_ICON),
                Err(_) => None,
            };
            Msg::RemoteIcon { url, icon }
        });
        None
    }

    pub fn remote_icon_arrived(&mut self, url: String, icon: Option<Icon>) {
        let slot = match icon {
            Some(i) => RemoteIcon::Ready(self.ctx.load_texture(
                &url,
                egui::ColorImage::from_rgba_unmultiplied(i.size, &i.rgba),
                egui::TextureOptions::LINEAR,
            )),
            None => RemoteIcon::Failed(std::time::Instant::now()),
        };
        // Only fill slots still waiting; the cache may have been emptied meanwhile.
        if let Some(s) = self.remote_icons.get_mut(&url) {
            *s = slot;
        }
    }

    pub fn versions_arrived(&mut self, project: String, result: Res<Vec<Version>>) {
        let Some(d) = self
            .browse
            .detail
            .as_mut()
            .filter(|d| d.hit.project_id == project)
        else {
            return;
        };
        let deps: Vec<String> = result
            .as_ref()
            .map(|list| {
                let mut ids: Vec<String> = list
                    .iter()
                    .take(20)
                    .flat_map(|v| &v.dependencies)
                    .filter_map(|d| d.project_id.clone())
                    .collect();
                ids.sort();
                ids.dedup();
                ids.truncate(100);
                ids
            })
            .unwrap_or_default();
        // A queued project reopened shows the version it was queued with.
        if let (Ok(list), Some(q)) = (
            &result,
            self.browse.queue.iter().find(|q| q.project == project),
        ) {
            if let Some((vid, _)) = &q.version {
                d.pick = list.iter().position(|v| &v.id == vid).unwrap_or(0);
            }
            d.optional = q.optional.iter().cloned().collect();
        }
        d.versions = Some(result);
        if !deps.is_empty() {
            self.spawn(move || {
                let names = modrinth::projects(&deps)
                    .map(|l| l.into_iter().map(|p| (p.id, p.title)).collect())
                    .unwrap_or_default();
                Msg::DepNames { project, names }
            });
        }
    }

    pub fn dep_names_arrived(&mut self, project: String, names: Vec<(String, String)>) {
        if let Some(d) = self
            .browse
            .detail
            .as_mut()
            .filter(|d| d.hit.project_id == project)
        {
            d.dep_names.extend(names);
        }
    }

    fn load_categories(&mut self) {
        if self.browse.categories.is_some() {
            return;
        }
        self.browse.categories = Some(Ok(Vec::new()));
        let kind = self.browse.kind;
        self.spawn(move || Msg::Categories {
            kind,
            result: modrinth::categories(project_type(kind)).map_err(err_str),
        });
    }
}

fn project_type(kind: Kind) -> &'static str {
    kind.modrinth_type()
        .expect("only kinds that are on Modrinth are browsed")
}

/// The mod loader versions must be made for; packs work with any.
fn loader(kind: Kind, inst: &Instance) -> Option<&'static str> {
    (kind == Kind::Mods).then(|| super::edit::loader_name(inst))
}

/// Opens the page for an instance and kind. The queue is kept only while both stay the same.
pub fn open(app: &mut App, inst: &Instance, kind: Kind) {
    app.browse.open = true;
    if app.browse.for_inst == inst.id && app.browse.kind == kind {
        return;
    }
    let b = &mut app.browse;
    if b.kind != kind {
        b.kind = kind;
        b.category = None;
        b.categories = None;
    }
    b.for_inst = inst.id.clone();
    b.queue.clear();
    b.detail = None;
    start_search(app, inst, 0);
}

fn start_search(app: &mut App, inst: &Instance, offset: u32) {
    let b = &mut app.browse;
    b.generation += 1;
    b.offset = offset;
    b.results = None;
    let generation = b.generation;
    let (query, sort, category) = (b.query.trim().to_string(), b.sort, b.category.clone());
    let (kind, game) = (b.kind, inst.cfg.game_version.clone());
    let loader = loader(kind, inst);
    app.spawn(move || Msg::Search {
        generation,
        result: modrinth::search(
            &query,
            project_type(kind),
            &game,
            loader,
            sort,
            category.as_deref(),
            offset,
        )
        .map_err(err_str),
    });
}

fn select(app: &mut App, inst: &Instance, hit: &Hit) {
    if app
        .browse
        .detail
        .as_ref()
        .is_some_and(|d| d.hit.project_id == hit.project_id)
    {
        return;
    }
    app.browse.detail = Some(Detail {
        hit: hit.clone(),
        versions: None,
        pick: 0,
        dep_names: HashMap::new(),
        optional: HashSet::new(),
    });
    let project = hit.project_id.clone();
    let (game, loader) = (
        inst.cfg.game_version.clone(),
        loader(app.browse.kind, inst),
    );
    app.spawn(move || {
        let result = modrinth::project_versions(&project, &game, loader).map_err(err_str);
        Msg::Versions { project, result }
    });
}

pub fn fmt_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

fn icon_box(app: &mut App, ui: &mut egui::Ui, url: Option<&str>, rect: egui::Rect) {
    let tex = url.and_then(|u| app.remote_icon(u));
    match tex {
        Some(t) => {
            ui.painter().image(
                t,
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            ui.painter().rect_filled(rect, 4.0, Color32::from_gray(50));
        }
    }
}

pub fn page(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    let kind = app.browse.kind;
    ui.horizontal(|ui| {
        if ui.button("⏴ Back").clicked() {
            app.browse.open = false;
        }
        ui.label(
            RichText::new(format!(
                "Download {} from Modrinth",
                kind.label().to_lowercase()
            ))
            .size(17.0)
            .strong(),
        );
    });
    ui.separator();
    if app.browse.for_inst != inst.id {
        open(app, inst, kind);
    }
    app.load_categories();

    let mut search = false;
    ui.horizontal(|ui| {
        let b = &mut app.browse;
        let resp = ui.add(
            theme::text_field(&mut b.query)
                .hint_text(theme::hint("Search"))
                .desired_width((ui.available_width() - 80.0).clamp(120.0, 400.0)),
        );
        if (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button("Search").clicked()
        {
            search = true;
        }
    });
    ui.horizontal(|ui| {
        let b = &mut app.browse;
        ui.label("Sort:");
        egui::ComboBox::from_id_salt("mod_sort")
            .selected_text(b.sort.label())
            .show_ui(ui, |ui| {
                theme::no_gaps(ui);
                for s in Sort::ALL {
                    if ui.selectable_value(&mut b.sort, s, s.label()).changed() {
                        search = true;
                    }
                }
            });
        ui.label("Category:");
        let shown = b.category.clone().unwrap_or_else(|| "All".into());
        egui::ComboBox::from_id_salt("mod_category")
            .width(120.0)
            .selected_text(capitalize(&shown))
            .height(400.0)
            .show_ui(ui, |ui| {
                theme::no_gaps(ui);
                if ui.selectable_value(&mut b.category, None, "All").changed() {
                    search = true;
                }
                match &b.categories {
                    Some(Ok(list)) => {
                        for c in list.clone() {
                            let label = capitalize(&c);
                            if ui
                                .selectable_value(&mut b.category, Some(c), label)
                                .changed()
                            {
                                search = true;
                            }
                        }
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(Color32::LIGHT_RED));
                    }
                    None => {}
                }
            });
        // The Mods page only exists for Fabric instances; packs work with any.
        let made_for = if kind == Kind::Mods {
            "Fabric"
        } else {
            "Minecraft"
        };
        ui.label(
            RichText::new(format!("{made_for} {}", inst.cfg.game_version))
                .color(theme::DIM_TEXT),
        );
    });
    if search {
        start_search(app, inst, 0);
    }
    ui.add_space(4.0);

    if !app.browse.queue.is_empty() || app.browse.installing {
        queue_bar(app, ui, inst);
    }
    if app.browse.detail.is_some() {
        let width = (ui.available_width() * 0.42).clamp(260.0, 380.0);
        egui::SidePanel::right("mod_detail")
            .exact_width(width)
            .show_inside(ui, |ui| detail_panel(app, ui));
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| results_list(app, ui, inst));
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f
            .to_uppercase()
            .chain(c)
            .collect::<String>()
            .replace('-', " "),
        None => String::new(),
    }
}

/// Mod ids in the instance, to mark search results as installed. Packs carry no id that
/// matches a Modrinth project, so none are marked.
fn installed_ids(app: &App, inst: &Instance) -> HashSet<String> {
    if app.browse.kind != Kind::Mods {
        return HashSet::new();
    }
    app.mods
        .get(&inst.id)
        .map(|l| l.iter().map(|m| m.mod_id.clone()).collect())
        .unwrap_or_default()
}

fn results_list(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    let results = match &app.browse.results {
        None => {
            ui.spinner();
            return;
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e.clone()).color(Color32::LIGHT_RED));
            if ui.button("Retry").clicked() {
                let offset = app.browse.offset;
                start_search(app, inst, offset);
            }
            return;
        }
        Some(Ok(r)) => r.clone(),
    };
    let installed = installed_ids(app, inst);
    let mut clicked = None;
    let mut toggle = None;
    let mut page = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if results.hits.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "No {} found.",
                        app.browse.kind.label().to_lowercase()
                    ))
                    .color(theme::DIM_TEXT),
                );
            }
            for hit in &results.hits {
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), ROW_H),
                    egui::Sense::click(),
                );
                let selected = app
                    .browse
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.hit.project_id == hit.project_id);
                let fill = if selected {
                    Color32::from_rgb(40, 60, 75)
                } else if resp.hovered() {
                    Color32::from_gray(44)
                } else {
                    theme::BASE
                };
                ui.painter().rect_filled(rect, 2.0, fill);
                let icon = egui::Rect::from_min_size(
                    egui::pos2(rect.left() + 6.0, rect.center().y - 24.0),
                    egui::vec2(48.0, 48.0),
                );
                icon_box(app, ui, hit.icon_url.as_deref(), icon);
                let text_rect = egui::Rect::from_min_max(
                    egui::pos2(icon.right() + 8.0, rect.top() + 4.0),
                    egui::pos2(rect.right() - 96.0, rect.bottom() - 2.0),
                );
                // Child UIs inside the row's rect; they don't move the list's cursor.
                {
                    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(text_rect));
                    // Selectable text would take the clicks meant for the row.
                    ui.style_mut().interaction.selectable_labels = false;
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&hit.title).strong().color(theme::TEXT));
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "by {}  ⬇ {}  ♥ {}",
                                    hit.author,
                                    fmt_count(hit.downloads),
                                    fmt_count(hit.follows)
                                ))
                                .small()
                                .color(theme::DIM_TEXT),
                            )
                            .truncate(),
                        );
                    });
                    ui.add(egui::Label::new(&hit.description).truncate());
                    if !hit.display_categories.is_empty() {
                        let cats: Vec<String> = hit
                            .display_categories
                            .iter()
                            .map(|c| capitalize(c))
                            .collect();
                        ui.add(
                            egui::Label::new(
                                RichText::new(cats.join(" · "))
                                    .small()
                                    .color(theme::DIM_TEXT),
                            )
                            .truncate(),
                        );
                    }
                }
                let button_rect = egui::Rect::from_center_size(
                    egui::pos2(rect.right() - 48.0, rect.center().y),
                    egui::vec2(84.0, theme::BUTTON_HEIGHT),
                );
                let queued = app.browse.queue.iter().any(|q| q.project == hit.project_id);
                let present = installed.contains(&hit.slug)
                    || installed.contains(&hit.slug.replace('-', "_"));
                {
                    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(button_rect));
                    if present && !queued {
                        ui.centered_and_justified(|ui| {
                            ui.label(RichText::new("Installed").color(theme::HIGHLIGHT))
                        });
                    } else {
                        let text = if queued { "✔ Queued" } else { "Add" };
                        let b = egui::Button::new(text).min_size(button_rect.size());
                        let b = if queued {
                            b.fill(Color32::from_rgb(40, 90, 50))
                        } else {
                            b
                        };
                        if ui.add_enabled(!app.browse.installing, b).clicked() {
                            toggle = Some(hit.clone());
                        }
                    }
                }
                if resp.clicked() {
                    clicked = Some(hit.clone());
                }
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let offset = app.browse.offset;
                if ui
                    .add_enabled(offset > 0, egui::Button::new("Previous"))
                    .clicked()
                {
                    page = Some(offset.saturating_sub(30));
                }
                let shown_to = offset as u64 + results.hits.len() as u64;
                ui.label(format!(
                    "{}-{} of {}",
                    (offset as u64 + 1).min(shown_to.max(1)),
                    shown_to,
                    results.total_hits
                ));
                if ui
                    .add_enabled(shown_to < results.total_hits, egui::Button::new("Next"))
                    .clicked()
                {
                    page = Some(offset + 30);
                }
            });
        });
    if let Some(offset) = page {
        start_search(app, inst, offset);
    }
    if let Some(hit) = toggle {
        let q = &mut app.browse.queue;
        if let Some(pos) = q.iter().position(|q| q.project == hit.project_id) {
            q.remove(pos);
        } else {
            q.push(Queued {
                project: hit.project_id.clone(),
                title: hit.title.clone(),
                version: None,
                optional: Vec::new(),
            });
        }
    }
    if let Some(hit) = clicked {
        select(app, inst, &hit);
    }
}

fn detail_panel(app: &mut App, ui: &mut egui::Ui) {
    let Some(hit) = app.browse.detail.as_ref().map(|d| d.hit.clone()) else {
        return;
    };
    ui.add_space(4.0);
    let mut close = false;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(48.0, 48.0), egui::Sense::hover());
        icon_box(app, ui, hit.icon_url.as_deref(), rect);
        ui.vertical(|ui| {
            ui.label(RichText::new(&hit.title).size(16.0).strong());
            ui.label(RichText::new(format!("by {}", hit.author)).color(theme::DIM_TEXT));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.small_button("✖").on_hover_text("Close").clicked() {
                close = true;
            }
        });
    });
    if close {
        app.browse.detail = None;
        return;
    }
    let kind = app.browse.kind;
    ui.label(&hit.description);
    if ui.link("Open on modrinth.com").clicked() {
        crate::util::open_url(&format!(
            "https://modrinth.com/{}/{}",
            project_type(kind),
            hit.slug
        ));
    }
    ui.separator();

    let installing = app.browse.installing;
    let b = &mut app.browse;
    let Some(d) = b.detail.as_mut() else { return };
    let versions = match &d.versions {
        None => {
            ui.spinner();
            return;
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(Color32::LIGHT_RED));
            return;
        }
        Some(Ok(v)) if v.is_empty() => {
            ui.label(format!(
                "No version of this {} works with this instance's Minecraft version.",
                kind.singular()
            ));
            return;
        }
        Some(Ok(v)) => v,
    };
    d.pick = d.pick.min(versions.len() - 1);
    let label = |v: &Version| {
        let date = v.date_published.get(..10).unwrap_or("");
        let kind = if v.version_type == "release" || v.version_type.is_empty() {
            String::new()
        } else {
            format!(" [{}]", v.version_type)
        };
        format!("{}{kind}  {date}", v.version_number)
    };
    ui.horizontal(|ui| {
        ui.label("Version:");
        egui::ComboBox::from_id_salt("mod_version")
            .width(ui.available_width())
            .selected_text(label(&versions[d.pick]))
            .height(300.0)
            .show_ui(ui, |ui| {
                theme::no_gaps(ui);
                for (i, v) in versions.iter().enumerate() {
                    ui.selectable_value(&mut d.pick, i, label(v));
                }
            });
    });
    let v = &versions[d.pick];

    let deps = |kind: &str| -> Vec<String> {
        v.dependencies
            .iter()
            .filter(|x| x.dependency_type == kind)
            .filter_map(|x| x.project_id.clone())
            .collect()
    };
    let (required, optional) = (deps("required"), deps("optional"));
    if !required.is_empty() {
        ui.label(RichText::new("Required, installed with it:").strong());
        for p in &required {
            ui.label(format!("  {}", d.dep_names.get(p).unwrap_or(p)));
        }
    }
    if !optional.is_empty() {
        ui.label(RichText::new("Optional:").strong());
        for p in &optional {
            let mut on = d.optional.contains(p);
            if theme::checkbox(
                ui,
                &mut on,
                d.dep_names.get(p).map_or(p.as_str(), |s| s.as_str()),
            )
            .changed()
            {
                if on {
                    d.optional.insert(p.clone());
                } else {
                    d.optional.remove(p);
                }
            }
        }
    }
    ui.add_space(4.0);
    let queued = b.queue.iter().position(|q| q.project == hit.project_id);
    ui.horizontal(|ui| {
        let text = if queued.is_some() {
            "Update queued"
        } else {
            "Add to queue"
        };
        if ui
            .add_enabled(!installing, egui::Button::new(text))
            .clicked()
        {
            let entry = Queued {
                project: hit.project_id.clone(),
                title: hit.title.clone(),
                version: Some((v.id.clone(), v.version_number.clone())),
                optional: optional
                    .iter()
                    .filter(|p| d.optional.contains(*p))
                    .cloned()
                    .collect(),
            };
            match queued {
                Some(i) => b.queue[i] = entry,
                None => b.queue.push(entry),
            }
        }
        if let Some(i) = queued
            && ui
                .add_enabled(!installing, egui::Button::new("Remove from queue"))
                .clicked()
        {
            b.queue.remove(i);
        }
    });
    ui.separator();
    ui.label(RichText::new("Changelog").strong());
    egui::ScrollArea::vertical()
        .id_salt("changelog")
        .auto_shrink(false)
        .show(ui, |ui| {
            let text = v.changelog.as_deref().map(str::trim).unwrap_or("");
            if text.is_empty() {
                ui.label(RichText::new("No changelog.").color(theme::DIM_TEXT));
            } else {
                ui.label(plain_markdown(text));
            }
        });
}

/// Markdown changelog as readable plain text: headings, emphasis and link targets dropped.
fn plain_markdown(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    for line in md.lines() {
        let t = line.trim_start_matches('#').trim_start();
        let t = if let Some(rest) = t.strip_prefix("* ").or_else(|| t.strip_prefix("- ")) {
            format!("• {rest}")
        } else {
            t.to_string()
        };
        // [text](url) -> text
        let mut s = String::with_capacity(t.len());
        let mut rest = t.as_str();
        while let Some(open) = rest.find('[') {
            let Some(close) = rest[open..].find("](").map(|c| open + c) else {
                break;
            };
            let Some(end) = rest[close..].find(')').map(|e| close + e) else {
                break;
            };
            s.push_str(&rest[..open]);
            s.push_str(&rest[open + 1..close]);
            rest = &rest[end + 1..];
        }
        s.push_str(rest);
        out.push_str(&s.replace("**", "").replace('`', ""));
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn queue_bar(app: &mut App, ui: &mut egui::Ui, inst: &Instance) {
    let mut remove = None;
    let mut install = false;
    egui::TopBottomPanel::bottom("mod_queue").show_inside(ui, |ui| {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let b = &app.browse;
            ui.label(RichText::new(format!("Queued ({}):", b.queue.len())).strong());
            for (i, q) in b.queue.iter().enumerate() {
                let text = match &q.version {
                    Some((_, n)) => format!("{} {n}", q.title),
                    None => q.title.clone(),
                };
                let extra = if q.optional.is_empty() {
                    String::new()
                } else {
                    format!(" +{}", q.optional.len())
                };
                if ui
                    .add_enabled(
                        !b.installing,
                        egui::Button::new(format!("{text}{extra}  ✖")).small(),
                    )
                    .on_hover_text("Remove from the queue")
                    .clicked()
                {
                    remove = Some(i);
                }
            }
        });
        ui.horizontal(|ui| {
            if app.browse.installing {
                ui.spinner();
                ui.label("Installing...");
            } else {
                let n = app.browse.queue.len();
                let kind = app.browse.kind;
                let label = if n == 1 {
                    format!("Install 1 {}", kind.singular())
                } else {
                    format!("Install {n} {}", kind.label().to_lowercase())
                };
                if ui.button(RichText::new(label).strong()).clicked() {
                    install = true;
                }
                if ui.button("Clear").clicked() {
                    app.browse.queue.clear();
                }
            }
        });
        ui.add_space(4.0);
    });
    if let Some(i) = remove {
        app.browse.queue.remove(i);
    }
    if install {
        install_queue(app, inst);
    }
}

fn install_queue(app: &mut App, inst: &Instance) {
    let kind = app.browse.kind;
    // A running game keeps its mod jars locked; packs can be added any time.
    if kind == Kind::Mods && app.running_count(&inst.id) > 0 {
        app.toast("Close the game before installing mods.", true);
        return;
    }
    let mut wanted: Vec<(String, Option<String>)> = Vec::new();
    for q in &app.browse.queue {
        wanted.push((q.project.clone(), q.version.as_ref().map(|v| v.0.clone())));
        wanted.extend(q.optional.iter().map(|p| (p.clone(), None)));
    }
    if wanted.is_empty() {
        return;
    }
    app.browse.installing = true;
    let (id, dir, game, loader) = (
        inst.id.clone(),
        inst.game_dir().join(kind.folder()),
        inst.cfg.game_version.clone(),
        loader(kind, inst),
    );
    if kind != Kind::Mods {
        app.spawn(move || {
            let result = std::fs::create_dir_all(&dir)
                .map_err(anyhow::Error::from)
                .and_then(|()| modrinth::install(&wanted, &game, None, &dir, &mut HashSet::new()));
            Msg::Downloaded {
                inst: id,
                kind,
                result: result.map_err(err_str),
            }
        });
        return;
    }
    let listed = app.mods.get(&inst.id).cloned().unwrap_or_default();
    app.spawn(move || {
        let result = (|| {
            let hashed = crate::mods::with_hashes(&listed);
            let known: Vec<String> = hashed
                .iter()
                .map(|m| m.sha1.clone())
                .filter(|h| !h.is_empty())
                .collect();
            let by_hash = modrinth::versions_for_hashes(&known).unwrap_or_default();
            // Project ids of what's already installed, so dependencies aren't downloaded twice.
            let mut installed: HashSet<String> =
                by_hash.values().map(|v| v.project_id.clone()).collect();
            // A project picked explicitly is installed even when another version is present;
            // that other version's jar is removed once the new one is in place.
            let mut replaced = Vec::new();
            for (p, _) in &wanted {
                if installed.remove(p) {
                    replaced.extend(
                        hashed
                            .iter()
                            .filter(|m| by_hash.get(&m.sha1).is_some_and(|v| &v.project_id == p))
                            .cloned(),
                    );
                }
            }
            std::fs::create_dir_all(&dir)?;
            let done = modrinth::install(&wanted, &game, loader, &dir, &mut installed)?;
            for old in replaced {
                if !done.contains(&old.file_name) {
                    let _ = std::fs::remove_file(&old.path);
                }
            }
            anyhow::Ok(done)
        })();
        Msg::Downloaded {
            inst: id,
            kind,
            result: result.map_err(err_str),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_to_plain() {
        let md = "## Changes\n* Fixed **crash** with [Sodium](https://x.y)\n- `config` option";
        assert_eq!(
            plain_markdown(md),
            "Changes\n• Fixed crash with Sodium\n• config option"
        );
        assert_eq!(plain_markdown("[broken link"), "[broken link");
    }

    #[test]
    fn counts() {
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(12_345), "12.3k");
        assert_eq!(fmt_count(4_500_000), "4.5M");
    }
}
