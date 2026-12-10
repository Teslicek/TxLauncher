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
pub const HINT_TEXT: Color32 = Color32::from_rgb(128, 128, 128);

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
        // egui grows hovered and pressed widgets by a pixel, so their outline jumps off the box
        // and is cut off where the box meets a panel edge (the Filter fields). Prism's don't grow.
        s.expansion = 0.0;
    }
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 5.0);
        // Buttons as tall as Prism's (Qt's), about BUTTON_HEIGHT with the text.
        s.spacing.button_padding = egui::vec2(10.0, 6.0);
        // Rows are laid out as if everything in them were this tall: labels next to buttons,
        // dropdowns and fields (`text_field`) are centred on the same line.
        s.spacing.interact_size.y = BUTTON_HEIGHT;
        // No animations: menus, popups and groups open and close instantly, and scrolling to
        // an item jumps there.
        s.animation_time = 0.0;
        s.scroll_animation = egui::style::ScrollAnimation::none();
        // Tooltips show as soon as the mouse stops on something.
        s.interaction.tooltip_delay = 0.0;
    });
}

/// Height of full-size buttons (side columns, OK/Cancel), like Prism's.
pub const BUTTON_HEIGHT: f32 = 30.0;

/// Entries of a menu, dropdown or page list touch, with no gap between them, like Prism's.
pub fn no_gaps(ui: &mut egui::Ui) {
    ui.spacing_mut().item_spacing.y = 0.0;
}

/// A one-line text box as tall as a button, so fields line up with the buttons and dropdowns
/// next to them. egui's own is a fixed, shorter height.
pub fn text_field(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .min_size(egui::vec2(0.0, BUTTON_HEIGHT))
        .vertical_align(egui::Align::Center)
}

/// What an empty field shows in place of text ("Search", the name an instance gets when none is
/// typed), in grey so it doesn't read as something typed. egui greys hints by itself, but only
/// text without a colour, and `apply` gives all text one.
pub fn hint(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).color(HINT_TEXT)
}

/// Side of a check box.
const CHECK: f32 = 13.0;

/// The launcher's check box, centred on `center`: a dark box with a green check when on.
pub fn check_box(painter: &egui::Painter, center: egui::Pos2, on: bool, hovered: bool) {
    let rect = egui::Rect::from_center_size(center, egui::vec2(CHECK, CHECK));
    let border = if hovered {
        HIGHLIGHT.gamma_multiply(0.6)
    } else {
        Color32::from_gray(130)
    };
    painter.rect_filled(rect, 2.0, BASE);
    painter.rect_stroke(rect, 2.0, Stroke::new(1.0, border), egui::StrokeKind::Inside);
    if on {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "✔",
            egui::FontId::proportional(12.0),
            HIGHLIGHT,
        );
    }
}

/// A checkbox with a label, drawn like the ones in the mods list; used instead of egui's.
pub fn checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    let gap = ui.spacing().icon_spacing;
    let galley = text.into().into_galley(
        ui,
        None,
        ui.available_width() - CHECK - gap,
        egui::TextStyle::Button,
    );
    let size = egui::vec2(
        CHECK + gap + galley.size().x,
        galley.size().y.max(ui.spacing().interact_size.y),
    );
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    let painter = ui.painter();
    check_box(
        painter,
        egui::pos2(rect.left() + CHECK / 2.0, rect.center().y),
        *checked,
        resp.hovered(),
    );
    painter.galley(
        egui::pos2(rect.left() + CHECK + gap, rect.center().y - galley.size().y / 2.0),
        galley,
        ui.visuals().text_color(),
    );
    resp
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A row like the Download page's: label, text field, button, dropdown and checkbox all sit on
    /// one line, and the field, button and dropdown are equally tall.
    #[test]
    fn a_row_of_widgets_lines_up() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions().unwrap());
        apply(&ctx);
        let mut rects = Vec::new();
        let (mut text, mut on) = (String::new(), true);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    rects.push(ui.label("Sort:").rect);
                    rects.push(ui.add(text_field(&mut text).desired_width(120.0)).rect);
                    rects.push(ui.button("Search").rect);
                    rects.push(
                        egui::ComboBox::from_id_salt("sort")
                            .selected_text("Relevance")
                            .show_ui(ui, |_| {})
                            .response
                            .rect,
                    );
                    rects.push(checkbox(ui, &mut on, "Snapshots").rect);
                });
            });
        });
        let middle = rects[0].center().y;
        for r in &rects {
            assert!((r.center().y - middle).abs() < 0.5, "{rects:?}");
        }
        for r in &rects[1..4] {
            assert!((r.height() - BUTTON_HEIGHT).abs() < 0.5, "{rects:?}");
        }
    }
}
