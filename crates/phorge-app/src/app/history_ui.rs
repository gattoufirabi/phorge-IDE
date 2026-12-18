//! The Local History window: versions of a file (or files deleted from the
//! project), a diff against the current text, and Restore.

use std::path::{Path, PathBuf};

use egui::{Context, RichText};

use super::PhorgeApp;
use crate::local_history::{self, LocalHistory, Snapshot};

#[derive(Default)]
pub struct HistoryState {
    pub open: bool,
    /// The file shown; `None` lists the deleted files instead.
    pub file: Option<PathBuf>,
    pub versions: Vec<Snapshot>,
    pub selected: usize,
    pub deleted: Vec<PathBuf>,
    /// (selected version, diff text) of the version shown.
    diff: Option<(usize, String)>,
}

impl PhorgeApp {
    pub(super) fn history(&self) -> LocalHistory {
        LocalHistory::new(self.store.history_dir())
    }

    /// Keeps a version of `path` with `text`; failures only go to the log.
    pub(super) fn snapshot(&self, path: &Path, text: &str, label: &str) {
        if let Err(e) = self.history().snapshot(path, text, label) {
            log::warn!("local history: {e}");
        }
    }

    /// Keeps the current text of every file in `path` (a file or a folder),
    /// before it is deleted for good.
    pub(super) fn snapshot_tree(&self, path: &Path, label: &str) {
        let mut stack = vec![path.to_path_buf()];
        let mut n = 0;
        while let Some(p) = stack.pop() {
            if p.is_dir() {
                if let Ok(rd) = std::fs::read_dir(&p) {
                    stack.extend(rd.flatten().map(|e| e.path()));
                }
            } else if let Ok(text) = std::fs::read_to_string(&p) {
                self.snapshot(&p, &text, label);
                n += 1;
            }
            if n >= 500 {
                break;
            }
        }
    }

    /// Opens the window on a file's versions.
    pub(super) fn show_history(&mut self, path: PathBuf) {
        let versions = self.history().list(&path);
        self.local_history = HistoryState {
            open: true,
            file: Some(path),
            versions,
            ..Default::default()
        };
    }

    /// Opens the window on the project's deleted files.
    pub(super) fn show_deleted(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return self.notify("Open a project folder first".into());
        };
        self.local_history = HistoryState {
            open: true,
            deleted: self.history().deleted(&root),
            ..Default::default()
        };
    }

    /// The current text of the file: its open tab, else the disk.
    fn current_text(&self, path: &Path) -> Option<String> {
        self.docs
            .iter()
            .find(|d| d.doc.path.as_deref() == Some(path))
            .map(|d| d.doc.text.clone())
            .or_else(|| std::fs::read_to_string(path).ok())
    }

    pub(super) fn history_window(&mut self, ctx: &Context) {
        if !self.local_history.open {
            return;
        }
        let mut open = true;
        let mut restore = None;
        let mut pick_file = None;
        let title = match &self.local_history.file {
            Some(f) => format!(
                "Local History — {}",
                f.file_name().unwrap_or_default().to_string_lossy()
            ),
            None => "Local History — Deleted files".into(),
        };
        // The diff of the selected version is computed once per selection.
        if let Some(file) = self.local_history.file.clone() {
            let s = &self.local_history;
            let stale = s.diff.as_ref().is_none_or(|(i, _)| *i != s.selected);
            if stale && let Some(v) = s.versions.get(s.selected) {
                let old = std::fs::read_to_string(&v.file).unwrap_or_default();
                let cur = self.current_text(&file).unwrap_or_default();
                let text = local_history::unified(&old, &cur, "version", "current");
                self.local_history.diff = Some((s.selected, text));
            }
        }
        let root = self.project.as_ref().map(|p| p.root.clone());
        let state = &mut self.local_history;
        egui::Window::new(title)
            .id("local_history".into())
            .open(&mut open)
            .default_size([820.0, 520.0])
            .show(ctx, |ui| {
                let Some(file) = state.file.clone() else {
                    ui.label(
                        "Files of this project deleted from disk; their last versions are kept.",
                    );
                    ui.add_space(6.0);
                    if state.deleted.is_empty() {
                        ui.weak("No deleted files with a history.");
                    }
                    for p in &state.deleted {
                        let shown = root
                            .as_deref()
                            .and_then(|r| p.strip_prefix(r).ok())
                            .unwrap_or(p);
                        if ui.link(shown.display().to_string()).clicked() {
                            pick_file = Some(p.clone());
                        }
                    }
                    return;
                };
                if state.versions.is_empty() {
                    ui.weak("No versions yet: one is kept each time the file is saved.");
                    return;
                }
                egui::SidePanel::left("history_versions")
                    .resizable(true)
                    .default_width(230.0)
                    .show_inside(ui, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for (i, v) in state.versions.iter().enumerate() {
                                let text = format!(
                                    "{}\n{} · {}",
                                    local_history::ago(v.time_ms),
                                    local_history::format_time(v.time_ms),
                                    v.label
                                );
                                if ui.selectable_label(state.selected == i, text).clicked() {
                                    state.selected = i;
                                }
                            }
                        });
                    });
                ui.horizontal(|ui| {
                    let exists = file.exists();
                    let label = if exists {
                        "Restore this version"
                    } else {
                        "Restore the deleted file"
                    };
                    if ui.button(label).clicked() {
                        restore = state.versions.get(state.selected).cloned();
                    }
                    ui.weak("Red lines are this version, green the current text.");
                });
                ui.separator();
                if let Some((_, diff)) = &state.diff {
                    egui::ScrollArea::both()
                        .id_salt("history_diff")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if diff.is_empty() {
                                ui.weak("Same as the current text.");
                            }
                            for line in diff.lines() {
                                let color = if line.starts_with('+') && !line.starts_with("+++") {
                                    egui::Color32::from_rgb(0x6a, 0xb0, 0x4c)
                                } else if line.starts_with('-') && !line.starts_with("---") {
                                    egui::Color32::from_rgb(0xd0, 0x5c, 0x5c)
                                } else if line.starts_with("@@") {
                                    egui::Color32::from_rgb(0x5c, 0x9c, 0xd0)
                                } else {
                                    ui.visuals().text_color()
                                };
                                ui.label(RichText::new(line).monospace().color(color));
                            }
                        });
                }
            });
        if !open {
            self.local_history.open = false;
        }
        if let Some(p) = pick_file {
            self.show_history(p);
        }
        if let (Some(v), Some(file)) = (restore, self.local_history.file.clone()) {
            self.restore_version(&file, &v);
        }
    }

    /// Puts a version back: into the open tab as one undoable edit, else on
    /// disk (recreating a deleted file). The current text is kept first.
    fn restore_version(&mut self, file: &Path, v: &Snapshot) {
        let Ok(text) = std::fs::read_to_string(&v.file) else {
            return self.notify("That version could not be read".into());
        };
        if let Some(cur) = self.current_text(file) {
            self.snapshot(file, &cur, "before restore");
        }
        if let Some(i) = self
            .docs
            .iter()
            .position(|d| d.doc.path.as_deref() == Some(file))
        {
            self.docs[i].set_text(text);
            self.active = i;
            self.notify(
                "Version restored in the editor (Ctrl+Z undoes it; save to keep it)".into(),
            );
        } else {
            let written = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(file, &text));
            if let Err(e) = written {
                return self.notify(format!("Restore failed: {e}"));
            }
            self.refresh_project();
            self.tree_reveal = Some(file.to_path_buf());
            self.open_file(file);
            self.notify(format!("Restored {}", file.display()));
        }
        self.show_history(file.to_path_buf());
    }
}
