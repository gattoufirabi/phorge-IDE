//! Git panel: status, diffs, staging and commits, through the `git` CLI
//! (the same approach VS Code uses), run on background threads.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use crossbeam_channel::Sender;
use egui::{Color32, RichText, ScrollArea, Ui};

use crate::tasks::{TaskEvent, no_window};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitFile {
    /// Repository-relative path, with `/` separators.
    pub path: String,
    /// Index (staged) and work-tree status letters from `git status`.
    pub index: char,
    pub worktree: char,
}

impl GitFile {
    pub fn staged(&self) -> bool {
        !matches!(self.index, ' ' | '?' | '!')
    }

    pub fn unstaged(&self) -> bool {
        self.worktree != ' '
    }
}

#[derive(Debug, Clone)]
pub enum GitResult {
    Status {
        branch: String,
        files: Vec<GitFile>,
    },
    NotARepo,
    Diff {
        path: String,
        staged: bool,
        text: String,
    },
    /// A command finished (stage, commit…): message, and whether it failed.
    Done {
        message: String,
        failed: bool,
    },
}

#[derive(Default)]
pub struct GitState {
    pub branch: String,
    pub files: Vec<GitFile>,
    pub not_repo: bool,
    pub loaded: bool,
    pub diff: Option<(String, bool, String)>,
    pub message: String,
    pub busy: bool,
    pub status_line: String,
    pub focus_message: bool,
}

/// What the user asked for in the panel this frame.
pub enum GitAction {
    Refresh,
    Diff(String, bool),
    Stage(String),
    Unstage(String),
    StageAll,
    UnstageAll,
    Commit,
    Open(String),
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Parses `git status --porcelain=v1 -z --branch`.
pub fn parse_status(out: &str) -> (String, Vec<GitFile>) {
    let mut branch = String::new();
    let mut files = Vec::new();
    let mut entries = out.split('\0').filter(|e| !e.is_empty());
    while let Some(e) = entries.next() {
        if let Some(b) = e.strip_prefix("## ") {
            branch = b.split("...").next().unwrap_or(b).to_owned();
            continue;
        }
        let mut chars = e.chars();
        let (Some(index), Some(worktree)) = (chars.next(), chars.next()) else {
            continue;
        };
        let path = e.get(3..).unwrap_or_default().to_owned();
        if index == 'R' || index == 'C' {
            entries.next(); // the original path of a rename/copy
        }
        files.push(GitFile {
            path,
            index,
            worktree,
        });
    }
    (branch, files)
}

/// Runs `op` on a background thread, then refreshes the status.
pub fn run(tx: &Sender<TaskEvent>, root: PathBuf, action: GitAction, message: String) {
    let tx = tx.clone();
    thread::spawn(move || {
        let send = |r| {
            let _ = tx.send(TaskEvent::Git(r));
        };
        let done = |res: Result<String, String>, ok: &str| match res {
            Ok(_) => GitResult::Done {
                message: ok.to_owned(),
                failed: false,
            },
            Err(e) => GitResult::Done {
                message: e,
                failed: true,
            },
        };
        match action {
            GitAction::Refresh | GitAction::Open(_) => {}
            GitAction::Diff(path, staged) => {
                let text = if staged {
                    git(&root, &["diff", "--cached", "--", &path])
                } else {
                    match git(&root, &["diff", "--", &path]) {
                        // Untracked files have no diff: show them as added.
                        Ok(t) if t.is_empty() => std::fs::read_to_string(root.join(&path))
                            .map(|c| c.lines().map(|l| format!("+{l}\n")).collect())
                            .map_err(|e| e.to_string()),
                        other => other,
                    }
                };
                send(GitResult::Diff {
                    path,
                    staged,
                    text: text.unwrap_or_else(|e| e),
                });
                return;
            }
            GitAction::Stage(p) => send(done(git(&root, &["add", "--", &p]), "Staged")),
            GitAction::Unstage(p) => send(done(
                git(&root, &["restore", "--staged", "--", &p]),
                "Unstaged",
            )),
            GitAction::StageAll => send(done(git(&root, &["add", "-A"]), "Staged all changes")),
            GitAction::UnstageAll => {
                send(done(git(&root, &["reset", "-q"]), "Unstaged all changes"))
            }
            GitAction::Commit => {
                let res = git(&root, &["commit", "-q", "-m", &message]);
                let ok = res.is_ok();
                send(done(res, "Committed"));
                if !ok {
                    return send_status(&root, &tx);
                }
            }
        }
        send_status(&root, &tx);
    });
}

fn send_status(root: &Path, tx: &Sender<TaskEvent>) {
    let r = match git(
        root,
        &["status", "--porcelain=v1", "-z", "--branch", "-uall"],
    ) {
        Ok(out) => {
            let (branch, files) = parse_status(&out);
            GitResult::Status { branch, files }
        }
        Err(_) => GitResult::NotARepo,
    };
    let _ = tx.send(TaskEvent::Git(r));
}

impl GitState {
    pub fn apply(&mut self, r: GitResult) {
        match r {
            GitResult::Status { branch, files } => {
                self.branch = branch;
                self.files = files;
                self.not_repo = false;
                self.loaded = true;
                self.busy = false;
                // Drop a diff whose file is no longer changed.
                if let Some((p, ..)) = &self.diff
                    && !self.files.iter().any(|f| &f.path == p)
                {
                    self.diff = None;
                }
            }
            GitResult::NotARepo => {
                self.not_repo = true;
                self.loaded = true;
                self.busy = false;
            }
            GitResult::Diff { path, staged, text } => self.diff = Some((path, staged, text)),
            GitResult::Done { message, failed } => {
                if !failed && message == "Committed" {
                    self.message.clear();
                }
                self.status_line = if failed {
                    format!("✗ {message}")
                } else {
                    message
                };
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) -> Option<GitAction> {
        let mut action = None;
        if self.not_repo {
            ui.weak("The project folder is not a Git repository.");
            return None;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("⎇ {}", self.branch)).strong());
            if ui.button("⟳ Refresh").clicked() {
                action = Some(GitAction::Refresh);
            }
            if self.busy {
                ui.spinner();
            }
            ui.weak(&self.status_line);
        });
        ui.separator();
        let staged: Vec<GitFile> = self.files.iter().filter(|f| f.staged()).cloned().collect();
        let unstaged: Vec<GitFile> = self
            .files
            .iter()
            .filter(|f| f.unstaged())
            .cloned()
            .collect();
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            let r = ui.add(
                egui::TextEdit::multiline(&mut self.message)
                    .hint_text("Commit message")
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(&mut self.focus_message) {
                r.request_focus();
            }
            ui.horizontal(|ui| {
                let can = !staged.is_empty() && !self.message.trim().is_empty();
                if ui
                    .add_enabled(
                        can,
                        egui::Button::new(format!("Commit {} file(s)", staged.len())),
                    )
                    .clicked()
                {
                    action = Some(GitAction::Commit);
                }
                if ui.small_button("Stage all").clicked() {
                    action = Some(GitAction::StageAll);
                }
                if ui.small_button("Unstage all").clicked() {
                    action = Some(GitAction::UnstageAll);
                }
            });
            ScrollArea::vertical()
                .id_salt("git-files")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (title, list, is_staged) in
                        [("Staged", &staged, true), ("Changes", &unstaged, false)]
                    {
                        ui.label(RichText::new(format!("{title} ({})", list.len())).strong());
                        for f in list {
                            ui.horizontal(|ui| {
                                let (btn, tip) = if is_staged {
                                    ("−", "Unstage")
                                } else {
                                    ("+", "Stage")
                                };
                                if ui.small_button(btn).on_hover_text(tip).clicked() {
                                    action = Some(if is_staged {
                                        GitAction::Unstage(f.path.clone())
                                    } else {
                                        GitAction::Stage(f.path.clone())
                                    });
                                }
                                let letter = if is_staged { f.index } else { f.worktree };
                                let color = match letter {
                                    'A' | '?' => Color32::from_rgb(0x6a, 0xb0, 0x4c),
                                    'D' => Color32::from_rgb(0xd0, 0x5c, 0x5c),
                                    _ => Color32::from_rgb(0x5c, 0x9c, 0xd0),
                                };
                                ui.label(
                                    RichText::new(letter.to_string()).monospace().color(color),
                                );
                                let selected = self
                                    .diff
                                    .as_ref()
                                    .is_some_and(|(p, s, _)| p == &f.path && *s == is_staged);
                                let r = ui.selectable_label(selected, &f.path);
                                if r.clicked() {
                                    action = Some(GitAction::Diff(f.path.clone(), is_staged));
                                }
                                if r.double_clicked() {
                                    action = Some(GitAction::Open(f.path.clone()));
                                }
                            });
                        }
                        ui.add_space(6.0);
                    }
                });

            let ui = &mut cols[1];
            match &self.diff {
                None => {
                    ui.weak("Select a file to see its diff.");
                }
                Some((path, staged, text)) => {
                    ui.label(
                        RichText::new(format!("{path}{}", if *staged { "  (staged)" } else { "" }))
                            .strong(),
                    );
                    ScrollArea::both()
                        .id_salt("git-diff")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for line in text.lines() {
                                let color = if line.starts_with('+') && !line.starts_with("+++") {
                                    Color32::from_rgb(0x6a, 0xb0, 0x4c)
                                } else if line.starts_with('-') && !line.starts_with("---") {
                                    Color32::from_rgb(0xd0, 0x5c, 0x5c)
                                } else if line.starts_with("@@") {
                                    Color32::from_rgb(0x5c, 0x9c, 0xd0)
                                } else {
                                    ui.visuals().text_color()
                                };
                                ui.label(RichText::new(line).monospace().color(color));
                            }
                        });
                }
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_status() {
        let out = "## main...origin/main [ahead 1]\0M  src/a.php\0 M b.php\0R  new.php\0old.php\0?? c.php\0";
        let (branch, files) = parse_status(out);
        assert_eq!(branch, "main");
        assert_eq!(files.len(), 4);
        assert!(files[0].staged() && !files[0].unstaged());
        assert!(!files[1].staged() && files[1].unstaged());
        assert_eq!(files[2].path, "new.php");
        assert!(files[3].unstaged() && !files[3].staged());
    }
}
