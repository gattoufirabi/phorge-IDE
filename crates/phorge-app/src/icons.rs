//! File and folder icons in the style of JetBrains IDEs, painted with
//! vector shapes (crisp at any zoom, no icon font needed).
//!
//! Folders are tinted by role: sources blue, tests green, resources amber,
//! excluded (vendor, node_modules) orange, tool folders grey. Files get a
//! badge for their type: PHP, JS, TS, React, Blade, Twig, JSON, CSS, HTML,
//! SQL, images, config, lock files…

use egui::epaint::PathStroke;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Side of an icon, in points.
pub const SIZE: f32 = 16.0;

// ----- icon packs (plugins) -----------------------------------------------

/// A file icon from a plugin: a letter badge or a PNG image.
#[derive(Debug, Clone, PartialEq)]
pub enum PackIcon {
    Badge {
        bg: Color32,
        fg: Color32,
        text: String,
    },
    Image(std::path::PathBuf),
}

/// Plugin icon rules, checked before the built-in icons (first match wins).
#[derive(Debug, Clone, Default)]
pub struct IconRules {
    pub files: Vec<(String, PackIcon)>,
    pub folders: Vec<(String, Color32)>,
}

static RULES: std::sync::RwLock<Option<IconRules>> = std::sync::RwLock::new(None);

type TextureCache = std::collections::HashMap<std::path::PathBuf, Option<egui::TextureHandle>>;
static TEXTURES: std::sync::Mutex<Option<TextureCache>> = std::sync::Mutex::new(None);

/// Installs the rules of the chosen icon pack and plugin languages.
pub fn set_rules(rules: IconRules) {
    if let Ok(mut r) = RULES.write() {
        *r = (!rules.files.is_empty() || !rules.folders.is_empty()).then_some(rules);
    }
    if let Ok(mut t) = TEXTURES.lock() {
        *t = None;
    }
}

fn rule_for_file(name: &str) -> Option<PackIcon> {
    let r = RULES.read().ok()?;
    r.as_ref()?
        .files
        .iter()
        .find(|(pat, _)| phorge_config::glob_match(pat, name))
        .map(|(_, i)| i.clone())
}

fn rule_for_folder(name: &str) -> Option<Color32> {
    let r = RULES.read().ok()?;
    r.as_ref()?
        .folders
        .iter()
        .find(|(pat, _)| phorge_config::glob_match(pat, name))
        .map(|(_, c)| *c)
}

fn texture(p: &Painter, path: &std::path::Path) -> Option<egui::TextureHandle> {
    let mut cache = TEXTURES.lock().ok()?;
    let cache = cache.get_or_insert_with(Default::default);
    cache
        .entry(path.to_path_buf())
        .or_insert_with(|| {
            let bytes = std::fs::read(path).ok()?;
            let icon = eframe::icon_data::from_png_bytes(&bytes).ok()?;
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            );
            Some(p.ctx().load_texture(
                format!("icon:{}", path.display()),
                img,
                egui::TextureOptions {
                    mipmap_mode: Some(egui::TextureFilter::Linear),
                    ..egui::TextureOptions::LINEAR
                },
            ))
        })
        .clone()
}

fn pack_icon(p: &Painter, r: Rect, icon: &PackIcon) {
    match icon {
        PackIcon::Badge { bg, fg, text } => badge(p, r, *bg, *fg, text),
        PackIcon::Image(path) => match texture(p, path) {
            Some(t) => {
                p.image(
                    t.id(),
                    r.shrink(0.5),
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => paper(p, r, rgb(0x8c, 0x90, 0x96), false),
        },
    }
}

/// The role of a folder, from its name.
fn folder_color(name: &str) -> Color32 {
    match name {
        "src" | "app" | "lib" | "components" | "pages" | "routes" | "Http" | "Models"
        | "Controllers" => rgb(0x4e, 0x8f, 0xd9),
        "tests" | "test" | "spec" | "__tests__" | "e2e" => rgb(0x5f, 0xaf, 0x5f),
        "resources" | "public" | "assets" | "static" | "views" | "templates" | "lang"
        | "translations" | "styles" => rgb(0xc7, 0x9a, 0x4b),
        "vendor" | "node_modules" | "dist" | "build" | "var" | "storage" | "cache" | ".next"
        | "coverage" | ".venv" | "venv" | "__pycache__" | ".pytest_cache" | ".mypy_cache"
        | ".ruff_cache" => rgb(0xc2, 0x76, 0x3e),
        "config" | "database" | "migrations" | "bootstrap" | "bin" => rgb(0x9a, 0x86, 0xc9),
        n if n.starts_with('.') => rgb(0x6f, 0x73, 0x7a),
        _ => rgb(0x8c, 0x9b, 0xb0),
    }
}

/// A folder (`open`: drawn with its front flap lifted).
pub fn folder(p: &Painter, r: Rect, name: &str, open: bool) {
    let c = rule_for_folder(name).unwrap_or_else(|| folder_color(name));
    let o = r.min;
    // Tab.
    p.rect_filled(
        Rect::from_min_max(o + vec2(1.5, 2.5), o + vec2(7.0, 5.0)),
        1.0,
        c,
    );
    // Back.
    let back = Rect::from_min_max(o + vec2(1.5, 4.0), o + vec2(14.5, 13.5));
    p.rect_filled(back, 1.5, c.gamma_multiply(if open { 0.65 } else { 1.0 }));
    if open {
        // Front flap, slanted.
        let pts = vec![
            o + vec2(3.5, 7.0),
            o + vec2(15.5, 7.0),
            o + vec2(13.5, 13.5),
            o + vec2(1.5, 13.5),
        ];
        p.add(Shape::convex_polygon(pts, c, Stroke::NONE));
    }
}

/// The project root: a folder with a small dot.
pub fn project_root(p: &Painter, r: Rect) {
    folder(p, r, "src", false);
    p.circle_filled(
        r.min + vec2(11.5, 10.0),
        2.0,
        Color32::WHITE.gamma_multiply(0.9),
    );
}

fn badge(p: &Painter, r: Rect, bg: Color32, fg: Color32, text: &str) {
    let b = Rect::from_center_size(r.center(), vec2(14.0, 12.0));
    p.rect_filled(b, 2.5, bg);
    let size = if text.chars().count() > 1 { 7.5 } else { 9.5 };
    p.text(
        b.center() + vec2(0.0, 0.5),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(size),
        fg,
    );
}

fn glyph(p: &Painter, r: Rect, color: Color32, text: &str, size: f32) {
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::monospace(size),
        color,
    );
}

/// A sheet of paper with a folded corner and text lines.
fn paper(p: &Painter, r: Rect, color: Color32, lines: bool) {
    let o = r.min;
    let s = Stroke::new(1.1_f32, color);
    let pts = vec![
        o + vec2(3.5, 1.5),
        o + vec2(9.5, 1.5),
        o + vec2(12.5, 4.5),
        o + vec2(12.5, 14.5),
        o + vec2(3.5, 14.5),
    ];
    p.add(Shape::closed_line(pts, s));
    p.add(Shape::line(
        vec![o + vec2(9.5, 1.5), o + vec2(9.5, 4.5), o + vec2(12.5, 4.5)],
        s,
    ));
    if lines {
        for y in [7.5, 9.5, 11.5] {
            p.line_segment(
                [o + vec2(5.5, y), o + vec2(10.5, y)],
                Stroke::new(1.0_f32, color.gamma_multiply(0.8)),
            );
        }
    }
}

fn ellipse_points(c: Pos2, radius: Vec2, angle: f32) -> Vec<Pos2> {
    let (sin, cos) = angle.sin_cos();
    (0..28)
        .map(|i| {
            let t = i as f32 / 28.0 * std::f32::consts::TAU;
            let (x, y) = (radius.x * t.cos(), radius.y * t.sin());
            c + vec2(x * cos - y * sin, x * sin + y * cos)
        })
        .collect()
}

fn react(p: &Painter, r: Rect) {
    let c = r.center();
    let col = rgb(0x61, 0xda, 0xfb);
    for a in [0.0_f32, 60.0, 120.0] {
        let pts = ellipse_points(c, vec2(7.0, 2.6), a.to_radians());
        p.add(Shape::closed_line(pts, PathStroke::new(1.0_f32, col)));
    }
    p.circle_filled(c, 1.6, col);
}

fn database(p: &Painter, r: Rect) {
    let col = rgb(0x4e, 0x9a, 0xd9);
    let c = r.center();
    let s = Stroke::new(1.2_f32, col);
    let top = ellipse_points(c - vec2(0.0, 4.5), vec2(5.5, 2.0), 0.0);
    p.add(Shape::closed_line(top, s));
    p.line_segment([c + vec2(-5.5, -4.5), c + vec2(-5.5, 4.5)], s);
    p.line_segment([c + vec2(5.5, -4.5), c + vec2(5.5, 4.5)], s);
    let bottom: Vec<Pos2> = ellipse_points(c + vec2(0.0, 4.5), vec2(5.5, 2.0), 0.0)
        .into_iter()
        .filter(|q| q.y >= c.y + 4.4)
        .collect();
    p.add(Shape::line(bottom, s));
}

fn image(p: &Painter, r: Rect) {
    let col = rgb(0x5f, 0xaf, 0x8f);
    let b = Rect::from_center_size(r.center(), vec2(13.0, 11.0));
    p.rect_stroke(b, 1.5, Stroke::new(1.1_f32, col), egui::StrokeKind::Inside);
    let pts = vec![
        b.left_bottom() + vec2(1.5, -1.5),
        b.left_bottom() + vec2(5.0, -6.0),
        b.left_bottom() + vec2(8.0, -3.0),
        b.right_bottom() + vec2(-1.5, -1.5),
    ];
    p.add(Shape::convex_polygon(pts, col, Stroke::NONE));
    p.circle_filled(b.right_top() + vec2(-3.5, 3.0), 1.3, col);
}

fn lock(p: &Painter, r: Rect) {
    let col = rgb(0x9a, 0x9d, 0xa3);
    let c = r.center();
    p.rect_filled(
        Rect::from_center_size(c + vec2(0.0, 2.5), vec2(10.0, 7.0)),
        1.5,
        col,
    );
    let arc: Vec<Pos2> = (0..=12)
        .map(|i| {
            let t = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
            c + vec2(3.0 * t.cos(), -1.0 + 3.5 * t.sin())
        })
        .collect();
    p.add(Shape::line(arc, Stroke::new(1.4_f32, col)));
}

/// The icon of a file, from its name.
pub fn file(p: &Painter, r: Rect, name: &str) {
    if let Some(icon) = rule_for_file(name) {
        return pack_icon(p, r, &icon);
    }
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    let white = Color32::WHITE;
    let dark = rgb(0x1e, 0x1f, 0x22);
    // Well-known files first.
    match lower.as_str() {
        "composer.json" => return badge(p, r, rgb(0x88, 0x6b, 0x4c), white, "C"),
        "package.json" => return badge(p, r, rgb(0xcb, 0x38, 0x37), white, "N"),
        "artisan" => return badge(p, r, rgb(0xf0, 0x53, 0x40), white, "A"),
        "dockerfile"
        | "docker-compose.yml"
        | "docker-compose.yaml"
        | "compose.yaml"
        | "compose.yml" => {
            return badge(p, r, rgb(0x23, 0x96, 0xed), white, "D");
        }
        ".gitignore" | ".gitattributes" | ".gitmodules" => {
            return badge(p, r, rgb(0xe8, 0x6a, 0x3a), white, "G");
        }
        "phpunit.xml" | "phpunit.xml.dist" => {
            return badge(p, r, rgb(0x3c, 0x9c, 0x5a), white, "U");
        }
        "readme.md" => return badge(p, r, rgb(0x55, 0x8c, 0xcf), white, "i"),
        "tsconfig.json" | "jsconfig.json" => {
            return badge(p, r, rgb(0x31, 0x78, 0xc6), white, "{}");
        }
        "requirements.txt" | "pyproject.toml" | "setup.py" | "setup.cfg" | "pipfile" => {
            return badge(p, r, rgb(0x37, 0x76, 0xab), white, "Py");
        }
        "go.mod" | "go.work" => return badge(p, r, rgb(0x00, 0x7d, 0x9c), white, "M"),
        "go.sum" | "go.work.sum" => return lock(p, r),
        _ => {}
    }
    if lower.ends_with(".blade.php") {
        return badge(p, r, rgb(0xf0, 0x53, 0x40), white, "B");
    }
    if lower.starts_with(".env") {
        return glyph(p, r, rgb(0xd8, 0xb4, 0x4c), "≡", 13.0);
    }
    if lower.ends_with(".lock") || lower == "package-lock.json" || lower == "pnpm-lock.yaml" {
        return lock(p, r);
    }
    match ext {
        "php" | "phtml" | "inc" => badge(p, r, rgb(0x7f, 0x7b, 0xd8), white, "P"),
        "js" | "mjs" | "cjs" => badge(p, r, rgb(0xf1, 0xdc, 0x50), dark, "JS"),
        "ts" | "mts" | "cts" => badge(p, r, rgb(0x31, 0x78, 0xc6), white, "TS"),
        "jsx" | "tsx" => react(p, r),
        "vue" => badge(p, r, rgb(0x41, 0xb8, 0x83), white, "V"),
        "go" => badge(p, r, rgb(0x00, 0xad, 0xd8), white, "Go"),
        "py" | "pyi" | "pyw" => python(p, r),
        "ipynb" => badge(p, r, rgb(0xf3, 0x76, 0x26), white, "Nb"),
        "twig" => badge(p, r, rgb(0x8b, 0xc3, 0x4a), dark, "T"),
        "json" | "jsonc" => glyph(p, r, rgb(0xe0, 0xa0, 0x4c), "{}", 11.0),
        "css" => glyph(p, r, rgb(0x4e, 0x9a, 0xd9), "#", 13.0),
        "scss" | "sass" | "less" => glyph(p, r, rgb(0xcd, 0x67, 0x99), "#", 13.0),
        "html" | "htm" | "xml" => glyph(p, r, rgb(0xe4, 0x6b, 0x3a), "<>", 10.5),
        "sql" | "sqlite" | "db" => database(p, r),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "svg" | "bmp" => image(p, r),
        "yml" | "yaml" | "neon" | "ini" | "conf" | "dist" | "properties" | "cfg" => {
            glyph(p, r, rgb(0xa6, 0x8a, 0xd8), "≡", 13.0)
        }
        "md" | "markdown" => badge(p, r, rgb(0x6f, 0x73, 0x7a), white, "M"),
        "ps1" | "psm1" | "psd1" => badge(p, r, rgb(0x01, 0x24, 0x56), white, "PS"),
        "toml" => badge(p, r, rgb(0x9c, 0x41, 0x21), white, "T"),
        "sh" | "bash" | "zsh" | "bat" | "cmd" => glyph(p, r, rgb(0x8c, 0xbf, 0x6a), ">_", 9.5),
        "txt" | "log" => paper(p, r, rgb(0x9a, 0x9d, 0xa3), true),
        _ => paper(p, r, rgb(0x8c, 0x90, 0x96), false),
    }
}

/// Python: the blue and yellow halves of the logo, as two rounded squares.
fn python(p: &Painter, r: Rect) {
    let c = r.center();
    let blue = rgb(0x37, 0x76, 0xab);
    let yellow = rgb(0xff, 0xd4, 0x3b);
    p.rect_filled(
        Rect::from_min_size(c + vec2(-6.5, -6.5), vec2(8.0, 8.0)),
        2.5,
        blue,
    );
    p.rect_filled(
        Rect::from_min_size(c + vec2(-1.5, -1.5), vec2(8.0, 8.0)),
        2.5,
        yellow,
    );
    p.circle_filled(c + vec2(-4.0, -4.0), 1.0, Color32::WHITE);
    p.circle_filled(c + vec2(4.0, 4.0), 1.0, Color32::WHITE);
}

/// A small chevron pointing right (closed) or down (open).
pub fn chevron(p: &Painter, r: Rect, open: bool, color: Color32) {
    let c = r.center();
    let pts = if open {
        vec![
            c + vec2(-3.5, -1.5),
            c + vec2(0.0, 2.0),
            c + vec2(3.5, -1.5),
        ]
    } else {
        vec![
            c + vec2(-1.5, -3.5),
            c + vec2(2.0, 0.0),
            c + vec2(-1.5, 3.5),
        ]
    };
    p.add(Shape::line(pts, Stroke::new(1.3_f32, color)));
}

/// The rect for an icon at the start of `row`.
pub fn slot(row: Rect, x: f32) -> Rect {
    Rect::from_min_size(pos2(x, row.center().y - SIZE / 2.0), vec2(SIZE, SIZE))
}
