//! Tool windows: project tree, structure, bottom panel tabs.

use std::path::{Path, PathBuf};

use egui::{CollapsingHeader, RichText, Ui};
use phorge_core::{FileNode, SearchHit};
use phorge_syntax::OutlineItem;

/// What the project tree's context menu (or a drag and drop) asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeAction {
    NewFile(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
    Duplicate(PathBuf),
    Delete(PathBuf),
    Reveal(PathBuf),
    /// Move a file or folder into a folder (drag and drop, cut + paste).
    Move(PathBuf, PathBuf),
    Cut(PathBuf),
    Copy(PathBuf),
    /// Paste the cut or copied item into this folder.
    Paste(PathBuf),
    LocalHistory(PathBuf),
}

/// The payload of a tree drag: the file or folder being moved.
#[derive(Debug, Clone)]
struct TreeDrag(PathBuf);

/// What every tree row needs: the active file, and where clicks go.
pub struct TreeCtx<'a> {
    pub active: Option<&'a Path>,
    pub open: &'a mut Option<PathBuf>,
    pub action: &'a mut Option<TreeAction>,
    /// Whether something was cut or copied (Paste is enabled).
    pub can_paste: bool,
}

/// The project tree, JetBrains style: chevrons, painted file-type icons,
/// full-row selection. Folders on the active file's path start expanded.
/// Rows drag onto folders to move them.
pub fn project_tree(ui: &mut Ui, root: &FileNode, tc: &mut TreeCtx<'_>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    if folder_row(ui, root, 0, true, tc) {
        tree_children(ui, root, 1, tc);
    }
    // The dragged item's name follows the pointer.
    if let Some(drag) = egui::DragAndDrop::payload::<TreeDrag>(ui.ctx())
        && let Some(pos) = ui.ctx().pointer_interact_pos()
    {
        let name = drag
            .0
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::new("tree-drag"),
        ));
        let v = ui.visuals();
        let galley = painter.layout_no_wrap(
            name,
            egui::TextStyle::Body.resolve(ui.style()),
            v.strong_text_color(),
        );
        let rect = egui::Rect::from_min_size(pos + egui::vec2(14.0, 6.0), galley.size())
            .expand2(egui::vec2(6.0, 3.0));
        painter.rect_filled(rect, 4.0, v.window_fill);
        painter.rect_stroke(rect, 4.0, v.window_stroke, egui::StrokeKind::Inside);
        painter.galley(
            rect.min + egui::vec2(6.0, 3.0),
            galley,
            v.strong_text_color(),
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
}

/// Drag source and drop target of one row. Dropping on a file drops into
/// its folder.
fn drag_and_drop(
    ui: &Ui,
    resp: &egui::Response,
    path: &Path,
    drop_dir: &Path,
    root: bool,
    tc: &mut TreeCtx<'_>,
) {
    if !root && resp.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), TreeDrag(path.to_path_buf()));
    }
    let fits = |d: &TreeDrag| d.0.parent() != Some(drop_dir) && !drop_dir.starts_with(&d.0);
    if let Some(d) = resp.dnd_hover_payload::<TreeDrag>()
        && fits(&d)
    {
        ui.painter().rect_stroke(
            resp.rect,
            3.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    if let Some(d) = resp.dnd_release_payload::<TreeDrag>()
        && fits(&d)
    {
        *tc.action = Some(TreeAction::Move(d.0.clone(), drop_dir.to_path_buf()));
    }
}

/// The right-click menu of a tree row. `dir` is where new items go.
fn item_menu(ui: &mut Ui, path: &Path, dir: &Path, root: bool, tc: &mut TreeCtx<'_>) {
    let action = &mut *tc.action;
    let mut pick = |ui: &mut Ui, label: &str, enabled: bool, a: TreeAction| {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            *action = Some(a);
            ui.close();
        }
    };
    let p = || path.to_path_buf();
    pick(
        ui,
        "New File…",
        true,
        TreeAction::NewFile(dir.to_path_buf()),
    );
    pick(
        ui,
        "New Folder…",
        true,
        TreeAction::NewFolder(dir.to_path_buf()),
    );
    ui.separator();
    if !root {
        pick(ui, "Cut", true, TreeAction::Cut(p()));
        pick(ui, "Copy", true, TreeAction::Copy(p()));
    }
    pick(
        ui,
        "Paste",
        tc.can_paste,
        TreeAction::Paste(dir.to_path_buf()),
    );
    ui.separator();
    if !root {
        pick(ui, "Rename…", true, TreeAction::Rename(p()));
        pick(ui, "Duplicate", true, TreeAction::Duplicate(p()));
        pick(ui, "Delete…", true, TreeAction::Delete(p()));
        ui.separator();
    }
    if !path.is_dir() {
        pick(ui, "Local History…", true, TreeAction::LocalHistory(p()));
    }
    if ui.button("Copy path").clicked() {
        ui.ctx().copy_text(path.display().to_string());
        ui.close();
    }
    pick(ui, "Reveal in file manager", true, TreeAction::Reveal(p()));
}

fn tree_children(ui: &mut Ui, node: &FileNode, depth: usize, tc: &mut TreeCtx<'_>) {
    for child in &node.children {
        if child.is_dir {
            if folder_row(ui, child, depth, false, tc) {
                tree_children(ui, child, depth + 1, tc);
            }
        } else {
            let selected = tc.active == Some(child.path.as_path());
            let resp = tree_row(
                ui,
                depth,
                &child.name,
                selected,
                |p, r| crate::icons::file(p, r, &child.name),
                None,
            );
            if resp.clicked() {
                *tc.open = Some(child.path.clone());
            }
            drag_and_drop(ui, &resp, &child.path, &node.path, false, tc);
            resp.context_menu(|ui| item_menu(ui, &child.path, &node.path, false, tc));
        }
    }
}

/// Expands every folder from `root` down to `path` (and `path` itself when
/// it is a folder), so a new or renamed item shows in the tree.
pub fn reveal_in_tree(ctx: &egui::Context, root: &Path, path: &Path) {
    let Ok(rel) = path.strip_prefix(root) else {
        return;
    };
    let mut dir = root.to_path_buf();
    ctx.data_mut(|d| {
        for c in rel.components() {
            dir.push(c);
            if dir.is_dir() {
                d.insert_temp(tree_id(&dir), true);
            }
        }
    });
}

fn tree_id(path: &Path) -> egui::Id {
    egui::Id::new(("project-tree", path))
}

/// A folder row; returns whether it is expanded (a click toggles it).
fn folder_row(
    ui: &mut Ui,
    node: &FileNode,
    depth: usize,
    root: bool,
    tc: &mut TreeCtx<'_>,
) -> bool {
    let id = tree_id(&node.path);
    let default = root || tc.active.is_some_and(|a| a.starts_with(&node.path));
    let expanded = ui.data_mut(|d| *d.get_temp_mut_or(id, default));
    let resp = tree_row(
        ui,
        depth,
        &node.name,
        false,
        |p, r| {
            if root {
                crate::icons::project_root(p, r);
            } else {
                crate::icons::folder(p, r, &node.name, expanded);
            }
        },
        Some(expanded),
    );
    if resp.clicked() {
        ui.data_mut(|d| d.insert_temp(id, !expanded));
    }
    drag_and_drop(ui, &resp, &node.path, &node.path, root, tc);
    resp.context_menu(|ui| item_menu(ui, &node.path, &node.path, root, tc));
    expanded
}

/// One tree line: indent, chevron (folders), icon, name.
fn tree_row(
    ui: &mut Ui,
    depth: usize,
    name: &str,
    selected: bool,
    icon: impl FnOnce(&egui::Painter, egui::Rect),
    folder: Option<bool>,
) -> egui::Response {
    let height = 22.0;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text_w = ui.fonts(|f| {
        f.layout_no_wrap(name.to_owned(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
    });
    let indent = 4.0 + depth as f32 * 16.0;
    let width = ui.available_width().max(indent + 40.0 + text_w + 8.0);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click_and_drag());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, name)
    });
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, 3.0, v.selection.bg_fill);
        } else if resp.hovered() {
            p.rect_filled(rect, 3.0, v.widgets.hovered.weak_bg_fill);
        }
        let mut x = rect.left() + indent;
        if let Some(open) = folder {
            crate::icons::chevron(p, crate::icons::slot(rect, x), open, v.weak_text_color());
        }
        x += 16.0;
        icon(p, crate::icons::slot(rect, x));
        x += crate::icons::SIZE + 5.0;
        let color = if selected {
            v.strong_text_color()
        } else {
            v.text_color()
        };
        p.text(
            egui::pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            name,
            font,
            color,
        );
    }
    resp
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
    /// The project's apps, each with its own terminal.
    Apps,
    Log,
    References,
    Terminal,
    Tests,
    Composer,
    Framework,
    Database,
    Docker,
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
