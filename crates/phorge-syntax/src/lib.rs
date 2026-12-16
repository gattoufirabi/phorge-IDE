//! PHP syntax services on top of tree-sitter: incremental parsing,
//! semantic highlighting spans, a structure outline and syntax errors.
//! These work offline, without a language server.

mod highlight;
mod outline;
mod rename;
mod template;

pub use highlight::{HighlightKind, HighlightSpan};
pub use outline::{OutlineItem, OutlineKind};
pub use template::{TemplateLang, highlight as highlight_template};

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
        let language: tree_sitter::Language = tree_sitter_php::LANGUAGE_PHP.into();
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .expect("tree-sitter-php ABI matches tree-sitter");
        let highlights = Query::new(&language, tree_sitter_php::HIGHLIGHTS_QUERY)
            .expect("bundled highlight query is valid");
        let tree = parser.parse(text, None);
        Self {
            parser,
            tree,
            text: text.to_owned(),
            highlights,
        }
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
            .map(|t| outline::compute(t, &self.text))
            .unwrap_or_default()
    }

    /// Local variable at `byte` and all its occurrences (byte ranges,
    /// including the `$`) in the enclosing function. `None` if the cursor
    /// is not on a renameable variable.
    pub fn local_variable_occurrences(
        &self,
        byte: usize,
    ) -> Option<(String, Vec<std::ops::Range<usize>>)> {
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
