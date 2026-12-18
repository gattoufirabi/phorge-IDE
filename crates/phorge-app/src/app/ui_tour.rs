//! A headless tour of the IDE: opens the example projects and every file
//! in them, runs every safe command, opens every window, switches versions,
//! themes and panels, rendering frames throughout. Collects panics and
//! notable log lines instead of stopping at the first.
//!
//! Run it in its own config folder (it changes settings):
//! `PHORGE_CONFIG_DIR=<tmp> cargo test -p phorge ui_tour -- --ignored --nocapture`

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Context, Event, Pos2, RawInput, Rect, vec2};

use super::PhorgeApp;
use crate::toolchains::Tool;

/// Commands that open native dialogs, leave the app, touch the network or
/// remotes, or start long external processes.
const SKIP: [&str; 35] = [
    "docker.compose_up",
    "docker.compose_down",
    "docker.compose_build",
    "docker.compose_logs",
    "docker.build",
    "deploy.upload_file",
    "deploy.download_file",
    "deploy.compare_file",
    "deploy.upload_project",
    "deploy.ssh",
    "api.export_postman",
    "api.export_openapi_yaml",
    "api.export_openapi_json",
    "api.export_http",
    "api.export_markdown",
    "help.check_updates",
    "file.open",
    "file.save_as",
    "project.open",
    "plugins.open_folder",
    "settings.open_themes",
    "app.quit",
    "git.pull",
    "git.push",
    "git.fetch",
    "composer.install",
    "composer.update",
    "composer.dump_autoload",
    "debug.file",
    "debug.listen",
    "test.run_with_coverage",
    "test.run_all",
    "test.rerun_failed",
    "run.last_configuration",
    "settings.edit_file",
];

struct Tour {
    app: PhorgeApp,
    ctx: Context,
    frame: eframe::Frame,
    time: f64,
    problems: Vec<String>,
    step: String,
}

impl Tour {
    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.time += 1.0 / 30.0;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.render(input);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn render(&mut self, input: RawInput) {
        let (app, frame) = (&mut self.app, &mut self.frame);
        let r = catch_unwind(AssertUnwindSafe(|| {
            let _ = self
                .ctx
                .run(input, |ctx| eframe::App::update(app, ctx, frame));
        }));
        if let Err(e) = r {
            self.problems.push(format!(
                "PANIC while rendering during `{}`: {}",
                self.step,
                panic_text(&e)
            ));
        }
    }

    /// Renders until `done` or `secs` pass.
    fn wait(&mut self, secs: f64, mut done: impl FnMut(&PhorgeApp) -> bool) {
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < secs && !done(&self.app) {
            self.frames(3);
        }
    }

    fn act(&mut self, step: &str, f: impl FnOnce(&mut PhorgeApp, &Context)) {
        self.step = step.to_owned();
        let ctx = self.ctx.clone();
        let app = &mut self.app;
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| f(app, &ctx))) {
            self.problems
                .push(format!("PANIC in `{step}`: {}", panic_text(&e)));
        }
        self.frames(4);
    }

    fn key(&mut self, key: egui::Key) {
        self.time += 0.03;
        let ev = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
            time: Some(self.time),
            events: vec![ev(true), ev(false)],
            ..Default::default()
        };
        self.render(input);
    }

    fn type_text(&mut self, text: &str) {
        self.time += 0.03;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
            time: Some(self.time),
            events: vec![Event::Text(text.to_owned())],
            ..Default::default()
        };
        self.render(input);
        self.frames(3);
    }

    /// Notifications and log lines since the last call that look wrong.
    fn collect_messages(&mut self, seen_log: &mut usize) {
        let log: Vec<String> = self.app.lsp_log.iter().skip(*seen_log).cloned().collect();
        *seen_log = self.app.lsp_log.len();
        for l in log {
            let low = l.to_lowercase();
            if [
                "panic",
                "unavailable",
                "cannot",
                "failed",
                "error:",
                "exited",
                "crash",
            ]
            .iter()
            .any(|w| low.contains(w))
            {
                self.problems.push(format!(
                    "log during `{}`: {}",
                    self.step,
                    l.chars().take(300).collect::<String>()
                ));
            }
        }
        if let Some((msg, _)) = self.app.status.take() {
            let low = msg.to_lowercase();
            if ["fail", "cannot", "error", "not a working", "panic"]
                .iter()
                .any(|w| low.contains(w))
            {
                self.problems
                    .push(format!("notification during `{}`: {msg}", self.step));
            }
        }
    }
}

fn panic_text(e: &Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_default()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        let name = e.file_name();
        if ["node_modules", "vendor", ".git", "target"]
            .iter()
            .any(|n| name == *n)
        {
            continue;
        }
        if p.is_dir() {
            copy_dir(&p, &to.join(&name));
        } else {
            std::fs::copy(&p, to.join(&name)).unwrap();
        }
    }
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            source_files(&p, out);
        } else if p.extension().is_some_and(|x| {
            [
                "php", "js", "jsx", "ts", "tsx", "go", "py", "json", "css", "md", "toml", "twig",
                "html", "env",
            ]
            .contains(&x.to_string_lossy().as_ref())
        }) || p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().contains("blade"))
        {
            out.push(p);
        }
    }
    out.sort();
}

#[test]
#[ignore = "drives the whole UI; run with PHORGE_CONFIG_DIR set"]
fn ui_tour() {
    let cfg =
        std::env::var_os("PHORGE_CONFIG_DIR").expect("set PHORGE_CONFIG_DIR to a scratch folder");
    let work = PathBuf::from(cfg).join("projects");
    let _ = std::fs::remove_dir_all(&work);
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let only = std::env::var("TOUR_ONLY").unwrap_or_default();

    let ctx = Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let app = PhorgeApp::new(&cc, None);
    let mut t = Tour {
        app,
        ctx,
        frame: eframe::Frame::_new_kittest(),
        time: 0.0,
        problems: Vec::new(),
        step: "startup".into(),
    };
    let mut seen = 0;
    t.frames(10);
    t.wait(20.0, |a| !a.toolchains_list(Tool::Php).is_empty());
    t.collect_messages(&mut seen);

    let commands: Vec<&str> = crate::commands::COMMANDS
        .iter()
        .map(|c| c.id)
        .filter(|id| !SKIP.contains(id))
        .collect();
    for demo in [
        "demo-project",
        "laravel-demo",
        "wordpress-plugin",
        "next-demo",
        "go-demo",
        "python-demo",
    ] {
        if !only.is_empty() && !only.split(',').any(|o| o == demo) {
            continue;
        }
        let root = work.join(demo);
        copy_dir(&examples.join(demo), &root);
        t.act(&format!("open project {demo}"), |a, _| {
            a.open_project(root.clone())
        });
        t.wait(8.0, |a| {
            a.framework.kind.is_some() || a.framework.js.is_some()
        });
        t.collect_messages(&mut seen);
        let mut files = Vec::new();
        source_files(&root, &mut files);
        for f in files.iter().take(12) {
            let rel = f.strip_prefix(&root).unwrap_or(f).display().to_string();
            t.act(&format!("{demo}: open {rel}"), |a, _| a.open_file(f));
            // Give the language server a moment, then type and complete.
            t.wait(6.0, |a| {
                a.docs
                    .get(a.active)
                    .is_some_and(|d| d.lsp_version.is_some())
            });
            t.type_text("\n");
            t.type_text("pr");
            t.act(&format!("{demo}: complete in {rel}"), |a, ctx| {
                a.run_command(ctx, "editor.complete")
            });
            t.wait(3.0, |_| false);
            t.collect_messages(&mut seen);
        }
        // Every command on the last opened file.
        for id in &commands {
            t.act(&format!("{demo}: command {id}"), |a, ctx| {
                a.run_command(ctx, id)
            });
            t.frames(2);
            // Close whatever modal state the command left (palette, finders).
            t.key(egui::Key::Escape);
            t.collect_messages(&mut seen);
        }
        t.wait(2.0, |_| false);
        t.collect_messages(&mut seen);
    }

    // Windows and switches.
    for tool in Tool::ALL {
        for drivers in [false, true] {
            t.act(
                &format!("Languages & Drivers: {} drivers={drivers}", tool.name()),
                |a, _| a.open_installer(Some(tool), drivers),
            );
            t.wait(12.0, |a| !a.installer_busy());
            t.collect_messages(&mut seen);
        }
    }
    t.act("close installer", |a, _| a.installer.open = false);
    for tool in Tool::ALL {
        for tc in t.app.toolchains_list(tool) {
            t.act(
                &format!("switch {} to {}", tool.name(), tc.version),
                |a, ctx| {
                    a.apply_tool_pick(
                        ctx,
                        super::toolchain_ui::ToolPick::Use(tool, tc.path.clone()),
                    );
                },
            );
            t.wait(3.0, |_| false);
            t.collect_messages(&mut seen);
        }
    }
    for level in ["8.1", "", "8.5"] {
        t.act(&format!("PHP level {level:?}"), |a, ctx| {
            a.apply_tool_pick(ctx, super::toolchain_ui::ToolPick::Level(level.to_owned()));
        });
    }
    let themes: Vec<String> = t.app.themes.iter().map(|th| th.name.clone()).collect();
    for th in themes {
        t.act(&format!("theme {th}"), |a, ctx| {
            a.settings.theme = th.clone();
            a.settings_changed(ctx);
        });
    }
    for (name, classic) in [("classic layout", true), ("compact layout", false)] {
        t.act(name, |a, ctx| {
            a.settings.ui.classic_layout = classic;
            a.settings_changed(ctx);
        });
    }
    t.act("plugins window", |a, ctx| {
        a.run_command(ctx, "plugins.manage")
    });
    t.act("settings window", |a, ctx| {
        a.run_command(ctx, "settings.open")
    });
    t.frames(20);
    t.act("close project", |a, ctx| {
        a.run_command(ctx, "project.close")
    });
    t.frames(10);
    t.collect_messages(&mut seen);

    println!("\n==== UI tour: {} problem(s) ====", t.problems.len());
    for p in &t.problems {
        println!("- {p}");
    }
}
