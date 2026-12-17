//! Deployment commands (Tools > Deployment): upload, download and compare
//! the current file, upload the project, open an SSH shell on the server.

use std::path::{Path, PathBuf};

use phorge_config::DeployServer;

use super::PhorgeApp;
use crate::deploy;
use crate::tasks::TaskEvent;

pub enum DeployEvent {
    Done(Result<String, String>),
    /// A comparison to show: (title, unified diff or message).
    Compared(PathBuf, String, String),
    /// A file was replaced by the server's copy.
    Downloaded(PathBuf, Result<String, String>),
}

impl PhorgeApp {
    fn deploy_server(&self) -> Option<DeployServer> {
        let root = self.project.as_ref().map(|p| p.root.as_path());
        deploy::server_for(&self.settings.deploy.servers, root).cloned()
    }

    /// The active saved file and its project-relative path.
    fn deploy_target(&mut self) -> Option<(PathBuf, String)> {
        let root = self.project.as_ref().map(|p| p.root.clone());
        let path = self.docs.get(self.active).and_then(|d| d.doc.path.clone());
        match (root, path) {
            (Some(root), Some(path)) => match deploy::relative(&root, &path) {
                Some(rel) => Some((path, rel)),
                None => {
                    self.notify("This file is outside the project.".into());
                    None
                }
            },
            _ => {
                self.notify("Open a saved project file first.".into());
                None
            }
        }
    }

    fn deploy_spawn(&self, job: impl FnOnce() -> DeployEvent + Send + 'static) {
        let tx = self.tasks_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(TaskEvent::Deploy(job()));
        });
    }

    /// Runs a `deploy.*` command; false if the id is not one.
    pub(super) fn deploy_command(&mut self, ctx: &egui::Context, id: &str) -> bool {
        if !id.starts_with("deploy.") {
            return false;
        }
        if id == "deploy.settings" {
            self.settings_open = true;
            return true;
        }
        let Some(server) = self.deploy_server() else {
            self.notify(
                "No deployment server for this project: add one in Settings > Deployment".into(),
            );
            return true;
        };
        match id {
            "deploy.upload_file" => {
                // Upload what is on screen (saving uploads it already when
                // the server uploads on save).
                if self.docs.get(self.active).is_some_and(|d| d.doc.is_dirty()) {
                    self.save_doc(self.active, ctx);
                    if server.upload_on_save {
                        return true;
                    }
                }
                if let Some((path, rel)) = self.deploy_target() {
                    self.notify(format!("Uploading {rel}…"));
                    self.deploy_spawn(move || {
                        DeployEvent::Done(deploy::upload(&server, &path, &rel))
                    });
                }
            }
            "deploy.download_file" => {
                if self.docs.get(self.active).is_some_and(|d| d.doc.is_dirty()) {
                    self.notify("Save or undo your changes before downloading over them.".into());
                    return true;
                }
                if let Some((path, rel)) = self.deploy_target() {
                    self.deploy_spawn(move || {
                        let r = deploy::download(&server, &rel, &path);
                        DeployEvent::Downloaded(path, r)
                    });
                }
            }
            "deploy.compare_file" => {
                if let Some((path, rel)) = self.deploy_target() {
                    self.notify(format!("Comparing {rel} with {}…", server.name));
                    self.deploy_spawn(move || match deploy::compare(&server, &path, &rel) {
                        Ok(text) => {
                            DeployEvent::Compared(path, format!("{rel}  ↔  {}", server.name), text)
                        }
                        Err(e) => DeployEvent::Done(Err(e)),
                    });
                }
            }
            "deploy.upload_project" => {
                if let Some(root) = self.project.as_ref().map(|p| p.root.clone()) {
                    self.notify(format!("Uploading the project to {}…", server.name));
                    self.deploy_spawn(move || {
                        DeployEvent::Done(deploy::upload_project(&server, &root))
                    });
                }
            }
            "deploy.ssh" => {
                let shell = crate::terminal::default_shell(&self.settings.terminal.shell);
                let kind = crate::installers::ShellKind::of(&shell);
                let line = deploy::shell_line(&server, |s| kind.quote(s));
                let cwd = self
                    .project
                    .as_ref()
                    .map(|p| p.root.clone())
                    .unwrap_or_default();
                self.run_in_terminal(line, cwd);
            }
            _ => return false,
        }
        true
    }

    /// After a save: upload the file when its server asks for it.
    pub(super) fn upload_on_save(&mut self, path: &Path) {
        let Some(server) = self.deploy_server().filter(|s| s.upload_on_save) else {
            return;
        };
        let Some(rel) = self
            .project
            .as_ref()
            .and_then(|p| deploy::relative(&p.root, path))
        else {
            return;
        };
        if deploy::excluded(&server, &rel) {
            return;
        }
        let path = path.to_path_buf();
        self.deploy_spawn(move || DeployEvent::Done(deploy::upload(&server, &path, &rel)));
    }

    pub(super) fn on_deploy(&mut self, ev: DeployEvent) {
        match ev {
            DeployEvent::Done(Ok(m)) => self.notify(m),
            DeployEvent::Done(Err(e)) => self.notify(format!("Deployment failed: {e}")),
            DeployEvent::Compared(path, title, text) => {
                self.git.compare_path = Some(path);
                self.git.compared = Some((title, text));
                self.git.view = crate::git::GitView::Compare;
                self.show_tab(crate::panels::BottomTab::Git);
            }
            DeployEvent::Downloaded(path, r) => {
                if r.is_ok()
                    && let Ok(text) = std::fs::read_to_string(&path)
                    && let Some(od) = self
                        .docs
                        .iter_mut()
                        .find(|d| d.doc.path.as_deref() == Some(path.as_path()))
                {
                    od.set_text(text);
                    od.doc.mark_saved();
                }
                self.on_deploy(DeployEvent::Done(r));
            }
        }
    }
}
