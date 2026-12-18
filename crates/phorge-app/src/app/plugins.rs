//! Running plugin commands (see `phorge_config::plugins`).

use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use egui::Context;
use phorge_config::{Plugin, PluginCommand, PluginInput, PluginOutput, glob_match};
use phorge_core::{Document, DocumentId};

use super::PhorgeApp;
use crate::panels::BottomTab;
use crate::tasks::{TaskEvent, no_window, stream_lines};

/// A finished plugin command, with what is needed to apply its output.
pub struct PluginDone {
    pub title: String,
    pub output: PluginOutput,
    pub doc: Option<(DocumentId, i32, Range<usize>)>,
    pub path: Option<PathBuf>,
    pub ok: bool,
    pub status: String,
    pub stdout: String,
    pub stderr: String,
}

impl PhorgeApp {
    /// (command id, label) of every plugin command, for palette and menus.
    pub(super) fn plugin_commands(&self) -> Vec<(String, String)> {
        self.plugins
            .iter()
            .flat_map(|p| {
                p.manifest
                    .commands
                    .iter()
                    .filter(|c| self.plugin_command_active(c))
                    .map(move |c| (p.command_id(c), format!("{}: {}", p.manifest.name, c.title)))
            })
            .collect()
    }

    /// A command tied to a plugin framework shows only in its projects.
    pub(super) fn plugin_command_active(&self, c: &PluginCommand) -> bool {
        c.framework.as_ref().is_none_or(|f| {
            self.framework
                .community
                .iter()
                .any(|(_, d)| d.name.eq_ignore_ascii_case(f))
        })
    }

    /// Adds plugin key bindings, unless the user bound the command.
    pub(super) fn bind_plugin_keys(&mut self) {
        for p in &self.plugins {
            for c in &p.manifest.commands {
                let id = p.command_id(c);
                let Some(k) = &c.keybinding else { continue };
                if self.settings.keymap.contains_key(&id) {
                    continue;
                }
                match k.parse() {
                    Ok(sc) => {
                        self.keymap.bindings.insert(id, sc);
                    }
                    Err(e) => self
                        .config_errors
                        .push(format!("plugin `{id}` keybinding: {e}")),
                }
            }
        }
    }

    fn find_plugin(&self, id: &str) -> Option<(Plugin, PluginCommand)> {
        let rest = id.strip_prefix("plugin.")?;
        let (key, cmd) = rest.split_once('.')?;
        let p = self.plugins.iter().find(|p| p.key == key)?;
        Some((p.clone(), p.command(cmd)?.clone()))
    }

    pub(super) fn run_plugin(&mut self, ctx: &Context, id: &str) {
        let Some((plugin, cmd)) = self.find_plugin(id) else {
            return self.notify(format!("Unknown plugin command `{id}`"));
        };
        if cmd.save_before && self.docs.get(self.active).is_some_and(|d| d.doc.is_dirty()) {
            self.save_doc_no_hooks(self.active, ctx);
        }
        if cmd.run.trim().is_empty() && plugin.manifest.wasm.is_some() {
            return self.run_wasm_command(&plugin, &cmd);
        }
        self.spawn_plugin(&plugin, &cmd);
    }

    /// Runs the plugin hooks matching a file that was just saved.
    pub(super) fn run_save_hooks(&mut self, path: &Path) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let hooks: Vec<(Plugin, PluginCommand)> = self
            .plugins
            .iter()
            .flat_map(|p| {
                p.manifest
                    .on_save
                    .iter()
                    .filter(|h| glob_match(&h.pattern, &name))
                    .filter_map(|h| Some((p.clone(), p.command(&h.command)?.clone())))
            })
            .collect();
        for (p, c) in hooks {
            if c.run.trim().is_empty() && p.manifest.wasm.is_some() {
                self.run_wasm_command(&p, &c);
            } else {
                self.spawn_plugin(&p, &c);
            }
        }
    }

    fn spawn_plugin(&mut self, plugin: &Plugin, cmd: &PluginCommand) {
        let od = self.docs.get(self.active);
        let path = od.and_then(|d| d.doc.path.clone());
        if let (Some(glob), Some(p)) = (&cmd.files, &path) {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !glob_match(glob, &name) {
                return self.notify(format!("{} only applies to {glob} files", cmd.title));
            }
        }
        let project = self.project.as_ref().map(|p| p.root.clone());
        // Selection (or the whole file) for input, output and placeholders.
        let (doc, selection, word, line, column) = match od {
            Some(d) => {
                let text = &d.doc.text;
                let sel = d.selection_bytes();
                let range = if sel.is_empty() { 0..text.len() } else { sel };
                let cur = d.cursor_byte();
                let line = text[..cur].matches('\n').count() + 1;
                let column = cur - text[..cur].rfind('\n').map_or(0, |i| i + 1) + 1;
                let word = super::refactor::symbol_at(text, cur)
                    .map(|(_, w)| w)
                    .unwrap_or_default();
                (
                    Some((d.doc.id, d.doc.version, range.clone())),
                    text[range].to_owned(),
                    word,
                    line,
                    column,
                )
            }
            None => (None, String::new(), String::new(), 0, 0),
        };
        let stdin = match cmd.input {
            PluginInput::None => None,
            PluginInput::Selection => Some(selection.clone()),
            PluginInput::File => od.map(|d| d.doc.text.clone()),
        };
        let q = |p: &Path| quote(&p.display().to_string());
        let line_str = cmd
            .run
            .replace("{file}", &path.as_deref().map(q).unwrap_or_default())
            .replace(
                "{dir}",
                &path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(q)
                    .unwrap_or_default(),
            )
            .replace("{project}", &project.as_deref().map(q).unwrap_or_default())
            .replace("{plugin}", &q(&plugin.dir))
            .replace(
                "{php}",
                &q(std::path::Path::new(
                    &self.tool_exe(crate::toolchains::Tool::Php),
                )),
            )
            .replace(
                "{python}",
                &q(std::path::Path::new(
                    &self.tool_exe(crate::toolchains::Tool::Python),
                )),
            )
            .replace(
                "{go}",
                &q(std::path::Path::new(
                    &self.tool_exe(crate::toolchains::Tool::Go),
                )),
            )
            .replace(
                "{node}",
                &q(std::path::Path::new(
                    &self.tool_exe(crate::toolchains::Tool::Node),
                )),
            )
            .replace("{line}", &line.to_string())
            .replace("{column}", &column.to_string())
            .replace("{selection}", &quote(&selection))
            .replace("{word}", &quote(&word));
        let cwd = project
            .clone()
            .or_else(|| {
                path.as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_path_buf)
            })
            .unwrap_or_else(|| plugin.dir.clone());
        let title = format!("{}: {}", plugin.manifest.name, cmd.title);
        let output = cmd.output;
        if output == PluginOutput::Panel {
            self.run_output.clear();
            self.settings.ui.show_bottom_panel = true;
            self.bottom_tab = BottomTab::Run;
        }
        let tx = self.tasks_tx.clone();
        let _ = tx.send(TaskEvent::RunOutput(format!("$ {line_str}")));
        let path_env = self.tool_path_env();
        thread::spawn(move || {
            let mut command = shell(&line_str);
            command.current_dir(&cwd);
            if let Some(p) = path_env {
                command.env("PATH", p);
            }
            let (ok, status, stdout, stderr) = if output == PluginOutput::Panel && stdin.is_none() {
                let out = tx.clone();
                let status = stream_lines(command, move |l| {
                    let _ = out.send(TaskEvent::RunOutput(l));
                });
                (
                    status.ends_with(": 0"),
                    status,
                    String::new(),
                    String::new(),
                )
            } else {
                capture(command, stdin)
            };
            let _ = tx.send(TaskEvent::Plugin(Box::new(PluginDone {
                title,
                output,
                doc,
                path,
                ok,
                status,
                stdout,
                stderr,
            })));
        });
    }

    pub(super) fn on_plugin_done(&mut self, d: PluginDone) {
        if !d.ok {
            for l in d.stdout.lines().chain(d.stderr.lines()) {
                self.run_output.push(l.to_owned());
            }
            self.run_output
                .push(format!("{} failed: {}", d.title, d.status));
            self.notify(format!(
                "{} failed ({}): see the Run panel",
                d.title, d.status
            ));
            return;
        }
        let doc_mut = |app: &mut Self| {
            let (id, version, range) = d.doc.clone()?;
            let i = app.docs.iter().position(|o| o.doc.id == id)?;
            Some((i, version, range))
        };
        match d.output {
            PluginOutput::Panel => self.run_output.push(format!("{} finished", d.title)),
            PluginOutput::Notify => {
                let first = d
                    .stdout
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("done");
                self.notify(format!("{}: {first}", d.title));
            }
            PluginOutput::ReplaceSelection | PluginOutput::ReplaceFile => {
                let Some((i, version, range)) = doc_mut(self) else {
                    return;
                };
                let od = &mut self.docs[i];
                if od.doc.version != version {
                    return self.notify(format!(
                        "{}: the file changed meanwhile; output dropped",
                        d.title
                    ));
                }
                let mut text = d.stdout.replace("\r\n", "\n");
                if d.output == PluginOutput::ReplaceFile {
                    od.set_text(text);
                } else {
                    // Keep the selection's own trailing-newline shape.
                    if !od.doc.text[range.clone()].ends_with('\n') && text.ends_with('\n') {
                        text.pop();
                    }
                    let caret = range.start + text.len();
                    od.replace_bytes(range, &text, caret);
                }
            }
            PluginOutput::Reload => {
                let Some(path) = d.path else { return };
                let Some(i) = self
                    .docs
                    .iter()
                    .position(|o| o.doc.path.as_deref() == Some(path.as_path()))
                else {
                    return;
                };
                if self.docs[i].doc.is_dirty() {
                    return self.notify(format!(
                        "{}: not reloaded, the file has unsaved changes",
                        d.title
                    ));
                }
                if let Ok(fresh) = Document::open(&path) {
                    let od = &mut self.docs[i];
                    od.set_text(fresh.text);
                    od.doc.mark_saved();
                }
            }
        }
    }
}

/// Runs a command line through the platform shell.
use crate::tasks::shell;

/// Quotes a value for the platform shell.
fn quote(s: &str) -> String {
    if cfg!(windows) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn capture(mut cmd: Command, stdin: Option<String>) -> (bool, String, String, String) {
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    no_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (false, e.to_string(), String::new(), String::new()),
    };
    if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // Write from a thread so a tool that streams output cannot deadlock.
        thread::spawn(move || {
            let _ = pipe.write_all(input.as_bytes());
        });
    }
    match child.wait_with_output() {
        Ok(o) => (
            o.status.success(),
            o.status.to_string(),
            String::from_utf8_lossy(&o.stdout).into_owned(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        ),
        Err(e) => (false, e.to_string(), String::new(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_runs_quoted_placeholders_and_stdin() {
        let dir = std::env::temp_dir().join("phorge plugin test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a b.txt");
        std::fs::write(&file, "hello").unwrap();
        let line = if cfg!(windows) {
            format!("type {}", quote(&file.display().to_string()))
        } else {
            format!("cat {}", quote(&file.display().to_string()))
        };
        let (ok, _, out, err) = capture(shell(&line), None);
        assert!(ok, "{err}");
        assert_eq!(out.trim(), "hello");

        // stdin reaches the command. (Windows `sort` depends on the console
        // code page, which differs on CI runners: findstr echoes lines as is.)
        let (cmd, want) = if cfg!(windows) {
            ("findstr \"^\"", "b\nc\na\n")
        } else {
            ("sort", "a\nb\nc\n")
        };
        let (ok, _, out, err) = capture(shell(cmd), Some("b\nc\na\n".into()));
        assert!(ok, "{err}");
        assert_eq!(out.replace("\r\n", "\n"), want);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
