//! Find / replace in the current file, replace across the project, and
//! rename (language server first, tree-sitter local-variable fallback).

use std::ops::Range;
use std::path::PathBuf;

use egui::{Context, Key, Ui};
use phorge_core::text::{LineIndex, apply_edits};
use phorge_core::{Document, DocumentId, build_regex, find_all, replace_all, replacement_for};
use phorge_lsp::lsp_types::{TextEdit, Uri};
use phorge_lsp::uri;

use super::{PhorgeApp, strip_unc};
use crate::find_bar::FindAction;

pub(super) struct RenameDialog {
    doc: DocumentId,
    byte: usize,
    original: String,
    new_name: String,
    focus: bool,
}

pub(super) struct PendingRename {
    pub(super) request: i64,
    doc: DocumentId,
    byte: usize,
    new_name: String,
}

/// Summary shown before a project-wide replace is applied.
pub(super) struct ReplacePlan {
    files: Vec<PathBuf>,
    matches: usize,
}

impl PhorgeApp {
    // ----- find bar ---------------------------------------------------------------

    pub(super) fn open_find(&mut self, replace: bool) {
        let selection = self.docs.get(self.active).map(|od| {
            let r = od.selection_bytes();
            od.doc.text[r].to_owned()
        });
        self.find_bar.open(replace, selection.as_deref());
        self.find_cache = None;
    }

    /// Recomputes the active document's matches when the query, options or
    /// text changed, and marks the match under the selection as current.
    pub(super) fn update_find_hits(&mut self) {
        let Some(od) = self.docs.get_mut(self.active) else {
            return;
        };
        if !self.find_bar.open || self.find_bar.query.is_empty() {
            od.set_search_hits(Vec::new(), None);
            self.find_bar.error = None;
            self.find_cache = None;
            return;
        }
        let key = (od.doc.id, od.doc.version, self.find_bar.key());
        let hits = if self.find_cache.as_ref() == Some(&key) {
            od.search_hits().to_vec()
        } else {
            self.find_cache = Some(key);
            match build_regex(&self.find_bar.query, &self.find_bar.options()) {
                Ok(re) => {
                    self.find_bar.error = None;
                    find_all(&od.doc.text, &re)
                }
                Err(e) => {
                    self.find_bar.error = Some(e.to_string());
                    Vec::new()
                }
            }
        };
        let sel = od.selection_bytes();
        let current = hits.iter().position(|h| *h == sel);
        od.set_search_hits(hits, current);
    }

    pub(super) fn find_bar_ui(&mut self, ui: &mut Ui) {
        if !self.find_bar.open {
            return;
        }
        let (current, total) = self.docs.get(self.active).map_or((None, 0), |od| {
            let sel = od.selection_bytes();
            let hits = od.search_hits();
            (hits.iter().position(|h| *h == sel), hits.len())
        });
        let frame = egui::Frame::new()
            .fill(crate::theme::c32(self.theme.ui.panel))
            .inner_margin(egui::Margin::symmetric(8, 4));
        let action = frame
            .show(ui, |ui| self.find_bar.show(ui, current, total))
            .inner;
        match action {
            Some(FindAction::Next) => self.find_step(true),
            Some(FindAction::Prev) => self.find_step(false),
            Some(FindAction::ReplaceOne) => self.replace_one(),
            Some(FindAction::ReplaceAll) => self.replace_all_in_doc(),
            Some(FindAction::Close) => {
                self.find_bar.open = false;
                if let Some(od) = self.docs.get_mut(self.active) {
                    od.set_search_hits(Vec::new(), None);
                    od.request_focus = true;
                }
            }
            None => {}
        }
    }

    pub(super) fn find_step(&mut self, forward: bool) {
        if !self.find_bar.open {
            self.open_find(false);
            return;
        }
        self.update_find_hits();
        let Some(od) = self.docs.get_mut(self.active) else {
            return;
        };
        let hits = od.search_hits();
        if hits.is_empty() {
            return;
        }
        let sel = od.selection_bytes();
        let target = if forward {
            hits.iter()
                .find(|h| h.start >= sel.end && *h != &sel)
                .or(hits.first())
        } else {
            hits.iter()
                .rev()
                .find(|h| h.end <= sel.start)
                .or(hits.last())
        };
        if let Some(t) = target.cloned() {
            od.select_bytes(t);
        }
    }

    fn replace_one(&mut self) {
        self.update_find_hits();
        let Ok(re) = build_regex(&self.find_bar.query, &self.find_bar.options()) else {
            return;
        };
        let Some(od) = self.docs.get_mut(self.active) else {
            return;
        };
        let sel = od.selection_bytes();
        if od.search_hits().contains(&sel)
            && let Some(with) = replacement_for(
                &od.doc.text,
                &re,
                sel.start,
                &self.find_bar.replacement,
                self.find_bar.regex,
            )
        {
            let mut text = od.doc.text.clone();
            text.replace_range(sel.clone(), &with);
            od.set_text(text);
            // Continue after the inserted text, not inside it.
            let end = sel.start + with.len();
            od.select_bytes(end..end);
        }
        self.find_cache = None;
        self.find_step(true);
    }

    fn replace_all_in_doc(&mut self) {
        let Ok(re) = build_regex(&self.find_bar.query, &self.find_bar.options()) else {
            return;
        };
        let Some(od) = self.docs.get_mut(self.active) else {
            return;
        };
        let (text, n) = replace_all(
            &od.doc.text,
            &re,
            &self.find_bar.replacement,
            self.find_bar.regex,
        );
        od.set_text(text);
        self.find_cache = None;
        self.notify(format!("Replaced {n} occurrence(s)"));
    }

    // ----- replace in files ---------------------------------------------------------

    /// Prepares a project-wide replace of the Find panel's results; it is
    /// only applied after the user confirms in [`Self::replace_files_dialog`].
    pub(super) fn plan_replace_in_files(&mut self) {
        let mut files: Vec<PathBuf> = self.find.results.iter().map(|h| h.path.clone()).collect();
        files.sort();
        files.dedup();
        self.replace_plan = Some(ReplacePlan {
            files,
            matches: self.find.results.len(),
        });
    }

    pub(super) fn replace_files_dialog(&mut self, ctx: &Context) {
        let Some(plan) = &self.replace_plan else {
            return;
        };
        let mut choice = None;
        egui::Modal::new("confirm_replace".into()).show(ctx, |ui| {
            ui.heading("Replace in files");
            ui.label(format!(
                "Replace {} match(es) of \u{201c}{}\u{201d} with \u{201c}{}\u{201d} in {} file(s)?",
                plan.matches,
                self.find.query,
                self.find.replacement,
                plan.files.len()
            ));
            ui.weak(
                "Open files are changed in the editor (unsaved); other files are written to disk.",
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Replace").clicked() {
                    choice = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    choice = Some(false);
                }
            });
        });
        match choice {
            Some(true) => {
                if let Some(plan) = self.replace_plan.take() {
                    self.replace_in_files(&plan.files);
                }
            }
            Some(false) => self.replace_plan = None,
            None => {}
        }
    }

    fn replace_in_files(&mut self, files: &[PathBuf]) {
        let opts = phorge_core::SearchOptions {
            regex: self.find.regex,
            case_sensitive: self.find.case_sensitive,
            whole_word: self.find.whole_word,
            ..Default::default()
        };
        let re = match build_regex(&self.find.query, &opts) {
            Ok(re) => re,
            Err(e) => return self.notify(e.to_string()),
        };
        let (replacement, regex_mode) = (self.find.replacement.clone(), self.find.regex);
        let (mut total, mut changed_files, mut failures) = (0, 0, Vec::new());
        for path in files {
            if let Some(od) = self
                .docs
                .iter_mut()
                .find(|d| d.doc.path.as_ref() == Some(path))
            {
                let (text, n) = replace_all(&od.doc.text, &re, &replacement, regex_mode);
                if n > 0 {
                    od.set_text(text);
                    total += n;
                    changed_files += 1;
                }
                continue;
            }
            // Not open: rewrite on disk (atomic, line endings preserved).
            let result = Document::open(path).and_then(|mut doc| {
                let (text, n) = replace_all(&doc.text, &re, &replacement, regex_mode);
                if n > 0 {
                    doc.text = text;
                    doc.mark_changed();
                    doc.save()?;
                }
                Ok(n)
            });
            match result {
                Ok(0) => {}
                Ok(n) => {
                    total += n;
                    changed_files += 1;
                }
                Err(e) => failures.push(e.to_string()),
            }
        }
        let mut msg = format!("Replaced {total} occurrence(s) in {changed_files} file(s)");
        if !failures.is_empty() {
            msg.push_str(&format!(
                "; {} failed: {}",
                failures.len(),
                failures.join("; ")
            ));
        }
        self.notify(msg);
        self.find.results.clear();
        self.find_cache = None;
    }

    // ----- rename -----------------------------------------------------------------

    pub(super) fn start_rename(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let Some((start, original)) = symbol_at(&od.doc.text, od.cursor_byte()) else {
            return self.notify("Place the cursor on a symbol to rename".into());
        };
        self.rename = Some(RenameDialog {
            doc: od.doc.id,
            byte: start,
            new_name: original.clone(),
            original,
            focus: true,
        });
    }

    pub(super) fn rename_dialog(&mut self, ctx: &Context) {
        let Some(dlg) = &mut self.rename else { return };
        let mut submit = false;
        let mut cancel = false;
        egui::Modal::new("rename".into()).show(ctx, |ui| {
            ui.heading(format!("Rename {}", dlg.original));
            let r = ui.add(egui::TextEdit::singleline(&mut dlg.new_name).desired_width(320.0));
            if std::mem::take(&mut dlg.focus) {
                r.request_focus();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                submit = true;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let valid = is_valid_name(&dlg.new_name) && dlg.new_name != dlg.original;
                if ui.add_enabled(valid, egui::Button::new("Rename")).clicked() {
                    submit = true;
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    cancel = true;
                }
            });
        });
        if cancel {
            self.rename = None;
        } else if submit {
            let Some(dlg) = self.rename.take() else {
                return;
            };
            if !is_valid_name(&dlg.new_name) || dlg.new_name == dlg.original {
                return;
            }
            self.submit_rename(dlg.doc, dlg.byte, dlg.new_name);
        }
    }

    fn submit_rename(&mut self, doc: DocumentId, byte: usize, new_name: String) {
        self.sync_lsp();
        let target = self.docs.iter().find(|d| d.doc.id == doc).and_then(|od| {
            let u = uri::from_path(od.doc.path.as_ref()?).ok()?;
            let (line, col) = LineIndex::new(&od.doc.text).byte_to_lsp(&od.doc.text, byte);
            Some((u, line, col))
        });
        if let (Some(lsp), Some((u, line, col))) = (active_lsp!(self), target)
            && let Ok(request) = lsp.client.rename(&u, line, col, &new_name)
        {
            self.pending_rename = Some(PendingRename {
                request,
                doc,
                byte,
                new_name,
            });
            return;
        }
        if !self.rename_locally(doc, byte, &new_name) {
            self.notify(
                "Rename needs a language server for this symbol (offline rename covers local variables)".into(),
            );
        }
    }

    pub(super) fn on_rename_result(&mut self, request: i64, files: Vec<(Uri, Vec<TextEdit>)>) {
        let Some(p) = self.pending_rename.take_if(|p| p.request == request) else {
            return;
        };
        if files.iter().all(|(_, e)| e.is_empty()) {
            if !self.rename_locally(p.doc, p.byte, &p.new_name) {
                self.notify(
                    "The language server cannot rename this symbol. Intelephense needs a premium \
                     licence for rename; Phpactor supports it for free (Linux and macOS only)."
                        .into(),
                );
            }
            return;
        }
        let (places, nfiles, failures) = self.apply_file_edits(files);
        let mut msg = format!(
            "Renamed {places} occurrence(s) in {nfiles} file(s): review, then Save All (Ctrl+Shift+S)"
        );
        if !failures.is_empty() {
            msg.push_str(&format!("; failed: {}", failures.join(", ")));
        }
        self.notify(msg);
    }

    /// Applies per-file LSP text edits to editor buffers (opening files as
    /// needed, left unsaved for review). Returns (edits, files, failures).
    pub(super) fn apply_file_edits(
        &mut self,
        files: Vec<(Uri, Vec<TextEdit>)>,
    ) -> (usize, usize, Vec<String>) {
        let active = self.docs.get(self.active).map(|d| d.doc.id);
        let (mut places, mut nfiles, mut failures) = (0, 0, Vec::new());
        for (u, edits) in files {
            if edits.is_empty() {
                continue;
            }
            let Some(path) = uri::to_path(&u) else {
                continue;
            };
            let path = std::fs::canonicalize(&path).map(strip_unc).unwrap_or(path);
            self.open_file(&path);
            let Some(od) = self
                .docs
                .iter_mut()
                .find(|d| d.doc.path.as_deref() == Some(path.as_path()))
            else {
                failures.push(path.display().to_string());
                continue;
            };
            let n = edits.len();
            match lsp_byte_edits(&od.doc.text, &edits) {
                Ok(byte_edits) => {
                    od.apply_byte_edits(byte_edits);
                    places += n;
                    nfiles += 1;
                }
                Err(e) => failures.push(format!("{}: {e}", path.display())),
            }
        }
        // Stay on the document the operation started from.
        if let Some(i) = active.and_then(|id| self.docs.iter().position(|d| d.doc.id == id)) {
            self.active = i;
        }
        (places, nfiles, failures)
    }

    /// Offline fallback: renames a local variable within its function.
    fn rename_locally(&mut self, doc: DocumentId, byte: usize, new_name: &str) -> bool {
        let Some(od) = self.docs.iter_mut().find(|d| d.doc.id == doc) else {
            return false;
        };
        let Some((_, ranges)) = od.syntax().and_then(|s| s.local_variable_occurrences(byte)) else {
            return false;
        };
        let name = if new_name.starts_with('$') {
            new_name.to_owned()
        } else {
            format!("${new_name}")
        };
        let n = ranges.len();
        let edits = ranges.into_iter().map(|r| (r, name.clone())).collect();
        match apply_edits(&od.doc.text, edits) {
            Ok(text) => {
                od.set_text(text);
                self.notify(format!("Renamed {n} occurrence(s) of the local variable"));
                true
            }
            Err(_) => false,
        }
    }
}

/// Converts LSP edits (line/UTF-16 positions) to byte edits on `text`,
/// rejecting overlapping ones.
pub(super) fn lsp_byte_edits(
    text: &str,
    edits: &[TextEdit],
) -> Result<Vec<(Range<usize>, String)>, String> {
    let idx = LineIndex::new(text);
    let mut byte_edits: Vec<(Range<usize>, String)> = edits
        .iter()
        .map(|e| {
            let s = idx.lsp_to_byte(text, e.range.start.line, e.range.start.character);
            let t = idx.lsp_to_byte(text, e.range.end.line, e.range.end.character);
            (s..t.max(s), e.new_text.clone())
        })
        .collect();
    byte_edits.sort_by_key(|(r, _)| (r.start, r.end));
    if byte_edits.windows(2).any(|w| w[0].0.end > w[1].0.start) {
        return Err("overlapping edits".into());
    }
    Ok(byte_edits)
}

/// The identifier (with a leading `$` for variables) touching `byte`,
/// as (start byte, text).
pub(super) fn symbol_at(text: &str, byte: usize) -> Option<(usize, String)> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let start = text[..byte]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(byte, |(i, _)| i);
    let end = text[byte..]
        .find(|c: char| !is_word(c))
        .map_or(text.len(), |i| byte + i);
    let word = &text[start..end];
    (!word.is_empty() && word != "$").then(|| (start, word.to_owned()))
}

/// A PHP identifier, optionally prefixed with `$` (variables).
fn is_valid_name(name: &str) -> bool {
    let body = name.strip_prefix('$').unwrap_or(name);
    let mut chars = body.chars();
    chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || !c.is_ascii())
        && chars.all(|c| c.is_alphanumeric() || c == '_' || !c.is_ascii())
}

#[cfg(test)]
mod tests {
    use super::{is_valid_name, symbol_at};

    #[test]
    fn symbol_under_cursor() {
        let t = "echo $user->greet();";
        assert_eq!(symbol_at(t, 7), Some((5, "$user".into())));
        assert_eq!(symbol_at(t, 14), Some((12, "greet".into())));
        assert_eq!(symbol_at(t, 17), Some((12, "greet".into()))); // right after the word
        assert_eq!(symbol_at(t, 4), Some((0, "echo".into())));
        assert_eq!(symbol_at("a + b", 2), None);
    }

    #[test]
    fn names_are_validated() {
        assert!(is_valid_name("$userName"));
        assert!(is_valid_name("greet_all"));
        assert!(is_valid_name("café"));
        assert!(!is_valid_name("$"));
        assert!(!is_valid_name("1abc"));
        assert!(!is_valid_name("a b"));
        assert!(!is_valid_name("a-b"));
    }
}
