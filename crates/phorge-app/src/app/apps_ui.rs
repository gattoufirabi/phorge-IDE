//! The Apps panel: every app of the project with ▶ / ■, its address and its
//! own terminal. Also decides which app the other tools work on.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{Color32, Context, RichText, ScrollArea, Ui};
use phorge_config::AppSettings;

use super::{BottomTab, PhorgeApp, theme};
use crate::apps::{self, Found, Launch, Runnable, Tools};
use crate::tasks;
use crate::terminal::Terminal;
use crate::toolchains::Tool;

const GREEN: Color32 = Color32::from_rgb(0x5f, 0xb8, 0x65);
const AMBER: Color32 = Color32::from_rgb(0xd0, 0xa0, 0x4c);

/// What the toolbar's ▶ starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Pick {
    All,
    One(String),
}

#[derive(Default)]
pub(super) struct AppsState {
    pub(super) found: Found,
    /// The ports of `found.runnables`, all different.
    pub(super) ports: Vec<Option<u16>>,
    tools: Tools,
    pub(super) running: Vec<RunningApp>,
    pub(super) selected: Option<String>,
    pub(super) pick: Option<Pick>,
    /// Why an app could not start.
    problems: std::collections::HashMap<String, String>,
    pub(super) edit: Option<Edit>,
}

/// The "how it runs" window.
pub(super) struct Edit {
    id: String,
    command: String,
    port: String,
    env: String,
    run_all: bool,
}

pub(super) struct RunningApp {
    pub(super) id: String,
    pub(super) term: Terminal,
    /// Something answers on its port.
    pub(super) up: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    pub(super) exit: Option<u32>,
    stopping: Option<Instant>,
    /// Asked to stop by the user, so its exit is not a failure.
    stopped: bool,
    answered: bool,
    restart: bool,
    /// `docker compose up`: its folder. Containers outlive the command.
    compose: Option<PathBuf>,
}

impl RunningApp {
    pub(super) fn alive(&self) -> bool {
        self.exit.is_none()
    }

    /// Ctrl+C first, so it can clean up; `tick` ends it if it does not.
    fn stop(&mut self) {
        if self.alive() && self.stopping.is_none() {
            self.term.interrupt();
            self.stopping = Some(Instant::now());
            self.stopped = true;
        }
    }

    /// True once the process has ended.
    fn tick(&mut self) -> bool {
        if !self.alive() {
            return false;
        }
        if let Some(code) = self.term.exit_code() {
            self.exit = Some(code);
            self.stopping = None;
            self.done.store(true, Ordering::Relaxed);
            self.up.store(false, Ordering::Relaxed);
            return true;
        }
        if let Some(since) = self.stopping {
            // cmd asks "Terminate batch job (Y/N)?" for .cmd launchers.
            if cfg!(windows) && !self.answered && since.elapsed() > Duration::from_millis(500) {
                self.answered = true;
                self.term.run_line("y");
            }
            // Containers get the time Docker gives them.
            let grace = if self.compose.is_some() { 20 } else { 4 };
            if since.elapsed() > Duration::from_secs(grace) {
                self.term.kill_tree();
            }
        }
        false
    }
}

impl Drop for RunningApp {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if !self.alive() {
            return;
        }
        self.term.kill_tree();
        if let Some(dir) = &self.compose {
            let mut cmd = tasks::shell("docker compose stop");
            tasks::no_window(&mut cmd);
            let _ = cmd.current_dir(dir).spawn();
        }
    }
}

/// `up` follows whether the port answers, until `done`.
fn watch_port(port: u16, up: Arc<AtomicBool>, done: Arc<AtomicBool>, ctx: Context) {
    std::thread::spawn(move || {
        while !done.load(Ordering::Relaxed) {
            let now = apps::port_open(port);
            if up.swap(now, Ordering::Relaxed) != now {
                ctx.request_repaint();
            }
            std::thread::sleep(Duration::from_millis(if now { 3000 } else { 600 }));
        }
    });
}

impl PhorgeApp {
    // ----- which app the tools work on -------------------------------------

    /// Finds the project's apps again (opened, refreshed, plugins changed).
    pub(super) fn detect_apps(&mut self) {
        self.apps.found = self
            .project
            .as_ref()
            .map(|p| apps::scan(&p.root, &p.tree.files, &self.plugins))
            .unwrap_or_default();
        self.apps.tools = Tools {
            php: self.settings.php.executable.clone(),
            go: self.tool_exe(Tool::Go),
            python: self.tool_exe(Tool::Python),
            symfony_cli: apps::on_path("symfony"),
        };
        let settings = &self.settings.run.apps;
        self.apps.ports = apps::assign_ports(&self.apps.found.runnables, |id| {
            settings
                .iter()
                .find(|a| a.id == id && a.port != 0)
                .map(|a| a.port)
        });
        let known = |id: &str| self.apps.found.runnables.iter().any(|r| r.id == id);
        if self.apps.selected.as_deref().is_some_and(|id| !known(id)) {
            self.apps.selected = None;
        }
        if matches!(&self.apps.pick, Some(Pick::One(id)) if !known(id)) {
            self.apps.pick = None;
        }
    }

    /// A project was opened or closed: other apps, nothing running.
    pub(super) fn reset_apps(&mut self) {
        self.apps = AppsState::default();
        self.detect_apps();
        // Several apps: ▶ starts them, unless the user made configurations.
        if self.apps.found.runnables.len() > 1 && self.settings.run.configurations.is_empty() {
            self.apps.pick = Some(Pick::All);
        }
    }

    /// The app folder holding `file` (the deepest one).
    pub(super) fn module_of(&self, file: &Path) -> Option<&apps::Module> {
        self.apps
            .found
            .modules
            .iter()
            .filter(|m| file.starts_with(&m.dir))
            .max_by_key(|m| m.dir.components().count())
    }

    /// The folder a tool should work in: the active file's app when `fits`,
    /// else the framework panel's app, any app that fits, the project.
    pub(super) fn tool_root(&self, fits: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        let root = &self.project.as_ref()?.root;
        let file = self
            .docs
            .get(self.active)
            .and_then(|d| d.doc.path.as_deref());
        let own = file
            .into_iter()
            .flat_map(Path::ancestors)
            .skip(1)
            .take_while(|d| d.starts_with(root));
        let modules = self.apps.found.modules.iter().map(|m| m.dir.as_path());
        Some(
            own.chain([self.framework.root.as_path()])
                .filter(|d| d.starts_with(root))
                .chain([root.as_path()])
                .chain(modules)
                .find(|d| fits(d))
                .unwrap_or(root)
                .to_path_buf(),
        )
    }

    /// Where Composer, PHPUnit and PHPStan run.
    pub(super) fn php_root(&self) -> Option<PathBuf> {
        self.tool_root(|d| d.join("composer.json").is_file())
    }

    /// Same, for a given file.
    pub(super) fn php_root_of(&self, file: &Path) -> Option<PathBuf> {
        let root = &self.project.as_ref()?.root;
        file.ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(root))
            .find(|d| d.join("composer.json").is_file())
            .map(Path::to_path_buf)
            .or_else(|| self.php_root())
    }

    /// The folder a language server works on: the only app with one of its
    /// project files, or the whole project when there are several.
    pub(super) fn server_root(&self, markers: &[&str]) -> Option<PathBuf> {
        let root = self.project.as_ref()?.root.clone();
        let has = |d: &Path| markers.iter().any(|m| d.join(m).is_file());
        if has(&root) {
            return Some(root);
        }
        let mut dirs: Vec<&PathBuf> = Vec::new();
        for m in &self.apps.found.modules {
            if has(&m.dir) && !dirs.iter().any(|d| m.dir.starts_with(d)) {
                dirs.push(&m.dir);
            }
        }
        Some(match dirs[..] {
            [only] => only.clone(),
            _ => root,
        })
    }

    // ----- running ---------------------------------------------------------

    fn runnable(&self, id: &str) -> Option<(Runnable, Option<u16>)> {
        let i = self.apps.found.runnables.iter().position(|r| r.id == id)?;
        Some((
            self.apps.found.runnables[i].clone(),
            self.apps.ports.get(i).copied().flatten(),
        ))
    }

    fn app_settings(&self, id: &str) -> Option<&AppSettings> {
        self.settings.run.apps.iter().find(|a| a.id == id)
    }

    fn app_command(&self, r: &Runnable, port: Option<u16>) -> String {
        match self.app_settings(&r.id).map(|a| a.command.trim()) {
            Some(c) if !c.is_empty() => {
                c.replace("{port}", &port.map(|p| p.to_string()).unwrap_or_default())
            }
            _ => apps::command(r, port, &self.apps.tools),
        }
    }

    pub(super) fn in_run_all(&self, r: &Runnable) -> bool {
        self.app_settings(&r.id)
            .and_then(|a| a.run_all)
            .unwrap_or(r.run_all)
    }

    pub(super) fn app_running(&self, id: &str) -> Option<&RunningApp> {
        self.apps.running.iter().find(|a| a.id == id)
    }

    pub(super) fn app_alive(&self, id: &str) -> bool {
        self.app_running(id).is_some_and(RunningApp::alive)
    }

    pub(super) fn any_app_alive(&self) -> bool {
        self.apps.running.iter().any(RunningApp::alive)
    }

    fn save_all_for_run(&mut self, ctx: &Context) {
        for k in 0..self.docs.len() {
            if self.docs[k].doc.is_dirty() && self.docs[k].doc.path.is_some() {
                self.save_doc(k, ctx);
            }
        }
    }

    fn show_apps(&mut self) {
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Apps;
    }

    pub(super) fn start_apps(&mut self, ctx: &Context, ids: &[String]) {
        self.save_all_for_run(ctx);
        self.show_apps();
        let todo: Vec<(Runnable, Option<u16>)> = ids
            .iter()
            .filter(|id| !self.app_alive(id))
            .filter_map(|id| self.runnable(id))
            .collect();
        // All ports at once: a silent port takes a moment to say so.
        let busy: Vec<bool> = std::thread::scope(|s| {
            let checks: Vec<_> = todo
                .iter()
                .map(|(_, port)| s.spawn(move || port.is_some_and(apps::port_open)))
                .collect();
            checks
                .into_iter()
                .map(|c| c.join().unwrap_or(false))
                .collect()
        });
        for ((r, port), busy) in todo.into_iter().zip(busy) {
            self.apps.running.retain(|a| a.id != r.id);
            let result = match port.filter(|_| busy) {
                Some(p) => Err(format!(
                    "Port {p} is already used by another program: stop it, or change the port (⚙)"
                )),
                None => self.spawn_app(ctx, &r, port),
            };
            match result {
                Ok(app) => {
                    self.apps.problems.remove(&r.id);
                    self.apps.running.push(app);
                }
                Err(e) => {
                    self.apps.problems.insert(r.id, e);
                }
            }
        }
        if let [id] = ids {
            self.apps.selected = Some(id.clone());
        } else if self.apps.selected.is_none() {
            self.apps.selected = self.apps.running.first().map(|a| a.id.clone());
        }
    }

    fn spawn_app(
        &self,
        ctx: &Context,
        r: &Runnable,
        port: Option<u16>,
    ) -> Result<RunningApp, String> {
        let line = self.app_command(r, port);
        let mut env: Vec<(String, std::ffi::OsString)> = vec![("BROWSER".into(), "none".into())];
        env.extend(self.tool_path_env().map(|p| ("PATH".to_owned(), p)));
        env.extend(port.map(|p| ("PORT".to_owned(), p.to_string().into())));
        // The Symfony CLI picks its own PHP, from the PATH.
        let php = if r.launch == Launch::Symfony && self.apps.tools.symfony_cli {
            "php"
        } else {
            &self.apps.tools.php
        };
        env.extend(apps::php_env(&r.dir, php));
        if let Some(a) = self.app_settings(&r.id) {
            env.extend(
                tasks::parse_env(&a.env)
                    .into_iter()
                    .map(|(k, v)| (k, v.into())),
            );
        }
        let mut term = Terminal::spawn_line(&line, &r.dir, &env, ctx.clone())
            .map_err(|e| format!("Cannot start `{line}`: {e}"))?;
        term.id = egui::Id::new(("app-terminal", &r.id));
        term.request_focus = false;
        let (up, done) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        if let Some(p) = port {
            watch_port(p, up.clone(), done.clone(), ctx.clone());
        }
        Ok(RunningApp {
            id: r.id.clone(),
            term,
            up,
            done,
            exit: None,
            stopping: None,
            stopped: false,
            answered: false,
            restart: false,
            compose: (r.launch == Launch::Compose).then(|| r.dir.clone()),
        })
    }

    pub(super) fn stop_app(&mut self, id: &str) {
        for a in self.apps.running.iter_mut().filter(|a| a.id == id) {
            a.restart = false;
            a.stop();
        }
    }

    fn restart_app(&mut self, ctx: &Context, id: &str) {
        match self
            .apps
            .running
            .iter_mut()
            .find(|a| a.id == id && a.alive())
        {
            Some(a) => {
                a.restart = true;
                a.stop();
            }
            None => self.start_apps(ctx, &[id.to_owned()]),
        }
    }

    pub(super) fn run_all_apps(&mut self, ctx: &Context) {
        let ids: Vec<String> = self
            .apps
            .found
            .runnables
            .iter()
            .filter(|r| self.in_run_all(r))
            .map(|r| r.id.clone())
            .collect();
        if ids.is_empty() {
            return self.notify("No app to run was found in this project".into());
        }
        self.start_apps(ctx, &ids);
    }

    pub(super) fn stop_all_apps(&mut self) {
        for a in &mut self.apps.running {
            a.restart = false;
            a.stop();
        }
    }

    /// Runs what the toolbar shows; false when no app is picked there.
    pub(super) fn run_picked_app(&mut self, ctx: &Context) -> bool {
        match self.apps.pick.clone() {
            Some(Pick::All) => self.run_all_apps(ctx),
            Some(Pick::One(id)) => self.start_apps(ctx, &[id]),
            None => return false,
        }
        true
    }

    pub(super) fn app_name(&self, id: &str) -> String {
        self.runnable(id).map(|(r, _)| r.name).unwrap_or_default()
    }

    /// Palette entries: (command id, label).
    pub(super) fn app_commands(&self) -> Vec<(String, String)> {
        self.apps
            .found
            .runnables
            .iter()
            .enumerate()
            .map(|(i, r)| (format!("app.run.{i}"), format!("Run app: {}", r.name)))
            .collect()
    }

    pub(super) fn apps_command(&mut self, ctx: &Context, id: &str) -> bool {
        match id {
            "apps.run_all" => self.run_all_apps(ctx),
            "apps.stop_all" => self.stop_all_apps(),
            "view.apps" => self.show_tab(BottomTab::Apps),
            _ => {
                let Some(r) = id
                    .strip_prefix("app.run.")
                    .and_then(|i| self.apps.found.runnables.get(i.parse::<usize>().ok()?))
                else {
                    return false;
                };
                let id = r.id.clone();
                self.start_apps(ctx, &[id]);
            }
        }
        true
    }

    /// Every frame: notices what ended, finishes stops and restarts.
    pub(super) fn tick_apps(&mut self, ctx: &Context) {
        let mut again = Vec::new();
        let mut failed = Vec::new();
        for a in &mut self.apps.running {
            if a.tick() {
                if a.restart {
                    again.push(a.id.clone());
                } else if !a.stopped && a.exit != Some(0) {
                    failed.push(a.id.clone());
                }
            }
        }
        for id in failed {
            let name = self.app_name(&id);
            self.notify(format!("{name} stopped with an error (see Apps)"));
        }
        for id in again {
            self.start_apps(ctx, &[id]);
        }
        if self.any_app_alive() {
            let stopping = self.apps.running.iter().any(|a| a.stopping.is_some());
            ctx.request_repaint_after(Duration::from_millis(if stopping { 200 } else { 1000 }));
        }
    }

    // ----- the panel -------------------------------------------------------

    pub(super) fn apps_tab(&mut self, ui: &mut Ui) {
        if self.apps.found.runnables.is_empty() {
            ui.weak("No app to run was found in this project. Phorge looks for package.json scripts, Symfony, Laravel, WordPress, PHP, Go, Rust, Django, FastAPI, Flask and Docker Compose.");
            return;
        }
        let ctx = ui.ctx().clone();
        egui::SidePanel::left("apps-list")
            .resizable(true)
            .default_width(430.0)
            .width_range(260.0..=700.0)
            .show_inside(ui, |ui| self.apps_list(ui, &ctx));
        let shown = self
            .apps
            .selected
            .clone()
            .or_else(|| self.apps.running.first().map(|a| a.id.clone()));
        let (fg, bg) = (
            theme::c32(self.theme.ui.text),
            theme::c32(self.theme.ui.editor_background),
        );
        let size = self.settings.editor.font_size;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                match self
                    .apps
                    .running
                    .iter_mut()
                    .find(|a| Some(&a.id) == shown.as_ref())
                {
                    Some(a) => a.term.show(ui, size, fg, bg),
                    None => {
                        ui.centered_and_justified(|ui| {
                            ui.weak("Its output shows here once it runs.");
                        });
                    }
                }
            });
    }

    fn apps_list(&mut self, ui: &mut Ui, ctx: &Context) {
        enum Act {
            Start(String),
            Stop(String),
            Restart(String),
            Install(PathBuf, String),
            Terminal(PathBuf),
            Edit(String),
            RunAll,
            StopAll,
        }
        let mut act = None;
        let alive = self.any_app_alive();
        ui.horizontal(|ui| {
            if ui
                .button(RichText::new("▶ Run all").color(GREEN))
                .on_hover_text("Starts every ticked app")
                .clicked()
            {
                act = Some(Act::RunAll);
            }
            if ui
                .add_enabled(alive, egui::Button::new("⏹ Stop all"))
                .clicked()
            {
                act = Some(Act::StopAll);
            }
        });
        ui.separator();
        let root = self.project.as_ref().map(|p| p.root.clone());
        let mut tick: Option<(String, bool)> = None;
        ScrollArea::vertical()
            .id_salt("apps")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, r) in self.apps.found.runnables.clone().iter().enumerate() {
                    let port = self.apps.ports.get(i).copied().flatten();
                    let run = self.app_running(&r.id);
                    let on = run.is_some_and(RunningApp::alive);
                    let error = theme::c32(self.theme.ui.error);
                    let (color, state) = match run {
                        Some(a) if a.stopping.is_some() => (AMBER, "stopping…".to_owned()),
                        Some(a) if on && a.up.load(Ordering::Relaxed) => {
                            (GREEN, "running".to_owned())
                        }
                        Some(_) if on && port.is_some() => (AMBER, "starting…".to_owned()),
                        Some(_) if on => (GREEN, "running".to_owned()),
                        Some(a) if a.stopped || a.exit == Some(0) => {
                            (Color32::GRAY, "stopped".to_owned())
                        }
                        Some(a) => (error, format!("failed (code {})", a.exit.unwrap_or(1))),
                        None => (Color32::GRAY, String::new()),
                    };
                    ui.horizontal(|ui| {
                        let mut all = self.in_run_all(r);
                        let tip = if r.note.is_empty() {
                            "Part of \"Run all\"".to_owned()
                        } else {
                            format!("Part of \"Run all\" ({})", r.note)
                        };
                        if ui.checkbox(&mut all, "").on_hover_text(tip).changed() {
                            tick = Some((r.id.clone(), all));
                        }
                        let (glyph, verb) = if on {
                            (RichText::new("⏹"), "Stop")
                        } else {
                            (RichText::new("▶").color(GREEN), "Run")
                        };
                        let what = format!("{verb} {}", r.name);
                        let b = ui.small_button(glyph).on_hover_text(&what);
                        // Named for screen readers.
                        b.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &what)
                        });
                        if b.clicked() {
                            act = Some(if on {
                                Act::Stop(r.id.clone())
                            } else {
                                Act::Start(r.id.clone())
                            });
                        }
                        ui.label(RichText::new("●").color(color));
                        let selected = self.apps.selected.as_ref() == Some(&r.id);
                        if ui
                            .selectable_label(selected, RichText::new(&r.name).strong())
                            .on_hover_text(format!(
                                "{}\n{}",
                                self.app_command(r, port),
                                r.dir.display()
                            ))
                            .clicked()
                        {
                            self.apps.selected = Some(r.id.clone());
                        }
                        ui.weak(&r.stack);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.menu_button("⚙", |ui| {
                                if ui.button("How it runs…").clicked() {
                                    act = Some(Act::Edit(r.id.clone()));
                                    ui.close();
                                }
                                if on && ui.button("Restart").clicked() {
                                    act = Some(Act::Restart(r.id.clone()));
                                    ui.close();
                                }
                                if ui.button("Open a terminal here").clicked() {
                                    act = Some(Act::Terminal(r.dir.clone()));
                                    ui.close();
                                }
                            });
                            match port {
                                Some(p) if on => {
                                    ui.hyperlink_to(
                                        format!("localhost:{p}"),
                                        format!("http://localhost:{p}"),
                                    );
                                }
                                Some(p) => {
                                    ui.weak(format!(":{p}"));
                                }
                                None => {}
                            }
                            ui.colored_label(color, state);
                        });
                    });
                    if let Some(e) = self.apps.problems.get(&r.id).filter(|_| !on) {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(26.0);
                            ui.colored_label(error, e);
                        });
                    }
                    let composer = &self.settings.php.composer;
                    if let Some(cmd) = root
                        .as_deref()
                        .filter(|_| !on)
                        .and_then(|root| apps::missing_deps(r, root, composer))
                    {
                        ui.horizontal(|ui| {
                            ui.add_space(26.0);
                            ui.colored_label(AMBER, "Dependencies are not installed.");
                            if ui.small_button(&cmd).clicked() {
                                act = Some(Act::Install(r.dir.clone(), cmd));
                            }
                        });
                    }
                }
            });
        if let Some((id, all)) = tick {
            self.change_app(ctx, &id, |a| a.run_all = Some(all));
        }
        match act {
            Some(Act::Start(id)) => self.start_apps(ctx, &[id]),
            Some(Act::Stop(id)) => self.stop_app(&id),
            Some(Act::Restart(id)) => self.restart_app(ctx, &id),
            Some(Act::Install(dir, cmd)) => self.run_in_terminal(cmd, dir),
            Some(Act::Terminal(dir)) => self.run_in_terminal(String::new(), dir),
            Some(Act::Edit(id)) => self.edit_app(&id),
            Some(Act::RunAll) => self.run_all_apps(ctx),
            Some(Act::StopAll) => self.stop_all_apps(),
            None => {}
        }
    }

    /// Changes an app's settings; entries that change nothing are dropped.
    fn change_app(&mut self, ctx: &Context, id: &str, f: impl FnOnce(&mut AppSettings)) {
        let mut a = self.app_settings(id).cloned().unwrap_or(AppSettings {
            id: id.to_owned(),
            ..Default::default()
        });
        f(&mut a);
        if let Some((r, _)) = self.runnable(id)
            && a.run_all == Some(r.run_all)
        {
            a.run_all = None;
        }
        let list = &mut self.settings.run.apps;
        list.retain(|x| x.id != id);
        if a.port != 0 || !a.command.is_empty() || !a.env.is_empty() || a.run_all.is_some() {
            list.push(a);
        }
        self.settings_changed(ctx);
        self.detect_apps();
    }

    fn edit_app(&mut self, id: &str) {
        let Some((r, _)) = self.runnable(id) else {
            return;
        };
        let a = self.app_settings(id).cloned().unwrap_or_default();
        self.apps.edit = Some(Edit {
            id: id.to_owned(),
            command: a.command,
            port: if a.port == 0 {
                String::new()
            } else {
                a.port.to_string()
            },
            env: a.env.join("\n"),
            run_all: self.in_run_all(&r),
        });
    }

    pub(super) fn app_edit_window(&mut self, ctx: &Context) {
        let Some(mut e) = self.apps.edit.take() else {
            return;
        };
        let Some((r, port)) = self.runnable(&e.id) else {
            return;
        };
        let detected = apps::command(&r, port, &self.apps.tools);
        let (mut open, mut save, mut reset) = (true, false, false);
        egui::Window::new(format!("How {} runs", r.name))
            .id(egui::Id::new("app-edit"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                egui::Grid::new("app-edit").num_columns(2).show(ui, |ui| {
                    ui.label("Command");
                    ui.add(
                        egui::TextEdit::singleline(&mut e.command)
                            .hint_text(&detected)
                            .desired_width(340.0),
                    )
                    .on_hover_text("{port} stands for the port. Empty: what Phorge detected.");
                    ui.end_row();
                    ui.label("Port");
                    ui.add(
                        egui::TextEdit::singleline(&mut e.port)
                            .hint_text(port.map_or("none".into(), |p| p.to_string()))
                            .desired_width(80.0),
                    );
                    ui.end_row();
                    ui.label("Environment");
                    ui.add(
                        egui::TextEdit::multiline(&mut e.env)
                            .hint_text("KEY=value, one per line")
                            .desired_rows(3)
                            .desired_width(340.0),
                    );
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut e.run_all, "Start with \"Run all\"");
                    ui.end_row();
                });
                let bad =
                    !e.port.trim().is_empty() && !e.port.trim().parse::<u16>().is_ok_and(|p| p > 0);
                if bad {
                    ui.colored_label(
                        theme::c32(self.theme.ui.error),
                        "The port is a number from 1 to 65535.",
                    );
                }
                ui.weak("Saved in Phorge's settings, not in the project.");
                ui.horizontal(|ui| {
                    save = ui.add_enabled(!bad, egui::Button::new("Save")).clicked();
                    reset = ui.button("Use what was detected").clicked();
                });
            });
        let id = e.id.clone();
        if reset {
            self.change_app(ctx, &id, |a| {
                *a = AppSettings {
                    id: id.clone(),
                    ..Default::default()
                };
            });
        } else if save {
            self.change_app(ctx, &id, |a| {
                a.command = e.command.trim().to_owned();
                a.port = e.port.trim().parse().unwrap_or(0);
                a.env = e
                    .env
                    .lines()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .collect();
                a.run_all = Some(e.run_all);
            });
        } else if open {
            self.apps.edit = Some(e);
        }
    }
}

#[cfg(test)]
impl PhorgeApp {
    pub(super) fn apps_test_without_symfony(&mut self) {
        self.apps.tools.symfony_cli = false;
    }

    pub(super) fn apps_test_edit(&mut self, name: &str) {
        let r = self.apps.found.runnables.iter().find(|r| r.name == name);
        let id = r.map(|r| r.id.clone()).unwrap_or_default();
        self.edit_app(&id);
    }
}
