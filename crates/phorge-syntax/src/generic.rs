//! Languages defined by plugins: a keyword lexer (comments, strings,
//! numbers, keywords, types, constants, calls) — no grammar needed.
//! Plugins register them once; `highlight_by_name` and
//! `line_comment_for` then know their files.

use std::collections::HashSet;
use std::sync::RwLock;

use crate::highlight::{HighlightKind as K, HighlightSpan};

#[derive(Debug, Clone, Default)]
pub struct GenericLang {
    pub name: String,
    /// Lower case, without the dot.
    pub extensions: Vec<String>,
    pub file_names: Vec<String>,
    pub line_comment: String,
    pub block_comment: Option<(String, String)>,
    pub strings: Vec<String>,
    pub keywords: HashSet<String>,
    pub types: HashSet<String>,
    pub constants: HashSet<String>,
    pub case_sensitive: bool,
}

impl GenericLang {
    /// Normalises word lists for case-insensitive languages.
    pub fn new(mut self) -> Self {
        if !self.case_sensitive {
            let lower = |s: HashSet<String>| s.into_iter().map(|w| w.to_lowercase()).collect();
            self.keywords = lower(std::mem::take(&mut self.keywords));
            self.types = lower(std::mem::take(&mut self.types));
            self.constants = lower(std::mem::take(&mut self.constants));
        }
        self.extensions = self
            .extensions
            .iter()
            .map(|e| e.trim_start_matches('.').to_lowercase())
            .collect();
        self
    }

    pub fn handles(&self, file_name: &str) -> bool {
        let lower = file_name.to_lowercase();
        self.file_names
            .iter()
            .any(|f| f.eq_ignore_ascii_case(file_name))
            || lower
                .rsplit_once('.')
                .is_some_and(|(_, ext)| self.extensions.iter().any(|e| e == ext))
    }
}

static LANGS: RwLock<Vec<GenericLang>> = RwLock::new(Vec::new());

/// Replaces the plugin languages (called when plugins load).
pub fn set_languages(langs: Vec<GenericLang>) {
    if let Ok(mut l) = LANGS.write() {
        *l = langs.into_iter().map(GenericLang::new).collect();
    }
}

/// The plugin language for a file name, if any.
pub fn language_for(file_name: &str) -> Option<GenericLang> {
    LANGS
        .read()
        .ok()?
        .iter()
        .find(|l| l.handles(file_name))
        .cloned()
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub fn highlight(text: &str, lang: &GenericLang) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    let mut push = |start: usize, end: usize, kind: K| {
        if end > start {
            out.push(HighlightSpan { start, end, kind });
        }
    };
    let bytes = text.len();
    let mut i = 0;
    let mut prev_ident = false;
    while i < bytes {
        let rest = &text[i..];
        // Comments.
        if let Some((open, close)) = &lang.block_comment
            && !open.is_empty()
            && rest.starts_with(open.as_str())
        {
            let end = rest[open.len()..]
                .find(close.as_str())
                .map_or(bytes, |at| i + open.len() + at + close.len());
            push(i, end, K::Comment);
            i = end;
            prev_ident = false;
            continue;
        }
        if !lang.line_comment.is_empty() && rest.starts_with(lang.line_comment.as_str()) {
            let end = rest.find('\n').map_or(bytes, |at| i + at);
            push(i, end, K::Comment);
            i = end;
            prev_ident = false;
            continue;
        }
        // Strings (a backslash escapes the next character).
        if let Some(q) = lang
            .strings
            .iter()
            .find(|q| !q.is_empty() && rest.starts_with(q.as_str()))
        {
            let mut j = i + q.len();
            let mut end = bytes;
            while j < bytes {
                let r = &text[j..];
                if r.starts_with(q.as_str()) {
                    end = j + q.len();
                    break;
                }
                let c = r.chars().next().unwrap_or(' ');
                if c == '\\' {
                    j += 1;
                    if let Some(n) = text[j..].chars().next() {
                        j += n.len_utf8();
                    }
                    continue;
                }
                // Single-character quotes stop at the end of the line.
                if c == '\n' && q.chars().count() == 1 {
                    end = j;
                    break;
                }
                j += c.len_utf8();
            }
            push(i, end, K::String);
            i = end;
            prev_ident = false;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        if c.is_ascii_digit() && !prev_ident {
            let len = rest
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '_'))
                .unwrap_or(rest.len());
            push(i, i + len, K::Number);
            i += len;
            continue;
        }
        if is_ident(c) {
            let len = rest.find(|ch: char| !is_ident(ch)).unwrap_or(rest.len());
            let word = &rest[..len];
            let key = if lang.case_sensitive {
                word.to_owned()
            } else {
                word.to_lowercase()
            };
            let kind = if lang.keywords.contains(&key) {
                Some(K::Keyword)
            } else if lang.types.contains(&key) {
                Some(K::Type)
            } else if lang.constants.contains(&key) {
                Some(K::Constant)
            } else if rest[len..].trim_start_matches([' ', '\t']).starts_with('(') {
                Some(K::Function)
            } else {
                None
            };
            if let Some(k) = kind {
                push(i, i + len, k);
            }
            i += len;
            prev_ident = true;
            continue;
        }
        prev_ident = false;
        i += c.len_utf8();
    }
    out
}

/// The line-comment marker for a file: built-in languages by extension,
/// then plugin languages. `None`: the caller's default (`//`).
pub fn line_comment_for(file_name: &str) -> Option<String> {
    let lower = file_name.to_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    let builtin = match lower.as_str() {
        "dockerfile" | "makefile" | "gemfile" | "rakefile" | "procfile" | ".gitignore"
        | ".dockerignore" | ".editorconfig" => Some("#"),
        n if n.starts_with(".env") => Some("#"),
        _ => match ext {
            "py" | "pyi" | "pyw" | "rb" | "sh" | "bash" | "zsh" | "fish" | "yml" | "yaml"
            | "toml" | "conf" | "r" | "pl" | "ps1" | "tf" | "neon" | "gitignore" => Some("#"),
            "ini" => Some(";"),
            "sql" | "lua" | "hs" => Some("--"),
            "bat" | "cmd" => Some("REM"),
            "tex" | "erl" => Some("%"),
            _ => None,
        },
    };
    if let Some(b) = builtin {
        return Some(b.to_owned());
    }
    language_for(file_name)
        .map(|l| l.line_comment)
        .filter(|c| !c.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ruby() -> GenericLang {
        GenericLang {
            name: "Ruby".into(),
            extensions: vec!["RB".into()],
            file_names: vec!["Gemfile".into()],
            line_comment: "#".into(),
            block_comment: Some(("=begin".into(), "=end".into())),
            strings: vec!["\"".into(), "'".into()],
            keywords: ["def", "end", "class"].map(String::from).into(),
            types: ["String"].map(String::from).into(),
            constants: ["nil", "true"].map(String::from).into(),
            case_sensitive: true,
        }
        .new()
    }

    fn kinds<'a>(text: &'a str, l: &GenericLang) -> Vec<(&'a str, K)> {
        highlight(text, l)
            .into_iter()
            .map(|s| (&text[s.start..s.end], s.kind))
            .collect()
    }

    #[test]
    fn lexes_a_keyword_language() {
        let l = ruby();
        let src = "class User # a model\n  def name(x2) \"a \\\" b\" 'c' 42 nil String puts(1)\nend\n=begin\nnote\n=end";
        assert_eq!(
            kinds(src, &l),
            vec![
                ("class", K::Keyword),
                ("# a model", K::Comment),
                ("def", K::Keyword),
                ("name", K::Function),
                ("\"a \\\" b\"", K::String),
                ("'c'", K::String),
                ("42", K::Number),
                ("nil", K::Constant),
                ("String", K::Type),
                ("puts", K::Function),
                ("1", K::Number),
                ("end", K::Keyword),
                ("=begin\nnote\n=end", K::Comment),
            ]
        );
        assert!(l.handles("app.rb") && l.handles("Gemfile") && !l.handles("app.py"));
    }

    #[test]
    fn registry_and_comment_markers() {
        set_languages(vec![ruby()]);
        assert_eq!(line_comment_for("x.rb").as_deref(), Some("#"));
        assert_eq!(line_comment_for("a.py").as_deref(), Some("#"));
        assert_eq!(line_comment_for("q.sql").as_deref(), Some("--"));
        assert_eq!(line_comment_for("a.php"), None);
        assert!(crate::highlight_by_name("Gemfile", "def x\nend").is_some());
        assert!(crate::highlight_by_name("a.unknown", "x").is_none());
    }
}
