//! The language-version switcher: the status bar shows the PHP / Python /
//! Go version used for the current file; its menu lists every installed
//! version (and PHP's language level). The choice drives runs, tests,
//! lint, plugins (`{php}` `{python}` `{go}`) and the language servers.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{RichText, Ui};
use serde_json::{Value, json};

use super::PhorgeApp;
use crate::tasks::TaskEvent;
use crate::toolchains::{Tool, Toolchain, short, version_of};

#[derive(Default)]
pub(super) struct ToolchainState {
    found: HashMap<Tool, Vec<Toolchain>>,
    /// Version of the configured executable of each tool.
    versions: HashMap<Tool, String>,
    detecting: bool,
}

pub(super) enum ToolPick {
    Use(Tool, String),
    Browse(Tool),
    Detect,
    /// Open "Languages & Drivers" (true: on the drivers tab).
    Install(Tool, bool),
    /// PHP language level ("" = the interpreter's version).
    Level(String),
}

const PHP_LEVELS: [&str; 7] = ["7.4", "8.0", "8.1", "8.2", "8.3", "8.4", "8.5"];

impl PhorgeApp {
    /// The executable configured for a tool.
    pub(super) fn tool_exe(&self, tool: Tool) -> String {
        match tool {
            Tool::Php => self.settings.php.executable.clone(),
            Tool::Python => self.settings.toolchains.python.clone(),
            Tool::Go => self.settings.toolchains.go.clone(),
            Tool::Node => self.settings.toolchains.node.clone(),
        }
    }

    /// PATH for commands, with the chosen Node first (None: unchanged).
    pub(super) fn tool_path_env(&self) -> Option<std::ffi::OsString> {
        let node = std::path::PathBuf::from(self.tool_exe(Tool::Node));
        let dir = node
            .parent()
            .filter(|d| !d.as_os_str().is_empty())?
            .to_path_buf();
        let rest = std::env::var_os("PATH").unwrap_or_default();
        std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&rest))).ok()
    }

    pub(super) fn toolchains_list(&self, tool: Tool) -> Vec<Toolchain> {
        self.toolchains
            .found
            .get(&tool)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn toolchains_version(&self, tool: Tool) -> Option<String> {
        self.toolchains.versions.get(&tool).cloned()
    }

    /// Finds installed versions (and the configured ones') in the background.
    pub(super) fn detect_toolchains(&mut self) {
        if self.toolchains.detecting {
            return;
        }
        self.toolchains.detecting = true;
        let exes: Vec<(Tool, String)> = Tool::ALL.iter().map(|t| (*t, self.tool_exe(*t))).collect();
        self.toolchains_snapshot = exes.iter().cloned().collect();
        let tx = self.tasks_tx.clone();
        std::thread::spawn(move || {
            let found = Tool::ALL
                .iter()
                .flat_map(|t| crate::toolchains::detect(*t))
                .collect();
            let current = exes
                .into_iter()
                .filter_map(|(t, exe)| Some((t, version_of(t, &exe)?)))
                .collect();
            let _ = tx.send(TaskEvent::Toolchains { found, current });
        });
    }

    pub(super) fn on_toolchains(&mut self, found: Vec<Toolchain>, current: Vec<(Tool, String)>) {
        // Keep only answers for executables still configured: the user may
        // have switched version while detection ran.
        let still: Vec<bool> = current
            .iter()
            .map(|(t, _)| self.toolchains_snapshot.get(t) == Some(&self.tool_exe(*t)))
            .collect();
        let st = &mut self.toolchains;
        st.detecting = false;
        st.found.clear();
        for t in found {
            st.found.entry(t.tool).or_default().push(t);
        }
        for ((t, v), keep) in current.into_iter().zip(still) {
            if keep {
                st.versions.insert(t, v);
            }
        }
    }

    /// The PHP version servers and tools should assume: the language level
    /// if set, else the interpreter's version.
    fn php_level(&self) -> Option<String> {
        let level = self.settings.php.language_level.trim();
        if !level.is_empty() {
            return Some(level.to_owned());
        }
        self.toolchains.versions.get(&Tool::Php).cloned()
    }

    /// `workspace/configuration` answers for a language server, from the
    /// chosen versions.
    pub(super) fn server_settings(&self, command: &str) -> Option<Value> {
        let cmd = command.to_lowercase();
        if cmd.contains("intelephense") {
            let v = self.php_level()?;
            let full = if v.matches('.').count() == 1 {
                format!("{v}.0")
            } else {
                v
            };
            return Some(json!({ "intelephense": { "environment": { "phpVersion": full } } }));
        }
        if cmd.contains("pyright") {
            return Some(json!({ "python": { "pythonPath": self.tool_exe(Tool::Python) } }));
        }
        if cmd.contains("gopls") {
            let exe = PathBuf::from(self.tool_exe(Tool::Go));
            let bin = exe.parent().filter(|p| !p.as_os_str().is_empty())?;
            let root = bin.parent()?;
            let sep = if cfg!(windows) { ";" } else { ":" };
            let path = format!(
                "{}{sep}{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            return Some(
                json!({ "gopls": { "env": { "GOROOT": root.display().to_string(), "PATH": path } } }),
            );
        }
        None
    }

    /// Status-bar label for a tool: "PHP 8.3 ▾".
    pub(super) fn toolchain_label(&self, tool: Tool) -> String {
        let v = self
            .toolchains
            .versions
            .get(&tool)
            .map_or_else(|| "?".to_owned(), |v| short(v));
        let level = match tool {
            Tool::Php if !self.settings.php.language_level.trim().is_empty() => {
                format!(" (level {})", self.settings.php.language_level.trim())
            }
            _ => String::new(),
        };
        format!("{} {v}{level} ▾", tool.name())
    }

    pub(super) fn toolchain_menu(&self, ui: &mut Ui, tool: Tool, pick: &mut Option<ToolPick>) {
        ui.label(RichText::new(format!("{} interpreter", tool.name())).strong());
        let current = self.tool_exe(tool);
        let list = self
            .toolchains
            .found
            .get(&tool)
            .cloned()
            .unwrap_or_default();
        if list.is_empty() {
            ui.weak(if self.toolchains.detecting {
                "Looking for installed versions…"
            } else {
                "No other version found."
            });
        }
        for t in &list {
            // A bare command ("php") is whichever install answers to it.
            let on = same_exe(&t.path, &current)
                || (!current.contains(['/', '\\'])
                    && self.toolchains.versions.get(&tool) == Some(&t.version));
            let r = ui
                .selectable_label(
                    on,
                    format!("{}  {}", if on { "✔" } else { "   " }, t.version),
                )
                .on_hover_text(&t.path);
            if r.clicked() {
                *pick = Some(ToolPick::Use(tool, t.path.clone()));
                ui.close();
            }
        }
        ui.separator();
        if ui.button("Browse for an executable…").clicked() {
            *pick = Some(ToolPick::Browse(tool));
            ui.close();
        }
        if ui.button("Detect again").clicked() {
            *pick = Some(ToolPick::Detect);
            ui.close();
        }
        ui.separator();
        if ui
            .button(format!("Install another {} version…", tool.name()))
            .clicked()
        {
            *pick = Some(ToolPick::Install(tool, false));
            ui.close();
        }
        let drivers = if tool == Tool::Php {
            "Extensions & database drivers…"
        } else {
            "Drivers & packages…"
        };
        if ui.button(drivers).clicked() {
            *pick = Some(ToolPick::Install(tool, true));
            ui.close();
        }
        if tool == Tool::Php {
            ui.separator();
            let level = self.settings.php.language_level.trim().to_owned();
            ui.menu_button(
                format!(
                    "Language level: {}",
                    if level.is_empty() {
                        "from interpreter"
                    } else {
                        &level
                    }
                ),
                |ui| {
                    if ui
                        .selectable_label(level.is_empty(), "From interpreter")
                        .clicked()
                    {
                        *pick = Some(ToolPick::Level(String::new()));
                        ui.close();
                    }
                    for l in PHP_LEVELS {
                        if ui
                            .selectable_label(level == l, format!("PHP {l}"))
                            .clicked()
                        {
                            *pick = Some(ToolPick::Level(l.to_owned()));
                            ui.close();
                        }
                    }
                },
            );
        }
    }

    pub(super) fn apply_tool_pick(&mut self, ctx: &egui::Context, pick: ToolPick) {
        let (tool, exe) = match pick {
            ToolPick::Detect => return self.detect_toolchains(),
            ToolPick::Install(tool, drivers) => return self.open_installer(Some(tool), drivers),
            ToolPick::Level(l) => {
                self.settings.php.language_level = l;
                self.settings_changed(ctx);
                self.start_lsp();
                let shown = self.php_level().map_or_else(String::new, |v| short(&v));
                return self.notify(format!("PHP language level: {shown}"));
            }
            ToolPick::Browse(tool) => {
                let Some(p) = super::FileDialog::new()
                    .set_title(format!("{} executable", tool.name()))
                    .pick_file()
                else {
                    return;
                };
                (tool, p.display().to_string())
            }
            ToolPick::Use(tool, exe) => (tool, exe),
        };
        let Some(version) = version_of(tool, &exe) else {
            return self.notify(format!("{exe} is not a working {} executable", tool.name()));
        };
        match tool {
            Tool::Php => self.settings.php.executable = exe,
            Tool::Python => self.settings.toolchains.python = exe,
            Tool::Go => self.settings.toolchains.go = exe,
            Tool::Node => self.settings.toolchains.node = exe,
        }
        self.toolchains.versions.insert(tool, version.clone());
        // A language level above the interpreter would offer syntax it
        // cannot run: follow the interpreter instead.
        let mut note = String::new();
        let level = self.settings.php.language_level.trim().to_owned();
        if tool == Tool::Php
            && !level.is_empty()
            && crate::toolchains::cmp_versions(&level, &short(&version)).is_gt()
        {
            self.settings.php.language_level.clear();
            note = format!(" (language level {level} → from interpreter)");
        }
        self.settings_changed(ctx);
        // Language servers pick the new version up when they restart.
        self.start_lsp();
        self.notify(format!("Using {} {version}{note}", tool.name()));
    }
}

/// Whether two executable paths are the same file.
fn same_exe(a: &str, b: &str) -> bool {
    let canon = |p: &str| std::fs::canonicalize(p).ok();
    a.eq_ignore_ascii_case(b) || canon(a).is_some_and(|x| Some(x) == canon(b))
}
