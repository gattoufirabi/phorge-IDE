//! Find References (Alt+F7): the language server first; without one, the
//! occurrences of a local variable, or else a whole-word project search.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use phorge_core::text::LineIndex;
use phorge_core::{DocumentId, SearchHit, SearchOptions};
use phorge_lsp::lsp_types::Location;
use phorge_lsp::uri;

use super::refactor::symbol_at;
use super::{PhorgeApp, strip_unc};
use crate::panels::{BottomTab, RefItem, References};
use crate::tasks;

pub(super) struct PendingReferences {
    pub(super) request: i64,
    doc: DocumentId,
    byte: usize,
    symbol: String,
}

impl PhorgeApp {
    pub(super) fn find_references(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let Some((start, symbol)) = symbol_at(&od.doc.text, od.cursor_byte()) else {
            return self.notify("Place the cursor on a symbol to find its references".into());
        };
        let doc = od.doc.id;
        self.sync_lsp();
        let target = self.docs.get(self.active).and_then(|od| {
            let u = uri::from_path(od.doc.path.as_ref()?).ok()?;
            let (line, col) = LineIndex::new(&od.doc.text).byte_to_lsp(&od.doc.text, start);
            Some((u, line, col))
        });
        self.show_references(References {
            symbol: symbol.clone(),
            running: true,
            ..Default::default()
        });
        if let (Some(lsp), Some((u, line, col))) = (self.lsp.as_ref().filter(|l| l.ready), target)
            && let Ok(request) = lsp.client.references(&u, line, col)
        {
            self.pending_references = Some(PendingReferences {
                request,
                doc,
                byte: start,
                symbol,
            });
            return;
        }
        self.references_fallback(doc, start, symbol);
    }

    pub(super) fn on_references_result(&mut self, request: i64, locations: Vec<Location>) {
        let Some(p) = self.pending_references.take_if(|p| p.request == request) else {
            return;
        };
        if locations.is_empty() {
            return self.references_fallback(p.doc, p.byte, p.symbol);
        }
        self.show_locations(p.symbol, "language server", &locations);
    }

    /// Lists LSP locations in the References panel.
    pub(super) fn show_locations(
        &mut self,
        symbol: String,
        source: &'static str,
        locations: &[Location],
    ) {
        let mut sources = Sources::default();
        let mut items: Vec<RefItem> = locations
            .iter()
            .filter_map(|l| {
                let path = uri::to_path(&l.uri)?;
                let path = std::fs::canonicalize(&path).map(strip_unc).unwrap_or(path);
                let text = sources.text(self, &path)?;
                let byte = LineIndex::new(text).lsp_to_byte(
                    text,
                    l.range.start.line,
                    l.range.start.character,
                );
                Some(item_at(&path, text, byte))
            })
            .collect();
        sort_dedup(&mut items);
        self.show_references(References {
            symbol,
            source,
            items,
            running: false,
        });
    }

    /// No server answer: local variable occurrences, else a text search.
    fn references_fallback(&mut self, doc: DocumentId, byte: usize, symbol: String) {
        if let Some(od) = self.docs.iter().find(|d| d.doc.id == doc)
            && let Some((_, ranges)) = od.syntax().and_then(|s| s.local_variable_occurrences(byte))
            && let Some(path) = od.doc.path.clone()
        {
            let items = ranges
                .iter()
                .map(|r| item_at(&path, &od.doc.text, r.start))
                .collect();
            return self.show_references(References {
                symbol,
                source: "local variable",
                items,
                running: false,
            });
        }
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return self.show_references(References {
                symbol,
                source: "no project open",
                ..Default::default()
            });
        };
        let opts = SearchOptions {
            case_sensitive: true,
            whole_word: true,
            extensions: vec!["php".into(), "phtml".into(), "inc".into()],
            max_hits: 2_000,
            ..Default::default()
        };
        // `$name` also matches `->name` / `::$name` usages of properties.
        let needle = symbol.trim_start_matches('$').to_owned();
        tasks::search_references(self.tasks_tx.clone(), root, symbol, needle, opts);
    }

    pub(super) fn on_reference_search(
        &mut self,
        symbol: String,
        result: Result<Vec<SearchHit>, String>,
    ) {
        if !self.references.running || self.references.symbol != symbol {
            return;
        }
        match result {
            Ok(hits) => {
                let mut items: Vec<RefItem> = hits
                    .into_iter()
                    .map(|h| RefItem {
                        path: h.path,
                        line: h.line,
                        column: h.column,
                        preview: h.line_text.trim().to_owned(),
                    })
                    .collect();
                sort_dedup(&mut items);
                self.show_references(References {
                    symbol,
                    source: "text search",
                    items,
                    running: false,
                });
            }
            Err(e) => {
                self.references.running = false;
                self.notify(e);
            }
        }
    }

    /// Lists file:line places (1-based lines) in the References panel.
    pub(super) fn show_places(
        &mut self,
        symbol: String,
        source: &'static str,
        places: &[(PathBuf, usize)],
    ) {
        let mut sources = Sources::default();
        let mut items: Vec<RefItem> = places
            .iter()
            .filter_map(|(path, line)| {
                let text = sources.text(self, path)?;
                let start = LineIndex::new(text)
                    .line_start(line.saturating_sub(1))
                    .unwrap_or(0);
                let lead =
                    text[start..].len() - text[start..].trim_start_matches([' ', '\t']).len();
                Some(item_at(path, text, start + lead))
            })
            .collect();
        sort_dedup(&mut items);
        self.show_references(References {
            symbol,
            source,
            items,
            running: false,
        });
    }

    fn show_references(&mut self, refs: References) {
        self.references = refs;
        self.settings.ui.show_bottom_panel = true;
        self.bottom_tab = BottomTab::References;
    }
}

/// File texts for previews: open buffers first, then files read once.
#[derive(Default)]
struct Sources {
    read: HashMap<PathBuf, Option<String>>,
}

impl Sources {
    fn text<'a>(&'a mut self, app: &'a PhorgeApp, path: &Path) -> Option<&'a str> {
        if let Some(od) = app
            .docs
            .iter()
            .find(|d| d.doc.path.as_deref() == Some(path))
        {
            return Some(&od.doc.text);
        }
        self.read
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                std::fs::read_to_string(path)
                    .ok()
                    .map(|t| t.replace("\r\n", "\n"))
            })
            .as_deref()
    }
}

fn item_at(path: &Path, text: &str, byte: usize) -> RefItem {
    let idx = LineIndex::new(text);
    let line = idx.line_of_byte(byte.min(text.len()));
    let start = idx.line_start(line).unwrap_or(0);
    let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    RefItem {
        path: path.to_path_buf(),
        line,
        column: byte - start,
        preview: text[start..end].trim().to_owned(),
    }
}

fn sort_dedup(items: &mut Vec<RefItem>) {
    items.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.line.cmp(&b.line))
            .then(a.column.cmp(&b.column))
    });
    items.dedup_by(|a, b| a.path == b.path && a.line == b.line && a.column == b.column);
}
