//! Languages with a tree-sitter grammar.

use std::path::Path;

/// A language Phorge parses itself (highlighting, outline, syntax errors).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Php,
    JavaScript,
    TypeScript,
    /// TypeScript with JSX (`.tsx`).
    Tsx,
    Css,
    Json,
    Go,
    Python,
}

impl Lang {
    /// The language of a file name (`.blade.php` is a template, not PHP).
    pub fn from_file_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        if name.ends_with(".blade.php") {
            return None;
        }
        let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
        Some(match ext {
            "php" | "phtml" | "inc" | "php8" => Self::Php,
            // The JavaScript grammar parses JSX too.
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "css" => Self::Css,
            "json" | "jsonc" => Self::Json,
            "go" => Self::Go,
            "py" | "pyi" | "pyw" => Self::Python,
            _ => return None,
        })
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        Self::from_file_name(&path.file_name()?.to_string_lossy())
    }

    /// LSP `languageId` of a file.
    pub fn language_id(path: &Path) -> &'static str {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "jsx" => "javascriptreact",
            "tsx" => "typescriptreact",
            "js" | "mjs" | "cjs" => "javascript",
            "ts" | "mts" | "cts" => "typescript",
            "css" => "css",
            "scss" => "scss",
            "json" => "json",
            "vue" => "vue",
            "go" => "go",
            "py" | "pyi" | "pyw" => "python",
            "html" => "html",
            _ => "php",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Php => "PHP",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Tsx => "TSX",
            Self::Css => "CSS",
            Self::Json => "JSON",
            Self::Go => "Go",
            Self::Python => "Python",
        }
    }

    /// Languages whose symbols and words are offered to each other in
    /// completion: PHP, the JavaScript family, Go…
    pub fn family(self) -> u8 {
        match self {
            Self::Php => 0,
            Self::JavaScript | Self::TypeScript | Self::Tsx => 1,
            Self::Go => 2,
            Self::Css => 3,
            Self::Json => 4,
            Self::Python => 5,
        }
    }

    pub fn is_script(self) -> bool {
        matches!(self, Self::JavaScript | Self::TypeScript | Self::Tsx)
    }

    pub(crate) fn grammar(self) -> (tree_sitter::Language, String) {
        let js = tree_sitter_javascript::HIGHLIGHT_QUERY;
        let jsx = tree_sitter_javascript::JSX_HIGHLIGHT_QUERY;
        let ts = tree_sitter_typescript::HIGHLIGHTS_QUERY;
        match self {
            Self::Php => (
                tree_sitter_php::LANGUAGE_PHP.into(),
                tree_sitter_php::HIGHLIGHTS_QUERY.to_owned(),
            ),
            Self::JavaScript => (
                tree_sitter_javascript::LANGUAGE.into(),
                format!("{jsx}\n{js}"),
            ),
            // TypeScript's query only adds to JavaScript's; its patterns come first so they win.
            Self::TypeScript => (
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                format!("{ts}\n{js}"),
            ),
            Self::Tsx => (
                tree_sitter_typescript::LANGUAGE_TSX.into(),
                format!("{jsx}\n{ts}\n{js}"),
            ),
            Self::Css => (
                tree_sitter_css::LANGUAGE.into(),
                tree_sitter_css::HIGHLIGHTS_QUERY.to_owned(),
            ),
            Self::Json => (
                tree_sitter_json::LANGUAGE.into(),
                tree_sitter_json::HIGHLIGHTS_QUERY.to_owned(),
            ),
            Self::Go => (
                tree_sitter_go::LANGUAGE.into(),
                tree_sitter_go::HIGHLIGHTS_QUERY.to_owned(),
            ),
            Self::Python => (
                tree_sitter_python::LANGUAGE.into(),
                tree_sitter_python::HIGHLIGHTS_QUERY.to_owned(),
            ),
        }
    }
}
