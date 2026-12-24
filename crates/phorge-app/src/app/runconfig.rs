//! Run configurations: named scripts, test runs and commands with their own
//! arguments, environment, interpreter and working directory.

use std::path::PathBuf;

use egui::Context;
use phorge_config::RunConfiguration;

use super::PhorgeApp;
use crate::panels::BottomTab;
use crate::tasks::{self, TaskEvent, parse_env, split_args};
use crate::testing::{TestOptions, TestScope};

impl PhorgeApp {
    /// Palette entries for the configurations: (command id, label).
    pub(super) fn run_config_commands(&self) -> Vec<(String, String)> {
        self.settings
            .run
            .configurations
            .iter()
            .enumerate()
            .map(|(i, c)| (format!("runconfig.{i}"), format!("Run: {}", c.name)))
            .collect()
    }

    pub(super) fn run_last_configuration(&mut self, ctx: &Context) {
        if self.run_picked_app(ctx) {
            return;
        }
        match self.last_run_config {
            Some(i) if i < self.settings.run.configurations.len() => self.run_configuration(ctx, i),
            _ if !self.settings.run.configurations.is_empty() => self.run_configuration(ctx, 0),
            _ => self
                .notify("No run configurations: add one in Settings > Run configurations".into()),
        }
    }

    pub(super) fn run_configuration(&mut self, ctx: &Context, i: usize) {
        let Some(c) = self.settings.run.configurations.get(i).cloned() else {
            return;
        };
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return self.notify("Open a project to use run configurations".into());
        };
        self.last_run_config = Some(i);
        self.apps.pick = None;
        // Save first so the run sees the current code.
        for k in 0..self.docs.len() {
            if self.docs[k].doc.is_dirty() && self.docs[k].doc.path.is_some() {
                self.save_doc(k, ctx);
            }
        }
        let env = parse_env(&c.env);
        let cwd = if c.cwd.trim().is_empty() {
            root.clone()
        } else {
            root.join(c.cwd.trim())
        };
        let php = if c.php.trim().is_empty() {
            self.settings.php.executable.clone()
        } else {
            c.php.trim().to_owned()
        };
        match c.kind.as_str() {
            "tests" => {
                let opts = TestOptions {
                    env,
                    php: Some(php),
                    ..Default::default()
                };
                self.run_tests_with(ctx, TestScope::Args(split_args(&c.args)), opts);
            }
            "command" => {
                self.show_run_panel(&c);
                let line = format!("{} {}", c.target.trim(), c.args.trim())
                    .trim()
                    .to_owned();
                let tx = self.tasks_tx.clone();
                let _ = tx.send(TaskEvent::RunOutput(format!("$ {line}")));
                let path_env = self.tool_path_env();
                std::thread::spawn(move || {
                    let mut cmd = tasks::shell(&line);
                    if let Some(p) = path_env {
                        cmd.env("PATH", p);
                    }
                    cmd.current_dir(&cwd).envs(env);
                    let out = tx.clone();
                    let status = tasks::stream_lines(cmd, move |l| {
                        let _ = out.send(TaskEvent::RunOutput(l));
                    });
                    let _ = tx.send(TaskEvent::RunFinished(format!(
                        "Process finished: {status}"
                    )));
                });
            }
            _ => {
                let file = PathBuf::from(c.target.trim());
                let file = if file.is_absolute() {
                    file
                } else {
                    root.join(file)
                };
                if !file.is_file() {
                    return self.notify(format!(
                        "{}: script not found: {}",
                        c.name,
                        file.display()
                    ));
                }
                self.show_run_panel(&c);
                tasks::run_php(
                    self.tasks_tx.clone(),
                    tasks::PhpRun {
                        php,
                        php_args: Vec::new(),
                        file,
                        script_args: split_args(&c.args),
                        cwd,
                        env,
                        interp: self.interp(),
                    },
                );
            }
        }
    }

    fn show_run_panel(&mut self, c: &RunConfiguration) {
        self.run_output.clear();
        self.run_output.push(format!("▶ {}", c.name));
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::Run;
    }
}
