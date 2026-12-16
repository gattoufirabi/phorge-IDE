//! Tool windows: project tree, structure, bottom panel tabs.

use std::path::{Path, PathBuf};

use egui::{CollapsingHeader, RichText, Ui};
use phorge_core::{FileNode, SearchHit};
use phorge_syntax::OutlineItem;

pub fn project_tree(
    ui: &mut Ui,
    node: &FileNode,
    active: Option<&Path>,
    open: &mut Option<PathBuf>,
) {
    for child in &node.children {
        if child.is_dir {
            CollapsingHeader::new(format!("📁 {}", child.name))
                .id_salt(&child.path)
                .default_open(false)
                .show(ui, |ui| project_tree(ui, child, active, open));
        } else {
            let icon = match child.path.extension().and_then(|e| e.to_str()) {
                Some("php" | "phtml") => "🐘",
                Some("json" | "toml" | "yaml" | "yml" | "xml" | "neon") => "⚙",
                Some("md" | "txt") => "📄",
                Some("js" | "ts" | "css" | "scss" | "html" | "twig") => "🌐",
                _ => "▫",
            };
            let selected = active == Some(child.path.as_path());
            let resp = ui.selectable_label(selected, format!("{icon} {}", child.name));
            if resp.double_clicked() || resp.clicked() {
                *open = Some(child.path.clone());
            }
            resp.context_menu(|ui| {
                if ui.button("Copy path").clicked() {
                    ui.ctx().copy_text(child.path.display().to_string());
                    ui.close();
                }
            });
        }
    }
}

pub fn structure(ui: &mut Ui, items: &[OutlineItem], goto: &mut Option<usize>) {
    for item in items {
        let label = format!("{}  {}", item.kind.icon(), item.name);
        if item.children.is_empty() {
            if ui.selectable_label(false, label).clicked() {
                *goto = Some(item.name_byte);
            }
        } else {
            let resp = CollapsingHeader::new(label)
                .id_salt(("outline", item.name_byte, &item.name))
                .default_open(true)
                .show(ui, |ui| structure(ui, &item.children, goto));
            if resp.header_response.double_clicked() {
                *goto = Some(item.name_byte);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BottomTab {
    #[default]
    Problems,
    Find,
    Run,
    Log,
    References,
    Terminal,
    Tests,
    Composer,
    Framework,
    Database,
    /// A WebAssembly plugin panel (index into the plugin panels).
    PluginPanel(u16),
    Git,
    Debug,
}

/// One usage of a symbol, for the References panel.
#[derive(Debug, Clone)]
pub struct RefItem {
    pub path: PathBuf,
    /// Zero-based line and byte column.
    pub line: usize,
    pub column: usize,
    pub preview: String,
}

#[derive(Debug, Clone, Default)]
pub struct References {
    pub symbol: String,
    /// Where the results came from ("language server", "text search", …).
    pub source: &'static str,
    pub items: Vec<RefItem>,
    pub running: bool,
}

/// Results grouped by file; clicking one opens it at the usage.
pub fn references(
    ui: &mut Ui,
    refs: &References,
    root: Option<&Path>,
    goto: &mut Option<(PathBuf, usize)>,
) {
    ui.horizontal(|ui| {
        if refs.symbol.is_empty() {
            ui.weak("Put the cursor on a symbol and press Alt+F7.");
            return;
        }
        ui.strong(&refs.symbol);
        if refs.running {
            ui.spinner();
            return;
        }
        let files = refs
            .items
            .iter()
            .map(|i| &i.path)
            .collect::<std::collections::HashSet<_>>()
            .len();
        ui.weak(format!("{} usage(s) in {files} file(s)", refs.items.len()));
        if !refs.source.is_empty() {
            ui.weak(format!("· {}", refs.source));
        }
    });
    egui::ScrollArea::vertical()
        .id_salt("refs")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for group in refs.items.chunk_by(|a, b| a.path == b.path) {
                let path = &group[0].path;
                let rel = root
                    .and_then(|r| path.strip_prefix(r).ok())
                    .unwrap_or(path)
                    .display()
                    .to_string();
                CollapsingHeader::new(format!("{rel}  ({})", group.len()))
                    .id_salt(("refs", path))
                    .default_open(true)
                    .show(ui, |ui| {
                        for item in group {
                            ui.horizontal(|ui| {
                                let label = RichText::new(format!("{:>5}", item.line + 1))
                                    .monospace()
                                    .weak();
                                if ui.selectable_label(false, label).clicked() {
                                    *goto = Some((item.path.clone(), item.line));
                                }
                                if ui
                                    .selectable_label(
                                        false,
                                        RichText::new(&item.preview).monospace(),
                                    )
                                    .clicked()
                                {
                                    *goto = Some((item.path.clone(), item.line));
                                }
                            });
                        }
                    });
            }
        });
}

pub struct Problem {
    pub path: Option<PathBuf>,
    pub title: String,
    pub line: usize,
    pub message: String,
    pub source: String,
    pub is_error: bool,
}

pub fn problems(ui: &mut Ui, problems: &[Problem], goto: &mut Option<(PathBuf, usize)>) {
    if problems.is_empty() {
        ui.weak("No problems found.");
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for p in problems {
                let icon = if p.is_error {
                    RichText::new("•").color(ui.visuals().error_fg_color)
                } else {
                    RichText::new("•").color(ui.visuals().warn_fg_color)
                };
                ui.horizontal(|ui| {
                    ui.label(icon);
                    let text = format!("{}:{}  {}", p.title, p.line + 1, p.message);
                    if ui.selectable_label(false, text).clicked()
                        && let Some(path) = &p.path
                    {
                        *goto = Some((path.clone(), p.line));
                    }
                    ui.weak(&p.source);
                });
            }
        });
}

#[derive(Default)]
pub struct FindState {
    pub query: String,
    pub replacement: String,
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub only_php: bool,
    pub results: Vec<SearchHit>,
    pub running: bool,
    pub error: Option<String>,
    pub focus: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindPanelAction {
    None,
    Search,
    /// Replace every result (the app asks for confirmation first).
    ReplaceAll,
}

pub fn find(
    ui: &mut Ui,
    st: &mut FindState,
    root: Option<&Path>,
    goto: &mut Option<(PathBuf, usize)>,
) -> FindPanelAction {
    let mut start = false;
    let mut replace = false;
    ui.horizontal(|ui| {
        let r = ui.add(
            egui::TextEdit::singleline(&mut st.query)
                .hint_text("Find in project…")
                .desired_width(320.0),
        );
        if std::mem::take(&mut st.focus) {
            r.request_focus();
        }
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            start = true;
        }
        ui.checkbox(&mut st.case_sensitive, "Aa")
            .on_hover_text("Match case");
        ui.checkbox(&mut st.whole_word, "W")
            .on_hover_text("Whole words");
        ui.checkbox(&mut st.regex, ".*")
            .on_hover_text("Regular expression");
        ui.checkbox(&mut st.only_php, "*.php");
        if ui
            .add_enabled(root.is_some() && !st.running, egui::Button::new("Find"))
            .clicked()
        {
            start = true;
        }
        if st.running {
            ui.spinner();
        } else if !st.results.is_empty() {
            ui.weak(format!("{} results", st.results.len()));
        }
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut st.replacement)
                .hint_text(if st.regex {
                    "Replace with ($1 = group 1)"
                } else {
                    "Replace with…"
                })
                .desired_width(320.0),
        );
        let can_replace = !st.running && !st.results.is_empty();
        if ui
            .add_enabled(can_replace, egui::Button::new("Replace all…"))
            .on_hover_text("Replace every result above, after confirmation")
            .clicked()
        {
            replace = true;
        }
    });
    if let Some(e) = &st.error {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for hit in &st.results {
                let rel = root
                    .and_then(|r| hit.path.strip_prefix(r).ok())
                    .unwrap_or(&hit.path)
                    .display()
                    .to_string();
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            false,
                            RichText::new(format!("{rel}:{}", hit.line + 1)).strong(),
                        )
                        .clicked()
                    {
                        *goto = Some((hit.path.clone(), hit.line));
                    }
                    ui.monospace(hit.line_text.trim());
                });
            }
        });
    if replace {
        FindPanelAction::ReplaceAll
    } else if start && !st.query.is_empty() && root.is_some() {
        FindPanelAction::Search
    } else {
        FindPanelAction::None
    }
}

pub fn lines(ui: &mut Ui, lines: &[String], id: &str) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for l in lines {
                ui.monospace(l);
            }
        });
}
