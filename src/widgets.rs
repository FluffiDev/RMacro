//! Custom widgets: cards, toggle switches, keycaps, big action buttons, pills.
//! Icons are drawn with shapes, so no icon font is needed.

use crate::theme::{self, *};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Margin, Pos2, Rect, Response, RichText, Sense,
    Shape, Stroke, StrokeKind, Ui, Vec2, Role, WidgetInfo, pos2, vec2,
};

#[derive(Clone, Copy)]
pub enum Icon {
    Record,
    Play,
    Stop,
}

pub fn paint_icon(painter: &egui::Painter, icon: Icon, center: Pos2, size: f32, color: Color32) {
    match icon {
        Icon::Record => {
            painter.circle_filled(center, size * 0.5, color);
        }
        Icon::Stop => {
            let rect = Rect::from_center_size(center, Vec2::splat(size * 0.85));
            painter.rect_filled(rect, CornerRadius::same((size * 0.15) as u8), color);
        }
        Icon::Play => {
            let h = size * 0.55;
            let points = vec![
                pos2(center.x - h * 0.75, center.y - h),
                pos2(center.x + h, center.y),
                pos2(center.x - h * 0.75, center.y + h),
            ];
            painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
        }
    }
}

/// A rounded panel with an optional title and subtitle.
pub fn card<R>(ui: &mut Ui, title: &str, subtitle: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.label(RichText::new(title).font(theme::semibold(15.0)).color(TEXT));
                if !subtitle.is_empty() {
                    ui.add_space(-6.0);
                    ui.label(RichText::new(subtitle).size(12.0).color(TEXT_FAINT));
                }
                ui.add_space(4.0);
            }
            add(ui)
        })
        .inner
}

/// iOS-style on/off switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::selected(Role::Switch, ui.is_enabled(), *on, ""));
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(response.id, *on);
        let painter = ui.painter();
        let track = SURFACE_3.lerp_to_gamma(ACCENT, t);
        let radius = rect.height() / 2.0;
        painter.rect_filled(rect, CornerRadius::same(radius as u8), track);
        if response.hovered() {
            painter.rect_stroke(
                rect,
                CornerRadius::same(radius as u8),
                Stroke::new(1.0, ACCENT.gamma_multiply(0.8)),
                StrokeKind::Inside,
            );
        }
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        painter.circle_filled(pos2(x, rect.center().y), radius - 3.5, Color32::WHITE);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// A switch followed by a clickable label. Returns true if it was toggled.
pub fn toggle_row(ui: &mut Ui, on: &mut bool, label: &str, tooltip: &str) -> bool {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let switched = toggle(ui, on).changed();
        let text = ui
            .add(egui::Label::new(RichText::new(label).color(TEXT)).sense(Sense::click()))
            .on_hover_cursor(CursorIcon::PointingHand);
        let clicked = text.clicked();
        if clicked {
            *on = !*on;
        }
        if !tooltip.is_empty() {
            text.on_hover_text(tooltip);
        }
        switched || clicked
    })
    .inner
}

/// A key drawn like a physical keyboard key.
pub fn keycap(ui: &mut Ui, text: &str, highlight: bool) -> Response {
    let (border, color) = if highlight { (AMBER, AMBER) } else { (BORDER, TEXT) };
    Frame::new()
        .fill(SURFACE_2)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(theme::semibold(13.0)).color(color));
        })
        .response
}

/// Small rounded label with a colored dot, e.g. "● Recording".
pub fn pill(ui: &mut Ui, text: &str, color: Color32, dot_visible: bool) -> Response {
    // Painted directly so the dot stays left of the text in any parent layout.
    let galley = ui.painter().layout_no_wrap(text.to_string(), theme::semibold(13.0), color);
    let size = vec2(12.0 + 8.0 + 7.0 + galley.size().x + 14.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(14),
            color.gamma_multiply(0.14),
            Stroke::new(1.0, color.gamma_multiply(0.45)),
            StrokeKind::Inside,
        );
        if dot_visible {
            painter.circle_filled(pos2(rect.left() + 16.0, rect.center().y), 4.0, color);
        }
        let text_pos = pos2(rect.left() + 27.0, rect.center().y - galley.size().y / 2.0);
        painter.galley(text_pos, galley, color);
    }
    response
}

/// Big call-to-action button: colored icon badge, title and a hint line.
pub fn action_button(
    ui: &mut Ui,
    icon: Icon,
    title: &str,
    hint: &str,
    color: Color32,
    active: bool,
    width: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 64.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), title));
    if ui.is_rect_visible(rect) {
        let painter = &ui.painter_at(rect);
        let hovered = response.hovered() && ui.is_enabled();
        let pressed = response.is_pointer_button_down_on();
        let (fill, border) = if active {
            (color.gamma_multiply(0.22), color)
        } else if pressed {
            (SURFACE_3, color)
        } else if hovered {
            (SURFACE_3, color.gamma_multiply(0.7))
        } else {
            (SURFACE_2, BORDER)
        };
        painter.rect(rect, CornerRadius::same(12), fill, Stroke::new(1.0, border), StrokeKind::Inside);

        let badge = pos2(rect.left() + 34.0, rect.center().y);
        painter.circle_filled(badge, 18.0, if active { color } else { color.gamma_multiply(0.18) });
        paint_icon(painter, icon, badge, 13.0, if active { Color32::WHITE } else { color });

        let text_x = rect.left() + 64.0;
        painter.text(
            pos2(text_x, rect.center().y - 9.0),
            Align2::LEFT_CENTER,
            title,
            theme::semibold(15.0),
            TEXT,
        );
        painter.text(
            pos2(text_x, rect.center().y + 11.0),
            Align2::LEFT_CENTER,
            hint,
            egui::FontId::proportional(12.0),
            TEXT_DIM,
        );
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// A primary (accent filled) button.
pub fn primary_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).color(Color32::WHITE).font(theme::semibold(14.0)))
            .fill(ACCENT)
            .min_size(vec2(96.0, 32.0)),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
}

/// A secondary button.
pub fn secondary_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    ui.add_enabled(enabled, egui::Button::new(text).min_size(vec2(96.0, 32.0)))
        .on_hover_cursor(CursorIcon::PointingHand)
}

/// Two-option segmented control. Returns true if the selection changed.
pub fn segmented(ui: &mut Ui, first: bool, labels: [&str; 2]) -> Option<bool> {
    let mut picked = None;
    Frame::new()
        .fill(SURFACE_2)
        .corner_radius(8)
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, label) in labels.iter().enumerate() {
                    let selected = (i == 0) == first;
                    let text = if selected {
                        RichText::new(*label).color(Color32::WHITE)
                    } else {
                        RichText::new(*label).color(TEXT_DIM)
                    };
                    let button = egui::Button::new(text)
                        .fill(if selected { ACCENT } else { Color32::TRANSPARENT })
                        .stroke(Stroke::NONE)
                        .corner_radius(6)
                        .min_size(vec2(70.0, 24.0));
                    if ui.add(button).on_hover_cursor(CursorIcon::PointingHand).clicked() && !selected {
                        picked = Some(i == 0);
                    }
                }
            });
        });
    picked
}

/// Tab bar; each tab may carry a small colored count badge. Returns the newly clicked tab.
pub fn tab_bar(ui: &mut Ui, selected: usize, tabs: &[(&str, Option<(String, Color32)>)]) -> Option<usize> {
    let mut clicked = None;
    Frame::new()
        .fill(SURFACE_2)
        .corner_radius(9)
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, (label, badge)) in tabs.iter().enumerate() {
                    let is_selected = i == selected;
                    let color = if is_selected { Color32::WHITE } else { TEXT_DIM };
                    let galley = ui.painter().layout_no_wrap(label.to_string(), theme::semibold(13.5), color);
                    let badge = badge.as_ref().map(|(text, badge_color)| {
                        let galley = ui.painter().layout_no_wrap(text.clone(), theme::semibold(11.0), Color32::WHITE);
                        (galley, *badge_color)
                    });
                    let badge_width = badge.as_ref().map_or(0.0, |(g, _)| g.size().x.max(8.0) + 12.0 + 6.0);
                    let content_width = galley.size().x + badge_width;
                    let (rect, response) =
                        ui.allocate_exact_size(vec2((content_width + 28.0).max(84.0), 28.0), Sense::click());
                    let painter = ui.painter();
                    if is_selected {
                        painter.rect_filled(rect, 7, ACCENT);
                    } else if response.hovered() {
                        painter.rect_filled(rect, 7, SURFACE_3);
                    }
                    let mut x = rect.center().x - content_width / 2.0;
                    let text_height = galley.size().y;
                    let text_width = galley.size().x;
                    painter.galley(pos2(x, rect.center().y - text_height / 2.0), galley, color);
                    x += text_width + 6.0;
                    if let Some((galley, badge_color)) = badge {
                        let size = vec2(galley.size().x.max(8.0) + 12.0, 18.0);
                        let badge_rect = Rect::from_min_size(pos2(x, rect.center().y - 9.0), size);
                        painter.rect_filled(badge_rect, 9, badge_color);
                        painter.galley(badge_rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
                    }
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
    clicked.filter(|&i| i != selected)
}

/// A dimmed label for the left column of a settings grid.
pub fn field_label(ui: &mut Ui, text: &str) -> Response {
    ui.label(RichText::new(text).color(TEXT_DIM))
}
