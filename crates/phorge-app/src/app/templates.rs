//! Live templates: Tab expansion, the Ctrl+J list, and templates offered
//! alongside language-server completions.

use std::ops::Range;
use std::path::Path;

use phorge_core::Document;
use phorge_lsp::lsp_types::{CompletionItem, CompletionItemKind, InsertTextFormat};

use super::{Completion, PhorgeApp};

/// The template context of a document: php, blade, twig, html, react,
/// javascript, typescript, css or text.
pub(super) fn context_of(doc: &Document) -> &'static str {
    let name = doc
        .path
        .as_deref()
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.ends_with(".blade.php") {
        "blade"
    } else if name.ends_with(".twig") {
        "twig"
    } else if name.ends_with(".html") || name.ends_with(".htm") {
        "html"
    } else if doc.is_php() {
        "php"
    } else if name.ends_with(".jsx") || name.ends_with(".tsx") {
        "react"
    } else if [".js", ".mjs", ".cjs"].iter().any(|e| name.ends_with(e)) {
        "javascript"
    } else if [".ts", ".mts", ".cts"].iter().any(|e| name.ends_with(e)) {
        "typescript"
    } else if name.ends_with(".css") || name.ends_with(".scss") {
        "css"
    } else {
        "text"
    }
}

impl PhorgeApp {
    /// Variables available in template bodies.
    pub(super) fn snippet_vars(
        &self,
        path: Option<&Path>,
    ) -> impl Fn(&str) -> Option<String> + use<> {
        let file = path
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let base = file
            .strip_suffix(".blade.php")
            .or_else(|| file.split('.').next())
            .unwrap_or(&file)
            .to_owned();
        let namespace = self
            .project
            .as_ref()
            .zip(path)
            .and_then(|(p, f)| crate::framework::namespace_for(&p.root, f))
            .unwrap_or_else(|| "App".to_owned());
        let dir = path
            .and_then(Path::parent)
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        move |name: &str| match name {
            "TM_FILENAME" => Some(file.clone()),
            "TM_FILENAME_BASE" => Some(base.clone()),
            "TM_DIRECTORY" => Some(dir.clone()),
            "NAMESPACE" => Some(namespace.clone()),
            "TM_SELECTED_TEXT" | "SELECTION" => Some(String::new()),
            _ => None,
        }
    }

    /// Tab after an abbreviation.
    pub(super) fn expand_template_at(&mut self, range: Range<usize>) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let word = od.doc.text.get(range.clone()).unwrap_or("").to_owned();
        let context = context_of(&od.doc);
        let Some(body) = self
            .templates
            .iter()
            .rev()
            .find(|t| t.abbr == word && t.applies(context))
            .map(|t| t.body.clone())
        else {
            return;
        };
        let vars = self.snippet_vars(od.doc.path.clone().as_deref());
        if let Some(od) = self.docs.get_mut(self.active) {
            od.insert_snippet(range, &body, &self.settings.editor, &vars);
        }
    }

    /// Completion items for the templates matching `prefix` here.
    pub(super) fn template_items(&self, doc: &Document, prefix: &str) -> Vec<CompletionItem> {
        let context = context_of(doc);
        let prefix = prefix.trim_start_matches('$');
        self.templates
            .iter()
            .filter(|t| t.applies(context) && (prefix.is_empty() || t.abbr.starts_with(prefix)))
            .map(|t| CompletionItem {
                label: t.abbr.clone(),
                kind: Some(CompletionItemKind::SNIPPET),
                detail: Some(format!("template · {}", t.description)),
                documentation: Some(phorge_lsp::lsp_types::Documentation::String(
                    phorge_core::snippet::plain(&t.body),
                )),
                insert_text: Some(t.body.clone()),
                insert_text_format: Some(InsertTextFormat::SNIPPET),
                filter_text: Some(t.abbr.clone()),
                ..Default::default()
            })
            .collect()
    }

    /// Ctrl+J: the templates for this file, filtered by what is typed.
    pub(super) fn open_template_list(&mut self) {
        let Some(od) = self.docs.get(self.active) else {
            return;
        };
        let cur = od.cursor_byte();
        let text = &od.doc.text[..cur];
        let anchor = text
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '@'))
            .last()
            .map_or(cur, |(i, _)| i);
        let items = self.template_items(&od.doc, "");
        if items.is_empty() {
            return self.notify("No live templates for this file type".into());
        }
        self.completion = Some(Completion {
            doc: od.doc.id,
            items,
            selected: 0,
            anchor,
        });
    }
}
