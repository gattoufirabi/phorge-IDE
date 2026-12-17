//! Git integration through the `git` CLI (the same approach VS Code uses),
//! run on background threads: status, diffs, staging, commits, branches,
//! pull/push, history, blame, and the base text behind gutter change marks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use crossbeam_channel::Sender;
use egui::{Color32, RichText, ScrollArea, Ui};

use crate::editor::LineChange;
use crate::tasks::{TaskEvent, no_window};

const GREEN: Color32 = Color32::from_rgb(0x6a, 0xb0, 0x4c);
const RED: Color32 = Color32::from_rgb(0xd0, 0x5c, 0x5c);
const BLUE: Color32 = Color32::from_rgb(0x5c, 0x9c, 0xd0);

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

    /// Unmerged: a merge or rebase left conflicts in this file.
    pub fn conflicted(&self) -> bool {
        self.index == 'U'
            || self.worktree == 'U'
            || matches!((self.index, self.worktree), ('A', 'A') | ('D', 'D'))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub when: String,
    pub subject: String,
}

#[derive(Debug, Clone)]
pub enum GitResult {
    Status {
        top: PathBuf,
        branch: String,
        files: Vec<GitFile>,
    },
    NotARepo,
    Diff {
        path: String,
        staged: bool,
        text: String,
    },
    Branches(Vec<String>),
    Log(Vec<Commit>),
    Show {
        hash: String,
        text: String,
    },
    Compared {
        title: String,
        text: String,
    },
    /// The committed text of a file (`None`: untracked or not in a repo).
    Base {
        path: PathBuf,
        text: Option<String>,
    },
    /// One label per line of the file.
    Blame {
        path: PathBuf,
        lines: Vec<String>,
    },
    /// A command finished (stage, commit…): message, and whether it failed.
    Done {
        message: String,
        failed: bool,
    },
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum GitView {
    #[default]
    Changes,
    Log,
    /// The current file against a branch or revision, or its history.
    Compare,
}

#[derive(Default)]
pub struct GitState {
    pub top: Option<PathBuf>,
    pub branch: String,
    pub branches: Vec<String>,
    pub files: Vec<GitFile>,
    pub not_repo: bool,
    pub loaded: bool,
    pub diff: Option<(String, bool, String)>,
    pub message: String,
    pub busy: bool,
    pub status_line: String,
    pub focus_message: bool,
    pub view: GitView,
    pub log: Vec<Commit>,
    pub shown: Option<(String, String)>,
    pub new_branch: String,
    /// Diff layout, and a hunk waiting for "confirm revert".
    pub side_by_side: bool,
    pub confirm_revert: Option<usize>,
    /// Re-request the shown diff (after a hunk was applied).
    pub refresh_diff: bool,
    /// Committed text per file, for gutter marks.
    pub bases: HashMap<PathBuf, Option<String>>,
    /// Blame labels per file, with the document version they belong to.
    pub blame: HashMap<PathBuf, Vec<String>>,
    /// Requests in flight (so a frame does not ask twice).
    pub requested: std::collections::HashSet<String>,
    /// File compared (Compare view), the revision, and the result.
    pub compare_path: Option<PathBuf>,
    pub compare_rev: String,
    pub compared: Option<(String, String)>,
}

/// What the user asked for in the panel this frame.
pub enum GitAction {
    Refresh,
    Diff(String, bool),
    Stage(String),
    Unstage(String),
    /// Stages every change to tracked files (`git add -u`).
    StageAll,
    /// Adds every unversioned file too (`git add -A`).
    AddUnversioned,
    UnstageAll,
    Commit,
    Open(String),
    Branches,
    Checkout(String),
    CreateBranch(String),
    Pull,
    Push,
    Fetch,
    Log,
    Show(String),
    /// Applies a one-hunk patch: to the index (`cached`) or the work tree,
    /// reversed to unstage or discard.
    ApplyHunk {
        patch: String,
        cached: bool,
        reverse: bool,
        done: &'static str,
    },
    Base(PathBuf),
    Blame(PathBuf),
    /// `git diff <rev> -- file`: the file's changes since a branch/revision.
    Compare {
        path: PathBuf,
        rev: String,
    },
    /// `git log --follow -p -- file`.
    History(PathBuf),
}

/// Runs git with `input` on stdin.
fn git_input(cwd: &Path, args: &[&str], input: &str) -> Result<String, String> {
    use std::io::Write;
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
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

/// Parses `git log --pretty=format:%h%x1f%an%x1f%ar%x1f%s`.
pub fn parse_log(out: &str) -> Vec<Commit> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.split('\x1f');
            Some(Commit {
                hash: f.next()?.to_owned(),
                author: f.next()?.to_owned(),
                when: f.next()?.to_owned(),
                subject: f.next().unwrap_or("").to_owned(),
            })
        })
        .collect()
}

/// Parses `git blame --line-porcelain` into one label per line.
pub fn parse_blame(out: &str) -> Vec<String> {
    let mut labels = Vec::new();
    let (mut hash, mut author, mut time) = (String::new(), String::new(), 0i64);
    for line in out.lines() {
        if line.starts_with('\t') {
            let label = if hash.starts_with("0000000") {
                "Not committed yet".to_owned()
            } else {
                let name: String = author.chars().take(14).collect();
                format!("{} {name:<14} {}", &hash[..7.min(hash.len())], date(time))
            };
            labels.push(label);
        } else if let Some(a) = line.strip_prefix("author ") {
            author = a.to_owned();
        } else if let Some(t) = line.strip_prefix("author-time ") {
            time = t.parse().unwrap_or(0);
        } else if line.len() >= 40 && line.as_bytes()[..40].iter().all(u8::is_ascii_hexdigit) {
            hash = line[..40].to_owned();
        }
    }
    labels
}

/// `YYYY-MM-DD` of a Unix timestamp (UTC).
fn date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Line changes of `current` against `base`, keyed by 1-based line.
pub fn line_changes(base: &str, current: &str) -> HashMap<usize, LineChange> {
    use similar::{DiffOp, TextDiff};
    let diff = TextDiff::from_lines(base, current);
    let mut out = HashMap::new();
    for op in diff.ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                for l in new_index..new_index + new_len {
                    out.insert(l + 1, LineChange::Added);
                }
            }
            DiffOp::Replace {
                new_index, new_len, ..
            } => {
                for l in new_index..new_index + new_len {
                    out.insert(l + 1, LineChange::Modified);
                }
            }
            DiffOp::Delete { new_index, .. } => {
                out.entry(new_index.max(1)).or_insert(LineChange::Deleted);
            }
        }
    }
    out
}

/// Runs `action` on a background thread; most actions refresh the status.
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
        // Paths from `git status` are relative to the repository top.
        let top = git(&root, &["rev-parse", "--show-toplevel"])
            .map(|t| PathBuf::from(t.trim()))
            .unwrap_or_else(|_| root.clone());
        match action {
            GitAction::Refresh | GitAction::Open(_) => {}
            GitAction::Diff(path, staged) => {
                let text = if staged {
                    git(&top, &["diff", "--cached", "--", &path])
                } else {
                    match git(&top, &["diff", "--", &path]) {
                        // Untracked files have no diff: show them as added.
                        Ok(t) if t.is_empty() => std::fs::read_to_string(top.join(&path))
                            .map(|c| c.lines().map(|l| format!("+{l}\n")).collect())
                            .map_err(|e| e.to_string()),
                        other => other,
                    }
                };
                return send(GitResult::Diff {
                    path,
                    staged,
                    text: text.unwrap_or_else(|e| e),
                });
            }
            GitAction::Stage(p) => send(done(git(&top, &["add", "--", &p]), "Staged")),
            GitAction::Unstage(p) => send(done(
                git(&top, &["restore", "--staged", "--", &p]),
                "Unstaged",
            )),
            GitAction::StageAll => send(done(git(&top, &["add", "-u"]), "Staged all changes")),
            GitAction::AddUnversioned => send(done(
                git(&top, &["add", "-A"]),
                "Added all unversioned files",
            )),
            GitAction::UnstageAll => {
                send(done(git(&top, &["reset", "-q"]), "Unstaged all changes"))
            }
            GitAction::Commit => send(done(
                git(&top, &["commit", "-q", "-m", &message]),
                "Committed",
            )),
            GitAction::Branches => {
                let out = git(&top, &["branch", "--format=%(refname:short)"]).unwrap_or_default();
                return send(GitResult::Branches(
                    out.lines().map(str::to_owned).collect(),
                ));
            }
            GitAction::Checkout(b) => send(done(
                git(&top, &["switch", &b]),
                &format!("Switched to {b}"),
            )),
            GitAction::CreateBranch(b) => {
                send(done(
                    git(&top, &["switch", "-c", &b]),
                    &format!("Created and switched to {b}"),
                ));
            }
            GitAction::Pull => send(done(git(&top, &["pull", "--ff-only"]), "Pulled")),
            GitAction::Fetch => send(done(git(&top, &["fetch", "--all", "--prune"]), "Fetched")),
            GitAction::Push => {
                // First push of a branch: set its upstream.
                let res = git(&top, &["push"]).or_else(|e| {
                    if e.contains("no upstream") || e.contains("--set-upstream") {
                        git(&top, &["push", "-u", "origin", "HEAD"])
                    } else {
                        Err(e)
                    }
                });
                send(done(res, "Pushed"));
            }
            GitAction::Log => {
                let out = git(
                    &root,
                    &["log", "-n", "300", "--pretty=format:%h%x1f%an%x1f%ar%x1f%s"],
                );
                return send(GitResult::Log(parse_log(&out.unwrap_or_default())));
            }
            GitAction::ApplyHunk {
                patch,
                cached,
                reverse,
                done: ok,
            } => {
                let mut args = vec!["apply", "--whitespace=nowarn"];
                if cached {
                    args.push("--cached");
                }
                if reverse {
                    args.push("-R");
                }
                args.push("-");
                send(done(git_input(&top, &args, &patch), ok));
            }
            GitAction::Show(hash) => {
                let text = git(
                    &top,
                    &["show", "--stat", "--patch", "--format=fuller", &hash],
                )
                .unwrap_or_else(|e| e);
                return send(GitResult::Show { hash, text });
            }
            GitAction::Compare { path, rev } => {
                let rel = rel_path(&top, &path);
                let text = match git(&top, &["diff", &rev, "--", &rel]) {
                    Ok(t) if t.trim().is_empty() => Ok(format!("No changes since {rev}.")),
                    other => other,
                }
                .unwrap_or_else(|e| e);
                return send(GitResult::Compared {
                    title: format!("{rel}  ↔  {rev}"),
                    text,
                });
            }
            GitAction::History(path) => {
                let rel = rel_path(&top, &path);
                let text = git(
                    &top,
                    &[
                        "log",
                        "--follow",
                        "-p",
                        "-n",
                        "50",
                        "--format=commit %h  %an  %ar%n    %s",
                        "--",
                        &rel,
                    ],
                )
                .unwrap_or_else(|e| e);
                return send(GitResult::Compared {
                    title: format!("History of {rel}"),
                    text,
                });
            }
            GitAction::Base(path) => {
                let (dir, name) = (
                    path.parent().unwrap_or(&root),
                    path.file_name().unwrap_or_default(),
                );
                let spec = format!("HEAD:./{}", name.to_string_lossy());
                let text = git(dir, &["show", &spec])
                    .ok()
                    .map(|t| t.replace("\r\n", "\n"));
                return send(GitResult::Base { path, text });
            }
            GitAction::Blame(path) => {
                let (dir, name) = (
                    path.parent().unwrap_or(&root),
                    path.file_name().unwrap_or_default(),
                );
                let name = name.to_string_lossy().into_owned();
                return match git(dir, &["blame", "--line-porcelain", "--", &name]) {
                    Ok(out) => send(GitResult::Blame {
                        path,
                        lines: parse_blame(&out),
                    }),
                    Err(e) => send(GitResult::Done {
                        message: e,
                        failed: true,
                    }),
                };
            }
        }
        send_status(&root, &top, &tx);
    });
}

fn send_status(root: &Path, top: &Path, tx: &Sender<TaskEvent>) {
    let r = match git(
        root,
        &["status", "--porcelain=v1", "-z", "--branch", "-uall"],
    ) {
        Ok(out) => {
            let (branch, files) = parse_status(&out);
            GitResult::Status {
                top: top.to_path_buf(),
                branch,
                files,
            }
        }
        Err(_) => GitResult::NotARepo,
    };
    let _ = tx.send(TaskEvent::Git(r));
}

impl GitState {
    pub fn apply(&mut self, r: GitResult) {
        match r {
            GitResult::Status { top, branch, files } => {
                self.top = Some(top);
                self.branch = branch;
                self.files = files;
                self.not_repo = false;
                self.loaded = true;
                self.busy = false;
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
            GitResult::Branches(b) => {
                self.requested.remove("branches");
                self.branches = b;
            }
            GitResult::Log(l) => {
                self.requested.remove("log");
                self.log = l;
            }
            GitResult::Show { hash, text } => self.shown = Some((hash, text)),
            GitResult::Compared { title, text } => self.compared = Some((title, text)),
            GitResult::Base { path, text } => {
                self.bases.insert(path, text);
            }
            GitResult::Blame { path, lines } => {
                self.blame.insert(path, lines);
            }
            GitResult::Done { message, failed } => {
                self.busy = false;
                self.confirm_revert = None;
                self.refresh_diff = self.diff.is_some();
                if !failed {
                    if message == "Committed" {
                        self.message.clear();
                    }
                    // HEAD may have moved: refetch bases and history.
                    self.bases.clear();
                    self.log.clear();
                    self.branches.clear();
                    self.requested.clear();
                }
                self.status_line = if failed {
                    format!("✖ {message}")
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
            let current = self.branch.clone();
            egui::ComboBox::from_id_salt("git-branch")
                .selected_text(format!("🔀 {current}"))
                .show_ui(ui, |ui| {
                    if self.branches.is_empty() && self.requested.insert("branches".into()) {
                        action = Some(GitAction::Branches);
                    }
                    for b in &self.branches {
                        if ui.selectable_label(*b == current, b).clicked() && *b != current {
                            action = Some(GitAction::Checkout(b.clone()));
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_branch)
                                .hint_text("new branch")
                                .desired_width(120.0),
                        );
                        let name = self.new_branch.trim().to_owned();
                        if ui
                            .add_enabled(!name.is_empty(), egui::Button::new("Create"))
                            .clicked()
                        {
                            action = Some(GitAction::CreateBranch(name));
                            self.new_branch.clear();
                        }
                    });
                });
            for (label, a) in [("⬇ Pull", 0), ("⬆ Push", 1), ("Fetch", 2), ("⟳", 3)] {
                if ui
                    .add_enabled(!self.busy, egui::Button::new(label))
                    .clicked()
                {
                    action = Some(match a {
                        0 => GitAction::Pull,
                        1 => GitAction::Push,
                        2 => GitAction::Fetch,
                        _ => GitAction::Refresh,
                    });
                }
            }
            ui.separator();
            ui.selectable_value(&mut self.view, GitView::Changes, "Changes");
            ui.selectable_value(&mut self.view, GitView::Log, "Log");
            if self.compare_path.is_some() {
                ui.selectable_value(&mut self.view, GitView::Compare, "Compare");
            }
            if self.view == GitView::Log
                && self.log.is_empty()
                && action.is_none()
                && self.requested.insert("log".into())
            {
                action = Some(GitAction::Log);
            }
            if self.busy {
                ui.spinner();
            }
            ui.weak(&self.status_line);
        });
        ui.separator();
        if std::mem::take(&mut self.refresh_diff)
            && action.is_none()
            && let Some((path, staged, _)) = &self.diff
        {
            action = Some(GitAction::Diff(path.clone(), *staged));
        }
        match self.view {
            GitView::Changes => self.changes_ui(ui, &mut action),
            GitView::Log => self.log_ui(ui, &mut action),
            GitView::Compare => self.compare_ui(ui, &mut action),
        }
        action
    }

    fn compare_ui(&mut self, ui: &mut Ui, action: &mut Option<GitAction>) {
        let Some(path) = self.compare_path.clone() else {
            return;
        };
        ui.horizontal(|ui| {
            ui.label("Compare with");
            let shown = if self.compare_rev.is_empty() {
                "choose…".to_owned()
            } else {
                self.compare_rev.clone()
            };
            egui::ComboBox::from_id_salt("git-compare-rev")
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    if self.branches.is_empty() && self.requested.insert("branches".into()) {
                        *action = Some(GitAction::Branches);
                    }
                    let fixed = ["HEAD", "HEAD~1", "HEAD~5"].map(str::to_owned);
                    for rev in fixed.iter().chain(self.branches.iter()) {
                        if ui.selectable_label(*rev == self.compare_rev, rev).clicked() {
                            self.compare_rev = rev.clone();
                            *action = Some(GitAction::Compare {
                                path: path.clone(),
                                rev: rev.clone(),
                            });
                        }
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.compare_rev)
                    .hint_text("or a commit / tag")
                    .desired_width(140.0),
            );
            if ui.button("Compare").clicked() && !self.compare_rev.trim().is_empty() {
                *action = Some(GitAction::Compare {
                    path: path.clone(),
                    rev: self.compare_rev.trim().to_owned(),
                });
            }
            if ui.button("History").clicked() {
                *action = Some(GitAction::History(path.clone()));
            }
            ui.checkbox(&mut self.side_by_side, "Side by side");
        });
        ui.separator();
        match &self.compared {
            None => {
                ui.weak("Pick a branch, revision or History.");
            }
            Some((title, text)) => {
                ui.label(RichText::new(title).strong());
                let d = crate::diff::FileDiff::parse(text);
                if d.has_patch_header() && !text.starts_with("commit ") {
                    read_only_hunks(ui, &d, self.side_by_side);
                } else {
                    diff_view(ui, text, "git-compare");
                }
            }
        }
    }

    fn log_ui(&mut self, ui: &mut Ui, action: &mut Option<GitAction>) {
        ui.columns(2, |cols| {
            ScrollArea::vertical()
                .id_salt("git-log")
                .auto_shrink([false, false])
                .show(&mut cols[0], |ui| {
                    for c in &self.log {
                        let selected = self.shown.as_ref().is_some_and(|(h, _)| *h == c.hash);
                        let r = ui.selectable_label(selected, RichText::new(&c.subject));
                        let r = r.on_hover_text(format!("{} · {} · {}", c.hash, c.author, c.when));
                        if r.clicked() {
                            *action = Some(GitAction::Show(c.hash.clone()));
                        }
                        ui.weak(format!("{}  {} · {}", c.hash, c.author, c.when));
                    }
                });
            match &self.shown {
                Some((_, text)) => diff_view(&mut cols[1], text, "git-show"),
                None => {
                    cols[1].weak("Select a commit.");
                }
            }
        });
    }

    fn changes_ui(&mut self, ui: &mut Ui, action: &mut Option<GitAction>) {
        let conflicted: Vec<GitFile> = self
            .files
            .iter()
            .filter(|f| f.conflicted())
            .cloned()
            .collect();
        let staged: Vec<GitFile> = self
            .files
            .iter()
            .filter(|f| f.staged() && !f.conflicted())
            .cloned()
            .collect();
        let unstaged: Vec<GitFile> = self
            .files
            .iter()
            .filter(|f| f.unstaged() && !f.conflicted() && f.index != '?')
            .cloned()
            .collect();
        // Untracked files, PhpStorm's "Unversioned Files": kept apart and
        // grouped by folder so a big untracked folder doesn't flood the list.
        let unversioned: Vec<GitFile> = self
            .files
            .iter()
            .filter(|f| f.index == '?')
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
                    *action = Some(GitAction::Commit);
                }
                if ui
                    .small_button("Stage all")
                    .on_hover_text("Stage all changes to tracked files")
                    .clicked()
                {
                    *action = Some(GitAction::StageAll);
                }
                if ui.small_button("Unstage all").clicked() {
                    *action = Some(GitAction::UnstageAll);
                }
            });
            ScrollArea::vertical()
                .id_salt("git-files")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !conflicted.is_empty() {
                        ui.label(
                            RichText::new(format!("Conflicts ({})", conflicted.len()))
                                .strong()
                                .color(RED),
                        );
                        for f in &conflicted {
                            ui.horizontal(|ui| {
                                if ui
                                    .small_button("✔")
                                    .on_hover_text("Mark resolved (stage)")
                                    .clicked()
                                {
                                    *action = Some(GitAction::Stage(f.path.clone()));
                                }
                                ui.label(
                                    RichText::new(format!("{}{}", f.index, f.worktree))
                                        .monospace()
                                        .color(RED),
                                );
                                if ui
                                    .selectable_label(false, &f.path)
                                    .on_hover_text("Open to resolve")
                                    .clicked()
                                {
                                    *action = Some(GitAction::Open(f.path.clone()));
                                }
                            });
                        }
                        ui.add_space(6.0);
                    }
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
                                    *action = Some(if is_staged {
                                        GitAction::Unstage(f.path.clone())
                                    } else {
                                        GitAction::Stage(f.path.clone())
                                    });
                                }
                                let letter = if is_staged { f.index } else { f.worktree };
                                let color = match letter {
                                    'A' | '?' => GREEN,
                                    'D' => RED,
                                    _ => BLUE,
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
                                    *action = Some(GitAction::Diff(f.path.clone(), is_staged));
                                }
                                if r.double_clicked() {
                                    *action = Some(GitAction::Open(f.path.clone()));
                                }
                            });
                        }
                        ui.add_space(6.0);
                    }
                    if !unversioned.is_empty() {
                        unversioned_section(
                            ui,
                            &unversioned,
                            self.diff.as_ref().map(|(p, ..)| p.as_str()),
                            action,
                        );
                    }
                });
            let ui = &mut cols[1];
            match &self.diff {
                None => {
                    ui.weak("Select a file to see its diff.");
                }
                Some((path, staged, text)) => {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{path}{}",
                                if *staged { "  (staged)" } else { "" }
                            ))
                            .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.selectable_value(&mut self.side_by_side, true, "Side by side");
                            ui.selectable_value(&mut self.side_by_side, false, "Unified");
                        });
                    });
                    hunk_view(
                        ui,
                        text,
                        *staged,
                        self.side_by_side,
                        &mut self.confirm_revert,
                        action,
                    );
                }
            }
        });
    }
}

/// Untracked files, collapsed by default and grouped by folder; a folder's
/// `+` adds everything in it.
fn unversioned_section(
    ui: &mut Ui,
    files: &[GitFile],
    selected: Option<&str>,
    action: &mut Option<GitAction>,
) {
    let mut groups: std::collections::BTreeMap<&str, Vec<&GitFile>> =
        std::collections::BTreeMap::new();
    for f in files {
        let dir = f.path.rsplit_once('/').map_or("", |(d, _)| d);
        groups.entry(dir).or_default().push(f);
    }
    let header = egui::CollapsingHeader::new(
        RichText::new(format!("Unversioned Files ({})", files.len())).strong(),
    )
    .id_salt("git-unversioned")
    .default_open(false)
    .show(ui, |ui| {
        for (dir, list) in &groups {
            let file_row = |ui: &mut Ui, f: &GitFile, action: &mut Option<GitAction>| {
                ui.horizontal(|ui| {
                    if ui.small_button("+").on_hover_text("Add to Git").clicked() {
                        *action = Some(GitAction::Stage(f.path.clone()));
                    }
                    ui.label(RichText::new("?").monospace().color(GREEN));
                    let name = f.path.rsplit_once('/').map_or(f.path.as_str(), |(_, n)| n);
                    let r = ui
                        .selectable_label(selected == Some(f.path.as_str()), name)
                        .on_hover_text(&f.path);
                    if r.clicked() {
                        *action = Some(GitAction::Diff(f.path.clone(), false));
                    }
                    if r.double_clicked() {
                        *action = Some(GitAction::Open(f.path.clone()));
                    }
                });
            };
            if dir.is_empty() {
                for f in list {
                    file_row(ui, f, action);
                }
                continue;
            }
            ui.horizontal(|ui| {
                if ui
                    .small_button("+")
                    .on_hover_text(format!("Add everything in {dir}/"))
                    .clicked()
                {
                    *action = Some(GitAction::Stage(format!("{dir}/")));
                }
                egui::CollapsingHeader::new(format!("{dir}/  ({})", list.len()))
                    .id_salt(("git-unversioned-dir", *dir))
                    .default_open(false)
                    .show(ui, |ui| {
                        for f in list {
                            file_row(ui, f, action);
                        }
                    });
            });
        }
    });
    header.header_response.on_hover_text(
        "Files Git does not track yet. To hide them for good, add them to .gitignore.",
    );
    ui.horizontal(|ui| {
        if ui
            .small_button("Add all unversioned")
            .on_hover_text("git add -A")
            .clicked()
        {
            *action = Some(GitAction::AddUnversioned);
        }
    });
}

/// The diff of one file, hunk by hunk, with stage / unstage / revert buttons.
fn hunk_view(
    ui: &mut Ui,
    text: &str,
    staged: bool,
    side_by_side: bool,
    confirm: &mut Option<usize>,
    action: &mut Option<GitAction>,
) {
    let d = crate::diff::FileDiff::parse(text);
    if !d.has_patch_header() {
        // Untracked file (or an error message): show it as is.
        return diff_view(ui, text, "git-diff");
    }
    let mono = |s: &str, c: Color32| RichText::new(s).monospace().color(c);
    ScrollArea::both()
        .id_salt("git-hunks")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (i, h) in d.hunks.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(mono(&h.header, BLUE));
                    let patch = || d.hunk_patch(i).unwrap_or_default();
                    if staged {
                        if ui.small_button("Unstage hunk").clicked() {
                            *action = Some(GitAction::ApplyHunk {
                                patch: patch(),
                                cached: true,
                                reverse: true,
                                done: "Hunk unstaged",
                            });
                        }
                    } else {
                        if ui.small_button("Stage hunk").clicked() {
                            *action = Some(GitAction::ApplyHunk {
                                patch: patch(),
                                cached: true,
                                reverse: false,
                                done: "Hunk staged",
                            });
                        }
                        if *confirm == Some(i) {
                            if ui
                                .small_button(RichText::new("Confirm revert").color(RED))
                                .on_hover_text("Discards these changes from the file")
                                .clicked()
                            {
                                *action = Some(GitAction::ApplyHunk {
                                    patch: patch(),
                                    cached: false,
                                    reverse: true,
                                    done: "Hunk reverted",
                                });
                            }
                            if ui.small_button("Cancel").clicked() {
                                *confirm = None;
                            }
                        } else if ui
                            .small_button("Revert hunk")
                            .on_hover_text("Discard these changes")
                            .clicked()
                        {
                            *confirm = Some(i);
                        }
                    }
                });
                if side_by_side {
                    sbs_grid(ui, h, ("sbs", i));
                } else {
                    for line in &h.lines {
                        let c = match line.as_bytes().first() {
                            Some(b'+') => GREEN,
                            Some(b'-') => RED,
                            _ => ui.visuals().text_color(),
                        };
                        ui.label(mono(line, c));
                    }
                }
                ui.add_space(8.0);
            }
        });
}

/// A hunk as two columns; in replaced lines the changed words are marked.
fn sbs_grid(ui: &mut Ui, h: &crate::diff::Hunk, id: impl std::hash::Hash) {
    use crate::diff::Side;
    let weak = ui.visuals().weak_text_color();
    let text_color = ui.visuals().text_color();
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    egui::Grid::new(id)
        .num_columns(4)
        .spacing([6.0, 0.0])
        .show(ui, |ui| {
            for row in crate::diff::side_by_side(h) {
                let words = match (&row.left, &row.right, row.left_kind, row.right_kind) {
                    (Some((_, l)), Some((_, r)), Side::Removed, Side::Added) => {
                        Some(crate::diff::word_changes(l, r))
                    }
                    _ => None,
                };
                for (n, (cell, kind)) in [(&row.left, row.left_kind), (&row.right, row.right_kind)]
                    .into_iter()
                    .enumerate()
                {
                    let (fg, base) = match kind {
                        Side::Removed => (RED, RED),
                        Side::Added => (GREEN, GREEN),
                        _ => (text_color, Color32::TRANSPARENT),
                    };
                    let Some((line_no, t)) = cell else {
                        ui.label("");
                        ui.label("");
                        continue;
                    };
                    ui.label(RichText::new(line_no.to_string()).monospace().color(weak));
                    let marks = words.as_ref().map(|(d, i)| if n == 0 { d } else { i });
                    let mut job = egui::text::LayoutJob::default();
                    let fmt = |strong: bool| egui::TextFormat {
                        font_id: font.clone(),
                        color: fg,
                        background: if base == Color32::TRANSPARENT {
                            base
                        } else {
                            base.gamma_multiply(if strong { 0.5 } else { 0.18 })
                        },
                        ..Default::default()
                    };
                    let mut at = 0;
                    for r in marks.into_iter().flatten() {
                        job.append(&t[at..r.start], 0.0, fmt(false));
                        job.append(&t[r.clone()], 0.0, fmt(true));
                        at = r.end;
                    }
                    job.append(&t[at..], 0.0, fmt(false));
                    ui.label(job);
                }
                ui.end_row();
            }
        });
}

/// Hunks without stage/revert buttons (comparisons with other revisions).
fn read_only_hunks(ui: &mut Ui, d: &crate::diff::FileDiff, side_by_side: bool) {
    ScrollArea::both()
        .id_salt("git-compare-hunks")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (i, h) in d.hunks.iter().enumerate() {
                ui.label(RichText::new(&h.header).monospace().color(BLUE));
                if side_by_side {
                    sbs_grid(ui, h, ("cmp", i));
                } else {
                    for line in &h.lines {
                        let c = match line.as_bytes().first() {
                            Some(b'+') => GREEN,
                            Some(b'-') => RED,
                            _ => ui.visuals().text_color(),
                        };
                        ui.label(RichText::new(line).monospace().color(c));
                    }
                }
                ui.add_space(8.0);
            }
        });
}

/// A path relative to the repository top, with `/` separators.
fn rel_path(top: &Path, path: &Path) -> String {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (top, path) = (canon(top), canon(path));
    path.strip_prefix(&top)
        .unwrap_or(&path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn diff_view(ui: &mut Ui, text: &str, salt: &str) {
    ScrollArea::both()
        .id_salt(salt)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for line in text.lines() {
                let color = if line.starts_with('+') && !line.starts_with("+++") {
                    GREEN
                } else if line.starts_with('-') && !line.starts_with("---") {
                    RED
                } else if line.starts_with("@@") {
                    BLUE
                } else {
                    ui.visuals().text_color()
                };
                ui.label(RichText::new(line).monospace().color(color));
            }
        });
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

    /// Runs the real `git` on a temporary repository with a subfolder project.
    #[test]
    fn base_blame_and_status_on_a_real_repo() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let repo = std::env::temp_dir().join(format!("phorge-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        let project = repo.join("app");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join("a.php");
        std::fs::write(&file, "<?php\necho 1;\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["-c", "user.name=T", "-c", "user.email=t@e", "add", "-A"],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        ] {
            git(&repo, args).unwrap();
        }
        std::fs::write(&file, "<?php\necho 2;\n").unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let recv = || loop {
            if let TaskEvent::Git(r) = rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap()
            {
                return r;
            }
        };
        run(
            &tx,
            project.clone(),
            GitAction::Base(file.clone()),
            String::new(),
        );
        let GitResult::Base {
            text: Some(base), ..
        } = recv()
        else {
            panic!("no base")
        };
        assert_eq!(base, "<?php\necho 1;\n");
        run(
            &tx,
            project.clone(),
            GitAction::Blame(file.clone()),
            String::new(),
        );
        let GitResult::Blame { lines, .. } = recv() else {
            panic!("no blame")
        };
        assert_eq!(lines.len(), 2);
        assert!(lines[1].starts_with("Not committed"));
        run(&tx, project.clone(), GitAction::Refresh, String::new());
        let GitResult::Status { files, .. } = recv() else {
            panic!("no status")
        };
        // Paths are repository-relative even though the project is a subfolder.
        assert_eq!(files[0].path, "app/a.php");
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn stage_and_unstage_one_hunk() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let repo = std::env::temp_dir().join(format!("phorge-hunk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        let lines: Vec<String> = (1..=30).map(|i| format!("line {i}")).collect();
        std::fs::write(repo.join("a.txt"), lines.join("\n") + "\n").unwrap();
        let id = [
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
            "-c",
            "core.autocrlf=false",
        ];
        git(&repo, &["init", "-q"]).unwrap();
        git(&repo, &[&id[..], &["add", "-A"]].concat()).unwrap();
        git(&repo, &[&id[..], &["commit", "-q", "-m", "init"]].concat()).unwrap();
        let mut changed = lines.clone();
        changed[1] = "CHANGED 2".into();
        changed[27] = "CHANGED 28".into();
        std::fs::write(repo.join("a.txt"), changed.join("\n") + "\n").unwrap();
        let diff = git(&repo, &["diff", "--", "a.txt"]).unwrap();
        let d = crate::diff::FileDiff::parse(&diff);
        assert_eq!(d.hunks.len(), 2);
        let (tx, rx) = crossbeam_channel::unbounded();
        let wait = || loop {
            if let TaskEvent::Git(GitResult::Done { failed, message }) =
                rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap()
            {
                assert!(!failed, "{message}");
                return;
            }
        };
        run(
            &tx,
            repo.clone(),
            GitAction::ApplyHunk {
                patch: d.hunk_patch(1).unwrap(),
                cached: true,
                reverse: false,
                done: "ok",
            },
            String::new(),
        );
        wait();
        let staged = git(&repo, &["diff", "--cached"]).unwrap();
        assert!(staged.contains("CHANGED 28") && !staged.contains("CHANGED 2\n"));
        let cached = crate::diff::FileDiff::parse(&staged);
        run(
            &tx,
            repo.clone(),
            GitAction::ApplyHunk {
                patch: cached.hunk_patch(0).unwrap(),
                cached: true,
                reverse: true,
                done: "ok",
            },
            String::new(),
        );
        wait();
        assert!(git(&repo, &["diff", "--cached"]).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn line_changes_and_parsers() {
        let base = "a\nb\nc\nd\n";
        let cur = "a\nB\nc\nnew\n";
        let m = line_changes(base, cur);
        assert_eq!(m.get(&2), Some(&LineChange::Modified));
        assert_eq!(m.get(&4), Some(&LineChange::Modified));
        assert_eq!(m.get(&1), None);
        let m = line_changes("a\nb\nc\n", "a\nc\n");
        assert_eq!(m.get(&1), Some(&LineChange::Deleted));
        let m = line_changes("a\n", "a\nb\n");
        assert_eq!(m.get(&2), Some(&LineChange::Added));

        let log = parse_log("abc1234\x1fAda\x1f2 days ago\x1fFix it\n");
        assert_eq!(log[0].subject, "Fix it");
        let blame = "1234567890123456789012345678901234567890 1 1 1\nauthor Ada Lovelace\nauthor-time 0\nsummary x\n\tline\n";
        assert_eq!(
            parse_blame(blame),
            vec!["1234567 Ada Lovelace   1970-01-01".to_owned()]
        );
        assert_eq!(date(1_700_000_000), "2023-11-14");
    }
}
