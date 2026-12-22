//! Project tree file operations: the New File / New Folder / Rename /
//! Delete dialogs and keeping open tabs in step with the disk.

use std::path::{Path, PathBuf};

use egui::{Context, Key};

use super::PhorgeApp;
use crate::file_ops;
use crate::panels::TreeAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOpKind {
    NewFile,
    NewFolder,
    Rename,
    Delete,
}

/// An open file-operation dialog. `target` is the folder new items go in,
/// or the item renamed / deleted.
#[derive(Debug)]
pub struct FileOpDialog {
    pub kind: FileOpKind,
    pub target: PathBuf,
    pub name: String,
    pub focus: bool,
    pub error: Option<String>,
    /// Delete: skip the Recycle Bin / Trash.
    pub permanent: bool,
}

/// What the system calls its bin, for labels.
pub fn trash_name() -> &'static str {
    if cfg!(windows) {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

impl FileOpDialog {
    fn new(kind: FileOpKind, target: PathBuf) -> Self {
        let name = if kind == FileOpKind::Rename {
            file_name(&target)
        } else {
            String::new()
        };
        Self {
            kind,
            target,
            name,
            focus: true,
            error: None,
            permanent: false,
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl PhorgeApp {
    /// Runs a project tree context-menu choice.
    pub(super) fn tree_action(&mut self, action: TreeAction) {
        match action {
            TreeAction::NewFile(dir) => self.start_file_op(FileOpKind::NewFile, dir),
            TreeAction::NewFolder(dir) => self.start_file_op(FileOpKind::NewFolder, dir),
            TreeAction::Rename(p) => self.start_file_op(FileOpKind::Rename, p),
            TreeAction::Delete(p) => self.start_file_op(FileOpKind::Delete, p),
            TreeAction::Duplicate(p) => match file_ops::duplicate(&p) {
                Ok(copy) => {
                    self.after_file_change(Some(&copy));
                    if copy.is_file() {
                        self.open_file(&copy);
                    }
                    self.notify(format!("Created {}", copy.display()));
                }
                Err(e) => self.notify(format!("Duplicate failed: {e}")),
            },
            TreeAction::Move(from, dir) => match file_ops::move_into(&from, &dir) {
                Ok(to) if to == from => {}
                Ok(to) => {
                    self.retarget_docs(&from, &to);
                    self.after_file_change(Some(&to));
                    self.notify(format!("Moved to {}", to.display()));
                }
                Err(e) => self.notify(format!("Move failed: {e}")),
            },
            TreeAction::Cut(p) => {
                self.notify(format!(
                    "Cut {} — Paste into a folder to move it",
                    file_name(&p)
                ));
                self.tree_clip = Some((p, true));
            }
            TreeAction::Copy(p) => {
                self.notify(format!("Copied {} — Paste into a folder", file_name(&p)));
                self.tree_clip = Some((p, false));
            }
            TreeAction::Paste(dir) => {
                let Some((from, cut)) = self.tree_clip.clone() else {
                    return;
                };
                if cut {
                    self.tree_clip = None;
                    self.tree_action(TreeAction::Move(from, dir));
                } else {
                    match file_ops::copy_into(&from, &dir) {
                        Ok(to) => {
                            self.after_file_change(Some(&to));
                            self.notify(format!("Pasted {}", to.display()));
                        }
                        Err(e) => self.notify(format!("Paste failed: {e}")),
                    }
                }
            }
            TreeAction::LocalHistory(p) => self.show_history(p),
            TreeAction::Reveal(p) => {
                super::reveal_in_file_manager(&p);
            }
        }
    }

    pub(super) fn start_file_op(&mut self, kind: FileOpKind, target: PathBuf) {
        self.file_op = Some(FileOpDialog::new(kind, target));
    }

    /// The folder "New File" uses from the menu or palette: the active
    /// file's folder inside the project, else the project root.
    pub(super) fn new_item_dir(&self) -> Option<PathBuf> {
        let root = &self.project.as_ref()?.root;
        let dir = self
            .docs
            .get(self.active)
            .and_then(|d| d.doc.path.as_deref())
            .filter(|p| p.starts_with(root))
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        Some(dir.unwrap_or_else(|| root.clone()))
    }

    /// The active tab's file, for Rename / Delete from the menu.
    pub(super) fn active_file(&self) -> Option<PathBuf> {
        self.docs.get(self.active)?.doc.path.clone()
    }

    pub(super) fn file_op_dialog(&mut self, ctx: &Context) {
        let Some(dlg) = &mut self.file_op else { return };
        let mut submit = false;
        let mut cancel = false;
        let root = self.project.as_ref().map(|p| p.root.clone());
        let shown = |p: &Path| {
            root.as_deref()
                .and_then(|r| p.strip_prefix(r).ok())
                .filter(|r| !r.as_os_str().is_empty())
                .map_or_else(|| p.display().to_string(), |r| r.display().to_string())
        };
        egui::Modal::new("file_op".into()).show(ctx, |ui| {
            ui.set_width(380.0);
            let is_dir = dlg.target.is_dir();
            let what = if is_dir { "folder" } else { "file" };
            match dlg.kind {
                FileOpKind::NewFile => ui.heading("New File"),
                FileOpKind::NewFolder => ui.heading("New Folder"),
                FileOpKind::Rename => ui.heading(format!("Rename {what}")),
                FileOpKind::Delete => ui.heading(format!("Delete {what}?")),
            };
            ui.add_space(4.0);
            if dlg.kind == FileOpKind::Delete {
                ui.label(shown(&dlg.target));
                ui.add_space(4.0);
                let what = if is_dir {
                    "The folder and everything in it go"
                } else {
                    "The file goes"
                };
                ui.label(format!(
                    "{what} to the {}, where you can restore it.",
                    trash_name()
                ));
                ui.weak("Delete permanently skips it: that cannot be undone.");
                if let Some(e) = &dlg.error {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit = true;
                }
            } else {
                match dlg.kind {
                    FileOpKind::Rename => ui.weak(format!(
                        "In {}",
                        shown(dlg.target.parent().unwrap_or(&dlg.target))
                    )),
                    _ => ui.weak(format!("In {}", shown(&dlg.target))),
                };
                let hint = match dlg.kind {
                    FileOpKind::NewFile => "name.ext, or sub/folder/name.ext",
                    FileOpKind::NewFolder => "name, or nested/path",
                    _ => "",
                };
                let r = ui.add(
                    egui::TextEdit::singleline(&mut dlg.name)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                );
                if std::mem::take(&mut dlg.focus) {
                    r.request_focus();
                }
                if r.changed() {
                    dlg.error = None;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit = true;
                }
                let check = file_ops::check_name(&dlg.name, dlg.kind != FileOpKind::Rename);
                if let Some(e) = dlg.error.clone().or_else(|| {
                    (!dlg.name.trim().is_empty())
                        .then(|| check.clone().err())
                        .flatten()
                }) {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let (label, ok) = match dlg.kind {
                    FileOpKind::Delete => ("", true),
                    FileOpKind::Rename => (
                        "Rename",
                        file_ops::check_name(&dlg.name, false).is_ok()
                            && dlg.name.trim() != file_name(&dlg.target),
                    ),
                    _ => ("Create", file_ops::check_name(&dlg.name, true).is_ok()),
                };
                let label = if dlg.kind == FileOpKind::Delete {
                    format!("Move to {}", trash_name())
                } else {
                    label.to_owned()
                };
                if ui.add_enabled(ok, egui::Button::new(label)).clicked() {
                    submit = true;
                }
                if dlg.kind == FileOpKind::Delete
                    && ui
                        .button(
                            egui::RichText::new("Delete permanently")
                                .color(ui.visuals().error_fg_color),
                        )
                        .clicked()
                {
                    dlg.permanent = true;
                    submit = true;
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    cancel = true;
                }
            });
        });
        if cancel {
            self.file_op = None;
        } else if submit {
            self.submit_file_op();
        }
    }

    fn submit_file_op(&mut self) {
        let Some(dlg) = &self.file_op else { return };
        let (kind, target, name) = (dlg.kind, dlg.target.clone(), dlg.name.trim().to_owned());
        let permanent = dlg.permanent;
        let result = match kind {
            FileOpKind::NewFile => file_ops::check_name(&name, true)
                .and_then(|_| file_ops::create_file(&target, &name).map_err(|e| e.to_string())),
            FileOpKind::NewFolder => file_ops::check_name(&name, true)
                .and_then(|_| file_ops::create_dir(&target, &name).map_err(|e| e.to_string())),
            FileOpKind::Rename => {
                if name == file_name(&target) {
                    self.file_op = None;
                    return;
                }
                file_ops::check_name(&name, false)
                    .and_then(|_| file_ops::rename(&target, &name).map_err(|e| e.to_string()))
            }
            FileOpKind::Delete if permanent => {
                // Local history keeps the text of what is deleted for good.
                self.snapshot_tree(&target, "before delete");
                file_ops::delete(&target)
                    .map(|_| target.clone())
                    .map_err(|e| e.to_string())
            }
            FileOpKind::Delete => file_ops::to_trash(&target)
                .map(|_| target.clone())
                .map_err(|e| format!("{e}. Use Delete permanently instead.")),
        };
        let path = match result {
            Ok(p) => p,
            Err(e) => {
                // Keep the dialog open with the reason, so the name can be fixed.
                if let Some(d) = &mut self.file_op {
                    d.error = Some(e);
                }
                return;
            }
        };
        self.file_op = None;
        match kind {
            FileOpKind::NewFile => {
                self.after_file_change(Some(&path));
                self.open_file(&path);
                self.notify(format!("Created {}", path.display()));
            }
            FileOpKind::NewFolder => {
                self.after_file_change(Some(&path));
                self.notify(format!("Created {}", path.display()));
            }
            FileOpKind::Rename => {
                self.retarget_docs(&target, &path);
                self.after_file_change(Some(&path));
                self.notify(format!("Renamed to {}", path.display()));
            }
            FileOpKind::Delete => {
                self.forget_docs(&target);
                self.after_file_change(None);
                if permanent {
                    self.notify(format!("Deleted {}", path.display()));
                } else {
                    self.notify(format!("Moved {} to the {}", path.display(), trash_name()));
                }
            }
        }
    }

    /// Rescans the tree and refreshes Git after the disk changed.
    pub(super) fn after_file_change(&mut self, reveal: Option<&Path>) {
        self.tree_reveal = reveal.map(Path::to_path_buf);
        self.refresh_project();
        if self.git.loaded {
            self.git_action(super::GitAction::Refresh);
        }
    }

    /// Tabs of a renamed file (or of files inside a renamed folder) follow
    /// it; their language server sees a close and a fresh open.
    fn retarget_docs(&mut self, from: &Path, to: &Path) {
        for i in 0..self.docs.len() {
            let Some(old) = self.docs[i].doc.path.clone() else {
                continue;
            };
            let Some(new) = file_ops::moved(&old, from, to) else {
                continue;
            };
            self.lsp_close(i);
            self.docs[i].doc.path = Some(new);
        }
    }

    /// Tabs of deleted files close; one with unsaved edits stays open as an
    /// untitled buffer, so the edits are not lost.
    fn forget_docs(&mut self, deleted: &Path) {
        for i in (0..self.docs.len()).rev() {
            let gone = self.docs[i]
                .doc
                .path
                .as_deref()
                .is_some_and(|p| p.starts_with(deleted));
            if !gone {
                continue;
            }
            if self.docs[i].doc.is_dirty() {
                self.lsp_close(i);
                self.docs[i].doc.path = None;
            } else {
                self.close_tab(i, true);
            }
        }
    }

    fn lsp_close(&mut self, i: usize) {
        let od = &mut self.docs[i];
        if let Some(path) = &od.doc.path
            && od.lsp_version.is_some()
            && let Some(lsp) = super::pick_lsp(&self.lsp, &self.servers, path, od.doc.is_php())
            && let Ok(u) = phorge_lsp::uri::from_path(path)
        {
            let _ = lsp.client.did_close(&u);
        }
        od.lsp_version = None;
    }
}
