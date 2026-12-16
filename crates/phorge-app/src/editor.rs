//! The code editor widget for one open document.
//!
//! A custom widget (not egui's `TextEdit`) built on
//! [`phorge_core::edit`]: multiple selections, column (box) selection,
//! an undo history with typing coalescing, and virtualized rendering where
//! only the visible lines are laid out, so very large files stay fluid.
//!
//! Mouse: click, Shift+click to extend, Alt+click to add a caret,
//! Alt+drag for a column selection, double/triple click for word/line,
//! Ctrl+click for go-to-definition.

use std::ops::Range;

use egui::text::{CCursor, LayoutJob, TextFormat};
use egui::{
    Align, Align2, Color32, CursorIcon, Event, EventFilter, FontId, Id, ImeEvent, Key, Modifiers,
    Pos2, Rect, ScrollArea, Sense, Stroke, Ui, pos2, vec2,
};
use phorge_config::{EditorSettings, Theme};
use phorge_core::Document;
use phorge_core::edit::{self, EditKind, History, Sel, Transaction};
use phorge_core::text::{LineIndex, char_to_byte};
use phorge_syntax::{HighlightSpan, OutlineItem, SyntaxTree, TemplateLang};

use crate::theme::c32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// A problem located in the document, in byte offsets of the current text.
#[derive(Debug, Clone)]
pub struct Diag {
    pub start: usize,
    pub end: usize,
    pub severity: Severity,
    pub message: String,
    pub source: &'static str,
}

/// What happened in the editor this frame, for the app to react to.
#[derive(Default)]
pub struct EditorOutput {
    pub changed: bool,
    /// The user typed a completion trigger (`->`, `::`, `$`, `\`).
    pub completion_trigger: bool,
    /// Ctrl/Cmd + click: go to definition at the cursor.
    pub ctrl_clicked: bool,
    /// A click in the gutter on this 1-based line (toggles a breakpoint).
    pub gutter_click: Option<usize>,
}

pub struct EditorStyle<'a> {
    pub theme: &'a Theme,
    pub settings: &'a EditorSettings,
    /// 1-based lines with a breakpoint.
    pub breakpoints: Option<&'a std::collections::BTreeSet<usize>>,
    /// 1-based line where the debugger is paused.
    pub exec_line: Option<usize>,
}

enum Drag {
    Text { anchor: usize },
    Column { line: usize, col: usize },
}

pub struct OpenDoc {
    pub doc: Document,
    syntax: Option<SyntaxTree>,
    spans: Vec<HighlightSpan>,
    /// (version, length) of the text last parsed and highlighted.
    analysed: Option<(i32, usize)>,
    pub outline: Vec<OutlineItem>,
    pub syntax_errors: Vec<Diag>,
    pub lsp_diags: Vec<Diag>,
    pub lint_diags: Vec<Diag>,
    /// Last version sent to the language server.
    pub lsp_version: Option<i32>,
    /// Selections in byte offsets, sorted; the primary one is last.
    sels: Vec<Sel>,
    /// Column each caret tries to keep while moving vertically.
    goal_cols: Option<Vec<usize>>,
    history: History,
    /// Line start offsets and the key of the text they describe.
    lines: Vec<usize>,
    lines_key: Option<(i32, usize)>,
    longest_line: usize,
    /// Scroll the primary caret into view (`Some(None)`: minimal scroll).
    reveal: Option<Option<Align>>,
    pub request_focus: bool,
    /// Screen rect of the primary caret last frame (anchors popups).
    pub cursor_rect: Option<Rect>,
    drag: Option<Drag>,
    /// Lines visible last frame (for Page Up/Down).
    page_lines: usize,
    now: f64,
    /// Find-bar matches (sorted byte ranges) and the focused one.
    search_hits: Vec<Range<usize>>,
    search_current: Option<usize>,
}

impl OpenDoc {
    pub fn new(doc: Document) -> Self {
        let syntax = doc.is_php().then(|| SyntaxTree::new_php(&doc.text));
        let mut this = Self {
            doc,
            syntax,
            spans: Vec::new(),
            analysed: None,
            outline: Vec::new(),
            syntax_errors: Vec::new(),
            lsp_diags: Vec::new(),
            lint_diags: Vec::new(),
            lsp_version: None,
            sels: vec![Sel::caret(0)],
            goal_cols: None,
            history: History::default(),
            lines: vec![0],
            lines_key: None,
            longest_line: 0,
            reveal: None,
            request_focus: true,
            cursor_rect: None,
            drag: None,
            page_lines: 30,
            now: 0.0,
            search_hits: Vec::new(),
            search_current: None,
        };
        this.sync();
        this
    }

    pub fn id(&self) -> Id {
        Id::new(("editor", self.doc.id))
    }

    pub fn all_diags(&self) -> impl Iterator<Item = &Diag> {
        self.syntax_errors
            .iter()
            .chain(&self.lsp_diags)
            .chain(&self.lint_diags)
    }

    /// Kept for callers that replace diagnostics; painting reads them live.
    pub fn diags_changed(&mut self) {}

    /// Recomputes outline and syntax errors.
    pub fn refresh_structure(&mut self) {
        let Some(syntax) = &self.syntax else { return };
        self.outline = syntax.outline();
        self.syntax_errors = syntax
            .errors(50)
            .into_iter()
            .map(|e| Diag {
                start: e.start_byte,
                end: e.end_byte,
                severity: Severity::Error,
                message: e.message,
                source: "syntax",
            })
            .collect();
    }

    /// Brings line index, syntax tree, highlights and outline up to date.
    fn sync(&mut self) {
        self.ensure_lines();
        let key = (self.doc.version, self.doc.text.len());
        if self.analysed == Some(key) {
            return;
        }
        self.analysed = Some(key);
        if let Some(s) = self.syntax.as_mut() {
            s.update(&self.doc.text);
            self.spans = s.highlights();
        } else if let Some(lang) = self
            .doc
            .path
            .as_deref()
            .and_then(std::path::Path::file_name)
            .and_then(|n| TemplateLang::from_file_name(&n.to_string_lossy()))
        {
            self.spans = phorge_syntax::highlight_template(&self.doc.text, lang);
        }
        self.refresh_structure();
    }

    fn ensure_lines(&mut self) {
        let key = (self.doc.version, self.doc.text.len());
        if self.lines_key == Some(key) {
            return;
        }
        self.lines_key = Some(key);
        self.lines.clear();
        self.lines.push(0);
        let (mut longest, mut last) = (0, 0);
        for (i, b) in self.doc.text.bytes().enumerate() {
            if b == b'\n' {
                longest = longest.max(i - last);
                self.lines.push(i + 1);
                last = i + 1;
            }
        }
        self.longest_line = longest.max(self.doc.text.len() - last);
        let len = self.doc.text.len();
        for s in &mut self.sels {
            s.anchor = floor_char(&self.doc.text, s.anchor.min(len));
            s.head = floor_char(&self.doc.text, s.head.min(len));
        }
    }

    // ----- geometry helpers (bytes, lines, char columns) ---------------------------

    fn line_of(&self, byte: usize) -> usize {
        self.lines.partition_point(|&s| s <= byte).saturating_sub(1)
    }

    /// Byte range of a line, without its newline.
    fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.lines[line.min(self.lines.len() - 1)];
        let end = self
            .lines
            .get(line + 1)
            .map_or(self.doc.text.len(), |&n| n - 1);
        start..end
    }

    fn col_of(&self, byte: usize) -> usize {
        let r = self.line_range(self.line_of(byte));
        self.doc.text[r.start..byte.max(r.start)].chars().count()
    }

    fn byte_at(&self, line: usize, col: usize) -> usize {
        let r = self.line_range(line);
        let s = &self.doc.text[r.clone()];
        r.start + char_to_byte(s, col.min(s.chars().count()))
    }

    // ----- public API ---------------------------------------------------------------

    fn primary(&self) -> Sel {
        *self.sels.last().expect("at least one selection")
    }

    pub fn cursor_byte(&self) -> usize {
        self.primary().head
    }

    /// The primary selection, as a sorted byte range.
    pub fn selection_bytes(&self) -> Range<usize> {
        self.primary().range()
    }

    pub fn selection_count(&self) -> usize {
        self.sels.len()
    }

    pub fn syntax(&self) -> Option<&SyntaxTree> {
        self.syntax.as_ref()
    }

    /// Sets the find-bar matches to paint.
    pub fn set_search_hits(&mut self, hits: Vec<Range<usize>>, current: Option<usize>) {
        self.search_hits = hits;
        self.search_current = current;
    }

    pub fn search_hits(&self) -> &[Range<usize>] {
        &self.search_hits
    }

    /// Selects a byte range and scrolls to it, without taking keyboard focus.
    pub fn select_bytes(&mut self, r: Range<usize>) {
        self.ensure_lines();
        self.sels = vec![Sel {
            anchor: r.start,
            head: r.end,
        }];
        self.goal_cols = None;
        self.reveal = Some(Some(Align::Center));
    }

    /// Moves the cursor to `byte` and scrolls it into view.
    pub fn goto_byte(&mut self, byte: usize) {
        let b = floor_char(&self.doc.text, byte.min(self.doc.text.len()));
        self.sels = vec![Sel::caret(b)];
        self.goal_cols = None;
        self.reveal = Some(Some(Align::Center));
        self.request_focus = true;
    }

    pub fn goto_line(&mut self, line: usize) {
        let idx = LineIndex::new(&self.doc.text);
        let byte = idx
            .line_start(line.min(idx.line_count().saturating_sub(1)))
            .unwrap_or(0);
        self.goto_byte(byte);
    }

    /// Replaces the whole text (e.g. after replace-all), as one undo step,
    /// keeping selections where the text did not change.
    pub fn set_text(&mut self, text: String) {
        if text == self.doc.text {
            return;
        }
        let old = &self.doc.text;
        let prefix = old
            .bytes()
            .zip(text.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        let prefix = floor_char(old, prefix.min(text.len()));
        let max_suffix = (old.len() - prefix).min(text.len() - prefix);
        let mut suffix = old
            .bytes()
            .rev()
            .zip(text.bytes().rev())
            .take(max_suffix)
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(old.len() - suffix) {
            suffix -= 1;
        }
        let edit = (
            prefix..old.len() - suffix,
            text[prefix..text.len() - suffix].to_owned(),
        );
        self.apply_byte_edits(vec![edit]);
    }

    /// Applies non-overlapping byte edits (e.g. from a language server) as
    /// one undo step, mapping every selection through them.
    pub fn apply_byte_edits(&mut self, mut edits: Vec<(Range<usize>, String)>) {
        edits.sort_by_key(|(r, _)| (r.start, r.end));
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .map(|s| Sel {
                anchor: map_pos(s.anchor, &edits),
                head: map_pos(s.head, &edits),
            })
            .collect();
        self.commit(&edits, EditKind::Other, |_, _| sels);
        self.sync();
    }

    /// Replaces a byte range and puts a caret at `caret` (post-edit offset).
    pub fn replace_bytes(&mut self, range: Range<usize>, with: &str, caret: usize) {
        self.commit(&[(range, with.to_owned())], EditKind::Other, |_, _| {
            vec![Sel::caret(caret)]
        });
        self.reveal = Some(None);
        self.sync();
    }

    pub fn undo(&mut self) {
        if let Some(sels) = self.history.undo(&mut self.doc.text) {
            self.restore(sels);
        }
    }

    pub fn redo(&mut self) {
        if let Some(sels) = self.history.redo(&mut self.doc.text) {
            self.restore(sels);
        }
    }

    fn restore(&mut self, sels: Vec<Sel>) {
        self.doc.mark_changed();
        if !sels.is_empty() {
            self.sels = sels;
        }
        self.ensure_lines();
        self.goal_cols = None;
        self.reveal = Some(None);
        self.sync();
    }

    /// Applies edits (pre-edit coordinates) and sets the selections that
    /// `place` computes from each edit's post-edit start offset.
    fn commit(
        &mut self,
        edits: &[(Range<usize>, String)],
        kind: EditKind,
        place: impl FnOnce(&[usize], &str) -> Vec<Sel>,
    ) {
        let before = self.sels.clone();
        let (changes, starts) = edit::apply_batch(&mut self.doc.text, edits);
        let mut sels = place(&starts, &self.doc.text);
        if sels.is_empty() {
            sels.push(Sel::caret(0));
        }
        edit::normalize(&mut sels);
        self.history.record(Transaction {
            changes,
            sels_before: before,
            sels_after: sels.clone(),
            kind,
            time: self.now,
        });
        self.sels = sels;
        self.goal_cols = None;
        self.doc.mark_changed();
        self.ensure_lines();
    }

    // ----- multi-cursor commands --------------------------------------------------

    /// Adds a caret on the line above (`-1`) or below (`1`) the outermost one.
    pub fn add_caret(&mut self, dir: isize) {
        self.ensure_lines();
        let edge = if dir < 0 {
            self.sels.iter().min_by_key(|s| s.head)
        } else {
            self.sels.iter().max_by_key(|s| s.head)
        };
        let Some(&edge) = edge else { return };
        let line = self.line_of(edge.head);
        let Some(target) = line
            .checked_add_signed(dir)
            .filter(|&l| l < self.lines.len())
        else {
            return;
        };
        let b = self.byte_at(target, self.col_of(edge.head));
        self.sels.push(Sel::caret(b));
        edit::normalize(&mut self.sels);
        self.reveal = Some(None);
    }

    /// Alt+J: selects the word at the caret, then each next occurrence.
    pub fn select_next_occurrence(&mut self) {
        let p = self.primary();
        if p.is_empty() {
            let r = word_at(&self.doc.text, p.head);
            if !r.is_empty() {
                *self.sels.last_mut().expect("non-empty") = Sel {
                    anchor: r.start,
                    head: r.end,
                };
            }
            return;
        }
        let needle = self.doc.text[p.range()].to_owned();
        let after = self.sels.iter().map(|s| s.range().end).max().unwrap_or(0);
        let text = &self.doc.text;
        let found = text[after..]
            .find(&needle)
            .map(|i| after + i)
            .or_else(|| text.find(&needle));
        if let Some(start) = found {
            let r = start..start + needle.len();
            if !self.sels.iter().any(|s| s.range() == r) {
                self.sels.push(Sel {
                    anchor: r.start,
                    head: r.end,
                });
                edit::normalize(&mut self.sels);
                self.reveal = Some(None);
            }
        }
    }

    /// Selects every occurrence of the selection (or of the word at the caret).
    pub fn select_all_occurrences(&mut self) {
        let p = self.primary();
        let r = if p.is_empty() {
            word_at(&self.doc.text, p.head)
        } else {
            p.range()
        };
        if r.is_empty() {
            return;
        }
        let needle = self.doc.text[r].to_owned();
        let whole_word = p.is_empty();
        let text = &self.doc.text;
        let mut sels: Vec<Sel> = text
            .match_indices(&needle)
            .map(|(i, _)| i..i + needle.len())
            .filter(|m| !whole_word || is_whole_word(text, m))
            .map(|m| Sel {
                anchor: m.start,
                head: m.end,
            })
            .collect();
        if sels.is_empty() {
            return;
        }
        // Keep the occurrence under the old primary as the primary.
        if let Some(i) = sels
            .iter()
            .position(|s| s.range().contains(&p.head) || s.range().end == p.head)
        {
            let s = sels.remove(i);
            sels.push(s);
        }
        self.sels = sels;
        edit::normalize(&mut self.sels);
    }

    // ----- line operations (all selections) ---------------------------------------

    /// Line blocks (first, last) covered by the selections, merged.
    fn sel_blocks(&self) -> Vec<(usize, usize)> {
        let mut blocks: Vec<(usize, usize)> = self
            .sels
            .iter()
            .map(|s| {
                let r = s.range();
                let a = self.line_of(r.start);
                let mut b = self.line_of(r.end);
                if b > a && r.end == self.lines[b] {
                    b -= 1;
                }
                (a, b)
            })
            .collect();
        blocks.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (a, b) in blocks {
            match merged.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        merged
    }

    fn block_range(&self, (a, b): (usize, usize)) -> Range<usize> {
        self.line_range(a).start..self.line_range(b).end
    }

    pub fn duplicate_line(&mut self) {
        self.ensure_lines();
        let blocks = self.sel_blocks();
        let mut edits = Vec::new();
        let mut shifts = Vec::new(); // (block end, cumulative shift for positions inside)
        let mut total = 0;
        for &blk in &blocks {
            let r = self.block_range(blk);
            let ins = format!("\n{}", &self.doc.text[r.clone()]);
            total += ins.len();
            shifts.push((r.end, total));
            edits.push((r.end..r.end, ins));
        }
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .map(|s| {
                let shift = |p: usize| {
                    p + shifts
                        .iter()
                        .find(|(end, _)| p <= *end)
                        .map_or(total, |&(_, t)| t)
                };
                Sel {
                    anchor: shift(s.anchor),
                    head: shift(s.head),
                }
            })
            .collect();
        self.commit(&edits, EditKind::Other, |_, _| sels);
        self.sync();
    }

    pub fn delete_line(&mut self) {
        self.ensure_lines();
        let text_len = self.doc.text.len();
        let edits: Vec<(Range<usize>, String)> = self
            .sel_blocks()
            .into_iter()
            .map(|(a, b)| {
                let start = self.lines[a];
                let r = match self.lines.get(b + 1) {
                    Some(&next) => start..next,
                    // Last line: take the newline before it instead.
                    None => start.saturating_sub(1)..text_len,
                };
                (r, String::new())
            })
            .collect();
        self.commit(&edits, EditKind::Other, |starts, text| {
            starts
                .iter()
                .map(|&s| {
                    // Land on the start of the line that moved up.
                    let s = s.min(text.len());
                    let ls = text[..s].rfind('\n').map_or(0, |i| i + 1);
                    Sel::caret(if text[..s].ends_with('\n') || s == 0 {
                        s
                    } else {
                        ls
                    })
                })
                .collect()
        });
        self.sync();
    }

    /// Toggles `//` on every line touched by a selection.
    pub fn toggle_comment(&mut self) {
        self.ensure_lines();
        let blocks = self.sel_blocks();
        let single_caret = self.sels.len() == 1 && self.primary().is_empty();
        let all_commented = blocks.iter().all(|&blk| {
            self.doc.text[self.block_range(blk)]
                .lines()
                .filter(|l| !l.trim().is_empty())
                .all(|l| l.trim_start().starts_with("//"))
        });
        let mut edits = Vec::new();
        for &(a, b) in &blocks {
            for line in a..=b {
                let r = self.line_range(line);
                let l = &self.doc.text[r.clone()];
                let indent = l.len() - l.trim_start().len();
                let at = r.start + indent;
                if all_commented {
                    let rest = &l[indent..];
                    let n = if rest.starts_with("// ") {
                        3
                    } else if rest.starts_with("//") {
                        2
                    } else {
                        0
                    };
                    if n > 0 {
                        edits.push((at..at + n, String::new()));
                    }
                } else if !l.trim().is_empty() {
                    edits.push((at..at, "// ".to_owned()));
                }
            }
        }
        let next_line = single_caret.then(|| {
            let p = self.primary().head;
            (self.line_of(p) + 1, self.col_of(p))
        });
        let mapped: Vec<Sel> = {
            let mut sorted = edits.clone();
            sorted.sort_by_key(|(r, _)| r.start);
            self.sels
                .iter()
                .map(|s| Sel {
                    anchor: map_pos(s.anchor, &sorted),
                    head: map_pos(s.head, &sorted),
                })
                .collect()
        };
        self.commit(&edits, EditKind::Other, |_, _| mapped);
        // Like PhpStorm: commenting one line moves to the next.
        if let Some((line, col)) = next_line.filter(|(l, _)| *l < self.lines.len()) {
            self.sels = vec![Sel::caret(self.byte_at(line, col))];
        }
        self.sync();
    }

    /// Applies on-save hygiene configured by the user.
    pub fn prepare_save(&mut self, settings: &EditorSettings) {
        self.ensure_lines();
        let mut edits = Vec::new();
        if settings.trim_trailing_whitespace_on_save {
            for line in 0..self.lines.len() {
                let r = self.line_range(line);
                let l = &self.doc.text[r.clone()];
                let trimmed = l.trim_end().len();
                if trimmed < l.len() {
                    edits.push((r.start + trimmed..r.end, String::new()));
                }
            }
        }
        let text = &self.doc.text;
        let ends_blank = edits
            .last()
            .is_some_and(|(r, _)| r.start == text.trim_end().len());
        if settings.ensure_final_newline_on_save
            && !text.is_empty()
            && !text.ends_with('\n')
            && !(ends_blank && text.trim_end().is_empty())
        {
            edits.push((text.len()..text.len(), "\n".to_owned()));
        }
        if !edits.is_empty() {
            self.apply_byte_edits(edits);
        }
    }

    // ----- typing -----------------------------------------------------------------

    fn type_text(&mut self, t: &str, settings: &EditorSettings, out: &mut EditorOutput) {
        let t = t.replace("\r\n", "\n");
        let mut chars = t.chars();
        let single = match (chars.next(), chars.next()) {
            (Some(c), None) => Some(c),
            _ => None,
        };
        let text = &self.doc.text;
        // Per selection: (range, insert, caret offset in insert, select-inner len).
        let plan: Vec<(Range<usize>, String, usize, usize)> = self
            .sels
            .iter()
            .map(|s| {
                let r = s.range();
                let Some(c) = single.filter(|_| settings.auto_close_brackets) else {
                    return (r, t.clone(), t.len(), 0);
                };
                let next = text[r.end..].chars().next();
                let prev = text[..r.start].chars().next_back();
                let closer = match c {
                    '(' => Some(')'),
                    '[' => Some(']'),
                    '{' => Some('}'),
                    '"' | '\'' => Some(c),
                    _ => None,
                };
                let is_closer = matches!(c, ')' | ']' | '}' | '"' | '\'');
                if is_closer && r.is_empty() && next == Some(c) {
                    // Type over an auto-inserted closer.
                    return (r.start..r.start + 1, c.to_string(), 1, 0);
                }
                let pair_ok = {
                    let next_ok = next.is_none_or(|n| {
                        n.is_whitespace() || matches!(n, ')' | ']' | '}' | ';' | ',')
                    });
                    let quote_ok =
                        !matches!(c, '"' | '\'') || prev.is_none_or(|p| !p.is_alphanumeric());
                    (next_ok || !r.is_empty()) && quote_ok
                };
                match closer.filter(|_| pair_ok) {
                    Some(cl) if r.is_empty() => (r, format!("{c}{cl}"), c.len_utf8(), 0),
                    Some(cl) => {
                        // Wrap the selection and keep it selected.
                        let inner = &text[r.clone()];
                        let n = inner.len();
                        (r.clone(), format!("{c}{inner}{cl}"), c.len_utf8() + n, n)
                    }
                    None => (r, c.to_string(), c.len_utf8(), 0),
                }
            })
            .collect();
        let edits: Vec<(Range<usize>, String)> = plan
            .iter()
            .map(|(r, s, _, _)| (r.clone(), s.clone()))
            .collect();
        let kind = if single.is_some_and(|c| c != '\n') {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        self.commit(&edits, kind, |starts, _| {
            plan.iter()
                .zip(starts)
                .map(|((_, _, caret, inner), &st)| Sel {
                    anchor: st + caret - inner,
                    head: st + caret,
                })
                .collect()
        });
        if single == Some('$') || self.typed_trigger() {
            out.completion_trigger = true;
        }
    }

    fn typed_trigger(&self) -> bool {
        let before = &self.doc.text[..self.cursor_byte()];
        before.ends_with("->") || before.ends_with("::") || before.ends_with('\\')
    }

    fn indent_unit(settings: &EditorSettings) -> String {
        if settings.insert_spaces {
            " ".repeat(settings.tab_size.max(1))
        } else {
            "\t".into()
        }
    }

    /// Smart Enter: keeps indentation, indents after an opener, and splits
    /// `{|}` onto three lines.
    fn newline(&mut self, settings: &EditorSettings, at_line_end: bool) {
        let unit = Self::indent_unit(settings);
        let text = &self.doc.text;
        let plan: Vec<(Range<usize>, String, usize)> = self
            .sels
            .iter()
            .map(|s| {
                let mut r = s.range();
                if at_line_end {
                    let end = text[r.end..].find('\n').map_or(text.len(), |i| r.end + i);
                    r = end..end;
                }
                let line_start = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
                let base: String = text[line_start..r.start]
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();
                let prev = text[..r.start]
                    .trim_end_matches([' ', '\t'])
                    .chars()
                    .next_back();
                let next = text[r.end..].chars().next();
                let opens = matches!(prev, Some('{' | '(' | '['));
                let between = matches!(
                    (prev, next),
                    (Some('{'), Some('}')) | (Some('('), Some(')')) | (Some('['), Some(']'))
                );
                if opens && between {
                    let first = format!("\n{base}{unit}");
                    let caret = first.len();
                    (r, format!("{first}\n{base}"), caret)
                } else {
                    let ins = if opens {
                        format!("\n{base}{unit}")
                    } else {
                        format!("\n{base}")
                    };
                    let caret = ins.len();
                    (r, ins, caret)
                }
            })
            .collect();
        let edits: Vec<_> = plan
            .iter()
            .map(|(r, s, _)| (r.clone(), s.clone()))
            .collect();
        self.commit(&edits, EditKind::Other, |starts, _| {
            plan.iter()
                .zip(starts)
                .map(|((_, _, c), &st)| Sel::caret(st + c))
                .collect()
        });
    }

    fn indent(&mut self, settings: &EditorSettings) {
        let multi_line = self
            .sels
            .iter()
            .any(|s| self.doc.text[s.range()].contains('\n'));
        if multi_line {
            let unit = Self::indent_unit(settings);
            let mut edits = Vec::new();
            for (a, b) in self.sel_blocks() {
                for line in a..=b {
                    let r = self.line_range(line);
                    if !r.is_empty() {
                        edits.push((r.start..r.start, unit.clone()));
                    }
                }
            }
            self.commit_mapped(edits);
            return;
        }
        let text = &self.doc.text;
        let plan: Vec<(Range<usize>, String)> = self
            .sels
            .iter()
            .map(|s| {
                let r = s.range();
                let ins = if settings.insert_spaces {
                    let line_start = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
                    let col = text[line_start..r.start].chars().count();
                    let ts = settings.tab_size.max(1);
                    " ".repeat(ts - col % ts)
                } else {
                    "\t".into()
                };
                (r, ins)
            })
            .collect();
        self.commit(&plan, EditKind::Other, |starts, _| {
            plan.iter()
                .zip(starts)
                .map(|((_, s), &st)| Sel::caret(st + s.len()))
                .collect()
        });
    }

    fn outdent(&mut self, settings: &EditorSettings) {
        let mut edits = Vec::new();
        for (a, b) in self.sel_blocks() {
            for line in a..=b {
                let r = self.line_range(line);
                let l = &self.doc.text[r.clone()];
                let n = if l.starts_with('\t') {
                    1
                } else {
                    l.bytes()
                        .take(settings.tab_size.max(1))
                        .take_while(|b| *b == b' ')
                        .count()
                };
                if n > 0 {
                    edits.push((r.start..r.start + n, String::new()));
                }
            }
        }
        if !edits.is_empty() {
            self.commit_mapped(edits);
        }
    }

    /// Commits edits and maps the current selections through them.
    fn commit_mapped(&mut self, mut edits: Vec<(Range<usize>, String)>) {
        edits.sort_by_key(|(r, _)| r.start);
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .map(|s| Sel {
                anchor: map_pos(s.anchor, &edits),
                head: map_pos(s.head, &edits),
            })
            .collect();
        self.commit(&edits, EditKind::Other, |_, _| sels);
    }

    fn delete(&mut self, forward: bool, word: bool, settings: &EditorSettings) {
        let text = &self.doc.text;
        let edits: Vec<(Range<usize>, String)> = self
            .sels
            .iter()
            .map(|s| {
                let r = s.range();
                if !r.is_empty() {
                    return (r, String::new());
                }
                let h = s.head;
                let r = if forward {
                    if word {
                        h..word_right(text, h)
                    } else {
                        h..next_boundary(text, h)
                    }
                } else if word {
                    word_left(text, h)..h
                } else {
                    let prev = prev_boundary(text, h);
                    let line_start = text[..h].rfind('\n').map_or(0, |i| i + 1);
                    let before = &text[line_start..h];
                    let pair = matches!(
                        (text[prev..h].chars().next(), text[h..].chars().next()),
                        (Some('('), Some(')'))
                            | (Some('['), Some(']'))
                            | (Some('{'), Some('}'))
                            | (Some('"'), Some('"'))
                            | (Some('\''), Some('\''))
                    );
                    if pair {
                        prev..next_boundary(text, h)
                    } else if settings.insert_spaces
                        && !before.is_empty()
                        && before.bytes().all(|b| b == b' ')
                    {
                        // Smart backspace: back to the previous tab stop.
                        let ts = settings.tab_size.max(1);
                        let n = match before.len() % ts {
                            0 => ts,
                            m => m,
                        };
                        h - n..h
                    } else {
                        prev..h
                    }
                };
                (r, String::new())
            })
            .collect();
        if edits.iter().all(|(r, _)| r.is_empty()) {
            return;
        }
        let kind = if word {
            EditKind::Other
        } else {
            EditKind::Deleting
        };
        self.commit(&edits, kind, |starts, _| {
            starts.iter().map(|&s| Sel::caret(s)).collect()
        });
    }

    // ----- clipboard --------------------------------------------------------------

    fn copied_text(&self) -> String {
        if self.sels.iter().all(Sel::is_empty) {
            // No selection: copy whole lines, like PhpStorm.
            return self
                .sel_blocks()
                .into_iter()
                .map(|blk| format!("{}\n", &self.doc.text[self.block_range(blk)]))
                .collect();
        }
        let mut sels = self.sels.clone();
        sels.sort_by_key(|s| s.range().start);
        sels.iter()
            .filter(|s| !s.is_empty())
            .map(|s| &self.doc.text[s.range()])
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn cut(&mut self) {
        if self.sels.iter().all(Sel::is_empty) {
            self.delete_line();
        } else {
            let edits: Vec<_> = self
                .sels
                .iter()
                .map(|s| (s.range(), String::new()))
                .collect();
            self.commit(&edits, EditKind::Other, |starts, _| {
                starts.iter().map(|&s| Sel::caret(s)).collect()
            });
        }
    }

    fn paste(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n");
        let mut order: Vec<usize> = (0..self.sels.len()).collect();
        order.sort_by_key(|&i| self.sels[i].range().start);
        let parts: Vec<&str> = s.strip_suffix('\n').unwrap_or(&s).split('\n').collect();
        // One line per caret: distribute them (e.g. after a column copy).
        let distribute = self.sels.len() > 1 && parts.len() == self.sels.len();
        let mut inserts = vec![String::new(); self.sels.len()];
        for (k, &i) in order.iter().enumerate() {
            inserts[i] = if distribute {
                parts[k].to_owned()
            } else {
                s.clone()
            };
        }
        let edits: Vec<_> = self
            .sels
            .iter()
            .zip(&inserts)
            .map(|(sel, ins)| (sel.range(), ins.clone()))
            .collect();
        self.commit(&edits, EditKind::Other, |starts, _| {
            starts
                .iter()
                .zip(&inserts)
                .map(|(&st, ins)| Sel::caret(st + ins.len()))
                .collect()
        });
    }

    // ----- navigation -------------------------------------------------------------

    fn move_sels(&mut self, extend: bool, f: impl Fn(&Self, Sel) -> usize) {
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .map(|&s| {
                let h = f(self, s);
                if extend {
                    Sel {
                        anchor: s.anchor,
                        head: h,
                    }
                } else {
                    Sel::caret(h)
                }
            })
            .collect();
        self.sels = sels;
        edit::normalize(&mut self.sels);
    }

    fn move_vertical(&mut self, delta: isize, extend: bool) {
        if self
            .goal_cols
            .as_ref()
            .is_none_or(|g| g.len() != self.sels.len())
        {
            self.goal_cols = Some(self.sels.iter().map(|s| self.col_of(s.head)).collect());
        }
        let goals = self.goal_cols.clone().unwrap_or_default();
        let last = self.lines.len() - 1;
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .zip(&goals)
            .map(|(&s, &goal)| {
                let line = self.line_of(s.head);
                let h = match line.checked_add_signed(delta) {
                    Some(l) if l <= last => self.byte_at(l, goal),
                    _ if delta < 0 => 0,
                    _ => self.doc.text.len(),
                };
                if extend {
                    Sel {
                        anchor: s.anchor,
                        head: h,
                    }
                } else {
                    Sel::caret(h)
                }
            })
            .collect();
        self.sels = sels;
        if self.sels.len() > 1 {
            let before = self.sels.len();
            edit::normalize(&mut self.sels);
            if self.sels.len() != before {
                self.goal_cols = None;
            }
        }
    }

    fn smart_home(&self, s: Sel) -> usize {
        let r = self.line_range(self.line_of(s.head));
        let l = &self.doc.text[r.clone()];
        let first = r.start + (l.len() - l.trim_start().len());
        if s.head == first { r.start } else { first }
    }

    fn on_key(&mut self, key: Key, m: Modifiers, settings: &EditorSettings) {
        let ext = m.shift;
        let word = m.command;
        if !matches!(
            key,
            Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown
        ) {
            self.goal_cols = None;
        }
        let page = self.page_lines.max(1) as isize;
        match key {
            Key::ArrowLeft | Key::ArrowRight => {
                let right = key == Key::ArrowRight;
                if !ext && !word && self.sels.iter().any(|s| !s.is_empty()) {
                    self.move_sels(false, |_, s| {
                        if right {
                            s.range().end
                        } else {
                            s.range().start
                        }
                    });
                } else {
                    self.move_sels(ext, |me, s| {
                        let t = &me.doc.text;
                        match (right, word) {
                            (true, true) => word_right(t, s.head),
                            (true, false) => next_boundary(t, s.head),
                            (false, true) => word_left(t, s.head),
                            (false, false) => prev_boundary(t, s.head),
                        }
                    });
                }
            }
            Key::ArrowUp => self.move_vertical(-1, ext),
            Key::ArrowDown => self.move_vertical(1, ext),
            Key::PageUp => self.move_vertical(-page, ext),
            Key::PageDown => self.move_vertical(page, ext),
            Key::Home if word => self.move_sels(ext, |_, _| 0),
            Key::Home => self.move_sels(ext, Self::smart_home),
            Key::End if word => self.move_sels(ext, |me, _| me.doc.text.len()),
            Key::End => self.move_sels(ext, |me, s| me.line_range(me.line_of(s.head)).end),
            Key::Backspace => self.delete(false, word, settings),
            Key::Delete => self.delete(true, word, settings),
            Key::Enter if !word => self.newline(settings, m.shift),
            Key::Tab if m.shift => self.outdent(settings),
            Key::Tab => self.indent(settings),
            Key::Escape => {
                let p = self.primary();
                self.sels = vec![Sel::caret(p.head)];
            }
            Key::A if word => {
                self.sels = vec![Sel {
                    anchor: 0,
                    head: self.doc.text.len(),
                }];
            }
            Key::Z if word && m.shift => self.redo(),
            Key::Z if word => self.undo(),
            _ => return,
        }
        self.reveal = Some(None);
    }

    fn handle_events(&mut self, ui: &Ui, settings: &EditorSettings, out: &mut EditorOutput) {
        let events = ui.input(|i| i.events.clone());
        for ev in events {
            match ev {
                Event::Text(t) if !t.is_empty() && !t.chars().all(char::is_control) => {
                    self.type_text(&t, settings, out);
                    self.reveal = Some(None);
                }
                Event::Ime(ImeEvent::Commit(t)) if !t.is_empty() => {
                    self.type_text(&t, settings, out);
                    self.reveal = Some(None);
                }
                Event::Paste(s) => {
                    self.paste(&s);
                    self.reveal = Some(None);
                }
                Event::Copy => ui.ctx().copy_text(self.copied_text()),
                Event::Cut => {
                    ui.ctx().copy_text(self.copied_text());
                    self.cut();
                    self.reveal = Some(None);
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => self.on_key(key, modifiers, settings),
                _ => {}
            }
        }
    }

    // ----- rendering --------------------------------------------------------------

    pub fn show(
        &mut self,
        ui: &mut Ui,
        style: &EditorStyle<'_>,
        _popup_open: bool,
    ) -> EditorOutput {
        let id = self.id();
        let mut out = EditorOutput::default();
        self.now = ui.input(|i| i.time);
        self.ensure_lines();
        let version_before = self.doc.version;

        let has_focus = ui.memory(|m| m.has_focus(id));
        if has_focus {
            let escape = self.sels.len() > 1 || !self.primary().is_empty();
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape,
                    },
                );
            });
            self.handle_events(ui, style.settings, &mut out);
        }
        self.sync();

        let settings = style.settings;
        let colors = &style.theme.ui;
        let font = FontId::monospace(settings.font_size);
        let char_w = ui.fonts(|f| f.glyph_width(&font, '0'));
        let row_h = ui.fonts(|f| f.row_height(&font));
        let n_lines = self.lines.len();
        let gutter_w = if settings.line_numbers {
            (n_lines.to_string().len().max(3) as f32 + 2.5) * char_w
        } else {
            char_w * 2.0
        };
        let text_left = gutter_w + 8.0;

        let diags: Vec<(Range<usize>, Color32)> = {
            let text = &self.doc.text;
            self.all_diags()
                .map(|d| {
                    let color = match d.severity {
                        Severity::Error => c32(colors.error),
                        Severity::Warning => c32(colors.warning),
                        Severity::Info => c32(colors.text_muted),
                    };
                    (widen_diag(text, d.start..d.end), color)
                })
                .collect()
        };
        let accent = c32(colors.accent);
        // Moved out for the frame so the scroll closure can borrow `self`.
        let spans = std::mem::take(&mut self.spans);
        let hits = std::mem::take(&mut self.search_hits);
        let paint = LinePaint {
            spans: &spans,
            diags: &diags,
            hits: &hits,
            current: self.search_current,
            hit_bg: accent.gamma_multiply(0.30),
            current_bg: accent.gamma_multiply(0.65),
            font: font.clone(),
            theme: style.theme,
        };

        let mut ctrl_click = false;
        let mut caret_rect = None;
        let scroll = ScrollArea::both()
            .id_salt(("scroll", self.doc.id))
            .auto_shrink([false, false]);
        scroll.show_viewport(ui, |ui, viewport| {
            let content = vec2(
                (text_left + (self.longest_line as f32 + 4.0) * char_w).max(ui.available_width()),
                n_lines as f32 * row_h + (ui.available_height() * 0.5).max(row_h * 4.0),
            );
            let (rect, _) = ui.allocate_exact_size(content, Sense::hover());
            let origin = rect.min;
            let text_x = origin.x + text_left;
            let visible = viewport.translate(origin.to_vec2());
            let first = ((viewport.min.y / row_h).floor().max(0.0) as usize).min(n_lines - 1);
            let last = ((viewport.max.y / row_h).ceil() as usize).min(n_lines);
            self.page_lines = (viewport.height() / row_h) as usize;

            // ----- mouse -----
            let resp = ui.interact(rect, id, Sense::click_and_drag());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Text);
            }
            let (pressed, down, pos, mods) = ui.input(|i| {
                (
                    i.pointer.primary_pressed(),
                    i.pointer.primary_down(),
                    i.pointer.interact_pos(),
                    i.modifiers,
                )
            });
            let hit = |me: &Self, ui: &Ui, p: Pos2| -> usize {
                let line = (((p.y - origin.y) / row_h).floor().max(0.0) as usize).min(n_lines - 1);
                let r = me.line_range(line);
                let galley = ui.fonts(|f| f.layout_job(paint.job(&me.doc.text, r.clone())));
                let ci = galley
                    .cursor_from_pos(vec2(p.x - text_x, row_h * 0.5))
                    .index;
                r.start + char_to_byte(&me.doc.text[r], ci)
            };
            let col_at = |p: Pos2| ((p.x - text_x) / char_w).round().max(0.0) as usize;
            let line_at =
                |p: Pos2| (((p.y - origin.y) / row_h).floor().max(0.0) as usize).min(n_lines - 1);
            let in_gutter = pos.is_some_and(|p| p.x < visible.left() + gutter_w);
            if let Some(p) = pos.filter(|_| in_gutter) {
                if pressed && resp.hovered() {
                    out.gutter_click = Some(line_at(p) + 1);
                }
            } else if let Some(p) = pos {
                if pressed && resp.hovered() {
                    resp.request_focus();
                    self.goal_cols = None;
                    let b = hit(self, ui, p);
                    if mods.alt && mods.shift {
                        self.sels.push(Sel::caret(b));
                        edit::normalize(&mut self.sels);
                        self.drag = None;
                    } else if mods.alt {
                        self.drag = Some(Drag::Column {
                            line: line_at(p),
                            col: col_at(p),
                        });
                        self.sels = vec![Sel::caret(b)];
                    } else if mods.shift {
                        let anchor = self.primary().anchor;
                        self.sels = vec![Sel { anchor, head: b }];
                        self.drag = Some(Drag::Text { anchor });
                    } else {
                        self.sels = vec![Sel::caret(b)];
                        self.drag = Some(Drag::Text { anchor: b });
                    }
                } else if down && resp.dragged() {
                    match self.drag {
                        Some(Drag::Text { anchor }) => {
                            let h = hit(self, ui, p);
                            self.sels = vec![Sel { anchor, head: h }];
                        }
                        Some(Drag::Column { line, col }) => {
                            let (l2, c2) = (line_at(p), col_at(p));
                            let lines: Vec<usize> = if l2 >= line {
                                (line..=l2).collect()
                            } else {
                                (l2..=line).rev().collect()
                            };
                            self.sels = lines
                                .into_iter()
                                .map(|l| Sel {
                                    anchor: self.byte_at(l, col),
                                    head: self.byte_at(l, c2),
                                })
                                .collect();
                        }
                        None => {}
                    }
                    if !visible.contains(p) {
                        ui.scroll_to_rect(Rect::from_center_size(p, vec2(char_w, row_h)), None);
                    }
                }
            }
            if !down {
                self.drag = None;
            }
            if in_gutter {
                // Gutter clicks never move the caret.
            } else if resp.triple_clicked() {
                if let Some(p) = pos {
                    let l = line_at(p);
                    let end = self
                        .lines
                        .get(l + 1)
                        .copied()
                        .unwrap_or(self.doc.text.len());
                    self.sels = vec![Sel {
                        anchor: self.lines[l],
                        head: end,
                    }];
                }
            } else if resp.double_clicked() {
                let r = word_at(&self.doc.text, self.primary().head);
                if !r.is_empty() {
                    *self.sels.last_mut().expect("non-empty") = Sel {
                        anchor: r.start,
                        head: r.end,
                    };
                }
            } else if resp.clicked() && mods.command {
                ctrl_click = true;
            }
            if std::mem::take(&mut self.request_focus) {
                resp.request_focus();
            }

            // ----- painting -----
            let painter = ui.painter_at(visible);
            let primary = self.primary();
            let primary_line = self.line_of(primary.head);
            let focused = resp.has_focus();
            let sel_color = c32(colors.selection);
            let caret_color = c32(colors.text);

            if settings.ruler_column > 0 {
                let x = text_x + settings.ruler_column as f32 * char_w;
                painter.line_segment(
                    [pos2(x, visible.top()), pos2(x, visible.bottom())],
                    Stroke::new(1.0_f32, c32(colors.border)),
                );
            }
            for line in first..last {
                let y = origin.y + line as f32 * row_h;
                let r = self.line_range(line);
                let galley = ui.fonts(|f| f.layout_job(paint.job(&self.doc.text, r.clone())));
                let x_of = |byte: usize| -> f32 {
                    let ci = self.doc.text[r.start..byte.clamp(r.start, r.end)]
                        .chars()
                        .count();
                    text_x + galley.pos_from_cursor(CCursor::new(ci)).min.x
                };
                if style.exec_line == Some(line + 1) {
                    painter.rect_filled(
                        Rect::from_x_y_ranges(visible.x_range(), y..=y + row_h),
                        0.0,
                        c32(colors.warning).gamma_multiply(0.25),
                    );
                } else if settings.highlight_current_line
                    && line == primary_line
                    && primary.is_empty()
                {
                    painter.rect_filled(
                        Rect::from_x_y_ranges(visible.x_range(), y..=y + row_h),
                        0.0,
                        c32(colors.current_line),
                    );
                }
                for s in &self.sels {
                    let sr = s.range();
                    if sr.is_empty() || sr.end < r.start || sr.start > r.end {
                        continue;
                    }
                    let x0 = x_of(sr.start.max(r.start));
                    let mut x1 = x_of(sr.end.min(r.end));
                    if sr.end > r.end {
                        x1 += char_w * 0.5; // the newline is selected too
                    }
                    painter.rect_filled(
                        Rect::from_x_y_ranges(x0..=x1, y..=y + row_h),
                        0.0,
                        sel_color,
                    );
                }
                painter.galley(pos2(text_x, y), galley.clone(), c32(colors.text));
                for s in &self.sels {
                    if (r.start..=r.end).contains(&s.head) && self.line_of(s.head) == line {
                        let x = x_of(s.head);
                        let cr = Rect::from_x_y_ranges(x - 1.0..=x + 1.0, y..=y + row_h);
                        if focused {
                            painter.rect_filled(cr, 0.0, caret_color);
                        }
                        if *s == primary {
                            caret_rect = Some(cr);
                        }
                    }
                }
            }

            // Gutter, pinned to the left edge while scrolling horizontally.
            let gx = visible.left();
            painter.rect_filled(
                Rect::from_x_y_ranges(gx..=gx + gutter_w, visible.y_range()),
                0.0,
                c32(colors.editor_background),
            );
            let mut marker: std::collections::HashMap<usize, Color32> =
                std::collections::HashMap::new();
            for (r, c) in diags.iter().rev() {
                marker.insert(self.line_of(r.start.min(self.doc.text.len())), *c);
            }
            for line in first..last {
                let y = origin.y + line as f32 * row_h;
                if settings.line_numbers {
                    painter.text(
                        pos2(gx + gutter_w - char_w, y),
                        Align2::RIGHT_TOP,
                        (line + 1).to_string(),
                        font.clone(),
                        if line == primary_line {
                            c32(colors.text)
                        } else {
                            c32(colors.gutter)
                        },
                    );
                }
                if let Some(c) = marker.get(&line) {
                    painter.circle_filled(
                        pos2(gx + char_w * 0.6, y + row_h * 0.5),
                        char_w * 0.3,
                        *c,
                    );
                }
                if style.breakpoints.is_some_and(|b| b.contains(&(line + 1))) {
                    let red = Color32::from_rgb(0xdb, 0x4b, 0x4b);
                    painter.circle_filled(
                        pos2(gx + char_w * 0.9, y + row_h * 0.5),
                        row_h * 0.3,
                        red,
                    );
                }
                if style.exec_line == Some(line + 1) {
                    let (cx, cy, h) = (gx + char_w * 0.9, y + row_h * 0.5, row_h * 0.3);
                    let arrow = vec![pos2(cx - h, cy - h), pos2(cx + h, cy), pos2(cx - h, cy + h)];
                    painter.add(egui::Shape::convex_polygon(
                        arrow,
                        c32(colors.warning),
                        Stroke::NONE,
                    ));
                }
            }

            if let Some(align) = self.reveal.take() {
                let line = self.line_of(primary.head);
                let y = origin.y + line as f32 * row_h;
                let ci = self.col_of(primary.head) as f32;
                let x = text_x + ci * char_w;
                let target = Rect::from_x_y_ranges(
                    x - gutter_w - char_w * 4.0..=x + char_w * 4.0,
                    y..=y + row_h,
                );
                ui.scroll_to_rect(
                    target.expand2(vec2(0.0, if align.is_some() { 0.0 } else { row_h })),
                    align,
                );
            }
            if focused && let Some(cr) = caret_rect {
                ui.ctx().output_mut(|o| {
                    o.ime = Some(egui::output::IMEOutput {
                        rect: visible,
                        cursor_rect: cr,
                    });
                });
            }
        });
        self.cursor_rect = caret_rect;
        self.spans = spans;
        self.search_hits = hits;

        if self.doc.version != version_before {
            out.changed = true;
        }
        out.ctrl_clicked = ctrl_click;
        out
    }
}

/// Everything needed to lay out one line.
struct LinePaint<'a> {
    spans: &'a [HighlightSpan],
    diags: &'a [(Range<usize>, Color32)],
    hits: &'a [Range<usize>],
    current: Option<usize>,
    hit_bg: Color32,
    current_bg: Color32,
    font: FontId,
    theme: &'a Theme,
}

impl LinePaint<'_> {
    /// One layout section per run of identical styling within `line`.
    fn job(&self, text: &str, line: Range<usize>) -> LayoutJob {
        let mut job = LayoutJob::default();
        let default_color = c32(self.theme.ui.text);
        let (ls, le) = (line.start, line.end);
        let first_span = self.spans.partition_point(|s| s.end <= ls);
        let spans = self.spans[first_span..].iter().take_while(|s| s.start < le);
        let first_hit = self.hits.partition_point(|h| h.end <= ls);
        let hits = self.hits[first_hit..].iter().take_while(|h| h.start < le);
        let diags = self
            .diags
            .iter()
            .filter(|(r, _)| r.start < le.max(ls + 1) && r.end > ls);
        let mut cuts = vec![ls, le];
        for s in spans {
            cuts.extend([s.start, s.end]);
        }
        for h in hits {
            cuts.extend([h.start, h.end]);
        }
        for (r, _) in diags {
            cuts.extend([r.start, r.end]);
        }
        cuts.retain(|&c| (ls..=le).contains(&c) && text.is_char_boundary(c));
        cuts.sort_unstable();
        cuts.dedup();
        let mut span_i = first_span;
        for w in cuts.windows(2) {
            let (a, b) = (w[0], w[1]);
            while span_i < self.spans.len() && self.spans[span_i].end <= a {
                span_i += 1;
            }
            let color = self
                .spans
                .get(span_i)
                .filter(|s| s.start <= a)
                .map_or(default_color, |s| {
                    c32(self.theme.syntax_color(s.kind.key()))
                });
            let underline = self
                .diags
                .iter()
                .find(|(r, _)| r.start <= a && b <= r.end)
                .map_or(Stroke::NONE, |(_, c)| Stroke::new(1.5_f32, *c));
            let hit = self.hits.partition_point(|r| r.start <= a).checked_sub(1);
            let background = match hit {
                Some(i) if b <= self.hits[i].end => {
                    if self.current == Some(i) {
                        self.current_bg
                    } else {
                        self.hit_bg
                    }
                }
                _ => Color32::TRANSPARENT,
            };
            job.append(
                &text[a..b],
                0.0,
                TextFormat {
                    font_id: self.font.clone(),
                    color,
                    underline,
                    background,
                    ..Default::default()
                },
            );
        }
        if job.sections.is_empty() {
            job.append(
                "",
                0.0,
                TextFormat {
                    font_id: self.font.clone(),
                    color: default_color,
                    ..Default::default()
                },
            );
        }
        job
    }
}

/// Maps a pre-edit offset through sorted, non-overlapping edits. Inside a
/// replaced range the offset keeps its distance from the start, clamped
/// to the inserted text.
fn map_pos(p: usize, edits: &[(Range<usize>, String)]) -> usize {
    let mut delta: isize = 0;
    for (r, s) in edits {
        if p < r.start {
            break;
        }
        if p >= r.end && !(r.is_empty() && p == r.start && s.is_empty()) {
            delta += s.len() as isize - r.len() as isize;
            continue;
        }
        // Strictly inside the replaced range.
        let into = (p - r.start).min(s.len());
        return (r.start as isize + delta) as usize + into;
    }
    (p as isize + delta) as usize
}

/// Zero-width diagnostics underline the next word (or char).
fn widen_diag(text: &str, r: Range<usize>) -> Range<usize> {
    let start = floor_char(text, r.start.min(text.len()));
    let mut end = floor_char(text, r.end.min(text.len()));
    if end <= start {
        end = text[start..]
            .char_indices()
            .find(|(_, ch)| !(ch.is_alphanumeric() || *ch == '_' || *ch == '$'))
            .map_or(text.len(), |(i, _)| start + i.max(1))
            .min(text.len());
        end = ceil_char(text, end);
    }
    start..end
}

fn class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        2
    } else if c.is_whitespace() {
        0
    } else {
        1
    }
}

fn word_left(text: &str, i: usize) -> usize {
    let mut idx = i;
    let mut iter = text[..i].char_indices().rev();
    let mut first = None;
    for (j, c) in iter.by_ref() {
        if c == ' ' || c == '\t' {
            idx = j;
        } else {
            first = Some((j, c));
            break;
        }
    }
    let Some((j, c)) = first else { return idx };
    if c == '\n' {
        return if idx == i { j } else { idx };
    }
    let k = class(c);
    idx = j;
    for (j, c) in iter {
        if c != '\n' && class(c) == k {
            idx = j;
        } else {
            break;
        }
    }
    idx
}

fn word_right(text: &str, i: usize) -> usize {
    let mut idx = i;
    let mut iter = text[i..].char_indices().map(|(j, c)| (i + j, c));
    let mut first = None;
    for (j, c) in iter.by_ref() {
        if c == ' ' || c == '\t' {
            idx = j + c.len_utf8();
        } else {
            first = Some((j, c));
            break;
        }
    }
    let Some((j, c)) = first else { return idx };
    if c == '\n' {
        return if idx == i { j + 1 } else { idx };
    }
    let k = class(c);
    idx = j + c.len_utf8();
    for (j, c) in iter {
        if c != '\n' && class(c) == k {
            idx = j + c.len_utf8();
        } else {
            break;
        }
    }
    idx
}

/// The identifier around `i` (a PHP variable keeps its `$`).
fn word_at(text: &str, i: usize) -> Range<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let start = text[..i]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(i, |(j, _)| j);
    let end = text[i..]
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map_or(text.len(), |(j, _)| i + j);
    let start = if text[..start].ends_with('$') {
        start - 1
    } else {
        start
    };
    start..end
}

fn is_whole_word(text: &str, r: &Range<usize>) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    !text[..r.start].chars().next_back().is_some_and(is_word)
        && !text[r.end..].chars().next().is_some_and(is_word)
}

fn prev_boundary(text: &str, i: usize) -> usize {
    text[..i]
        .chars()
        .next_back()
        .map_or(i, |c| i - c.len_utf8())
}

fn next_boundary(text: &str, i: usize) -> usize {
    text[i..].chars().next().map_or(i, |c| i + c.len_utf8())
}

fn floor_char(text: &str, mut i: usize) -> usize {
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char(text: &str, mut i: usize) -> usize {
    while i < text.len() && !text.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Anchor position for popups (below the cursor).
pub fn popup_anchor(rect: Option<Rect>) -> Option<Pos2> {
    rect.map(|r| r.left_bottom() + vec2(0.0, 2.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_pos_through_edits() {
        let edits = vec![(2..2, "XX".to_owned()), (5..8, String::new())];
        assert_eq!(map_pos(0, &edits), 0);
        assert_eq!(map_pos(2, &edits), 4); // insertion at p pushes it right
        assert_eq!(map_pos(6, &edits), 7); // inside a deletion: its start
        assert_eq!(map_pos(9, &edits), 8);
    }

    fn doc(text: &str) -> OpenDoc {
        let mut d = Document::new_untitled();
        d.text = text.to_owned();
        OpenDoc::new(d)
    }

    #[test]
    fn multi_cursor_typing_and_single_undo_step() {
        let set = EditorSettings::default();
        let mut od = doc("a\nb\nc");
        od.sels = vec![Sel::caret(0)];
        od.add_caret(1);
        od.add_caret(1);
        assert_eq!(od.selection_count(), 3);
        let mut out = EditorOutput::default();
        od.type_text("x", &set, &mut out);
        od.type_text("y", &set, &mut out);
        assert_eq!(od.doc.text, "xya\nxyb\nxyc");
        od.delete(false, false, &set);
        assert_eq!(od.doc.text, "xa\nxb\nxc");
        od.undo(); // deleting is its own step
        assert_eq!(od.doc.text, "xya\nxyb\nxyc");
        od.undo(); // the typing was coalesced
        assert_eq!(od.doc.text, "a\nb\nc");
        od.redo();
        assert_eq!(od.doc.text, "xya\nxyb\nxyc");
    }

    #[test]
    fn brackets_enter_and_occurrences() {
        let set = EditorSettings::default();
        let mut od = doc("if ($a) ");
        od.sels = vec![Sel::caret(8)];
        let mut out = EditorOutput::default();
        od.type_text("{", &set, &mut out);
        assert_eq!(od.doc.text, "if ($a) {}");
        od.newline(&set, false);
        let unit = " ".repeat(set.tab_size);
        assert_eq!(od.doc.text, format!("if ($a) {{\n{unit}\n}}"));
        assert_eq!(od.cursor_byte(), 10 + set.tab_size);

        let mut od = doc("$a = $a + $ab;");
        od.sels = vec![Sel::caret(1)];
        od.select_all_occurrences();
        assert_eq!(od.selection_count(), 2); // whole word: not `$ab`
        od.paste("$b");
        assert_eq!(od.doc.text, "$b = $b + $ab;");
    }

    #[test]
    fn line_ops_and_paste_distribution() {
        let set = EditorSettings::default();
        let mut od = doc("one\ntwo");
        od.sels = vec![Sel::caret(1)];
        od.duplicate_line();
        assert_eq!(od.doc.text, "one\none\ntwo");
        assert_eq!(od.cursor_byte(), 5);
        od.toggle_comment();
        assert_eq!(od.doc.text, "one\n// one\ntwo");
        od.delete_line();
        assert_eq!(od.doc.text, "one\n// one");
        od.sels = vec![Sel::caret(0), Sel::caret(4)];
        od.paste("A\nB\n");
        assert_eq!(od.doc.text, "Aone\nB// one");
        od.sels = vec![Sel {
            anchor: 0,
            head: od.doc.text.len(),
        }];
        od.indent(&set);
        assert!(od.doc.text.starts_with("    Aone\n    B"));
        od.outdent(&set);
        assert_eq!(od.doc.text, "Aone\nB// one");
    }

    #[test]
    fn word_motions() {
        let t = "$foo->bar(1);  baz";
        assert_eq!(word_right(t, 0), 1);
        assert_eq!(word_right(t, 1), 4);
        assert_eq!(word_left(t, 18), 15);
        assert_eq!(word_at(t, 2), 0..4);
        assert_eq!(word_at(t, 7), 6..9);
    }
}
