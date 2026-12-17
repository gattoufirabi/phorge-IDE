//! Highlighting for Blade and Twig templates (and plain HTML): a small,
//! fast lexer rather than a full grammar. HTML tags and attributes, the
//! template delimiters, directives/tags and the expressions inside them.

use crate::{HighlightKind as K, HighlightSpan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateLang {
    Blade,
    Twig,
    Html,
}

impl TemplateLang {
    /// The template language of a file name, if any.
    pub fn from_file_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".blade.php") {
            Some(Self::Blade)
        } else if lower.ends_with(".twig") {
            Some(Self::Twig)
        } else if [
            ".html",
            ".htm",
            ".xml",
            ".xml.dist",
            ".svg",
            ".xsd",
            ".xsl",
            ".xslt",
            ".plist",
            ".csproj",
            ".xaml",
            ".xhtml",
            ".wsdl",
            ".rss",
            ".atom",
            ".props",
            ".targets",
        ]
        .iter()
        .any(|e| lower.ends_with(e))
        {
            Some(Self::Html)
        } else {
            None
        }
    }
}

const TWIG_KEYWORDS: &[&str] = &[
    "if",
    "else",
    "elseif",
    "endif",
    "for",
    "endfor",
    "in",
    "set",
    "endset",
    "block",
    "endblock",
    "extends",
    "include",
    "embed",
    "endembed",
    "macro",
    "endmacro",
    "import",
    "from",
    "as",
    "with",
    "only",
    "not",
    "and",
    "or",
    "is",
    "true",
    "false",
    "null",
    "none",
    "apply",
    "endapply",
    "verbatim",
    "endverbatim",
    "use",
    "do",
    "flush",
    "autoescape",
    "endautoescape",
    "sandbox",
    "endsandbox",
    "defined",
    "empty",
    "iterable",
    "same",
    "divisible",
    "by",
    "matches",
    "starts",
    "ends",
];

const PHP_KEYWORDS: &[&str] = &[
    "true",
    "false",
    "null",
    "new",
    "fn",
    "function",
    "return",
    "instanceof",
    "and",
    "or",
    "not",
    "isset",
    "empty",
    "as",
    "array",
    "match",
    "static",
    "self",
    "parent",
    "use",
    "if",
    "else",
    "foreach",
];

pub fn highlight(text: &str, lang: TemplateLang) -> Vec<HighlightSpan> {
    let mut l = Lexer {
        text,
        b: text.as_bytes(),
        out: Vec::new(),
        lang,
    };
    l.run();
    l.out
}

struct Lexer<'a> {
    text: &'a str,
    b: &'a [u8],
    out: Vec<HighlightSpan>,
    lang: TemplateLang,
}

impl Lexer<'_> {
    fn push(&mut self, start: usize, end: usize, kind: K) {
        if end > start {
            self.out.push(HighlightSpan { start, end, kind });
        }
    }

    fn starts(&self, i: usize, s: &str) -> bool {
        self.b[i..].starts_with(s.as_bytes())
    }

    /// Index just past `close`, searching from `from` (or the end).
    fn find(&self, from: usize, close: &str) -> usize {
        self.text[from..]
            .find(close)
            .map_or(self.b.len(), |j| from + j + close.len())
    }

    fn run(&mut self) {
        let mut i = 0;
        while i < self.b.len() {
            i = match self.template_at(i) {
                Some(next) => next,
                None => self.html_at(i),
            };
        }
    }

    /// Template syntax at `i`; returns the index after it.
    fn template_at(&mut self, i: usize) -> Option<usize> {
        match self.lang {
            TemplateLang::Blade => {
                if self.starts(i, "@{{") {
                    return Some(i + 3); // escaped: literal braces
                }
                if self.starts(i, "{{--") {
                    let end = self.find(i + 4, "--}}");
                    self.push(i, end, K::Comment);
                    return Some(end);
                }
                for (open, close) in [("{!!", "!!}"), ("{{", "}}")] {
                    if self.starts(i, open) {
                        return Some(self.delimited(i, open, close, false));
                    }
                }
                if self.b[i] == b'@'
                    && self.b.get(i + 1).is_some_and(u8::is_ascii_alphabetic)
                    && (i == 0 || !self.b[i - 1].is_ascii_alphanumeric())
                {
                    let mut j = i + 1;
                    while j < self.b.len()
                        && (self.b[j].is_ascii_alphanumeric() || self.b[j] == b'_')
                    {
                        j += 1;
                    }
                    self.push(i, j, K::Keyword);
                    let name = &self.text[i + 1..j];
                    if name == "php" && self.b.get(j) != Some(&b'(') {
                        let end = self.text[j..]
                            .find("@endphp")
                            .map_or(self.b.len(), |k| j + k);
                        self.expr(j, end);
                        return Some(end);
                    }
                    if self.b.get(j) == Some(&b'(') {
                        let close = self.matching_paren(j);
                        self.expr(j, close);
                        return Some(close);
                    }
                    return Some(j);
                }
                None
            }
            TemplateLang::Twig => {
                if self.starts(i, "{#") {
                    let end = self.find(i + 2, "#}");
                    self.push(i, end, K::Comment);
                    return Some(end);
                }
                if self.starts(i, "{{") {
                    return Some(self.delimited(i, "{{", "}}", false));
                }
                if self.starts(i, "{%") {
                    return Some(self.delimited(i, "{%", "%}", true));
                }
                None
            }
            TemplateLang::Html => None,
        }
    }

    /// `open expr close`: delimiters as operators, the inside as an expression.
    fn delimited(&mut self, i: usize, open: &str, close: &str, tag: bool) -> usize {
        let mut start = i + open.len();
        if matches!(self.b.get(start), Some(b'-' | b'~')) {
            start += 1;
        }
        let inner_end = self.text[start..]
            .find(close)
            .map_or(self.b.len(), |j| start + j);
        let end = (inner_end + close.len()).min(self.b.len());
        self.push(i, start, K::Operator);
        let mut body_end = inner_end;
        if body_end > start && matches!(self.b[body_end - 1], b'-' | b'~') {
            body_end -= 1;
        }
        if tag {
            // `{% name …`: the tag name is a keyword whatever it is.
            let mut s = start;
            while s < body_end && self.b[s].is_ascii_whitespace() {
                s += 1;
            }
            let mut e = s;
            while e < body_end && (self.b[e].is_ascii_alphanumeric() || self.b[e] == b'_') {
                e += 1;
            }
            self.push(s, e, K::Keyword);
            self.expr(e, body_end);
        } else {
            self.expr(start, body_end);
        }
        self.push(body_end, end, K::Operator);
        end
    }

    fn matching_paren(&self, open: usize) -> usize {
        let mut depth = 0usize;
        let mut j = open;
        while j < self.b.len() {
            match self.b[j] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return j + 1;
                    }
                }
                q @ (b'\'' | b'"') => j = self.string_end(j, q) - 1,
                _ => {}
            }
            j += 1;
        }
        self.b.len()
    }

    fn string_end(&self, i: usize, q: u8) -> usize {
        let mut j = i + 1;
        while j < self.b.len() {
            match self.b[j] {
                b'\\' => j += 1,
                c if c == q => return j + 1,
                _ => {}
            }
            j += 1;
        }
        self.b.len()
    }

    /// PHP-ish (Blade) or Twig expression between `from` and `to`.
    fn expr(&mut self, from: usize, to: usize) {
        let twig = self.lang == TemplateLang::Twig;
        let mut i = from;
        while i < to {
            let c = self.b[i];
            match c {
                b'\'' | b'"' => {
                    let e = self.string_end(i, c).min(to);
                    self.push(i, e, K::String);
                    i = e;
                }
                b'$' if !twig => {
                    let e = self.ident_end(i + 1, to);
                    self.push(i, e, K::Variable);
                    i = e.max(i + 1);
                }
                b'0'..=b'9' => {
                    let mut e = i;
                    while e < to
                        && (self.b[e].is_ascii_digit() || self.b[e] == b'.' || self.b[e] == b'_')
                    {
                        e += 1;
                    }
                    self.push(i, e, K::Number);
                    i = e;
                }
                c if c.is_ascii_alphabetic() || c == b'_' || c == b'\\' => {
                    let e = self.ident_end(i, to);
                    let word = &self.text[i..e];
                    let prev = self.text[from..i].trim_end();
                    let next = self.text[e..to].trim_start();
                    let kind = if prev.ends_with("->")
                        || prev.ends_with("?->")
                        || (twig && prev.ends_with('.'))
                    {
                        K::Property
                    } else if (twig && prev.ends_with('|')) || next.starts_with('(') {
                        K::Function
                    } else if next.starts_with("::") || word.contains('\\') {
                        K::Type
                    } else if (twig && TWIG_KEYWORDS.contains(&word))
                        || (!twig && PHP_KEYWORDS.contains(&word))
                    {
                        K::Keyword
                    } else if twig {
                        K::Variable
                    } else if word.chars().all(|ch| ch.is_ascii_uppercase() || ch == '_') {
                        K::Constant
                    } else {
                        K::Type
                    };
                    self.push(i, e, kind);
                    i = e;
                }
                _ => {
                    // Skip one char (UTF-8 aware).
                    i += self.text[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
        }
    }

    fn ident_end(&self, mut i: usize, to: usize) -> usize {
        while i < to
            && (self.b[i].is_ascii_alphanumeric()
                || self.b[i] == b'_'
                || self.b[i] == b'\\'
                || self.b[i] >= 0x80)
        {
            i += 1;
        }
        i
    }

    /// HTML at `i`: a comment, a tag, or one character of text.
    fn html_at(&mut self, i: usize) -> usize {
        if self.starts(i, "<!--") {
            let end = self.find(i + 4, "-->");
            self.push(i, end, K::Comment);
            return end;
        }
        if self.b[i] == b'<'
            && self
                .b
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'/' || *c == b'!')
        {
            return self.tag(i);
        }
        i + self.text[i..].chars().next().map_or(1, char::len_utf8)
    }

    fn tag(&mut self, i: usize) -> usize {
        let mut j = i + 1;
        if matches!(self.b.get(j), Some(b'/' | b'!')) {
            j += 1;
        }
        let name_start = j;
        while j < self.b.len()
            && (self.b[j].is_ascii_alphanumeric() || matches!(self.b[j], b'-' | b':' | b'.'))
        {
            j += 1;
        }
        self.push(i, name_start, K::Operator);
        self.push(name_start, j, K::Tag);
        while j < self.b.len() {
            if let Some(next) = self.template_at(j) {
                j = next;
                continue;
            }
            match self.b[j] {
                b'>' => {
                    self.push(j, j + 1, K::Operator);
                    return j + 1;
                }
                b'/' if self.b.get(j + 1) == Some(&b'>') => {
                    self.push(j, j + 2, K::Operator);
                    return j + 2;
                }
                q @ (b'"' | b'\'') => {
                    let e = self.string_end(j, q);
                    self.push(j, e, K::String);
                    j = e;
                }
                c if c.is_ascii_alphabetic() || matches!(c, b'@' | b':' | b'_' | b'-') => {
                    let s = j;
                    while j < self.b.len()
                        && (self.b[j].is_ascii_alphanumeric()
                            || matches!(self.b[j], b'-' | b':' | b'.' | b'@' | b'_'))
                    {
                        j += 1;
                    }
                    self.push(s, j, K::Property);
                }
                _ => j += self.text[j..].chars().next().map_or(1, char::len_utf8),
            }
        }
        j
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str, lang: TemplateLang) -> Vec<(&str, K)> {
        let spans = highlight(text, lang);
        // Spans must be sorted and non-overlapping for the painter.
        assert!(
            spans.windows(2).all(|w| w[0].end <= w[1].start),
            "{spans:?}"
        );
        spans
            .iter()
            .map(|s| (&text[s.start..s.end], s.kind))
            .collect()
    }

    #[test]
    fn blade() {
        let k = kinds(
            "<div class=\"x\">{{ $user->name }} @if($a > 1) {{-- note --}} @endif</div>",
            TemplateLang::Blade,
        );
        assert!(k.contains(&("div", K::Tag)));
        assert!(k.contains(&("class", K::Property)));
        assert!(k.contains(&("\"x\"", K::String)));
        assert!(k.contains(&("$user", K::Variable)));
        assert!(k.contains(&("name", K::Property)));
        assert!(k.contains(&("@if", K::Keyword)));
        assert!(k.contains(&("{{-- note --}}", K::Comment)));
        assert!(k.contains(&("@endif", K::Keyword)));
        // Emails are not directives.
        assert!(
            !kinds("a@b.com", TemplateLang::Blade)
                .iter()
                .any(|(_, k)| *k == K::Keyword)
        );
    }

    #[test]
    fn twig() {
        let k = kinds(
            "{% for user in users %}{{ user.name|upper }}{# c #}{% endfor %}",
            TemplateLang::Twig,
        );
        assert!(k.contains(&("for", K::Keyword)));
        assert!(k.contains(&("in", K::Keyword)));
        assert!(k.contains(&("users", K::Variable)));
        assert!(k.contains(&("name", K::Property)));
        assert!(k.contains(&("upper", K::Function)));
        assert!(k.contains(&("{# c #}", K::Comment)));
        assert!(k.contains(&("endfor", K::Keyword)));
    }

    #[test]
    fn detects_languages() {
        assert_eq!(
            TemplateLang::from_file_name("welcome.blade.php"),
            Some(TemplateLang::Blade)
        );
        assert_eq!(
            TemplateLang::from_file_name("base.html.twig"),
            Some(TemplateLang::Twig)
        );
        assert_eq!(TemplateLang::from_file_name("User.php"), None);
    }
}
