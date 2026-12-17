//! The start screen: shown in the editor area when no file is open.
//! Two columns, quick actions on the left and saved / recent projects
//! (with search) on the right.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke,
    TextureHandle, TextureOptions, Ui, vec2,
};

use super::PhorgeApp;
use super::projects_ui::display_name;
use crate::theme::c32;

const LOGO: &[u8] = include_bytes!("../../../../packaging/phorge.png");

/// Quick actions: command id, icon, title.
const ACTIONS: [(&str, &str, &str); 5] = [
    ("project.open", "📂", "Open folder"),
    ("file.open", "📄", "Open file"),
    ("file.new", "✚", "New file"),
    ("palette.open", "🔍", "Command palette"),
    ("settings.open", "⚙", "Settings"),
];

enum Click {
    Command(&'static str),
    Open(PathBuf),
    ToggleSaved(PathBuf),
    Forget(PathBuf),
}

/// Same colour for a name every time: an avatar tint.
fn avatar_color(name: &str) -> Color32 {
    const PALETTE: [Color32; 8] = [
        Color32::from_rgb(0x8a, 0x5c, 0xf6),
        Color32::from_rgb(0xe2, 0x55, 0x7a),
        Color32::from_rgb(0x2f, 0x9e, 0xd8),
        Color32::from_rgb(0x2e, 0xa0, 0x6f),
        Color32::from_rgb(0xe0, 0x8a, 0x2c),
        Color32::from_rgb(0x5b, 0x6b, 0xe8),
        Color32::from_rgb(0xc2, 0x4f, 0xc9),
        Color32::from_rgb(0x1f, 0xa8, 0xa0),
    ];
    let h = name.bytes().fold(2166136261u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(16777619)
    });
    PALETTE[(h % PALETTE.len() as u32) as usize]
}

/// Up to two letters: "laravel-demo" → "LD", "shop" → "SH".
fn initials(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let s: String = match words.as_slice() {
        [] => "?".into(),
        [one] => one.chars().take(2).collect(),
        [a, b, ..] => a.chars().take(1).chain(b.chars().take(1)).collect(),
    };
    s.to_uppercase()
}

/// The path with the home folder as `~`.
fn short_path(p: &Path) -> String {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    match home.as_ref().and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => p.display().to_string(),
    }
}

fn matches(p: &Path, filter: &str) -> bool {
    let f = filter.trim().to_lowercase();
    f.is_empty() || p.display().to_string().to_lowercase().contains(&f)
}

fn logo(ctx: &egui::Context) -> Option<TextureHandle> {
    let id = egui::Id::new("phorge-welcome-logo");
    if let Some(t) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return Some(t);
    }
    let icon = eframe::icon_data::from_png_bytes(LOGO).ok()?;
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    let t = ctx.load_texture(
        "phorge-logo",
        image,
        TextureOptions {
            mipmap_mode: Some(egui::TextureFilter::Linear),
            ..TextureOptions::LINEAR
        },
    );
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    Some(t)
}

impl PhorgeApp {
    pub(super) fn welcome(&mut self, ui: &mut Ui) {
        let mut click: Option<Click> = None;
        let u = self.theme.ui.clone();
        let accent = c32(u.accent);
        let muted = c32(u.text_muted);
        let text = c32(u.text);
        let card = c32(u.panel);
        let border = c32(u.border);
        let hover = ui.visuals().widgets.hovered.weak_bg_fill;

        egui::ScrollArea::vertical()
            .id_salt("welcome")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let full = ui.available_width();
                let width = full.clamp(320.0, 920.0) - 48.0;
                let two_columns = width >= 640.0;
                let top = ((ui.available_height() - 520.0) * 0.4).max(28.0);
                ui.add_space(top);
                ui.horizontal(|ui| {
                    ui.add_space(((full - width) / 2.0).max(0.0));
                    ui.vertical(|ui| {
                        ui.set_width(width);

                        // Header: logo, name, tagline, current project.
                        ui.horizontal(|ui| {
                            if let Some(t) = logo(ui.ctx()) {
                                ui.add(egui::Image::new(egui::load::SizedTexture::new(
                                    t.id(),
                                    [56.0, 56.0],
                                )));
                            }
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Phorge").size(28.0).strong().color(text));
                                    ui.label(
                                        RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                                            .size(12.0)
                                            .color(muted),
                                    );
                                });
                                ui.label(
                                    RichText::new("A fast, customizable IDE for PHP, JavaScript / TypeScript, Python, Go and more")
                                        .color(muted),
                                );
                            });
                        });
                        if let Some(p) = &self.project {
                            ui.add_space(10.0);
                            egui::Frame::new()
                                .fill(accent.gamma_multiply(0.12))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(egui::Margin::symmetric(10, 4))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("● {}  ·  no file open", p.tree.root.name))
                                            .size(12.0)
                                            .color(accent),
                                    );
                                });
                        }
                        ui.add_space(28.0);

                        let left_w = if two_columns { 260.0 } else { width };
                        let right_w = if two_columns { width - left_w - 40.0 } else { width };
                        let mut body = |ui: &mut Ui, click: &mut Option<Click>| {
                            ui.allocate_ui_with_layout(
                                vec2(left_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(left_w);
                                    section_title(ui, "START", muted);
                                    for (id, icon, title) in ACTIONS {
                                        let sc = self
                                            .keymap
                                            .shortcut_for(id)
                                            .map(ToString::to_string)
                                            .unwrap_or_default();
                                        if action_row(ui, icon, title, &sc, accent, text, muted, hover)
                                        {
                                            *click = Some(Click::Command(id));
                                        }
                                    }
                                },
                            );
                            if two_columns {
                                ui.add_space(40.0);
                            } else {
                                ui.add_space(24.0);
                            }
                            ui.allocate_ui_with_layout(
                                vec2(right_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(right_w);
                                    self.projects_column(ui, click, accent, text, muted, card, border, hover);
                                },
                            );
                        };
                        if two_columns {
                            ui.horizontal_top(|ui| body(ui, &mut click));
                        } else {
                            ui.vertical(|ui| body(ui, &mut click));
                        }

                        ui.add_space(32.0);
                        let palette = self
                            .keymap
                            .shortcut_for("palette.open")
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| "the command palette".into());
                        ui.label(
                            RichText::new(format!(
                                "Tip: press {palette} to run any command; ☆ keeps a project at the top."
                            ))
                            .size(12.0)
                            .color(muted),
                        );
                        ui.add_space(24.0);
                    });
                });
            });

        match click {
            Some(Click::Command(id)) => self.run_command(ui.ctx(), id),
            Some(Click::Open(p)) => self.request_open_project(p),
            Some(Click::ToggleSaved(p)) => self.toggle_saved_project(&p),
            Some(Click::Forget(p)) => self.forget_recent_project(&p),
            None => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn projects_column(
        &mut self,
        ui: &mut Ui,
        click: &mut Option<Click>,
        accent: Color32,
        text: Color32,
        muted: Color32,
        card: Color32,
        border: Color32,
        hover: Color32,
    ) {
        let saved: Vec<PathBuf> = self
            .projects
            .saved
            .iter()
            .filter(|p| p.is_dir())
            .cloned()
            .collect();
        let recent: Vec<PathBuf> = self
            .projects
            .recent
            .iter()
            .filter(|p| p.is_dir() && !saved.contains(p))
            .cloned()
            .collect();
        ui.horizontal(|ui| {
            section_title(ui, "PROJECTS", muted);
            if saved.len() + recent.len() > 3 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.projects.filter)
                            .hint_text("🔍 Search projects")
                            .desired_width(180.0),
                    );
                });
            }
        });
        let filter = self.projects.filter.clone();
        let current = self.project.as_ref().map(|p| p.root.clone());
        let saved: Vec<&PathBuf> = saved.iter().filter(|p| matches(p, &filter)).collect();
        let recent: Vec<&PathBuf> = recent.iter().filter(|p| matches(p, &filter)).collect();

        if saved.is_empty() && recent.is_empty() {
            egui::Frame::new()
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        if filter.trim().is_empty() {
                            ui.label(RichText::new("No projects yet").strong().color(text));
                            ui.label(
                                RichText::new(
                                    "Open a folder: it will be listed here for next time.",
                                )
                                .color(muted),
                            );
                            ui.add_space(8.0);
                            if ui.button("📂  Open folder…").clicked() {
                                *click = Some(Click::Command("project.open"));
                            }
                        } else {
                            ui.label(RichText::new("No project matches.").color(muted));
                        }
                    });
                });
            return;
        }
        egui::Frame::new()
            .fill(card)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut first = true;
                for (list, is_saved) in [(&saved, true), (&recent, false)] {
                    if list.is_empty() {
                        continue;
                    }
                    if !first {
                        ui.add_space(4.0);
                    }
                    first = false;
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(if is_saved { "Saved" } else { "Recent" })
                                .size(11.0)
                                .color(muted),
                        );
                    });
                    for p in list.iter() {
                        let is_current = current.as_ref() == Some(*p);
                        if let Some(c) =
                            project_row(ui, p, is_saved, is_current, accent, text, muted, hover)
                        {
                            *click = Some(c);
                        }
                    }
                }
            });
    }
}

fn section_title(ui: &mut Ui, title: &str, muted: Color32) {
    ui.label(RichText::new(title).size(11.0).strong().color(muted));
    ui.add_space(4.0);
}

/// A flat, full-width row: icon, title, shortcut. Returns true if clicked.
#[allow(clippy::too_many_arguments)]
fn action_row(
    ui: &mut Ui,
    icon: &str,
    title: &str,
    shortcut: &str,
    accent: Color32,
    text: Color32,
    muted: Color32,
    hover: Color32,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, CornerRadius::same(8), hover);
    }
    let icon_rect = Rect::from_center_size(rect.left_center() + vec2(20.0, 0.0), vec2(26.0, 26.0));
    p.rect_filled(
        icon_rect,
        CornerRadius::same(7),
        accent.gamma_multiply(0.16),
    );
    p.text(
        icon_rect.center(),
        Align2::CENTER_CENTER,
        icon,
        FontId::proportional(14.0),
        accent,
    );
    p.text(
        rect.left_center() + vec2(42.0, 0.0),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(14.0),
        text,
    );
    if !shortcut.is_empty() {
        p.text(
            rect.right_center() - vec2(10.0, 0.0),
            Align2::RIGHT_CENTER,
            shortcut,
            FontId::proportional(12.0),
            muted,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title));
    resp.clicked()
}

/// A project: avatar, name, path; star and remove show on hover.
#[allow(clippy::too_many_arguments)]
fn project_row(
    ui: &mut Ui,
    path: &Path,
    is_saved: bool,
    is_current: bool,
    accent: Color32,
    text: Color32,
    muted: Color32,
    hover: Color32,
) -> Option<Click> {
    let name = display_name(path);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(path.display().to_string());
    let hovered = ui.rect_contains_pointer(rect);
    let p = ui.painter().clone();
    if hovered {
        p.rect_filled(rect, CornerRadius::same(8), hover);
    }
    let avatar = Rect::from_center_size(rect.left_center() + vec2(26.0, 0.0), vec2(34.0, 34.0));
    p.rect_filled(avatar, CornerRadius::same(9), avatar_color(&name));
    p.text(
        avatar.center(),
        Align2::CENTER_CENTER,
        initials(&name),
        FontId::proportional(13.0),
        Color32::WHITE,
    );
    let x = avatar.right() + 12.0;
    let name_pos = egui::pos2(x, rect.center().y - 9.0);
    let galley = p.layout_no_wrap(name.clone(), FontId::proportional(14.5), text);
    let name_w = galley.size().x;
    p.galley(name_pos - vec2(0.0, galley.size().y / 2.0), galley, text);
    if is_current {
        p.text(
            egui::pos2(x + name_w + 8.0, name_pos.y),
            Align2::LEFT_CENTER,
            "● open",
            FontId::proportional(11.0),
            accent,
        );
    }
    // The path, cut on the left so the end (the interesting part) shows.
    let max_w = (rect.right() - x - 70.0).max(40.0);
    let mut shown = short_path(path);
    let font = FontId::proportional(12.0);
    while shown.chars().count() > 4
        && p.layout_no_wrap(shown.clone(), font.clone(), muted)
            .size()
            .x
            > max_w
    {
        let rest: String = shown.chars().skip(4).collect();
        shown = format!("…{rest}");
    }
    p.text(
        egui::pos2(x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        shown,
        font,
        muted,
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));

    // Star (always shown when saved) and remove, on top of the row. They
    // are hit areas painted by hand: `ui.put` would move the layout
    // cursor, so rows jumped when the buttons appeared on hover.
    let mut out = None;
    let btn = vec2(26.0, 26.0);
    let star_rect = Rect::from_center_size(rect.right_center() - vec2(22.0, 0.0), btn);
    let icon_button = |r: Rect, salt: &str, glyph: &str, color: Color32, tip: &str| {
        let resp = ui
            .interact(r, resp.id.with(salt), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip);
        if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(6), hover.gamma_multiply(1.6));
        }
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(15.0),
            color,
        );
        resp.clicked()
    };
    if is_saved || hovered {
        let (glyph, color, tip) = if is_saved {
            (
                "★",
                Color32::from_rgb(0xf5, 0xb8, 0x2e),
                "Remove from saved projects",
            )
        } else {
            ("☆", muted, "Save for quick access")
        };
        if icon_button(star_rect, "star", glyph, color, tip) {
            out = Some(Click::ToggleSaved(path.to_path_buf()));
        }
    }
    if !is_saved && hovered {
        let x_rect = star_rect.translate(vec2(-28.0, 0.0));
        if icon_button(x_rect, "forget", "×", muted, "Remove from recent projects") {
            out = Some(Click::Forget(path.to_path_buf()));
        }
    }
    if out.is_none() && resp.clicked() {
        out = Some(Click::Open(path.to_path_buf()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatars_and_paths() {
        assert_eq!(initials("laravel-demo"), "LD");
        assert_eq!(initials("shop"), "SH");
        assert_eq!(initials("my_cool app"), "MC");
        assert_eq!(initials("--"), "?");
        assert_eq!(avatar_color("shop"), avatar_color("shop"));
        assert!(matches(Path::new("/work/Shop"), "shop"));
        assert!(matches(Path::new("/work/shop"), "  "));
        assert!(!matches(Path::new("/work/shop"), "blog"));
    }
}
