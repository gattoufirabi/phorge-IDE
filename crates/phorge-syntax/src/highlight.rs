use tree_sitter::{Query, QueryCursor, StreamingIterator, Tree};

/// Theme-facing highlight categories. Kept small and stable so themes stay
/// simple to write; tree-sitter capture names are mapped onto these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HighlightKind {
    Keyword,
    Function,
    Type,
    Variable,
    Property,
    Constant,
    String,
    Number,
    Comment,
    Operator,
    Tag,
    Namespace,
}

impl HighlightKind {
    pub const ALL: [Self; 12] = [
        Self::Keyword,
        Self::Function,
        Self::Type,
        Self::Variable,
        Self::Property,
        Self::Constant,
        Self::String,
        Self::Number,
        Self::Comment,
        Self::Operator,
        Self::Tag,
        Self::Namespace,
    ];

    /// Key used in theme files.
    pub fn key(self) -> &'static str {
        match self {
            Self::Keyword => "keyword",
            Self::Function => "function",
            Self::Type => "type",
            Self::Variable => "variable",
            Self::Property => "property",
            Self::Constant => "constant",
            Self::String => "string",
            Self::Number => "number",
            Self::Comment => "comment",
            Self::Operator => "operator",
            Self::Tag => "tag",
            Self::Namespace => "namespace",
        }
    }

    fn from_capture(name: &str) -> Option<Self> {
        let root = name.split('.').next().unwrap_or(name);
        Some(match root {
            "keyword" | "import" | "charset" | "keyframes" | "media" | "supports" => Self::Keyword,
            "function" | "constructor" => Self::Function,
            "type" => Self::Type,
            "variable" => Self::Variable,
            "property" | "attribute" => Self::Property,
            "constant" => Self::Constant,
            "string" | "escape" => Self::String,
            "number" => Self::Number,
            "comment" => Self::Comment,
            "operator" => Self::Operator,
            "tag" => Self::Tag,
            "module" | "namespace" => Self::Namespace,
            _ => return None,
        })
    }
}

/// A highlighted byte range. Spans are sorted and never overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightSpan {
    pub start: usize,
    pub end: usize,
    pub kind: HighlightKind,
}

pub(crate) fn compute(query: &Query, tree: &Tree, text: &str) -> Vec<HighlightSpan> {
    let kinds: Vec<Option<HighlightKind>> = query
        .capture_names()
        .iter()
        .map(|n| HighlightKind::from_capture(n))
        .collect();

    // Collect captures; for identical ranges the earliest pattern wins
    // (tree-sitter convention), and nested nodes override their parents.
    let mut caps: Vec<(usize, usize, usize, HighlightKind)> = Vec::new();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), text.as_bytes());
    while let Some(m) = matches.next() {
        for c in m.captures {
            if let Some(kind) = kinds[c.index as usize] {
                caps.push((
                    c.node.start_byte(),
                    c.node.end_byte(),
                    m.pattern_index,
                    kind,
                ));
            }
        }
    }
    caps.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    caps.dedup_by(|b, a| a.0 == b.0 && a.1 == b.1);

    // Paint into a per-byte map, then run-length encode. Linear and simple;
    // the caller caches the result per document version.
    let mut paint: Vec<Option<HighlightKind>> = vec![None; text.len()];
    for (s, e, _, kind) in caps {
        paint[s..e].fill(Some(kind));
    }
    let mut spans = Vec::new();
    let mut i = 0;
    while i < paint.len() {
        let Some(kind) = paint[i] else {
            i += 1;
            continue;
        };
        let start = i;
        while i < paint.len() && paint[i] == Some(kind) {
            i += 1;
        }
        spans.push(HighlightSpan {
            start,
            end: i,
            kind,
        });
    }
    spans
}
