//! Colors, fonts and spacing for the app's dark theme.

use egui::{Color32, FontFamily, FontId, Stroke, TextStyle, Theme};
use std::sync::{Arc, LazyLock};

pub const BG: Color32 = Color32::from_rgb(14, 16, 22);
pub const SURFACE: Color32 = Color32::from_rgb(22, 25, 34);
pub const SURFACE_2: Color32 = Color32::from_rgb(31, 35, 48);
pub const SURFACE_3: Color32 = Color32::from_rgb(42, 47, 63);
pub const BORDER: Color32 = Color32::from_rgb(40, 45, 59);
pub const TEXT: Color32 = Color32::from_rgb(232, 234, 240);
pub const TEXT_DIM: Color32 = Color32::from_rgb(154, 161, 178);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(107, 114, 133);

pub const ACCENT: Color32 = Color32::from_rgb(139, 92, 246);
pub const RED: Color32 = Color32::from_rgb(239, 68, 68);
pub const GREEN: Color32 = Color32::from_rgb(34, 197, 94);
pub const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub const BLUE: Color32 = Color32::from_rgb(59, 130, 246);
pub const TEAL: Color32 = Color32::from_rgb(20, 184, 166);

static SEMIBOLD: LazyLock<FontFamily> = LazyLock::new(|| FontFamily::Name("semibold".into()));

/// Inter SemiBold at the given size.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, SEMIBOLD.clone())
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".into(),
        Arc::new(egui::FontData::from_static(include_bytes!("../assets/inter-400.ttf"))),
    );
    fonts.font_data.insert(
        "Inter SemiBold".into(),
        Arc::new(egui::FontData::from_static(include_bytes!("../assets/inter-600.ttf"))),
    );
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, "Inter".into());
    // egui's bundled fonts stay as fallbacks for any glyph Inter lacks.
    let fallbacks: Vec<String> = proportional.iter().skip(1).cloned().collect();
    let mut semibold = vec!["Inter SemiBold".to_string()];
    semibold.extend(fallbacks);
    fonts.families.insert(SEMIBOLD.clone(), semibold);
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(Theme::Dark);

    let mut style = (*ctx.global_style()).clone();
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(12.0)),
        (TextStyle::Body, FontId::proportional(14.0)),
        (TextStyle::Button, FontId::proportional(14.0)),
        (TextStyle::Heading, semibold(18.0)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
    ]
    .into();

    let spacing = &mut style.spacing;
    spacing.item_spacing = egui::vec2(8.0, 8.0);
    spacing.button_padding = egui::vec2(12.0, 6.0);
    spacing.interact_size = egui::vec2(40.0, 28.0);
    spacing.slider_width = 150.0;
    spacing.slider_rail_height = 6.0;

    let v = &mut style.visuals;
    v.dark_mode = true;
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = 12.into();
    v.menu_corner_radius = 10.into();
    v.faint_bg_color = SURFACE_2;
    v.extreme_bg_color = Color32::from_rgb(11, 13, 18);
    v.override_text_color = None;
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = AMBER;
    v.error_fg_color = RED;
    v.disabled_alpha = 0.4;
    v.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.slider_trailing_fill = true;

    let radius = 8.into();
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = SURFACE;
    w.noninteractive.weak_bg_fill = SURFACE;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(205, 209, 219));
    w.noninteractive.corner_radius = radius;

    w.inactive.bg_fill = SURFACE_3;
    w.inactive.weak_bg_fill = SURFACE_2;
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = radius;

    w.hovered.bg_fill = Color32::from_rgb(60, 66, 86);
    w.hovered.weak_bg_fill = SURFACE_3;
    w.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.7));
    w.hovered.fg_stroke = Stroke::new(1.5, TEXT);
    w.hovered.corner_radius = radius;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = ACCENT;
    w.active.weak_bg_fill = Color32::from_rgb(52, 58, 78);
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    w.active.corner_radius = radius;
    w.active.expansion = 0.0;

    w.open = w.active;
    w.open.weak_bg_fill = SURFACE_3;

    ctx.set_style_of(Theme::Dark, style);
}
