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
use phorge_syntax::{HighlightKind, HighlightSpan, OutlineItem, SyntaxTree};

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
    /// The user typed `(` or `,`: show parameter hints.
    pub signature_trigger: bool,
    /// Tab after a template abbreviation: its byte range.
    pub expand_template: Option<Range<usize>>,
}

pub struct EditorStyle<'a> {
    pub theme: &'a Theme,
    pub settings: &'a EditorSettings,
    /// 1-based lines with a breakpoint.
    /// 1-based line -> condition (empty = unconditional).
    pub breakpoints: Option<&'a std::collections::BTreeMap<usize, String>>,
    /// 1-based line where the debugger is paused.
    pub exec_line: Option<usize>,
    /// Lines changed since the last commit (1-based).
    pub git_marks: Option<&'a std::collections::HashMap<usize, LineChange>>,
    /// Git blame label per line (0-based), shown in the gutter.
    pub blame: Option<&'a [String]>,
    /// Inlay hints for the current text: (byte, label), sorted.
    pub inlay_hints: Option<&'a [(usize, String)]>,
    /// Test coverage of this file: 1-based line -> hits.
    pub coverage: Option<&'a std::collections::BTreeMap<usize, u32>>,
    /// Background tint per 0-based line (merge conflicts).
    pub line_backgrounds: Option<&'a std::collections::HashMap<usize, Color32>>,
    /// Whether a word is a live template abbreviation here (Tab expands it).
    pub is_template: Option<&'a dyn Fn(&str) -> bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineChange {
    Added,
    Modified,
    /// Lines were removed just below this one.
    Deleted,
}

/// One visual row: a whole line, or one wrapped segment of it.
#[derive(Debug, Clone, Copy)]
struct Row {
    line: usize,
    start: usize,
    end: usize,
    /// The lines after this one are folded away.
    folded: bool,
}

/// A foldable region: lines `first + 1 ..= last` can be hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fold {
    /// Byte of the opening bracket or comment, identifying the region.
    anchor: usize,
    first: usize,
    last: usize,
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
    /// PHPStan / Psalm findings.
    pub analysis_diags: Vec<Diag>,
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
    rows: Vec<Row>,
    rows_key: Option<(i32, usize, u64, usize)>,
    /// Wrap width in columns (0 = no wrap).
    wrap_cols: usize,
    folds: Vec<Fold>,
    /// Anchors of folded regions.
    folded: std::collections::BTreeSet<usize>,
    fold_gen: u64,
    /// An expanded live template whose fields Tab walks through.
    snippet: Option<SnippetSession>,
}

/// Tab stops of an expanded snippet, kept in step with edits.
#[derive(Debug, Clone)]
struct SnippetSession {
    stops: Vec<Vec<Range<usize>>>,
    current: usize,
}

impl OpenDoc {
    pub fn new(doc: Document) -> Self {
        let lang = doc
            .path
            .as_deref()
            .and_then(phorge_syntax::Lang::from_path)
            .or_else(|| doc.is_php().then_some(phorge_syntax::Lang::Php));
        let syntax = lang.map(|l| SyntaxTree::new(l, &doc.text));
        let mut this = Self {
            doc,
            syntax,
            spans: Vec::new(),
            analysed: None,
            outline: Vec::new(),
            syntax_errors: Vec::new(),
            lsp_diags: Vec::new(),
            lint_diags: Vec::new(),
            analysis_diags: Vec::new(),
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
            rows: Vec::new(),
            rows_key: None,
            wrap_cols: 0,
            folds: Vec::new(),
            folded: std::collections::BTreeSet::new(),
            fold_gen: 0,
            snippet: None,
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
            .chain(&self.analysis_diags)
    }

    /// Kept for callers that replace diagnostics; painting reads them live.
    pub fn diags_changed(&mut self) {}

    /// Recomputes outline and syntax errors.
    pub fn refresh_structure(&mut self) {
        let Some(syntax) = &self.syntax else {
            // Config files, scripts and Markdown: a lexer-level outline.
            if let Some(name) = self
                .doc
                .path
                .as_deref()
                .and_then(std::path::Path::file_name)
            {
                self.outline =
                    phorge_syntax::outline_by_name(&name.to_string_lossy(), &self.doc.text);
            }
            return;
        };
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
        } else if let Some(spans) = self
            .doc
            .path
            .as_deref()
            .and_then(std::path::Path::file_name)
            .and_then(|n| phorge_syntax::highlight_by_name(&n.to_string_lossy(), &self.doc.text))
        {
            self.spans = spans;
        }
        self.folds = compute_folds(&self.doc.text, &self.spans, &self.lines);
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
        self.snippet = None;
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
        if let Some(mut session) = self.snippet.take() {
            let mut sorted = edits.to_vec();
            sorted.sort_by_key(|(r, _)| (r.start, r.end));
            let current = session.current;
            let mapped: Option<Vec<Vec<Range<usize>>>> = session
                .stops
                .iter()
                .enumerate()
                .map(|(i, rs)| {
                    rs.iter()
                        .map(|r| map_snippet_range(r, &sorted, i == current))
                        .collect()
                })
                .collect();
            if let Some(stops) = mapped {
                session.stops = stops;
                self.snippet = Some(session);
            }
        }
        if !self.folded.is_empty() {
            let mut sorted = edits.to_vec();
            sorted.sort_by_key(|(r, _)| (r.start, r.end));
            self.folded = self.folded.iter().map(|&a| map_pos(a, &sorted)).collect();
        }
        self.doc.mark_changed();
        self.ensure_lines();
    }

    // ----- live templates -------------------------------------------------------------

    /// The abbreviation right before a single empty caret, if it is one.
    fn template_before_caret(
        &self,
        is_template: Option<&dyn Fn(&str) -> bool>,
    ) -> Option<Range<usize>> {
        let is_template = is_template?;
        let p = self.primary();
        if self.sels.len() != 1 || !p.is_empty() {
            return None;
        }
        let text = &self.doc.text[..p.head];
        let start = text
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '@'))
            .last()
            .map_or(p.head, |(i, _)| i);
        let word = &text[start..];
        (!word.is_empty() && is_template(word)).then_some(start..p.head)
    }

    /// Replaces `range` with an expanded snippet and selects its first field.
    pub fn insert_snippet(
        &mut self,
        range: Range<usize>,
        body: &str,
        settings: &EditorSettings,
        var: &dyn Fn(&str) -> Option<String>,
    ) {
        self.ensure_lines();
        let line = self.line_range(self.line_of(range.start));
        let indent: String = self.doc.text[line]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let exp = phorge_core::snippet::expand(body, &indent, &Self::indent_unit(settings), var);
        let stops = exp.stops.clone();
        let mut base = 0;
        self.commit(&[(range, exp.text)], EditKind::Other, |starts, _| {
            base = starts.first().copied().unwrap_or(0);
            vec![Sel::caret(base)]
        });
        let stops: Vec<Vec<Range<usize>>> = stops
            .into_iter()
            .map(|rs| {
                rs.into_iter()
                    .map(|r| r.start + base..r.end + base)
                    .collect()
            })
            .collect();
        self.snippet = Some(SnippetSession { stops, current: 0 });
        self.select_snippet_stop();
        self.reveal = Some(None);
        self.sync();
    }

    fn select_snippet_stop(&mut self) {
        let Some(session) = &self.snippet else { return };
        let Some(ranges) = session.stops.get(session.current) else {
            return;
        };
        self.sels = ranges
            .iter()
            .map(|r| Sel {
                anchor: r.start,
                head: r.end,
            })
            .collect();
        edit::normalize(&mut self.sels);
        // The last stop is the final caret: the session ends there.
        if session.current + 1 >= session.stops.len() {
            self.snippet = None;
        }
    }

    fn snippet_step(&mut self, dir: isize) {
        if let Some(s) = &mut self.snippet {
            s.current = s
                .current
                .saturating_add_signed(dir)
                .min(s.stops.len().saturating_sub(1));
        }
        self.select_snippet_stop();
    }

    // ----- visual rows: folding and soft wrap ----------------------------------------

    /// Rebuilds the visual rows if text, folds or wrap width changed.
    fn ensure_rows(&mut self) {
        self.sync();
        // A caret inside a folded region unfolds it.
        let heads: Vec<usize> = self.sels.iter().map(|s| self.line_of(s.head)).collect();
        let keep: std::collections::BTreeSet<usize> = self
            .folds
            .iter()
            .filter(|f| self.folded.contains(&f.anchor))
            .filter(|f| !heads.iter().any(|&h| h > f.first && h <= f.last))
            .map(|f| f.anchor)
            .collect();
        if keep != self.folded {
            self.folded = keep;
            self.fold_gen += 1;
        }
        let key = (
            self.doc.version,
            self.doc.text.len(),
            self.fold_gen,
            self.wrap_cols,
        );
        if self.rows_key == Some(key) {
            return;
        }
        self.rows_key = Some(key);
        let hidden: std::collections::BTreeMap<usize, usize> = self
            .folds
            .iter()
            .filter(|f| self.folded.contains(&f.anchor))
            .map(|f| (f.first, f.last))
            .collect();
        self.rows.clear();
        let mut line = 0;
        while line < self.lines.len() {
            let r = self.line_range(line);
            for seg in wrap_segments(&self.doc.text[r.clone()], self.wrap_cols) {
                self.rows.push(Row {
                    line,
                    start: r.start + seg.start,
                    end: r.start + seg.end,
                    folded: false,
                });
            }
            match hidden.get(&line) {
                Some(&last) => {
                    if let Some(row) = self.rows.last_mut() {
                        row.folded = true;
                    }
                    line = last + 1;
                }
                None => line += 1,
            }
        }
    }

    fn row_of(&self, byte: usize) -> usize {
        self.rows
            .partition_point(|r| r.start <= byte)
            .saturating_sub(1)
    }

    /// Byte at char column `col` of a row (kept on the row when wrapped).
    fn byte_in_row(&self, row: Row, col: usize) -> usize {
        let seg = &self.doc.text[row.start..row.end];
        let n = seg.chars().count();
        let wrapped = row.end != self.line_range(row.line).end;
        let col = if wrapped {
            col.min(n.saturating_sub(1))
        } else {
            col.min(n)
        };
        row.start + char_to_byte(seg, col)
    }

    pub fn toggle_fold_line(&mut self, line: usize) {
        if let Some(f) = self.folds.iter().find(|f| f.first == line).copied() {
            if !self.folded.remove(&f.anchor) {
                self.fold(f);
            }
            self.fold_gen += 1;
        }
    }

    fn fold(&mut self, f: Fold) {
        self.folded.insert(f.anchor);
        // Carets inside move to the end of the header line.
        let end = self.line_range(f.first).end;
        for s in &mut self.sels {
            let l = self
                .lines
                .partition_point(|&st| st <= s.head)
                .saturating_sub(1);
            if l > f.first && l <= f.last {
                *s = Sel::caret(end);
            }
        }
        edit::normalize(&mut self.sels);
        self.fold_gen += 1;
    }

    /// Folds the innermost region around the caret.
    pub fn fold_at_caret(&mut self) {
        self.ensure_rows();
        let l = self.line_of(self.primary().head);
        let inner = self
            .folds
            .iter()
            .filter(|f| f.first <= l && l <= f.last + 1 && !self.folded.contains(&f.anchor))
            .min_by_key(|f| f.last - f.first)
            .copied();
        if let Some(f) = inner {
            self.fold(f);
        }
    }

    pub fn unfold_at_caret(&mut self) {
        self.ensure_rows();
        let l = self.line_of(self.primary().head);
        let hit = self
            .folds
            .iter()
            .filter(|f| self.folded.contains(&f.anchor) && f.first <= l && l <= f.last + 1)
            .min_by_key(|f| f.last - f.first)
            .copied();
        if let Some(f) = hit {
            self.folded.remove(&f.anchor);
            self.fold_gen += 1;
        }
    }

    pub fn fold_all(&mut self) {
        self.ensure_rows();
        let l = self.line_of(self.primary().head);
        // Keep the caret visible: put it on its outermost region's header.
        if let Some(outer) = self
            .folds
            .iter()
            .filter(|f| f.first < l && l <= f.last)
            .max_by_key(|f| f.last - f.first)
        {
            self.sels = vec![Sel::caret(self.line_range(outer.first).end)];
        }
        let all: Vec<Fold> = self.folds.clone();
        for f in all {
            self.fold(f);
        }
    }

    pub fn unfold_all(&mut self) {
        self.folded.clear();
        self.fold_gen += 1;
    }

    /// Moves the lines of every selection up (`-1`) or down (`1`).
    pub fn move_lines(&mut self, dir: isize) {
        self.ensure_lines();
        let mut blocks: Vec<(usize, usize)> = Vec::new();
        for (a, b) in self.sel_blocks() {
            match blocks.last_mut() {
                Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
                _ => blocks.push((a, b)),
            }
        }
        let n = self.lines.len();
        if blocks.is_empty()
            || (dir < 0 && blocks[0].0 == 0)
            || (dir > 0 && blocks.last().is_some_and(|b| b.1 + 1 >= n))
        {
            return;
        }
        let text = &self.doc.text;
        let mut edits = Vec::new();
        let mut shifts: Vec<(Range<usize>, isize)> = Vec::new();
        for &(a, b) in &blocks {
            let block = self.block_range((a, b));
            if dir < 0 {
                let other = self.line_range(a - 1);
                let new = format!(
                    "{}
{}",
                    &text[block.clone()],
                    &text[other.clone()]
                );
                shifts.push((block.start..block.end + 1, -((other.len() + 1) as isize)));
                edits.push((other.start..block.end, new));
            } else {
                let other = self.line_range(b + 1);
                let new = format!(
                    "{}
{}",
                    &text[other.clone()],
                    &text[block.clone()]
                );
                shifts.push((block.start..block.end + 1, (other.len() + 1) as isize));
                edits.push((block.start..other.end, new));
            }
        }
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .map(|s| {
                let d = shifts
                    .iter()
                    .find(|(r, _)| r.contains(&s.head) || r.contains(&s.anchor))
                    .map_or(0, |(_, d)| *d);
                let m = |p: usize| p.saturating_add_signed(d);
                Sel {
                    anchor: m(s.anchor),
                    head: m(s.head),
                }
            })
            .collect();
        self.commit(&edits, EditKind::Other, |_, _| sels);
        self.reveal = Some(None);
        self.sync();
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

    /// Toggles the line comment (`//`, `#`, `--`… for the file's language)
    /// on every line touched by a selection.
    pub fn toggle_comment(&mut self) {
        self.ensure_lines();
        let marker = self
            .doc
            .path
            .as_deref()
            .and_then(std::path::Path::file_name)
            .and_then(|n| phorge_syntax::line_comment_for(&n.to_string_lossy()))
            .unwrap_or_else(|| "//".to_owned());
        let spaced = format!("{marker} ");
        let blocks = self.sel_blocks();
        let single_caret = self.sels.len() == 1 && self.primary().is_empty();
        let all_commented = blocks.iter().all(|&blk| {
            self.doc.text[self.block_range(blk)]
                .lines()
                .filter(|l| !l.trim().is_empty())
                .all(|l| l.trim_start().starts_with(marker.as_str()))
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
                    let n = if rest.starts_with(spaced.as_str()) {
                        spaced.len()
                    } else if rest.starts_with(marker.as_str()) {
                        marker.len()
                    } else {
                        0
                    };
                    if n > 0 {
                        edits.push((at..at + n, String::new()));
                    }
                } else if !l.trim().is_empty() {
                    edits.push((at..at, spaced.clone()));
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
        if single == Some('$')
            || self.typed_trigger()
            || single.is_some_and(|c| self.word_trigger(c))
        {
            out.completion_trigger = true;
        }
        if matches!(single, Some('(' | ',')) {
            out.signature_trigger = true;
        }
    }

    /// Completion as you type: a letter of a word (not in a comment or a
    /// string), or `.` in JavaScript / TypeScript.
    fn word_trigger(&self, c: char) -> bool {
        let script = self.syntax.as_ref().is_some_and(|s| s.lang().is_script());
        if c == '.' {
            return script;
        }
        if !(c.is_alphabetic() || c == '_') {
            return false;
        }
        let cur = self.cursor_byte();
        let in_text = self.spans.iter().any(|s| {
            s.start < cur
                && cur <= s.end
                && matches!(
                    s.kind,
                    phorge_syntax::HighlightKind::Comment | phorge_syntax::HighlightKind::String
                )
        });
        !in_text && (self.syntax.is_some() || self.doc.path.is_some())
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
        self.ensure_rows();
        if self
            .goal_cols
            .as_ref()
            .is_none_or(|g| g.len() != self.sels.len())
        {
            self.goal_cols = Some(
                self.sels
                    .iter()
                    .map(|s| {
                        let r = self.rows[self.row_of(s.head)];
                        self.doc.text[r.start..s.head.clamp(r.start, r.end)]
                            .chars()
                            .count()
                    })
                    .collect(),
            );
        }
        let goals = self.goal_cols.clone().unwrap_or_default();
        let last = self.rows.len() - 1;
        let sels: Vec<Sel> = self
            .sels
            .iter()
            .zip(&goals)
            .map(|(&s, &goal)| {
                let ri = self.row_of(s.head);
                let h = match ri.checked_add_signed(delta) {
                    Some(t) if t <= last => self.byte_in_row(self.rows[t], goal),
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

    fn on_key(
        &mut self,
        key: Key,
        m: Modifiers,
        settings: &EditorSettings,
        is_template: Option<&dyn Fn(&str) -> bool>,
        out: &mut EditorOutput,
    ) {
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
            Key::Tab if self.snippet.is_some() && !m.command => {
                self.snippet_step(if m.shift { -1 } else { 1 })
            }
            Key::Tab if m.shift => self.outdent(settings),
            Key::Tab if self.template_before_caret(is_template).is_some() => {
                out.expand_template = self.template_before_caret(is_template);
            }
            Key::Tab => self.indent(settings),
            Key::Escape => {
                self.snippet = None;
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

    fn handle_events(
        &mut self,
        ui: &Ui,
        settings: &EditorSettings,
        is_template: Option<&dyn Fn(&str) -> bool>,
        out: &mut EditorOutput,
    ) {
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
                } => self.on_key(key, modifiers, settings, is_template, out),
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
            self.handle_events(ui, style.settings, style.is_template, &mut out);
        }
        self.sync();
        // Leaving the current field ends the template session.
        if let Some(session) = &self.snippet {
            let head = self.primary().head;
            let inside = session
                .stops
                .get(session.current)
                .is_some_and(|rs| rs.iter().any(|r| r.start <= head && head <= r.end));
            if !inside {
                self.snippet = None;
            }
        }

        let settings = style.settings;
        let colors = &style.theme.ui;
        let font = FontId::monospace(settings.font_size);
        let char_w = ui.fonts(|f| f.glyph_width(&font, '0'));
        let row_h = ui.fonts(|f| f.row_height(&font));
        let n_lines = self.lines.len();
        let gutter_w = if settings.line_numbers {
            (n_lines.to_string().len().max(3) as f32 + 3.5) * char_w
        } else {
            char_w * 3.0
        };
        let blame_w = style.blame.map_or(0.0, |b| {
            (b.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32 + 1.0) * char_w
        });
        let gutter_w = gutter_w + blame_w;
        let text_left = gutter_w + 8.0;
        self.wrap_cols = if settings.word_wrap {
            (((ui.available_width() - text_left - 20.0) / char_w).floor() as usize).max(20)
        } else {
            0
        };
        self.ensure_rows();
        let n_rows = self.rows.len().max(1);
        let bracket = matching_bracket(&self.doc.text, &self.spans, self.primary().head);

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
            hints: style.inlay_hints.unwrap_or(&[]),
        };

        let mut ctrl_click = false;
        let mut caret_rect = None;
        let scroll = ScrollArea::both()
            .id_salt(("scroll", self.doc.id))
            .auto_shrink([false, false]);
        scroll.show_viewport(ui, |ui, viewport| {
            let width = if self.wrap_cols > 0 {
                ui.available_width()
            } else {
                (text_left + (self.longest_line as f32 + 4.0) * char_w).max(ui.available_width())
            };
            let content = vec2(
                width,
                n_rows as f32 * row_h + (ui.available_height() * 0.5).max(row_h * 4.0),
            );
            let (rect, _) = ui.allocate_exact_size(content, Sense::hover());
            let origin = rect.min;
            let text_x = origin.x + text_left;
            let visible = viewport.translate(origin.to_vec2());
            let first = ((viewport.min.y / row_h).floor().max(0.0) as usize).min(n_rows - 1);
            let last = ((viewport.max.y / row_h).ceil() as usize).min(self.rows.len());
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
            let row_at =
                |p: Pos2| (((p.y - origin.y) / row_h).floor().max(0.0) as usize).min(n_rows - 1);
            let hit = |me: &Self, ui: &Ui, p: Pos2| -> usize {
                let Some(row) = me.rows.get(row_at(p)).copied() else {
                    return me.doc.text.len();
                };
                let galley =
                    ui.fonts(|f| f.layout_job(paint.job(&me.doc.text, row.start..row.end)));
                let d = galley
                    .cursor_from_pos(vec2(p.x - text_x, row_h * 0.5))
                    .index;
                let ci = paint.text_col(&me.doc.text, &(row.start..row.end), d);
                me.byte_in_row(row, ci)
            };
            let col_at = |p: Pos2| ((p.x - text_x) / char_w).round().max(0.0) as usize;
            let line_at = |me: &Self, p: Pos2| me.rows.get(row_at(p)).map_or(0, |r| r.line);
            let in_gutter = pos.is_some_and(|p| p.x < visible.left() + gutter_w);
            let in_fold_zone = pos.is_some_and(|p| p.x >= visible.left() + gutter_w - char_w * 1.5);
            if let Some(p) = pos.filter(|_| in_gutter) {
                if pressed && resp.hovered() {
                    let row = self.rows.get(row_at(p)).copied();
                    let line = row.map_or(0, |r| r.line);
                    let starts_line = row.is_some_and(|r| r.start == self.lines[r.line]);
                    if in_fold_zone && starts_line && self.folds.iter().any(|f| f.first == line) {
                        self.toggle_fold_line(line);
                    } else {
                        out.gutter_click = Some(line + 1);
                    }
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
                            line: line_at(self, p),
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
                            let (l2, c2) = (line_at(self, p), col_at(p));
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
                    let l = line_at(self, p);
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
            // Clicks may have moved carets into folded lines.
            self.ensure_rows();
            let last = last.min(self.rows.len());
            let first = first.min(last);

            // ----- painting -----
            let painter = ui.painter_at(visible);
            let primary = self.primary();
            let primary_line = self.line_of(primary.head);
            let focused = resp.has_focus();
            let sel_color = c32(colors.selection);
            let caret_color = c32(colors.text);
            let muted = c32(colors.text_muted);

            if settings.ruler_column > 0 && self.wrap_cols == 0 {
                let x = text_x + settings.ruler_column as f32 * char_w;
                painter.line_segment(
                    [pos2(x, visible.top()), pos2(x, visible.bottom())],
                    Stroke::new(1.0_f32, c32(colors.border)),
                );
            }
            for ri in first..last {
                let row = self.rows[ri];
                let line = row.line;
                let y = origin.y + ri as f32 * row_h;
                let r = row.start..row.end;
                let line_end = self.line_range(line).end;
                let last_segment = row.end == line_end;
                let galley = ui.fonts(|f| f.layout_job(paint.job(&self.doc.text, r.clone())));
                let x_of = |byte: usize| -> f32 {
                    let ci = paint.display_index(&self.doc.text, &r, byte);
                    text_x + galley.pos_from_cursor(CCursor::new(ci)).min.x
                };
                if let Some(bg) = style.line_backgrounds.and_then(|b| b.get(&line)) {
                    painter.rect_filled(
                        Rect::from_x_y_ranges(visible.x_range(), y..=y + row_h),
                        0.0,
                        *bg,
                    );
                }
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
                    if sr.end > r.end && last_segment {
                        x1 += char_w * 0.5; // the newline is selected too
                    }
                    painter.rect_filled(
                        Rect::from_x_y_ranges(x0..=x1, y..=y + row_h),
                        0.0,
                        sel_color,
                    );
                }
                if let Some((a, b)) = bracket {
                    for at in [a, b] {
                        if r.contains(&at) {
                            let x0 = x_of(at);
                            let x1 = x_of(next_boundary(&self.doc.text, at).min(r.end).max(at + 1));
                            painter.rect_stroke(
                                Rect::from_x_y_ranges(
                                    x0..=x1.max(x0 + char_w),
                                    y + 1.0..=y + row_h - 1.0,
                                ),
                                2.0,
                                Stroke::new(1.0_f32, accent),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                }
                let text_w = galley.size().x;
                painter.galley(pos2(text_x, y), galley.clone(), c32(colors.text));
                if row.folded {
                    let at = pos2(text_x + text_w + char_w, y + 1.0);
                    let label = Rect::from_min_size(at, vec2(char_w * 3.5, row_h - 2.0));
                    painter.rect_filled(label, 3.0, muted.gamma_multiply(0.25));
                    painter.text(
                        label.center(),
                        Align2::CENTER_CENTER,
                        "...",
                        font.clone(),
                        muted,
                    );
                }
                for s in &self.sels {
                    let on_row = if last_segment {
                        (r.start..=r.end).contains(&s.head)
                    } else {
                        r.contains(&s.head)
                    };
                    if on_row && self.line_of(s.head) == line {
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
            for ri in first..last {
                let row = self.rows[ri];
                let line = row.line;
                if row.start != self.lines[line] {
                    continue; // wrapped continuation row
                }
                let y = origin.y + ri as f32 * row_h;
                if settings.line_numbers {
                    painter.text(
                        pos2(gx + gutter_w - char_w * 1.5, y),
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
                if let Some(label) = style.blame.and_then(|b| b.get(line)) {
                    painter.text(
                        pos2(gx + char_w * 1.8, y),
                        Align2::LEFT_TOP,
                        label,
                        font.clone(),
                        muted,
                    );
                }
                if self.folds.iter().any(|f| f.first == line) {
                    let folded = self
                        .rows
                        .get(ri..)
                        .and_then(|rs| rs.iter().take_while(|r| r.line == line).last())
                        .is_some_and(|r| r.folded);
                    let (cx, cy, h) = (gx + gutter_w - char_w * 0.7, y + row_h * 0.5, row_h * 0.22);
                    let tri = if folded {
                        vec![
                            pos2(cx - h * 0.6, cy - h),
                            pos2(cx + h * 0.8, cy),
                            pos2(cx - h * 0.6, cy + h),
                        ]
                    } else {
                        vec![
                            pos2(cx - h, cy - h * 0.6),
                            pos2(cx + h, cy - h * 0.6),
                            pos2(cx, cy + h * 0.8),
                        ]
                    };
                    painter.add(egui::Shape::convex_polygon(
                        tri,
                        c32(colors.gutter),
                        Stroke::NONE,
                    ));
                }
                if let Some(c) = marker.get(&line) {
                    painter.circle_filled(
                        pos2(gx + char_w * 0.6, y + row_h * 0.5),
                        char_w * 0.3,
                        *c,
                    );
                }
                if let Some(cond) = style.breakpoints.and_then(|b| b.get(&(line + 1))) {
                    let red = Color32::from_rgb(0xdb, 0x4b, 0x4b);
                    let c = pos2(gx + char_w * 0.9, y + row_h * 0.5);
                    painter.circle_filled(c, row_h * 0.3, red);
                    if !cond.trim().is_empty() {
                        // Conditional: a "?" mark on the dot.
                        painter.text(
                            c,
                            Align2::CENTER_CENTER,
                            "?",
                            FontId::proportional(row_h * 0.55),
                            Color32::WHITE,
                        );
                    }
                }
                if let Some(hits) = style.coverage.and_then(|c| c.get(&(line + 1))) {
                    let color = if *hits > 0 {
                        Color32::from_rgb(0x4c, 0xa0, 0x5c)
                    } else {
                        Color32::from_rgb(0xc8, 0x4c, 0x4c)
                    };
                    painter.rect_filled(
                        Rect::from_x_y_ranges(gx + 1.0..=gx + 4.0, y..=y + row_h),
                        0.0,
                        color,
                    );
                }
                if let Some(kind) = style.git_marks.and_then(|m| m.get(&(line + 1))) {
                    let color = match kind {
                        LineChange::Added => Color32::from_rgb(0x6a, 0xb0, 0x4c),
                        LineChange::Modified => Color32::from_rgb(0x5c, 0x9c, 0xd0),
                        LineChange::Deleted => Color32::from_rgb(0xd0, 0x5c, 0x5c),
                    };
                    let x = gx + gutter_w - 3.0;
                    let ys = if *kind == LineChange::Deleted {
                        y + row_h - 2.0..=y + row_h + 2.0
                    } else {
                        y..=y + row_h
                    };
                    painter.rect_filled(Rect::from_x_y_ranges(x..=x + 3.0, ys), 0.0, color);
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
                let ri = self.row_of(primary.head);
                let y = origin.y + ri as f32 * row_h;
                let ci = self.rows.get(ri).map_or(0, |r| {
                    self.doc.text[r.start..primary.head.clamp(r.start, r.end)]
                        .chars()
                        .count()
                }) as f32;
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
    /// Inlay hints (byte, label), sorted by byte.
    hints: &'a [(usize, String)],
}

impl LinePaint<'_> {
    /// Hints shown in `line`: those inside it, plus those at its end when
    /// it ends a text line (so wrapped rows do not show them twice).
    fn hints_in(&self, text: &str, line: &Range<usize>) -> &[(usize, String)] {
        let at_eol = text.as_bytes().get(line.end).is_none_or(|b| *b == b'\n');
        let a = self.hints.partition_point(|(p, _)| *p < line.start);
        let b = self
            .hints
            .partition_point(|(p, _)| *p < line.end || (at_eol && *p == line.end));
        &self.hints[a..b.max(a)]
    }

    /// Display (galley) char index of the caret position `byte` in `line`:
    /// text chars plus the hints shown before it.
    fn display_index(&self, text: &str, line: &Range<usize>, byte: usize) -> usize {
        let byte = byte.clamp(line.start, line.end);
        let shift: usize = self
            .hints_in(text, line)
            .iter()
            .filter(|(p, _)| *p <= byte)
            .map(|(_, l)| l.chars().count())
            .sum();
        text[line.start..byte].chars().count() + shift
    }

    /// Text char column (within `line`) of a display index.
    fn text_col(&self, text: &str, line: &Range<usize>, display: usize) -> usize {
        if self.hints_in(text, line).is_empty() {
            return display;
        }
        let mut col = 0;
        for (i, _) in text[line.clone()]
            .char_indices()
            .chain(std::iter::once((line.len(), ' ')))
        {
            if self.display_index(text, line, line.start + i) >= display {
                return col;
            }
            col += 1;
        }
        col.saturating_sub(1)
    }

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
        let hints = self.hints_in(text, &line);
        cuts.extend(hints.iter().map(|(p, _)| *p));
        cuts.retain(|&c| (ls..=le).contains(&c) && text.is_char_boundary(c));
        cuts.sort_unstable();
        cuts.dedup();
        let hint_format = TextFormat {
            font_id: FontId::monospace(self.font.size * 0.85),
            color: c32(self.theme.ui.text_muted),
            background: c32(self.theme.ui.text_muted).gamma_multiply(0.15),
            valign: egui::Align::Center,
            ..Default::default()
        };
        let mut next_hint = 0;
        let mut emit_hints = |job: &mut LayoutJob, at: usize| {
            while next_hint < hints.len() && hints[next_hint].0 <= at {
                if hints[next_hint].0 == at {
                    job.append(&hints[next_hint].1, 0.0, hint_format.clone());
                }
                next_hint += 1;
            }
        };
        let mut span_i = first_span;
        for w in cuts.windows(2) {
            let (a, b) = (w[0], w[1]);
            emit_hints(&mut job, a);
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
        emit_hints(&mut job, le);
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

/// Maps a snippet field through sorted edits. Typing at a field's edges
/// grows it when it is the current field; an edit straddling a field
/// boundary ends the session (`None`).
fn map_snippet_range(
    r: &Range<usize>,
    edits: &[(Range<usize>, String)],
    current: bool,
) -> Option<Range<usize>> {
    let (mut a, mut b) = (r.start as isize, r.end as isize);
    let mut delta: isize = 0;
    for (e, s) in edits {
        let d = s.len() as isize - e.len() as isize;
        let before = e.end < r.start || (e.end == r.start && (!e.is_empty() || !current));
        let after = e.start > r.end
            || (e.start == r.end && (!e.is_empty() || !current) && !(e.is_empty() && current));
        if before {
            delta += d;
        } else if after {
            break;
        } else if e.start >= r.start && e.end <= r.end {
            b += d;
        } else {
            return None;
        }
    }
    a += delta;
    b += delta;
    (a >= 0 && b >= a).then_some(a as usize..b as usize)
}

/// Splits a line into wrapped segments of at most `cols` characters,
/// breaking after a space when possible (byte ranges within `line`).
fn wrap_segments(line: &str, cols: usize) -> Vec<Range<usize>> {
    if cols == 0 || line.len() <= cols || line.chars().count() <= cols {
        return std::iter::once(0..line.len()).collect();
    }
    let mut out = Vec::new();
    let mut start = 0;
    while line[start..].chars().count() > cols {
        let limit = start + char_to_byte(&line[start..], cols);
        let brk = line[start..limit]
            .rfind(' ')
            .map(|i| start + i + 1)
            .filter(|&b| b > start + cols / 3)
            .unwrap_or(limit);
        out.push(start..brk);
        start = brk;
    }
    out.push(start..line.len());
    out
}

fn in_code(spans: &[HighlightSpan], i: usize) -> bool {
    let k = spans.partition_point(|s| s.end <= i);
    !spans.get(k).is_some_and(|s| {
        s.start <= i && matches!(s.kind, HighlightKind::String | HighlightKind::Comment)
    })
}

/// Foldable regions: multi-line bracket pairs and multi-line comments.
fn compute_folds(text: &str, spans: &[HighlightSpan], lines: &[usize]) -> Vec<Fold> {
    let line_of = |b: usize| lines.partition_point(|&s| s <= b).saturating_sub(1);
    let mut stack = Vec::new();
    let mut out: Vec<Fold> = Vec::new();
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'{' | b'[' | b'(' if in_code(spans, i) => stack.push(i),
            b'}' | b']' | b')' if in_code(spans, i) => {
                if let Some(o) = stack.pop() {
                    let (lo, lc) = (line_of(o), line_of(i));
                    if lc >= lo + 2 {
                        out.push(Fold {
                            anchor: o,
                            first: lo,
                            last: lc - 1,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    for s in spans.iter().filter(|s| s.kind == HighlightKind::Comment) {
        let (lo, le) = (line_of(s.start), line_of(s.end.saturating_sub(1)));
        if le > lo {
            out.push(Fold {
                anchor: s.start,
                first: lo,
                last: le,
            });
        }
    }
    // One region per header line: the largest.
    out.sort_by_key(|f| (f.first, std::cmp::Reverse(f.last)));
    out.dedup_by_key(|f| f.first);
    out
}

/// The bracket next to `pos` and its partner, skipping strings/comments.
fn matching_bracket(text: &str, spans: &[HighlightSpan], pos: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let candidates = [pos.checked_sub(1), Some(pos)];
    for at in candidates.into_iter().flatten() {
        let Some(&c) = b.get(at) else { continue };
        let (open, close, forward) = match c {
            b'(' => (b'(', b')', true),
            b'[' => (b'[', b']', true),
            b'{' => (b'{', b'}', true),
            b')' => (b'(', b')', false),
            b']' => (b'[', b']', false),
            b'}' => (b'{', b'}', false),
            _ => continue,
        };
        if !in_code(spans, at) {
            continue;
        }
        let mut depth = 0i32;
        let limit = 200_000;
        if forward {
            for (j, &x) in b.iter().enumerate().skip(at).take(limit) {
                if (x == open || x == close) && in_code(spans, j) {
                    depth += if x == open { 1 } else { -1 };
                    if depth == 0 {
                        return Some((at, j));
                    }
                }
            }
        } else {
            for j in (at.saturating_sub(limit)..=at).rev() {
                let x = b[j];
                if (x == open || x == close) && in_code(spans, j) {
                    depth += if x == close { 1 } else { -1 };
                    if depth == 0 {
                        return Some((j, at));
                    }
                }
            }
        }
        return None;
    }
    None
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
    fn folding_wrapping_and_rows() {
        let mut od = doc("function f() {\n    a();\n    b();\n}\nx;");
        od.ensure_rows();
        assert_eq!(od.rows.len(), 5);
        assert_eq!(od.folds.len(), 1);
        od.toggle_fold_line(0);
        od.ensure_rows();
        assert_eq!(od.rows.len(), 3); // header, closing brace, x;
        assert!(od.rows[0].folded);
        // Moving down from the header skips the hidden lines.
        od.sels = vec![Sel::caret(0)];
        od.move_vertical(1, false);
        assert_eq!(od.line_of(od.cursor_byte()), 3);
        // A caret placed inside unfolds the region.
        od.sels = vec![Sel::caret(17)];
        od.ensure_rows();
        assert_eq!(od.rows.len(), 5);
        // Soft wrap splits long lines, preferring spaces.
        assert_eq!(
            wrap_segments("aaaa bbbb cccc", 6),
            vec![0..5, 5..10, 10..14]
        );
        let mut od = doc("aaaa bbbb cccc\nz");
        od.wrap_cols = 6;
        od.ensure_rows();
        assert_eq!(od.rows.len(), 4);
        od.sels = vec![Sel::caret(1)];
        od.move_vertical(1, false);
        assert_eq!(od.cursor_byte(), 6);
    }

    #[test]
    fn move_lines_and_brackets() {
        let mut od = doc("a\nb\nc");
        od.sels = vec![Sel::caret(2)];
        od.move_lines(-1);
        assert_eq!(od.doc.text, "b\na\nc");
        assert_eq!(od.cursor_byte(), 0);
        od.move_lines(1);
        od.move_lines(1);
        assert_eq!(od.doc.text, "a\nc\nb");
        assert_eq!(od.cursor_byte(), 4);
        let t = "f(a, \")\", [1]);";
        let spans = [HighlightSpan {
            start: 5,
            end: 8,
            kind: HighlightKind::String,
        }];
        assert_eq!(matching_bracket(t, &spans, 1), Some((1, 13)));
        assert_eq!(matching_bracket(t, &spans, 13), Some((10, 12)));
    }

    #[test]
    fn inlay_hints_shift_display_columns() {
        let theme = phorge_config::builtin_themes().remove(0);
        let hints = vec![(4, "name: ".to_owned()), (11, "email: ".to_owned())];
        let paint = LinePaint {
            spans: &[],
            diags: &[],
            hits: &[],
            current: None,
            hit_bg: Color32::TRANSPARENT,
            current_bg: Color32::TRANSPARENT,
            font: FontId::monospace(12.0),
            theme: &theme,
            hints: &hints,
        };
        let text = "new(\"Ada\", \"a@b\")";
        let line = 0..text.len();
        // A caret at a hint's position is drawn after the hint.
        assert_eq!(paint.display_index(text, &line, 4), 4 + 6);
        assert_eq!(paint.display_index(text, &line, 3), 3);
        assert_eq!(paint.display_index(text, &line, 12), 12 + 6 + 7);
        // Clicking inside a hint lands at its position.
        assert_eq!(paint.text_col(text, &line, 6), 4);
        assert_eq!(paint.text_col(text, &line, 11), 5);
        let job = paint.job(text, line);
        let shown: String = job
            .sections
            .iter()
            .map(|s| &job.text[s.byte_range.clone()])
            .collect();
        assert_eq!(shown, "new(name: \"Ada\", email: \"a@b\")");
    }

    #[test]
    fn live_templates_expand_and_walk_fields() {
        let settings = EditorSettings::default();
        let unit = OpenDoc::indent_unit(&settings);
        let mut od = doc("<?php\n    fore");
        od.sels = vec![Sel::caret(od.doc.text.len())];
        let is_tpl = |w: &str| w == "fore";
        let range = od.template_before_caret(Some(&is_tpl)).unwrap();
        assert_eq!(&od.doc.text[range.clone()], "fore");
        od.insert_snippet(
            range,
            "foreach (${1:\\$items} as ${2:\\$item}) {\n\t$0\n}",
            &settings,
            &|_| None,
        );
        assert_eq!(
            od.doc.text,
            format!("<?php\n    foreach ($items as $item) {{\n    {unit}\n    }}")
        );
        let sel = od.selection_bytes();
        assert_eq!(&od.doc.text[sel], "$items");
        let mut out = EditorOutput::default();
        od.type_text("$users", &settings, &mut out);
        od.on_key(Key::Tab, Modifiers::NONE, &settings, None, &mut out);
        assert_eq!(&od.doc.text[od.selection_bytes()], "$item");
        od.on_key(Key::Tab, Modifiers::SHIFT, &settings, None, &mut out);
        assert_eq!(&od.doc.text[od.selection_bytes()], "$users");
        od.on_key(Key::Tab, Modifiers::NONE, &settings, None, &mut out);
        od.on_key(Key::Tab, Modifiers::NONE, &settings, None, &mut out);
        assert!(od.snippet.is_none());
        assert_eq!(od.line_of(od.cursor_byte()), 2);
        // Mirrors are edited together.
        let mut od = doc("");
        od.insert_snippet(0..0, "${1:a} = $1;", &settings, &|_| None);
        assert_eq!(od.selection_count(), 2);
        od.type_text("bb", &settings, &mut out);
        assert_eq!(od.doc.text, "bb = bb;");
        od.on_key(Key::Tab, Modifiers::NONE, &settings, None, &mut out);
        assert_eq!(od.cursor_byte(), od.doc.text.len());
        // Undo ends the session and restores the abbreviation-free text.
        od.undo();
        assert!(od.snippet.is_none());
    }

    #[test]
    fn builtin_templates_expand_cleanly() {
        let var = |n: &str| Some(format!("<{n}>"));
        for t in phorge_config::builtin_templates() {
            let e = phorge_core::snippet::expand(&t.body, "", "    ", &var);
            assert!(!e.text.is_empty() && !e.stops.is_empty(), "{}", t.abbr);
            assert!(!e.text.contains("${"), "{}: {}", t.abbr, e.text);
            for r in e.stops.iter().flatten() {
                assert!(
                    r.end <= e.text.len() && e.text.is_char_boundary(r.start),
                    "{}",
                    t.abbr
                );
            }
        }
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
