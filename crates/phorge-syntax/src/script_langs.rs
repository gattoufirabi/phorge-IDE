//! Lexers for TOML, shell scripts (Bash / sh / zsh), PowerShell, Markdown,
//! directive-style config files (nginx, Apache, Caddy…) and ignore files,
//! plus a structure outline for every config / script file. Spans never
//! overlap: the editor colours each byte by the first span covering it.

use crate::{HighlightKind as K, HighlightSpan, OutlineItem, OutlineKind};

fn push(out: &mut Vec<HighlightSpan>, start: usize, end: usize, kind: K) {
    if end > start {
        out.push(HighlightSpan { start, end, kind });
    }
}

/// Each line with its byte offset (without the newline).
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    text.split_inclusive('\n').map(move |l| {
        let start = at;
        at += l.len();
        (start, l.trim_end_matches(['\n', '\r']))
    })
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn line_end(b: &[u8], i: usize) -> usize {
    b[i..]
        .iter()
        .position(|&c| c == b'\n')
        .map_or(b.len(), |p| i + p)
}

fn word_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && is_word(b[i]) {
        i += 1;
    }
    i
}

fn find_from(text: &str, i: usize, needle: &str) -> Option<usize> {
    text.get(i..)?.find(needle).map(|p| i + p)
}

fn looks_numeric(w: &str) -> bool {
    let w = w.trim_start_matches(['+', '-']);
    w.as_bytes().first().is_some_and(u8::is_ascii_digit)
}

// ----- TOML ------------------------------------------------------------------

pub(crate) fn toml(text: &str, out: &mut Vec<HighlightSpan>) {
    let b = text.as_bytes();
    let mut i = 0;
    // Brackets of the value being read: b'[' arrays, b'{' inline tables.
    let mut stack: Vec<u8> = Vec::new();
    let mut expect_key = true;
    while i < b.len() {
        let c = b[i];
        match c {
            b'\n' => {
                if stack.is_empty() {
                    expect_key = true;
                }
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b'#' => {
                let e = line_end(b, i);
                push(out, i, e, K::Comment);
                i = e;
            }
            b'[' if expect_key && stack.is_empty() => {
                // [table] / [[array.of.tables]]
                let e = line_end(b, i);
                let close = text[i..e].rfind(']').map_or(e, |p| i + p + 1);
                push(out, i, close, K::Type);
                i = close;
                expect_key = false;
            }
            b'"' | b'\'' => {
                let triple = if c == b'"' { "\"\"\"" } else { "'''" };
                let e = if text[i..].starts_with(triple) {
                    find_from(text, i + 3, triple).map_or(b.len(), |p| p + 3)
                } else {
                    let mut j = i + 1;
                    while j < b.len() && b[j] != c && b[j] != b'\n' {
                        if c == b'"' && b[j] == b'\\' {
                            j += 1;
                        }
                        j += 1;
                    }
                    (j + 1).min(b.len())
                };
                // A quoted key ("a b" = 1).
                let kind = if expect_key { K::Property } else { K::String };
                push(out, i, e, kind);
                i = e;
            }
            b'=' => {
                push(out, i, i + 1, K::Operator);
                expect_key = false;
                i += 1;
            }
            b'[' | b'{' => {
                stack.push(c);
                expect_key = c == b'{';
                i += 1;
            }
            b']' | b'}' => {
                stack.pop();
                i += 1;
            }
            b',' => {
                expect_key = stack.last() == Some(&b'{');
                i += 1;
            }
            _ => {
                let mut e = i;
                while e < b.len() && !b" \t\r\n=,[]{}#\"'".contains(&b[e]) {
                    e += 1;
                }
                if e == i {
                    i += 1;
                    continue;
                }
                let w = &text[i..e];
                if expect_key {
                    push(out, i, e, K::Property);
                } else if matches!(w, "true" | "false") {
                    push(out, i, e, K::Constant);
                } else if looks_numeric(w)
                    || matches!(w.trim_start_matches(['+', '-']), "inf" | "nan")
                {
                    push(out, i, e, K::Number);
                }
                i = e;
            }
        }
    }
}

// ----- Shell (Bash, sh, zsh) -------------------------------------------------

const SH_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "in", "function", "select", "time", "return", "exit", "break", "continue", "local", "export",
    "readonly", "declare", "typeset", "unset", "source", "alias", "coproc",
];
const SH_BUILTINS: &[&str] = &[
    "echo", "printf", "cd", "pwd", "read", "test", "eval", "exec", "set", "shift", "trap", "wait",
    "true", "false", "mkdir", "rm", "cp", "mv", "ls", "cat", "grep", "sed", "awk", "find", "chmod",
    "chown", "curl", "wget", "git", "docker", "sudo", "apt", "apt-get", "npm", "composer", "php",
    "python", "python3", "node", "go", "cargo", "make", "tar", "touch", "ln", "kill", "sleep",
    "exit", "getopts", "command", "type", "hash", "ulimit", "umask", "pushd", "popd",
];

/// `$name`, `${…}`, `$1`, `$@`, `$?`… → its end, or None.
fn sh_variable(b: &[u8], i: usize) -> Option<usize> {
    let n = *b.get(i + 1)?;
    if n == b'{' {
        return Some(
            b[i..]
                .iter()
                .position(|&c| c == b'}')
                .map_or(b.len(), |p| i + p + 1),
        );
    }
    if is_word(n) {
        return Some(word_end(b, i + 1));
    }
    if b"@*#?$!-0".contains(&n) {
        return Some(i + 2);
    }
    None
}

/// A double-quoted string from `i` (on the quote), split around variables.
fn sh_dquote(text: &str, i: usize, out: &mut Vec<HighlightSpan>) -> usize {
    let b = text.as_bytes();
    let mut j = i + 1;
    let mut piece = i;
    while j < b.len() && b[j] != b'"' {
        match b[j] {
            b'\\' => j += 2,
            b'$' if b.get(j + 1) != Some(&b'(') => {
                if let Some(e) = sh_variable(b, j) {
                    push(out, piece, j, K::String);
                    push(out, j, e.min(b.len()), K::Variable);
                    j = e;
                    piece = j;
                } else {
                    j += 1;
                }
            }
            _ => j += 1,
        }
    }
    let e = (j + 1).min(b.len());
    push(out, piece, e, K::String);
    e
}

pub(crate) fn shell(text: &str, out: &mut Vec<HighlightSpan>) {
    let b = text.as_bytes();
    let mut i = 0;
    let mut command_start = true;
    // Here-documents waiting for the end of the current line.
    let mut heredocs: Vec<String> = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            i += 1;
            command_start = true;
            for tag in std::mem::take(&mut heredocs) {
                // The body runs to a line holding only the tag.
                let start = i;
                let mut end = b.len();
                let mut at = i;
                while at < b.len() {
                    let le = line_end(b, at);
                    if text[at..le].trim() == tag {
                        end = at;
                        break;
                    }
                    at = le + 1;
                }
                push(out, start, end, K::String);
                let le = line_end(b, end);
                push(out, end, le, K::Keyword);
                i = le;
            }
            continue;
        }
        match c {
            b' ' | b'\t' | b'\r' => i += 1,
            b'#' if i == 0 || b" \t;\n(".contains(&b[i - 1]) => {
                let e = line_end(b, i);
                push(out, i, e, K::Comment);
                i = e;
            }
            b'\'' => {
                let e = b[i + 1..]
                    .iter()
                    .position(|&c| c == b'\'')
                    .map_or(b.len(), |p| i + p + 2);
                push(out, i, e, K::String);
                i = e;
                command_start = false;
            }
            b'"' => {
                i = sh_dquote(text, i, out);
                command_start = false;
            }
            b'$' => {
                if let Some(e) = sh_variable(b, i) {
                    push(out, i, e, K::Variable);
                    i = e;
                } else {
                    push(out, i, i + 1, K::Operator);
                    i += 1;
                    command_start = b.get(i) == Some(&b'(');
                }
            }
            b'<' if text[i..].starts_with("<<") && !text[i..].starts_with("<<<") => {
                let mut j = i + 2;
                if b.get(j) == Some(&b'-') {
                    j += 1;
                }
                while b.get(j) == Some(&b' ') {
                    j += 1;
                }
                let q = b.get(j).copied().filter(|q| *q == b'\'' || *q == b'"');
                let ts = j + usize::from(q.is_some());
                let te = word_end(b, ts);
                if te > ts {
                    heredocs.push(text[ts..te].to_owned());
                    let e = te + usize::from(q.is_some());
                    push(out, i, i + 2, K::Operator);
                    push(out, i + 2, e.min(b.len()), K::Keyword);
                    i = e;
                } else {
                    push(out, i, i + 2, K::Operator);
                    i += 2;
                }
            }
            b'|' | b'&' | b';' | b'(' | b')' | b'{' | b'}' | b'`' => {
                push(out, i, i + 1, K::Operator);
                i += 1;
                command_start = true;
            }
            b'<' | b'>' | b'!' | b'[' | b']' | b'=' => {
                push(out, i, i + 1, K::Operator);
                i += 1;
            }
            _ => {
                let mut e = i;
                while e < b.len() && !b" \t\r\n;|&()<>\"'`$=#{}[]".contains(&b[e]) {
                    e += 1;
                }
                if e == i {
                    i += 1;
                    continue;
                }
                let w = &text[i..e];
                if b.get(e) == Some(&b'=') && w.bytes().all(is_word) && command_start {
                    // NAME=value
                    push(out, i, e, K::Variable);
                    push(out, e, e + 1, K::Operator);
                    i = e + 1;
                    continue;
                }
                let kind = if SH_KEYWORDS.contains(&w) {
                    Some(K::Keyword)
                } else if text[e..].trim_start_matches(' ').starts_with("()")
                    || command_start && SH_BUILTINS.contains(&w)
                {
                    Some(K::Function)
                } else if w.starts_with('-') && w.len() > 1 {
                    Some(K::Constant)
                } else if w.bytes().all(|c| c.is_ascii_digit()) {
                    Some(K::Number)
                } else {
                    None
                };
                if let Some(k) = kind {
                    push(out, i, e, k);
                }
                // After `if`, `then`, `do`… a command starts again.
                command_start = matches!(
                    w,
                    "if" | "then"
                        | "else"
                        | "elif"
                        | "do"
                        | "while"
                        | "until"
                        | "time"
                        | "sudo"
                        | "exec"
                        | "command"
                        | "!"
                );
                i = e;
            }
        }
    }
}

// ----- PowerShell ----------------------------------------------------------

const PS_KEYWORDS: &[&str] = &[
    "if",
    "elseif",
    "else",
    "switch",
    "foreach",
    "for",
    "while",
    "do",
    "until",
    "function",
    "filter",
    "param",
    "begin",
    "process",
    "end",
    "return",
    "break",
    "continue",
    "try",
    "catch",
    "finally",
    "throw",
    "trap",
    "in",
    "class",
    "enum",
    "using",
    "exit",
    "data",
    "dynamicparam",
    "hidden",
    "static",
    "workflow",
    "parallel",
    "sequence",
    "configuration",
];
const PS_OPERATORS: &[&str] = &[
    "eq",
    "ne",
    "gt",
    "ge",
    "lt",
    "le",
    "like",
    "notlike",
    "match",
    "notmatch",
    "contains",
    "notcontains",
    "in",
    "notin",
    "replace",
    "and",
    "or",
    "not",
    "xor",
    "band",
    "bor",
    "bxor",
    "bnot",
    "is",
    "isnot",
    "as",
    "split",
    "join",
    "f",
    "ceq",
    "cne",
    "clike",
    "cmatch",
    "ireplace",
    "creplace",
    "shl",
    "shr",
];

/// `$name`, `$env:PATH`, `${weird name}`, `$_`… → its end.
fn ps_variable(b: &[u8], i: usize) -> Option<usize> {
    let n = *b.get(i + 1)?;
    if n == b'{' {
        return Some(
            b[i..]
                .iter()
                .position(|&c| c == b'}')
                .map_or(b.len(), |p| i + p + 1),
        );
    }
    if is_word(n) || n == b'?' || n == b'^' || n == b'$' {
        let mut e = word_end(b, i + 1).max(i + 2);
        // Scope / drive qualifier: $env:PATH, $script:count.
        if b.get(e) == Some(&b':') && b.get(e + 1).is_some_and(|c| is_word(*c)) {
            e = word_end(b, e + 1);
        }
        return Some(e);
    }
    None
}

fn ps_dquote(text: &str, i: usize, end_tag: &str, out: &mut Vec<HighlightSpan>) -> usize {
    let b = text.as_bytes();
    let mut j = i + end_tag.len();
    let mut piece = i;
    loop {
        if j >= b.len() {
            break;
        }
        if text[j..].starts_with(end_tag) && (end_tag == "\"" || j == 0 || b[j - 1] == b'\n') {
            j += end_tag.len();
            break;
        }
        match b[j] {
            b'`' => j += 2,
            b'$' if b.get(j + 1) != Some(&b'(') => {
                if let Some(e) = ps_variable(b, j) {
                    push(out, piece, j, K::String);
                    push(out, j, e.min(b.len()), K::Variable);
                    j = e;
                    piece = j;
                } else {
                    j += 1;
                }
            }
            _ => j += 1,
        }
    }
    let e = j.min(b.len());
    push(out, piece, e, K::String);
    e
}

pub(crate) fn powershell(text: &str, out: &mut Vec<HighlightSpan>) {
    let b = text.as_bytes();
    let mut i = 0;
    let mut command_start = true;
    while i < b.len() {
        let c = b[i];
        match c {
            b'\n' | b';' | b'|' | b'{' | b'}' | b'(' | b')' => {
                if c != b'\n' {
                    push(out, i, i + 1, K::Operator);
                }
                command_start = c != b')';
                i += 1;
            }
            b' ' | b'\t' | b'\r' => i += 1,
            b'<' if b.get(i + 1) == Some(&b'#') => {
                let e = find_from(text, i + 2, "#>").map_or(b.len(), |p| p + 2);
                push(out, i, e, K::Comment);
                i = e;
            }
            b'#' => {
                let e = line_end(b, i);
                push(out, i, e, K::Comment);
                i = e;
            }
            b'@' if matches!(b.get(i + 1), Some(b'"' | b'\'')) => {
                // Here-strings: @" … "@ and @' … '@, closed at a line start.
                if b[i + 1] == b'"' {
                    i = ps_dquote(text, i, "\"@", out);
                } else {
                    let mut e = b.len();
                    let mut at = i + 2;
                    while let Some(p) = find_from(text, at, "'@") {
                        if b[p - 1] == b'\n' {
                            e = p + 2;
                            break;
                        }
                        at = p + 2;
                    }
                    push(out, i, e, K::String);
                    i = e;
                }
                command_start = false;
            }
            b'\'' => {
                let mut j = i + 1;
                while j < b.len() {
                    if b[j] == b'\'' {
                        if b.get(j + 1) == Some(&b'\'') {
                            j += 2;
                            continue;
                        }
                        break;
                    }
                    j += 1;
                }
                let e = (j + 1).min(b.len());
                push(out, i, e, K::String);
                i = e;
                command_start = false;
            }
            b'"' => {
                i = ps_dquote(text, i, "\"", out);
                command_start = false;
            }
            b'$' => {
                if let Some(e) = ps_variable(b, i) {
                    let name = text[i + 1..e].to_ascii_lowercase();
                    let k = if matches!(name.as_str(), "true" | "false" | "null") {
                        K::Constant
                    } else {
                        K::Variable
                    };
                    push(out, i, e, k);
                    i = e;
                } else {
                    push(out, i, i + 1, K::Operator);
                    i += 1;
                }
                command_start = false;
            }
            b'[' => {
                // [string], [System.IO.File]::Exists, [Parameter(Mandatory)]
                let e = b[i..]
                    .iter()
                    .position(|&c| c == b']' || c == b'\n')
                    .map_or(b.len(), |p| i + p);
                let inner = &text[i + 1..e];
                if !inner.is_empty()
                    && inner
                        .bytes()
                        .all(|c| is_word(c) || b".[], ()=".contains(&c))
                    && inner.as_bytes()[0].is_ascii_alphabetic()
                {
                    push(out, i, (e + 1).min(b.len()), K::Type);
                    i = (e + 1).min(b.len());
                } else {
                    push(out, i, i + 1, K::Operator);
                    i += 1;
                }
            }
            b'-' if b.get(i + 1).is_some_and(u8::is_ascii_alphabetic)
                && (i == 0 || !is_word(b[i - 1])) =>
            {
                let e = word_end(b, i + 1);
                let w = text[i + 1..e].to_ascii_lowercase();
                let k = if PS_OPERATORS.contains(&w.as_str()) {
                    K::Operator
                } else {
                    K::Property
                };
                push(out, i, e, k);
                i = e;
            }
            b'=' | b'+' | b'*' | b'/' | b'%' | b'!' | b'>' | b'<' | b',' | b'.' | b':' => {
                push(out, i, i + 1, K::Operator);
                i += 1;
            }
            _ if c.is_ascii_digit() => {
                let mut e = i;
                while e < b.len() && (b[e].is_ascii_alphanumeric() || b[e] == b'.') {
                    e += 1;
                }
                push(out, i, e, K::Number);
                i = e;
                command_start = false;
            }
            _ if is_word(c) => {
                // Verb-Noun cmdlets keep their dash.
                let mut e = word_end(b, i);
                while b.get(e) == Some(&b'-')
                    && b.get(e + 1).is_some_and(|c| c.is_ascii_alphabetic())
                {
                    e = word_end(b, e + 1);
                }
                let w = &text[i..e];
                let lower = w.to_ascii_lowercase();
                let kind = if PS_KEYWORDS.contains(&lower.as_str()) {
                    Some(K::Keyword)
                } else if w.contains('-') || command_start {
                    Some(K::Function)
                } else {
                    None
                };
                if let Some(k) = kind {
                    push(out, i, e, k);
                }
                command_start = false;
                i = e;
            }
            _ => i += text[i..].chars().next().map_or(1, char::len_utf8),
        }
    }
}

// ----- Markdown ------------------------------------------------------------

/// Inline Markdown: `code`, **strong**, *em*, [links](url), <tags>.
fn md_inline(text: &str, at: usize, out: &mut Vec<HighlightSpan>) {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'`' => {
                let ticks = b[i..].iter().take_while(|&&c| c == b'`').count();
                let fence = &text[i..i + ticks];
                let e = find_from(text, i + ticks, fence).map_or(b.len(), |p| p + ticks);
                push(out, at + i, at + e, K::String);
                i = e;
            }
            b'*' | b'_' => {
                let marks = b[i..].iter().take_while(|&&c| c == b[i]).count().min(3);
                let fence = &text[i..i + marks];
                let opens = b.get(i + marks).is_some_and(|c| !c.is_ascii_whitespace())
                    && (b[i] == b'*' || i == 0 || !is_word(b[i - 1]));
                match find_from(text, i + marks, fence).filter(|_| opens) {
                    Some(close) if close > i + marks => {
                        let e = close + marks;
                        let k = if marks >= 2 { K::Constant } else { K::Variable };
                        push(out, at + i, at + e, k);
                        i = e;
                    }
                    _ => i += marks,
                }
            }
            b'!' | b'[' => {
                let open = if b[i] == b'!' { i + 1 } else { i };
                if b.get(open) != Some(&b'[') {
                    i += 1;
                    continue;
                }
                let Some(close) = find_from(text, open, "]") else {
                    i += 1;
                    continue;
                };
                push(out, at + i, at + close + 1, K::Function);
                i = close + 1;
                if b.get(i) == Some(&b'(') {
                    let e = find_from(text, i, ")").map_or(b.len(), |p| p + 1);
                    push(out, at + i, at + e, K::String);
                    i = e;
                }
            }
            b'<' if b
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'/') =>
            {
                let e = find_from(text, i, ">").map_or(b.len(), |p| p + 1);
                push(out, at + i, at + e, K::Tag);
                i = e;
            }
            _ => i += 1,
        }
    }
}

pub(crate) fn markdown(text: &str, out: &mut Vec<HighlightSpan>) {
    let mut fence: Option<String> = None;
    // Start of a YAML front matter block being read.
    let mut front_matter: Option<usize> = None;
    let mut first = true;
    for (at, line) in lines(text) {
        let t = line.trim_start();
        let lead = line.len() - t.len();
        let a = at + lead;
        if first && line == "---" {
            first = false;
            push(out, at, at + 3, K::Operator);
            front_matter = Some((at + line.len() + 1).min(text.len()));
            continue;
        }
        first = false;
        if let Some(fm) = front_matter {
            if line == "---" || line == "..." {
                front_matter = None;
                let yaml = crate::config_langs::highlight(&text[fm..at], crate::ConfigLang::Yaml);
                out.extend(yaml.into_iter().map(|s| HighlightSpan {
                    start: s.start + fm,
                    end: s.end + fm,
                    kind: s.kind,
                }));
                push(out, at, at + 3, K::Operator);
            }
            continue;
        }
        if let Some(f) = &fence {
            if t.starts_with(f.as_str()) && t.trim_end_matches(['`', '~']).trim().is_empty() {
                push(out, a, at + line.len(), K::Comment);
                fence = None;
            } else {
                push(out, at, at + line.len(), K::String);
            }
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            let mark = t.chars().next().unwrap_or('`');
            let n = t.chars().take_while(|&c| c == mark).count();
            fence = Some(std::iter::repeat_n(mark, n).collect());
            push(out, a, a + n, K::Comment);
            push(out, a + n, at + line.len(), K::Keyword);
            continue;
        }
        if lead >= 4 && !t.is_empty() {
            push(out, at, at + line.len(), K::String);
            continue;
        }
        if t.starts_with('#') {
            let hashes = t.bytes().take_while(|&c| c == b'#').count();
            if hashes <= 6 && (t.len() == hashes || t.as_bytes()[hashes] == b' ') {
                push(out, a, a + hashes, K::Keyword);
                push(out, a + hashes, at + line.len(), K::Type);
                continue;
            }
        }
        let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.len() >= 3
            && (compact.chars().all(|c| c == '-')
                || compact.chars().all(|c| c == '*')
                || compact.chars().all(|c| c == '_')
                || compact.chars().all(|c| c == '='))
        {
            push(out, a, at + line.len(), K::Operator);
            continue;
        }
        if t.starts_with('>') {
            push(out, a, at + line.len(), K::Comment);
            continue;
        }
        if t.starts_with('|') {
            // Table rows: pipes as operators, cells inline.
            let mut cell = 0;
            for (j, ch) in t.char_indices() {
                if ch == '|' {
                    md_inline(&t[cell..j], a + cell, out);
                    push(out, a + j, a + j + 1, K::Operator);
                    cell = j + 1;
                }
            }
            md_inline(&t[cell..], a + cell, out);
            continue;
        }
        // List markers: -, *, +, 1., 1), task boxes.
        let mut body = 0;
        if let Some(rest) = t
            .strip_prefix(['-', '*', '+'])
            .filter(|r| r.starts_with(' '))
        {
            body = t.len() - rest.len();
        } else {
            let digits = t.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0
                && matches!(t.as_bytes().get(digits), Some(b'.' | b')'))
                && t.as_bytes().get(digits + 1) == Some(&b' ')
            {
                body = digits + 1;
            }
        }
        if body > 0 {
            push(out, a, a + body, K::Operator);
            let rest = &t[body..];
            let trimmed = rest.trim_start();
            let skip = rest.len() - trimmed.len();
            if trimmed.starts_with("[ ]")
                || trimmed.starts_with("[x]")
                || trimmed.starts_with("[X]")
            {
                push(out, a + body + skip, a + body + skip + 3, K::Keyword);
                body += skip + 3;
            }
        }
        md_inline(&t[body..], a + body, out);
    }
}

// ----- Directive configs (nginx, Apache, Caddy) and ignore files ---------------

pub(crate) fn conf(text: &str, out: &mut Vec<HighlightSpan>) {
    for (at, line) in lines(text) {
        let b = line.as_bytes();
        let mut i = 0;
        let mut first = true;
        while i < b.len() {
            let c = b[i];
            match c {
                b' ' | b'\t' => i += 1,
                b'#' => {
                    push(out, at + i, at + b.len(), K::Comment);
                    break;
                }
                b'"' | b'\'' => {
                    let e = b[i + 1..]
                        .iter()
                        .position(|&q| q == c)
                        .map_or(b.len(), |p| i + p + 2);
                    push(out, at + i, at + e, K::String);
                    i = e;
                    first = false;
                }
                b'$' => {
                    let e = sh_variable(b, i).unwrap_or(i + 1);
                    push(out, at + i, at + e, K::Variable);
                    i = e;
                }
                b'<' if b
                    .get(i + 1)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'/') =>
                {
                    // Apache sections: <VirtualHost *:80>, </Directory>
                    let e = line.find('>').map_or(b.len(), |p| p + 1);
                    push(out, at + i, at + e, K::Tag);
                    i = e;
                    first = false;
                }
                b'{' | b'}' | b';' | b'=' => {
                    push(out, at + i, at + i + 1, K::Operator);
                    i += 1;
                    first = c != b'=';
                }
                _ => {
                    let mut e = i;
                    while e < b.len() && !b" \t;{}=\"'#".contains(&b[e]) {
                        e += 1;
                    }
                    if e == i {
                        i += 1;
                        continue;
                    }
                    let w = &line[i..e];
                    if first {
                        push(out, at + i, at + e, K::Property);
                    } else if matches!(w, "on" | "off" | "true" | "false" | "yes" | "no") {
                        push(out, at + i, at + e, K::Constant);
                    } else if looks_numeric(w) {
                        push(out, at + i, at + e, K::Number);
                    }
                    first = false;
                    i = e;
                }
            }
        }
    }
}

pub(crate) fn ignore(text: &str, out: &mut Vec<HighlightSpan>) {
    for (at, line) in lines(text) {
        let t = line.trim_start();
        let a = at + line.len() - t.len();
        if t.starts_with('#') {
            push(out, a, at + line.len(), K::Comment);
        } else if t.starts_with('!') {
            push(out, a, a + 1, K::Operator);
            push(out, a + 1, at + line.len(), K::String);
        } else if t.ends_with('/') {
            push(out, a, at + line.len(), K::Type);
        }
    }
}

/// `{{name}}` inside `line` (at `at`) as variables, the rest as `kind`.
fn with_vars(line: &str, at: usize, kind: K, out: &mut Vec<HighlightSpan>) {
    let mut piece = 0;
    let mut i = 0;
    while let Some(p) = line[i..].find("{{") {
        let start = i + p;
        let Some(len) = line[start..].find("}}") else {
            break;
        };
        push(out, at + piece, at + start, kind);
        push(out, at + start, at + start + len + 2, K::Variable);
        i = start + len + 2;
        piece = i;
    }
    push(out, at + piece, at + line.len(), kind);
}

pub(crate) fn http(text: &str, out: &mut Vec<HighlightSpan>) {
    // Per block: request line, then headers, then the body.
    #[derive(PartialEq)]
    enum At {
        Start,
        Headers,
        Body,
    }
    let mut state = At::Start;
    for (at, line) in lines(text) {
        let t = line.trim_start();
        let a = at + line.len() - t.len();
        if t.starts_with("###") {
            push(out, a, a + 3, K::Comment);
            push(out, a + 3, at + line.len(), K::Type);
            state = At::Start;
            continue;
        }
        if state != At::Body && (t.starts_with('#') || t.starts_with("//")) {
            push(out, a, at + line.len(), K::Comment);
            continue;
        }
        match state {
            At::Start => {
                if t.is_empty() {
                    continue;
                }
                if let Some(def) = t.strip_prefix('@') {
                    let eq = def.find('=').map_or(def.len(), |e| e + 1);
                    push(out, a, a + eq + 1, K::Variable);
                    with_vars(&t[eq + 1..], a + eq + 1, K::String, out);
                    continue;
                }
                let word = t.split_whitespace().next().unwrap_or("");
                let mut rest = 0;
                if word.chars().all(|c| c.is_ascii_uppercase()) && !word.is_empty() {
                    push(out, a, a + word.len(), K::Keyword);
                    rest = word.len();
                }
                with_vars(&t[rest..], a + rest, K::String, out);
                state = At::Headers;
            }
            At::Headers => {
                if t.is_empty() {
                    state = At::Body;
                } else if let Some(colon) = t.find(':') {
                    push(out, a, a + colon, K::Property);
                    push(out, a + colon, a + colon + 1, K::Operator);
                    with_vars(&t[colon + 1..], a + colon + 1, K::Constant, out);
                }
            }
            At::Body => {
                if t.contains("{{") {
                    with_vars(t, a, K::String, out);
                }
            }
        }
    }
}

// ----- SQL -----------------------------------------------------------------

/// SQL keywords (MySQL, PostgreSQL and SQLite common ground), upper case.
pub const SQL_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "AND",
    "OR",
    "NOT",
    "IN",
    "IS",
    "NULL",
    "LIKE",
    "ILIKE",
    "BETWEEN",
    "EXISTS",
    "AS",
    "ON",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "OUTER",
    "CROSS",
    "NATURAL",
    "USING",
    "GROUP",
    "BY",
    "ORDER",
    "ASC",
    "DESC",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "UNION",
    "ALL",
    "DISTINCT",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "RETURNING",
    "CREATE",
    "TABLE",
    "VIEW",
    "INDEX",
    "UNIQUE",
    "PRIMARY",
    "KEY",
    "FOREIGN",
    "REFERENCES",
    "CONSTRAINT",
    "DEFAULT",
    "CHECK",
    "ALTER",
    "ADD",
    "COLUMN",
    "DROP",
    "RENAME",
    "TO",
    "TRUNCATE",
    "IF",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "WITH",
    "RECURSIVE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "TRANSACTION",
    "GRANT",
    "REVOKE",
    "EXPLAIN",
    "ANALYZE",
    "TRUE",
    "FALSE",
    "CASCADE",
    "AUTO_INCREMENT",
    "AUTOINCREMENT",
    "SERIAL",
    "OVER",
    "PARTITION",
    "WINDOW",
    "FETCH",
    "NEXT",
    "ROWS",
    "ONLY",
    "CONFLICT",
    "DO",
    "NOTHING",
    "REPLACE",
    "TRIGGER",
    "FUNCTION",
    "PROCEDURE",
    "RETURNS",
    "LANGUAGE",
    "SCHEMA",
    "DATABASE",
    "USE",
    "SHOW",
    "DESCRIBE",
    "PRAGMA",
];

const SQL_TYPES: &[&str] = &[
    "INT",
    "INTEGER",
    "BIGINT",
    "SMALLINT",
    "TINYINT",
    "DECIMAL",
    "NUMERIC",
    "REAL",
    "FLOAT",
    "DOUBLE",
    "PRECISION",
    "CHAR",
    "VARCHAR",
    "TEXT",
    "BLOB",
    "BYTEA",
    "BOOLEAN",
    "BOOL",
    "DATE",
    "TIME",
    "TIMESTAMP",
    "TIMESTAMPTZ",
    "DATETIME",
    "INTERVAL",
    "JSON",
    "JSONB",
    "UUID",
    "ENUM",
    "UNSIGNED",
    "BIGSERIAL",
    "MEDIUMTEXT",
    "LONGTEXT",
];

pub(crate) fn sql(text: &str, out: &mut Vec<HighlightSpan>) {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b'-' if b.get(i + 1) == Some(&b'-') => {
                let e = line_end(b, i);
                push(out, i, e, K::Comment);
                i = e;
            }
            b'#' => {
                // MySQL comment.
                let e = line_end(b, i);
                push(out, i, e, K::Comment);
                i = e;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let e = find_from(text, i + 2, "*/").map_or(b.len(), |p| p + 2);
                push(out, i, e, K::Comment);
                i = e;
            }
            b'\'' => {
                let mut j = i + 1;
                while j < b.len() {
                    if b[j] == b'\'' {
                        if b.get(j + 1) == Some(&b'\'') {
                            j += 2;
                            continue;
                        }
                        break;
                    }
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                let e = (j + 1).min(b.len());
                push(out, i, e, K::String);
                i = e;
            }
            b'"' | b'`' | b'[' => {
                // Quoted identifiers.
                let close = if c == b'[' { b']' } else { c };
                let e = b[i + 1..]
                    .iter()
                    .position(|&q| q == close || q == b'\n')
                    .map_or(b.len(), |p| i + p + 2)
                    .min(b.len());
                push(out, i, e, K::Property);
                i = e;
            }
            b'$' | b':' | b'?' | b'@' if b.get(i + 1).is_some_and(|n| is_word(*n)) || c == b'?' => {
                // Parameters: $1, :name, ?, @var.
                let e = if c == b'?' { i + 1 } else { word_end(b, i + 1) };
                push(out, i, e, K::Variable);
                i = e;
            }
            _ if c.is_ascii_digit() => {
                let mut e = i;
                while e < b.len() && (b[e].is_ascii_alphanumeric() || b[e] == b'.') {
                    e += 1;
                }
                push(out, i, e, K::Number);
                i = e;
            }
            _ if is_word(c) => {
                let e = word_end(b, i);
                let w = text[i..e].to_ascii_uppercase();
                let kind = if SQL_KEYWORDS.contains(&w.as_str()) {
                    Some(K::Keyword)
                } else if SQL_TYPES.contains(&w.as_str()) {
                    Some(K::Type)
                } else if text[e..].trim_start_matches(' ').starts_with('(') {
                    Some(K::Function)
                } else {
                    None
                };
                if let Some(k) = kind {
                    push(out, i, e, k);
                }
                i = e;
            }
            b'=' | b'<' | b'>' | b'!' | b'+' | b'*' | b'/' | b'%' | b'|' | b',' | b';' | b'('
            | b')' | b'.' => {
                push(out, i, i + 1, K::Operator);
                i += 1;
            }
            _ => i += text[i..].chars().next().map_or(1, char::len_utf8),
        }
    }
}

/// `CREATE TABLE / VIEW / INDEX / FUNCTION … name` statements.
fn sql_outline(text: &str) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    for (at, line) in lines(text) {
        let t = line.trim_start();
        let upper = t.to_ascii_uppercase();
        let Some(rest) = upper.strip_prefix("CREATE ") else {
            continue;
        };
        let rest = rest
            .trim_start_matches("OR REPLACE ")
            .trim_start_matches("TEMPORARY ")
            .trim_start_matches("TEMP ")
            .trim_start_matches("UNIQUE ");
        let (kind, after) = if let Some(r) = rest.strip_prefix("TABLE ") {
            (OutlineKind::Class, r)
        } else if let Some(r) = rest.strip_prefix("VIEW ") {
            (OutlineKind::Interface, r)
        } else if let Some(r) = rest.strip_prefix("INDEX ") {
            (OutlineKind::Property, r)
        } else if let Some(r) = rest
            .strip_prefix("FUNCTION ")
            .or_else(|| rest.strip_prefix("PROCEDURE "))
        {
            (OutlineKind::Function, r)
        } else {
            continue;
        };
        let after = after.trim_start_matches("IF NOT EXISTS ").trim_start();
        let start = t.len() - after.len();
        let name: String = t[start..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '"' | '`'))
            .collect();
        let name = name.trim_matches(['"', '`']);
        if !name.is_empty() {
            out.push(item(kind, name, at + (line.len() - t.len()) + start));
        }
    }
    out
}

// ----- Structure outlines ----------------------------------------------------

fn item(kind: OutlineKind, name: &str, name_byte: usize) -> OutlineItem {
    OutlineItem {
        kind,
        name: name.to_owned(),
        name_byte,
        children: Vec::new(),
    }
}

/// Markdown headings, nested by level.
fn md_outline(text: &str) -> Vec<OutlineItem> {
    // (level, item) stack.
    let mut root: Vec<OutlineItem> = Vec::new();
    let mut stack: Vec<(usize, OutlineItem)> = Vec::new();
    let close =
        |stack: &mut Vec<(usize, OutlineItem)>, root: &mut Vec<OutlineItem>, level: usize| {
            while stack.last().is_some_and(|(l, _)| *l >= level) {
                let (_, done) = stack.pop().expect("checked");
                match stack.last_mut() {
                    Some((_, parent)) => parent.children.push(done),
                    None => root.push(done),
                }
            }
        };
    let mut fence = false;
    for (at, line) in lines(text) {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence || !t.starts_with('#') || line.len() - t.len() > 3 {
            continue;
        }
        let level = t.bytes().take_while(|&c| c == b'#').count();
        if level > 6 || t.as_bytes().get(level).is_some_and(|c| *c != b' ') {
            continue;
        }
        let title = t[level..].trim().trim_end_matches('#').trim();
        if title.is_empty() {
            continue;
        }
        close(&mut stack, &mut root, level);
        let off = at + (line.len() - t.len()) + level + 1;
        stack.push((level, item(OutlineKind::Heading, title, off)));
    }
    close(&mut stack, &mut root, 0);
    root
}

/// TOML / INI tables with their keys; top-level keys first.
fn table_outline(text: &str, ini: bool) -> Vec<OutlineItem> {
    let mut out: Vec<OutlineItem> = Vec::new();
    let mut in_table = false;
    let mut multiline = false;
    for (at, line) in lines(text) {
        let t = line.trim();
        if t.matches("\"\"\"").count() % 2 == 1 || t.matches("'''").count() % 2 == 1 {
            multiline = !multiline;
            continue;
        }
        if multiline || t.is_empty() || t.starts_with('#') || t.starts_with(';') {
            continue;
        }
        let lead = line.len() - line.trim_start().len();
        if t.starts_with('[') {
            let name = t
                .trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or("")
                .trim();
            out.push(item(OutlineKind::Section, name, at + lead));
            in_table = true;
            continue;
        }
        if lead > 0 && !ini {
            continue;
        }
        let Some(eq) = t.find(if ini { ['=', ':'] } else { ['=', '='] }) else {
            continue;
        };
        let key = t[..eq]
            .trim()
            .trim_start_matches("export ")
            .trim_matches(['"', '\'']);
        if key.is_empty() {
            continue;
        }
        let it = item(OutlineKind::Property, key, at + lead);
        match out.last_mut().filter(|_| in_table) {
            Some(table) => table.children.push(it),
            None => out.push(it),
        }
    }
    out
}

/// YAML keys of the first two levels (`services:` › `web:`).
fn yaml_outline(text: &str) -> Vec<OutlineItem> {
    let mut out: Vec<OutlineItem> = Vec::new();
    let mut child_indent: Option<usize> = None;
    let mut block_scalar: Option<usize> = None;
    for (at, line) in lines(text) {
        let t = line.trim_start();
        let indent = line.len() - t.len();
        if let Some(bi) = block_scalar {
            if t.is_empty() || indent > bi {
                continue;
            }
            block_scalar = None;
        }
        if t.is_empty() || t.starts_with('#') || t.starts_with('-') || t == "---" {
            continue;
        }
        let Some(colon) = t.find(':').filter(|&c| {
            t.as_bytes().get(c + 1).is_none_or(|n| *n == b' ') && !t[..c].contains(['"', '\'', ' '])
                || t.starts_with(['"', '\''])
        }) else {
            continue;
        };
        let key = t[..colon].trim_matches(['"', '\'']);
        let rest = t[colon + 1..].trim();
        if rest.starts_with('|') || rest.starts_with('>') {
            block_scalar = Some(indent);
        }
        if indent == 0 {
            out.push(item(OutlineKind::Property, key, at));
            child_indent = None;
        } else if let Some(parent) = out.last_mut() {
            let ci = *child_indent.get_or_insert(indent);
            if indent == ci {
                parent
                    .children
                    .push(item(OutlineKind::Property, key, at + indent));
            }
        }
    }
    out
}

/// Shell / PowerShell functions (and PowerShell classes).
fn script_outline(text: &str, powershell: bool) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    for (at, line) in lines(text) {
        let t = line.trim_start();
        let lead = line.len() - t.len();
        let lower = t.to_ascii_lowercase();
        let (kind, rest) = if let Some(r) = lower.strip_prefix("function ") {
            (OutlineKind::Function, r)
        } else if powershell && let Some(r) = lower.strip_prefix("filter ") {
            (OutlineKind::Function, r)
        } else if powershell && let Some(r) = lower.strip_prefix("class ") {
            (OutlineKind::Class, r)
        } else if !powershell && let Some(p) = t.find("()") {
            let name = t[..p].trim();
            if !name.is_empty()
                && name
                    .bytes()
                    .all(|c| is_word(c) || c == b'-' || c == b':' || c == b'.')
            {
                out.push(item(OutlineKind::Function, name, at + lead));
            }
            continue;
        } else {
            continue;
        };
        let skip = t.len() - rest.len();
        let name_start = skip + (rest.len() - rest.trim_start().len());
        let name: String = t[name_start..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
            .collect();
        if !name.is_empty() {
            out.push(item(kind, &name, at + lead + name_start));
        }
    }
    out
}

/// Dockerfile build stages (`FROM image AS name`) and instructions.
fn docker_outline(text: &str) -> Vec<OutlineItem> {
    let mut out: Vec<OutlineItem> = Vec::new();
    for (at, line) in lines(text) {
        let t = line.trim_start();
        let lead = line.len() - t.len();
        let upper = t.to_ascii_uppercase();
        if upper.starts_with("FROM ") {
            out.push(item(OutlineKind::Namespace, t[5..].trim(), at + lead));
        } else if let Some(word) = ["EXPOSE ", "ENTRYPOINT ", "CMD ", "WORKDIR "]
            .iter()
            .find(|w| upper.starts_with(**w))
        {
            let it = item(OutlineKind::Property, t.trim(), at + lead);
            let _ = word;
            match out.last_mut() {
                Some(stage) => stage.children.push(it),
                None => out.push(it),
            }
        }
    }
    out
}

/// The structure of a config / script file without a tree-sitter grammar.
pub fn outline_by_name(name: &str, text: &str) -> Vec<OutlineItem> {
    use crate::ConfigLang as C;
    match C::from_file_name(name) {
        Some(C::Markdown) => md_outline(text),
        Some(C::Toml) => table_outline(text, false),
        Some(C::Ini) => table_outline(text, true),
        Some(C::Yaml) => yaml_outline(text),
        Some(C::Shell) => script_outline(text, false),
        Some(C::PowerShell) => script_outline(text, true),
        Some(C::Dockerfile) => docker_outline(text),
        Some(C::Http) => lines(text)
            .filter_map(|(at, l)| {
                let t = l.trim_start();
                let name = t.strip_prefix("###")?.trim();
                (!name.is_empty())
                    .then(|| item(OutlineKind::Function, name, at + (l.len() - t.len()) + 3))
            })
            .collect(),
        Some(C::Sql) => sql_outline(text),
        Some(C::Conf | C::Ignore) | None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str, f: fn(&str, &mut Vec<HighlightSpan>)) -> Vec<(&str, K)> {
        let mut out = Vec::new();
        f(text, &mut out);
        out.sort_by_key(|s| s.start);
        for w in out.windows(2) {
            assert!(w[0].end <= w[1].start, "overlap: {:?}", w);
        }
        out.into_iter()
            .map(|s| (&text[s.start..s.end], s.kind))
            .collect()
    }

    fn has(s: &[(&str, K)], text: &str, k: K) -> bool {
        s.iter().any(|(t, kk)| *t == text && *kk == k)
    }

    #[test]
    fn toml_tokens() {
        let src = "# deps\n[package]\nname = \"phorge\"\nversion.workspace = true\n\n[[bin]]\npath = 'src/main.rs'\nopt = { level = 3, lto = false }\nlist = [1, 2.5, -3]\ndoc = \"\"\"\nmulti = line\n\"\"\"\n";
        let s = spans(src, toml);
        assert!(has(&s, "# deps", K::Comment));
        assert!(has(&s, "[package]", K::Type));
        assert!(has(&s, "[[bin]]", K::Type));
        assert!(has(&s, "name", K::Property));
        assert!(has(&s, "version.workspace", K::Property));
        assert!(has(&s, "\"phorge\"", K::String));
        assert!(has(&s, "true", K::Constant));
        assert!(has(&s, "level", K::Property), "inline table keys");
        assert!(has(&s, "3", K::Number));
        assert!(has(&s, "-3", K::Number));
        assert!(has(&s, "\"\"\"\nmulti = line\n\"\"\"", K::String));
        assert!(!has(&s, "multi", K::Property));
    }

    #[test]
    fn shell_tokens() {
        let src = "#!/bin/bash\nset -euo pipefail\nNAME=world # who\ngreet() {\n  local who=\"$1\"\n  echo \"Hello ${who}!\" | tr a-z A-Z\n}\nif [ -f x ]; then greet \"$NAME\"; fi\ncat <<EOF\nbody $x\nEOF\necho done\n";
        let s = spans(src, shell);
        assert!(has(&s, "#!/bin/bash", K::Comment));
        assert!(has(&s, "set", K::Function));
        assert!(has(&s, "-euo", K::Constant));
        assert!(has(&s, "NAME", K::Variable));
        assert!(has(&s, "# who", K::Comment));
        assert!(has(&s, "greet", K::Function));
        assert!(has(&s, "local", K::Keyword));
        assert!(has(&s, "$1", K::Variable));
        assert!(has(&s, "\"Hello ", K::String));
        assert!(has(&s, "${who}", K::Variable));
        assert!(has(&s, "if", K::Keyword));
        assert!(has(&s, "fi", K::Keyword));
        assert!(has(&s, "body $x\n", K::String), "heredoc body");
        assert!(has(&s, "EOF", K::Keyword));
        assert!(has(&s, "echo", K::Function), "after the heredoc");
        assert!(!s.iter().any(|(t, _)| t.contains("$#")));
    }

    #[test]
    fn powershell_tokens() {
        let src = "<# help #>\nfunction Get-Thing {\n  param([string]$Name = 'x')\n  # note\n  if ($Name -eq $null) { Write-Host \"Hi $env:USERNAME\" -ForegroundColor Green }\n  [System.IO.File]::Exists($Name)\n  $h = @\"\nline $Name\n\"@\n  return 42\n}\n";
        let s = spans(src, powershell);
        assert!(has(&s, "<# help #>", K::Comment));
        assert!(has(&s, "function", K::Keyword));
        assert!(has(&s, "Get-Thing", K::Function));
        assert!(has(&s, "[string]", K::Type));
        assert!(has(&s, "$Name", K::Variable));
        assert!(has(&s, "'x'", K::String));
        assert!(has(&s, "# note", K::Comment));
        assert!(has(&s, "-eq", K::Operator));
        assert!(has(&s, "$null", K::Constant));
        assert!(has(&s, "Write-Host", K::Function));
        assert!(has(&s, "$env:USERNAME", K::Variable));
        assert!(has(&s, "-ForegroundColor", K::Property));
        assert!(has(&s, "[System.IO.File]", K::Type));
        assert!(has(&s, "@\"\nline ", K::String));
        assert!(has(&s, "\n\"@", K::String));
        assert!(has(&s, "42", K::Number));
    }

    #[test]
    fn markdown_tokens() {
        let src = "---\ntitle: Hi\n---\n# Title\n\nSome **bold**, *em*, `code` and [a link](https://x.y).\n\n- [x] done\n1. first\n> quote\n\n```rust\nfn main() {}\n```\n| a | b |\n---\n";
        let s = spans(src, markdown);
        assert!(has(&s, "title", K::Keyword), "front matter is YAML");
        assert!(has(&s, "#", K::Keyword));
        assert!(has(&s, " Title", K::Type));
        assert!(has(&s, "**bold**", K::Constant));
        assert!(has(&s, "*em*", K::Variable));
        assert!(has(&s, "`code`", K::String));
        assert!(has(&s, "[a link]", K::Function));
        assert!(has(&s, "(https://x.y)", K::String));
        assert!(has(&s, "-", K::Operator));
        assert!(has(&s, "[x]", K::Keyword));
        assert!(has(&s, "1.", K::Operator));
        assert!(has(&s, "> quote", K::Comment));
        assert!(has(&s, "rust", K::Keyword));
        assert!(has(&s, "fn main() {}", K::String));
        assert!(has(&s, "|", K::Operator));
        assert!(has(&s, "---", K::Operator));
    }

    #[test]
    fn conf_and_ignore() {
        let s = spans(
            "server {\n  listen 80; # web\n  root \"/var/www\";\n  set $a on;\n}\n<VirtualHost *:80>\n",
            conf,
        );
        assert!(has(&s, "server", K::Property));
        assert!(has(&s, "listen", K::Property));
        assert!(has(&s, "80", K::Number));
        assert!(has(&s, "# web", K::Comment));
        assert!(has(&s, "\"/var/www\"", K::String));
        assert!(has(&s, "$a", K::Variable));
        assert!(has(&s, "on", K::Constant));
        assert!(has(&s, "<VirtualHost *:80>", K::Tag));
        let s = spans("# deps\nvendor/\n!keep.txt\n*.log\n", ignore);
        assert!(has(&s, "# deps", K::Comment));
        assert!(has(&s, "vendor/", K::Type));
        assert!(has(&s, "!", K::Operator));
    }

    fn names(items: &[OutlineItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| {
                if i.children.is_empty() {
                    i.name.clone()
                } else {
                    format!("{}({})", i.name, names(&i.children).join(","))
                }
            })
            .collect()
    }

    #[test]
    fn outlines() {
        let md = "# A\n## B\ntext\n### C\n## D\n```\n# not\n```\n# E\n";
        assert_eq!(names(&outline_by_name("README.md", md)), ["A(B(C),D)", "E"]);
        let toml = "name = 1\n[package]\nversion = \"1\"\n[dependencies]\nserde = 1\n";
        assert_eq!(
            names(&outline_by_name("Cargo.toml", toml)),
            ["name", "package(version)", "dependencies(serde)"]
        );
        let yaml = "services:\n  web:\n    image: x\n  db:\n    image: y\nvolumes:\n  data:\nrun: |\n  a: b\n";
        assert_eq!(
            names(&outline_by_name("compose.yaml", yaml)),
            ["services(web,db)", "volumes(data)", "run"]
        );
        let sh = "#!/bin/sh\nbuild() {\n  :\n}\nfunction deploy {\n}\n";
        assert_eq!(names(&outline_by_name("run.sh", sh)), ["build", "deploy"]);
        let ps = "function Get-It {\n}\nclass Box {\n}\n";
        assert_eq!(names(&outline_by_name("x.ps1", ps)), ["Get-It", "Box"]);
        let ini = "[mysqld]\nport = 3306\n";
        assert_eq!(names(&outline_by_name("my.cnf", ini)), ["mysqld(port)"]);
        let docker = "FROM php:8.3 AS base\nWORKDIR /app\nFROM base\nEXPOSE 80\n";
        assert_eq!(
            names(&outline_by_name("Dockerfile", docker)),
            ["php:8.3 AS base(WORKDIR /app)", "base(EXPOSE 80)"]
        );
        let o = outline_by_name("README.md", md);
        assert_eq!(&md[o[0].name_byte..o[0].name_byte + 1], "A");
    }

    #[test]
    fn file_names() {
        use crate::{ConfigLang as C, language_name};
        for (name, want) in [
            ("Cargo.toml", Some(C::Toml)),
            ("poetry.lock", Some(C::Toml)),
            ("deploy.sh", Some(C::Shell)),
            (".zshrc", Some(C::Shell)),
            ("build.ps1", Some(C::PowerShell)),
            ("Module.psm1", Some(C::PowerShell)),
            ("README.md", Some(C::Markdown)),
            ("nginx.conf", Some(C::Conf)),
            (".htaccess", Some(C::Conf)),
            ("app.properties", Some(C::Ini)),
            ("setup.cfg", Some(C::Ini)),
            (".gitignore", Some(C::Ignore)),
            (".dockerignore", Some(C::Ignore)),
            ("main.rs", None),
        ] {
            assert_eq!(C::from_file_name(name), want, "{name}");
        }
        assert_eq!(language_name("README.md").as_deref(), Some("Markdown"));
        assert_eq!(
            language_name("compose.yaml").as_deref(),
            Some("Docker Compose")
        );
        assert_eq!(language_name("phpunit.xml.dist").as_deref(), Some("XML"));
        assert_eq!(language_name("x.unknown"), None);
    }

    #[test]
    fn http_files() {
        let src = "@base = http://x\n\n### List users\nGET {{base}}/users\nAccept: application/json\n\n{\"q\": \"{{base}}\"}\n";
        let s = spans(src, http);
        assert!(has(&s, "@base =", K::Variable));
        assert!(has(&s, " List users", K::Type));
        assert!(has(&s, "GET", K::Keyword));
        assert!(has(&s, "{{base}}", K::Variable));
        assert!(has(&s, "/users", K::String));
        assert!(has(&s, "Accept", K::Property));
        assert_eq!(names(&outline_by_name("api.http", src)), ["List users"]);
    }

    #[test]
    fn sql_tokens_and_outline() {
        let src = "-- users\nCREATE TABLE IF NOT EXISTS users (\n  id INTEGER PRIMARY KEY,\n  name VARCHAR(80) NOT NULL\n);\nselect count(*), \"name\" from users where id = $1 and name = 'O''Neil' /* x */;\nCREATE VIEW active AS SELECT 1;\n";
        let s = spans(src, sql);
        assert!(has(&s, "-- users", K::Comment));
        assert!(has(&s, "CREATE", K::Keyword));
        assert!(has(&s, "INTEGER", K::Type));
        assert!(
            has(&s, "VARCHAR", K::Type),
            "a type, not a function, before ("
        );
        assert!(has(&s, "select", K::Keyword), "case-insensitive");
        assert!(has(&s, "count", K::Function));
        assert!(has(&s, "\"name\"", K::Property));
        assert!(has(&s, "$1", K::Variable));
        assert!(has(&s, "'O''Neil'", K::String));
        assert!(has(&s, "/* x */", K::Comment));
        assert!(has(&s, "80", K::Number));
        assert_eq!(
            names(&outline_by_name("schema.sql", src)),
            ["users", "active"]
        );
    }
}
