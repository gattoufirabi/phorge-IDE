//! Syntax services on top of tree-sitter (PHP, JavaScript / TypeScript /
//! JSX / TSX, CSS, JSON): incremental parsing,
//! semantic highlighting spans, a structure outline and syntax errors.
//! These work offline, without a language server.

mod config_langs;
mod generic;
mod highlight;
mod lang;
mod outline;
mod rename;
mod script_langs;
mod template;

pub use config_langs::{ConfigLang, DOCKER_INSTRUCTIONS, highlight as highlight_config};
pub use generic::{GenericLang, language_for, line_comment_for, set_languages};
pub use highlight::{HighlightKind, HighlightSpan};
pub use lang::Lang;
pub use outline::{OutlineItem, OutlineKind};
pub use script_langs::{SQL_KEYWORDS, outline_by_name};
pub use template::{TemplateLang, highlight as highlight_template};

/// Highlights for files the lexers cover (templates, Dockerfile, YAML,
/// `.env`/INI), by file name; None for other files.
pub fn highlight_by_name(name: &str, text: &str) -> Option<Vec<HighlightSpan>> {
    if let Some(l) = TemplateLang::from_file_name(name) {
        return Some(template::highlight(text, l));
    }
    if let Some(l) = ConfigLang::from_file_name(name) {
        return Some(config_langs::highlight(text, l));
    }
    generic::language_for(name).map(|l| generic::highlight(text, &l))
}

/// The display name of a file's language, for files without a grammar.
pub fn language_name(name: &str) -> Option<String> {
    if let Some(l) = TemplateLang::from_file_name(name) {
        let lower = name.to_ascii_lowercase();
        return Some(match l {
            TemplateLang::Blade => "Blade".into(),
            TemplateLang::Twig => "Twig".into(),
            TemplateLang::Html if lower.ends_with(".html") || lower.ends_with(".htm") => {
                "HTML".into()
            }
            TemplateLang::Html => "XML".into(),
        });
    }
    if let Some(l) = ConfigLang::from_file_name(name) {
        return Some(if ConfigLang::is_compose_file(name) {
            "Docker Compose".into()
        } else {
            l.name().into()
        });
    }
    generic::language_for(name).map(|l| l.name)
}

use tree_sitter::{InputEdit, Parser, Point, Query, Tree};

/// A syntax error found by the parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub start_byte: usize,
    pub end_byte: usize,
    pub message: String,
}

/// Parsed state of one document. Reparses incrementally on each update.
pub struct SyntaxTree {
    parser: Parser,
    tree: Option<Tree>,
    text: String,
    highlights: Query,
    lang: Lang,
}

impl std::fmt::Debug for SyntaxTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyntaxTree")
            .field("bytes", &self.text.len())
            .finish_non_exhaustive()
    }
}

impl SyntaxTree {
    pub fn new_php(text: &str) -> Self {
        Self::new(Lang::Php, text)
    }

    pub fn new(lang: Lang, text: &str) -> Self {
        let (language, query) = lang.grammar();
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .expect("bundled grammar ABI matches tree-sitter");
        let highlights = Query::new(&language, &query).expect("bundled highlight query is valid");
        let tree = parser.parse(text, None);
        Self {
            parser,
            tree,
            text: text.to_owned(),
            highlights,
            lang,
        }
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// Re-parses after `new_text` replaced the previous text. Only the
    /// changed region (common prefix/suffix diff) is re-analysed.
    pub fn update(&mut self, new_text: &str) {
        if new_text == self.text {
            return;
        }
        if let Some(tree) = self.tree.as_mut() {
            tree.edit(&diff_edit(&self.text, new_text));
        }
        self.tree = self.parser.parse(new_text, self.tree.as_ref());
        new_text.clone_into(&mut self.text);
    }

    pub fn highlights(&self) -> Vec<HighlightSpan> {
        self.tree
            .as_ref()
            .map(|t| highlight::compute(&self.highlights, t, &self.text))
            .unwrap_or_default()
    }

    pub fn outline(&self) -> Vec<OutlineItem> {
        self.tree
            .as_ref()
            .map(|t| match self.lang {
                Lang::Php => outline::compute(t, &self.text),
                l if l.is_script() => outline::compute_script(t, &self.text),
                Lang::Go => outline::compute_go(t, &self.text),
                Lang::Python => outline::compute_python(t, &self.text),
                _ => Vec::new(),
            })
            .unwrap_or_default()
    }

    /// Local variable at `byte` and all its occurrences (byte ranges,
    /// including the `$`) in the enclosing function. `None` if the cursor
    /// is not on a renameable variable.
    pub fn local_variable_occurrences(
        &self,
        byte: usize,
    ) -> Option<(String, Vec<std::ops::Range<usize>>)> {
        if self.lang != Lang::Php {
            return None;
        }
        rename::local_variable_ranges(self.tree.as_ref()?, &self.text, byte)
    }

    pub fn errors(&self, limit: usize) -> Vec<SyntaxError> {
        let mut out = Vec::new();
        let Some(tree) = &self.tree else { return out };
        if !tree.root_node().has_error() {
            return out;
        }
        let mut cursor = tree.walk();
        'walk: loop {
            let node = cursor.node();
            if node.is_error() || node.is_missing() {
                let message = if node.is_missing() {
                    format!("Syntax error: missing `{}`", node.kind())
                } else {
                    "Syntax error: unexpected code".to_owned()
                };
                out.push(SyntaxError {
                    start_byte: node.start_byte(),
                    end_byte: node.end_byte(),
                    message,
                });
                if out.len() >= limit {
                    break;
                }
            } else if node.has_error() && cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    break 'walk;
                }
            }
        }
        out
    }
}

fn point_at(text: &str, byte: usize) -> Point {
    let before = &text[..byte];
    let row = before.matches('\n').count();
    let column = before.rfind('\n').map_or(byte, |nl| byte - nl - 1);
    Point { row, column }
}

fn diff_edit(old: &str, new: &str) -> InputEdit {
    let mut prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let mut suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    InputEdit {
        start_byte: prefix,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: point_at(old, prefix),
        old_end_position: point_at(old, old_end),
        new_end_position: point_at(new, new_end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "<?php\nnamespace App;\n\nclass User {\n    private string $name;\n    public function greet(): string { return \"hi\"; }\n}\n\nfunction helper(int $x) { return $x * 2; }\n";

    #[test]
    fn script_languages_parse_highlight_and_outline() {
        let tsx = "import React from 'react';\n\ninterface Props { title: string }\n\nexport default function Page({ title }: Props) {\n  const [n, setN] = useState(0);\n  return <Layout className=\"x\">{title}</Layout>;\n}\n\nexport const Card = ({ a }: { a: number }) => <div>{a}</div>;\nclass Store { count = 0; inc() { this.count++; } }\n";
        let t = SyntaxTree::new(Lang::Tsx, tsx);
        assert!(t.errors(5).is_empty(), "{:?}", t.errors(5));
        let spans = t.highlights();
        let kind_of = |needle: &str| {
            let at = tsx.find(needle).unwrap();
            spans
                .iter()
                .find(|s| s.start <= at && at < s.end)
                .map(|s| s.kind)
        };
        assert_eq!(kind_of("import"), Some(HighlightKind::Keyword));
        assert_eq!(kind_of("'react'"), Some(HighlightKind::String));
        // Components read as types, HTML elements as tags (upstream queries).
        assert_eq!(kind_of("Layout"), Some(HighlightKind::Type));
        assert_eq!(kind_of("div>"), Some(HighlightKind::Tag));
        assert_eq!(kind_of("className"), Some(HighlightKind::Property));
        assert_eq!(kind_of("string }"), Some(HighlightKind::Type));
        let names: Vec<(OutlineKind, String)> =
            t.outline().into_iter().map(|i| (i.kind, i.name)).collect();
        assert_eq!(
            names,
            vec![
                (OutlineKind::Interface, "Props".to_owned()),
                (OutlineKind::Function, "Page".to_owned()),
                (OutlineKind::Function, "Card".to_owned()),
                (OutlineKind::Class, "Store".to_owned()),
            ]
        );
        assert_eq!(t.outline()[3].children.len(), 2);
        let js = SyntaxTree::new(Lang::JavaScript, "const App = () => <main id=\"a\" />;\n");
        assert!(js.errors(5).is_empty());
        for (lang, text) in [
            (Lang::Css, ".a { color: red; }"),
            (Lang::Json, "{\"a\": [1, true]}"),
            (Lang::TypeScript, "let x: number = 1;"),
        ] {
            let t = SyntaxTree::new(lang, text);
            assert!(
                t.errors(5).is_empty() && !t.highlights().is_empty(),
                "{lang:?}"
            );
        }
        assert_eq!(Lang::from_file_name("page.TSX"), Some(Lang::Tsx));
        assert_eq!(Lang::from_file_name("a.blade.php"), None);
        assert_eq!(
            Lang::language_id(std::path::Path::new("x/Button.jsx")),
            "javascriptreact"
        );
    }

    #[test]
    fn go_parses_highlights_and_outlines() {
        let go = "package main\n\nimport \"fmt\"\n\nconst Version = \"1.0\"\n\ntype User struct {\n\tName string\n}\n\ntype Greeter interface {\n\tGreet() string\n}\n\nfunc (u *User) Greet() string {\n\treturn fmt.Sprintf(\"hi %s\", u.Name)\n}\n\nfunc main() {\n\tfmt.Println(Version)\n}\n";
        let t = SyntaxTree::new(Lang::Go, go);
        assert!(t.errors(5).is_empty(), "{:?}", t.errors(5));
        let spans = t.highlights();
        let kind_of = |needle: &str| {
            let at = go.find(needle).unwrap();
            spans
                .iter()
                .find(|s| s.start <= at && at < s.end)
                .map(|s| s.kind)
        };
        assert_eq!(kind_of("func main"), Some(HighlightKind::Keyword));
        assert_eq!(kind_of("\"fmt\""), Some(HighlightKind::String));
        let names: Vec<(OutlineKind, String)> =
            t.outline().into_iter().map(|i| (i.kind, i.name)).collect();
        assert_eq!(
            names,
            vec![
                (OutlineKind::Constant, "Version".to_owned()),
                (OutlineKind::Class, "User".to_owned()),
                (OutlineKind::Interface, "Greeter".to_owned()),
                (OutlineKind::Method, "Greet".to_owned()),
                (OutlineKind::Function, "main".to_owned()),
            ]
        );
        assert_eq!(Lang::language_id(std::path::Path::new("x/main.go")), "go");
    }

    #[test]
    fn python_parses_highlights_and_outlines() {
        let py = "import os\n\nMAX = 3\n\n\n@dataclass\nclass User:\n    name: str\n\n    def greet(self) -> str:\n        return f\"hi {self.name}\"\n\n    @property\n    def upper(self):\n        return self.name.upper()\n\n\nasync def main():\n    print(User('Ada').greet())\n";
        let t = SyntaxTree::new(Lang::Python, py);
        assert!(t.errors(5).is_empty(), "{:?}", t.errors(5));
        let spans = t.highlights();
        let kind_of = |needle: &str| {
            let at = py.find(needle).unwrap();
            spans
                .iter()
                .find(|s| s.start <= at && at < s.end)
                .map(|s| s.kind)
        };
        assert_eq!(kind_of("import"), Some(HighlightKind::Keyword));
        assert_eq!(kind_of("'Ada'"), Some(HighlightKind::String));
        let outline = t.outline();
        let names: Vec<(OutlineKind, String)> =
            outline.iter().map(|i| (i.kind, i.name.clone())).collect();
        assert_eq!(
            names,
            vec![
                (OutlineKind::Constant, "MAX".to_owned()),
                (OutlineKind::Class, "User".to_owned()),
                (OutlineKind::Function, "main".to_owned()),
            ]
        );
        let methods: Vec<&str> = outline[1]
            .children
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(methods, ["greet", "upper"]);
        assert_eq!(
            Lang::language_id(std::path::Path::new("app/main.py")),
            "python"
        );
    }

    #[test]
    fn highlights_cover_keywords_strings_and_variables() {
        let tree = SyntaxTree::new_php(SRC);
        let spans = tree.highlights();
        let kind_of = |needle: &str| {
            let at = SRC.find(needle).unwrap();
            spans
                .iter()
                .find(|s| s.start <= at && at < s.end)
                .map(|s| s.kind)
        };
        assert_eq!(kind_of("class"), Some(HighlightKind::Keyword));
        assert_eq!(kind_of("\"hi\""), Some(HighlightKind::String));
        assert_eq!(kind_of("x * 2"), Some(HighlightKind::Variable));
        assert_eq!(kind_of("greet"), Some(HighlightKind::Function));
        // Spans are sorted and non-overlapping.
        assert!(spans.windows(2).all(|w| w[0].end <= w[1].start));
    }

    #[test]
    fn outline_nests_methods_in_classes() {
        let tree = SyntaxTree::new_php(SRC);
        let outline = tree.outline();
        let names: Vec<_> = outline.iter().map(|i| (i.kind, i.name.as_str())).collect();
        assert_eq!(
            names,
            [
                (OutlineKind::Namespace, "App"),
                (OutlineKind::Class, "User"),
                (OutlineKind::Function, "helper")
            ]
        );
        let members: Vec<_> = outline[1]
            .children
            .iter()
            .map(|i| i.name.as_str())
            .collect();
        assert_eq!(members, ["$name", "greet"]);
    }

    #[test]
    fn local_rename_stays_in_function_scope() {
        let src = "<?php\nfunction a($x) { $y = fn() => $x; return $x + 1; }\nfunction b($x) { return $x; }\n";
        let tree = SyntaxTree::new_php(src);
        let at = src.find("return $x + 1").unwrap() + 8; // inside `$x`
        let (name, ranges) = tree.local_variable_occurrences(at).unwrap();
        assert_eq!(name, "$x");
        assert_eq!(ranges.len(), 3); // parameter, arrow fn capture, return
        let b_start = src.find("function b").unwrap();
        assert!(ranges.iter().all(|r| r.start < b_start));
        assert!(
            tree.local_variable_occurrences(src.find("function").unwrap())
                .is_none()
        );
    }

    #[test]
    fn this_is_not_renameable() {
        let src = "<?php\nclass A { function f() { return $this; } }\n";
        let tree = SyntaxTree::new_php(src);
        assert!(
            tree.local_variable_occurrences(src.find("$this").unwrap() + 1)
                .is_none()
        );
    }

    #[test]
    fn incremental_update_and_errors() {
        let mut tree = SyntaxTree::new_php(SRC);
        assert!(tree.errors(10).is_empty());
        let broken = SRC.replace("return $x * 2;", "return $x * ;");
        tree.update(&broken);
        assert!(!tree.errors(10).is_empty());
        tree.update(SRC);
        assert!(tree.errors(10).is_empty());
    }
}
