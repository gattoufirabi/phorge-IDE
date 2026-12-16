//! Maps the configuration (theme + UI settings) onto egui's style.

use egui::{Color32, Context, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};
use phorge_config::{Color, Settings, Theme};

pub fn c32(c: Color) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

pub fn apply(ctx: &Context, theme: &Theme, settings: &Settings) {
    let u = &theme.ui;
    let mut v = if theme.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = c32(u.panel);
    v.window_fill = c32(u.panel);
    v.extreme_bg_color = c32(u.editor_background);
    v.faint_bg_color = c32(u.current_line);
    v.code_bg_color = c32(u.current_line);
    v.hyperlink_color = c32(u.accent);
    v.selection.bg_fill = c32(u.selection);
    v.selection.stroke = Stroke::new(1.0_f32, c32(u.text));
    v.error_fg_color = c32(u.error);
    v.warn_fg_color = c32(u.warning);
    v.window_stroke.color = c32(u.border);
    v.text_cursor.stroke.color = c32(u.accent);

    let radius = CornerRadius::same(settings.ui.corner_radius);
    v.window_corner_radius = radius;
    v.menu_corner_radius = radius;
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = radius;
    }
    v.widgets.noninteractive.bg_stroke.color = c32(u.border);
    v.widgets.noninteractive.fg_stroke.color = c32(u.text);
    v.widgets.inactive.fg_stroke.color = c32(u.text);
    v.widgets.hovered.bg_stroke.color = c32(u.accent);
    v.widgets.active.bg_fill = c32(u.accent);
    ctx.set_visuals(v);

    let ui_size = settings.ui.font_size;
    let mono = settings.editor.font_size;
    ctx.style_mut(|s| {
        s.text_styles = [
            (
                TextStyle::Small,
                FontId::new(ui_size * 0.8, FontFamily::Proportional),
            ),
            (
                TextStyle::Body,
                FontId::new(ui_size, FontFamily::Proportional),
            ),
            (
                TextStyle::Button,
                FontId::new(ui_size, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(ui_size * 1.4, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(mono, FontFamily::Monospace),
            ),
        ]
        .into();
    });
    ctx.set_zoom_factor(settings.ui.scale.clamp(0.5, 3.0));
}
