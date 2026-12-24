//! The framework tool window (Laravel, Symfony, WordPress) and framework
//! string navigation.

use std::path::PathBuf;

use egui::{Color32, RichText, ScrollArea, Ui};

use super::PhorgeApp;
use crate::framework::{
    ConsoleCommand, Framework, FrameworkResult, Hook, HookUse, Model, RouteList, Service, Target,
};
use crate::js::{JsKind, NextRoute, RouteKind};
use crate::panels::BottomTab;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum View {
    #[default]
    Routes,
    Models,
    Services,
    Hooks,
    Commands,
    NextRoutes,
    Components,
    Scripts,
    /// Frameworks defined by plugins.
    Community,
}

impl View {
    fn all(fw: Option<Framework>, js: Option<JsKind>) -> Vec<View> {
        let mut v = match fw {
            Some(Framework::Laravel) => vec![View::Routes, View::Models, View::Commands],
            Some(Framework::Symfony) => vec![View::Routes, View::Services, View::Commands],
            Some(Framework::WordPress) => vec![View::Hooks],
            None => Vec::new(),
        };
        match js {
            Some(JsKind::Next) => v.extend([View::NextRoutes, View::Components, View::Scripts]),
            Some(JsKind::React) => v.extend([View::Components, View::Scripts]),
            None => {}
        }
        v
    }

    fn is_js(self) -> bool {
        matches!(self, View::NextRoutes | View::Components | View::Scripts)
    }

    fn label(self, fw: Option<Framework>, pm: &str) -> String {
        match self {
            View::Routes => "Routes".into(),
            View::Models => "Models".into(),
            View::Services => "Services".into(),
            View::Hooks => "Hooks".into(),
            View::Commands => format!("{} commands", fw.map_or("console", Framework::console)),
            View::NextRoutes => "Pages & API".into(),
            View::Components => "Components".into(),
            View::Scripts => format!("{pm} scripts"),
            View::Community => "Plugin frameworks".into(),
        }
    }
}

#[derive(Default)]
pub(super) struct FrameworkState {
    /// The app's folder.
    pub(super) root: PathBuf,
    pub(super) kind: Option<Framework>,
    pub(super) js: Option<JsKind>,
    pub(super) next_routes: Option<Vec<NextRoute>>,
    scripts: Option<Vec<(String, String)>>,
    view: View,
    filter: String,
    routes: Option<RouteList>,
    /// Export web routes too, not only `/api`.
    pub(super) export_all: bool,
    commands: Option<Result<Vec<ConsoleCommand>, String>>,
    models: Option<Vec<Model>>,
    services: Option<Result<Vec<Service>, String>>,
    hooks: Option<Vec<Hook>>,
    /// A hook whose usages to list once the hooks are scanned.
    pending_hook: Option<String>,
    loading: bool,
    args: String,
    /// Frameworks defined by plugins and found in the project.
    pub(super) community: Vec<(String, phorge_config::FrameworkDef)>,
    community_args: String,
    /// Routes of plugin frameworks, by framework name.
    pub(super) plugin_routes:
        std::collections::HashMap<String, Result<Vec<crate::plugin_routes::PluginRoute>, String>>,
    plugin_routes_loading: std::collections::HashSet<String>,
}

impl FrameworkState {
    pub(super) fn routes(&self) -> Option<Result<&Vec<crate::framework::Route>, &String>> {
        self.routes
            .as_ref()
            .map(|r| r.as_ref().map(|(routes, _)| routes))
    }
}

impl PhorgeApp {
    /// The framework panel starts on the active file's app, else on the
    /// first one with a framework.
    pub(super) fn detect_framework(&mut self) {
        self.framework_others.clear();
        self.framework_file = None;
        let file = self
            .docs
            .get(self.active)
            .and_then(|d| d.doc.path.as_deref());
        let dir = file
            .and_then(|f| self.module_of(f))
            .filter(|m| m.has_framework())
            .or_else(|| self.apps.found.modules.iter().find(|m| m.has_framework()))
            .map(|m| m.dir.clone())
            .or_else(|| self.project.as_ref().map(|p| p.root.clone()))
            .unwrap_or_default();
        self.framework = self.framework_state(dir);
    }

    fn framework_state(&self, root: PathBuf) -> FrameworkState {
        let module = self.apps.found.modules.iter().find(|m| m.dir == root);
        let (kind, js, community) = module
            .map(|m| (m.framework, m.js, m.community.clone()))
            .unwrap_or_default();
        let mut views = View::all(kind, js);
        if !community.is_empty() {
            views.push(View::Community);
        }
        FrameworkState {
            root,
            kind,
            js,
            view: views.first().copied().unwrap_or_default(),
            community,
            ..FrameworkState::default()
        }
    }

    /// Shows another app in the framework panel; what was loaded is kept.
    pub(super) fn select_framework(&mut self, dir: &std::path::Path) {
        if self.framework.root == dir {
            return;
        }
        let new = self
            .framework_others
            .remove(dir)
            .unwrap_or_else(|| self.framework_state(dir.to_path_buf()));
        let old = std::mem::replace(&mut self.framework, new);
        self.framework_others.insert(old.root.clone(), old);
    }

    /// Follows the active file into its app (`force`: also after another
    /// app was picked by hand).
    pub(super) fn follow_file(&mut self, force: bool) {
        let Some(path) = self
            .docs
            .get(self.active)
            .and_then(|d| d.doc.path.as_deref())
        else {
            return;
        };
        if !force && self.framework_file.as_deref() == Some(path) {
            return;
        }
        let dir = self
            .module_of(path)
            .filter(|m| m.has_framework())
            .map(|m| m.dir.clone());
        self.framework_file = Some(path.to_path_buf());
        if let Some(dir) = dir {
            self.select_framework(&dir);
        }
    }

    pub(super) fn on_framework(&mut self, root: &std::path::Path, r: FrameworkResult) {
        let st = if self.framework.root == root {
            &mut self.framework
        } else {
            match self.framework_others.get_mut(root) {
                Some(st) => st,
                None => return, // another project's
            }
        };
        if let FrameworkResult::PluginRoutes(name, r) = r {
            st.plugin_routes_loading.remove(&name);
            st.plugin_routes.insert(name, r);
            return;
        }
        st.loading = false;
        match r {
            FrameworkResult::Routes(r) => st.routes = Some(r),
            FrameworkResult::Commands(c) => st.commands = Some(c),
            FrameworkResult::Models(m) => st.models = Some(m),
            FrameworkResult::Services(s) => st.services = Some(s),
            FrameworkResult::PluginRoutes(..) => {}
            FrameworkResult::Hooks(h) => {
                st.hooks = Some(h);
                if let Some(name) = st.pending_hook.take() {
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
        crate::framework::load_hooks(
            &self.tasks_tx,
            self.framework.root.clone(),
            p.tree.files.clone(),
        );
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
        self.follow_file(true);
        if self.framework.kind == Some(Framework::WordPress)
            && let Some(name) = self
                .docs
                .get(self.active)
                .and_then(|od| crate::framework::hook_at(&od.doc.text, od.cursor_byte()))
        {
            return self.show_hook_usages(&name);
        }
        if self.goto_script_target() {
            return;
        }
        let root = self.project.as_ref().map(|_| self.framework.root.clone());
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
            self.project.as_ref().map(|_| self.framework.root.clone()),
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

    /// The Framework tab's title: "Laravel", "Symfony · Next.js"…, every
    /// framework of the project once.
    pub(super) fn framework_title(&self) -> Option<String> {
        let mut names: Vec<&str> = Vec::new();
        for n in self.apps.found.modules.iter().flat_map(|m| m.frameworks()) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        (!names.is_empty()).then(|| names.join(" · "))
    }

    /// In JS / TS files: imports open their file; a component name opens its
    /// definition when no language server answers for the file.
    fn goto_script_target(&mut self) -> bool {
        // The app the file is in: its tsconfig has the aliases.
        let Some(root) = self
            .docs
            .get(self.active)
            .and_then(|d| d.doc.path.as_deref())
            .and_then(|f| self.module_of(f))
            .map(|m| m.dir.clone())
            .or_else(|| self.project.as_ref().map(|p| p.root.clone()))
        else {
            return false;
        };
        let Some(od) = self.docs.get(self.active) else {
            return false;
        };
        if !od.syntax().is_some_and(|s| s.lang().is_script()) {
            return false;
        }
        let (text, byte, path) = (&od.doc.text, od.cursor_byte(), od.doc.path.clone());
        if let (Some(spec), Some(from)) = (crate::js::import_at(text, byte), path.as_ref()) {
            match crate::js::resolve_import(&root, from, &spec) {
                Some(file) => {
                    self.push_nav();
                    self.open_file(&file);
                }
                None => self.notify(format!(
                    "'{spec}' is a package (or unresolved): no project file"
                )),
            }
            return true;
        }
        if active_lsp!(self).is_some() {
            return false;
        }
        let Some(name) = crate::js::component_at(text, byte) else {
            return false;
        };
        let hit = self
            .symbol_index
            .iter()
            .find(|s| {
                s.name == name
                    && s.container.is_empty()
                    && matches!(s.kind, "function" | "class" | "constant")
            })
            .map(|s| (s.path.clone(), s.line));
        match hit {
            Some((p, line)) => {
                self.goto(&p, line);
                true
            }
            None => false,
        }
    }

    fn js_view(&mut self, ui: &mut Ui, view: View, root: &std::path::Path, reload: bool) {
        let filter = self.framework.filter.to_lowercase();
        let matches = |fields: &[&str]| {
            filter.is_empty() || fields.iter().any(|f| f.to_lowercase().contains(&filter))
        };
        let mut open: Option<(PathBuf, usize)> = None;
        let mut run: Option<String> = None;
        let rel = |p: &std::path::Path| {
            p.strip_prefix(root)
                .unwrap_or(p)
                .display()
                .to_string()
                .replace('\\', "/")
        };
        match view {
            View::NextRoutes => {
                if reload || self.framework.next_routes.is_none() {
                    self.framework.next_routes = Some(crate::js::next_routes(root));
                }
                let routes = self.framework.next_routes.as_deref().unwrap_or_default();
                if routes.is_empty() {
                    ui.weak("No pages found in app/ or pages/.");
                }
                ScrollArea::both()
                    .id_salt("js-routes")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("next-routes")
                            .striped(true)
                            .num_columns(3)
                            .show(ui, |ui| {
                                for r in routes.iter().filter(|r| matches(&[&r.url, &rel(&r.file)]))
                                {
                                    let (tag, color) = match &r.kind {
                                        RouteKind::Page => {
                                            ("PAGE".to_owned(), Color32::from_rgb(0x6a, 0xb0, 0x4c))
                                        }
                                        RouteKind::Api(m) if m.is_empty() => {
                                            ("API".to_owned(), Color32::from_rgb(0xd0, 0xa0, 0x4c))
                                        }
                                        RouteKind::Api(m) => {
                                            (m.join("|"), Color32::from_rgb(0xd0, 0xa0, 0x4c))
                                        }
                                    };
                                    ui.label(RichText::new(tag).monospace().color(color));
                                    ui.label(RichText::new(&r.url).monospace());
                                    if ui.link(rel(&r.file)).clicked() {
                                        open = Some((r.file.clone(), 0));
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            }
            View::Components => {
                let comps: Vec<(String, PathBuf, usize)> = self
                    .symbol_index
                    .iter()
                    .filter(|s| s.container.is_empty() && matches!(s.kind, "function" | "class"))
                    .filter(|s| s.name.chars().next().is_some_and(char::is_uppercase))
                    .filter(|s| s.path.starts_with(root))
                    .filter(|s| s.path.extension().is_some_and(|e| e == "jsx" || e == "tsx"))
                    .map(|s| (s.name.clone(), s.path.clone(), s.line))
                    .collect();
                ui.weak(format!("{} components in .jsx / .tsx files", comps.len()));
                ScrollArea::vertical()
                    .id_salt("js-components")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (name, path, line) in
                            comps.iter().filter(|(n, p, _)| matches(&[n, &rel(p)]))
                        {
                            ui.horizontal(|ui| {
                                if ui.link(RichText::new(name).strong()).clicked() {
                                    open = Some((path.clone(), *line));
                                }
                                ui.weak(rel(path));
                            });
                        }
                    });
            }
            View::Scripts => {
                if reload || self.framework.scripts.is_none() {
                    self.framework.scripts = Some(crate::js::scripts(root));
                }
                let pm = crate::js::package_manager(root);
                let scripts = self.framework.scripts.as_deref().unwrap_or_default();
                if scripts.is_empty() {
                    ui.weak("No scripts in package.json.");
                }
                ScrollArea::vertical()
                    .id_salt("js-scripts")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if ui.button(format!("▶ {pm} install")).clicked() {
                            run = Some(format!("{pm} install"));
                        }
                        for (name, cmd) in scripts.iter().filter(|(n, c)| matches(&[n, c])) {
                            ui.horizontal(|ui| {
                                if ui.small_button("▶").on_hover_text("Run").clicked() {
                                    run = Some(format!("{pm} run {name}"));
                                }
                                ui.label(RichText::new(name).monospace().strong());
                                ui.weak(cmd);
                            });
                        }
                    });
            }
            _ => {}
        }
        if let Some((p, line)) = open {
            self.goto(&p, line);
        }
        if let Some(line) = run {
            self.run_output.clear();
            self.settings.ui.show_bottom_panel = true;
            self.bottom_tab = BottomTab::Run;
            crate::tasks::run_shell(
                &self.tasks_tx,
                root.to_path_buf(),
                line,
                self.tool_path_env(),
            );
        }
    }

    pub(super) fn framework_tab(&mut self, ui: &mut Ui) {
        let apps: Vec<(PathBuf, String, String)> = self
            .apps
            .found
            .modules
            .iter()
            .filter(|m| m.has_framework())
            .map(|m| (m.dir.clone(), m.name.clone(), m.frameworks().join(" · ")))
            .collect();
        let (kind, js) = (self.framework.kind, self.framework.js);
        if kind.is_none() && js.is_none() && self.framework.community.is_empty() {
            ui.weak("No Laravel, Symfony, WordPress, React or Next.js project detected (plugins can add more frameworks).");
            return;
        }
        if self.project.is_none() {
            return;
        }
        let root = self.framework.root.clone();
        let php = self.settings.php.executable.clone();
        let interp = self.interp();
        let mut views = View::all(kind, js);
        if !self.framework.community.is_empty() {
            views.push(View::Community);
        }
        if !views.contains(&self.framework.view) {
            self.framework.view = views[0];
        }
        let pm = crate::js::package_manager(&root);
        let title = |i: &(PathBuf, String, String)| {
            if apps.len() > 1 {
                format!("{}  ·  {}", i.1, i.2)
            } else {
                i.2.clone()
            }
        };
        let current = apps
            .iter()
            .find(|a| a.0 == root)
            .map(title)
            .unwrap_or_default();
        let mut other = None;
        let mut reload = false;
        let mut export = None;
        {
            let st = &mut self.framework;
            ui.horizontal(|ui| {
                if apps.len() > 1 {
                    ui.menu_button(RichText::new(format!("{current} ▾")).strong(), |ui| {
                        for a in &apps {
                            if ui.button(title(a)).clicked() {
                                other = Some(a.0.clone());
                                ui.close();
                            }
                        }
                    })
                    .response
                    .on_hover_text("The app shown here (it follows the open file)");
                } else {
                    ui.label(RichText::new(&current).strong());
                }
                for v in &views {
                    ui.selectable_value(&mut st.view, *v, v.label(kind, pm));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut st.filter)
                        .hint_text("filter")
                        .desired_width(200.0),
                );
                reload = ui.button("⟳").on_hover_text("Reload").clicked();
                if matches!(st.view, View::Routes | View::NextRoutes) {
                    super::api_export_ui::export_menu(ui, &mut st.export_all, &mut export);
                }
                if st.loading {
                    ui.spinner();
                }
            });
        }
        ui.separator();
        if let Some(dir) = other {
            return self.select_framework(&dir);
        }
        if let Some(fmt) = export {
            let (next, all) = (
                self.framework.view == View::NextRoutes,
                self.framework.export_all,
            );
            self.export_api(fmt, next, all);
        }
        if self.framework.view == View::Community {
            return self.community_view(ui, &root);
        }
        if self.framework.view.is_js() {
            return self.js_view(ui, self.framework.view, &root, reload);
        }
        let Some(fw) = kind else { return };
        let st = &mut self.framework;
        let needs = match st.view {
            View::NextRoutes | View::Components | View::Scripts | View::Community => false,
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
                    crate::framework::load_hooks(&self.tasks_tx, root.clone(), files);
                }
                View::NextRoutes | View::Components | View::Scripts | View::Community => {}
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
            View::NextRoutes | View::Components | View::Scripts | View::Community => {}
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

impl PhorgeApp {
    /// Frameworks from plugins: docs link, console box, their commands.
    /// Reads a plugin framework's routes in the background.
    fn load_plugin_routes(&mut self, def: &phorge_config::FrameworkDef) {
        let Some(p) = self.project.as_ref() else {
            return;
        };
        if !self
            .framework
            .plugin_routes_loading
            .insert(def.name.clone())
        {
            return;
        }
        let root = self.framework.root.clone();
        let files: Vec<PathBuf> = p
            .tree
            .files
            .iter()
            .filter(|f| f.starts_with(&root))
            .cloned()
            .collect();
        let (root, files, def, tx) = (root, files, def.clone(), self.tasks_tx.clone());
        std::thread::spawn(move || {
            let r = crate::plugin_routes::collect(&root, &files, &def);
            let _ = tx.send(crate::tasks::TaskEvent::Framework(
                root,
                FrameworkResult::PluginRoutes(def.name, r),
            ));
        });
    }

    fn community_view(&mut self, ui: &mut Ui, root: &std::path::Path) {
        let defs = self.framework.community.clone();
        let mut run: Option<String> = None;
        let mut console: Option<String> = None;
        let mut load: Vec<phorge_config::FrameworkDef> = Vec::new();
        let mut export: Option<(super::api_export_ui::ExportFormat, String)> = None;
        let mut jump: Option<(std::path::PathBuf, usize)> = None;
        let filter = self.framework.filter.to_lowercase();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (key, def) in &defs {
                    let plugin = self.plugins.iter().find(|p| &p.key == key);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&def.name).strong());
                        if let Some(p) = plugin {
                            ui.weak(format!("from {}", p.manifest.name));
                        }
                        if !def.docs.is_empty() {
                            ui.hyperlink_to("Docs", &def.docs);
                        }
                    });
                    if !def.console.is_empty() {
                        ui.horizontal(|ui| {
                            ui.monospace(&def.console);
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut self.framework.community_args)
                                    .hint_text("arguments")
                                    .desired_width(260.0),
                            );
                            let enter =
                                r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if ui
                                .button("▶ Run")
                                .on_hover_text("Runs in the terminal")
                                .clicked()
                                || enter
                            {
                                console = Some(format!(
                                    "{} {}",
                                    def.console,
                                    self.framework.community_args.trim()
                                ));
                            }
                        });
                    }
                    if let Some(p) = plugin {
                        ui.horizontal_wrapped(|ui| {
                            for c in p
                                .manifest
                                .commands
                                .iter()
                                .filter(|c| c.framework.as_deref() == Some(def.name.as_str()))
                            {
                                if ui.button(&c.title).clicked() {
                                    run = Some(p.command_id(c));
                                }
                            }
                        });
                    }
                    if !def.routes.is_empty() {
                        let loading = self.framework.plugin_routes_loading.contains(&def.name);
                        let routes = self.framework.plugin_routes.get(&def.name);
                        if routes.is_none() && !loading {
                            load.push(def.clone());
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let n = routes.and_then(|r| r.as_ref().ok()).map_or(0, Vec::len);
                            ui.label(RichText::new(format!("Routes ({n})")).strong());
                            if ui.small_button("⟳").on_hover_text("Scan again").clicked() {
                                load.push(def.clone());
                            }
                            let mut pick = None;
                            let mut all = true;
                            super::api_export_ui::export_menu(ui, &mut all, &mut pick);
                            if let Some(fmt) = pick {
                                export = Some((fmt, def.name.clone()));
                            }
                            if loading {
                                ui.spinner();
                            }
                        });
                        match routes {
                            None => {
                                ui.weak("Scanning…");
                            }
                            Some(Err(e)) => {
                                ui.colored_label(ui.visuals().warn_fg_color, e);
                            }
                            Some(Ok(rs)) if rs.is_empty() => {
                                ui.weak("No routes found.");
                            }
                            Some(Ok(rs)) => {
                                egui::Grid::new(("plugin-routes", &def.name))
                                    .striped(true)
                                    .num_columns(4)
                                    .show(ui, |ui| {
                                        for r in rs.iter().filter(|r| {
                                            filter.is_empty()
                                                || format!(
                                                    "{} {} {} {}",
                                                    r.method, r.path, r.handler, r.name
                                                )
                                                .to_lowercase()
                                                .contains(&filter)
                                        }) {
                                            ui.label(
                                                RichText::new(&r.method)
                                                    .monospace()
                                                    .color(method_color(&r.method)),
                                            );
                                            ui.label(RichText::new(&r.path).monospace());
                                            ui.label(&r.handler);
                                            match &r.file {
                                                Some(file) => {
                                                    let rel = file
                                                        .strip_prefix(root)
                                                        .unwrap_or(file)
                                                        .display()
                                                        .to_string()
                                                        .replace('\\', "/");
                                                    if ui
                                                        .link(format!("{rel}:{}", r.line))
                                                        .clicked()
                                                    {
                                                        jump = Some((file.clone(), r.line));
                                                    }
                                                }
                                                None => {
                                                    ui.weak(&r.name);
                                                }
                                            }
                                            ui.end_row();
                                        }
                                    });
                            }
                        }
                    }
                    ui.add_space(6.0);
                    ui.separator();
                }
            });
        for def in load {
            self.framework.plugin_routes.remove(&def.name);
            self.framework.plugin_routes_loading.remove(&def.name);
            self.load_plugin_routes(&def);
        }
        if let Some((fmt, name)) = export {
            self.export_plugin_api(fmt, &name);
        }
        if let Some((path, line)) = jump {
            self.goto(&path, line.saturating_sub(1));
        }
        if let Some(line) = console {
            self.run_in_terminal(line.trim().to_owned(), root.to_path_buf());
        }
        if let Some(id) = run {
            self.run_command(&ui.ctx().clone(), &id);
        }
    }
}

/// HTTP verbs in their usual colours.
fn method_color(m: &str) -> Color32 {
    match m.split('|').next().unwrap_or(m) {
        "GET" => Color32::from_rgb(0x4c, 0xaf, 0x50),
        "POST" => Color32::from_rgb(0xff, 0x98, 0x00),
        "PUT" | "PATCH" => Color32::from_rgb(0x21, 0x96, 0xf3),
        "DELETE" => Color32::from_rgb(0xf4, 0x43, 0x36),
        _ => Color32::from_rgb(0x9e, 0x9e, 0x9e),
    }
}
