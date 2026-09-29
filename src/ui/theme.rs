//! Colours from Prism Launcher's "Dark" theme (launcher/ui/themes/DarkTheme.cpp).

use egui::{self, Color32, CornerRadius, Stroke};

pub const WINDOW: Color32 = Color32::from_rgb(49, 49, 49);
pub const BASE: Color32 = Color32::from_rgb(34, 34, 34);
pub const ALT_BASE: Color32 = Color32::from_rgb(42, 42, 42);
pub const BUTTON: Color32 = Color32::from_rgb(48, 48, 48);
pub const LINK: Color32 = Color32::from_rgb(47, 163, 198);
pub const HIGHLIGHT: Color32 = Color32::from_rgb(150, 219, 89);
pub const BORDER: Color32 = Color32::from_rgb(24, 24, 24);
pub const TEXT: Color32 = Color32::WHITE;
pub const DIM_TEXT: Color32 = Color32::from_rgb(160, 160, 160);

pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.panel_fill = WINDOW;
    v.window_fill = WINDOW;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.extreme_bg_color = BASE;
    v.faint_bg_color = ALT_BASE;
    v.code_bg_color = BASE;
    v.hyperlink_color = LINK;
    v.selection.bg_fill = HIGHLIGHT;
    v.selection.stroke = Stroke::new(1.0, Color32::BLACK);
    v.window_corner_radius = CornerRadius::same(3);
    v.menu_corner_radius = CornerRadius::same(2);

    let r = CornerRadius::same(2);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = WINDOW;
    w.noninteractive.weak_bg_fill = WINDOW;
    w.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(64, 64, 64));
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.bg_fill = BUTTON;
    w.inactive.weak_bg_fill = BUTTON;
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.hovered.bg_fill = Color32::from_rgb(60, 60, 60);
    w.hovered.weak_bg_fill = Color32::from_rgb(60, 60, 60);
    w.hovered.bg_stroke = Stroke::new(1.0, HIGHLIGHT.gamma_multiply(0.6));
    w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    w.active.bg_fill = Color32::from_rgb(36, 36, 36);
    w.active.weak_bg_fill = Color32::from_rgb(36, 36, 36);
    w.active.bg_stroke = Stroke::new(1.0, HIGHLIGHT);
    w.active.fg_stroke = Stroke::new(1.0, TEXT);
    w.open.bg_fill = Color32::from_rgb(40, 40, 40);
    w.open.weak_bg_fill = Color32::from_rgb(40, 40, 40);
    for s in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        s.corner_radius = r;
    }
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 5.0);
        s.spacing.button_padding = egui::vec2(8.0, 4.0);
        // No animations: menus, popups and groups open and close instantly, and scrolling to
        // an item jumps there.
        s.animation_time = 0.0;
        s.scroll_animation = egui::style::ScrollAnimation::none();
        // Tooltips show as soon as the mouse stops on something.
        s.interaction.tooltip_delay = 0.0;
    });
}

pub const ERROR: Color32 = Color32::from_rgb(255, 120, 120);
pub const WARNING: Color32 = Color32::from_rgb(230, 190, 80);

/// Shows a validation result under a field: red for errors, yellow for warnings, nothing when fine.
pub fn notice(ui: &mut egui::Ui, result: &Result<Option<String>, String>) {
    match result {
        Err(e) => {
            ui.label(egui::RichText::new(format!("⚠ {e}")).color(ERROR));
        }
        Ok(Some(w)) => {
            ui.label(egui::RichText::new(format!("⚠ {w}")).color(WARNING));
        }
        Ok(None) => {}
    }
}

/// Same as `notice` for checks that have no warning level.
pub fn error_notice(ui: &mut egui::Ui, result: &Result<(), String>) {
    if let Err(e) = result {
        ui.label(egui::RichText::new(format!("⚠ {e}")).color(ERROR));
    }
}
