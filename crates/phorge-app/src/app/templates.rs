//! Live templates: Tab expansion, the Ctrl+J list, and templates offered
//! alongside language-server completions.

use std::ops::Range;
use std::path::Path;

use phorge_core::Document;
use phorge_lsp::lsp_types::{CompletionItem, CompletionItemKind, InsertTextFormat};

use super::{Completion, PhorgeApp};

/// The template context of a document: php, blade, twig, html, react,
/// javascript, typescript, css or text.
/// The snippet context of a file: a built-in one, else the lower-case
/// name of a plugin language (`ruby`), else `text`.
pub(super) fn context_of(doc: &Document) -> String {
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
    } else if name.ends_with(".go") {
        "go"
    } else if name.ends_with(".rs") {
        "rust"
    } else if name.ends_with(".py") || name.ends_with(".pyi") || name.ends_with(".pyw") {
        "python"
    } else if name.ends_with(".css") || name.ends_with(".scss") {
        "css"
    } else {
        return phorge_syntax::language_for(&name)
            .map_or_else(|| "text".to_owned(), |l| l.name.to_lowercase());
    }
    .to_owned()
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
            .and_then(|(p, f)| {
                let root = self.php_root_of(f).unwrap_or_else(|| p.root.clone());
                crate::framework::namespace_for(&root, f)
            })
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
            .find(|t| t.abbr == word && t.applies(&context))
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
            .filter(|t| t.applies(&context) && (prefix.is_empty() || t.abbr.starts_with(prefix)))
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

    /// Suggestions that need no language server: live templates, keywords,
    /// project symbols and words of the current file matching `prefix`.
    pub(super) fn local_completions(
        &self,
        od: &crate::editor::OpenDoc,
        prefix: &str,
    ) -> Vec<CompletionItem> {
        let mut items = self.template_items(&od.doc, prefix);
        let bare = prefix.trim_start_matches('$');
        // After `->`, `::` or `.` only the language server knows the members.
        if bare.is_empty() {
            return items;
        }
        // Prefix matches only (case-insensitive): an exact match stays, so
        // Enter after a finished word keeps it.
        let lower = bare.to_lowercase();
        let matches = |w: &str| w.trim_start_matches('$').to_lowercase().starts_with(&lower);
        let mut seen: std::collections::HashSet<String> =
            items.iter().map(|i| i.label.clone()).collect();
        let mut push = |items: &mut Vec<CompletionItem>,
                        label: &str,
                        kind: CompletionItemKind,
                        detail: String| {
            if items.len() < 400 && matches(label) && seen.insert(label.to_owned()) {
                items.push(CompletionItem {
                    label: label.to_owned(),
                    kind: Some(kind),
                    detail: Some(detail),
                    ..Default::default()
                });
            }
        };
        let lang = od.syntax().map(|s| s.lang());
        let keywords: &[&str] = match lang {
            Some(phorge_syntax::Lang::Php) => PHP_KEYWORDS,
            Some(l) if l.is_script() => JS_KEYWORDS,
            Some(phorge_syntax::Lang::Go) => GO_KEYWORDS,
            Some(phorge_syntax::Lang::Python) => PY_KEYWORDS,
            Some(_) => &[],
            None => {
                let name = od
                    .doc
                    .path
                    .as_deref()
                    .and_then(std::path::Path::file_name)
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                match phorge_syntax::ConfigLang::from_file_name(&name) {
                    Some(phorge_syntax::ConfigLang::Dockerfile) => {
                        &phorge_syntax::DOCKER_INSTRUCTIONS
                    }
                    Some(phorge_syntax::ConfigLang::Yaml)
                        if phorge_syntax::ConfigLang::is_compose_file(&name) =>
                    {
                        &crate::docker::COMPOSE_KEYS
                    }
                    Some(phorge_syntax::ConfigLang::Sql) => phorge_syntax::SQL_KEYWORDS,
                    _ => &[],
                }
            }
        };
        for k in keywords {
            push(&mut items, k, CompletionItemKind::KEYWORD, "keyword".into());
        }
        // SQL: tables and columns of the connected database.
        if lang.is_none() && keywords == phorge_syntax::SQL_KEYWORDS {
            for t in self.db_tables() {
                let what = if t.view { "view" } else { "table" };
                push(&mut items, &t.name, CompletionItemKind::CLASS, what.into());
            }
            for t in self.db_tables() {
                for c in &t.columns {
                    push(
                        &mut items,
                        &c.name,
                        CompletionItemKind::FIELD,
                        format!("{} · {}", t.name, c.kind),
                    );
                }
            }
        }
        // Project symbols of the same language family.
        let family = lang.map(phorge_syntax::Lang::family);
        for s in &self.symbol_index {
            let same =
                phorge_syntax::Lang::from_path(&s.path).map(phorge_syntax::Lang::family) == family;
            if !same {
                continue;
            }
            let kind = match s.kind {
                "class" | "interface" | "trait" | "enum" => CompletionItemKind::CLASS,
                "method" => CompletionItemKind::METHOD,
                "function" => CompletionItemKind::FUNCTION,
                "constant" => CompletionItemKind::CONSTANT,
                "property" => CompletionItemKind::PROPERTY,
                _ => CompletionItemKind::TEXT,
            };
            let file = s
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            push(&mut items, &s.name, kind, format!("{} · {file}", s.kind));
        }
        // Words already in this file (variables keep their `$`).
        let text = &od.doc.text;
        let cur = od.cursor_byte();
        let mut start = None;
        for (i, c) in text
            .char_indices()
            .chain(std::iter::once((text.len(), ' ')))
        {
            let word_char = c.is_alphanumeric() || c == '_' || (c == '$' && start.is_none());
            match (word_char, start) {
                (true, None) => start = Some(i),
                (false, Some(st)) => {
                    start = None;
                    let w = &text[st..i];
                    // Skip the word being typed and short or numeric words.
                    if !(st..=i).contains(&cur)
                        && w.trim_start_matches('$').len() >= 3
                        && !w.starts_with(|c: char| c.is_ascii_digit())
                    {
                        push(
                            &mut items,
                            w,
                            CompletionItemKind::TEXT,
                            "word in file".into(),
                        );
                    }
                }
                _ => {}
            }
        }
        items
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

const PHP_KEYWORDS: &[&str] = &[
    "abstract",
    "array",
    "break",
    "case",
    "catch",
    "class",
    "clone",
    "const",
    "continue",
    "declare",
    "default",
    "echo",
    "else",
    "elseif",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "fn",
    "for",
    "foreach",
    "function",
    "global",
    "if",
    "implements",
    "include",
    "include_once",
    "instanceof",
    "insteadof",
    "interface",
    "isset",
    "list",
    "match",
    "namespace",
    "new",
    "null",
    "private",
    "protected",
    "public",
    "readonly",
    "require",
    "require_once",
    "return",
    "static",
    "switch",
    "throw",
    "trait",
    "true",
    "try",
    "unset",
    "use",
    "while",
    "yield",
    "string",
    "int",
    "float",
    "bool",
    "void",
    "mixed",
    "never",
    "iterable",
    "callable",
    "object",
    "self",
    "parent",
    "$this",
];

const JS_KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "from",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "yield",
    "interface",
    "type",
    "enum",
    "implements",
    "readonly",
    "keyof",
    "as",
    "string",
    "number",
    "boolean",
    "unknown",
    "never",
    "any",
    "Promise",
    "console",
    "useState",
    "useEffect",
    "useMemo",
    "useCallback",
    "useRef",
    "useContext",
];

const GO_KEYWORDS: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
    "bool",
    "byte",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "any",
    "comparable",
    "true",
    "false",
    "nil",
    "iota",
    "append",
    "cap",
    "clear",
    "close",
    "copy",
    "delete",
    "len",
    "make",
    "max",
    "min",
    "new",
    "panic",
    "print",
    "println",
    "recover",
    "context",
    "errors",
    "fmt",
    "strings",
    "strconv",
];

const PY_KEYWORDS: &[&str] = &[
    "False",
    "None",
    "True",
    "and",
    "as",
    "assert",
    "async",
    "await",
    "break",
    "class",
    "continue",
    "def",
    "del",
    "elif",
    "else",
    "except",
    "finally",
    "for",
    "from",
    "global",
    "if",
    "import",
    "in",
    "is",
    "lambda",
    "match",
    "case",
    "nonlocal",
    "not",
    "or",
    "pass",
    "raise",
    "return",
    "try",
    "while",
    "with",
    "yield",
    "self",
    "cls",
    "print",
    "len",
    "range",
    "enumerate",
    "zip",
    "isinstance",
    "dict",
    "list",
    "set",
    "tuple",
    "str",
    "int",
    "float",
    "bool",
    "bytes",
    "open",
    "super",
    "property",
    "staticmethod",
    "classmethod",
    "dataclass",
    "__init__",
    "__name__",
    "__main__",
    "Exception",
    "ValueError",
    "TypeError",
    "KeyError",
    "Optional",
    "Any",
];
