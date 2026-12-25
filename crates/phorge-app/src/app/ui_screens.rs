//! Visual UI test: drives the IDE headlessly like a user (clicking widgets
//! by their accessible label, typing), and saves screenshots rendered by a
//! small software rasterizer, for checking layouts by eye.
//!
//! `PHORGE_CONFIG_DIR=<tmp> cargo test -p phorge ui_screens -- --ignored --nocapture`
//! writes `<tmp>/shots/*.png` and prints every step that could not find
//! the widget it wanted.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::epaint::{ClippedPrimitive, Primitive};
use egui::{Color32, Context, Event, Pos2, RawInput, Rect, TextureId, vec2};

use super::{MdView, PhorgeApp};

const W: usize = 1280;
const H: usize = 800;

struct Canvas {
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new() -> Self {
        Self {
            px: vec![[0.0, 0.0, 0.0, 1.0]; W * H],
        }
    }

    fn draw(
        &mut self,
        prims: &[ClippedPrimitive],
        textures: &HashMap<TextureId, (usize, usize, Vec<Color32>)>,
    ) {
        for p in prims {
            let Primitive::Mesh(mesh) = &p.primitive else {
                continue;
            };
            let tex = textures.get(&mesh.texture_id);
            let clip = p
                .clip_rect
                .intersect(Rect::from_min_size(Pos2::ZERO, vec2(W as f32, H as f32)));
            if clip.width() <= 0.0 || clip.height() <= 0.0 {
                continue;
            }
            for tri in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| &mesh.vertices[i as usize]);
                let area = (b.pos.x - a.pos.x) * (c.pos.y - a.pos.y)
                    - (b.pos.y - a.pos.y) * (c.pos.x - a.pos.x);
                if area.abs() < 1e-6 {
                    continue;
                }
                let x0 = a
                    .pos
                    .x
                    .min(b.pos.x)
                    .min(c.pos.x)
                    .max(clip.min.x)
                    .floor()
                    .max(0.0) as usize;
                let x1 = a
                    .pos
                    .x
                    .max(b.pos.x)
                    .max(c.pos.x)
                    .min(clip.max.x)
                    .ceil()
                    .min(W as f32) as usize;
                let y0 = a
                    .pos
                    .y
                    .min(b.pos.y)
                    .min(c.pos.y)
                    .max(clip.min.y)
                    .floor()
                    .max(0.0) as usize;
                let y1 = a
                    .pos
                    .y
                    .max(b.pos.y)
                    .max(c.pos.y)
                    .min(clip.max.y)
                    .ceil()
                    .min(H as f32) as usize;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                        let w0 = ((b.pos.x - px) * (c.pos.y - py)
                            - (b.pos.y - py) * (c.pos.x - px))
                            / area;
                        let w1 = ((c.pos.x - px) * (a.pos.y - py)
                            - (c.pos.y - py) * (a.pos.x - px))
                            / area;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let col = |f: fn(Color32) -> u8| {
                            (w0 * f32::from(f(a.color))
                                + w1 * f32::from(f(b.color))
                                + w2 * f32::from(f(c.color)))
                                / 255.0
                        };
                        let mut src = [
                            col(|c| c.r()),
                            col(|c| c.g()),
                            col(|c| c.b()),
                            col(|c| c.a()),
                        ];
                        if let Some((tw, th, data)) = tex {
                            let u = w0 * a.uv.x + w1 * b.uv.x + w2 * c.uv.x;
                            let v = w0 * a.uv.y + w1 * b.uv.y + w2 * c.uv.y;
                            let tx = ((u * *tw as f32) as usize).min(tw - 1);
                            let ty = ((v * *th as f32) as usize).min(th - 1);
                            let t = data[ty * tw + tx];
                            let tc = [t.r(), t.g(), t.b(), t.a()].map(|v| f32::from(v) / 255.0);
                            for i in 0..4 {
                                src[i] *= tc[i];
                            }
                        }
                        // Premultiplied alpha, as egui paints.
                        let d = &mut self.px[y * W + x];
                        for i in 0..4 {
                            d[i] = src[i] + d[i] * (1.0 - src[3]);
                        }
                    }
                }
            }
        }
    }

    fn save(&self, path: &Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), W as u32, H as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        let data: Vec<u8> = self
            .px
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]].map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8))
            .collect();
        w.write_image_data(&data).unwrap();
    }
}

struct Ui {
    app: PhorgeApp,
    ctx: Context,
    frame: eframe::Frame,
    time: f64,
    textures: HashMap<TextureId, (usize, usize, Vec<Color32>)>,
    last: Vec<ClippedPrimitive>,
    /// Accessible widgets of the last frame: label -> bounds.
    widgets: Vec<(String, Rect)>,
    shots: PathBuf,
    problems: Vec<String>,
    pointer: Pos2,
    /// The links opened in the browser.
    opened: Vec<String>,
}

impl Ui {
    fn new(app: PhorgeApp, ctx: Context, shots: PathBuf) -> Self {
        Self {
            app,
            ctx,
            frame: eframe::Frame::_new_kittest(),
            time: 0.0,
            textures: HashMap::new(),
            last: Vec::new(),
            widgets: Vec::new(),
            shots,
            problems: Vec::new(),
            pointer: Pos2::ZERO,
            opened: Vec::new(),
        }
    }

    fn run(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 30.0;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(W as f32, H as f32))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let frame = &mut self.frame;
        let out = self
            .ctx
            .run(input, |ctx| eframe::App::update(app, ctx, frame));
        for (id, delta) in &out.textures_delta.set {
            let egui::ImageData::Color(img) = &delta.image;
            let [w, h] = img.size;
            match delta.pos {
                None => {
                    self.textures.insert(*id, (w, h, img.pixels.clone()));
                }
                Some([x, y]) => {
                    if let Some((tw, _, data)) = self.textures.get_mut(id) {
                        for row in 0..h {
                            for col in 0..w {
                                data[(y + row) * *tw + x + col] = img.pixels[row * w + col];
                            }
                        }
                    }
                }
            }
        }
        for c in &out.platform_output.commands {
            if let egui::OutputCommand::OpenUrl(u) = c {
                self.opened.push(u.url.clone());
            }
        }
        self.last = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        for id in &out.textures_delta.free {
            self.textures.remove(id);
        }
        if let Some(update) = out.platform_output.accesskit_update {
            self.widgets = update
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    let label = n.label().or_else(|| n.value())?.trim().to_owned();
                    let b = n.bounds()?;
                    (!label.is_empty()).then(|| {
                        (
                            label,
                            Rect::from_min_max(
                                Pos2::new(b.x0 as f32, b.y0 as f32),
                                Pos2::new(b.x1 as f32, b.y1 as f32),
                            ),
                        )
                    })
                })
                .collect();
        }
        std::thread::sleep(Duration::from_millis(3));
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.run(Vec::new());
        }
    }

    fn settle(&mut self, secs: f64) {
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < secs {
            self.frames(2);
        }
    }

    fn find(&self, label: &str) -> Option<Rect> {
        let on_screen = |r: &Rect| {
            r.width() > 0.0 && r.height() > 0.0 && r.min.x < W as f32 && r.min.y < H as f32
        };
        let exact = self
            .widgets
            .iter()
            .rev()
            .find(|(l, r)| l == label && on_screen(r));
        exact
            .or_else(|| {
                self.widgets
                    .iter()
                    .rev()
                    .find(|(l, r)| l.contains(label) && on_screen(r))
            })
            .map(|(_, r)| *r)
    }

    /// Clicks the widget labelled `label`; false (and noted) when missing.
    fn click(&mut self, label: &str) -> bool {
        self.frames(2);
        let Some(r) = self.find(label) else {
            let mut near: Vec<&str> = self.widgets.iter().map(|(l, _)| l.as_str()).collect();
            near.sort_unstable();
            near.dedup();
            self.problems.push(format!(
                "no widget labelled {label:?} (visible: {})",
                near.iter()
                    .take(60)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" | ")
            ));
            return false;
        };
        let p = r.center();
        self.pointer = p;
        let btn = |pressed| Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.run(vec![Event::PointerMoved(p)]);
        self.run(vec![btn(true)]);
        self.run(vec![btn(false)]);
        self.frames(3);
        true
    }

    /// The project tree row labelled `label` (not a tab of the same name).
    fn tree_row(&self, label: &str) -> Option<Rect> {
        self.widgets
            .iter()
            .rev()
            .find(|(l, r)| l == label && r.min.x < 320.0 && r.width() > 0.0)
            .map(|(_, r)| *r)
    }

    /// Drags one project tree row onto another.
    fn drag_row(&mut self, from: &str, to: &str) {
        self.frames(2);
        let (Some(a), Some(b)) = (self.tree_row(from), self.tree_row(to)) else {
            self.problems
                .push(format!("cannot drag tree row {from:?} onto {to:?}"));
            return;
        };
        let btn = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let (p, q) = (a.center(), b.center());
        self.run(vec![Event::PointerMoved(p)]);
        self.run(vec![btn(p, true)]);
        for t in 1..=8 {
            self.run(vec![Event::PointerMoved(p + (q - p) * (t as f32 / 8.0))]);
        }
        self.run(vec![btn(q, false)]);
        self.frames(3);
    }

    /// Right-clicks the project tree row labelled `label` (its context menu).
    fn right_click(&mut self, label: &str) -> bool {
        self.frames(2);
        let tree_row = self.tree_row(label);
        let Some(r) = tree_row else {
            self.problems
                .push(format!("no widget labelled {label:?} to right-click"));
            return false;
        };
        let p = r.center();
        self.pointer = p;
        let btn = |pressed| Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        };
        self.run(vec![Event::PointerMoved(p)]);
        self.run(vec![btn(true)]);
        self.run(vec![btn(false)]);
        self.frames(3);
        true
    }

    fn click_at(&mut self, p: Pos2) {
        let btn = |pressed| Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.run(vec![Event::PointerMoved(p)]);
        self.run(vec![btn(true)]);
        self.run(vec![btn(false)]);
        self.frames(2);
    }

    fn check(&mut self, ok: bool, what: &str) {
        if !ok {
            self.problems.push(format!("check failed: {what}"));
        }
    }

    fn key(&mut self, key: egui::Key) {
        let ev = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        self.run(vec![ev(true), ev(false)]);
        self.frames(2);
    }

    fn type_text(&mut self, text: &str) {
        self.run(vec![Event::Text(text.to_owned())]);
        self.frames(2);
    }

    fn shot(&mut self, name: &str) {
        self.frames(2);
        let mut c = Canvas::new();
        c.draw(&self.last, &self.textures);
        c.save(&self.shots.join(format!("{name}.png")));
        println!("shot {name}");
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
#[ignore = "renders the UI; run with PHORGE_CONFIG_DIR set"]
fn ui_screens() {
    let cfg = PathBuf::from(std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR"));
    let shots = cfg.join("shots");
    let _ = std::fs::remove_dir_all(&shots);
    std::fs::create_dir_all(&shots).unwrap();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let work = cfg.join("screens");
    let _ = std::fs::remove_dir_all(&work);
    for d in ["laravel-demo", "next-demo", "demo-project"] {
        copy_dir(&examples.join(d), &work.join(d));
    }

    let ctx = Context::default();
    ctx.enable_accesskit();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let app = PhorgeApp::new(&cc, None);
    // Community plugins the test installs persist in its config: remove
    // them so each run installs them afresh.
    let _ = std::fs::remove_dir_all(app.store.history_dir());
    let plugins = app.store.plugins_dir();
    let stale = ["vivid-icons", "ruby-rails"]
        .iter()
        .filter(|k| std::fs::remove_dir_all(plugins.join(k)).is_ok())
        .count();
    let app = if stale > 0 {
        PhorgeApp::new(&cc, None)
    } else {
        app
    };
    let mut ui = Ui::new(app, ctx, shots);
    ui.frames(5);
    ui.shot("01-welcome");

    let laravel = work.join("laravel-demo");
    ui.app.open_project(laravel.clone());
    ui.settle(3.0);
    let controller = laravel.join("app/Http/Controllers/PostController.php");
    let file = if controller.is_file() {
        controller
    } else {
        laravel.join("routes/web.php")
    };
    ui.app.open_file(&file);
    ui.settle(8.0);
    ui.shot("02-laravel-file");

    // Status-bar version switcher and its menu.
    if ui.click("PHP 8") {
        ui.shot("03-php-version-menu");
        let marked = ui.widgets.iter().any(|(l, _)| l.starts_with('✔'));
        ui.check(marked, "the version menu marks the PHP in use");
        if ui.click("Install another PHP version") {
            ui.settle(6.0);
            ui.shot("04-install-php");
            ui.click("Drivers & packages");
            ui.settle(4.0);
            ui.shot("05-php-drivers");
            for tool in ["Python", "Node", "Go"] {
                ui.click(tool);
                ui.settle(4.0);
                ui.shot(&format!("06-drivers-{}", tool.to_lowercase()));
            }
            ui.click("Versions");
            ui.settle(5.0);
            ui.shot("07-versions-go");
            ui.key(egui::Key::Escape);
            ui.app.installer.open = false;
            ui.frames(3);
        }
    }

    // The menu bar on top (no ☰ by default), File menu open.
    ui.check(
        ui.find("☰").is_none(),
        "no ☰ button when the menu bar is shown",
    );
    let bar = ["File", "Edit", "View", "Navigate", "Run", "Git"]
        .iter()
        .all(|m| ui.find(m).is_some_and(|r| r.min.y < 30.0));
    ui.check(bar, "the menu bar is fixed at the top");
    if ui.click("File") {
        ui.shot("08-main-menu");
        ui.key(egui::Key::Escape);
    }

    // Completion as you type: click at the end of the last line first.
    ui.click_at(Pos2::new(700.0, 285.0));
    // One event per key, as a keyboard sends them.
    for c in ["\n", "R", "o", "u"] {
        ui.type_text(c);
    }
    ui.settle(1.0);
    let popup = ui
        .widgets
        .iter()
        .any(|(l, _)| l == "Route" || l.starts_with("Route "));
    ui.check(popup, "typing `Rou` offers `Route` in the completion popup");
    ui.settle(3.0);
    ui.shot("09-completion");
    ui.key(egui::Key::Escape);

    // Framework panel: routes and export.
    ui.app.run_command(&ui.ctx.clone(), "view.framework");
    ui.settle(6.0);
    ui.click("Routes");
    ui.settle(6.0);
    ui.shot("10-routes");
    if ui.click("Export ▾") {
        ui.shot("11-export-menu");
        ui.key(egui::Key::Escape);
    }

    for (tab, cmd) in [
        ("12-terminal", "view.terminal"),
        ("13-git", "view.git"),
        ("14-database", "view.database"),
    ] {
        ui.app.run_command(&ui.ctx.clone(), cmd);
        ui.settle(3.0);
        ui.shot(tab);
    }

    ui.app.run_command(&ui.ctx.clone(), "settings.open");
    ui.settle(2.0);
    ui.shot("15-settings");
    ui.key(egui::Key::Escape);
    ui.frames(2);
    ui.check(!ui.app.settings_open, "Esc closes Settings");
    ui.app.run_command(&ui.ctx.clone(), "plugins.manage");
    ui.settle(2.0);
    ui.shot("16-plugins");
    ui.key(egui::Key::Escape);
    ui.frames(2);
    ui.check(!ui.app.plugin_mgr.open, "Esc closes Plugins");

    // A light theme, the Next.js project.
    ui.app.settings.theme = "Phorge Light".into();
    let ctx = ui.ctx.clone();
    ui.app.settings_changed(&ctx);
    ui.app.open_project(work.join("next-demo"));
    ui.settle(3.0);
    let page = work.join("next-demo/src/app/page.tsx");
    if page.is_file() {
        ui.app.open_file(&page);
    }
    ui.settle(8.0);
    ui.shot("17-next-light");
    // Unsaved tabs stay (web.php was edited above); clean ones go.
    let old_clean =
        ui.app.docs.iter().any(|d| {
            !d.doc.is_dirty() && d.doc.path.as_ref().is_some_and(|p| p.starts_with(&laravel))
        });
    let kept_dirty =
        ui.app.docs.iter().any(|d| {
            d.doc.is_dirty() && d.doc.path.as_ref().is_some_and(|p| p.starts_with(&laravel))
        });
    ui.check(
        !old_clean && kept_dirty,
        "switching project closes the old project's saved tabs and keeps unsaved ones",
    );
    if ui.click("Node ") {
        ui.shot("18-node-menu");
        ui.key(egui::Key::Escape);
    }
    ui.app.run_command(&ui.ctx.clone(), "palette.open");
    ui.frames(3);
    ui.type_text("export");
    ui.settle(1.0);
    ui.shot("19-palette");
    ui.key(egui::Key::Escape);

    // Docker: the demo project's Dockerfile and compose.yaml.
    ui.app.settings.theme = "Phorge Dark".into();
    let ctx = ui.ctx.clone();
    ui.app.settings_changed(&ctx);
    let demo = work.join("demo-project");
    ui.app.open_project(demo.clone());
    ui.settle(2.0);
    ui.app.open_file(&demo.join("Dockerfile"));
    ui.app.run_command(&ui.ctx.clone(), "view.docker");
    ui.settle(6.0);
    let svc = ["app", "web", "db"]
        .iter()
        .all(|s| ui.widgets.iter().any(|(l, _)| l == s));
    ui.check(
        svc,
        "the Docker panel lists the compose services app, web and db",
    );
    ui.shot("20-docker");
    ui.app.open_file(&demo.join("compose.yaml"));
    ui.settle(2.0);
    ui.shot("21-compose-yaml");

    // Opening another project asks: this window or a new one.
    ui.app.request_open_project(laravel.clone());
    ui.settle(1.0);
    let asked = ui.find("New window").is_some() && ui.find("This window").is_some();
    ui.check(
        asked,
        "opening a second project asks this window / new window",
    );
    ui.shot("22-open-where");
    ui.click("New window");
    ui.settle(0.5);
    let spawned = ui
        .app
        .projects
        .spawned
        .iter()
        .any(|p| p.ends_with("laravel-demo"));
    let kept = ui
        .app
        .project
        .as_ref()
        .is_some_and(|p| p.root.ends_with("demo-project"));
    ui.check(
        spawned && kept,
        "New window starts another Phorge and keeps this project",
    );
    ui.app.request_open_project(laravel.clone());
    ui.settle(1.0);
    ui.click("This window");
    ui.settle(1.0);
    let switched = ui
        .app
        .project
        .as_ref()
        .is_some_and(|p| p.root.ends_with("laravel-demo"));
    ui.check(switched, "This window switches the project");

    // Saved and recent projects on the welcome screen.
    // Saved projects persist in the test config: save it only when needed.
    let demo_root = std::fs::canonicalize(&demo).map(super::strip_unc).unwrap();
    if !ui.app.is_saved_project(&demo_root) {
        ui.app.toggle_saved_project(&demo_root);
    }
    ui.app.run_command(&ui.ctx.clone(), "project.close");
    ui.settle(1.0);
    let listed = ui.find("Saved projects").is_some()
        && ui.find("Recent projects").is_some()
        && ui.find("demo-project").is_some()
        && ui.find("laravel-demo").is_some();
    ui.check(listed, "the welcome screen lists saved and recent projects");
    ui.shot("23-welcome-projects");
    ui.click("demo-project");
    ui.settle(1.0);
    let reopened = ui
        .app
        .project
        .as_ref()
        .is_some_and(|p| p.root.ends_with("demo-project"));
    ui.check(
        reopened,
        "a saved project opens with one click when none is open",
    );

    // The start screen, with projects, in a dark and a light theme.
    for i in (0..ui.app.docs.len()).rev() {
        ui.app.close_tab(i, true);
    }
    ui.settle(1.0);
    let start = [
        "Open folder",
        "Command palette",
        "PROJECTS",
        "laravel-demo",
        "demo-project",
    ]
    .iter()
    .all(|l| ui.find(l).is_some());
    ui.check(start, "the start screen shows actions and projects");
    ui.shot("24-start-dark");
    // Hovering a project row must not move any row (no jumping / flicker).
    let names = ["demo-project", "laravel-demo", "next-demo"];
    let before: Vec<Option<Rect>> = names.iter().map(|n| ui.find(n)).collect();
    let mut stable = before.iter().all(Option::is_some);
    for r in before.iter().flatten() {
        ui.pointer = r.center();
        ui.run(vec![Event::PointerMoved(r.center())]);
        ui.frames(3);
        let now: Vec<Option<Rect>> = names.iter().map(|n| ui.find(n)).collect();
        stable &= now == before;
    }
    ui.check(stable, "project rows keep their place when hovered");
    if let Some(r) = ui.find("laravel-demo") {
        ui.pointer = r.center();
        ui.run(vec![Event::PointerMoved(r.center())]);
        ui.frames(3);
    }
    ui.shot("24b-start-hover");
    ui.app.settings.theme = "Phorge Light".into();
    let ctx = ui.ctx.clone();
    ui.app.settings_changed(&ctx);
    ui.settle(1.0);
    ui.shot("25-start-light");
    ui.click("laravel-demo");
    ui.settle(1.0);
    ui.check(
        ui.find("New window").is_some(),
        "a project on the start screen asks where to open",
    );
    ui.click("Cancel");
    ui.settle(0.5);

    // Community plugins: browse the example index, review, install.
    let community =
        std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../community"))
            .map(super::strip_unc)
            .unwrap();
    ui.app.settings.plugins.indexes = vec![community.join("index.toml").display().to_string()];
    let ctx = ui.ctx.clone();
    ui.app.settings_changed(&ctx);
    ui.app.run_command(&ui.ctx.clone(), "plugins.manage");
    ui.settle(0.3);
    ui.click("Community");
    for _ in 0..40 {
        if ui.app.community.index.len() == 4 {
            break;
        }
        ui.settle(0.25);
    }
    ui.check(
        ui.app.community.index.len() == 4,
        "the example community index lists 4 plugins",
    );
    ui.shot("26-plugins-community");
    let install = |ui: &mut Ui, dir: &str, key: &str, shot: &str, runs: bool| {
        ui.app
            .stage_plugin(community.join("plugins").join(dir).display().to_string());
        for _ in 0..40 {
            if ui.app.community.review.is_some() {
                break;
            }
            ui.settle(0.25);
        }
        ui.settle(0.5);
        let warned = ui.find("This plugin runs programs").is_some();
        ui.check(
            warned == runs,
            &format!("{dir}: the review says whether it runs programs"),
        );
        ui.shot(shot);
        ui.click("Install plugin");
        ui.settle(0.5);
        ui.app.plugin_mgr.tab = super::plugin_manager::Tab::Community;
        let ok = ui.app.plugin_mgr.installed.iter().any(|p| p.key == key);
        ui.check(ok, &format!("{dir} is installed"));
    };
    install(
        &mut ui,
        "vivid-icons",
        "vivid-icons",
        "27-review-icons",
        false,
    );
    install(&mut ui, "ruby", "ruby-rails", "28-review-ruby", true);
    ui.key(egui::Key::Escape);
    ui.frames(2);

    // The installed icon pack, a Ruby file and Rails detection.
    ui.app.settings.ui.icon_pack = "Vivid".into();
    let ctx = ui.ctx.clone();
    ui.app.settings_changed(&ctx);
    std::fs::create_dir_all(demo.join("bin")).unwrap();
    std::fs::write(demo.join("bin/rails"), "#!/usr/bin/env ruby\n").unwrap();
    std::fs::write(
        demo.join("Gemfile"),
        "source 'https://rubygems.org'\ngem 'rails', '~> 7.1'\n",
    )
    .unwrap();
    std::fs::write(
        demo.join("app.rb"),
        "# A Ruby class\nclass User < ApplicationRecord\n  def greet(name)\n    puts \"Hello #{name}\" if name != nil\n    42\n  end\nend\n",
    )
    .unwrap();
    ui.app.open_project(demo.clone());
    ui.settle(1.5);
    ui.app.open_file(&demo.join("app.rb"));
    ui.app.run_command(&ui.ctx.clone(), "view.framework");
    ui.settle(1.5);
    let rails = ui
        .app
        .framework
        .community
        .iter()
        .any(|(_, f)| f.name == "Rails");
    ui.check(rails, "a Rails project is detected by the Ruby plugin");
    ui.check(
        ui.find("Rails: list routes").is_some(),
        "Rails commands show in the framework view",
    );
    ui.check(
        phorge_syntax::highlight_by_name("app.rb", "def x\nend").is_some_and(|s| !s.is_empty()),
        "Ruby files are highlighted",
    );
    ui.shot("29-ruby-rails-icons");

    // The bundled Rust plugin: a Rust file and an Axum project.
    let ctx = ui.ctx.clone();
    for key in ["rust", "go-web"] {
        let i = super::plugin_manager::BUNDLED
            .iter()
            .position(|b| b.key == key)
            .unwrap();
        ui.app.install_bundled(&ctx, i);
    }
    let rs = work.join("rust-demo");
    std::fs::create_dir_all(rs.join("src")).unwrap();
    std::fs::write(rs.join("Cargo.toml"), "[package]\nname = \"rust-demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\naxum = \"0.7\"\ntokio = { version = \"1\", features = [\"full\"] }\n").unwrap();
    std::fs::write(
        rs.join("src/main.rs"),
        "use axum::{Router, routing::get};\n\n/// Says hello.\n#[tokio::main]\nasync fn main() {\n    let app = Router::new().route(\"/\", get(index));\n    let listener = tokio::net::TcpListener::bind(\"127.0.0.1:3000\").await.unwrap();\n    axum::serve(listener, app).await.unwrap();\n}\n\nasync fn index() -> &'static str {\n    let n: u32 = 42; // the answer\n    if n > 0 { \"Hello\" } else { \"Bye\" }\n}\n",
    )
    .unwrap();
    ui.app.open_project(rs.clone());
    ui.settle(1.5);
    ui.app.open_file(&rs.join("src/main.rs"));
    // view.framework toggles the panel when the tab is already shown.
    ui.app.settings.ui.show_bottom_panel = false;
    ui.app.run_command(&ui.ctx.clone(), "view.framework");
    ui.settle(1.5);
    let axum = ui
        .app
        .framework
        .community
        .iter()
        .any(|(_, f)| f.name == "Axum");
    ui.check(axum, "an Axum project is detected by the Rust plugin");
    ui.check(
        ui.find("Axum: run with live reload (cargo watch)")
            .is_some(),
        "Axum commands show in the framework view",
    );
    for _ in 0..20 {
        if ui.find("Routes (1)").is_some() {
            break;
        }
        ui.settle(0.25);
    }
    ui.check(
        ui.find("Routes (1)").is_some(),
        "the Axum route is found in main.rs",
    );
    ui.check(
        ui.find("src/main.rs:6").is_some(),
        "the route links to its line",
    );
    ui.shot("30-rust-axum");

    // ---- Config, scripts and Markdown out of the box ----
    ui.app.settings.ui.show_bottom_panel = false;
    std::fs::write(
        rs.join("README.md"),
        "# Rust demo\n\nA **small** Axum service. Run it with `cargo run`.\n\n## Endpoints\n\n| Method | Path |\n|---|---|\n| GET | `/` |\n\n- [x] routes\n- [ ] docs\n\n> Built with Phorge.\n\n```bash\ncargo run --release\n```\n",
    )
    .unwrap();
    std::fs::write(
        rs.join("deploy.sh"),
        "#!/usr/bin/env bash\nset -euo pipefail\nTARGET=${1:-prod}\n\nbuild() {\n  cargo build --release\n}\n\nfunction deploy {\n  echo \"Deploying to $TARGET\"\n}\n\nbuild && deploy\n",
    )
    .unwrap();
    ui.app.open_file(&rs.join("README.md"));
    ui.app.md_view = MdView::Split;
    ui.settle(0.5);
    ui.check(
        ui.find("Split").is_some(),
        "Markdown files have the Editor / Split / Preview switch",
    );
    ui.check(
        ui.find("Endpoints").is_some(),
        "the Markdown preview renders headings",
    );
    ui.check(
        ui.find("cargo run").is_some(),
        "the preview renders inline code",
    );
    ui.shot("31-markdown-split");
    // A long line must stay in the editor half, and the divider must drag.
    let long = format!(
        "# Rust demo\n\n{}\n\n## Endpoints\n\nText.\n",
        "A very long line that goes on and on past the divider ".repeat(6)
    );
    std::fs::write(rs.join("README.md"), &long).unwrap();
    ui.app.open_file(&rs.join("README.md"));
    if let Some(od) = ui.app.docs.get_mut(ui.app.active) {
        od.doc.text = long.clone();
        od.doc.version += 1;
    }
    ui.settle(0.3);
    if let Some(h) = ui.find("Endpoints") {
        let x = h.min.x - 18.0;
        let (from, to) = (Pos2::new(x, 500.0), Pos2::new(x + 120.0, 500.0));
        let before = ui.app.md_ratio;
        let btn = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        ui.run(vec![Event::PointerMoved(from)]);
        ui.run(vec![btn(from, true)]);
        for k in 1..=6 {
            ui.run(vec![Event::PointerMoved(Pos2::new(
                x + 20.0 * k as f32,
                500.0,
            ))]);
        }
        ui.run(vec![btn(to, false)]);
        ui.frames(2);
        ui.check(
            ui.app.md_ratio > before + 0.05,
            "the Markdown divider drags",
        );
    } else {
        ui.check(false, "the preview heading is visible for the drag");
    }
    ui.shot("31b-markdown-dragged");
    ui.app.open_file(&rs.join("deploy.sh"));
    ui.settle(0.5);
    ui.check(
        ui.find("ƒ  build").is_some(),
        "shell functions show in Structure",
    );
    ui.check(
        ui.find("ƒ  deploy").is_some(),
        "shell `function name` shows in Structure",
    );
    ui.shot("32-shell-script");

    // ---- .http files: send a request to a local server ----
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = "{\"users\":[{\"id\":1,\"name\":\"Ada\"}]}";
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    std::fs::write(
        rs.join("api.http"),
        format!("@baseUrl = http://127.0.0.1:{port}\n\n### List users\nGET {{{{baseUrl}}}}/users\nAccept: application/json\n"),
    )
    .unwrap();
    ui.app.open_file(&rs.join("api.http"));
    ui.settle(0.3);
    let sent = ui.click("▶ Send request");
    ui.check(sent, "`.http` files have a Send request button");
    for _ in 0..40 {
        if ui.app.http.last.is_some() {
            break;
        }
        ui.settle(0.25);
    }
    ui.settle(0.3);
    ui.check(
        ui.find("200 OK").is_some(),
        "the HTTP response status shows next to the editor",
    );
    ui.check(
        ui.find("Headers (3)").is_some(),
        "the response headers are listed",
    );
    ui.shot("33-http-request");

    // ---- SQL: highlighting, outline, keyword / table / column completion ----
    std::fs::write(
        rs.join("schema.sql"),
        "-- Users and their orders\nCREATE TABLE users (\n  id INTEGER PRIMARY KEY,\n  name VARCHAR(80) NOT NULL\n);\n\nSELECT u.name, count(*) FROM users u\nWHERE u.id = $1 AND u.name LIKE 'A%'\nGROUP BY u.name;\n",
    )
    .unwrap();
    let col = |name: &str, kind: &str| crate::database::Column {
        name: name.into(),
        kind: kind.into(),
        nullable: false,
        key: String::new(),
    };
    ui.app.db_set_schema(vec![crate::database::Table {
        name: "users".into(),
        view: false,
        columns: vec![col("id", "integer"), col("username", "varchar")],
    }]);
    ui.app.open_file(&rs.join("schema.sql"));
    ui.settle(0.3);
    let (us, sel) = {
        let app = &ui.app;
        let od = &app.docs[app.active];
        let labels = |prefix: &str| -> Vec<String> {
            app.local_completions(od, prefix)
                .into_iter()
                .map(|c| c.label)
                .collect()
        };
        (labels("us"), labels("sel"))
    };
    ui.check(us.iter().any(|l| l == "users"), "SQL completes table names");
    ui.check(
        us.iter().any(|l| l == "username"),
        "SQL completes column names",
    );
    ui.check(sel.iter().any(|l| l == "SELECT"), "SQL completes keywords");
    ui.check(
        ui.find("C  users").is_some(),
        "CREATE TABLE shows in Structure",
    );
    ui.shot("34-sql");

    // ---- Project tree file operations: new, rename, duplicate, delete ----
    ui.app.docs.clear();
    ui.app.active = 0;
    ui.app.settings.ui.show_bottom_panel = false;
    ui.settle(0.3);
    if ui.right_click("src") && ui.click("New File…") {
        ui.frames(3);
        ui.type_text("handlers/users.rs");
        ui.shot("35-new-file-dialog");
        ui.key(egui::Key::Enter);
        ui.settle(0.3);
    }
    let created = rs.join("src/handlers/users.rs");
    ui.check(
        created.is_file(),
        "New File creates the file and its folders",
    );
    ui.check(
        ui.app
            .active_file()
            .is_some_and(|p| p.ends_with("src/handlers/users.rs")),
        "the new file opens in a tab",
    );
    if ui.right_click("users.rs") && ui.click("Rename…") {
        ui.frames(3);
        // The field starts with the current name: select it all, retype.
        let ctrl_a = |pressed| Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        ui.run(vec![ctrl_a(true), ctrl_a(false)]);
        ui.type_text("accounts.rs");
        ui.shot("36-rename-dialog");
        ui.key(egui::Key::Enter);
        ui.settle(0.3);
    }
    let renamed = rs.join("src/handlers/accounts.rs");
    ui.check(
        renamed.is_file() && !created.exists(),
        "Rename renames the file",
    );
    ui.check(
        ui.app
            .active_file()
            .is_some_and(|p| p.ends_with("src/handlers/accounts.rs")),
        "the open tab follows the renamed file",
    );
    // Local history: the empty original, then two saves.
    for text in ["fn first() {}\n", "fn second() {}\n"] {
        let i = ui.app.active;
        ui.app.docs[i].set_text(text.into());
        ui.app.run_command(&ui.ctx.clone(), "file.save");
        ui.frames(2);
    }
    if ui.right_click("accounts.rs") && ui.click("Local History…") {
        ui.settle(0.3);
    }
    ui.check(
        ui.app.local_history.open && ui.app.local_history.versions.len() == 3,
        "Local History lists the original and both saves",
    );
    ui.app.local_history.selected = 1;
    ui.frames(3);
    ui.shot("38-local-history");
    ui.click("Restore this version");
    ui.frames(2);
    ui.check(
        ui.app.docs[ui.app.active].doc.text == "fn first() {}\n",
        "Restore puts the chosen version back in the editor",
    );
    ui.app.run_command(&ui.ctx.clone(), "file.save");
    ui.app.local_history.open = false;
    ui.frames(2);

    if ui.right_click("accounts.rs") && ui.click("Duplicate") {
        ui.settle(0.3);
    }
    let copy = rs.join("src/handlers/accounts copy.rs");
    ui.check(copy.is_file(), "Duplicate copies the file next to itself");

    // Drag and drop: the copy onto the src folder.
    ui.drag_row("accounts copy.rs", "src");
    ui.settle(0.3);
    let dropped = rs.join("src/accounts copy.rs");
    ui.check(
        dropped.is_file() && !copy.exists(),
        "dragging a file onto a folder moves it there",
    );
    ui.check(
        ui.app
            .docs
            .iter()
            .any(|d| d.doc.path.as_deref() == Some(dropped.as_path())),
        "the open tab follows the moved file",
    );

    // Cut + paste moves, copy + paste copies.
    if ui.right_click("accounts copy.rs") && ui.click("Cut") {
        ui.frames(2);
    }
    if ui.right_click("handlers") && ui.click("Paste") {
        ui.settle(0.3);
    }
    ui.check(
        copy.is_file() && !dropped.exists(),
        "Cut and Paste moves the file",
    );
    if ui.right_click("main.rs") && ui.click("Copy") {
        ui.frames(2);
    }
    if ui.right_click("handlers") && ui.click("Paste") {
        ui.settle(0.3);
    }
    ui.check(
        rs.join("src/handlers/main.rs").is_file() && rs.join("src/main.rs").is_file(),
        "Copy and Paste copies the file",
    );

    if ui.right_click("handlers") && ui.click("Delete…") {
        ui.frames(3);
        ui.shot("37-delete-dialog");
        // Never the real Recycle Bin from a test.
        ui.click("Delete permanently");
        ui.settle(0.3);
    }
    ui.check(
        !rs.join("src/handlers").exists(),
        "Delete removes the folder",
    );
    ui.check(
        ui.app.docs.iter().all(|d| {
            d.doc
                .path
                .as_deref()
                .is_none_or(|p| !p.starts_with(rs.join("src/handlers")))
        }),
        "tabs of deleted files close",
    );
    ui.shot("38-after-file-ops");

    // The deleted file is still in Local History, and comes back.
    ui.app.run_command(&ui.ctx.clone(), "file.recently_deleted");
    ui.frames(3);
    let listed = ui
        .app
        .local_history
        .deleted
        .iter()
        .any(|p| p.ends_with("src/handlers/accounts.rs"));
    ui.check(listed, "Recently Deleted lists the deleted file");
    ui.shot("39-recently-deleted");
    if ui.click("accounts.rs") {
        ui.frames(3);
        ui.click("Restore the deleted file");
        ui.settle(0.3);
    }
    ui.check(
        std::fs::read_to_string(rs.join("src/handlers/accounts.rs"))
            .is_ok_and(|t| t == "fn first() {}\n"),
        "a deleted file is restored from Local History",
    );
    ui.app.local_history.open = false;
    ui.frames(2);

    println!("\n==== UI screens: {} problem(s) ====", ui.problems.len());
    for p in &ui.problems {
        println!("- {p}");
    }
}

/// Answers like the OpenAI Responses API: one list of output items per
/// request. Returns its address and the requests received.
fn fake_openai(
    replies: Vec<Vec<serde_json::Value>>,
) -> (String, std::sync::mpsc::Receiver<serde_json::Value>) {
    use serde_json::json;
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for items in replies {
            let (mut s, _) = listener.accept().unwrap();
            let mut data = Vec::new();
            loop {
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).unwrap();
                data.extend_from_slice(&buf[..n]);
                let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                let len = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .and_then(|l| l.parse::<usize>().ok())
                    .unwrap();
                if data.len() >= end + 4 + len {
                    let _ = tx.send(serde_json::from_slice(&data[end + 4..]).unwrap());
                    break;
                }
            }
            let mut body = String::new();
            for i in items {
                if let Some(t) = i["content"][0]["text"].as_str() {
                    let e = json!({"type": "response.output_text.delta", "delta": t});
                    body.push_str(&format!("data: {e}\n\n"));
                }
                let e = json!({"type": "response.output_item.done", "item": i});
                body.push_str(&format!("data: {e}\n\n"));
            }
            let e = json!({"type": "response.completed", "response": {"status": "completed"}});
            body.push_str(&format!("data: {e}\n\n"));
            let len = body.len();
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {len}\r\nconnection: close\r\n\r\n{body}"
            );
        }
    });
    (url, rx)
}

/// The AI panel, with a local server in the place of OpenAI. Run it with a
/// PHORGE_CONFIG_DIR of its own: `cargo test -p phorge ai_panel -- --ignored`.
#[test]
#[ignore = "renders the UI; run with PHORGE_CONFIG_DIR set"]
fn ai_panel_chat() {
    use phorge_config::Assistant;
    use serde_json::json;
    let cfg = PathBuf::from(std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR"));
    let shots = cfg.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let work = cfg.join("ai-project");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.php"), "<?php\r\necho 1;\r\necho 2;\r\n").unwrap();
    std::fs::write(work.join(".env"), "SECRET=hunter2\n").unwrap();

    let ctx = Context::default();
    ctx.enable_accesskit();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut ui = Ui::new(PhorgeApp::new(&cc, None), ctx, shots);
    ui.app.settings.ai = Default::default();
    ui.app.settings.ui.show_ai_panel = false;
    ui.app.open_project(work.clone());
    ui.app.open_file(&work.join("a.php"));
    ui.settle(1.0);

    let call = |id: &str, name: &str, args: serde_json::Value| {
        vec![
            json!({"type": "function_call", "id": id, "call_id": id, "name": name,
            "arguments": args.to_string()}),
        ]
    };
    let say = |t: &str| {
        vec![json!({"type": "message", "role": "assistant",
            "content": [{"type": "output_text", "text": t}]})]
    };
    let (url, asked) = fake_openai(vec![
        call("c1", "read_file", json!({"path": "a.php"})),
        call(
            "c2",
            "edit_file",
            json!({"path": "a.php", "old_text": "echo 1;", "new_text": "echo 10;\necho 11;"}),
        ),
        call(
            "c3",
            "run_command",
            json!({"command": "echo done > made.txt"}),
        ),
        call("c4", "read_file", json!({"path": ".env"})),
        call("c5", "search", json!({"query": "hunter2"})),
        say("I changed `a.php`:\n\n- it now prints **10** and 11\n\n```php\necho 10;\n```\n"),
        call("c6", "run_command", json!({"command": "echo again"})),
        call("c7", "run_command", json!({"command": "echo x > made.txt"})),
        say("Nothing was done."),
    ]);
    let results = |r: &serde_json::Value| -> String {
        r["input"].as_array().unwrap().last().unwrap()["output"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };

    // The account mode, then the settings.
    let c = ui.ctx.clone();
    ui.app.run_command(&c, "view.ai");
    ui.settle(1.0);
    ui.shot("ai-1-account");
    let there = ui.find("Start Claude Code").is_some() || ui.find("Check again").is_some();
    ui.check(there, "the account page offers to start or install the CLI");
    ui.app.settings.ai.openai_base_url = url;
    ui.app.settings.ai.assistant = Assistant::ClaudeApi;
    ui.settle(1.0);
    ui.shot("ai-2-claude-api");
    ui.app.settings.ai.assistant = Assistant::OpenaiApi;
    ui.app.run_command(&c, "settings.ai");
    ui.settle(1.0);
    ui.click("Add a server");
    ui.shot("ai-3-settings");
    ui.click("Remove");
    ui.key(egui::Key::Escape);
    let open = ui.app.ai.settings_open;
    ui.check(!open, "Escape closes the AI settings");

    // A turn with an edit to allow, a command to refuse and a secret.
    ui.click_at(Pos2::new(1060.0, 722.0));
    ui.type_text("Print 10 and 11");
    ui.shot("ai-4-message");
    ui.key(egui::Key::Enter);
    ui.settle(1.5);
    let first = asked
        .recv_timeout(Duration::from_secs(5))
        .expect("a request");
    let sent = first["input"][0]["content"].as_str().unwrap().to_owned();
    ui.check(
        sent.starts_with("Print 10 and 11") && sent.contains("looking at a.php"),
        "the message carries the file the user is in",
    );
    let second = asked
        .recv_timeout(Duration::from_secs(5))
        .expect("a request");
    ui.check(
        results(&second).contains("2\techo 1;"),
        "read_file ran by itself",
    );
    ui.shot("ai-5-approve-edit");
    let text = || std::fs::read_to_string(work.join("a.php")).unwrap();
    ui.check(
        text().contains("echo 1;"),
        "nothing is changed before Allow",
    );
    ui.click("Allow");
    ui.settle(1.0);
    ui.check(
        text() == "<?php\r\necho 10;\r\necho 11;\r\necho 2;\r\n",
        "the edit is saved with the file's line endings",
    );
    asked
        .recv_timeout(Duration::from_secs(5))
        .expect("a request");
    ui.shot("ai-6-approve-command");
    ui.click("Deny");
    ui.settle(1.0);
    let after = asked
        .recv_timeout(Duration::from_secs(5))
        .expect("a request");
    ui.check(
        results(&after).contains("refused"),
        "the refusal is reported",
    );
    ui.check(
        !work.join("made.txt").exists(),
        "a refused command does not run",
    );
    ui.shot("ai-7-secret");
    ui.click("Deny");
    ui.settle(1.5);
    for _ in 0..2 {
        let r = asked
            .recv_timeout(Duration::from_secs(5))
            .expect("a request");
        ui.check(
            !r.to_string().contains("SECRET="),
            "the secret is never sent",
        );
    }
    ui.shot("ai-8-answer");
    let idle = ui.app.ai.is_idle();
    ui.check(idle, "the turn is over");

    // Stopping while a command waits for approval, then a new chat.
    ui.click_at(Pos2::new(1060.0, 722.0));
    ui.type_text("Again");
    ui.key(egui::Key::Enter);
    ui.settle(1.0);
    ui.click("Stop");
    ui.settle(0.5);
    ui.shot("ai-9-stopped");
    let idle = ui.app.ai.is_idle();
    ui.check(idle, "Stop ends the turn");
    ui.check(
        ui.find("Allow").is_none(),
        "nothing can be allowed after Stop",
    );
    ui.click("➕");
    ui.check(ui.find("Print 10").is_none(), "a new chat is empty");

    // A call made for one project does nothing once another is open.
    ui.click_at(Pos2::new(1060.0, 722.0));
    ui.type_text("Once more");
    ui.key(egui::Key::Enter);
    ui.settle(1.0);
    let other = cfg.join("ai-other");
    std::fs::create_dir_all(&other).unwrap();
    ui.app.open_project(other.clone());
    ui.settle(0.5);
    ui.click("Allow");
    ui.settle(1.0);
    let made = other.join("made.txt").exists() || work.join("made.txt").exists();
    ui.check(
        !made,
        "a command approved after switching projects does not run",
    );
    ui.app.open_project(work.clone());

    // An assistant in the terminal: a stand-in that prints its arguments.
    #[cfg(windows)]
    {
        let fake = work.join("fake cli.cmd");
        std::fs::write(&fake, "@echo off\r\necho ARGS %*\r\n").unwrap();
        ui.app.settings.ai.assistant = Assistant::Codex;
        ui.app.settings.ai.codex_command = fake.display().to_string();
        ui.settle(0.5);
        ui.click("Start Codex");
        ui.settle(4.0);
        ui.shot("ai-10-terminal");
        let dir = ui.app.store.ai_dir();
        let link = dir.join(format!("ide-{}.json", std::process::id()));
        ui.check(link.is_file(), "the link file exists while Phorge runs");
        drop(std::mem::take(&mut ui.app.ai));
        ui.check(!link.exists(), "the link file is removed at the end");
    }

    println!("\n==== AI panel: {} problem(s) ====", ui.problems.len());
    for p in &ui.problems {
        println!("- {p}");
    }
    assert!(ui.problems.is_empty());
}

/// Images: the viewer, the SVG and Markdown previews and the AI chat (with a
/// local server in the place of OpenAI).
#[test]
#[ignore = "renders the UI; run with PHORGE_CONFIG_DIR set"]
fn image_support() {
    use phorge_config::Assistant;
    let cfg = PathBuf::from(std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR"));
    let shots = cfg.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let work = cfg.join("image-project");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(work.join("my docs")).unwrap();
    let file = |name: &str| work.join(name);
    let red = image::Rgba([220, 20, 20, 255]);
    // A red square in a transparent margin; a wide picture; a broken one.
    image::RgbaImage::from_fn(32, 32, |x, y| {
        let inside = (8..24).contains(&x) && (8..24).contains(&y);
        if inside { red } else { image::Rgba([0; 4]) }
    })
    .save(file("icon.png"))
    .unwrap();
    image::RgbImage::from_fn(2400, 1200, |x, y| {
        image::Rgb([(x / 10) as u8, (y / 5) as u8, 120])
    })
    .save(file("my docs/wide photo.jpg"))
    .unwrap();
    std::fs::write(file("broken.png"), [0x89, b'P', b'N', b'G', 0xff, 0]).unwrap();
    let svg = |c: &str| {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\" width=\"100\" \
             height=\"100\">\n  <circle cx=\"50\" cy=\"50\" r=\"48\" fill=\"{c}\"/>\n</svg>\n"
        )
    };
    std::fs::write(file("logo.svg"), svg("#1414dc")).unwrap();
    std::fs::write(
        file("README.md"),
        "# Images\n\n![Wide](my%20docs/wide%20photo.jpg)\n\nInline ![Icon](icon.png) here.\n\n\
         [![Badge](logo.svg)](https://example.test/ci) ![Remote](https://example.test/a.png)\n\n\
         <p align=\"center\"><img src=\"logo.svg\" alt=\"Centred\" width=\"40\"></p>\n\n\
         ![Gone](gone.png)\n",
    )
    .unwrap();

    let ctx = Context::default();
    ctx.enable_accesskit();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut ui = Ui::new(PhorgeApp::new(&cc, None), ctx, shots);
    ui.app.settings.ai = Default::default();
    ui.app.settings.ui.show_ai_panel = false;
    ui.app.open_project(work.clone());
    let c = ui.ctx.clone();
    // Most of a colour's pixels, in the frame last drawn.
    let count = |ui: &Ui, f: fn([u8; 3]) -> bool| {
        let mut canvas = Canvas::new();
        canvas.draw(&ui.last, &ui.textures);
        let px = canvas.px.iter();
        px.filter(|p| f([p[0], p[1], p[2]].map(|v| (v * 255.0) as u8)))
            .count()
    };
    let is_red = |p: [u8; 3]| p[0] > 200 && p[1] < 40 && p[2] < 40;
    let is_blue = |p: [u8; 3]| p[2] > 200 && p[0] < 40 && p[1] < 40;
    let is_green = |p: [u8; 3]| p[1] > 200 && p[0] < 40 && p[2] < 40;

    // ----- the viewer -----
    ui.app.open_file(&file("icon.png"));
    ui.settle(1.0);
    ui.shot("img-1-icon");
    ui.check(
        ui.find("32 × 32   PNG").is_some(),
        "the size and format are shown",
    );
    let n = count(&ui, is_red);
    ui.check(n == 256, &format!("the icon is at its own size ({n} px)"));
    ui.click("+");
    ui.frames(3);
    let n = count(&ui, is_red);
    ui.check(n == 400, &format!("+ zooms to 125% ({n} px)"));
    // The wheel, over the image.
    let at = Pos2::new(700.0, 400.0);
    ui.run(vec![Event::PointerMoved(at)]);
    ui.run(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 300.0),
        modifiers: Default::default(),
    }]);
    ui.settle(0.5);
    let n = count(&ui, is_red);
    ui.check(n > 800, &format!("the wheel zooms in ({n} px)"));
    ui.shot("img-2-zoomed");
    ui.click("Fit");
    ui.frames(3);
    let n = count(&ui, is_red);
    ui.check(n == 256, "Fit goes back");

    // Nothing the editor offers may touch the file.
    let before = std::fs::read(file("icon.png")).unwrap();
    ui.type_text("x");
    for id in [
        "editor.duplicate_line",
        "editor.undo",
        "editor.format",
        "file.save",
        "file.save_all",
        "find.open",
        "editor.hover",
        "editor.complete",
    ] {
        ui.app.run_command(&c, id);
        ui.frames(3);
    }
    ui.key(egui::Key::Escape);
    ui.check(
        std::fs::read(file("icon.png")).unwrap() == before,
        "saving leaves the image as it was",
    );
    // Another program changes the file.
    image::RgbaImage::from_pixel(20, 20, image::Rgba([10, 230, 10, 255]))
        .save(file("icon.png"))
        .unwrap();
    ui.time += 2.0;
    ui.settle(1.0);
    let n = count(&ui, is_green);
    ui.check(n >= 400, &format!("a changed file is shown again ({n} px)"));

    ui.app.open_file(&file("my docs/wide photo.jpg"));
    ui.settle(2.0);
    ui.shot("img-3-wide");
    ui.check(
        ui.find("2400 × 1200   JPEG").is_some() && ui.find("100%").is_some(),
        "a large photo opens",
    );
    ui.app.open_file(&file("broken.png"));
    ui.settle(0.7);
    ui.shot("img-4-broken");
    ui.check(ui.find("Cannot show it").is_some(), "a broken file says so");

    // ----- SVG -----
    ui.app.md_view = MdView::Split;
    ui.app.open_file(&file("logo.svg"));
    ui.settle(2.0);
    ui.shot("img-5-svg");
    let n = count(&ui, is_blue);
    ui.check(
        (7000..7500).contains(&n),
        &format!("the circle is drawn at its size ({n} px)"),
    );
    if let Some(od) = ui.app.active_doc() {
        od.set_text(svg("#14dc14"));
    }
    ui.settle(1.0);
    let n = count(&ui, is_green);
    ui.check(n > 7000, "the preview follows the edits");
    if let Some(od) = ui.app.active_doc() {
        od.set_text("<svg".into());
    }
    ui.settle(1.0);
    let n = count(&ui, is_green);
    ui.check(
        n > 7000 && ui.find("⚠").is_some(),
        "unfinished SVG keeps the last picture, with a warning",
    );
    ui.app.close_tab(ui.app.active, true);

    // ----- Markdown -----
    ui.app.md_view = MdView::Preview;
    ui.app.open_file(&file("README.md"));
    ui.settle(2.0);
    ui.shot("img-6-markdown");
    for (label, w, h) in [
        ("Wide", 860.0, 430.0),
        ("Icon", 20.0, 20.0),
        ("Badge", 100.0, 100.0),
        ("Centred", 40.0, 40.0),
    ] {
        let r = ui
            .widgets
            .iter()
            .find(|(l, _)| l == label)
            .map(|(_, r)| r.size());
        ui.check(
            r.is_some_and(|s| {
                if label == "Wide" {
                    (s.x / s.y - w / h).abs() < 0.02 && s.x > 400.0
                } else {
                    (s - vec2(w, h)).length() < 1.5
                }
            }),
            &format!("{label} is drawn in the page ({r:?})"),
        );
    }
    ui.check(
        ui.find("🖼 Remote").is_some() && ui.find("🖼 Gone").is_some(),
        "remote and missing images stay names",
    );
    ui.click("Wide");
    ui.settle(0.5);
    let title = ui.app.docs[ui.app.active].doc.title();
    ui.check(title == "wide photo.jpg", "clicking an image opens it");

    // ----- the AI chat -----
    let answer = vec![serde_json::json!({"type": "message", "role": "assistant",
        "content": [{"type": "output_text", "text": "A gradient."}]})];
    let (url, asked) = fake_openai(vec![answer]);
    ui.app.settings.ai.openai_base_url = url;
    ui.app.settings.ai.assistant = Assistant::OpenaiApi;
    ui.app.settings.ui.show_ai_panel = true;
    ui.settle(1.0);
    ui.click("📎");
    ui.shot("img-7-attach-menu");
    ui.click("The image in the current tab");
    ui.settle(3.0);
    ui.shot("img-8-attached");
    ui.click("Send");
    ui.settle(1.5);
    let sent = asked.recv_timeout(Duration::from_secs(5));
    let part = sent.map(|r| r["input"][0]["content"][0].clone());
    let url = part
        .ok()
        .and_then(|p| p["image_url"].as_str().map(str::to_owned))
        .unwrap_or_default();
    ui.check(
        url.starts_with("data:image/png;base64,") || url.starts_with("data:image/jpeg;base64,"),
        "the image is sent",
    );
    ui.check(ui.find("A gradient.").is_some(), "the answer is shown");
    ui.shot("img-9-answer");

    println!("\n==== images: {} problem(s) ====", ui.problems.len());
    for p in &ui.problems {
        println!("- {p}");
    }
    assert!(ui.problems.is_empty());
}

/// The real Claude Code in the AI panel, linked to the IDE. It sends no
/// message, so it uses no tokens. It needs an installed, signed-in CLI;
/// PHORGE_EXE, a built `phorge`; and PHORGE_PROJECT, a folder that Claude Code
/// was already told to trust: `cargo test -p phorge ai_panel_claude -- --ignored`.
#[test]
#[ignore = "starts the installed Claude Code; see the comment for the variables to set"]
fn ai_panel_claude_code() {
    let cfg = PathBuf::from(std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR"));
    let exe = PathBuf::from(std::env::var_os("PHORGE_EXE").expect("set PHORGE_EXE"));
    let shots = cfg.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let root = PathBuf::from(std::env::var_os("PHORGE_PROJECT").expect("set PHORGE_PROJECT"));

    let ctx = Context::default();
    ctx.enable_accesskit();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut ui = Ui::new(PhorgeApp::new(&cc, None), ctx, shots);
    ui.app.settings.ai = Default::default();
    ui.app.settings.ui.show_ai_panel = false;
    ui.app.settings.ui.ai_panel_width = 640.0;
    ui.app.open_project(root.clone());
    ui.settle(1.0);
    let c = ui.ctx.clone();
    ui.app.run_command(&c, "view.ai");
    ui.settle(1.0);
    let start = Instant::now();
    while ui.app.ai.sign_in.is_none() && start.elapsed().as_secs() < 15 {
        ui.settle(0.5);
    }
    ui.settle(0.5);
    ui.shot("claude-0-page");
    println!("sign-in: {:?}", ui.app.ai.sign_in);
    let known = ui.app.ai.sign_in.is_some();
    ui.check(known, "the page knows how Claude Code is signed in");
    ui.click("Start Claude Code");
    // The running program is this test: point the link at the real one.
    let link = ui
        .app
        .ai
        .server
        .as_ref()
        .expect("the link")
        .file()
        .to_path_buf();
    std::fs::write(
        link.with_extension("claude.json"),
        crate::ai_tools::claude_config(&exe, &link),
    )
    .unwrap();
    let screen = |ui: &Ui| ui.app.ai.terminal.as_ref().map(|t| t.1.text());
    let wait = |ui: &mut Ui, text: &str| {
        let start = Instant::now();
        while start.elapsed().as_secs() < 25 {
            ui.settle(0.5);
            if screen(ui).is_some_and(|s| s.contains(text)) {
                return true;
            }
        }
        false
    };
    let ready = wait(&mut ui, "Claude Code v");
    ui.settle(4.0);
    ui.shot("claude-1-started");
    ui.check(ready, "Claude Code starts in the panel");
    if ready {
        ui.click_at(Pos2::new(1000.0, 400.0));
        ui.type_text("/mcp");
        ui.settle(1.5);
        ui.key(egui::Key::Enter);
        wait(&mut ui, "phorge");
        ui.settle(3.0);
        ui.shot("claude-2-mcp");
        let text = screen(&ui).unwrap_or_default();
        println!("{text}");
        let linked = text.lines().any(|l| l.contains("✔ phorge"));
        ui.check(linked, "Claude Code is connected to the IDE");
        // The wheel, over a conversation longer than the panel.
        ui.key(egui::Key::Escape);
        ui.settle(1.0);
        for _ in 0..3 {
            ui.type_text("/context");
            ui.settle(0.7);
            ui.key(egui::Key::Enter);
            ui.settle(5.0);
        }
        let modes = ui.app.ai.terminal.as_ref().map(|t| t.1.modes());
        println!("full screen, mouse, history: {modes:?}");
        let before = screen(&ui).unwrap_or_default();
        ui.shot("claude-3-bottom");
        ui.run(vec![Event::PointerMoved(Pos2::new(1000.0, 400.0))]);
        for _ in 0..5 {
            ui.run(vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, 1.0),
                modifiers: Default::default(),
            }]);
            ui.settle(0.4);
        }
        ui.shot("claude-4-scrolled");
        let after = screen(&ui).unwrap_or_default();
        ui.check(before != after, "the wheel scrolls the conversation");
    }
    println!("{} problems: {:#?}", ui.problems.len(), ui.problems);
    assert!(ui.problems.is_empty());
}

/// The update check against the real GitHub release, as this version and as
/// an older one. Needs the network and PHORGE_CONFIG_DIR:
/// `cargo test -p phorge update_check -- --ignored`.
#[test]
#[ignore = "asks GitHub; run with PHORGE_CONFIG_DIR set"]
fn update_check() {
    let cfg = PathBuf::from(std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR"));
    let shots = cfg.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let latest = crate::updates::latest().expect("the latest release");
    println!("{latest:?}");

    let ctx = Context::default();
    ctx.enable_accesskit();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut ui = Ui::new(PhorgeApp::new(&cc, None), ctx, shots);
    let c = ui.ctx.clone();
    ui.settle(1.0);
    let newer = crate::updates::is_newer(&latest.version, ui.app.version);
    ui.app.run_command(&c, "help.check_updates");
    ui.settle(4.0);
    ui.shot("update-1-current");
    let offered = ui.app.update.is_some();
    ui.check(offered == newer, "an update is offered only when newer");

    ui.app.version = "0.0.1";
    ui.app.run_command(&c, "help.check_updates");
    ui.settle(4.0);
    ui.shot("update-2-older");
    ui.click(&format!("⬆ Phorge {}", latest.version));
    ui.settle(0.5);
    // A test program is not an installed copy: only the browser.
    ui.shot("update-3-browser");
    let own = ui.find("Download (").is_some();
    ui.check(!own, "a copy that was not installed cannot update itself");
    ui.click("Open in the browser");
    ui.settle(0.5);
    let want = latest.download.clone().map_or(latest.page, |d| d.url);
    println!("opened: {:?}", ui.opened);
    let right = ui.opened == [want];
    ui.check(right, "the button opens this platform's download");
    let sha = latest.download.is_some_and(|d| d.sha256.is_some());
    ui.check(sha, "GitHub publishes the checksum");
    println!("{} problems: {:#?}", ui.problems.len(), ui.problems);
    assert!(ui.problems.is_empty());
}

/// Updating an installed copy, with a local server in the place of GitHub;
/// nothing is installed: `cargo test -p phorge update_install -- --ignored`.
#[test]
#[ignore = "renders the UI; run with PHORGE_CONFIG_DIR set"]
fn update_install() {
    use super::update_ui::Step;
    use crate::updates::{Download, Method, REPO, Release};
    let cfg = PathBuf::from(std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR"));
    let shots = cfg.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut ui = Ui::new(PhorgeApp::new(&cc, None), ctx, shots);
    ui.settle(0.5);
    // Phorge only downloads from its own releases: this address does not
    // exist, so the download fails.
    ui.app.update = Some(Release {
        version: "99.0.0".into(),
        page: format!("https://github.com/{REPO}/releases"),
        download: Some(Download {
            url: format!("https://github.com/{REPO}/releases/download/v99.0.0/p-setup.exe"),
            size: 5,
            sha256: Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824".into()),
        }),
    });
    ui.app.updater.open = true;
    ui.app.updater.method = Some(Method::Setup);
    ui.settle(0.5);
    ui.shot("update-4-offer");
    ui.click("Download (");
    ui.settle(4.0);
    ui.shot("update-5-failed");
    let failed = matches!(ui.app.updater.step, Step::Failed(_));
    ui.check(failed, "a failed download is reported");

    // A finished download: closing for the update, and changing one's mind.
    let file = ui.app.store.updates_dir().join("p-setup.exe");
    ui.app.on_update_ready(Ok(file));
    ui.settle(0.5);
    ui.shot("update-6-ready");
    ui.click("Later");
    let quiet = !ui.app.updater.open && !ui.app.updater.on_exit;
    ui.check(quiet, "Later installs nothing");
    let work = cfg.join("upd-project");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("a.txt"), "a\n").unwrap();
    ui.app.open_file(&work.join("a.txt"));
    ui.settle(0.5);
    ui.app.docs[0].doc.text.push_str("unsaved");
    ui.app.docs[0].doc.mark_changed();
    ui.click("⬆ Phorge 99.0.0");
    ui.settle(0.5);
    ui.click("Restart and update");
    ui.check(ui.app.updater.on_exit, "the update waits for the exit");
    ui.app.confirm_close = Some(super::CloseIntent::App);
    ui.settle(0.5);
    ui.shot("update-7-unsaved");
    ui.click("Cancel");
    let kept = !ui.app.updater.on_exit;
    ui.check(kept, "keeping unsaved files cancels the update");
    println!("{} problems: {:#?}", ui.problems.len(), ui.problems);
    assert!(ui.problems.is_empty());
}

/// Several apps in one folder: found, run together, each with its own
/// port, terminal and tools. `PHORGE_LOOK_AT=<folder>` also shows what is
/// found in a real project (nothing is started there).
#[test]
#[ignore = "renders the UI and runs servers; run with PHORGE_CONFIG_DIR set"]
fn several_apps() {
    use std::io::{Read, Write};
    let cfg = PathBuf::from(std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR"));
    let shots = cfg.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let work = cfg.join("platform");
    let _ = std::fs::remove_dir_all(&work);
    let put = |name: &str, text: &str| {
        let p = work.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    for site in ["frontend", "backoffice"] {
        put(
            &format!("{site}/package.json"),
            r#"{"scripts":{"dev":"next dev"},"dependencies":{"next":"16","react":"19"}}"#,
        );
        put(&format!("{site}/Dockerfile"), "FROM node\nEXPOSE 43100\n");
        put(
            &format!("{site}/tsconfig.json"),
            r#"{"compilerOptions":{"paths":{"@/*":["./*"]}}}"#,
        );
        put(&format!("{site}/lib/title.ts"), "export const title = 1;\n");
        put(
            &format!("{site}/app/{site}/page.tsx"),
            "import { title } from \"@/lib/title\";\nexport default function Page() { return null; }\n",
        );
        // Stands in for Next.js: answers with its folder.
        put(
            &format!("{site}/node_modules/fake.js"),
            "const p = +process.argv[process.argv.indexOf('--port') + 1];\n\
             require('http').createServer((q, r) => r.end(process.cwd())).listen(p, () => console.log('ready on ' + p));\n",
        );
        put(
            &format!("{site}/node_modules/.bin/next.cmd"),
            "@node \"%~dp0..\\fake.js\" %*\r\n",
        );
        put(
            &format!("{site}/node_modules/.bin/next"),
            "#!/bin/sh\nexec node \"$(dirname \"$0\")/../fake.js\" \"$@\"\n",
        );
    }
    put(
        "backend/composer.json",
        r#"{"require":{"symfony/framework-bundle":"7.4"},"autoload":{"psr-4":{"App\\":"src/"}},"scripts":{"hello":"echo hi"}}"#,
    );
    put(
        "backend/bin/console",
        "<?php echo json_encode(['health' => ['path' => '/api/health', 'method' => 'GET', 'defaults' => ['_controller' => 'App\\\\Controller\\\\Health::show']]]);\n",
    );
    put(
        "backend/public/index.php",
        "<?php echo 'api ' . ini_get('memory_limit');\n",
    );
    put("backend/.php/app.ini", "memory_limit=77M\n");
    put("backend/Dockerfile", "EXPOSE 43180\n");
    put("backend/vendor/autoload.php", "<?php\n");
    put(
        "backend/src/Controller/Health.php",
        "<?php\nnamespace App\\Controller;\nclass Health { public function show() {} }\n",
    );
    put("chat-api/go.mod", "module chat\n\ngo 1.21\n");
    put("chat-api/main.go", "package main\n\nfunc main() {}\n");
    put(
        "docker-compose.yaml",
        "services:\n  api:\n    build: ./backend\n",
    );

    let ctx = Context::default();
    ctx.enable_accesskit();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut ui = Ui::new(PhorgeApp::new(&cc, None), ctx, shots);
    ui.app.settings.run = Default::default();
    ui.app.settings.ui.show_ai_panel = false;
    ui.app.settings.ui.show_bottom_panel = false;
    ui.app.open_project(work.clone());
    // The Symfony CLI keeps its own state in the home folder: PHP's server.
    let plain_php = |ui: &mut Ui| ui.app.apps_test_without_symfony();
    plain_php(&mut ui);
    let c = ui.ctx.clone();
    ui.settle(0.5);
    ui.check(
        ui.find("All apps ▾").is_some(),
        "the toolbar offers all apps",
    );

    let get = |port: u16| -> String {
        let Ok(mut s) = std::net::TcpStream::connect(("localhost", port)) else {
            return String::new();
        };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n");
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    };
    let id = |ui: &Ui, name: &str| {
        let all = &ui.app.apps.found.runnables;
        all.iter().find(|r| r.name == name).unwrap().id.clone()
    };
    let up = |ui: &Ui, name: &str| {
        ui.app
            .app_running(&id(ui, name))
            .is_some_and(|a| a.up.load(std::sync::atomic::Ordering::Relaxed))
    };
    let wait = |ui: &mut Ui, secs: u64, f: &dyn Fn(&Ui) -> bool| {
        let end = Instant::now() + Duration::from_secs(secs);
        while !f(ui) && Instant::now() < end {
            ui.settle(0.2);
        }
        f(ui)
    };

    // ----- all together -----
    ui.app.run_command(&c, "run.last_configuration");
    let ok = wait(&mut ui, 40, &|ui| {
        ["frontend", "backoffice", "backend"]
            .iter()
            .all(|n| up(ui, n))
    });
    ui.check(ok, "the two sites and the API answer");
    ui.shot("apps-1-running");
    let (back, front, api) = (get(43100), get(43101), get(43180));
    ui.check(back.contains("backoffice"), &format!("43100: {back:?}"));
    ui.check(front.contains("frontend"), &format!("43101: {front:?}"));
    ui.check(
        api.contains("api 77M"),
        &format!("the API runs with its .php settings: {api:?}"),
    );
    ui.check(
        !ui.app.app_alive(&id(&ui, "services")),
        "images are not built",
    );
    ui.check(ui.find("localhost:43101").is_some(), "addresses are links");
    ui.check(ui.find("running").is_some(), "states are shown");

    // ----- one at a time -----
    ui.click("Stop frontend");
    let ok = wait(&mut ui, 10, &|ui| !ui.app.app_alive(&id(ui, "frontend")));
    ui.check(ok, "frontend stops");
    ui.check(get(43101).is_empty(), "its port is free again");
    ui.check(up(&ui, "backoffice"), "the other site still runs");
    ui.check(
        ui.find("stopped").is_some(),
        "a wanted stop is not a failure",
    );
    // Its port taken by something else.
    let other = std::net::TcpListener::bind("127.0.0.1:43101").unwrap();
    ui.click("Run frontend");
    ui.settle(0.3);
    ui.check(
        ui.find("Port 43101 is already used by another program: stop it, or change the port (⚙)")
            .is_some(),
        "a taken port is explained",
    );
    ui.shot("apps-2-port-taken");
    drop(other);
    ui.click("Run frontend");
    let ok = wait(&mut ui, 20, &|ui| up(ui, "frontend"));
    ui.check(ok, "frontend starts again");
    // A command of one's own, which fails.
    let chat = id(&ui, "chat-api");
    ui.app.settings.run.apps.push(phorge_config::AppSettings {
        id: chat.clone(),
        command: "echo no database && exit 3".into(),
        ..Default::default()
    });
    ui.click("Run chat-api");
    let ok = wait(&mut ui, 10, &|ui| {
        ui.app.app_running(&chat).and_then(|a| a.exit) == Some(3)
    });
    ui.check(ok, "a failed app shows its exit code");
    ui.settle(0.3);
    ui.check(
        ui.find("failed (code 3)").is_some(),
        "the failure is in the list",
    );
    let text = ui.app.app_running(&chat).map(|a| a.term.text());
    ui.check(
        text.is_some_and(|t| t.contains("no database")),
        "its output stays",
    );
    ui.shot("apps-3-failed");

    // ----- the tools follow the file -----
    ui.app
        .open_file(&work.join("backend/src/Controller/Health.php"));
    ui.app.settings.ui.show_bottom_panel = true;
    ui.app.bottom_tab = crate::panels::BottomTab::Framework;
    let ok = wait(&mut ui, 15, &|ui| ui.find("/api/health").is_some());
    ui.check(ok, "the Symfony routes show for a backend file");
    ui.shot("apps-4-symfony");
    let php = ui.app.php_root();
    ui.check(
        php == Some(work.join("backend")),
        &format!("PHP works in {php:?}"),
    );
    let lsp = ui.app.server_root(&["composer.json"]);
    ui.check(
        lsp == Some(work.join("backend")),
        "one PHP app: its server's folder",
    );
    let lsp = ui.app.server_root(&["package.json"]);
    ui.check(lsp == Some(work.clone()), "two sites: the server sees both");
    for site in ["frontend", "backoffice"] {
        ui.app
            .open_file(&work.join(format!("{site}/app/{site}/page.tsx")));
        ui.settle(0.5);
        ui.check(
            ui.find(&format!("/{site}")).is_some(),
            "the site's own pages show",
        );
        ui.check(
            ui.app.framework.root == work.join(site),
            "the panel follows the file",
        );
        // Ctrl+click on "@/lib/title" goes to this site's file.
        if let Some(d) = ui.app.active_doc() {
            d.goto_byte(26);
        }
        ui.frames(3);
        ui.app.run_command(&c, "navigate.definition");
        ui.frames(3);
        let at = ui.app.active_doc().and_then(|d| d.doc.path.clone());
        ui.check(
            at == Some(work.join(site).join("lib").join("title.ts")),
            &format!("@/ in {site} opened {at:?}"),
        );
    }
    ui.shot("apps-5-next");
    ui.app.apps_test_edit("frontend");
    ui.settle(0.3);
    ui.shot("apps-6-edit");
    ui.key(egui::Key::Escape);

    // ----- closing -----
    ui.app.run_command(&c, "project.close");
    ui.settle(0.5);
    let left: Vec<u16> = [43100, 43101, 43180]
        .into_iter()
        .filter(|p| crate::apps::port_open(*p))
        .collect();
    ui.check(
        left.is_empty(),
        &format!("closing the project stops all: {left:?}"),
    );

    // ----- with the Symfony CLI, when there is one -----
    if std::env::var_os("PHORGE_SYMFONY").is_some() && crate::apps::on_path("symfony") {
        ui.app.open_project(work.clone());
        ui.app.start_apps(&c, &[id(&ui, "backend")]);
        let ok = wait(&mut ui, 40, &|ui| up(ui, "backend"));
        let api = get(43180);
        ui.check(
            ok && api.contains("api 77M"),
            &format!("symfony serves: {api:?}"),
        );
        ui.shot("apps-8-symfony-cli");
        ui.click("Stop backend");
        let ok = wait(&mut ui, 15, &|ui| !ui.app.app_alive(&id(ui, "backend")));
        ui.check(
            ok && !crate::apps::port_open(43180),
            "the Symfony server stops",
        );
        ui.app.run_command(&c, "project.close");
    }

    // ----- a real project, looked at only -----
    if let Some(dir) = std::env::var_os("PHORGE_LOOK_AT") {
        ui.app.settings.run = Default::default();
        ui.app.open_project(PathBuf::from(dir));
        for (r, p) in ui.app.apps.found.runnables.iter().zip(&ui.app.apps.ports) {
            println!(
                "{:<20} {:<16} {:?} all={} {}",
                r.name, r.stack, p, r.run_all, r.note
            );
        }
        ui.app.settings.ui.show_bottom_panel = true;
        ui.app.bottom_tab = crate::panels::BottomTab::Apps;
        ui.settle(1.0);
        ui.shot("apps-7-real");
        ui.check(ui.app.apps.running.is_empty(), "nothing was started there");
        // Its console, read with the PHP given (the panel's own queries).
        if let Some(php) = std::env::var_os("PHORGE_PHP") {
            ui.app.settings.php.executable = php.to_string_lossy().into_owned();
            let dir = ui.app.apps.found.modules.iter();
            let dir = dir.filter(|m| m.framework.is_some()).map(|m| m.dir.clone());
            if let Some(d) = dir.collect::<Vec<_>>().first() {
                ui.app.select_framework(d);
            }
            ui.app.bottom_tab = crate::panels::BottomTab::Framework;
            ui.settle(15.0);
            ui.shot("apps-9-real-routes");
            ui.click("bin/console commands");
            ui.settle(15.0);
            ui.shot("apps-10-real-commands");
        }
    }
    println!("\n==== several apps: {} problem(s) ====", ui.problems.len());
    for p in &ui.problems {
        println!("- {p}");
    }
    assert!(ui.problems.is_empty());
}
