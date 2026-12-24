//! The image viewer: a tab for image files, and the preview of SVG files.

use egui::{Color32, Rect, Sense, Ui, Vec2, pos2, vec2};
use phorge_config::Theme;

use crate::images::{Picture, Shown};
use crate::theme::c32;

/// How one image is looked at; kept per tab while the IDE runs.
#[derive(Clone, Copy, Default)]
struct View {
    /// Screen pixels per image pixel; `None`: fitted to the tab.
    zoom: Option<f32>,
    /// From the middle of the tab to the middle of the image, in points.
    offset: Vec2,
}

const MIN_ZOOM: f32 = 0.02;
const MAX_ZOOM: f32 = 64.0;

fn size_text(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// `1280 × 800   PNG   34.0 KB`
fn describe(p: &Picture) -> String {
    let mut s = format!(
        "{} × {}   {}   {}",
        p.size[0],
        p.size[1],
        p.format,
        size_text(p.bytes)
    );
    if p.frames() > 1 {
        let more = if p.cut { "first " } else { "" };
        s.push_str(&format!("   {more}{} frames", p.frames()));
    }
    s
}

/// The zoom that shows the whole image, never larger than its own size.
fn fitted(image: Vec2, room: Vec2, ppp: f32) -> f32 {
    let room = (room - Vec2::splat(24.0)).max(Vec2::splat(1.0)) * ppp;
    (room.x / image.x)
        .min(room.y / image.y)
        .clamp(MIN_ZOOM / 10.0, 1.0)
}

/// The offset after zooming by `ratio`, keeping the image still at `at`
/// (measured from the middle of the tab).
fn zoom_about(offset: Vec2, at: Vec2, ratio: f32) -> Vec2 {
    at - (at - offset) * ratio
}

pub(super) fn show(ui: &mut Ui, shown: &Shown, theme: &Theme, id: egui::Id) {
    let Some(p) = &shown.picture else {
        let room = ui.available_rect_before_wrap();
        ui.painter()
            .rect_filled(room, 0.0, c32(theme.ui.editor_background));
        ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
            ui.centered_and_justified(|ui| match &shown.error {
                Some(e) => ui.colored_label(c32(theme.ui.error), format!("Cannot show it: {e}")),
                None => ui.spinner(),
            });
        });
        return;
    };
    let ctx = ui.ctx().clone();
    let ppp = ctx.pixels_per_point();
    let mut view: View = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    // Buttons ask for a zoom about the middle.
    let mut wanted: Option<Option<f32>> = None;
    let zoom_id = id.with("shown-zoom");
    let last = ctx.data(|d| d.get_temp::<f32>(zoom_id)).unwrap_or(1.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            let actual = ui
                .selectable_label(view.zoom == Some(1.0), "100%")
                .on_hover_text("Actual size (double-click the image)");
            if actual.clicked() {
                wanted = Some(Some(1.0));
            }
            let fit = ui
                .selectable_label(view.zoom.is_none(), "Fit")
                .on_hover_text("Show the whole image (double-click the image)");
            if fit.clicked() {
                wanted = Some(None);
            }
            if ui.button("+").on_hover_text("Zoom in (wheel)").clicked() {
                wanted = Some(Some(last * 1.25));
            }
            ui.label(format!("{:.0}%", last * 100.0));
            if ui.button("−").on_hover_text("Zoom out (wheel)").clicked() {
                wanted = Some(Some(last / 1.25));
            }
            // In what is left of the row: a narrow tab cuts the text short.
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                if let Some(e) = &shown.error {
                    ui.colored_label(c32(theme.ui.error), "⚠")
                        .on_hover_text(format!("The latest version cannot be shown: {e}"));
                }
                let text = egui::RichText::new(describe(p)).weak();
                ui.add(egui::Label::new(text).truncate());
            });
        });
    });

    let (room, r) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let fit = fitted(p.points(), room.size(), ppp);
    let old = view.zoom.unwrap_or(fit);
    let mut about = Vec2::ZERO;
    if r.double_clicked() {
        wanted = Some(match view.zoom {
            None if fit < 1.0 => Some(1.0),
            None => Some(2.0),
            Some(_) => None,
        });
        about = r
            .interact_pointer_pos()
            .map_or(about, |p| p - room.center());
    }
    if let Some(at) = r.hover_pos() {
        let (scroll, pinch) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let by = pinch * (scroll * 0.004).exp();
        if (by - 1.0).abs() > 1e-4 {
            wanted = Some(Some(old * by));
            about = at - room.center();
        }
    }
    match wanted {
        Some(None) => view = View::default(),
        Some(Some(z)) => {
            let z = z.clamp(MIN_ZOOM.min(fit), MAX_ZOOM);
            view.offset = zoom_about(view.offset, about, z / old);
            view.zoom = Some(z);
        }
        None => {}
    }
    let zoom = view.zoom.unwrap_or(fit);
    let size = p.points() * zoom / ppp;
    if r.dragged() {
        view.offset += r.drag_delta();
    }
    // The image never leaves the tab, and stays in the middle if it fits.
    let slack = ((size - room.size()) / 2.0 + Vec2::splat(12.0)).max(Vec2::ZERO);
    for i in 0..2 {
        let slack = if size[i] <= room.size()[i] {
            0.0
        } else {
            slack[i]
        };
        view.offset[i] = view.offset[i].clamp(-slack, slack);
    }
    if size.x > room.width() || size.y > room.height() {
        ctx.set_cursor_icon(match (r.dragged(), r.hovered()) {
            (true, _) => egui::CursorIcon::Grabbing,
            (_, true) => egui::CursorIcon::Grab,
            _ => ctx.output(|o| o.cursor_icon),
        });
    }

    let min = room.center() + view.offset - size / 2.0;
    // On whole pixels, so that a sharp image stays sharp.
    let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
    let rect = Rect::from_min_size(min, size);
    let painter = ui.painter_at(room);
    painter.rect_filled(room, 0.0, c32(theme.ui.editor_background));
    checkerboard(&painter, rect.intersect(room), rect.min, theme.dark);
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    painter.image(p.texture(&ctx).id(), rect, uv, Color32::WHITE);
    ctx.data_mut(|d| {
        d.insert_temp(id, view);
        d.insert_temp(zoom_id, zoom);
    });
    if (zoom - last).abs() > 1e-4 {
        ctx.request_repaint();
    }
}

/// What shows through transparent parts.
fn checkerboard(painter: &egui::Painter, area: Rect, origin: egui::Pos2, dark: bool) {
    const CELL: f32 = 10.0;
    if !area.is_positive() {
        return;
    }
    let (a, b) = if dark { (0x3a, 0x46) } else { (0xff, 0xe4) };
    let painter = painter.with_clip_rect(area);
    painter.rect_filled(area, 0.0, Color32::from_gray(a));
    let cell = |v: f32, o: f32| ((v - o) / CELL).floor() as i64;
    let mut mesh = egui::Mesh::default();
    for y in cell(area.min.y, origin.y)..=cell(area.max.y, origin.y) {
        for x in cell(area.min.x, origin.x)..=cell(area.max.x, origin.x) {
            if (x + y).rem_euclid(2) == 1 {
                let min = origin + vec2(x as f32, y as f32) * CELL;
                let r = Rect::from_min_size(min, Vec2::splat(CELL));
                mesh.add_colored_rect(r, Color32::from_gray(b));
            }
        }
    }
    painter.add(mesh);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let (offset, at) = (vec2(10.0, -4.0), vec2(50.0, 20.0));
        let after = zoom_about(offset, at, 2.0);
        // The same image point, before and after.
        assert_eq!((at - offset) * 2.0, at - after);
    }

    #[test]
    fn fits_large_images_only() {
        assert_eq!(fitted(vec2(10.0, 10.0), vec2(500.0, 500.0), 1.0), 1.0);
        assert_eq!(fitted(vec2(952.0, 100.0), vec2(500.0, 500.0), 1.0), 0.5);
        assert_eq!(size_text(2048), "2.0 KB");
    }
}
