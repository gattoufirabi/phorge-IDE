//! Application state and the per-frame orchestration of all views.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::{Context, Key, KeyboardShortcut, Modifiers, RichText};
use phorge_config::{ConfigStore, Keymap, PanelSide, Settings, Theme};
use phorge_core::text::{LineIndex, word_start};
use phorge_core::{Document, DocumentId, ProjectTree, SearchOptions};
use phorge_lsp::lsp_types::{CompletionItem, CompletionTextEdit, Diagnostic, DiagnosticSeverity};
use phorge_lsp::{LspClient, LspEvent, uri};

/// The ready language server for the active document. A macro so it
/// borrows only the fields it reads (callers then set `pending_*`).
macro_rules! active_lsp {
    ($s:expr) => {
        $s.docs.get($s.active).and_then(|od| {
            crate::app::pick_lsp(
                &$s.lsp,
                &$s.servers,
                od.doc.path.as_deref()?,
                od.doc.is_php(),
            )
            .filter(|l| l.ready)
        })
    };
}

mod ai_ui;
mod api_export_ui;
mod apps_ui;
mod file_dialog;
mod file_ops_ui;
mod history_ui;
use file_dialog::FileDialog;
mod chrome;
mod community_ui;
mod conflicts;
mod database_ui;
mod debug;
mod deploy_ui;
mod docker_ui;
mod framework_ui;
mod http_ui;
mod image_ui;
mod installer_ui;
mod intel;
mod lsp_actions;
mod plugin_manager;
mod plugins;
mod projects_ui;
mod runconfig;
mod templates;
mod toolchain_ui;
#[cfg(test)]
mod ui_screens;
#[cfg(test)]
mod ui_tour;
mod update_ui;
mod welcome;
pub use deploy_ui::DeployEvent;
pub use docker_ui::DockerEvent;
pub use installer_ui::InstallerEvent;
mod wasm_plugins;
pub use plugins::PluginDone;
mod refactor;
mod references;

use crate::editor::{Diag, EditorStyle, OpenDoc, Severity, popup_anchor};
use crate::find_bar::{FindBar, FindKey};

type FindCache = (DocumentId, i32, FindKey);
use crate::git::{GitAction, GitState};
use crate::palette::{Palette, PaletteData, PaletteResult, WsSymbol};
use crate::panels::{self, BottomTab, FindPanelAction, FindState, Problem, References};
use crate::settings_ui::{self, SettingsAction};
use crate::tasks::{self, TaskEvent};
use crate::terminal::Terminal;
use crate::testing::{TestAction, TestScope, TestState};
use crate::{commands, theme};

struct Project {
    root: PathBuf,
    tree: ProjectTree,
}

struct Completion {
    doc: DocumentId,
    items: Vec<CompletionItem>,
    selected: usize,
    anchor: usize,
}

/// How a Markdown file shows in the editor area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MdView {
    Editor,
    Split,
    Preview,
}

enum CloseIntent {
    Tab(usize),
    App,
}

struct Lsp {
    client: LspClient,
    rx: Receiver<LspEvent>,
    ready: bool,
    name: String,
    /// The configured server's name (non-PHP servers).
    label: String,
    /// Extensions a non-PHP server handles.
    exts: Vec<String>,
    /// Since when no open file needs this server (it stops after a while).
    idle_since: Option<std::time::Instant>,
}

/// How long a language server with no open file of its language lives on.
const SERVER_IDLE: Duration = Duration::from_secs(120);

/// The server for a file: the PHP one, or the server for its extension.
fn pick_lsp<'a>(
    php: &'a Option<Lsp>,
    servers: &'a [Lsp],
    path: &Path,
    is_php: bool,
) -> Option<&'a Lsp> {
    if is_php {
        return php.as_ref();
    }
    let ext = path.extension()?.to_string_lossy();
    servers
        .iter()
        .find(|s| s.exts.iter().any(|x| x.eq_ignore_ascii_case(&ext)))
}

pub struct PhorgeApp {
    store: ConfigStore,
    settings: Settings,
    themes: Vec<Theme>,
    theme: Theme,
    keymap: Keymap,
    config_errors: Vec<String>,
    last_config_poll: f64,

    project: Option<Project>,
    docs: Vec<OpenDoc>,
    active: usize,

    lsp: Option<Lsp>,
    /// Language servers for other languages (TypeScript, CSS…).
    servers: Vec<Lsp>,
    /// Servers already started (or tried) for this project.
    servers_tried: std::collections::HashSet<String>,
    lsp_status: String,
    lsp_diags: HashMap<PathBuf, Vec<Diagnostic>>,
    lsp_log: VecDeque<String>,
    completion: Option<Completion>,
    pending_completion: Option<(i64, DocumentId)>,
    pending_hover: Option<i64>,
    pending_definition: Option<i64>,
    hover: Option<(DocumentId, String)>,

    tasks_tx: Sender<TaskEvent>,
    tasks_rx: Receiver<TaskEvent>,
    bottom_tab: BottomTab,
    run_output: Vec<String>,
    find: FindState,

    palette: Palette,
    settings_open: bool,
    confirm_close: Option<CloseIntent>,
    /// How Markdown files show: source, source + preview, or preview.
    md_view: MdView,
    /// The editor's share of the width in the Markdown split view.
    md_ratio: f32,
    /// A newer Phorge release, shown in the status bar.
    update: Option<crate::updates::Release>,
    updater: update_ui::Updater,
    /// This version; the tests pretend to be an older one.
    version: &'static str,
    /// `.http` files: the request being sent and the last answer.
    http: http_ui::HttpState,
    allow_close: bool,
    status: Option<(String, f64)>,

    find_bar: FindBar,
    /// (document, version, query+options) the current find hits belong to.
    find_cache: Option<FindCache>,
    rename: Option<refactor::RenameDialog>,
    /// New File / New Folder / Rename / Delete from the project tree.
    file_op: Option<file_ops_ui::FileOpDialog>,
    /// A path the project tree should expand to on its next frame.
    tree_reveal: Option<PathBuf>,
    local_history: history_ui::HistoryState,
    /// A tree item cut (true) or copied, waiting for Paste.
    tree_clip: Option<(PathBuf, bool)>,
    pending_rename: Option<refactor::PendingRename>,
    replace_plan: Option<refactor::ReplacePlan>,
    references: References,
    pending_references: Option<references::PendingReferences>,
    pending_format: Option<lsp_actions::PendingFormat>,
    pending_code_actions: Option<(i64, DocumentId)>,
    pending_resolve: Option<i64>,
    code_action_menu: Option<lsp_actions::CodeActionMenu>,
    /// Workspace symbols: last `#` query, server results, offline index.
    ws_query: String,
    ws_results: Vec<WsSymbol>,
    pending_ws: Option<i64>,
    symbol_index: Vec<WsSymbol>,
    debug: debug::DebugState,
    git: GitState,
    terminal: Option<Terminal>,
    tests: TestState,
    plugins: Vec<phorge_config::Plugin>,
    /// Icon packs offered by the enabled plugins (Settings > Appearance).
    icon_packs: Vec<String>,
    plugin_mgr: plugin_manager::PluginManager,
    toolchains: toolchain_ui::ToolchainState,
    installer: installer_ui::InstallerState,
    docker: docker_ui::DockerState,
    /// A command to type into the terminal once it is up.
    pending_terminal: Option<(String, PathBuf)>,
    /// The executables a running version detection was started for.
    toolchains_snapshot: HashMap<crate::toolchains::Tool, String>,
    /// Whether the bottom panel was shown last frame, and how many times it
    /// has been opened (its panel id).
    bottom_open: bool,
    bottom_gen: u32,
    /// Navigation history (file, byte) and the position in it.
    nav: Vec<(PathBuf, usize)>,
    nav_pos: usize,
    /// Recently active files, most recent first.
    recent: Vec<PathBuf>,
    intel: intel::IntelState,
    /// The app the framework panel shows, and the other ones' state.
    framework: framework_ui::FrameworkState,
    framework_others: HashMap<PathBuf, framework_ui::FrameworkState>,
    /// The file the framework panel last followed.
    framework_file: Option<PathBuf>,
    apps: apps_ui::AppsState,
    templates: Vec<phorge_config::Template>,
    conflicts: Option<conflicts::ConflictCache>,
    last_run_config: Option<usize>,
    db: database_ui::DbState,
    wasm: wasm_plugins::WasmState,
    analysis_running: bool,
    /// Gutter change marks of the active document: (doc, version, base length, marks).
    git_marks: Option<(
        DocumentId,
        i32,
        usize,
        HashMap<usize, crate::editor::LineChange>,
    )>,
    composer_scripts: Option<(PathBuf, Vec<String>)>,
    projects: projects_ui::ProjectsState,
    community: community_ui::CommunityState,
    ai: ai_ui::AiState,
}

impl PhorgeApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_path: Option<PathBuf>) -> Self {
        use_symbol_fallback(&cc.egui_ctx);
        let mut config_errors = Vec::new();
        let mut store = ConfigStore::new().unwrap_or_else(|e| {
            config_errors.push(e.to_string());
            ConfigStore::at(
                &std::env::temp_dir().join("phorge"),
                &std::env::temp_dir().join("phorge"),
            )
        });
        let settings = store.load_settings().unwrap_or_else(|e| {
            config_errors.push(e.to_string());
            Settings::default()
        });
        let (tasks_tx, tasks_rx) = unbounded();
        let mut app = Self {
            store,
            settings,
            themes: Vec::new(),
            theme: phorge_config::builtin_themes().remove(0),
            keymap: Keymap::default(),
            config_errors,
            last_config_poll: 0.0,
            project: None,
            docs: Vec::new(),
            active: 0,
            lsp: None,
            servers: Vec::new(),
            servers_tried: std::collections::HashSet::new(),
            lsp_status: "Language server: off".into(),
            lsp_diags: HashMap::new(),
            lsp_log: VecDeque::new(),
            completion: None,
            pending_completion: None,
            pending_hover: None,
            pending_definition: None,
            hover: None,
            tasks_tx,
            tasks_rx,
            ai: ai_ui::AiState::default(),
            bottom_tab: BottomTab::default(),
            run_output: Vec::new(),
            find: FindState {
                only_php: true,
                ..Default::default()
            },
            palette: Palette::default(),
            settings_open: false,
            confirm_close: None,
            md_view: MdView::Split,
            md_ratio: 0.5,
            update: None,
            updater: Default::default(),
            version: env!("CARGO_PKG_VERSION"),
            http: http_ui::HttpState::default(),
            allow_close: false,
            status: None,
            find_bar: FindBar::default(),
            find_cache: None,
            rename: None,
            file_op: None,
            tree_reveal: None,
            local_history: Default::default(),
            tree_clip: None,
            pending_rename: None,
            replace_plan: None,
            references: References::default(),
            pending_references: None,
            pending_format: None,
            pending_code_actions: None,
            pending_resolve: None,
            code_action_menu: None,
            ws_query: String::new(),
            ws_results: Vec::new(),
            pending_ws: None,
            symbol_index: Vec::new(),
            debug: debug::DebugState::default(),
            git: GitState::default(),
            terminal: None,
            tests: TestState::default(),
            plugins: Vec::new(),
            icon_packs: Vec::new(),
            plugin_mgr: plugin_manager::PluginManager::default(),
            toolchains: toolchain_ui::ToolchainState::default(),
            installer: installer_ui::InstallerState::default(),
            docker: docker_ui::DockerState::default(),
            pending_terminal: None,
            toolchains_snapshot: HashMap::new(),
            bottom_open: false,
            bottom_gen: 0,
            nav: Vec::new(),
            nav_pos: 0,
            recent: Vec::new(),
            intel: intel::IntelState::default(),
            framework: framework_ui::FrameworkState::default(),
            templates: phorge_config::builtin_templates(),
            conflicts: None,
            last_run_config: None,
            db: database_ui::DbState::default(),
            wasm: wasm_plugins::WasmState::default(),
            analysis_running: false,
            git_marks: None,
            composer_scripts: None,
            framework_others: HashMap::new(),
            framework_file: None,
            apps: apps_ui::AppsState::default(),
            projects: projects_ui::ProjectsState::default(),
            community: community_ui::CommunityState::default(),
        };
        app.reload_config_dependents(&cc.egui_ctx);

        // Startup: explicit CLI path wins, else the last session.
        let state = app.store.load_state();
        app.load_projects(&state);
        app.recent = state
            .get("recent_files")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(PathBuf::from))
            .filter(|p| p.is_file())
            .collect();
        match initial_path {
            Some(p) if p.is_dir() => app.open_project(p),
            Some(p) => {
                if let Some(root) = phorge_core::project::find_project_root(&p) {
                    app.open_project(root);
                }
                app.open_file(&p);
            }
            None if app.settings.ui.reopen_last_project => {
                if let Some(root) = state.get("last_project").and_then(|v| v.as_str()) {
                    let root = PathBuf::from(root);
                    if root.is_dir() {
                        app.open_project(root);
                    }
                }
                for f in state
                    .get("open_files")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                {
                    if let Some(p) = f.as_str().map(PathBuf::from).filter(|p| p.is_file()) {
                        app.open_file(&p);
                    }
                }
            }
            None => {}
        }
        app.detect_toolchains();
        // Never from the tests: they must not depend on the network.
        if app.settings.ui.check_updates && !cfg!(test) {
            app.check_updates(false);
        }
        app
    }

    /// Asks GitHub for the latest release, in the background.
    fn check_updates(&mut self, manual: bool) {
        let tx = self.tasks_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(TaskEvent::Update {
                manual,
                result: crate::updates::latest(),
            });
        });
        if manual {
            self.notify("Checking for updates…".into());
        }
    }

    fn on_update(&mut self, manual: bool, result: Result<crate::updates::Release, String>) {
        match result {
            Ok(r) if crate::updates::is_newer(&r.version, self.version) => {
                self.notify(format!(
                    "Phorge {} is available: click ⬆ in the status bar to update",
                    r.version
                ));
                self.update = Some(r);
            }
            Ok(_) if manual => {
                self.notify(format!("Phorge {} is the latest version", self.version));
            }
            Err(e) if manual => self.notify(format!("Update check failed: {e}")),
            _ => {}
        }
    }

    // ----- configuration -------------------------------------------------

    fn reload_config_dependents(&mut self, ctx: &Context) {
        let updated = plugin_manager::update_bundled(&self.store.plugins_dir());
        if !updated.is_empty() {
            self.notify(format!("Updated plugins: {}", updated.join(", ")));
        }
        let (mut themes, mut theme_errors) = self.store.load_themes();
        let (keymap, key_errors) = Keymap::build(&self.settings.keymap);
        let (all_plugins, mut plugin_errors) =
            phorge_config::load_plugins(&self.store.plugins_dir());
        let plugins: Vec<phorge_config::Plugin> = all_plugins
            .iter()
            .filter(|p| !self.settings.plugins.disabled.contains(&p.key))
            .cloned()
            .collect();
        self.plugin_mgr.installed = all_plugins;
        // Templates: built-ins, then plugins', then the user's file (wins).
        let mut templates = phorge_config::builtin_templates();
        for p in &plugins {
            for t in &p.manifest.templates {
                plugin_errors.extend(
                    phorge_config::extend_templates(&mut templates, &p.dir.join(t))
                        .map(|e| format!("plugin {}: {e}", p.key)),
                );
            }
            // Plugin themes never replace a built-in or user theme of the same name.
            for t in &p.manifest.themes {
                match phorge_config::load_theme_file(&p.dir.join(t)) {
                    Ok(th) if !themes.iter().any(|x| x.name == th.name) => themes.push(th),
                    Ok(_) => {}
                    Err(e) => theme_errors.push(format!("plugin {}: {e}", p.key)),
                }
            }
        }
        // Community contributions: keyword languages and file icons.
        phorge_syntax::set_languages(crate::community::languages(&plugins));
        let (rules, icon_errors) =
            crate::community::icon_rules(&plugins, &self.settings.ui.icon_pack);
        crate::icons::set_rules(rules);
        plugin_errors.extend(icon_errors);
        self.icon_packs = crate::community::icon_pack_names(&plugins);
        let template_error =
            phorge_config::extend_templates(&mut templates, &self.store.templates_path());
        self.templates = templates;
        self.themes = themes;
        self.keymap = keymap;
        self.plugins = plugins;
        // A plugin added or removed a framework this project uses.
        if self.project.is_some() {
            self.redetect();
        }
        self.wasm.clear();
        self.config_errors.retain(|e| {
            !e.contains("theme")
                && !e.contains("keymap")
                && !e.contains("plugin")
                && !e.contains("templates.toml")
        });
        self.config_errors.extend(template_error);
        self.config_errors.extend(theme_errors);
        self.config_errors.extend(key_errors);
        self.config_errors.extend(plugin_errors);
        self.bind_plugin_keys();
        self.theme = self
            .themes
            .iter()
            .find(|t| t.name == self.settings.theme)
            .cloned()
            .unwrap_or_else(|| self.themes[0].clone());
        theme::apply(ctx, &self.theme, &self.settings);
    }

    fn settings_changed(&mut self, ctx: &Context) {
        if let Err(e) = self.store.save_settings(&self.settings) {
            self.notify(format!("Could not save settings: {e}"));
        }
        self.reload_config_dependents(ctx);
    }

    fn poll_config(&mut self, ctx: &Context) {
        let now = ctx.input(|i| i.time);
        if now - self.last_config_poll < 1.0 {
            return;
        }
        self.last_config_poll = now;
        if self.store.settings_changed_on_disk() {
            match self.store.load_settings() {
                Ok(s) => {
                    self.settings = s;
                    self.config_errors.clear();
                    self.reload_config_dependents(ctx);
                    self.notify("Settings reloaded".into());
                }
                Err(e) => self.config_errors = vec![e.to_string()],
            }
        }
    }

    fn notify(&mut self, msg: String) {
        log::info!("{msg}");
        self.status = Some((msg, 0.0));
    }

    // ----- documents & project ------------------------------------------

    /// Esc closes the frontmost tool window (Languages & Drivers, Plugins,
    /// Settings) when nothing else used the key (menus, palette, editor).
    fn close_window_on_escape(&mut self, ctx: &Context) {
        if egui::Popup::is_any_open(ctx) {
            return;
        }
        let any = self.installer.open
            || self.plugin_mgr.open
            || self.ai.settings_open
            || self.apps.edit.is_some()
            || self.settings_open;
        if !any || !ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            return;
        }
        if self.apps.edit.is_some() {
            self.apps.edit = None;
        } else if self.installer.open {
            self.installer.open = false;
        } else if self.plugin_mgr.open {
            self.plugin_mgr.open = false;
        } else if self.ai.settings_open {
            self.ai.settings_open = false;
        } else {
            self.settings_open = false;
        }
    }

    fn open_project(&mut self, root: PathBuf) {
        let root = std::fs::canonicalize(&root).map(strip_unc).unwrap_or(root);
        // Tabs of the previous project go (unsaved ones stay, so nothing is lost).
        if self.project.as_ref().is_some_and(|p| p.root != root) {
            for i in (0..self.docs.len()).rev() {
                let outside = self.docs[i]
                    .doc
                    .path
                    .as_ref()
                    .is_none_or(|p| !p.starts_with(&root));
                if outside && !self.docs[i].doc.is_dirty() {
                    self.close_tab(i, true);
                }
            }
        }
        let tree = ProjectTree::scan(
            &root,
            &self.settings.project.excluded_dirs,
            self.settings.project.max_files,
        );
        self.symbol_index.clear();
        tasks::index_symbols(self.tasks_tx.clone(), tree.files.clone());
        self.note_recent_project(&root);
        self.project = Some(Project { root, tree });
        self.reset_apps();
        self.start_lsp();
        self.git = GitState::default();
        self.git_action(GitAction::Refresh);
        self.detect_framework();
    }

    /// Looks for apps again; the framework panel starts over only when the
    /// apps or their frameworks changed.
    fn redetect(&mut self) {
        let key = |s: &Self| -> Vec<(PathBuf, String)> {
            s.apps
                .found
                .modules
                .iter()
                .map(|m| (m.dir.clone(), m.frameworks().join("/")))
                .collect()
        };
        let before = key(self);
        self.detect_apps();
        if key(self) != before {
            self.detect_framework();
        }
    }

    fn refresh_project(&mut self) {
        if let Some(p) = &mut self.project {
            p.tree = ProjectTree::scan(
                &p.root,
                &self.settings.project.excluded_dirs,
                self.settings.project.max_files,
            );
            tasks::index_symbols(self.tasks_tx.clone(), p.tree.files.clone());
            self.redetect();
        }
    }

    fn open_file(&mut self, path: &Path) {
        let path = std::fs::canonicalize(path)
            .map(strip_unc)
            .unwrap_or_else(|_| path.to_path_buf());
        // SQL files complete table and column names: load the schema.
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("sql"))
        {
            self.db_ensure_schema();
        }
        if let Some(i) = self
            .docs
            .iter()
            .position(|d| d.doc.path.as_deref() == Some(path.as_path()))
        {
            self.active = i;
            return;
        }
        let opened = if crate::images::is_raster(&path) && path.is_file() {
            Ok(Document::open_binary(&path))
        } else {
            Document::open(&path)
        };
        match opened {
            Ok(doc) => {
                let mut od = OpenDoc::new(doc);
                if let Some(diags) = self.lsp_diags.get(&path) {
                    od.lsp_diags = convert_lsp_diags(&od.doc.text, diags);
                }
                self.docs.push(od);
                self.active = self.docs.len() - 1;
            }
            Err(e) => self.notify(e.to_string()),
        }
    }

    fn active_doc(&mut self) -> Option<&mut OpenDoc> {
        self.docs.get_mut(self.active)
    }

    fn save_doc(&mut self, i: usize, ctx: &Context) -> bool {
        self.save_doc_with(i, ctx, true)
    }

    /// Saves without running plugin on-save hooks.
    fn save_doc_no_hooks(&mut self, i: usize, ctx: &Context) -> bool {
        self.save_doc_with(i, ctx, false)
    }

    fn save_doc_with(&mut self, i: usize, ctx: &Context, hooks: bool) -> bool {
        let editor_settings = self.settings.editor.clone();
        // An image has nothing to save.
        if self.docs.get(i).is_some_and(|d| d.doc.is_binary()) {
            return true;
        }
        // Local history: the text on disk before the first save is kept too.
        if let Some(path) = self.docs.get(i).and_then(|d| d.doc.path.clone())
            && self.history().list(&path).is_empty()
            && let Ok(disk) = std::fs::read_to_string(&path)
        {
            self.snapshot(&path, &disk, "original");
        }
        let Some(od) = self.docs.get_mut(i) else {
            return false;
        };
        if od.doc.path.is_none() {
            let Some(path) = FileDialog::new().set_file_name("untitled.php").save_file() else {
                return false;
            };
            od.doc.path = Some(path);
        }
        od.prepare_save(&editor_settings);
        if let Err(e) = od.doc.save() {
            self.notify(e.to_string());
            return false;
        }
        let path = od.doc.path.clone().unwrap_or_default();
        let is_php = od.doc.is_php();
        self.snapshot(&path, &self.docs[i].doc.text, "save");
        if let (Some(lsp), Ok(u)) = (
            pick_lsp(&self.lsp, &self.servers, &path, is_php),
            uri::from_path(&path),
        ) {
            let _ = lsp.client.did_save(&u);
        }
        if is_php && self.settings.php.lint_on_save {
            tasks::lint(
                self.tasks_tx.clone(),
                self.settings.php.executable.clone(),
                path.clone(),
                self.interp(),
                false,
            );
        }
        // Editing the config inside the IDE applies it immediately.
        if path == self.store.settings_path() {
            self.last_config_poll = 0.0;
            self.poll_config(ctx);
        }
        if hooks {
            self.upload_on_save(&path);
        }
        if self.git.loaded {
            self.git_action(GitAction::Refresh);
        }
        if is_php && self.settings.php.analyze_on_save {
            self.run_analysis(path.clone(), false);
        }
        if is_php && self.project.is_some() {
            tasks::index_symbols(self.tasks_tx.clone(), vec![path.clone()]);
        }
        if hooks {
            self.run_save_hooks(&path);
        }
        self.notify(format!("Saved {}", path.display()));
        true
    }

    fn close_tab(&mut self, i: usize, force: bool) {
        if i >= self.docs.len() {
            return;
        }
        if !force && self.docs[i].doc.is_dirty() {
            self.confirm_close = Some(CloseIntent::Tab(i));
            return;
        }
        let od = self.docs.remove(i);
        if let Some(path) = &od.doc.path
            && let Some(lsp) = pick_lsp(&self.lsp, &self.servers, path, od.doc.is_php())
            && od.lsp_version.is_some()
            && let Ok(u) = uri::from_path(path)
        {
            let _ = lsp.client.did_close(&u);
        }
        if self.active >= self.docs.len() {
            self.active = self.docs.len().saturating_sub(1);
        }
    }

    fn goto(&mut self, path: &Path, line: usize) {
        self.push_nav();
        self.open_file(path);
        if let Some(od) = self.active_doc() {
            od.goto_line(line);
        }
    }

    /// Where PHP runs for this project.
    pub(crate) fn interp(&self) -> crate::interpreter::Interp {
        crate::interpreter::Interp::from_settings(
            &self.settings.interpreter,
            self.project.as_ref().map(|p| p.root.as_path()),
        )
    }

    // ----- navigation history ----------------------------------------------

    fn current_location(&self) -> Option<(PathBuf, usize)> {
        let od = self.docs.get(self.active)?;
        Some((od.doc.path.clone()?, od.cursor_byte()))
    }

    /// Records the current place before a jump.
    fn push_nav(&mut self) {
        let Some(loc) = self.current_location() else {
            return;
        };
        self.nav.truncate(self.nav_pos);
        if self.nav.last() != Some(&loc) {
            self.nav.push(loc);
        }
        if self.nav.len() > 100 {
            self.nav.remove(0);
        }
        self.nav_pos = self.nav.len();
    }

    fn nav_jump(&mut self, (path, byte): (PathBuf, usize)) {
        self.open_file(&path);
        if let Some(od) = self.active_doc() {
            od.goto_byte(byte);
        }
    }

    fn nav_back(&mut self) {
        if self.nav_pos == self.nav.len() {
            // Remember where we are so Forward can return here.
            if let Some(loc) = self.current_location()
                && self.nav.last() != Some(&loc)
            {
                self.nav.push(loc);
            }
            self.nav_pos = self.nav.len().saturating_sub(1);
        }
        if self.nav_pos == 0 {
            return;
        }
        self.nav_pos -= 1;
        let loc = self.nav[self.nav_pos].clone();
        self.nav_jump(loc);
    }

    fn nav_forward(&mut self) {
        if self.nav_pos + 1 >= self.nav.len() {
            return;
        }
        self.nav_pos += 1;
        let loc = self.nav[self.nav_pos].clone();
        self.nav_jump(loc);
    }

    /// Moves the active file to the front of the recent list.
    fn track_recent(&mut self) {
        let Some(p) = self.docs.get(self.active).and_then(|d| d.doc.path.clone()) else {
            return;
        };
        if self.recent.first() == Some(&p) {
            return;
        }
        self.recent.retain(|r| r != &p);
        self.recent.insert(0, p);
        self.recent.truncate(30);
    }

    // ----- language server -------------------------------------------------

    fn start_lsp(&mut self) {
        self.lsp = None;
        self.servers.clear();
        self.servers_tried.clear();
        self.lsp_diags.clear();
        for d in &mut self.docs {
            d.lsp_version = None;
            d.lsp_diags.clear();
        }
        if self.project.is_none() {
            return;
        }
        if !self.settings.lsp.enabled {
            self.lsp_status = "Language server: disabled".into();
            return;
        }
        // Servers start when a file of their language is opened (see
        // `start_needed_servers`), and stop when none has been open for a while.
        self.lsp_status = "Language servers start when a file needs one".into();
    }

    fn start_php_server(&mut self) {
        let Some(root) = self.server_root(&["composer.json"]) else {
            return;
        };
        let cfg = &self.settings.lsp;
        let init = cfg
            .initialization_options
            .as_ref()
            .and_then(|t| serde_json::to_value(t).ok());
        match LspClient::spawn(&cfg.command, &cfg.args, &root, init) {
            Ok((client, rx)) => {
                if let Some(v) = self.server_settings(&cfg.command) {
                    client.set_settings(v);
                }
                self.lsp_status = format!("Language server: starting {}…", cfg.command);
                self.lsp = Some(Lsp {
                    client,
                    rx,
                    ready: false,
                    name: cfg.command.clone(),
                    label: "PHP".into(),
                    exts: Vec::new(),
                    idle_since: None,
                });
            }
            Err(e) => {
                self.lsp_status = format!("Language server: unavailable ({e:#})");
                self.lsp_log.push_back(self.lsp_status.clone());
            }
        }
    }

    fn poll_lsp(&mut self, ctx: &Context) {
        // Events from every server, tagged with their source (None = PHP).
        let mut events: Vec<(Option<usize>, LspEvent)> = Vec::new();
        if let Some(l) = &self.lsp {
            events.extend(l.rx.try_iter().map(|e| (None, e)));
        }
        for (i, s) in self.servers.iter().enumerate() {
            events.extend(s.rx.try_iter().map(|e| (Some(i), e)));
        }
        for (src, ev) in events {
            match ev {
                LspEvent::Ready { server_name } => {
                    let server = match src {
                        None => self.lsp.as_mut(),
                        Some(i) => self.servers.get_mut(i),
                    };
                    if let Some(l) = server {
                        l.ready = true;
                        l.name.clone_from(&server_name);
                    }
                    self.lsp_status = self.servers_status(&server_name);
                }
                LspEvent::Diagnostics {
                    uri: u,
                    diagnostics,
                } => {
                    let Some(path) = uri::to_path(&u) else {
                        continue;
                    };
                    let path = std::fs::canonicalize(&path).map(strip_unc).unwrap_or(path);
                    if let Some(od) = self
                        .docs
                        .iter_mut()
                        .find(|d| d.doc.path.as_deref() == Some(path.as_path()))
                    {
                        od.lsp_diags = convert_lsp_diags(&od.doc.text, &diagnostics);
                        od.diags_changed();
                    }
                    if diagnostics.is_empty() {
                        self.lsp_diags.remove(&path);
                    } else {
                        self.lsp_diags.insert(path, diagnostics);
                    }
                }
                LspEvent::Completion { request, items } => {
                    if let Some((id, doc)) = self.pending_completion
                        && id == request
                    {
                        self.pending_completion = None;
                        if let Some(od) = self.docs.iter().find(|d| d.doc.id == doc) {
                            let anchor = word_start(&od.doc.text, od.cursor_byte());
                            let mut items = items;
                            let prefix = od
                                .doc
                                .text
                                .get(anchor..od.cursor_byte())
                                .unwrap_or("")
                                .to_owned();
                            // Server suggestions first, then built-in ones it lacks.
                            let mut seen: std::collections::HashSet<String> =
                                items.iter().map(|i| i.label.clone()).collect();
                            for it in self.local_completions(od, &prefix) {
                                if seen.insert(it.label.clone()) {
                                    items.push(it);
                                }
                            }
                            self.completion = (!items.is_empty()).then_some(Completion {
                                doc,
                                items,
                                selected: 0,
                                anchor,
                            });
                        }
                    }
                }
                LspEvent::Hover { request, markdown } => {
                    if self.pending_hover == Some(request) {
                        self.pending_hover = None;
                        if markdown.trim().is_empty() {
                            self.notify("No documentation found".into());
                        } else if let Some(od) = self.docs.get(self.active) {
                            self.hover = Some((od.doc.id, markdown));
                        }
                    }
                }
                LspEvent::SignatureHelp { request, help } => self.on_signature(request, help),
                LspEvent::InlayHints { request, hints } => self.on_inlay_hints(request, hints),
                LspEvent::Definition { request, locations } => {
                    let implementation = self.intel.implementation.take();
                    if self.pending_definition == Some(request) && locations.len() > 1 {
                        self.pending_definition = None;
                        let what = implementation.unwrap_or_default();
                        self.show_locations(
                            format!("implementations of {what}"),
                            "language server",
                            &locations,
                        );
                    } else if self.pending_definition == Some(request) {
                        self.pending_definition = None;
                        match locations.first() {
                            Some(loc) => {
                                if let Some(path) = uri::to_path(&loc.uri) {
                                    self.push_nav();
                                    self.open_file(&path);
                                    if let Some(od) = self.active_doc() {
                                        let text = &od.doc.text;
                                        let byte = LineIndex::new(text).lsp_to_byte(
                                            text,
                                            loc.range.start.line,
                                            loc.range.start.character,
                                        );
                                        od.goto_byte(byte);
                                    }
                                }
                            }
                            None => self.notify("No definition found".into()),
                        }
                    }
                }
                LspEvent::Rename { request, files } => self.on_rename_result(request, files),
                LspEvent::Formatting { request, edits } => self.on_formatting(ctx, request, edits),
                LspEvent::CodeActions { request, actions } => {
                    self.on_code_actions(request, actions)
                }
                LspEvent::CodeActionResolved { request, action } => {
                    self.on_code_action_resolved(request, action);
                }
                LspEvent::WorkspaceSymbols { request, symbols } => {
                    self.on_workspace_symbols(request, symbols);
                }
                LspEvent::ApplyEdit { files } => {
                    let (_, _, failures) = self.apply_file_edits(files);
                    if !failures.is_empty() {
                        self.notify(format!("Server edit failed for {}", failures.join(", ")));
                    }
                }
                LspEvent::References { request, locations } => {
                    self.on_references_result(request, locations);
                }
                LspEvent::Log(line) => {
                    self.lsp_log.push_back(line);
                    if self.lsp_log.len() > 2000 {
                        self.lsp_log.pop_front();
                    }
                }
                LspEvent::Exited(reason) => {
                    let name = match src {
                        None => self.lsp.take().map(|l| l.name),
                        Some(i) if i < self.servers.len() => Some(self.servers.remove(i).label),
                        Some(_) => None,
                    };
                    let name = name.unwrap_or_else(|| "Language server".into());
                    self.lsp_status = format!("{name} stopped: {reason}");
                    self.lsp_log.push_back(self.lsp_status.clone());
                    return;
                }
            }
        }
    }

    /// Status line text: the PHP server and the other running servers.
    fn servers_status(&self, latest: &str) -> String {
        let mut names: Vec<&str> = self
            .lsp
            .iter()
            .chain(&self.servers)
            .filter(|l| l.ready)
            .map(|l| l.name.as_str())
            .collect();
        names.dedup();
        if names.len() > 1 {
            format!("{} ready", names.join(" · "))
        } else {
            format!("{latest} ready")
        }
    }

    /// Every configured server for non-PHP files, plugins' included.
    fn language_servers(&self) -> Vec<phorge_config::LanguageServer> {
        let mut out = self.settings.lsp.servers.clone();
        for b in phorge_config::LanguageServer::builtin() {
            if !out.iter().any(|o| o.name == b.name) {
                out.push(b);
            }
        }
        for p in &self.plugins {
            for s in &p.manifest.language_servers {
                if !out.iter().any(|o| o.name == s.name) {
                    let mut s = s.clone();
                    // A command shipped in the plugin folder.
                    let local = p.dir.join(&s.command);
                    if local.is_file() {
                        s.command = local.display().to_string();
                    }
                    out.push(s);
                }
            }
        }
        out
    }

    /// Starts the server for each open non-PHP file type, once per project.
    fn start_needed_servers(&mut self) {
        if !self.settings.lsp.enabled {
            return;
        }
        if self.project.is_none() {
            return;
        }
        if self.lsp.is_none()
            && !self.servers_tried.contains("PHP")
            && self
                .docs
                .iter()
                .any(|d| d.doc.is_php() && d.doc.path.is_some())
        {
            self.servers_tried.insert("PHP".into());
            self.start_php_server();
        }
        let needed = self
            .docs
            .iter()
            .any(|d| !d.doc.is_php() && d.doc.path.is_some() && d.lsp_version.is_none());
        if !needed {
            return;
        }
        for spec in self.language_servers() {
            if !spec.enabled || self.servers_tried.contains(&spec.name) {
                continue;
            }
            if !self
                .docs
                .iter()
                .any(|d| d.doc.path.as_deref().is_some_and(|p| spec.handles(p)))
            {
                continue;
            }
            self.servers_tried.insert(spec.name.clone());
            let mut init = spec
                .initialization_options
                .as_ref()
                .and_then(|t| serde_json::to_value(t).ok());
            let mut spec = spec;
            let Some(root) = self.server_root(server_markers(&spec.extensions)) else {
                return;
            };
            if spec.command.contains("typescript-language-server") {
                // The project's TypeScript is in the app being edited.
                let app = self
                    .tool_root(|d| d.join("node_modules").join("typescript").is_dir())
                    .unwrap_or_else(|| root.clone());
                init = adapt_typescript(&root, &app, &mut spec, init);
            }
            match LspClient::spawn(&spec.command, &spec.args, &root, init) {
                Ok((client, rx)) => {
                    if let Some(v) = self.server_settings(&spec.command) {
                        client.set_settings(v);
                    }
                    self.lsp_status = format!("{}: starting {}…", spec.name, spec.command);
                    self.servers.push(Lsp {
                        client,
                        rx,
                        ready: false,
                        name: spec.name.clone(),
                        label: spec.name.clone(),
                        exts: spec.extensions.clone(),
                        idle_since: None,
                    });
                }
                Err(e) => {
                    let msg = format!("{} language server unavailable: {e:#}", spec.name);
                    self.lsp_log.push_back(msg.clone());
                    self.notify(msg);
                }
            }
        }
    }

    /// Sends didOpen/didChange for documents whose text changed, to the
    /// server for their language.
    /// Stops servers no open file has needed for `SERVER_IDLE`; they start
    /// again when such a file is opened.
    fn stop_idle_servers(&mut self) {
        let now = std::time::Instant::now();
        let open: Vec<(PathBuf, bool)> = self
            .docs
            .iter()
            .filter_map(|d| Some((d.doc.path.clone()?, d.doc.is_php())))
            .collect();
        let mut stopped = Vec::new();
        let php_needed = open.iter().any(|(_, php)| *php);
        if let Some(l) = &mut self.lsp {
            if php_needed {
                l.idle_since = None;
            } else if now.duration_since(*l.idle_since.get_or_insert(now)) > SERVER_IDLE {
                stopped.push(l.label.clone());
            }
        }
        let php_stopped = stopped.iter().any(|s| s == "PHP");
        if php_stopped {
            self.lsp = None;
        }
        let mut stopped_exts: Vec<String> = Vec::new();
        self.servers.retain_mut(|s| {
            let needed = open.iter().any(|(p, php)| {
                !php && p.extension().is_some_and(|e| {
                    s.exts
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(&e.to_string_lossy()))
                })
            });
            if needed {
                s.idle_since = None;
                return true;
            }
            let idle = now.duration_since(*s.idle_since.get_or_insert(now)) > SERVER_IDLE;
            if idle {
                stopped.push(s.label.clone());
                stopped_exts.extend(s.exts.iter().map(|e| e.to_lowercase()));
            }
            !idle
        });
        // Their diagnostics would otherwise stay in Problems forever.
        if php_stopped || !stopped_exts.is_empty() {
            self.lsp_diags.retain(|p, _| {
                let ext = p
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let php = matches!(ext.as_str(), "php" | "phtml" | "inc");
                !(php_stopped && php) && !stopped_exts.contains(&ext)
            });
        }
        for name in &stopped {
            self.servers_tried.remove(name);
            self.lsp_log.push_back(format!(
                "{name} language server stopped: no open file needs it"
            ));
        }
        if !stopped.is_empty() {
            self.lsp_status = format!("Stopped {} (unused)", stopped.join(", "));
        }
    }

    fn sync_lsp(&mut self) {
        self.stop_idle_servers();
        self.start_needed_servers();
        for od in &mut self.docs {
            let Some(path) = &od.doc.path else { continue };
            let Some(lsp) =
                pick_lsp(&self.lsp, &self.servers, path, od.doc.is_php()).filter(|l| l.ready)
            else {
                continue;
            };
            if od.lsp_version == Some(od.doc.version) {
                continue;
            }
            let Ok(u) = uri::from_path(path) else {
                continue;
            };
            let res = if od.lsp_version.is_none() {
                lsp.client.did_open(
                    &u,
                    phorge_syntax::Lang::language_id(path),
                    &od.doc.text,
                    od.doc.version,
                )
            } else {
                lsp.client.did_change(&u, &od.doc.text, od.doc.version)
            };
            if res.is_ok() {
                od.lsp_version = Some(od.doc.version);
            }
        }
    }

    /// Position of the active cursor as (uri, line, utf16 col).
    fn lsp_position(&self) -> Option<(phorge_lsp::lsp_types::Uri, u32, u32)> {
        let od = self.docs.get(self.active)?;
        let u = uri::from_path(od.doc.path.as_ref()?).ok()?;
        let text = &od.doc.text;
        let (line, col) = LineIndex::new(text).byte_to_lsp(text, od.cursor_byte());
        Some((u, line, col))
    }

    /// Shows the built-in suggestions at once, and asks the language
    /// server (if any) for its own, merged in when they arrive.
    fn request_completion(&mut self) {
        if self.pending_completion.is_some() {
            return;
        }
        self.sync_lsp();
        if let Some(od) = self.docs.get(self.active) {
            let anchor = word_start(&od.doc.text, od.cursor_byte());
            let prefix = od
                .doc
                .text
                .get(anchor..od.cursor_byte())
                .unwrap_or("")
                .to_owned();
            let items = self.local_completions(od, &prefix);
            if self.completion.is_none() && !items.is_empty() {
                self.completion = Some(Completion {
                    doc: od.doc.id,
                    items,
                    selected: 0,
                    anchor,
                });
            }
        }
        let Some((u, line, col)) = self.lsp_position() else {
            return;
        };
        let Some(lsp) = active_lsp!(self) else {
            return;
        };
        if let (Ok(id), Some(od)) = (
            lsp.client.completion(&u, line, col),
            self.docs.get(self.active),
        ) {
            self.pending_completion = Some((id, od.doc.id));
        }
    }

    fn request_definition(&mut self) {
        self.sync_lsp();
        let Some((u, line, col)) = self.lsp_position() else {
            return;
        };
        match active_lsp!(self) {
            Some(lsp) => self.pending_definition = lsp.client.definition(&u, line, col).ok(),
            None => self.notify("Go to definition needs a running language server".into()),
        }
    }

    fn request_hover(&mut self) {
        self.sync_lsp();
        let Some((u, line, col)) = self.lsp_position() else {
            return;
        };
        if let Some(lsp) = active_lsp!(self) {
            self.pending_hover = lsp.client.hover(&u, line, col).ok();
        }
    }

    // ----- completion popup -------------------------------------------------

    fn filtered_completions(&self) -> Vec<usize> {
        let Some(c) = &self.completion else {
            return Vec::new();
        };
        let Some(od) = self.docs.iter().find(|d| d.doc.id == c.doc) else {
            return Vec::new();
        };
        let cur = od.cursor_byte();
        let prefix = od.doc.text.get(c.anchor..cur).unwrap_or("");
        let prefix = prefix.trim_start_matches('$');
        let mut scored: Vec<(i64, usize)> = c
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| {
                let key = it
                    .filter_text
                    .as_deref()
                    .unwrap_or(&it.label)
                    .trim_start_matches('$');
                phorge_core::project::fuzzy_score(key, prefix).map(|s| (s, i))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, i)| i).take(100).collect()
    }

    fn handle_completion_keys(&mut self, ctx: &Context) {
        let Some(c) = &self.completion else { return };
        // Close when the cursor left the word being completed.
        let valid = self.docs.get(self.active).is_some_and(|od| {
            od.doc.id == c.doc && {
                let cur = od.cursor_byte();
                cur >= c.anchor
                    && !od.doc.text[c.anchor.min(cur)..cur].contains(char::is_whitespace)
            }
        });
        if !valid {
            self.completion = None;
            return;
        }
        let visible = self.filtered_completions();
        let (up, down, accept, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter)
                    || i.consume_key(Modifiers::NONE, Key::Tab),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        let Some(c) = &mut self.completion else {
            return;
        };
        if esc || visible.is_empty() {
            self.completion = None;
            return;
        }
        let pos = visible.iter().position(|&i| i == c.selected).unwrap_or(0);
        if up {
            c.selected = visible[pos.saturating_sub(1)];
        } else if down {
            c.selected = visible[(pos + 1).min(visible.len() - 1)];
        } else if !visible.contains(&c.selected) {
            c.selected = visible[0];
        }
        if accept {
            self.accept_completion();
        }
    }

    fn accept_completion(&mut self) {
        let Some(c) = self.completion.take() else {
            return;
        };
        let Some(item) = c.items.get(c.selected) else {
            return;
        };
        let Some(od) = self.docs.iter_mut().find(|d| d.doc.id == c.doc) else {
            return;
        };
        let text = &od.doc.text;
        let cur = od.cursor_byte();
        let (start, insert) = match &item.text_edit {
            Some(CompletionTextEdit::Edit(e)) => {
                let s = LineIndex::new(text).lsp_to_byte(
                    text,
                    e.range.start.line,
                    e.range.start.character,
                );
                (s.min(cur), e.new_text.clone())
            }
            Some(CompletionTextEdit::InsertAndReplace(e)) => {
                let s = LineIndex::new(text).lsp_to_byte(
                    text,
                    e.replace.start.line,
                    e.replace.start.character,
                );
                (s.min(cur), e.new_text.clone())
            }
            None => (
                c.anchor,
                item.insert_text
                    .clone()
                    .unwrap_or_else(|| item.label.clone()),
            ),
        };
        if item.insert_text_format == Some(phorge_lsp::lsp_types::InsertTextFormat::SNIPPET) {
            let path = od.doc.path.clone();
            let vars = self.snippet_vars(path.as_deref());
            if let Some(od) = self.docs.iter_mut().find(|d| d.doc.id == c.doc) {
                od.insert_snippet(start..cur, &insert, &self.settings.editor, &vars);
                od.request_focus = true;
            }
            return;
        }
        let caret = start + insert.len();
        od.replace_bytes(start..cur, &insert, caret);
        od.request_focus = true;
    }

    fn show_completion_popup(&mut self, ctx: &Context) {
        let visible = self.filtered_completions();
        let Some(c) = &self.completion else { return };
        let Some(anchor) = self
            .docs
            .get(self.active)
            .and_then(|od| popup_anchor(od.cursor_rect))
        else {
            return;
        };
        let mut clicked = None;
        egui::Area::new("completion".into())
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(320.0);
                    // Tall enough for up to 10 rows: egui otherwise keeps the
                    // height of the first, shorter list and cuts rows in half.
                    let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
                    egui::ScrollArea::vertical()
                        .min_scrolled_height((visible.len().min(10) as f32 * row).min(260.0))
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for &i in &visible {
                                let it = &c.items[i];
                                let sel = i == c.selected;
                                let r = ui.horizontal(|ui| {
                                    let r = ui.selectable_label(
                                        sel,
                                        RichText::new(&it.label).monospace(),
                                    );
                                    if let Some(d) = &it.detail {
                                        ui.weak(d.chars().take(60).collect::<String>());
                                    }
                                    r
                                });
                                if sel {
                                    r.inner.scroll_to_me(None);
                                }
                                if r.inner.clicked() {
                                    clicked = Some(i);
                                }
                            }
                        });
                });
            });
        if let Some(i) = clicked
            && let Some(c) = &mut self.completion
        {
            c.selected = i;
            self.accept_completion();
        }
    }

    fn show_hover(&mut self, ctx: &Context) {
        let Some((doc, text)) = &self.hover else {
            return;
        };
        let od = self.docs.get(self.active);
        if od.is_none_or(|o| o.doc.id != *doc)
            || ctx.input(|i| i.key_pressed(Key::Escape) || i.pointer.any_click())
        {
            self.hover = None;
            return;
        }
        let Some(anchor) = od.and_then(|o| popup_anchor(o.cursor_rect)) else {
            return;
        };
        egui::Area::new("hover".into())
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(560.0);
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            for block in text.split("```").enumerate() {
                                let (i, chunk) = block;
                                let chunk = chunk.trim_start_matches("php").trim();
                                if chunk.is_empty() {
                                    continue;
                                }
                                if i % 2 == 1 {
                                    ui.label(RichText::new(chunk).monospace());
                                } else {
                                    ui.label(chunk.replace("**", "").replace("__", ""));
                                }
                            }
                        });
                });
            });
    }

    // ----- commands -----------------------------------------------------------

    fn handle_shortcuts(&mut self, ctx: &Context) {
        if self.confirm_close.is_some() || self.rename.is_some() || self.replace_plan.is_some() {
            return;
        }
        let mut bindings: Vec<(String, KeyboardShortcut, Modifiers)> = self
            .keymap
            .bindings
            .iter()
            .filter_map(|(cmd, sc)| {
                let key =
                    Key::from_name(&sc.key).or_else(|| Key::from_name(&sc.key.to_uppercase()))?;
                let mut m = Modifiers::NONE;
                if sc.ctrl {
                    m |= Modifiers::COMMAND;
                }
                if sc.shift {
                    m |= Modifiers::SHIFT;
                }
                if sc.alt {
                    m |= Modifiers::ALT;
                }
                Some((cmd.clone(), KeyboardShortcut::new(m, key), m))
            })
            .collect();
        // Most specific chords first, and require exact shift/alt state.
        bindings.sort_by_key(|(_, _, m)| {
            std::cmp::Reverse(u8::from(m.shift) + u8::from(m.alt) + u8::from(m.command))
        });
        // The terminal gets every key except Alt chords (tool windows).
        if ctx.memory(|m| m.has_focus(Terminal::id())) || self.ai.has_focus(ctx) {
            bindings.retain(|(_, _, m)| m.alt && !m.command);
        }
        let mut fired = Vec::new();
        ctx.input_mut(|i| {
            for (cmd, sc, m) in &bindings {
                if i.modifiers.shift == m.shift
                    && i.modifiers.alt == m.alt
                    && i.consume_shortcut(sc)
                {
                    fired.push(cmd.clone());
                }
            }
        });
        for cmd in fired {
            self.run_command(ctx, &cmd);
        }
    }

    /// Saves and runs the active PHP file (with extra interpreter args).
    /// The current file's path if it is PHP; otherwise says so.
    pub(super) fn active_php_path(&mut self) -> Option<PathBuf> {
        let od = self.docs.get(self.active)?;
        let path = od.doc.path.clone()?;
        if od.doc.is_php() {
            return Some(path);
        }
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        self.notify(format!("{name} is not a PHP file"));
        None
    }

    fn run_php_file(&mut self, ctx: &Context, args: Vec<String>) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        if od.doc.is_dirty() {
            self.save_doc(self.active, ctx);
        }
        let Some(path) = self.docs.get(self.active).and_then(|d| d.doc.path.clone()) else {
            return;
        };
        let cwd = self.project.as_ref().map_or_else(
            || path.parent().map(Path::to_path_buf).unwrap_or_default(),
            |p| p.root.clone(),
        );
        self.run_output.clear();
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Run;
        tasks::run_php(
            self.tasks_tx.clone(),
            tasks::PhpRun {
                php: self.settings.php.executable.clone(),
                php_args: args,
                file: path,
                cwd,
                interp: self.interp(),
                ..Default::default()
            },
        );
    }

    /// Runs a command in the integrated terminal (it can prompt there:
    /// UAC, sudo, licences), changing to `cwd` first.
    pub(super) fn run_in_terminal(&mut self, line: String, cwd: PathBuf) {
        let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
        let cd = crate::installers::ShellKind::of(&shell).cd_then(&cwd);
        // A shell that has exited cannot take the command: start a new one.
        if self.terminal.as_ref().is_some_and(Terminal::has_exited) {
            self.terminal = None;
        }
        self.pending_terminal = Some((format!("{cd}{line}"), cwd));
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Terminal;
    }

    fn terminal_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(t) = &mut self.terminal {
            t.exit_code(); // notices that the shell ended
        }
        if self.terminal.as_ref().is_some_and(Terminal::has_exited) {
            ui.horizontal(|ui| {
                ui.weak("The shell exited.");
                if ui.button("Restart").clicked() {
                    self.terminal = None;
                }
            });
        }
        if self.terminal.is_none() {
            let cwd = self
                .project
                .as_ref()
                .map(|p| p.root.clone())
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default();
            let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
            match Terminal::spawn(&shell, &cwd, ui.ctx().clone()) {
                Ok(t) => self.terminal = Some(t),
                Err(e) => {
                    ui.colored_label(
                        theme::c32(self.theme.ui.error),
                        format!("Cannot start `{shell}`: {e}"),
                    );
                    return;
                }
            }
        }
        if let Some(t) = &mut self.terminal {
            if !t.has_exited()
                && let Some((line, _)) = self.pending_terminal.take()
            {
                t.run_line(&line);
            }
            let (fg, bg) = (
                theme::c32(self.theme.ui.text),
                theme::c32(self.theme.ui.editor_background),
            );
            t.show(ui, self.settings.editor.font_size, fg, bg);
        }
    }

    fn run_tests(&mut self, ctx: &Context, scope: TestScope) {
        self.run_tests_with(ctx, scope, crate::testing::TestOptions::default());
    }

    fn run_tests_with(
        &mut self,
        ctx: &Context,
        scope: TestScope,
        opts: crate::testing::TestOptions,
    ) {
        let file = match &scope {
            TestScope::File(f) => Some(f.clone()),
            TestScope::Filter { file, .. } => file.clone(),
            _ => None,
        };
        let root = match file {
            Some(f) => self.php_root_of(&f),
            None => self.php_root(),
        };
        let Some(root) = root else {
            return self.notify("Open a project to run its tests".into());
        };
        // Save first so the tests see the current code.
        for i in 0..self.docs.len() {
            if self.docs[i].doc.is_dirty() && self.docs[i].doc.path.is_some() {
                self.save_doc(i, ctx);
            }
        }
        self.tests.output.clear();
        self.tests.running = true;
        self.tests.last_scope = Some(scope.clone());
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Tests;
        crate::testing::run_tests(
            &self.tasks_tx,
            root,
            &self.settings.php.executable,
            scope,
            opts,
        );
    }

    fn test_scope_at_cursor(&self) -> Option<TestScope> {
        let od = self.docs.get(self.active)?;
        let pattern = crate::testing::test_at(&od.doc.text, od.cursor_byte())?;
        Some(TestScope::Filter {
            file: od.doc.path.clone(),
            pattern,
        })
    }

    fn composer(&mut self, args: &[&str]) {
        let Some(root) = self.php_root() else {
            return;
        };
        let (program, base) = crate::testing::composer_command(
            &root,
            &self.settings.php.composer,
            &self.settings.php.executable,
        );
        self.run_output.clear();
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Run;
        let (interp, php) = (self.interp(), self.settings.php.executable.clone());
        crate::testing::run_composer(&self.tasks_tx, root, program, base, args, interp, php);
    }

    fn composer_tab(&mut self, ui: &mut egui::Ui) {
        let Some(root) = self.php_root() else {
            ui.weak("Open a project to use Composer.");
            return;
        };
        let scripts = match &self.composer_scripts {
            Some((r, s)) if *r == root => s.clone(),
            _ => {
                let s = crate::testing::composer_scripts(&root);
                self.composer_scripts = Some((root.clone(), s.clone()));
                s
            }
        };
        let app = self
            .apps
            .found
            .modules
            .iter()
            .find(|m| m.dir == root)
            .map(|m| m.name.clone());
        let mut run: Option<Vec<String>> = None;
        ui.horizontal(|ui| {
            if self.apps.found.modules.len() > 1
                && let Some(app) = &app
            {
                ui.label(RichText::new(app).strong());
            }
            for (label, args) in [
                ("install", "install"),
                ("update", "update"),
                ("dump-autoload", "dump-autoload"),
            ] {
                if ui.button(label).clicked() {
                    run = Some(vec![args.to_owned()]);
                }
            }
            if ui
                .button("⟳")
                .on_hover_text("Reload composer.json")
                .clicked()
            {
                self.composer_scripts = None;
            }
        });
        ui.separator();
        if scripts.is_empty() {
            ui.weak("No scripts in composer.json.");
        }
        egui::ScrollArea::vertical()
            .id_salt("composer")
            .show(ui, |ui| {
                for name in &scripts {
                    ui.horizontal(|ui| {
                        if ui.small_button("▶").clicked() {
                            run = Some(vec!["run-script".into(), name.clone()]);
                        }
                        ui.label(RichText::new(name).monospace());
                    });
                }
            });
        if let Some(args) = run {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            self.composer(&args);
        }
    }

    fn show_tab(&mut self, tab: BottomTab) {
        if self.settings.ui.show_bottom_panel && self.bottom_tab == tab {
            self.settings.ui.show_bottom_panel = false;
        } else {
            self.settings.ui.show_bottom_panel = true;
            self.bottom_tab = tab;
            if tab == BottomTab::Terminal
                && let Some(t) = &mut self.terminal
            {
                t.request_focus = true;
            }
        }
    }

    /// Requests the committed text of the active file and recomputes its
    /// gutter marks when the text changed.
    fn update_git_marks(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let Some(path) = od.doc.path.clone() else {
            return;
        };
        if self.git.not_repo || self.project.is_none() {
            self.git_marks = None;
            return;
        }
        // Blame labels only make sense for the saved file.
        if od.doc.is_dirty() {
            self.git.blame.remove(&path);
        }
        let Some(base) = self.git.bases.get(&path) else {
            self.git_marks = None;
            if self.git.requested.insert(path.display().to_string()) {
                self.git_action(GitAction::Base(path));
            }
            return;
        };
        let Some(base) = base else {
            self.git_marks = None; // untracked
            return;
        };
        let (id, version) = (od.doc.id, od.doc.version);
        if self
            .git_marks
            .as_ref()
            .is_some_and(|m| m.0 == id && m.1 == version && m.2 == base.len())
        {
            return;
        }
        let marks = crate::git::line_changes(base, &od.doc.text);
        self.git_marks = Some((id, version, base.len(), marks));
    }

    fn git_action(&mut self, action: GitAction) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return;
        };
        if let GitAction::Open(rel) = &action {
            let path = self.git.top.clone().unwrap_or(root).join(rel);
            self.open_file(&path);
            return;
        }
        if !matches!(
            action,
            GitAction::Base(_)
                | GitAction::Blame(_)
                | GitAction::Log
                | GitAction::Branches
                | GitAction::Show(_)
                | GitAction::Diff(..)
        ) {
            self.git.busy = true;
        }
        crate::git::run(
            &self.tasks_tx,
            root,
            action,
            self.git.message.trim().to_owned(),
        );
    }

    fn run_command(&mut self, ctx: &Context, id: &str) {
        if let Some(i) = id.strip_prefix("runconfig.").and_then(|i| i.parse().ok()) {
            return self.run_configuration(ctx, i);
        }
        if id.starts_with("plugin.") {
            return self.run_plugin(ctx, id);
        }
        if self.apps_command(ctx, id) || self.docker_command(id) || self.deploy_command(ctx, id) {
            return;
        }
        match id {
            "plugins.open_folder" => {
                let dir = self.store.plugins_dir();
                let _ = std::fs::create_dir_all(&dir);
                open_in_file_manager(&dir);
            }
            "api.export_postman" => self.export_api_command(api_export_ui::ExportFormat::Postman),
            "api.export_openapi_yaml" => {
                self.export_api_command(api_export_ui::ExportFormat::OpenApiYaml)
            }
            "api.export_openapi_json" => {
                self.export_api_command(api_export_ui::ExportFormat::OpenApiJson)
            }
            "api.export_http" => self.export_api_command(api_export_ui::ExportFormat::Http),
            "api.export_markdown" => self.export_api_command(api_export_ui::ExportFormat::Markdown),
            "toolchains.manage" => {
                let tool = self
                    .docs
                    .get(self.active)
                    .and_then(|d| d.syntax())
                    .and_then(|s| crate::toolchains::Tool::for_lang(s.lang()));
                self.open_installer(tool, false);
            }
            "plugins.manage" => {
                self.plugin_mgr.open = true;
                self.reload_config_dependents(ctx);
            }
            "plugins.reload" => {
                self.reload_config_dependents(ctx);
                self.notify(format!("{} plugin(s) loaded", self.plugins.len()));
            }
            "file.new" => {
                self.docs.push(OpenDoc::new(Document::new_untitled()));
                self.active = self.docs.len() - 1;
            }
            "file.new_in_project" | "file.new_folder" => {
                let kind = if id == "file.new_folder" {
                    file_ops_ui::FileOpKind::NewFolder
                } else {
                    file_ops_ui::FileOpKind::NewFile
                };
                match self.new_item_dir() {
                    Some(dir) => self.start_file_op(kind, dir),
                    None => self.notify("Open a project folder first".into()),
                }
            }
            "file.local_history" => match self.active_file() {
                Some(p) => self.show_history(p),
                None => self.notify("The active tab has no file on disk".into()),
            },
            "file.recently_deleted" => self.show_deleted(),
            "file.rename" | "file.delete" => {
                let kind = if id == "file.delete" {
                    file_ops_ui::FileOpKind::Delete
                } else {
                    file_ops_ui::FileOpKind::Rename
                };
                match self.active_file() {
                    Some(p) => self.start_file_op(kind, p),
                    None => self.notify("The active tab has no file on disk".into()),
                }
            }
            "file.open" => {
                let mut dlg = FileDialog::new()
                    .add_filter("PHP", &["php", "phtml", "inc"])
                    .add_filter("All", &["*"]);
                if let Some(p) = &self.project {
                    dlg = dlg.set_directory(&p.root);
                }
                if let Some(path) = dlg.pick_file() {
                    self.open_file(&path);
                }
            }
            "file.save" => {
                let php = self.docs.get(self.active).is_some_and(|d| d.doc.is_php());
                if self.settings.editor.format_on_save && php {
                    self.format_active(ctx, true);
                } else {
                    self.save_doc(self.active, ctx);
                }
            }
            "file.save_as" => {
                if let Some(from) = self
                    .docs
                    .get(self.active)
                    .filter(|d| d.doc.is_binary())
                    .and_then(|d| d.doc.path.clone())
                {
                    let name = self.docs[self.active].doc.title();
                    if let Some(to) = FileDialog::new().set_file_name(name).save_file()
                        && to != from
                    {
                        match std::fs::copy(&from, &to) {
                            Ok(_) => self.open_file(&to),
                            Err(e) => self.notify(format!("Could not save a copy: {e}")),
                        }
                    }
                } else if let Some(od) = self.active_doc()
                    && let Some(path) = FileDialog::new().set_file_name(od.doc.title()).save_file()
                {
                    od.doc.path = Some(path);
                    od.lsp_version = None;
                    self.save_doc(self.active, ctx);
                }
            }
            "file.save_all" => {
                for i in 0..self.docs.len() {
                    if self.docs[i].doc.is_dirty() && self.docs[i].doc.path.is_some() {
                        self.save_doc(i, ctx);
                    }
                }
            }
            "file.close" => self.close_tab(self.active, false),
            "project.open" => {
                if let Some(dir) = FileDialog::new().pick_folder() {
                    self.request_open_project(dir);
                }
            }
            "project.toggle_saved" => {
                if let Some(root) = self.project.as_ref().map(|p| p.root.clone()) {
                    self.toggle_saved_project(&root);
                }
            }
            "project.refresh" => self.refresh_project(),
            "project.close" => {
                self.project = None;
                self.reset_apps();
                self.detect_framework();
                self.lsp = None;
                self.servers.clear();
                self.lsp_status = "Language server: off".into();
            }
            "palette.open" => self.palette.open(">"),
            "navigate.file" => self.palette.open(""),
            "navigate.symbol" => self.palette.open("@"),
            "navigate.line" => self.palette.open(":"),
            "navigate.definition" => self.goto_declaration(),
            "search.in_files" => {
                self.settings.ui.show_bottom_panel = true;
                self.bottom_tab = BottomTab::Find;
                self.find.focus = true;
                if let Some(od) = self.docs.get(self.active)
                    && !od.selection_bytes().is_empty()
                {
                    let t = &od.doc.text[od.selection_bytes()];
                    if !t.contains('\n') {
                        self.find.query = t.to_owned();
                    }
                }
            }
            "editor.complete" => self.request_completion(),
            "editor.hover" => self.request_hover(),
            "editor.duplicate_line" => self
                .active_doc()
                .into_iter()
                .for_each(OpenDoc::duplicate_line),
            "editor.delete_line" => self.active_doc().into_iter().for_each(OpenDoc::delete_line),
            "editor.undo" => self.active_doc().into_iter().for_each(OpenDoc::undo),
            "editor.move_line_up" => self.active_doc().into_iter().for_each(|d| d.move_lines(-1)),
            "editor.move_line_down" => self.active_doc().into_iter().for_each(|d| d.move_lines(1)),
            "editor.fold" => self
                .active_doc()
                .into_iter()
                .for_each(OpenDoc::fold_at_caret),
            "editor.unfold" => self
                .active_doc()
                .into_iter()
                .for_each(OpenDoc::unfold_at_caret),
            "editor.fold_all" => self.active_doc().into_iter().for_each(OpenDoc::fold_all),
            "editor.unfold_all" => self.active_doc().into_iter().for_each(OpenDoc::unfold_all),
            "view.word_wrap" => self.settings.editor.word_wrap = !self.settings.editor.word_wrap,
            "navigate.back" => self.nav_back(),
            "navigate.implementation" => self.request_implementation(),
            "editor.parameter_info" => self.request_signature(),
            "editor.insert_template" => self.open_template_list(),
            "php.analyse" => {
                if let Some(p) = self.active_php_path() {
                    self.run_analysis(p, true);
                }
            }
            "navigate.forward" => self.nav_forward(),
            "navigate.recent" => self.palette.open(""),
            "editor.redo" => self.active_doc().into_iter().for_each(OpenDoc::redo),
            "editor.add_caret_above" => self.active_doc().into_iter().for_each(|d| d.add_caret(-1)),
            "editor.add_caret_below" => self.active_doc().into_iter().for_each(|d| d.add_caret(1)),
            "editor.select_next_occurrence" => self
                .active_doc()
                .into_iter()
                .for_each(OpenDoc::select_next_occurrence),
            "editor.select_all_occurrences" => self
                .active_doc()
                .into_iter()
                .for_each(OpenDoc::select_all_occurrences),
            "editor.toggle_comment" => self
                .active_doc()
                .into_iter()
                .for_each(OpenDoc::toggle_comment),
            "php.run" => {
                if self.active_php_path().is_some() {
                    self.run_php_file(ctx, Vec::new());
                }
            }
            "debug.file" => self.debug_file(ctx),
            "debug.listen" => {
                if self.debug.is_listening() {
                    self.stop_listening();
                } else {
                    self.start_listening();
                    self.settings.ui.show_bottom_panel = true;
                    self.bottom_tab = BottomTab::Debug;
                }
            }
            "debug.resume" => self.debug_send(phorge_debug::DebugCommand::Run),
            "debug.step_over" => self.debug_send(phorge_debug::DebugCommand::StepOver),
            "debug.step_into" => self.debug_send(phorge_debug::DebugCommand::StepInto),
            "debug.step_out" => self.debug_send(phorge_debug::DebugCommand::StepOut),
            "debug.stop" => self.debug_send(phorge_debug::DebugCommand::Stop),
            "debug.toggle_breakpoint" => self.toggle_breakpoint_at_cursor(),
            "debug.edit_breakpoint" => self.edit_breakpoint_at_cursor(),
            "debug.add_watch" => self.add_watch_from_editor(),
            "view.terminal" => self.show_tab(BottomTab::Terminal),
            "view.git" => self.show_tab(BottomTab::Git),
            "view.tests" => self.show_tab(BottomTab::Tests),
            "view.composer" => self.show_tab(BottomTab::Composer),
            "view.framework" => self.show_tab(BottomTab::Framework),
            "help.check_updates" => self.check_updates(true),
            "http.send" => self.send_http_request(),
            "markdown.preview" => {
                self.md_view = match self.md_view {
                    MdView::Editor => MdView::Split,
                    MdView::Split => MdView::Preview,
                    MdView::Preview => MdView::Editor,
                };
            }
            "view.database" => self.show_tab(BottomTab::Database),
            "db.execute" => self.db_execute(),
            "test.run_all" => self.run_tests(ctx, TestScope::All),
            "test.run_with_coverage" => self.run_tests_with(
                ctx,
                TestScope::All,
                crate::testing::TestOptions {
                    coverage: true,
                    ..Default::default()
                },
            ),
            "view.coverage" => {
                self.tests.show_coverage = !self.tests.show_coverage;
                if self.tests.coverage.is_none() {
                    self.notify("No coverage yet: Run > Run Tests with Coverage".into());
                }
            }
            "run.last_configuration" => self.run_last_configuration(ctx),
            "test.run_file" => {
                if let Some(p) = self.docs.get(self.active).and_then(|d| d.doc.path.clone()) {
                    self.run_tests(ctx, TestScope::File(p));
                }
            }
            "test.run_at_cursor" => {
                if let Some(scope) = self.test_scope_at_cursor() {
                    self.run_tests(ctx, scope);
                } else {
                    self.notify("No test method or Pest test at the cursor".into());
                }
            }
            "test.rerun_failed" => {
                if let Some(pattern) = self.tests.failed_filter() {
                    self.run_tests(
                        ctx,
                        TestScope::Filter {
                            file: None,
                            pattern,
                        },
                    );
                }
            }
            "composer.install" => self.composer(&["install"]),
            "composer.update" => self.composer(&["update"]),
            "composer.dump_autoload" => self.composer(&["dump-autoload"]),
            "view.debug" => self.show_tab(BottomTab::Debug),
            "git.refresh" => self.git_action(GitAction::Refresh),
            "git.pull" => self.git_action(GitAction::Pull),
            "git.accept_ours" => self.resolve_conflict(crate::diff::Resolution::Ours),
            "git.accept_theirs" => self.resolve_conflict(crate::diff::Resolution::Theirs),
            "git.accept_both" => self.resolve_conflict(crate::diff::Resolution::Both),
            "git.next_conflict" => {
                self.update_conflicts();
                self.goto_conflict(true);
            }
            "git.push" => self.git_action(GitAction::Push),
            "git.fetch" => self.git_action(GitAction::Fetch),
            "git.log" => {
                self.git.view = crate::git::GitView::Log;
                self.git.log.clear();
                self.git.requested.remove("log");
                self.settings.ui.show_bottom_panel = true;
                self.bottom_tab = BottomTab::Git;
            }
            "git.compare_branch" | "git.file_history" => {
                match self.docs.get(self.active).and_then(|d| d.doc.path.clone()) {
                    Some(p) => {
                        if self.git.compare_path.as_ref() != Some(&p) {
                            self.git.compared = None;
                        }
                        self.git.compare_path = Some(p.clone());
                        self.git.view = crate::git::GitView::Compare;
                        self.show_tab(BottomTab::Git);
                        if id == "git.file_history" {
                            self.git_action(GitAction::History(p));
                        }
                    }
                    None => self.notify("Open a saved file to compare it.".into()),
                }
            }
            "git.blame" => {
                if let Some(p) = self.docs.get(self.active).and_then(|d| d.doc.path.clone())
                    && self.git.blame.remove(&p).is_none()
                {
                    self.git_action(GitAction::Blame(p));
                }
            }
            "git.commit" => {
                self.show_tab(BottomTab::Git);
                self.git.focus_message = true;
            }
            "terminal.restart" => {
                self.terminal = None;
                self.show_tab(BottomTab::Terminal);
            }
            "php.lint" => {
                if let Some(path) = self.active_php_path() {
                    tasks::lint(
                        self.tasks_tx.clone(),
                        self.settings.php.executable.clone(),
                        path,
                        self.interp(),
                        true,
                    );
                }
            }
            "lsp.restart" => self.start_lsp(),
            "interpreter.check" => {
                let interp = self.interp();
                self.run_output.clear();
                self.run_output
                    .push(format!("Interpreter: {}", interp.label()));
                self.settings.ui.show_bottom_panel = true;
                self.bottom_tab = BottomTab::Run;
                tasks::check_interpreter(
                    self.tasks_tx.clone(),
                    self.settings.php.executable.clone(),
                    interp,
                );
            }
            "find.open" => self.open_find(false),
            "find.replace" => self.open_find(true),
            "find.next" => self.find_step(true),
            "find.prev" => self.find_step(false),
            "refactor.rename" => self.start_rename(),
            "navigate.references" => self.find_references(),
            "navigate.workspace_symbol" => self.palette.open("#"),
            "editor.format" => self.format_active(ctx, false),
            "editor.code_actions" => self.request_code_actions(),
            "view.project_panel" => toggle(&mut self.settings.ui.show_project_panel),
            "view.structure_panel" => toggle(&mut self.settings.ui.show_structure_panel),
            "view.ai" => toggle(&mut self.settings.ui.show_ai_panel),
            "view.bottom_panel" => toggle(&mut self.settings.ui.show_bottom_panel),
            "view.status_bar" => toggle(&mut self.settings.ui.show_status_bar),
            "view.menu_bar" => toggle(&mut self.settings.ui.show_menu_bar),
            "view.zoom_in" => self.settings.ui.scale = (self.settings.ui.scale + 0.1).min(3.0),
            "view.zoom_out" => self.settings.ui.scale = (self.settings.ui.scale - 0.1).max(0.5),
            "view.zoom_reset" => self.settings.ui.scale = 1.0,
            "view.next_tab" if !self.docs.is_empty() => {
                self.active = (self.active + 1) % self.docs.len()
            }
            "view.prev_tab" if !self.docs.is_empty() => {
                self.active = (self.active + self.docs.len() - 1) % self.docs.len();
            }
            "settings.ai" => self.open_ai_settings(),
            "settings.open" => self.settings_open = true,
            "settings.edit_file" => self.open_file(&self.store.settings_path()),
            "settings.open_themes" => {
                let dir = self.store.themes_dir();
                let _ = std::fs::create_dir_all(&dir);
                open_in_file_manager(&dir);
            }
            "settings.reload" => {
                self.last_config_poll = 0.0;
                if let Ok(s) = self.store.load_settings() {
                    self.settings = s;
                }
                self.reload_config_dependents(ctx);
            }
            "app.quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => {}
        }
        if id.starts_with("view.") {
            self.settings_changed(ctx);
        }
    }

    fn poll_tasks(&mut self) {
        let events: Vec<TaskEvent> = self.tasks_rx.try_iter().collect();
        for ev in events {
            match ev {
                TaskEvent::Git(r) => {
                    if let crate::git::GitResult::Base { path, .. } = &r {
                        self.git.requested.remove(&path.display().to_string());
                    }
                    self.git.apply(r);
                }
                TaskEvent::Installer(ev) => self.on_installer(ev),
                TaskEvent::Docker(ev) => self.on_docker(ev),
                TaskEvent::Deploy(ev) => self.on_deploy(ev),
                TaskEvent::UpdateReady(done) => self.on_update_ready(done),
                TaskEvent::Update { manual, result } => self.on_update(manual, result),
                TaskEvent::Http(done) => self.on_http(*done),
                TaskEvent::Toolchains { found, current } => {
                    self.on_toolchains(found, current);
                    // The PHP server may have started before the version was known.
                    if let (Some(lsp), Some(v)) =
                        (&self.lsp, self.server_settings(&self.settings.lsp.command))
                    {
                        lsp.client.set_settings(v);
                        let _ = lsp.client.did_change_configuration();
                    }
                }
                TaskEvent::SymbolsIndexed { files, symbols } => {
                    let files: std::collections::HashSet<PathBuf> = files.into_iter().collect();
                    self.symbol_index.retain(|s| !files.contains(&s.path));
                    self.symbol_index.extend(symbols);
                }
                TaskEvent::ReferencesDone { symbol, result } => {
                    self.on_reference_search(symbol, result)
                }
                TaskEvent::SearchDone { query, result } => {
                    if query != self.find.query {
                        continue;
                    }
                    self.find.running = false;
                    match result {
                        Ok(hits) => {
                            self.find.results = hits;
                            self.find.error = None;
                        }
                        Err(e) => self.find.error = Some(e),
                    }
                }
                TaskEvent::RunOutput(l) => self.run_output.push(l),
                TaskEvent::Analysis { tool, path, result } => self.on_analysis(tool, path, result),
                TaskEvent::Framework(root, r) => self.on_framework(&root, r),
                TaskEvent::Db(r) => self.on_db(r),
                TaskEvent::Plugin(done) => self.on_plugin_done(*done),
                TaskEvent::TestsStarted(runner) => {
                    self.tests.running = true;
                    self.tests.runner = runner;
                }
                TaskEvent::TestOutput(l) => self.tests.output.push(l),
                TaskEvent::TestsFinished {
                    status,
                    results,
                    coverage,
                } => self.tests.finish(status, results, coverage),
                TaskEvent::RunFinished(l) => self.run_output.push(l),
                TaskEvent::Lint {
                    path,
                    problems,
                    ok_message,
                } => {
                    if let Some(od) = self
                        .docs
                        .iter_mut()
                        .find(|d| d.doc.path.as_deref() == Some(path.as_path()))
                    {
                        let idx = LineIndex::new(&od.doc.text);
                        od.lint_diags = problems
                            .iter()
                            .map(|(line, msg)| {
                                let start = idx.line_start(*line).unwrap_or(0);
                                let end = idx
                                    .line_start(line + 1)
                                    .map_or(od.doc.text.len(), |e| e.saturating_sub(1));
                                Diag {
                                    start,
                                    end,
                                    severity: Severity::Error,
                                    message: msg.clone(),
                                    source: "php -l",
                                }
                            })
                            .collect();
                        od.diags_changed();
                    }
                    if let Some(m) = ok_message {
                        self.notify(m);
                    }
                }
            }
        }
    }

    fn collect_problems(&self) -> Vec<Problem> {
        let mut out = Vec::new();
        let mut covered = std::collections::HashSet::new();
        for od in &self.docs {
            let idx = LineIndex::new(&od.doc.text);
            if let Some(p) = &od.doc.path {
                covered.insert(p.clone());
            }
            for d in od.all_diags() {
                out.push(Problem {
                    path: od.doc.path.clone(),
                    title: od.doc.title(),
                    line: idx.line_of_byte(d.start.min(od.doc.text.len())),
                    message: d.message.clone(),
                    source: d.source.to_owned(),
                    is_error: d.severity == Severity::Error,
                });
            }
        }
        for (path, diags) in &self.lsp_diags {
            if covered.contains(path) {
                continue;
            }
            for d in diags {
                out.push(Problem {
                    path: Some(path.clone()),
                    title: path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    line: d.range.start.line as usize,
                    message: d.message.clone(),
                    source: "lsp".into(),
                    is_error: d.severity == Some(DiagnosticSeverity::ERROR),
                });
            }
        }
        out.sort_by_key(|p| !p.is_error);
        out
    }

    // ----- layout --------------------------------------------------------------

    fn menu_bar(&mut self, ctx: &Context) {
        let mut chosen = None;
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::MenuBar::new().ui(ui, |ui| chosen = self.menus(ui));
        });
        if let Some(id) = chosen {
            self.run_command(ctx, &id);
        }
    }

    /// The main menus, grouped with separators and submenus; returns the
    /// chosen command id.
    pub(super) fn menus(&mut self, ui: &mut egui::Ui) -> Option<String> {
        use MenuEntry::{Item, Sep, Sub};
        let file = [
            Item("file.new"),
            Item("file.new_in_project"),
            Item("file.new_folder"),
            Item("file.open"),
            Item("project.open"),
            Item("project.toggle_saved"),
            Sep,
            Item("file.save"),
            Item("file.save_as"),
            Item("file.save_all"),
            Sep,
            Item("file.rename"),
            Item("file.delete"),
            Sub(
                "Local History",
                &[Item("file.local_history"), Item("file.recently_deleted")],
            ),
            Sep,
            Item("file.close"),
            Item("project.close"),
            Sep,
            Item("app.quit"),
        ];
        let edit = [
            Item("editor.undo"),
            Item("editor.redo"),
            Sep,
            Item("find.open"),
            Item("find.replace"),
            Item("search.in_files"),
            Sep,
            Sub(
                "Lines",
                &[
                    Item("editor.duplicate_line"),
                    Item("editor.delete_line"),
                    Item("editor.move_line_up"),
                    Item("editor.move_line_down"),
                    Sep,
                    Item("editor.toggle_comment"),
                ],
            ),
            Sub(
                "Carets",
                &[
                    Item("editor.add_caret_above"),
                    Item("editor.add_caret_below"),
                    Sep,
                    Item("editor.select_next_occurrence"),
                    Item("editor.select_all_occurrences"),
                ],
            ),
            Sub(
                "Folding",
                &[
                    Item("editor.fold"),
                    Item("editor.unfold"),
                    Sep,
                    Item("editor.fold_all"),
                    Item("editor.unfold_all"),
                ],
            ),
            Sub("Find", &[Item("find.next"), Item("find.prev")]),
        ];
        let code = [
            Item("editor.complete"),
            Item("editor.parameter_info"),
            Item("editor.hover"),
            Item("editor.insert_template"),
            Sep,
            Item("editor.code_actions"),
            Item("editor.format"),
            Item("refactor.rename"),
            Sep,
            Item("php.lint"),
            Item("php.analyse"),
        ];
        let navigate = [
            Item("navigate.file"),
            Item("navigate.symbol"),
            Item("navigate.workspace_symbol"),
            Item("navigate.line"),
            Item("navigate.recent"),
            Sep,
            Item("navigate.definition"),
            Item("navigate.implementation"),
            Item("navigate.references"),
            Sep,
            Item("navigate.back"),
            Item("navigate.forward"),
        ];
        let view = [
            Item("palette.open"),
            Sep,
            Sub(
                "Tool Windows",
                &[
                    Item("view.project_panel"),
                    Item("view.structure_panel"),
                    Item("view.ai"),
                    Item("view.bottom_panel"),
                    Sep,
                    Item("view.terminal"),
                    Item("view.git"),
                    Item("view.tests"),
                    Item("view.debug"),
                    Item("view.database"),
                    Item("view.docker"),
                    Item("view.composer"),
                    Item("view.apps"),
                    Item("view.framework"),
                ],
            ),
            Sub(
                "Appearance",
                &[
                    Item("view.menu_bar"),
                    Item("view.status_bar"),
                    Item("view.word_wrap"),
                    Sep,
                    Item("view.zoom_in"),
                    Item("view.zoom_out"),
                    Item("view.zoom_reset"),
                ],
            ),
            Sep,
            Item("view.coverage"),
        ];
        let run = [
            Item("php.run"),
            Item("debug.file"),
            Item("run.last_configuration"),
            Sep,
            Item("apps.run_all"),
            Item("apps.stop_all"),
            Sep,
            Sub(
                "Tests",
                &[
                    Item("test.run_all"),
                    Item("test.run_file"),
                    Item("test.run_at_cursor"),
                    Item("test.rerun_failed"),
                    Sep,
                    Item("test.run_with_coverage"),
                ],
            ),
            Sub(
                "Debugger",
                &[
                    Item("debug.listen"),
                    Sep,
                    Item("debug.resume"),
                    Item("debug.step_over"),
                    Item("debug.step_into"),
                    Item("debug.step_out"),
                    Item("debug.stop"),
                    Sep,
                    Item("debug.toggle_breakpoint"),
                    Item("debug.edit_breakpoint"),
                    Item("debug.add_watch"),
                ],
            ),
            Sub(
                "Docker",
                &[
                    Item("docker.compose_up"),
                    Item("docker.compose_down"),
                    Item("docker.compose_build"),
                    Item("docker.compose_logs"),
                    Sep,
                    Item("docker.build"),
                    Item("docker.refresh"),
                ],
            ),
            Sub(
                "Composer",
                &[
                    Item("composer.install"),
                    Item("composer.update"),
                    Item("composer.dump_autoload"),
                ],
            ),
            Sub(
                "Deployment",
                &[
                    Item("deploy.upload_file"),
                    Item("deploy.download_file"),
                    Item("deploy.compare_file"),
                    Sep,
                    Item("deploy.upload_project"),
                    Item("deploy.ssh"),
                    Sep,
                    Item("deploy.settings"),
                ],
            ),
            Sep,
            Item("interpreter.check"),
            Item("lsp.restart"),
        ];
        let git = [
            Item("git.commit"),
            Item("git.pull"),
            Item("git.push"),
            Sep,
            Item("git.log"),
            Item("git.blame"),
            Item("git.compare_branch"),
            Item("git.file_history"),
            Sep,
            Sub(
                "Merge Conflicts",
                &[
                    Item("git.next_conflict"),
                    Sep,
                    Item("git.accept_ours"),
                    Item("git.accept_theirs"),
                    Item("git.accept_both"),
                ],
            ),
        ];
        let settings = [
            Item("settings.open"),
            Item("settings.ai"),
            Item("plugins.manage"),
            Item("toolchains.manage"),
            Sep,
            Item("settings.edit_file"),
            Item("settings.open_themes"),
            Item("settings.reload"),
        ];

        let mut chosen: Option<String> = None;
        let keymap = &self.keymap;
        for (title, entries) in [
            ("File", &file[..]),
            ("Edit", &edit[..]),
            ("Code", &code[..]),
            ("Navigate", &navigate[..]),
            ("View", &view[..]),
        ] {
            ui.menu_button(title, |ui| draw_menu(ui, entries, keymap, &mut chosen));
        }
        let configs = self.run_config_commands();
        ui.menu_button("Run", |ui| {
            draw_menu(ui, &run[..3], keymap, &mut chosen);
            if !configs.is_empty() {
                ui.menu_button("Configurations", |ui| {
                    for (id, label) in &configs {
                        if ui.button(label.trim_start_matches("Run: ")).clicked() {
                            chosen = Some(id.clone());
                            ui.close();
                        }
                    }
                });
            }
            draw_menu(ui, &run[3..], keymap, &mut chosen);
        });
        ui.menu_button("Git", |ui| draw_menu(ui, &git, keymap, &mut chosen));
        // Plugin commands, one submenu per plugin.
        let plugins: Vec<(String, Vec<(String, String)>)> = self
            .plugins
            .iter()
            .filter(|p| !p.manifest.commands.is_empty())
            .map(|p| {
                let cmds = p
                    .manifest
                    .commands
                    .iter()
                    .filter(|c| self.plugin_command_active(c))
                    .map(|c| (p.command_id(c), c.title.clone()))
                    .collect();
                (p.manifest.name.clone(), cmds)
            })
            .filter(|(_, cmds): &(String, Vec<(String, String)>)| !cmds.is_empty())
            .collect();
        ui.menu_button("Plugins", |ui| {
            if plugins.is_empty() {
                ui.weak("No plugin commands");
            }
            for (name, cmds) in &plugins {
                ui.menu_button(name, |ui| {
                    for (id, title) in cmds {
                        let sc = keymap
                            .shortcut_for(id)
                            .map(ToString::to_string)
                            .unwrap_or_default();
                        if ui.add(egui::Button::new(title).shortcut_text(sc)).clicked() {
                            chosen = Some(id.clone());
                            ui.close();
                        }
                    }
                });
            }
            ui.separator();
            draw_menu(
                ui,
                &[
                    Item("plugins.manage"),
                    Item("plugins.open_folder"),
                    Item("plugins.reload"),
                ],
                keymap,
                &mut chosen,
            );
        });
        ui.menu_button("Settings", |ui| {
            draw_menu(ui, &settings, keymap, &mut chosen)
        });
        chosen
    }

    fn status_bar(&mut self, ctx: &Context) {
        let now = ctx.input(|i| i.time);
        if let Some((_, t)) = &mut self.status {
            if *t == 0.0 {
                *t = now;
            } else if now - *t > 5.0 {
                self.status = None;
            }
        }
        let mut tool_pick = None;
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if !self.settings.ui.classic_layout {
                    self.breadcrumb(ui);
                } else if let Some(p) = &self.project {
                    ui.label(RichText::new(p.root.display().to_string()).small());
                    ui.separator();
                }
                if self.settings.ui.classic_layout
                    && !self.git.branch.is_empty()
                    && !self.git.not_repo
                {
                    let r = ui.add(
                        egui::Label::new(RichText::new(format!("🔀 {}", self.git.branch)).small())
                            .sense(egui::Sense::click()),
                    );
                    if r.on_hover_text("Git panel (Alt+9)").clicked() {
                        self.settings.ui.show_bottom_panel = true;
                        self.bottom_tab = BottomTab::Git;
                    }
                    ui.separator();
                }
                let ready = self.lsp.iter().chain(&self.servers).any(|l| l.ready);
                if self.settings.ui.classic_layout {
                    let lsp_color = if ready {
                        ui.visuals().text_color()
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.label(RichText::new(&self.lsp_status).small().color(lsp_color));
                }
                if let Some((msg, _)) = &self.status {
                    ui.separator();
                    ui.label(RichText::new(msg).small());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.settings.ui.classic_layout {
                        let color = if ready {
                            egui::Color32::from_rgb(0x5f, 0xb8, 0x65)
                        } else {
                            ui.visuals().weak_text_color()
                        };
                        let r = ui.add(
                            egui::Label::new(RichText::new("●").small().color(color))
                                .sense(egui::Sense::click()),
                        );
                        if r.on_hover_text(format!(
                            "{}\nClick for the language server log",
                            self.lsp_status
                        ))
                        .clicked()
                        {
                            self.settings.ui.show_bottom_panel = true;
                            self.bottom_tab = BottomTab::Log;
                        }
                    }
                    if self
                        .docs
                        .get(self.active)
                        .is_some_and(|d| d.doc.is_binary())
                    {
                        ui.label(RichText::new("Image").small());
                    } else if let Some(od) = self.docs.get(self.active) {
                        let text = &od.doc.text;
                        let byte = od.cursor_byte();
                        let line = LineIndex::new(text).line_of_byte(byte);
                        let col = text[..byte]
                            .rsplit('\n')
                            .next()
                            .map_or(0, |l| l.chars().count());
                        ui.label(RichText::new(format!("{}:{}", line + 1, col + 1)).small());
                        if od.selection_count() > 1 {
                            ui.label(
                                RichText::new(format!("{} carets", od.selection_count())).small(),
                            );
                        }
                        match od
                            .syntax()
                            .and_then(|s| crate::toolchains::Tool::for_lang(s.lang()))
                        {
                            Some(tool) => {
                                ui.menu_button(
                                    RichText::new(self.toolchain_label(tool)).small(),
                                    |ui| {
                                        self.toolchain_menu(ui, tool, &mut tool_pick);
                                    },
                                )
                                .response
                                .on_hover_text(format!(
                                    "{} used to run, test and check this file: click to switch",
                                    tool.name()
                                ));
                            }
                            None => {
                                let name = od.syntax().map_or_else(
                                    || {
                                        od.doc
                                            .path
                                            .as_deref()
                                            .and_then(Path::file_name)
                                            .and_then(|n| {
                                                phorge_syntax::language_name(&n.to_string_lossy())
                                            })
                                            .unwrap_or_else(|| "Text".to_owned())
                                    },
                                    |s| s.lang().name().to_owned(),
                                );
                                ui.label(RichText::new(name).small());
                            }
                        }
                        ui.label(RichText::new("UTF-8").small());
                    }
                    if let Some(u) = &self.update {
                        let label = RichText::new(format!("⬆ Phorge {}", u.version))
                            .small()
                            .color(theme::c32(self.theme.ui.accent));
                        if ui
                            .add(egui::Button::new(label).frame(false))
                            .on_hover_text("Update Phorge")
                            .clicked()
                        {
                            self.open_updater();
                        }
                    }
                });
            });
        });
        if let Some(pick) = tool_pick {
            self.apply_tool_pick(ctx, pick);
        }
    }

    fn side_panels(&mut self, ctx: &Context) {
        let ui_s = self.settings.ui.clone();
        let mut open: Option<PathBuf> = None;
        let mut tree_action: Option<panels::TreeAction> = None;
        let mut goto_byte: Option<usize> = None;
        let active_path = self.docs.get(self.active).and_then(|d| d.doc.path.clone());

        let project_panel = |side: PanelSide| match side {
            PanelSide::Left => egui::SidePanel::left("project"),
            PanelSide::Right => egui::SidePanel::right("project"),
        };
        if ui_s.show_project_panel {
            project_panel(ui_s.project_panel_side)
                .default_width(ui_s.project_panel_width)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong("Project");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("⟳").on_hover_text("Refresh").clicked() {
                                self.refresh_project();
                            }
                        });
                    });
                    ui.separator();
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| match &self.project {
                            Some(p) => {
                                if let Some(r) = self.tree_reveal.take() {
                                    panels::reveal_in_tree(ui.ctx(), &p.root, &r);
                                }
                                panels::project_tree(
                                    ui,
                                    &p.tree.root,
                                    &mut panels::TreeCtx {
                                        active: active_path.as_deref(),
                                        open: &mut open,
                                        action: &mut tree_action,
                                        can_paste: self.tree_clip.is_some(),
                                    },
                                );
                            }
                            None => {
                                ui.weak("No project open.");
                                if ui.button("Open folder…").clicked()
                                    && let Some(dir) = FileDialog::new().pick_folder()
                                {
                                    open = Some(dir);
                                }
                                ui.add_space(8.0);
                                if let Some(p) = self
                                    .project_list_ui(ui, (ui.available_width() - 60.0).max(80.0))
                                {
                                    open = Some(p);
                                }
                            }
                        });
                });
        }

        if ui_s.show_structure_panel {
            let panel = match ui_s.structure_panel_side {
                PanelSide::Left => egui::SidePanel::left("structure"),
                PanelSide::Right => egui::SidePanel::right("structure"),
            };
            panel
                .default_width(ui_s.structure_panel_width)
                .resizable(true)
                .show(ctx, |ui| {
                    ui.strong("Structure");
                    ui.separator();
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| match self.docs.get(self.active) {
                            Some(od) if !od.outline.is_empty() => {
                                panels::structure(ui, &od.outline, &mut goto_byte)
                            }
                            _ => {
                                ui.weak("No symbols.");
                            }
                        });
                });
        }

        if let Some(a) = tree_action {
            self.tree_action(a);
        }
        if let Some(p) = open {
            if p.is_dir() {
                self.request_open_project(p);
            } else {
                self.open_file(&p);
            }
        }
        if let (Some(b), Some(od)) = (goto_byte, self.active_doc()) {
            od.goto_byte(b);
        }
    }

    fn bottom_panel(&mut self, ctx: &Context) {
        if !self.settings.ui.show_bottom_panel {
            self.bottom_open = false;
            return;
        }
        // Each opening is a new panel id, so it opens at the configured share
        // of the window again (egui remembers a dragged height per id).
        if !self.bottom_open {
            self.bottom_open = true;
            self.bottom_gen = self.bottom_gen.wrapping_add(1);
        }
        let open_height =
            ctx.screen_rect().height() * self.settings.ui.bottom_panel_ratio.clamp(0.1, 0.8);
        let problems = self.collect_problems();
        let mut goto: Option<(PathBuf, usize)> = None;
        let mut find_action = FindPanelAction::None;
        let mut git_request = None;
        let mut test_request = None;
        egui::TopBottomPanel::bottom(egui::Id::new(("bottom", self.bottom_gen)))
            .resizable(true)
            .default_height(open_height)
            .show(ctx, |ui| {
                if !self.settings.ui.classic_layout {
                    self.tool_header(ui);
                } else {
                    ui.horizontal(|ui| {
                        let errors = problems.iter().filter(|p| p.is_error).count();
                        ui.selectable_value(
                            &mut self.bottom_tab,
                            BottomTab::Problems,
                            format!("Problems ({errors})"),
                        );
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Find, "Find");
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Run, "Run");
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Apps, "Apps");
                        let refs = if self.references.symbol.is_empty() {
                            "References".to_owned()
                        } else {
                            format!("References ({})", self.references.items.len())
                        };
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::References, refs);
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Terminal, "Terminal");
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Tests, "Tests");
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Composer, "Composer");
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Database, "Database");
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Docker, "Docker");
                        for (i, (_, _, title)) in self.plugin_panels().into_iter().enumerate() {
                            ui.selectable_value(
                                &mut self.bottom_tab,
                                BottomTab::PluginPanel(i as u16),
                                format!("🔌 {title}"),
                            );
                        }
                        if let Some(title) = self.framework_title() {
                            ui.selectable_value(&mut self.bottom_tab, BottomTab::Framework, title);
                        }
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Git, "Git");
                        let dbg = if self.debug.paused_label() {
                            "Debug ⏸"
                        } else {
                            "Debug"
                        };
                        ui.selectable_value(&mut self.bottom_tab, BottomTab::Debug, dbg);
                        ui.selectable_value(
                            &mut self.bottom_tab,
                            BottomTab::Log,
                            "Language Server",
                        );
                    });
                }
                ui.separator();
                match self.bottom_tab {
                    BottomTab::Problems => panels::problems(ui, &problems, &mut goto),
                    BottomTab::Find => {
                        let root = self.project.as_ref().map(|p| p.root.as_path());
                        find_action = panels::find(ui, &mut self.find, root, &mut goto);
                    }
                    BottomTab::Run => panels::lines(ui, &self.run_output, "run"),
                    BottomTab::Terminal => self.terminal_tab(ui),
                    BottomTab::Apps => self.apps_tab(ui),
                    BottomTab::Composer => self.composer_tab(ui),
                    BottomTab::Framework => self.framework_tab(ui),
                    BottomTab::Database => self.database_tab(ui, ctx),
                    BottomTab::Docker => self.docker_tab(ui),
                    BottomTab::PluginPanel(i) => self.plugin_panel_tab(ui, usize::from(i)),
                    BottomTab::Tests => {
                        let file = self.docs.get(self.active).and_then(|d| d.doc.path.clone());
                        let at = self.test_scope_at_cursor().and_then(|s| match s {
                            TestScope::Filter { pattern, .. } => Some(pattern),
                            _ => None,
                        });
                        test_request = self.tests.ui(ui, file.as_deref(), at);
                    }
                    BottomTab::Git => {
                        if self.project.is_none() {
                            ui.weak("Open a project to use Git.");
                        } else {
                            if !self.git.loaded && !self.git.busy {
                                git_request = Some(GitAction::Refresh);
                            }
                            if let Some(a) = self.git.ui(ui) {
                                git_request = Some(a);
                            }
                        }
                    }
                    BottomTab::Debug => self.debug_panel(ui),
                    BottomTab::References => {
                        let root = self.project.as_ref().map(|p| p.root.as_path());
                        panels::references(ui, &self.references, root, &mut goto);
                    }
                    BottomTab::Log => {
                        let lines: Vec<String> = self.lsp_log.iter().cloned().collect();
                        panels::lines(ui, &lines, "lsp-log");
                    }
                }
            });
        if let Some(a) = git_request {
            self.git_action(a);
        }
        match test_request {
            Some(TestAction::Run(scope)) => self.run_tests(ctx, scope),
            Some(TestAction::RerunFailed) => self.run_command(ctx, "test.rerun_failed"),
            Some(TestAction::Coverage) => self.run_command(ctx, "test.run_with_coverage"),
            Some(TestAction::Goto(path, line)) => self.goto(&path, line.saturating_sub(1)),
            None => {}
        }
        if find_action == FindPanelAction::ReplaceAll {
            self.plan_replace_in_files();
        }
        if find_action == FindPanelAction::Search
            && let Some(p) = &self.project
        {
            self.find.running = true;
            self.find.results.clear();
            let opts = SearchOptions {
                regex: self.find.regex,
                case_sensitive: self.find.case_sensitive,
                whole_word: self.find.whole_word,
                extensions: if self.find.only_php {
                    vec!["php".into(), "phtml".into(), "inc".into()]
                } else {
                    Vec::new()
                },
                max_hits: 5_000,
            };
            tasks::search(
                self.tasks_tx.clone(),
                p.root.clone(),
                self.find.query.clone(),
                opts,
            );
        }
        if let Some((path, line)) = goto {
            self.goto(&path, line);
        }
    }

    fn central(&mut self, ctx: &Context) {
        let mut close: Option<usize> = None;
        let mut trigger = false;
        let mut ctrl_click = false;
        let mut signature = false;
        let mut expand = None;
        let mut gutter_click: Option<(usize, PathBuf)> = None;
        let popup_open = self.completion.is_some();
        let frame = egui::Frame::central_panel(&ctx.style())
            .fill(theme::c32(self.theme.ui.editor_background))
            .inner_margin(0.0);
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            if self.docs.is_empty() {
                self.welcome(ui);
                return;
            }
            // Tabs.
            egui::Frame::new()
                .fill(theme::c32(self.theme.ui.panel))
                .inner_margin(4.0)
                .show(ui, |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("tabs")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (i, od) in self.docs.iter().enumerate() {
                                    let title = if od.doc.is_dirty() {
                                        format!("• {}", od.doc.title())
                                    } else {
                                        od.doc.title()
                                    };
                                    let (icon, _) = ui.allocate_exact_size(
                                        egui::vec2(crate::icons::SIZE, crate::icons::SIZE),
                                        egui::Sense::hover(),
                                    );
                                    let name = od
                                        .doc
                                        .path
                                        .as_deref()
                                        .and_then(Path::file_name)
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    crate::icons::file(ui.painter(), icon, &name);
                                    let r = ui.selectable_label(i == self.active, title);
                                    if let Some(p) = &od.doc.path {
                                        r.clone().on_hover_text(p.display().to_string());
                                    }
                                    if r.clicked() {
                                        self.active = i;
                                    }
                                    if r.middle_clicked() {
                                        close = Some(i);
                                    }
                                    if ui.small_button("×").clicked() {
                                        close = Some(i);
                                    }
                                    ui.add_space(6.0);
                                }
                            });
                        });
                });
            if let Some(od) = self.docs.get(self.active)
                && od.doc.is_binary()
                && let Some(p) = &od.doc.path
            {
                let shown = crate::images::file(ui.ctx(), p);
                let id = egui::Id::new(("image-view", od.doc.id));
                image_ui::show(ui, &shown, &self.theme, id);
                return;
            }
            self.update_find_hits();
            self.find_bar_ui(ui);
            self.update_conflicts();
            self.conflict_bar(ui);
            let path = self.docs.get(self.active).and_then(|d| d.doc.path.clone());
            self.update_git_marks();
            let blame = path
                .as_ref()
                .and_then(|p| self.git.blame.get(p))
                .map(Vec::as_slice);
            let exec_line = self
                .debug
                .exec
                .as_ref()
                .filter(|(p, _)| Some(p) == path.as_ref())
                .map(|(_, l)| *l);
            let inlay_key = self
                .docs
                .get(self.active)
                .map(|d| (d.doc.id, d.doc.version));
            let tpl_context = self
                .docs
                .get(self.active)
                .map_or_else(|| "any".to_owned(), |d| templates::context_of(&d.doc));
            let all_templates = &self.templates;
            let is_template = |w: &str| {
                all_templates
                    .iter()
                    .any(|t| t.abbr == w && t.applies(&tpl_context))
            };
            let style = EditorStyle {
                theme: &self.theme,
                settings: &self.settings.editor,
                breakpoints: path.as_ref().and_then(|p| self.debug.breakpoints.get(p)),
                exec_line,
                git_marks: self.git_marks.as_ref().map(|m| &m.3),
                blame,
                inlay_hints: inlay_key
                    .and_then(|(id, v)| self.intel.inlay.get(&id).filter(|(hv, _)| *hv == v))
                    .filter(|_| self.settings.editor.inlay_hints)
                    .map(|(_, h)| h.as_slice()),
                is_template: Some(&is_template),
                coverage: path
                    .as_ref()
                    .filter(|_| self.tests.show_coverage)
                    .and_then(|p| self.tests.coverage.as_ref()?.files.get(p)),
                line_backgrounds: self
                    .conflicts
                    .as_ref()
                    .filter(|c| !c.blocks.is_empty())
                    .map(|c| &c.tints),
            };
            let is_md = path.as_ref().and_then(|p| p.file_name()).is_some_and(|n| {
                phorge_syntax::ConfigLang::from_file_name(&n.to_string_lossy())
                    == Some(phorge_syntax::ConfigLang::Markdown)
            });
            let is_svg = path.as_deref().is_some_and(crate::images::is_svg);
            // Files with a preview beside their source.
            let has_preview = is_md || is_svg;
            let mut md_click = None;
            // (whole area, editor half, divider x) in the split view.
            let mut md_split: Option<(egui::Rect, egui::Rect, f32)> = None;
            if has_preview {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.weak(if is_svg { "SVG" } else { "Markdown" });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(8.0);
                        for (mode, label, tip) in [
                            (MdView::Preview, "Preview", "Rendered only"),
                            (MdView::Split, "Split", "Source and preview side by side"),
                            (MdView::Editor, "Editor", "Source only"),
                        ] {
                            if ui
                                .selectable_label(self.md_view == mode, label)
                                .on_hover_text(tip)
                                .clicked()
                            {
                                self.md_view = mode;
                            }
                        }
                    });
                });
                if self.md_view != MdView::Editor
                    && let Some(od) = self.docs.get(self.active)
                {
                    let base = od.doc.path.as_deref().and_then(Path::parent);
                    let id = egui::Id::new(("md-preview", od.doc.id));
                    let theme = &self.theme;
                    let draw = |ui: &mut egui::Ui| {
                        if !is_svg {
                            return crate::markdown_view::show(ui, &od.doc.text, theme, base, id);
                        }
                        // The length tells apart texts set without a new version.
                        let version = (od.doc.version as u64) << 32 | od.doc.text.len() as u64;
                        let shown =
                            crate::images::svg_text(ui.ctx(), od.doc.id, version, &od.doc.text);
                        image_ui::show(ui, &shown, theme, id);
                        None
                    };
                    if self.md_view == MdView::Split {
                        // Two clipped halves: neither side can draw over the other.
                        let full = ui.available_rect_before_wrap();
                        let x = (full.left() + full.width() * self.md_ratio).round();
                        let left =
                            egui::Rect::from_min_max(full.min, egui::pos2(x - 1.0, full.max.y));
                        let right =
                            egui::Rect::from_min_max(egui::pos2(x + 2.0, full.min.y), full.max);
                        let mut pui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(right)
                                .id_salt("md-preview")
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        pui.set_clip_rect(right.intersect(ui.clip_rect()));
                        md_click = draw(&mut pui);
                        md_split = Some((full, left, x));
                    } else {
                        md_click = draw(ui);
                    }
                }
            }
            let is_http = path
                .as_ref()
                .and_then(|p| p.file_name())
                .is_some_and(|n| http_ui::is_http_file(&n.to_string_lossy()));
            let mut http_send = false;
            if is_http {
                http_send = http_ui::http_bar(&mut self.http, ui);
                if self.http.last.is_some() {
                    let full = ui.available_rect_before_wrap();
                    let x = (full.left() + full.width() * self.md_ratio).round();
                    let left = egui::Rect::from_min_max(full.min, egui::pos2(x - 1.0, full.max.y));
                    let right = egui::Rect::from_min_max(egui::pos2(x + 2.0, full.min.y), full.max);
                    let mut rui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(right)
                            .id_salt("http-response-half")
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    rui.set_clip_rect(right.intersect(ui.clip_rect()));
                    self.http_response_view(&mut rui);
                    md_split = Some((full, left, x));
                }
            }
            let show_editor = !has_preview || self.md_view != MdView::Preview;
            if let Some(od) = self.docs.get_mut(self.active).filter(|_| show_editor) {
                let out = match md_split {
                    Some((_, left, _)) => {
                        let mut eui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(left)
                                .id_salt("md-editor")
                                .layout(*ui.layout()),
                        );
                        eui.set_clip_rect(left.intersect(ui.clip_rect()));
                        od.show(&mut eui, &style, popup_open)
                    }
                    None => od.show(ui, &style, popup_open),
                };
                gutter_click = out.gutter_click.zip(path.clone());
                trigger = out.completion_trigger;
                signature = out.signature_trigger;
                expand = out.expand_template;
                ctrl_click = out.ctrl_clicked;
            }
            if let Some((full, _, x)) = md_split {
                // The divider is registered last so it wins over the editor.
                let handle = egui::Rect::from_min_max(
                    egui::pos2(x - 4.0, full.min.y),
                    egui::pos2(x + 5.0, full.max.y),
                );
                let r = ui.interact(
                    handle,
                    ui.id().with("md-divider"),
                    egui::Sense::click_and_drag(),
                );
                if r.dragged()
                    && let Some(p) = r.interact_pointer_pos()
                {
                    self.md_ratio = ((p.x - full.left()) / full.width()).clamp(0.15, 0.85);
                }
                if r.double_clicked() {
                    self.md_ratio = 0.5;
                }
                let active = r.hovered() || r.dragged();
                if active {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                let color = if active {
                    theme::c32(self.theme.ui.accent)
                } else {
                    theme::c32(self.theme.ui.border)
                };
                ui.painter().vline(
                    x + 0.5,
                    full.y_range(),
                    egui::Stroke::new(if active { 2.0_f32 } else { 1.0_f32 }, color),
                );
                ui.allocate_rect(full, egui::Sense::hover());
            }
            if http_send {
                self.send_http_request();
            }
            if let Some(crate::markdown_view::Clicked::File(p)) = md_click {
                if p.is_file() {
                    self.open_file(&p);
                } else {
                    self.notify(format!("{} does not exist", p.display()));
                }
            }
        });
        if let Some(i) = close {
            self.close_tab(i, false);
        }
        if trigger && self.completion.is_none() {
            self.request_completion();
        }
        if ctrl_click {
            self.goto_declaration();
        }
        if signature {
            self.request_signature();
        }
        if let Some(range) = expand {
            self.expand_template_at(range);
        }
        if let Some((line, path)) = gutter_click {
            self.toggle_breakpoint(&path, line);
        }
    }

    fn close_dialog(&mut self, ctx: &Context) {
        let Some(intent) = &self.confirm_close else {
            return;
        };
        let dirty: Vec<usize> = match intent {
            CloseIntent::Tab(i) => vec![*i],
            CloseIntent::App => (0..self.docs.len())
                .filter(|&i| self.docs[i].doc.is_dirty())
                .collect(),
        };
        let names: Vec<String> = dirty
            .iter()
            .filter_map(|&i| self.docs.get(i))
            .map(|d| d.doc.title())
            .collect();
        let mut choice = None;
        egui::Modal::new("confirm_close".into()).show(ctx, |ui| {
            ui.heading("Unsaved changes");
            ui.label(format!("Save changes to {}?", names.join(", ")));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    choice = Some(0);
                }
                if ui.button("Don't save").clicked() {
                    choice = Some(1);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(2);
                }
            });
        });
        let Some(choice) = choice else { return };
        let intent = self.confirm_close.take();
        if choice == 2 {
            self.updater.on_exit = false;
            return;
        }
        if choice == 0 {
            for &i in &dirty {
                if !self.save_doc(i, ctx) {
                    self.updater.on_exit = false;
                    return;
                }
            }
        }
        match intent {
            Some(CloseIntent::Tab(i)) => self.close_tab(i, true),
            Some(CloseIntent::App) => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {}
        }
    }

    fn persist_session(&self) {
        // Keep what other windows wrote (the project lists).
        let mut state = self.store.load_state();
        state.remove("last_project");
        if let Some(p) = &self.project {
            state.insert("last_project".into(), p.root.display().to_string().into());
        }
        let files: Vec<toml::Value> = self
            .docs
            .iter()
            .filter_map(|d| d.doc.path.as_ref().map(|p| p.display().to_string().into()))
            .collect();
        state.insert("open_files".into(), toml::Value::Array(files));
        let recent: Vec<toml::Value> = self
            .recent
            .iter()
            .map(|p| p.display().to_string().into())
            .collect();
        state.insert("recent_files".into(), toml::Value::Array(recent));
        if let Err(e) = self.store.save_state(&state) {
            log::warn!("cannot save session: {e}");
        }
    }
}

/// UI text falls back to the monospace font too: symbols such as ▾ and ≡
/// are only in Hack, and showed as boxes in menus and buttons.
fn use_symbol_fallback(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mono = fonts
        .families
        .get(&egui::FontFamily::Monospace)
        .and_then(|f| f.first())
        .cloned();
    if let (Some(mono), Some(prop)) = (
        mono,
        fonts.families.get_mut(&egui::FontFamily::Proportional),
    ) && !prop.contains(&mono)
    {
        prop.push(mono);
    }
    ctx.set_fonts(fonts);
}

impl eframe::App for PhorgeApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll_config(ctx);
        self.poll_lsp(ctx);
        self.track_recent();
        self.update_inlay_hints(ctx.input(|i| i.time));
        self.poll_debug(ctx);
        self.poll_tasks();
        self.poll_ai(ctx);

        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.docs.iter().any(|d| d.doc.is_dirty())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = Some(CloseIntent::App);
        }

        self.handle_shortcuts(ctx);
        if !self.palette.is_open() {
            self.handle_code_action_keys(ctx);
            self.update_signature(ctx);
            self.handle_completion_keys(ctx);
        }

        let classic = self.settings.ui.classic_layout;
        if self.settings.ui.show_menu_bar {
            if classic || !self.settings.ui.compact_menu {
                self.menu_bar(ctx);
            }
            if !classic {
                self.main_toolbar(ctx);
            }
        }
        if self.settings.ui.show_status_bar {
            self.status_bar(ctx);
        }
        if !classic {
            self.tool_stripe(ctx);
        }
        self.ai_panel(ctx);
        self.update_window(ctx);
        self.bottom_panel(ctx);
        self.side_panels(ctx);
        self.central(ctx);

        self.show_completion_popup(ctx);
        self.show_signature(ctx);
        self.show_code_action_menu(ctx);
        self.update_workspace_symbol_query();
        self.show_hover(ctx);
        let outline: &[phorge_syntax::OutlineItem] =
            self.docs.get(self.active).map_or(&[], |d| &d.outline);
        let mut plugin_commands = self.plugin_commands();
        plugin_commands.extend(self.run_config_commands());
        plugin_commands.extend(self.app_commands());
        let current = self.docs.get(self.active).and_then(|d| d.doc.path.clone());
        let recent: Vec<PathBuf> = self
            .recent
            .iter()
            .filter(|p| Some(*p) != current.as_ref())
            .cloned()
            .collect();
        let data = PaletteData {
            files: self.project.as_ref().map_or(&[], |p| &p.tree.files),
            root: self.project.as_ref().map(|p| p.root.as_path()),
            outline,
            keymap: &self.keymap,
            workspace_symbols: [&self.ws_results, &self.symbol_index],
            plugin_commands: &plugin_commands,
            recent: &recent,
        };
        if let Some(result) = self.palette.show(ctx, &data) {
            match result {
                PaletteResult::Command(id) => self.run_command(ctx, id),
                PaletteResult::Plugin(id) => self.run_command(ctx, &id),
                PaletteResult::File(p) => self.open_file(&p),
                PaletteResult::Symbol(b) => {
                    self.push_nav();
                    self.active_doc().into_iter().for_each(|d| d.goto_byte(b))
                }
                PaletteResult::Location(path, line) => self.goto(&path, line),
                PaletteResult::Line(l) => {
                    self.active_doc().into_iter().for_each(|d| d.goto_line(l))
                }
            }
        }
        if self.settings_open {
            let mut open = true;
            let action = settings_ui::show(
                ctx,
                &mut open,
                &mut self.settings,
                &self.themes,
                &self.icon_packs,
                &self.config_errors,
                self.project.as_ref().map(|p| p.root.as_path()),
            );
            self.settings_open = open;
            match action {
                SettingsAction::Changed => self.settings_changed(ctx),
                SettingsAction::EditFile => self.run_command(ctx, "settings.edit_file"),
                SettingsAction::OpenThemesFolder => self.run_command(ctx, "settings.open_themes"),
                SettingsAction::ManagePlugins => self.run_command(ctx, "plugins.manage"),
                SettingsAction::None => {}
            }
        }
        self.close_dialog(ctx);
        self.open_project_prompt(ctx);
        self.ai_settings_window(ctx);
        self.app_edit_window(ctx);
        self.follow_file(false);
        self.tick_apps(ctx);
        self.plugin_manager(ctx);
        self.community_review(ctx);
        self.installer_window(ctx);
        self.rename_dialog(ctx);
        self.file_op_dialog(ctx);
        self.history_window(ctx);
        self.replace_files_dialog(ctx);
        self.close_window_on_escape(ctx);
        self.sync_lsp();

        // Background work (LSP, tasks) reports through channels: keep polling.
        let busy = self.lsp.is_some()
            || !self.servers.is_empty()
            || self.find.running
            || self.pending_completion.is_some()
            || self.pending_rename.is_some()
            || self.references.running
            || self.pending_format.is_some()
            || self.pending_code_actions.is_some()
            || self.pending_ws.is_some()
            || self.debug.busy()
            || self.analysis_running;
        if busy || self.status.is_some() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_session();
        self.apps.running.clear(); // stops them
        self.install_update();
    }
}

fn toggle(b: &mut bool) {
    *b = !*b;
}

fn convert_lsp_diags(text: &str, diags: &[Diagnostic]) -> Vec<Diag> {
    let idx = LineIndex::new(text);
    diags
        .iter()
        .map(|d| Diag {
            start: idx.lsp_to_byte(text, d.range.start.line, d.range.start.character),
            end: idx.lsp_to_byte(text, d.range.end.line, d.range.end.character),
            severity: match d.severity {
                Some(DiagnosticSeverity::ERROR) | None => Severity::Error,
                Some(DiagnosticSeverity::WARNING) => Severity::Warning,
                _ => Severity::Info,
            },
            message: d.message.clone(),
            source: "lsp",
        })
        .collect()
}

/// `canonicalize` on Windows yields `\\?\C:\…`; strip it for display and URIs.
pub(crate) fn strip_unc(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\")
        .map_or_else(|| p.clone(), PathBuf::from)
}

/// The TypeScript server to start, from the TypeScript that is installed
/// (the project's, else the global one): TypeScript 7 has a native server
/// (`tsc --lsp --stdio`); older versions go through
/// typescript-language-server, told where `tsserver` is.
fn adapt_typescript(
    root: &Path,
    app: &Path,
    spec: &mut phorge_config::LanguageServer,
    init: Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    let local = app.join("node_modules").join("typescript");
    let global = || {
        let mut cmd = tasks::shell("npm root -g");
        tasks::no_window(&mut cmd);
        let out = cmd.output().ok()?;
        Some(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()).join("typescript"))
    };
    let Some(ts) = (if local.is_dir() {
        Some(local.clone())
    } else {
        global().filter(|g| g.is_dir())
    }) else {
        return init;
    };
    let major = std::fs::read_to_string(ts.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| {
            v["version"]
                .as_str()?
                .split('.')
                .next()?
                .parse::<u32>()
                .ok()
        })
        .unwrap_or(0);
    if major >= 7 {
        let project_tsc = app
            .join("node_modules")
            .join(".bin")
            .join(if cfg!(windows) { "tsc.cmd" } else { "tsc" });
        spec.command = if local.is_dir() && project_tsc.is_file() {
            project_tsc.display().to_string()
        } else {
            "tsc".into()
        };
        spec.args = vec!["--lsp".into(), "--stdio".into()];
        return init;
    }
    // The server finds it by itself only from its own folder.
    if (local.is_dir() && app == root) || init.as_ref().is_some_and(|v| v.get("tsserver").is_some())
    {
        return init;
    }
    let mut v = init.unwrap_or_else(|| serde_json::json!({}));
    v["tsserver"] = serde_json::json!({ "path": ts.join("lib").display().to_string() });
    Some(v)
}

/// The files that mark a project of a language server's language.
fn server_markers(exts: &[String]) -> &'static [&'static str] {
    let has = |e: &str| exts.iter().any(|x| x.eq_ignore_ascii_case(e));
    if has("ts") || has("js") {
        &["package.json"]
    } else if has("go") {
        &["go.mod"]
    } else if has("rs") {
        &["Cargo.toml"]
    } else if has("py") {
        &["pyproject.toml", "requirements.txt", "manage.py"]
    } else {
        &[]
    }
}

/// One line of a menu.
#[derive(Clone, Copy)]
pub(super) enum MenuEntry {
    Item(&'static str),
    Sep,
    Sub(&'static str, &'static [MenuEntry]),
}

/// Draws menu entries (submenus nest); a click stores the command id.
fn draw_menu(
    ui: &mut egui::Ui,
    entries: &[MenuEntry],
    keymap: &Keymap,
    chosen: &mut Option<String>,
) {
    for e in entries {
        match *e {
            MenuEntry::Item(id) => {
                let sc = keymap
                    .shortcut_for(id)
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let label = commands::label(id);
                let label = label.split_once(": ").map_or(label, |(_, l)| l);
                if ui.add(egui::Button::new(label).shortcut_text(sc)).clicked() {
                    *chosen = Some(id.to_owned());
                    ui.close();
                }
            }
            MenuEntry::Sep => {
                ui.separator();
            }
            MenuEntry::Sub(title, sub) => {
                ui.menu_button(title, |ui| draw_menu(ui, sub, keymap, chosen));
            }
        }
    }
}

/// Opens the file manager with `path` selected (Windows), or its folder.
fn reveal_in_file_manager(path: &Path) {
    #[cfg(windows)]
    if path.exists() {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
        return;
    }
    if path.is_dir() {
        open_in_file_manager(path);
    } else if let Some(dir) = path.parent() {
        open_in_file_manager(dir);
    }
}

fn open_in_file_manager(dir: &Path) {
    let cmd = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(cmd).arg(dir).spawn();
}

#[cfg(test)]
mod glyph_tests {
    /// Every symbol in a UI string can be drawn (a missing one shows as a box).
    #[test]
    fn ui_symbols_are_in_the_fonts() {
        let ctx = egui::Context::default();
        super::use_symbol_fallback(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let font = egui::FontId::proportional(13.0);
        // The check can fail: plain egui fonts lack ▾, ours have it.
        let plain = egui::Context::default();
        let _ = plain.run(egui::RawInput::default(), |_| {});
        assert!(!plain.fonts(|f| f.has_glyph(&font, '▾')));
        assert!(ctx.fonts(|f| f.has_glyph(&font, '▾')));
        assert!(!ctx.fonts(|f| f.has_glyph(&font, '⤼')));
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut missing = Vec::new();
        let mut stack = vec![src];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().is_none_or(|x| x != "rs") {
                    continue;
                }
                for (n, line) in std::fs::read_to_string(&p).unwrap().lines().enumerate() {
                    if line.trim_start().starts_with("//") {
                        continue;
                    }
                    // Characters inside string literals only.
                    let mut in_str = false;
                    let mut prev = ' ';
                    for c in line.chars() {
                        if c == '"' && prev != '\\' {
                            in_str = !in_str;
                        } else if in_str
                            && !c.is_ascii()
                            && c != '\u{fe0f}'
                            && !ctx.fonts(|f| f.has_glyph(&font, c))
                        {
                            missing.push(format!("{c:?} at {}:{}", p.display(), n + 1));
                        }
                        prev = c;
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "glyphs the UI font cannot draw:\n{}",
            missing.join("\n")
        );
    }
}
