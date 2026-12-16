//! The framework tool window (Laravel, Symfony, WordPress) and framework
//! string navigation.

use std::path::PathBuf;

use egui::{Color32, RichText, ScrollArea, Ui};

use super::PhorgeApp;
use crate::framework::{
    ConsoleCommand, Framework, FrameworkResult, Hook, HookUse, Model, RouteList, Service, Target,
};
use crate::panels::BottomTab;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum View {
    #[default]
    Routes,
    Models,
    Services,
    Hooks,
    Commands,
}

impl View {
    fn all(fw: Framework) -> &'static [View] {
        match fw {
            Framework::Laravel => &[View::Routes, View::Models, View::Commands],
            Framework::Symfony => &[View::Routes, View::Services, View::Commands],
            Framework::WordPress => &[View::Hooks],
        }
    }

    fn label(self, fw: Framework) -> String {
        match self {
            View::Routes => "Routes".into(),
            View::Models => "Models".into(),
            View::Services => "Services".into(),
            View::Hooks => "Hooks".into(),
            View::Commands => format!("{} commands", fw.console()),
        }
    }
}

#[derive(Default)]
pub(super) struct FrameworkState {
    pub(super) kind: Option<Framework>,
    view: View,
    filter: String,
    routes: Option<RouteList>,
    commands: Option<Result<Vec<ConsoleCommand>, String>>,
    models: Option<Vec<Model>>,
    services: Option<Result<Vec<Service>, String>>,
    hooks: Option<Vec<Hook>>,
    /// A hook whose usages to list once the hooks are scanned.
    pending_hook: Option<String>,
    loading: bool,
    args: String,
}

impl PhorgeApp {
    pub(super) fn detect_framework(&mut self) {
        let kind = self
            .project
            .as_ref()
            .and_then(|p| crate::framework::detect(&p.root));
        let view = kind.map_or(View::Routes, |k| View::all(k)[0]);
        self.framework = FrameworkState {
            kind,
            view,
            ..FrameworkState::default()
        };
    }

    pub(super) fn on_framework(&mut self, r: FrameworkResult) {
        self.framework.loading = false;
        match r {
            FrameworkResult::Routes(r) => self.framework.routes = Some(r),
            FrameworkResult::Commands(c) => self.framework.commands = Some(c),
            FrameworkResult::Models(m) => self.framework.models = Some(m),
            FrameworkResult::Services(s) => self.framework.services = Some(s),
            FrameworkResult::Hooks(h) => {
                self.framework.hooks = Some(h);
                if let Some(name) = self.framework.pending_hook.take() {
                    self.show_hook_usages(&name);
                }
            }
        }
    }

    pub(super) fn open_target(&mut self, t: Target) {
        self.push_nav();
        self.open_file(&t.path);
        let Some(needle) = t.needle else { return };
        if let Some(od) = self.active_doc()
            && let Some(i) = od.doc.text.find(&needle)
        {
            od.goto_byte(i);
        }
    }

    fn start_hook_scan(&mut self) {
        if self.framework.loading {
            return;
        }
        let Some(p) = &self.project else { return };
        self.framework.loading = true;
        crate::framework::load_hooks(&self.tasks_tx, p.tree.files.clone());
    }

    fn show_hook_usages(&mut self, name: &str) {
        let Some(hooks) = &self.framework.hooks else {
            self.framework.pending_hook = Some(name.to_owned());
            return self.start_hook_scan();
        };
        let places: Vec<(PathBuf, usize)> = hooks
            .iter()
            .filter(|h| h.name == name)
            .map(|h| (h.file.clone(), h.line))
            .collect();
        self.show_places(format!("hook '{name}'"), "WordPress hook scan", &places);
    }

    /// Ctrl+click / Go to Declaration: framework strings first, then the
    /// language server.
    pub(super) fn goto_declaration(&mut self) {
        if self.framework.kind == Some(Framework::WordPress)
            && let Some(name) = self
                .docs
                .get(self.active)
                .and_then(|od| crate::framework::hook_at(&od.doc.text, od.cursor_byte()))
        {
            return self.show_hook_usages(&name);
        }
        let root = self.project.as_ref().map(|p| p.root.clone());
        let target = root.zip(self.docs.get(self.active)).and_then(|(root, od)| {
            crate::framework::string_target(
                self.framework.kind,
                &root,
                &od.doc.text,
                od.cursor_byte(),
            )
        });
        match target {
            Some(t) => self.open_target(t),
            None => self.request_definition(),
        }
    }

    fn console(&mut self, args: Vec<String>) {
        let (Some(root), Some(fw)) = (
            self.project.as_ref().map(|p| p.root.clone()),
            self.framework.kind,
        ) else {
            return;
        };
        let script = root.join(fw.console()).display().to_string();
        let mut base = vec![script];
        base.extend(args);
        self.run_output.clear();
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Run;
        let php = self.settings.php.executable.clone();
        crate::testing::run_composer(
            &self.tasks_tx,
            root,
            php.clone(),
            base,
            &[],
            self.interp(),
            php,
        );
    }

    pub(super) fn framework_tab(&mut self, ui: &mut Ui) {
        let Some(fw) = self.framework.kind else {
            ui.weak("No Laravel, Symfony or WordPress project detected.");
            return;
        };
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        let php = self.settings.php.executable.clone();
        let interp = self.interp();
        let views = View::all(fw);
        if !views.contains(&self.framework.view) {
            self.framework.view = views[0];
        }
        let mut reload = false;
        {
            let st = &mut self.framework;
            ui.horizontal(|ui| {
                ui.label(RichText::new(fw.name()).strong());
                for v in views {
                    ui.selectable_value(&mut st.view, *v, v.label(fw));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut st.filter)
                        .hint_text("filter")
                        .desired_width(200.0),
                );
                reload = ui.button("⟳").on_hover_text("Reload").clicked();
                if st.loading {
                    ui.spinner();
                }
            });
        }
        ui.separator();
        let st = &mut self.framework;
        let needs = match st.view {
            View::Routes => st.routes.is_none(),
            View::Commands => st.commands.is_none(),
            View::Models => st.models.is_none(),
            View::Services => st.services.is_none(),
            View::Hooks => st.hooks.is_none(),
        };
        if (reload || needs) && !st.loading {
            st.loading = true;
            match st.view {
                View::Routes => {
                    crate::framework::load_routes(&self.tasks_tx, root.clone(), php, fw, interp)
                }
                View::Commands => {
                    crate::framework::load_commands(&self.tasks_tx, root.clone(), php, fw, interp)
                }
                View::Models => crate::framework::load_models(&self.tasks_tx, root.clone()),
                View::Services => {
                    crate::framework::load_services(&self.tasks_tx, root.clone(), php, interp)
                }
                View::Hooks => {
                    let files = self
                        .project
                        .as_ref()
                        .map(|p| p.tree.files.clone())
                        .unwrap_or_default();
                    crate::framework::load_hooks(&self.tasks_tx, files);
                }
            }
        }
        let st = &mut self.framework;
        let filter = st.filter.to_lowercase();
        let matches = |fields: &[&str]| {
            filter.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(&filter))
        };
        let mut open: Option<Target> = None;
        let mut run: Option<Vec<String>> = None;
        let mut query: Option<String> = None;
        let mut jump: Option<(PathBuf, usize)> = None;
        match st.view {
            View::Routes => match &st.routes {
                None => {
                    ui.weak("Loading routes…");
                }
                Some(Err(e)) => {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                }
                Some(Ok((routes, note))) => {
                    if let Some(n) = note {
                        ui.weak(n);
                    }
                    ScrollArea::both()
                        .id_salt("fw-routes")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Grid::new("routes")
                                .striped(true)
                                .num_columns(4)
                                .show(ui, |ui| {
                                    for h in ["Method", "URI", "Name", "Action"] {
                                        ui.label(RichText::new(h).strong());
                                    }
                                    ui.end_row();
                                    for r in routes.iter().filter(|r| {
                                        matches(&[&r.uri, &r.name, &r.action, &r.method])
                                    }) {
                                        let color = match r.method.split('|').next().unwrap_or("") {
                                            "GET" => Color32::from_rgb(0x6a, 0xb0, 0x4c),
                                            "POST" => Color32::from_rgb(0xd0, 0xa0, 0x4c),
                                            "DELETE" => Color32::from_rgb(0xd0, 0x5c, 0x5c),
                                            _ => Color32::from_rgb(0x5c, 0x9c, 0xd0),
                                        };
                                        ui.label(RichText::new(&r.method).monospace().color(color));
                                        ui.label(RichText::new(&r.uri).monospace());
                                        ui.label(&r.name);
                                        match crate::framework::controller_target(&root, &r.action)
                                        {
                                            Some(t) => {
                                                if ui.link(&r.action).clicked() {
                                                    open = Some(t);
                                                }
                                            }
                                            None => {
                                                ui.weak(&r.action);
                                            }
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                }
            },
            View::Models => match &st.models {
                None => {
                    ui.weak("Scanning models…");
                }
                Some(models) if models.is_empty() => {
                    ui.weak("No Eloquent models found under app/.");
                }
                Some(models) => {
                    ScrollArea::vertical()
                        .id_salt("fw-models")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for m in models.iter().filter(|m| matches(&[&m.class, &m.table])) {
                                ui.horizontal(|ui| {
                                    if ui.link(RichText::new(&m.class).strong()).clicked() {
                                        open = Some(Target {
                                            path: m.file.clone(),
                                            needle: None,
                                        });
                                    }
                                    ui.weak("table");
                                    ui.label(RichText::new(&m.table).monospace());
                                    if ui
                                        .small_button("Browse")
                                        .on_hover_text("Open the table in the Database panel")
                                        .clicked()
                                    {
                                        query =
                                            Some(format!("SELECT * FROM {} LIMIT 100", m.table));
                                    }
                                });
                                for (method, kind, related) in &m.relations {
                                    ui.horizontal(|ui| {
                                        ui.add_space(16.0);
                                        if ui
                                            .link(RichText::new(format!("{method}()")).monospace())
                                            .clicked()
                                        {
                                            open = Some(Target {
                                                path: m.file.clone(),
                                                needle: Some(format!("function {method}(")),
                                            });
                                        }
                                        ui.weak(format!("{kind} → {related}"));
                                    });
                                }
                                ui.add_space(4.0);
                            }
                        });
                }
            },
            View::Services => match &st.services {
                None => {
                    ui.weak("Loading services…");
                }
                Some(Err(e)) => {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                }
                Some(Ok(services)) => {
                    ScrollArea::both()
                        .id_salt("fw-services")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Grid::new("services")
                                .striped(true)
                                .num_columns(3)
                                .show(ui, |ui| {
                                    for h in ["Service", "Class", ""] {
                                        ui.label(RichText::new(h).strong());
                                    }
                                    ui.end_row();
                                    for s in services
                                        .iter()
                                        .filter(|s| matches(&[&s.id, &s.class]))
                                        .take(2000)
                                    {
                                        ui.label(RichText::new(&s.id).monospace());
                                        match crate::framework::resolve_class(&root, &s.class) {
                                            Some(p) => {
                                                if ui.link(&s.class).clicked() {
                                                    open = Some(Target {
                                                        path: p,
                                                        needle: None,
                                                    });
                                                }
                                            }
                                            None => {
                                                ui.weak(&s.class);
                                            }
                                        }
                                        ui.weak(if s.public { "public" } else { "" });
                                        ui.end_row();
                                    }
                                });
                        });
                }
            },
            View::Hooks => match &st.hooks {
                None => {
                    ui.weak("Scanning the project for hooks…");
                }
                Some(hooks) => {
                    let mut names: Vec<&str> = hooks.iter().map(|h| h.name.as_str()).collect();
                    names.dedup();
                    ui.weak(format!(
                        "{} hooks · {} call sites",
                        names.len(),
                        hooks.len()
                    ));
                    ScrollArea::vertical()
                        .id_salt("fw-hooks")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for name in names.into_iter().filter(|n| matches(&[n])).take(1500) {
                                let sites: Vec<&Hook> =
                                    hooks.iter().filter(|h| h.name == name).collect();
                                let filter = sites.iter().any(|h| h.filter);
                                let header = format!(
                                    "{} {name}  ({})",
                                    if filter { "⚙" } else { "⚡" },
                                    sites.len()
                                );
                                egui::CollapsingHeader::new(RichText::new(header).monospace())
                                    .id_salt(("hook", name))
                                    .show(ui, |ui| {
                                        for h in sites {
                                            ui.horizontal(|ui| {
                                                let what = match h.kind {
                                                    HookUse::Registers => "registers",
                                                    HookUse::Fires => "fires",
                                                };
                                                ui.weak(what);
                                                let file = h
                                                    .file
                                                    .strip_prefix(&root)
                                                    .unwrap_or(&h.file)
                                                    .display()
                                                    .to_string();
                                                if ui.link(format!("{file}:{}", h.line)).clicked() {
                                                    jump = Some((h.file.clone(), h.line));
                                                }
                                                if !h.callback.is_empty() {
                                                    ui.label(
                                                        RichText::new(&h.callback).monospace(),
                                                    );
                                                }
                                            });
                                        }
                                    });
                            }
                        });
                }
            },
            View::Commands => {
                ui.horizontal(|ui| {
                    ui.label("Arguments");
                    ui.add(
                        egui::TextEdit::singleline(&mut st.args)
                            .hint_text("e.g. --seed")
                            .desired_width(240.0),
                    );
                });
                match &st.commands {
                    None => {
                        ui.weak("Loading commands…");
                    }
                    Some(Err(e)) => {
                        ui.colored_label(ui.visuals().warn_fg_color, e);
                    }
                    Some(Ok(cmds)) => {
                        ScrollArea::vertical()
                            .id_salt("fw-cmds")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for c in cmds.iter().filter(|c| matches(&[&c.name, &c.description]))
                                {
                                    ui.horizontal(|ui| {
                                        if ui.small_button("▶").on_hover_text("Run").clicked() {
                                            let mut args = vec![c.name.clone()];
                                            args.extend(crate::tasks::split_args(&st.args));
                                            run = Some(args);
                                        }
                                        ui.label(RichText::new(&c.name).monospace());
                                        ui.weak(&c.description);
                                    });
                                }
                            });
                    }
                }
            }
        }
        if let Some(t) = open {
            self.open_target(t);
        }
        if let Some((path, line)) = jump {
            self.goto(&path, line.saturating_sub(1));
        }
        if let Some(args) = run {
            self.console(args);
        }
        if let Some(sql) = query {
            self.db_run(sql);
        }
    }
}
