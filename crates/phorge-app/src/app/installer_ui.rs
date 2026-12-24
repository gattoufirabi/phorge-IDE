//! "Languages & Drivers": install other PHP / Python / Go / Node versions
//! and the drivers each language needs (PHP extensions, npm / pip / Go
//! packages), from the IDE. Installs are typed into the terminal so the
//! user sees them and can answer prompts.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Context, RichText, ScrollArea, Ui};

use super::PhorgeApp;
use crate::installers::{self, Manager, Package, Release};
use crate::tasks::TaskEvent;
use crate::toolchains::{Tool, short};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Versions,
    Drivers,
}

/// What the PHP of the drivers tab has.
#[derive(Debug, Clone, Default)]
pub struct PhpDrivers {
    pub exe: String,
    pub ini: Option<PathBuf>,
    /// (php.ini to create, template) when the PHP has no php.ini.
    pub template: Option<(PathBuf, PathBuf)>,
    pub loaded: Vec<String>,
    pub bundled: Vec<String>,
    pub warning: Option<String>,
    /// Extra ini files are read too (Debian / Ubuntu conf.d).
    pub scans_dir: bool,
}

#[derive(Debug, Clone)]
pub enum InstallerEvent {
    Managers(Vec<Manager>),
    Releases(Tool, Vec<Release>),
    Php(PhpDrivers),
    /// Which of the tool's common packages are installed.
    Packages(Tool, Vec<bool>),
}

pub(super) struct InstallerState {
    pub(super) open: bool,
    tool: Tool,
    tab: Tab,
    managers: Option<Vec<Manager>>,
    managers_loading: bool,
    releases: HashMap<Tool, Vec<Release>>,
    fetching: Vec<Tool>,
    custom: String,
    php: Option<PhpDrivers>,
    packages: HashMap<Tool, Vec<bool>>,
    loading_drivers: bool,
    show_all_ext: bool,
}

impl Default for InstallerState {
    fn default() -> Self {
        Self {
            open: false,
            tool: Tool::Php,
            tab: Tab::Versions,
            managers: None,
            managers_loading: false,
            releases: HashMap::new(),
            fetching: Vec::new(),
            custom: String::new(),
            php: None,
            packages: HashMap::new(),
            loading_drivers: false,
            show_all_ext: false,
        }
    }
}

enum Act {
    Run(String, PathBuf),
    Use(Tool, String),
    Detect,
    ToggleExt(String, bool),
    CreateIni,
    RefreshDrivers,
}

impl PhorgeApp {
    /// The app packages of a language are added to.
    fn packages_root(&self, tool: Tool) -> Option<std::path::PathBuf> {
        let files: &[&str] = match tool {
            Tool::Node => &["package.json"],
            Tool::Go => &["go.mod"],
            Tool::Python => &["requirements.txt", "pyproject.toml", "manage.py"],
            Tool::Php => &["composer.json"],
        };
        self.tool_root(|d| files.iter().any(|f| d.join(f).is_file()))
    }

    /// Whether a lookup of the window is still running.
    #[cfg(test)]
    pub(super) fn installer_busy(&self) -> bool {
        let st = &self.installer;
        st.loading_drivers || !st.fetching.is_empty()
    }

    /// Opens the window on `tool` (versions tab) or its drivers.
    pub(super) fn open_installer(&mut self, tool: Option<Tool>, drivers: bool) {
        let st = &mut self.installer;
        st.open = true;
        if let Some(t) = tool {
            st.tool = t;
        }
        st.tab = if drivers { Tab::Drivers } else { Tab::Versions };
        st.php = None;
        st.packages.clear();
    }

    pub(super) fn on_installer(&mut self, ev: InstallerEvent) {
        let st = &mut self.installer;
        match ev {
            InstallerEvent::Managers(m) => {
                st.managers_loading = false;
                st.managers = Some(m);
            }
            InstallerEvent::Releases(t, r) => {
                st.fetching.retain(|x| *x != t);
                st.releases.insert(t, r);
            }
            InstallerEvent::Php(p) => {
                st.loading_drivers = false;
                st.php = Some(p);
            }
            InstallerEvent::Packages(t, v) => {
                st.loading_drivers = false;
                st.packages.insert(t, v);
            }
        }
    }

    /// Starts the background lookups the current view needs.
    fn installer_load(&mut self) {
        let tx = self.tasks_tx.clone();
        let st = &mut self.installer;
        if st.managers.is_none() && !st.managers_loading {
            st.managers_loading = true;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(TaskEvent::Installer(InstallerEvent::Managers(
                    installers::available_managers(),
                )));
            });
        }
        let tool = st.tool;
        if !st.releases.contains_key(&tool) && !st.fetching.contains(&tool) {
            st.fetching.push(tool);
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(TaskEvent::Installer(InstallerEvent::Releases(
                    tool,
                    installers::fetch_releases(tool),
                )));
            });
        }
        if st.tab != Tab::Drivers || st.loading_drivers {
            return;
        }
        let needs = match tool {
            Tool::Php => st.php.is_none(),
            t => !st.packages.contains_key(&t),
        };
        if !needs {
            return;
        }
        st.loading_drivers = true;
        let exe = self.tool_exe(tool);
        let root = self.packages_root(tool);
        std::thread::spawn(move || {
            let ev = match tool {
                Tool::Php => InstallerEvent::Php(PhpDrivers {
                    ini: installers::php_ini(&exe),
                    template: installers::php_ini_template(&exe),
                    loaded: installers::loaded_extensions(&exe),
                    bundled: installers::bundled_extensions(&exe),
                    warning: installers::startup_warning(&exe),
                    scans_dir: installers::php_scans_ini_dir(&exe),
                    exe,
                }),
                Tool::Python => InstallerEvent::Packages(tool, {
                    // A project .venv is what the project runs with.
                    let venv = root.as_ref().map(|r| {
                        if cfg!(windows) {
                            r.join(".venv").join("Scripts").join("python.exe")
                        } else {
                            r.join(".venv").join("bin").join("python")
                        }
                    });
                    let py = venv
                        .filter(|v| v.is_file())
                        .map_or(exe, |v| v.display().to_string());
                    installers::python_installed(&py, installers::common_packages(tool))
                }),
                t => InstallerEvent::Packages(
                    t,
                    root.map_or_else(
                        || vec![false; installers::common_packages(t).len()],
                        |r| installers::project_has(t, &r, installers::common_packages(t)),
                    ),
                ),
            };
            let _ = tx.send(TaskEvent::Installer(ev));
        });
    }

    pub(super) fn installer_window(&mut self, ctx: &Context) {
        if !self.installer.open {
            return;
        }
        self.installer_load();
        let mut open = true;
        let mut act: Option<Act> = None;
        egui::Window::new("Languages & Drivers")
            .open(&mut open)
            .default_size([620.0, 520.0])
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for t in Tool::ALL {
                        if ui
                            .selectable_label(
                                self.installer.tool == t,
                                RichText::new(t.name()).strong(),
                            )
                            .clicked()
                        {
                            self.installer.tool = t;
                        }
                    }
                    ui.separator();
                    ui.selectable_value(&mut self.installer.tab, Tab::Versions, "Versions");
                    ui.selectable_value(
                        &mut self.installer.tab,
                        Tab::Drivers,
                        "Drivers & packages",
                    );
                });
                ui.separator();
                match self.installer.tab {
                    Tab::Versions => self.versions_tab(ui, &mut act),
                    Tab::Drivers => self.drivers_tab(ui, &mut act),
                }
            });
        self.installer.open = open;
        let Some(act) = act else { return };
        match act {
            Act::Run(line, cwd) => {
                self.run_in_terminal(line, cwd);
                self.notify(
                    "Installing in the terminal. Click “Detect again” when it has finished.".into(),
                );
            }
            Act::Use(tool, path) => {
                self.apply_tool_pick(ctx, super::toolchain_ui::ToolPick::Use(tool, path))
            }
            Act::Detect => {
                self.detect_toolchains();
                self.installer.php = None;
                self.installer.packages.clear();
            }
            Act::RefreshDrivers => {
                self.installer.php = None;
                self.installer.packages.clear();
            }
            Act::CreateIni => {
                let Some((ini, template)) =
                    self.installer.php.as_ref().and_then(|p| p.template.clone())
                else {
                    return;
                };
                match std::fs::copy(&template, &ini) {
                    Ok(_) => self.notify(format!("Created {}", ini.display())),
                    Err(e) => self.notify(format!("Cannot create {}: {e}", ini.display())),
                }
                self.installer.php = None;
            }
            Act::ToggleExt(name, on) => {
                let Some(ini) = self.installer.php.as_ref().and_then(|p| p.ini.clone()) else {
                    return;
                };
                let res =
                    std::fs::read_to_string(&ini).and_then(|text| match installers::set_extension(
                        &text, &name, on,
                    ) {
                        Some(new) => std::fs::write(&ini, new).map(|()| true),
                        None => Ok(false),
                    });
                match res {
                    Ok(false) => self.notify(format!(
                        "{name} is not enabled in php.ini but in another ini file (php --ini lists them){}",
                        if cfg!(windows) { "" } else { "; on Debian / Ubuntu: sudo phpdismod NAME" }.replace("NAME", &name)
                    )),
                    Ok(true) => self.notify(format!(
                        "{name} {} in {}",
                        if on { "enabled" } else { "disabled" },
                        ini.display()
                    )),
                    Err(e) => self.notify(format!("Cannot edit {}: {e}", ini.display())),
                }
                self.installer.php = None;
            }
        }
    }

    fn versions_tab(&mut self, ui: &mut Ui, act: &mut Option<Act>) {
        let tool = self.installer.tool;
        let current = self.tool_exe(tool);
        let installed = self.toolchains_found(tool);
        let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .unwrap_or_default();
        let managers = self.installer.managers.clone().unwrap_or_default();
        ui.label(RichText::new("Installed").strong());
        if installed.is_empty() {
            ui.weak(format!("No {} found.", tool.name()));
        }
        for t in &installed {
            ui.horizontal(|ui| {
                let on = t.path.eq_ignore_ascii_case(&current)
                    || (!current.contains(['/', '\\'])
                        && self.toolchains_version(tool).as_deref() == Some(t.version.as_str()));
                ui.label(RichText::new(format!("{} {}", tool.name(), t.version)).strong());
                ui.weak(&t.path);
                if on {
                    ui.label("✔ in use");
                } else if ui.small_button("Use").clicked() {
                    *act = Some(Act::Use(tool, t.path.clone()));
                }
            });
        }
        if ui
            .button("Detect again")
            .on_hover_text("Look for newly installed versions")
            .clicked()
        {
            *act = Some(Act::Detect);
        }
        ui.add_space(6.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Install").strong());
            if self.installer.fetching.contains(&tool) {
                ui.spinner();
                ui.weak("Fetching supported versions…");
            }
        });
        if self.installer.managers_loading {
            ui.weak("Looking for package managers…");
        } else if managers.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, "No supported package manager found (winget, Scoop, uv, nvm, fnm, pyenv, Homebrew, apt…).");
        } else {
            ui.weak(format!(
                "Package managers here: {}",
                managers
                    .iter()
                    .map(|m| m.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let releases = self
            .installer
            .releases
            .get(&tool)
            .cloned()
            .unwrap_or_default();
        let have: Vec<String> = installed.iter().map(|t| short(&t.version)).collect();
        ScrollArea::vertical()
            .id_salt("releases")
            .max_height(260.0)
            .show(ui, |ui| {
                egui::Grid::new("releases-grid")
                    .striped(true)
                    .num_columns(4)
                    .show(ui, |ui| {
                        for r in &releases {
                            ui.label(RichText::new(format!("{} {}", tool.name(), r.line)).strong());
                            let mut info = r
                                .latest
                                .clone()
                                .map_or_else(String::new, |l| format!("latest {l}"));
                            if r.lts {
                                info.push_str("  LTS");
                            }
                            ui.label(info);
                            ui.weak(
                                r.eol
                                    .as_deref()
                                    .map_or_else(String::new, |d| format!("supported until {d}")),
                            );
                            let line_major = r.line.split('.').next().unwrap_or(&r.line).to_owned();
                            let is_installed = have.iter().any(|h| {
                                *h == r.line
                                    || (tool == Tool::Node
                                        && h.split('.').next() == Some(&line_major))
                            });
                            if is_installed {
                                ui.weak("installed");
                            } else {
                                install_menu(
                                    ui,
                                    tool,
                                    &r.line,
                                    r.latest.as_deref(),
                                    &managers,
                                    &shell,
                                    &home,
                                    act,
                                );
                            }
                            ui.end_row();
                        }
                    });
            });
        ui.horizontal(|ui| {
            ui.label("Other version:");
            ui.add(
                egui::TextEdit::singleline(&mut self.installer.custom)
                    .hint_text(match tool {
                        Tool::Php => "8.2",
                        Tool::Python => "3.11",
                        Tool::Go => "1.22.12",
                        Tool::Node => "20.18.1",
                    })
                    .desired_width(100.0),
            );
            let v = self.installer.custom.trim().to_owned();
            if !v.is_empty() {
                install_menu(ui, tool, &v, None, &managers, &shell, &home, act);
            }
        });
    }

    fn toolchains_found(&self, tool: Tool) -> Vec<crate::toolchains::Toolchain> {
        self.toolchains_list(tool)
    }

    fn drivers_tab(&mut self, ui: &mut Ui, act: &mut Option<Act>) {
        let tool = self.installer.tool;
        let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
        let root = self.packages_root(tool);
        let managers = self.installer.managers.clone().unwrap_or_default();
        ui.horizontal(|ui| {
            if self.installer.loading_drivers {
                ui.spinner();
            }
            if ui.button("⟳ Refresh").clicked() {
                *act = Some(Act::RefreshDrivers);
            }
        });
        if tool == Tool::Php {
            return self.php_drivers(ui, &managers, act);
        }
        let Some(root) = root else {
            ui.weak("Open a project to add packages to it.");
            return;
        };
        let what = match tool {
            Tool::Node => format!(
                "npm packages of this project ({} add)",
                crate::js::package_manager(&root)
            ),
            Tool::Go => "Go modules of this project (go get)".to_owned(),
            _ => {
                let venv = root.join(".venv").is_dir();
                format!(
                    "pip packages of {}",
                    if venv {
                        "the project's .venv".to_owned()
                    } else {
                        format!("Python {}", self.tool_exe(Tool::Python))
                    }
                )
            }
        };
        ui.weak(what);
        if tool == Tool::Node && !root.join("package.json").is_file() {
            ui.weak("No package.json here yet: installing creates one.");
        }
        if tool == Tool::Go && !root.join("go.mod").is_file() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "No go.mod: run `go mod init` first.",
            );
        }
        let pkgs: &[Package] = installers::common_packages(tool);
        let state = self
            .installer
            .packages
            .get(&tool)
            .cloned()
            .unwrap_or_default();
        let python = self.tool_exe(Tool::Python);
        ScrollArea::vertical().id_salt("pkgs").show(ui, |ui| {
            egui::Grid::new("pkgs-grid")
                .striped(true)
                .num_columns(3)
                .show(ui, |ui| {
                    for (i, p) in pkgs.iter().enumerate() {
                        ui.label(p.label);
                        ui.monospace(p.name);
                        if state.get(i).copied().unwrap_or(false) {
                            ui.label("✔ installed");
                        } else if let Some(cmd) =
                            installers::package_install(tool, p, &root, &python, &shell)
                            && ui.small_button("Install").on_hover_text(&cmd).clicked()
                        {
                            *act = Some(Act::Run(cmd, root.clone()));
                        }
                        ui.end_row();
                    }
                });
        });
    }

    fn php_drivers(&mut self, ui: &mut Ui, managers: &[Manager], act: &mut Option<Act>) {
        let Some(php) = self.installer.php.clone() else {
            ui.weak("Reading the PHP configuration…");
            return;
        };
        let version = self.toolchains_version(Tool::Php);
        ui.label(format!(
            "PHP {} — {}",
            version.as_deref().unwrap_or("?"),
            php.exe
        ));
        if php.scans_dir {
            ui.weak(if cfg!(windows) {
                "This PHP also reads extra ini files (PHP_INI_SCAN_DIR; php --ini lists them): extensions enabled there cannot be switched off here."
            } else {
                "This PHP also reads ini files from a conf.d folder: extensions enabled there are switched off with phpdismod."
            });
        }
        if let Some(w) = &php.warning {
            ui.colored_label(ui.visuals().warn_fg_color, w);
        }
        match (&php.ini, &php.template) {
            (Some(ini), _) => {
                ui.weak(format!("php.ini: {}", ini.display()));
            }
            (None, Some((ini, _))) => {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "This PHP has no php.ini, so no extension is enabled.",
                    );
                    if ui
                        .button("Create php.ini")
                        .on_hover_text(ini.display().to_string())
                        .clicked()
                    {
                        *act = Some(Act::CreateIni);
                    }
                });
            }
            (None, None) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "No php.ini is loaded and no template was found.",
                );
            }
        }
        let line = version.as_deref().map(short).unwrap_or_default();
        let mut names: Vec<String> = installers::COMMON_EXTENSIONS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        ui.checkbox(
            &mut self.installer.show_all_ext,
            "Show every extension this PHP ships with",
        );
        if self.installer.show_all_ext {
            for b in &php.bundled {
                if !names.contains(b) {
                    names.push(b.clone());
                }
            }
        }
        let editable = php.ini.is_some();
        ScrollArea::vertical().id_salt("php-ext").show(ui, |ui| {
            egui::Grid::new("php-ext-grid").striped(true).num_columns(3).show(ui, |ui| {
                for name in &names {
                    let loaded = php.loaded.iter().any(|l| l == name || (name == "xdebug" && l == "xdebug"));
                    let bundled = php.bundled.contains(name);
                    ui.monospace(name);
                    if loaded && !bundled {
                        ui.label("✔ enabled");
                        ui.weak("built in");
                    } else if bundled {
                        let mut on = loaded;
                        let r = ui.add_enabled(editable, egui::Checkbox::new(&mut on, if loaded { "enabled" } else { "disabled" }));
                        if r.changed() {
                            *act = Some(Act::ToggleExt(name.clone(), on));
                        }
                        ui.weak("ships with this PHP");
                    } else if let Some(cmd) = installers::extension_install(name, &line, managers) {
                        ui.weak("not installed");
                        if ui.small_button("Install").on_hover_text(&cmd).clicked() {
                            *act = Some(Act::Run(cmd, std::env::current_dir().unwrap_or_default()));
                        }
                    } else {
                        ui.weak("not installed");
                        ui.hyperlink_to("Get the DLL", format!("https://pecl.php.net/package/{name}"))
                            .on_hover_text("Windows builds of PECL extensions: put the DLL in ext/ and enable it here");
                    }
                    ui.end_row();
                }
            });
        });
        ui.weak("Changes apply to new PHP processes (runs, tests, the database tool).");
    }
}

#[allow(clippy::too_many_arguments)]
fn install_menu(
    ui: &mut Ui,
    tool: Tool,
    line: &str,
    latest: Option<&str>,
    managers: &[Manager],
    shell: &str,
    home: &std::path::Path,
    act: &mut Option<Act>,
) {
    let recipes = installers::recipes(tool, line, latest, managers);
    if recipes.is_empty() {
        ui.weak("no package manager for it")
            .on_hover_text(match tool {
                Tool::Php if cfg!(windows) => "Install winget or Scoop",
                Tool::Python => "Install uv (or pyenv)",
                Tool::Node => "Install nvm or fnm",
                Tool::Go => "Install any Go, or give a full version (1.22.12)",
                _ => "Install Homebrew or use your distribution's packages",
            });
        return;
    }
    ui.menu_button("Install ▾", |ui| {
        for r in &recipes {
            let cmd = r.line(shell);
            let resp = ui
                .button(format!("with {}", r.manager.name()))
                .on_hover_text(&cmd);
            if let Some(n) = r.note {
                ui.weak(n);
            }
            if resp.clicked() {
                *act = Some(Act::Run(cmd, home.to_path_buf()));
                ui.close();
            }
        }
    });
}
