//! Minecraft: Bedrock Edition, pinned above the instances: starting it, and its worlds, resource
//! packs and behavior packs.

use egui::{Color32, RichText};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use super::{App, Msg, Res, View, dialogs, err_str, theme};
use crate::bedrock::{self, Kind};
use crate::packs::Entry;

/// The built-in icon shown for Bedrock.
const ICON: &str = "stone";

pub struct BedrockState {
    /// The installed game's version; None when it isn't installed.
    pub version: Option<String>,
    pub page: Kind,
    lists: HashMap<Kind, Res<Arc<Vec<Entry>>>>,
    loading: HashSet<Kind>,
    pub selected: HashSet<PathBuf>,
    filter: String,
    /// The newest release's package version, looked up once the page is first shown.
    latest: Option<Res<String>>,
    checking: bool,
    /// The check was asked for: its result is said even when there's no update.
    announce: bool,
}

impl BedrockState {
    pub fn new() -> Self {
        Self {
            version: bedrock::installed_version(),
            page: Kind::Worlds,
            lists: HashMap::new(),
            loading: HashSet::new(),
            selected: HashSet::new(),
            filter: String::new(),
            latest: None,
            checking: false,
            announce: false,
        }
    }
}

impl App {
    pub fn refresh_bedrock(&mut self, kind: Kind) {
        if !self.bedrock.loading.insert(kind) {
            return;
        }
        self.spawn(move || Msg::BedrockList {
            kind,
            result: bedrock::list(kind).map_err(err_str),
        });
    }

    pub fn bedrock_listed(&mut self, kind: Kind, result: Res<Vec<Entry>>) {
        self.bedrock.loading.remove(&kind);
        self.bedrock.lists.insert(kind, result.map(Arc::new));
        self.mod_icons.retain(|_, (icon, _)| Arc::strong_count(icon) > 1);
    }

    /// Unpacks .mcworld, .mcpack and .mcaddon files (or zips of worlds and packs) into Bedrock.
    pub fn import_bedrock(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        self.spawn(move || {
            let mut added = Vec::new();
            let mut errors = Vec::new();
            for f in files {
                match bedrock::import(&f) {
                    Ok(list) => added.extend(list),
                    Err(e) => errors.push(format!("{}: {e:#}", f.display())),
                }
            }
            Msg::BedrockImported { added, errors }
        });
    }

    pub fn bedrock_imported(&mut self, added: Vec<(Kind, String)>, errors: Vec<String>) {
        let kinds: HashSet<Kind> = added.iter().map(|(k, _)| *k).collect();
        for k in &kinds {
            self.refresh_bedrock(*k);
        }
        match added.as_slice() {
            [] => {}
            [(kind, name)] => self.toast(format!("Added {name} to Bedrock's {}", kind.label().to_lowercase()), false),
            many => {
                let mut by_kind: Vec<String> = Kind::ALL
                    .iter()
                    .filter(|k| kinds.contains(k))
                    .map(|k| format!("{} to {}", many.iter().filter(|(x, _)| x == k).count(), k.label().to_lowercase()))
                    .collect();
                by_kind.sort();
                self.toast(format!("Added to Bedrock: {}", by_kind.join(", ")), false);
            }
        }
        for e in errors {
            self.toast(format!("Couldn't add {e}"), true);
        }
    }

    pub fn check_bedrock_update(&mut self, announce: bool) {
        if self.bedrock.checking {
            return;
        }
        self.bedrock.checking = true;
        self.bedrock.announce = announce;
        self.spawn(|| Msg::BedrockLatest(bedrock::latest_release().map_err(err_str)));
    }

    pub fn bedrock_latest(&mut self, result: Res<String>) {
        self.bedrock.checking = false;
        // An update installed since the launcher started counts.
        self.bedrock.version = bedrock::installed_version();
        if self.bedrock.announce {
            match (&result, &self.bedrock.version) {
                (Err(e), _) => self.toast(format!("Couldn't check for Bedrock updates: {e}"), true),
                (Ok(latest), Some(installed)) if bedrock::is_newer(latest, installed) => {
                    self.toast(format!("Minecraft Bedrock {} is out.", bedrock::display_version(latest)), false)
                }
                (Ok(_), _) => self.toast("Minecraft Bedrock is up to date.", false),
            }
        }
        self.bedrock.latest = Some(result);
    }

    pub fn launch_bedrock(&mut self) {
        self.spawn(|| Msg::BedrockStarted(bedrock::launch().map_err(err_str)));
    }

    pub fn bedrock_started(&mut self, result: Res<()>, ctx: &egui::Context) {
        match result {
            Ok(()) if self.cfg.close_on_launch => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Ok(()) => self.toast("Starting Minecraft Bedrock", false),
            Err(e) => self.toast(format!("Couldn't start Minecraft Bedrock: {e}"), true),
        }
    }
}

/// Bedrock's row at the top of the instance list: selects it, double-click starts it.
pub fn list_entry(app: &mut App, ui: &mut egui::Ui) {
    let Some(version) = app.bedrock.version.clone() else {
        return;
    };
    let tex = app.icons.get(ui.ctx(), ICON);
    let subtitle = format!("Bedrock {}", bedrock::display_version(&version));
    let resp = super::instance_row(ui, app.view == View::Bedrock, tex, "Minecraft Bedrock", &subtitle, egui::Sense::click());
    let mut launch = dialogs::double_clicked(ui, &resp);
    if resp.clicked() {
        app.view = View::Bedrock;
    }
    resp.context_menu(|ui| {
        theme::no_gaps(ui);
        if ui.button("▶  Launch").clicked() {
            launch = true;
            ui.close();
        }
    });
    if launch {
        app.launch_bedrock();
    }
    ui.add_space(4.0);
}

const PAGES: [(Kind, &str); 3] = [
    (Kind::Worlds, "🌍  Worlds"),
    (Kind::ResourcePacks, "🖼  Resource packs"),
    (Kind::BehaviorPacks, "🔧  Behavior packs"),
];

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some(version) = app.bedrock.version.clone() else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("Minecraft Bedrock isn't installed. Install it from the Microsoft Store.").color(theme::DIM_TEXT))
        });
        return;
    };
    if app.bedrock.latest.is_none() {
        app.check_bedrock_update(false);
    }
    header(app, ui, &version);
    ui.add_space(4.0);
    egui::SidePanel::left("bedrock_pages")
        .exact_width(160.0)
        .frame(
            egui::Frame::new()
                .fill(theme::BASE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER))
                .inner_margin(4),
        )
        .show_inside(ui, |ui| {
            theme::no_gaps(ui);
            for (kind, label) in PAGES {
                if dialogs::page_row(ui, app.bedrock.page == kind, label).clicked() && app.bedrock.page != kind {
                    app.bedrock.page = kind;
                    app.bedrock.selected.clear();
                    app.bedrock.filter.clear();
                    // The game may have changed them since the last visit.
                    app.refresh_bedrock(kind);
                }
            }
        });
    let kind = app.bedrock.page;
    egui::CentralPanel::default()
        .frame(egui::Frame::new().inner_margin(egui::Margin {
            left: 10,
            ..Default::default()
        }))
        .show_inside(ui, |ui| page(app, ui, kind));
}

fn header(app: &mut App, ui: &mut egui::Ui, version: &str) {
    let mut launch = false;
    let mut open = None;
    let mut check = false;
    let update = match &app.bedrock.latest {
        Some(Ok(latest)) if bedrock::is_newer(latest, version) => Some(bedrock::display_version(latest)),
        _ => None,
    };
    ui.horizontal(|ui| {
        let tex = app.icons.get(ui.ctx(), ICON);
        ui.image((tex, egui::vec2(48.0, 48.0)));
        ui.vertical(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("Minecraft Bedrock").size(19.0).strong());
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Bedrock Edition  ·  {}", bedrock::display_version(version))).color(theme::DIM_TEXT));
                if let Some(new) = &update {
                    ui.label(RichText::new(format!("·  {new} is out")).color(theme::HIGHLIGHT));
                }
            });
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button(RichText::new("📂  Folders  ⏷").size(15.0), |ui| {
                theme::no_gaps(ui);
                for kind in Kind::ALL {
                    if ui.button(kind.label()).clicked() {
                        open = Some(kind);
                    }
                }
            });
            match &update {
                // The Store installs it; its Downloads page has the game's update waiting.
                Some(new) => {
                    if ui.add(egui::Button::new(RichText::new(format!("Update to {new}...")).size(15.0))).clicked() {
                        crate::util::open_url("ms-windows-store://downloadsandupdates");
                    }
                }
                None if app.bedrock.checking => {
                    ui.spinner();
                }
                None => check = ui.add(egui::Button::new(RichText::new("Check for updates").size(15.0))).clicked(),
            }
            let button = egui::Button::new(RichText::new("▶  Launch").size(15.0).color(Color32::BLACK)).fill(theme::HIGHLIGHT);
            launch = ui.add(button.min_size(egui::vec2(110.0, 30.0))).clicked();
        });
    });
    if let Some(kind) = open {
        open_folder(app, kind);
    }
    if check {
        app.check_bedrock_update(true);
    }
    if launch {
        app.launch_bedrock();
    }
}

fn open_folder(app: &mut App, kind: Kind) {
    match bedrock::target(kind) {
        Ok(dir) => super::files::open_folder(app, dir),
        Err(e) => app.toast(format!("{e:#}"), true),
    }
}

fn page(app: &mut App, ui: &mut egui::Ui, kind: Kind) {
    super::edit::page_title(ui, kind.label());
    if !app.bedrock.lists.contains_key(&kind) {
        app.refresh_bedrock(kind);
    }
    let list = match app.bedrock.lists.get(&kind) {
        Some(Ok(list)) => list.clone(),
        Some(Err(e)) => {
            theme::error_notice(ui, &Err(format!("Couldn't read Bedrock's {}: {e}", kind.label().to_lowercase())));
            Arc::default()
        }
        None => Arc::default(),
    };
    let selected: Vec<Entry> = list.iter().filter(|e| app.bedrock.selected.contains(&e.path)).cloned().collect();
    let mut action = None;

    egui::SidePanel::right("bedrock_file_buttons")
        .exact_width(170.0)
        .show_inside(ui, |ui| {
            let open_one = match kind {
                Kind::Worlds => "Open world folder",
                _ => "Open pack folder",
            };
            for (label, key, enabled) in [
                ("Add file...", "add", true),
                ("Delete", "remove", !selected.is_empty()),
                (open_one, "open", selected.len() == 1),
                ("Open folder", "folder", true),
                ("Refresh", "refresh", true),
            ] {
                if super::edit::side_button(ui, label, enabled) {
                    action = Some(key);
                }
            }
            if app.bedrock.loading.contains(&kind) {
                ui.spinner();
            }
            ui.add_space(8.0);
            ui.label(RichText::new("You can also drag .mcworld, .mcpack and .mcaddon files here from Explorer.").color(theme::DIM_TEXT));
        });

    let events = egui::CentralPanel::default()
        .frame(egui::Frame::new())
        .show_inside(ui, |ui| {
            let state = &mut app.bedrock;
            super::files::file_list(ui, &mut app.mod_icons, &list, &mut state.filter, &mut state.selected, kind.label(), false)
        })
        .inner;
    if events.opened {
        action = Some("open");
    }

    let now_selected: Vec<Entry> = list.iter().filter(|e| app.bedrock.selected.contains(&e.path)).cloned().collect();
    match action {
        Some("add") => {
            let files = crate::sysdialog::pick_files("Add to Minecraft Bedrock", Some(("Bedrock world or pack", &["mcworld", "mcpack", "mcaddon", "zip"])));
            app.import_bedrock(files);
        }
        Some("remove") => {
            app.dialog = Some(dialogs::Dialog::DeleteFiles {
                of: dialogs::FilesOf::Bedrock(kind),
                entries: now_selected,
            });
        }
        Some("open") => {
            if let Some(e) = now_selected.first() {
                crate::util::open_path(&e.path);
            }
        }
        Some("folder") => open_folder(app, kind),
        Some("refresh") => {
            app.bedrock.version = bedrock::installed_version();
            app.refresh_bedrock(kind);
        }
        _ => {}
    }
}
