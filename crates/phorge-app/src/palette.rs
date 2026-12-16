//! One popup for commands (`>`), files, symbols (`@`) and lines (`:`),
//! with fuzzy matching, keyboard navigation and shortcut hints.

use std::path::{Path, PathBuf};

use egui::{Align2, Context, Key, Modifiers, Order, RichText, TextEdit};
use phorge_config::Keymap;
use phorge_core::project::fuzzy_score;
use phorge_syntax::OutlineItem;

use crate::commands::COMMANDS;

pub enum PaletteResult {
    Command(&'static str),
    File(PathBuf),
    Symbol(usize),
    Line(usize),
    /// A plugin command (dynamic id).
    Plugin(String),
    /// A workspace symbol: file and zero-based line.
    Location(PathBuf, usize),
}

/// A symbol anywhere in the project (from the offline index or the server).
#[derive(Debug, Clone)]
pub struct WsSymbol {
    pub name: String,
    pub kind: &'static str,
    pub container: String,
    pub path: PathBuf,
    pub line: usize,
}

#[derive(Default)]
pub struct Palette {
    open: bool,
    query: String,
    selected: usize,
    focus: bool,
}

pub struct PaletteData<'a> {
    pub files: &'a [PathBuf],
    pub root: Option<&'a Path>,
    pub outline: &'a [OutlineItem],
    pub keymap: &'a Keymap,
    /// Server results for the current `#` query, then the offline index.
    pub workspace_symbols: [&'a [WsSymbol]; 2],
    /// Recently used files, most recent first.
    pub recent: &'a [PathBuf],
    /// Plugin commands: (id, label).
    pub plugin_commands: &'a [(String, String)],
}

struct Entry {
    label: String,
    detail: String,
    score: i64,
    result: PaletteResult,
}

impl Palette {
    /// `prefix` selects the mode: "" files, ">" commands, "@" symbols, ":" line.
    pub fn open(&mut self, prefix: &str) {
        self.open = true;
        self.query = prefix.to_owned();
        self.selected = 0;
        self.focus = true;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The current query while the palette is open.
    pub fn query(&self) -> Option<&str> {
        self.open.then_some(self.query.as_str())
    }

    pub fn show(&mut self, ctx: &Context, data: &PaletteData<'_>) -> Option<PaletteResult> {
        if !self.open {
            return None;
        }
        let mut entries = self.entries(data);
        entries.sort_by_key(|e| std::cmp::Reverse(e.score));
        entries.truncate(200);
        self.selected = self.selected.min(entries.len().saturating_sub(1));

        let (up, down, enter, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        if up {
            self.selected = self.selected.saturating_sub(1);
        }
        if down && self.selected + 1 < entries.len() {
            self.selected += 1;
        }
        if esc {
            self.open = false;
            return None;
        }

        let mut picked = enter.then_some(self.selected);
        let width = (ctx.screen_rect().width() * 0.5).clamp(420.0, 720.0);
        egui::Area::new("palette".into())
            .order(Order::Foreground)
            .anchor(Align2::CENTER_TOP, [0.0, 48.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(width);
                    let edit = ui.add(
                        TextEdit::singleline(&mut self.query)
                            .desired_width(f32::INFINITY)
                            .hint_text("File name  ·  > command  ·  @ symbol in file  ·  # symbol in project  ·  : line"),
                    );
                    if std::mem::take(&mut self.focus) {
                        edit.request_focus();
                        // Put the caret after the mode prefix.
                        if let Some(mut st) = TextEdit::load_state(ui.ctx(), edit.id) {
                            let end = egui::text::CCursor::new(self.query.chars().count());
                            st.cursor
                                .set_char_range(Some(egui::text::CCursorRange::one(end)));
                            st.store(ui.ctx(), edit.id);
                        }
                    }
                    if edit.changed() {
                        self.selected = 0;
                    }
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            if entries.is_empty() {
                                ui.weak("No matches");
                            }
                            for (i, e) in entries.iter().enumerate() {
                                let selected = i == self.selected;
                                let resp = ui
                                    .horizontal(|ui| {
                                        let r = ui.selectable_label(selected, &e.label);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(RichText::new(&e.detail).weak().small());
                                            },
                                        );
                                        r
                                    })
                                    .inner;
                                if selected && (up || down) {
                                    resp.scroll_to_me(None);
                                }
                                if resp.clicked() {
                                    picked = Some(i);
                                }
                            }
                        });
                });
            });

        let picked = picked.filter(|i| *i < entries.len())?;
        self.open = false;
        Some(entries.swap_remove(picked).result)
    }

    fn entries(&self, data: &PaletteData<'_>) -> Vec<Entry> {
        let q = self.query.as_str();
        if let Some(q) = q.strip_prefix('>') {
            let q = q.trim();
            COMMANDS
                .iter()
                .filter_map(|c| {
                    Some(Entry {
                        label: c.label.to_owned(),
                        detail: data
                            .keymap
                            .shortcut_for(c.id)
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        score: fuzzy_score(c.label, q)?,
                        result: PaletteResult::Command(c.id),
                    })
                })
                .chain(data.plugin_commands.iter().filter_map(|(id, label)| {
                    let label = format!("Plugin: {label}");
                    Some(Entry {
                        detail: data
                            .keymap
                            .shortcut_for(id)
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        score: fuzzy_score(&label, q)?,
                        label,
                        result: PaletteResult::Plugin(id.clone()),
                    })
                }))
                .collect()
        } else if let Some(q) = q.strip_prefix('#') {
            let q = q.trim();
            if q.is_empty() {
                return Vec::new();
            }
            let mut seen = std::collections::HashSet::new();
            data.workspace_symbols
                .iter()
                .flat_map(|list| list.iter())
                .filter(|s| seen.insert((s.path.clone(), s.line, s.name.clone())))
                .filter_map(|s| {
                    let rel = data
                        .root
                        .and_then(|r| s.path.strip_prefix(r).ok())
                        .unwrap_or(&s.path);
                    Some(Entry {
                        label: format!("{} {}", s.kind, s.name),
                        detail: format!("{}  {}:{}", s.container, rel.display(), s.line + 1),
                        score: fuzzy_score(&s.name, q)?,
                        result: PaletteResult::Location(s.path.clone(), s.line),
                    })
                })
                .collect()
        } else if let Some(q) = q.strip_prefix('@') {
            let mut out = Vec::new();
            flatten(data.outline, "", q.trim(), &mut out);
            out
        } else if let Some(q) = q.strip_prefix(':') {
            q.trim()
                .parse::<usize>()
                .ok()
                .map(|n| Entry {
                    label: format!("Go to line {n}"),
                    detail: String::new(),
                    score: 0,
                    result: PaletteResult::Line(n.saturating_sub(1)),
                })
                .into_iter()
                .collect()
        } else if q.trim().is_empty() && !data.recent.is_empty() {
            let n = data.recent.len();
            data.recent
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let rel = data.root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p);
                    Entry {
                        label: p
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        detail: format!("recent · {}", rel.to_string_lossy().replace('\\', "/")),
                        score: (n - i) as i64,
                        result: PaletteResult::File(p.clone()),
                    }
                })
                .collect()
        } else {
            data.files
                .iter()
                .filter_map(|p| {
                    let rel = data
                        .root
                        .and_then(|r| p.strip_prefix(r).ok())
                        .unwrap_or(p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let name = p.file_name()?.to_string_lossy().into_owned();
                    // Matches on the file name rank above matches on the path.
                    let score = fuzzy_score(&name, q.trim())
                        .map(|s| s + 50)
                        .or_else(|| fuzzy_score(&rel, q.trim()))?;
                    Some(Entry {
                        label: name,
                        detail: rel,
                        score,
                        result: PaletteResult::File(p.clone()),
                    })
                })
                .collect()
        }
    }
}

fn flatten(items: &[OutlineItem], parent: &str, q: &str, out: &mut Vec<Entry>) {
    for item in items {
        if let Some(score) = fuzzy_score(&item.name, q) {
            out.push(Entry {
                label: format!("{}  {}", item.kind.icon(), item.name),
                detail: parent.to_owned(),
                score,
                result: PaletteResult::Symbol(item.name_byte),
            });
        }
        flatten(&item.children, &item.name, q, out);
    }
}
