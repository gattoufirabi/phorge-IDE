//! The code editor view for one open document: syntax highlighting,
//! line-number gutter, diagnostics underlines, current-line highlight,
//! ruler, smart Enter/Tab, bracket auto-closing and line operations.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{
    Align, Color32, Event, FontId, Galley, Id, Key, Modifiers, Pos2, Rect, ScrollArea, Sense,
    Shape, Stroke, TextBuffer, TextEdit, Ui, Vec2, pos2, vec2,
};
use phorge_config::{EditorSettings, Theme};
use phorge_core::Document;
use phorge_core::text::{LineIndex, byte_to_char, char_to_byte};
use phorge_syntax::{HighlightSpan, OutlineItem, SyntaxTree};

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
}

pub struct EditorStyle<'a> {
    pub theme: &'a Theme,
    pub settings: &'a EditorSettings,
    /// Bumped whenever theme or fonts change, to invalidate cached layouts.
    pub generation: u64,
}

pub struct OpenDoc {
    pub doc: Document,
    syntax: Option<SyntaxTree>,
    spans: Vec<HighlightSpan>,
    analysed_hash: u64,
    pub outline: Vec<OutlineItem>,
    pub syntax_errors: Vec<Diag>,
    pub lsp_diags: Vec<Diag>,
    pub lint_diags: Vec<Diag>,
    diag_generation: u64,
    /// Last version sent to the language server.
    pub lsp_version: Option<i32>,
    /// Primary cursor (char index) and sorted selection, from the last frame.
    pub cursor: usize,
    pub selection: Range<usize>,
    /// Cursor/selection to apply on the next frame (programmatic moves).
    pending_cursor: Option<Range<usize>>,
    scroll_to_cursor: bool,
    pub request_focus: bool,
    /// Screen rect of the cursor last frame (anchors popups).
    pub cursor_rect: Option<Rect>,
    galley_cache: Option<(u64, Arc<Galley>)>,
    /// Find-bar matches (sorted byte ranges) and the focused one.
    search_hits: Vec<Range<usize>>,
    search_current: Option<usize>,
    search_generation: u64,
}

impl OpenDoc {
    pub fn new(doc: Document) -> Self {
        let syntax = doc.is_php().then(|| SyntaxTree::new_php(&doc.text));
        let mut this = Self {
            doc,
            syntax,
            spans: Vec::new(),
            analysed_hash: 0,
            outline: Vec::new(),
            syntax_errors: Vec::new(),
            lsp_diags: Vec::new(),
            lint_diags: Vec::new(),
            diag_generation: 0,
            lsp_version: None,
            cursor: 0,
            selection: 0..0,
            pending_cursor: None,
            scroll_to_cursor: false,
            request_focus: true,
            cursor_rect: None,
            galley_cache: None,
            search_hits: Vec::new(),
            search_current: None,
            search_generation: 0,
        };
        analyse(
            &mut this.syntax,
            &mut this.spans,
            &mut this.analysed_hash,
            &this.doc.text,
        );
        this.refresh_structure();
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

    pub fn diags_changed(&mut self) {
        self.diag_generation += 1;
    }

    /// Recomputes outline and syntax errors (cheap; done after edits).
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
        self.diag_generation += 1;
    }

    /// Sets the find-bar matches to paint.
    pub fn set_search_hits(&mut self, hits: Vec<Range<usize>>, current: Option<usize>) {
        if hits != self.search_hits || current != self.search_current {
            self.search_hits = hits;
            self.search_current = current;
            self.search_generation += 1;
        }
    }

    pub fn search_hits(&self) -> &[Range<usize>] {
        &self.search_hits
    }

    /// Selects a byte range and scrolls to it, without taking keyboard focus.
    pub fn select_bytes(&mut self, r: Range<usize>) {
        let (a, b) = (
            byte_to_char(&self.doc.text, r.start),
            byte_to_char(&self.doc.text, r.end),
        );
        self.set_cursor(a..b);
        self.scroll_to_cursor = true;
    }

    /// Selected text as bytes.
    pub fn selection_bytes(&self) -> Range<usize> {
        char_to_byte(&self.doc.text, self.selection.start)
            ..char_to_byte(&self.doc.text, self.selection.end)
    }

    /// Replaces the whole text (e.g. after replace-all or a rename),
    /// keeping the cursor near where it was.
    pub fn set_text(&mut self, text: String) {
        if text == self.doc.text {
            return;
        }
        let cursor = self.cursor.min(text.chars().count());
        self.doc.text = text;
        self.doc.mark_changed();
        self.refresh_structure();
        self.set_cursor(cursor..cursor);
    }

    pub fn syntax(&self) -> Option<&SyntaxTree> {
        self.syntax.as_ref()
    }

    pub fn cursor_byte(&self) -> usize {
        char_to_byte(&self.doc.text, self.cursor)
    }

    /// Moves the cursor to `byte` and scrolls it into view.
    pub fn goto_byte(&mut self, byte: usize) {
        let c = byte_to_char(&self.doc.text, byte);
        self.set_cursor(c..c);
        self.scroll_to_cursor = true;
        self.request_focus = true;
    }

    pub fn goto_line(&mut self, line: usize) {
        let idx = LineIndex::new(&self.doc.text);
        let byte = idx
            .line_start(line.min(idx.line_count().saturating_sub(1)))
            .unwrap_or(0);
        self.goto_byte(byte);
    }

    fn set_cursor(&mut self, sel: Range<usize>) {
        self.pending_cursor = Some(sel.clone());
        self.cursor = sel.end;
        self.selection = sel.start.min(sel.end)..sel.start.max(sel.end);
    }

    /// Replaces a char range and places the cursor at `cursor` (char index).
    pub fn replace_chars(&mut self, range: Range<usize>, with: &str, cursor: usize) {
        let text = &mut self.doc.text;
        let (a, b) = (
            char_to_byte(text, range.start),
            char_to_byte(text, range.end),
        );
        text.replace_range(a..b, with);
        self.doc.mark_changed();
        self.set_cursor(cursor..cursor);
    }

    fn line_bounds(&self, char_idx: usize) -> (usize, usize) {
        let text = &self.doc.text;
        let byte = char_to_byte(text, char_idx);
        let start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
        let end = text[byte..].find('\n').map_or(text.len(), |i| byte + i);
        (start, end)
    }

    pub fn duplicate_line(&mut self) {
        let (s, e) = self.line_bounds(self.cursor);
        let line = self.doc.text[s..e].to_owned();
        let col = self.cursor - byte_to_char(&self.doc.text, s);
        let insert_at = byte_to_char(&self.doc.text, e);
        let new_cursor = insert_at + 1 + col;
        self.replace_chars(insert_at..insert_at, &format!("\n{line}"), new_cursor);
    }

    pub fn delete_line(&mut self) {
        let (s, e) = self.line_bounds(self.cursor);
        let text = &self.doc.text;
        let (s, e) = if e < text.len() {
            (s, e + 1)
        } else {
            (s.saturating_sub(1).min(s), e)
        };
        let (sc, ec) = (byte_to_char(text, s), byte_to_char(text, e));
        self.replace_chars(sc..ec, "", sc);
    }

    /// Toggles `//` on every line of the selection.
    pub fn toggle_comment(&mut self) {
        let (s, _) = self.line_bounds(self.selection.start);
        let (_, e) = self.line_bounds(self.selection.end);
        let block = &self.doc.text[s..e];
        let all_commented = block
            .lines()
            .filter(|l| !l.trim().is_empty())
            .all(|l| l.trim_start().starts_with("//"));
        let new_block: Vec<String> = block
            .split('\n')
            .map(|l| {
                let indent = l.len() - l.trim_start().len();
                if all_commented {
                    let rest = &l[indent..];
                    let rest = rest
                        .strip_prefix("// ")
                        .or_else(|| rest.strip_prefix("//"))
                        .unwrap_or(rest);
                    format!("{}{}", &l[..indent], rest)
                } else if l.trim().is_empty() {
                    l.to_owned()
                } else {
                    format!("{}// {}", &l[..indent], &l[indent..])
                }
            })
            .collect();
        let new_block = new_block.join("\n");
        let (sc, ec) = (
            byte_to_char(&self.doc.text, s),
            byte_to_char(&self.doc.text, e),
        );
        let end = sc + new_block.chars().count();
        self.replace_chars(sc..ec, &new_block, end);
    }

    /// Applies on-save hygiene configured by the user.
    pub fn prepare_save(&mut self, settings: &EditorSettings) {
        let mut text = self.doc.text.clone();
        if settings.trim_trailing_whitespace_on_save {
            text = text
                .split('\n')
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n");
        }
        if settings.ensure_final_newline_on_save && !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        if text != self.doc.text {
            let cursor = self.cursor.min(text.chars().count());
            self.doc.text = text;
            self.doc.mark_changed();
            self.set_cursor(cursor..cursor);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, style: &EditorStyle<'_>, popup_open: bool) -> EditorOutput {
        let id = self.id();
        let mut out = EditorOutput::default();
        let has_focus = ui.memory(|m| m.has_focus(id));

        // Apply programmatic cursor moves before the widget reads its state.
        if let Some(sel) = self.pending_cursor.take() {
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(sel.start),
                CCursor::new(sel.end),
            )));
            state.store(ui.ctx(), id);
        }
        if has_focus && !popup_open {
            self.handle_smart_keys(ui, style.settings, &mut out);
        }

        let settings = style.settings;
        let font = FontId::monospace(settings.font_size);
        let char_w = ui.fonts(|f| f.glyph_width(&font, '0'));
        let row_h = ui.fonts(|f| f.row_height(&font));
        let line_count = self.doc.text.matches('\n').count() + 1;
        let gutter_w = if settings.line_numbers {
            (line_count.to_string().len().max(3) as f32 + 2.5) * char_w
        } else {
            char_w
        };

        let colors = &style.theme.ui;
        let all_diags: Vec<(Range<usize>, Color32)> = self
            .all_diags()
            .map(|d| {
                let color = match d.severity {
                    Severity::Error => c32(colors.error),
                    Severity::Warning => c32(colors.warning),
                    Severity::Info => c32(colors.text_muted),
                };
                (d.start..d.end, color)
            })
            .collect();
        let key_extra = style.generation
            ^ self.diag_generation.rotate_left(32)
            ^ self.search_generation.rotate_left(16);
        let accent = c32(colors.accent);
        let marks = SearchMarks {
            hits: &self.search_hits,
            current: self.search_current,
            hit_bg: accent.gamma_multiply(0.30),
            current_bg: accent.gamma_multiply(0.65),
        };

        let Self {
            doc,
            syntax,
            spans,
            analysed_hash,
            galley_cache,
            ..
        } = self;
        let theme = style.theme;
        let wrap = settings.word_wrap;
        let mut layouter = |ui: &Ui, buf: &dyn TextBuffer, wrap_width: f32| -> Arc<Galley> {
            let text = buf.as_str();
            let mut h = DefaultHasher::new();
            text.hash(&mut h);
            let text_hash = h.finish();
            let key = text_hash ^ key_extra ^ (if wrap { wrap_width.to_bits() as u64 } else { 1 });
            if let Some((k, g)) = galley_cache.as_ref()
                && *k == key
            {
                return g.clone();
            }
            if *analysed_hash != text_hash {
                analyse(syntax, spans, analysed_hash, text);
            }
            let mut job = build_job(text, spans, &all_diags, &marks, &font, theme);
            job.wrap.max_width = if wrap { wrap_width } else { f32::INFINITY };
            let galley = ui.fonts(|f| f.layout_job(job));
            *galley_cache = Some((key, galley.clone()));
            galley
        };

        let mut ctrl_click = false;
        let scroll = ScrollArea::both()
            .id_salt(("scroll", doc.id))
            .auto_shrink([false, false]);
        scroll.show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let (gutter_rect, _) =
                    ui.allocate_exact_size(vec2(gutter_w, row_h), Sense::hover());
                let bg_idx = ui.painter().add(Shape::Noop);

                let output = TextEdit::multiline(&mut doc.text)
                    .id(id)
                    .font(font.clone())
                    .code_editor()
                    .frame(false)
                    .lock_focus(true)
                    .desired_width(f32::INFINITY)
                    .desired_rows(line_count.max(40))
                    .margin(Vec2::new(8.0, 4.0))
                    .layouter(&mut layouter)
                    .show(ui);

                let galley = &output.galley;
                let origin = output.galley_pos;
                let clip = ui.clip_rect();

                // Current line + ruler, painted underneath the text.
                let mut under = Vec::new();
                if let Some(range) = output.cursor_range {
                    let r = galley
                        .pos_from_cursor(range.primary)
                        .translate(origin.to_vec2());
                    if settings.highlight_current_line && range.is_empty() {
                        under.push(Shape::rect_filled(
                            Rect::from_x_y_ranges(clip.left()..=clip.right(), r.top()..=r.bottom()),
                            0.0,
                            c32(colors.current_line),
                        ));
                    }
                    self_cursor(&mut ctrl_click, &output.response, ui);
                    CURSOR_RECT.with(|c| c.set(Some(r)));
                }
                if settings.ruler_column > 0 {
                    let x = origin.x + settings.ruler_column as f32 * char_w;
                    under.push(Shape::line_segment(
                        [pos2(x, clip.top()), pos2(x, clip.bottom())],
                        Stroke::new(1.0_f32, c32(colors.border)),
                    ));
                }
                ui.painter().set(bg_idx, Shape::Vec(under));

                // Gutter: line numbers and problem markers.
                let painter = ui.painter();
                painter.rect_filled(
                    Rect::from_x_y_ranges(
                        gutter_rect.left()..=gutter_rect.right(),
                        clip.top()..=clip.bottom(),
                    ),
                    0.0,
                    c32(colors.editor_background),
                );
                let error_lines = diag_lines(&doc.text, &all_diags);
                let current_line = output
                    .cursor_range
                    .map(|r| galley.pos_from_cursor(r.primary).center().y);
                let mut line_no = 0usize;
                let mut starts_line = true;
                for row in &galley.rows {
                    let y = origin.y + row.pos.y;
                    if starts_line {
                        line_no += 1;
                        let visible = y + row_h >= clip.top() && y <= clip.bottom();
                        if visible {
                            let is_current = current_line.is_some_and(|cy| {
                                (origin.y + cy) >= y
                                    && (origin.y + cy) < y + row.rect().height().max(row_h)
                            });
                            if settings.line_numbers {
                                painter.text(
                                    pos2(gutter_rect.right() - char_w, y),
                                    egui::Align2::RIGHT_TOP,
                                    line_no.to_string(),
                                    font.clone(),
                                    if is_current {
                                        c32(colors.text)
                                    } else {
                                        c32(colors.gutter)
                                    },
                                );
                            }
                            if let Some(color) = error_lines.get(&(line_no - 1)) {
                                painter.circle_filled(
                                    pos2(gutter_rect.left() + char_w * 0.6, y + row_h * 0.5),
                                    char_w * 0.3,
                                    *color,
                                );
                            }
                        }
                    }
                    starts_line = row.row.ends_with_newline;
                }

                if let Some(range) = output.cursor_range {
                    let sorted = range.as_sorted_char_range();
                    self.cursor = range.primary.index;
                    self.selection = sorted;
                }
                if output.response.changed() {
                    out.changed = true;
                }
                if std::mem::take(&mut self.scroll_to_cursor) {
                    let r = galley
                        .pos_from_cursor(CCursor::new(self.cursor))
                        .translate(origin.to_vec2());
                    ui.scroll_to_rect(r.expand(row_h * 3.0), Some(Align::Center));
                }
                if std::mem::take(&mut self.request_focus) {
                    output.response.request_focus();
                }
            });
        });
        self.cursor_rect = CURSOR_RECT.with(std::cell::Cell::take);

        if out.changed {
            self.doc.mark_changed();
            self.refresh_structure();
            if !out.completion_trigger {
                out.completion_trigger = self.typed_trigger();
            }
        }
        out.ctrl_clicked = ctrl_click;
        out
    }

    fn typed_trigger(&self) -> bool {
        let byte = self.cursor_byte();
        let before = &self.doc.text[..byte];
        before.ends_with("->")
            || before.ends_with("::")
            || before.ends_with('$')
            || before.ends_with("\\")
    }

    /// Smart Enter (auto-indent), Tab-as-spaces, Shift+Tab, bracket pairs.
    fn handle_smart_keys(&mut self, ui: &Ui, settings: &EditorSettings, out: &mut EditorOutput) {
        let indent_unit = if settings.insert_spaces {
            " ".repeat(settings.tab_size)
        } else {
            "\t".into()
        };
        let mut actions: Vec<SmartAction> = Vec::new();
        ui.input_mut(|i| {
            i.events.retain(|ev| match ev {
                Event::Key {
                    key: Key::Enter,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none() => {
                    actions.push(SmartAction::Newline);
                    false
                }
                Event::Key {
                    key: Key::Tab,
                    pressed: true,
                    modifiers,
                    ..
                } if *modifiers == Modifiers::SHIFT => {
                    actions.push(SmartAction::Outdent);
                    false
                }
                Event::Key {
                    key: Key::Tab,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.is_none() && settings.insert_spaces => {
                    actions.push(SmartAction::Indent);
                    false
                }
                Event::Text(t) if settings.auto_close_brackets && t.chars().count() == 1 => {
                    let c = t.chars().next().unwrap_or(' ');
                    if matches!(c, '(' | '[' | '{' | '"' | '\'' | ')' | ']' | '}') {
                        actions.push(SmartAction::Char(c));
                        false
                    } else {
                        true
                    }
                }
                _ => true,
            });
        });

        for action in actions {
            let sel = self.selection.clone();
            let text = &self.doc.text;
            let byte = char_to_byte(text, sel.start);
            let end_byte = char_to_byte(text, sel.end);
            let next = text[end_byte..].chars().next();
            let prev = text[..byte].chars().next_back();
            match action {
                SmartAction::Newline => {
                    let line_start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
                    let line = &text[line_start..byte];
                    let base: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                    let opens = matches!(prev, Some('{' | '(' | '['));
                    if opens
                        && matches!(
                            (prev, next),
                            (Some('{'), Some('}'))
                                | (Some('('), Some(')'))
                                | (Some('['), Some(']'))
                        )
                    {
                        let ins = format!("\n{base}{indent_unit}\n{base}");
                        let cursor =
                            sel.start + 1 + base.chars().count() + indent_unit.chars().count();
                        self.replace_chars(sel, &ins, cursor);
                    } else {
                        let ins = if opens {
                            format!("\n{base}{indent_unit}")
                        } else {
                            format!("\n{base}")
                        };
                        let cursor = sel.start + ins.chars().count();
                        self.replace_chars(sel, &ins, cursor);
                    }
                }
                SmartAction::Indent => {
                    let col = text[..byte]
                        .rsplit('\n')
                        .next()
                        .map_or(0, |l| l.chars().count());
                    let n = settings.tab_size - (col % settings.tab_size.max(1));
                    self.replace_chars(sel.clone(), &" ".repeat(n), sel.start + n);
                }
                SmartAction::Outdent => {
                    let line_start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
                    let rest = &text[line_start..];
                    let remove = if rest.starts_with('\t') {
                        1
                    } else {
                        rest.chars()
                            .take(settings.tab_size)
                            .take_while(|c| *c == ' ')
                            .count()
                    };
                    if remove > 0 {
                        let ls = byte_to_char(text, line_start);
                        let cursor = sel.start.saturating_sub(remove).max(ls);
                        self.replace_chars(ls..ls + remove, "", cursor);
                    }
                }
                SmartAction::Char(c) => {
                    let closer = match c {
                        '(' => Some(')'),
                        '[' => Some(']'),
                        '{' => Some('}'),
                        '"' | '\'' => Some(c),
                        _ => None,
                    };
                    let is_closer = matches!(c, ')' | ']' | '}' | '"' | '\'');
                    if is_closer && sel.is_empty() && next == Some(c) {
                        // Type over an auto-inserted closer.
                        self.set_cursor(sel.start + 1..sel.start + 1);
                    } else if let Some(cl) = closer.filter(|_| {
                        let next_ok = next.is_none_or(|n| {
                            n.is_whitespace() || matches!(n, ')' | ']' | '}' | ';' | ',')
                        });
                        let quote_ok =
                            !matches!(c, '"' | '\'') || prev.is_none_or(|p| !p.is_alphanumeric());
                        next_ok && quote_ok
                    }) {
                        if sel.is_empty() {
                            self.replace_chars(sel.clone(), &format!("{c}{cl}"), sel.start + 1);
                        } else {
                            // Wrap the selection.
                            let inner = text[byte..end_byte].to_owned();
                            let len = inner.chars().count();
                            self.replace_chars(
                                sel.clone(),
                                &format!("{c}{inner}{cl}"),
                                sel.start + len + 2,
                            );
                        }
                    } else {
                        self.replace_chars(sel.clone(), &c.to_string(), sel.start + 1);
                    }
                    if c == '$' {
                        out.completion_trigger = true;
                    }
                }
            }
            out.changed = true;
            // Keep selection state coherent for the next action in this frame.
            if let Some(p) = self.pending_cursor.clone() {
                self.selection = p.clone();
            }
        }
    }
}

enum SmartAction {
    Newline,
    Indent,
    Outdent,
    Char(char),
}

thread_local! {
    static CURSOR_RECT: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) };
}

fn self_cursor(ctrl_click: &mut bool, response: &egui::Response, ui: &Ui) {
    if response.clicked() && ui.input(|i| i.modifiers.command) {
        *ctrl_click = true;
    }
}

fn analyse(
    syntax: &mut Option<SyntaxTree>,
    spans: &mut Vec<HighlightSpan>,
    hash: &mut u64,
    text: &str,
) {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    *hash = h.finish();
    if let Some(s) = syntax.as_mut() {
        s.update(text);
        *spans = s.highlights();
    }
}

fn diag_lines(
    text: &str,
    diags: &[(Range<usize>, Color32)],
) -> std::collections::HashMap<usize, Color32> {
    let idx = LineIndex::new(text);
    let mut map = std::collections::HashMap::new();
    for (r, c) in diags.iter().rev() {
        map.insert(idx.line_of_byte(r.start.min(text.len())), *c);
    }
    map
}

/// Turns text + non-overlapping highlight spans + diagnostic ranges into a
/// layout job: one section per run of identical styling.
/// Find-bar matches painted as text backgrounds.
struct SearchMarks<'a> {
    hits: &'a [Range<usize>],
    current: Option<usize>,
    hit_bg: Color32,
    current_bg: Color32,
}

fn build_job(
    text: &str,
    spans: &[HighlightSpan],
    diags: &[(Range<usize>, Color32)],
    marks: &SearchMarks<'_>,
    font: &FontId,
    theme: &Theme,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let default_color = c32(theme.ui.text);
    let mut cuts: Vec<usize> = vec![0, text.len()];
    for s in spans {
        cuts.extend([s.start, s.end]);
    }
    let diags: Vec<(Range<usize>, Color32)> = diags
        .iter()
        .map(|(r, c)| {
            let start = floor_char(text, r.start.min(text.len()));
            let mut end = floor_char(text, r.end.min(text.len()));
            if end <= start {
                // Zero-width diagnostic: underline the next word (or char).
                end = text[start..]
                    .char_indices()
                    .find(|(_, ch)| !(ch.is_alphanumeric() || *ch == '_' || *ch == '$'))
                    .map_or(text.len(), |(i, _)| start + i.max(1))
                    .min(text.len());
                end = ceil_char(text, end);
            }
            (start..end, *c)
        })
        .collect();
    for (r, _) in &diags {
        cuts.extend([r.start, r.end]);
    }
    for r in marks.hits {
        cuts.extend([r.start, r.end]);
    }
    cuts.retain(|&c| c <= text.len() && text.is_char_boundary(c));
    cuts.sort_unstable();
    cuts.dedup();

    let mut span_i = 0;
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a == b {
            continue;
        }
        while span_i < spans.len() && spans[span_i].end <= a {
            span_i += 1;
        }
        let color = spans
            .get(span_i)
            .filter(|s| s.start <= a)
            .map_or(default_color, |s| c32(theme.syntax_color(s.kind.key())));
        let underline = diags
            .iter()
            .find(|(r, _)| r.start <= a && b <= r.end)
            .map_or(Stroke::NONE, |(_, c)| Stroke::new(1.5_f32, *c));
        // Hits are sorted: the candidate is the last one starting at or before `a`.
        let hit = marks.hits.partition_point(|r| r.start <= a).checked_sub(1);
        let background = match hit {
            Some(i) if b <= marks.hits[i].end => {
                if marks.current == Some(i) {
                    marks.current_bg
                } else {
                    marks.hit_bg
                }
            }
            _ => Color32::TRANSPARENT,
        };
        job.append(
            &text[a..b],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                underline,
                background,
                ..Default::default()
            },
        );
    }
    if text.is_empty() {
        job.append(
            "",
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: default_color,
                ..Default::default()
            },
        );
    }
    job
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
