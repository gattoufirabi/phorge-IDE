//! Saved and recent projects, and where a project opens: this window or a
//! new one (asked each time unless the user picks a default).
//!
//! The lists live in `state.toml` and every change is a read-modify-write
//! of that file, so several Phorge windows share them without losing
//! each other's entries.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Context, RichText};

use super::PhorgeApp;

const RECENT_KEY: &str = "recent_projects";
const SAVED_KEY: &str = "saved_projects";
const MAX_RECENT: usize = 15;

#[derive(Default)]
pub(crate) struct ProjectsState {
    pub saved: Vec<PathBuf>,
    pub recent: Vec<PathBuf>,
    /// A project waiting for the "this window / new window" answer.
    pending: Option<PathBuf>,
    remember: bool,
    /// The start screen's project search.
    pub filter: String,
    /// Under test: the folders a new window would have been opened for.
    #[cfg(test)]
    pub spawned: Vec<PathBuf>,
}

/// Where a project opens when another one is already open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Ask,
    Current,
    New,
}

impl Target {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "current" => Self::Current,
            "new" => Self::New,
            _ => Self::Ask,
        }
    }
}

pub(crate) fn read_list(state: &toml::Table, key: &str) -> Vec<PathBuf> {
    state
        .get(key)
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(PathBuf::from))
        .collect()
}

fn write_list(state: &mut toml::Table, key: &str, list: &[PathBuf]) {
    let v = list
        .iter()
        .map(|p| toml::Value::from(p.display().to_string()))
        .collect();
    state.insert(key.into(), toml::Value::Array(v));
}

/// Moves `p` to the front, without duplicates, keeping at most `max`.
pub(crate) fn push_front(list: &mut Vec<PathBuf>, p: &Path, max: usize) {
    list.retain(|x| x != p);
    list.insert(0, p.to_path_buf());
    list.truncate(max);
}

/// The folder name, for display.
pub(crate) fn display_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

impl PhorgeApp {
    /// Loads both lists (folders that no longer exist are hidden, not lost).
    pub(super) fn load_projects(&mut self, state: &toml::Table) {
        self.projects.saved = read_list(state, SAVED_KEY);
        self.projects.recent = read_list(state, RECENT_KEY);
    }

    /// Applies `f` to the on-disk lists (so other windows' changes stay)
    /// and keeps the result.
    fn update_projects(&mut self, f: impl FnOnce(&mut Vec<PathBuf>, &mut Vec<PathBuf>)) {
        let mut state = self.store.load_state();
        let mut saved = read_list(&state, SAVED_KEY);
        let mut recent = read_list(&state, RECENT_KEY);
        f(&mut saved, &mut recent);
        write_list(&mut state, SAVED_KEY, &saved);
        write_list(&mut state, RECENT_KEY, &recent);
        if let Err(e) = self.store.save_state(&state) {
            log::warn!("cannot save the project lists: {e}");
        }
        self.projects.saved = saved;
        self.projects.recent = recent;
    }

    pub(super) fn note_recent_project(&mut self, root: &Path) {
        let root = root.to_path_buf();
        self.update_projects(|_, recent| push_front(recent, &root, MAX_RECENT));
    }

    pub(super) fn is_saved_project(&self, root: &Path) -> bool {
        self.projects.saved.iter().any(|p| p == root)
    }

    pub(super) fn toggle_saved_project(&mut self, root: &Path) {
        let root = root.to_path_buf();
        let saved = self.is_saved_project(&root);
        self.update_projects(|list, _| {
            if saved {
                list.retain(|p| p != &root);
            } else if !list.contains(&root) {
                list.push(root.clone());
            }
        });
        self.notify(if saved {
            format!("Removed {} from saved projects", display_name(&root))
        } else {
            format!("Saved {} for quick access", display_name(&root))
        });
    }

    pub(super) fn forget_recent_project(&mut self, root: &Path) {
        let root = root.to_path_buf();
        self.update_projects(|_, recent| recent.retain(|p| p != &root));
    }

    /// Opens a project from the UI: right away when no other project is
    /// open, else in this window, a new one, or after asking.
    pub(super) fn request_open_project(&mut self, root: PathBuf) {
        let root = std::fs::canonicalize(&root)
            .map(super::strip_unc)
            .unwrap_or(root);
        if !root.is_dir() {
            self.notify(format!("{} no longer exists", root.display()));
            return;
        }
        let current = self.project.as_ref().map(|p| p.root.clone());
        if current.is_none() || current.as_ref() == Some(&root) {
            return self.open_project(root);
        }
        match Target::from_setting(&self.settings.ui.open_project_in) {
            Target::Current => self.open_project(root),
            Target::New => self.open_in_new_window(root),
            Target::Ask => {
                self.projects.pending = Some(root);
                self.projects.remember = false;
            }
        }
    }

    /// Starts another Phorge on `root`.
    fn open_in_new_window(&mut self, root: PathBuf) {
        self.note_recent_project(&root);
        #[cfg(test)]
        {
            self.projects.spawned.push(root);
        }
        #[cfg(not(test))]
        {
            let started = std::env::current_exe()
                .and_then(|exe| std::process::Command::new(exe).arg(&root).spawn());
            if let Err(e) = started {
                self.notify(format!("Could not open a new window: {e}"));
            }
        }
    }

    /// The "this window or new window" question.
    pub(super) fn open_project_prompt(&mut self, ctx: &Context) {
        let Some(root) = self.projects.pending.clone() else {
            return;
        };
        let mut choice = None;
        egui::Modal::new("open_project_where".into()).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(format!("Open {}", display_name(&root)));
            ui.weak(root.display().to_string());
            ui.add_space(6.0);
            ui.label("Open the project in this window or in a new one?");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("This window").strong())
                    .on_hover_text("Closes the current project (unsaved tabs stay open)")
                    .clicked()
                {
                    choice = Some(Target::Current);
                }
                if ui.button("New window").clicked() {
                    choice = Some(Target::New);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    choice = Some(Target::Ask);
                }
            });
            ui.checkbox(&mut self.projects.remember, "Don't ask again")
                .on_hover_text("Change it later in Settings > Appearance > Layout");
        });
        let Some(choice) = choice else { return };
        self.projects.pending = None;
        if choice == Target::Ask {
            return;
        }
        if self.projects.remember {
            self.settings.ui.open_project_in = if choice == Target::New {
                "new"
            } else {
                "current"
            }
            .into();
            self.settings_changed(ctx);
        }
        if choice == Target::New {
            self.open_in_new_window(root);
        } else {
            self.open_project(root);
        }
    }

    /// Saved projects, then recent ones. Returns the folder clicked.
    /// `width`: of the name buttons.
    pub(super) fn project_list_ui(&mut self, ui: &mut egui::Ui, width: f32) -> Option<PathBuf> {
        let current = self.project.as_ref().map(|p| p.root.clone());
        let mut open = None;
        let mut toggle = None;
        let mut forget = None;
        let saved: Vec<PathBuf> = self
            .projects
            .saved
            .iter()
            .filter(|p| p.is_dir())
            .cloned()
            .collect();
        let recent: Vec<PathBuf> = self
            .projects
            .recent
            .iter()
            .filter(|p| p.is_dir() && !saved.contains(p))
            .cloned()
            .collect();
        let mut row = |ui: &mut egui::Ui, p: &PathBuf, is_saved: bool| {
            ui.horizontal(|ui| {
                let star = if is_saved { "★" } else { "☆" };
                if ui
                    .small_button(star)
                    .on_hover_text(if is_saved {
                        "Remove from saved projects"
                    } else {
                        "Save for quick access"
                    })
                    .clicked()
                {
                    toggle = Some(p.clone());
                }
                let mut text = RichText::new(display_name(p));
                if current.as_ref() == Some(p) {
                    text = text.strong();
                }
                if ui
                    .add(egui::Button::new(text).min_size(egui::vec2(width, 0.0)))
                    .on_hover_text(p.display().to_string())
                    .clicked()
                {
                    open = Some(p.clone());
                }
                if !is_saved
                    && ui
                        .small_button("×")
                        .on_hover_text("Remove from recent projects")
                        .clicked()
                {
                    forget = Some(p.clone());
                }
            });
        };
        if !saved.is_empty() {
            ui.label(RichText::new("Saved projects").small().weak());
            for p in &saved {
                row(ui, p, true);
            }
        }
        if !recent.is_empty() {
            if !saved.is_empty() {
                ui.add_space(4.0);
            }
            ui.label(RichText::new("Recent projects").small().weak());
            for p in &recent {
                row(ui, p, false);
            }
        }
        if let Some(p) = toggle {
            self.toggle_saved_project(&p);
        }
        if let Some(p) = forget {
            self.forget_recent_project(&p);
        }
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_round_trip_and_stay_unique() {
        let mut list = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        push_front(&mut list, Path::new("/b"), 15);
        assert_eq!(list, [PathBuf::from("/b"), PathBuf::from("/a")]);
        for i in 0..20 {
            push_front(&mut list, &PathBuf::from(format!("/p{i}")), 3);
        }
        assert_eq!(list.len(), 3);
        assert_eq!(list[0], PathBuf::from("/p19"));

        let mut state = toml::Table::new();
        state.insert("other".into(), 1.into());
        write_list(&mut state, SAVED_KEY, &list);
        assert_eq!(read_list(&state, SAVED_KEY), list);
        assert!(read_list(&state, RECENT_KEY).is_empty());
        assert_eq!(display_name(Path::new("/work/shop")), "shop");
        assert_eq!(Target::from_setting(""), Target::Ask);
        assert_eq!(Target::from_setting("new"), Target::New);
    }
}
