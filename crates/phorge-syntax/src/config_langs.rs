//! Highlighting for configuration files without a tree-sitter grammar here:
//! Dockerfile, YAML (Docker Compose, CI files…) and `.env` / INI. Small,
//! line-based lexers: fast and good enough for colouring.

use crate::{HighlightKind as K, HighlightSpan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigLang {
    Dockerfile,
    Yaml,
    /// `.env`, `.ini`, `.properties`-style `key = value` files.
    Ini,
    Toml,
    /// Bash, sh, zsh scripts and rc files.
    Shell,
    PowerShell,
    Markdown,
    /// Directive files: nginx, Apache, Caddy, `.conf`.
    Conf,
    /// `.gitignore`, `.dockerignore`…
    Ignore,
    /// `.http` / `.rest` request files.
    Http,
    Sql,
}

impl ConfigLang {
    pub fn from_file_name(name: &str) -> Option<Self> {
        let n = name.to_ascii_lowercase();
        if n == "dockerfile"
            || n == "containerfile"
            || n.starts_with("dockerfile.")
            || n.ends_with(".dockerfile")
        {
            return Some(Self::Dockerfile);
        }
        if n.ends_with(".yml") || n.ends_with(".yaml") {
            return Some(Self::Yaml);
        }
        let ext = n.rsplit_once('.').map_or("", |(_, e)| e);
        if n.ends_with("ignore") && n.starts_with('.') || n == "codeowners" {
            return Some(Self::Ignore);
        }
        match ext {
            "http" | "rest" => return Some(Self::Http),
            "sql" | "ddl" | "psql" | "mysql" => return Some(Self::Sql),
            "toml" => return Some(Self::Toml),
            "sh" | "bash" | "zsh" | "ksh" | "command" => return Some(Self::Shell),
            "ps1" | "psm1" | "psd1" => return Some(Self::PowerShell),
            "md" | "markdown" | "mdx" | "mdown" => return Some(Self::Markdown),
            "conf" | "nginx" | "htaccess" | "vhost" => {
                // `key = value` .conf files read better as INI.
                return Some(Self::Conf);
            }
            "properties" | "cfg" | "gitconfig" | "npmrc" | "desktop" | "service" | "timer"
            | "gitmodules" | "editorconfig" | "pylintrc" | "flake8" => return Some(Self::Ini),
            _ => {}
        }
        if matches!(
            n.as_str(),
            ".bashrc"
                | ".bash_profile"
                | ".bash_aliases"
                | ".zshrc"
                | ".zprofile"
                | ".profile"
                | ".envrc"
                | "bashrc"
                | "zshrc"
        ) {
            return Some(Self::Shell);
        }
        if matches!(
            n.as_str(),
            ".htaccess" | "caddyfile" | "nginx.conf" | "httpd.conf"
        ) {
            return Some(Self::Conf);
        }
        if matches!(
            n.as_str(),
            "pipfile"
                | "poetry.lock"
                | "cargo.lock"
                | "uv.lock"
                | ".gitconfig"
                | ".npmrc"
                | ".yarnrc"
                | ".pypirc"
                | "setup.cfg"
                | "tox.ini"
        ) {
            return Some(if n.ends_with(".lock") || n == "pipfile" {
                Self::Toml
            } else {
                Self::Ini
            });
        }
        if n == ".env"
            || n.starts_with(".env.")
            || n.ends_with(".env")
            || n.ends_with(".ini")
            || n.ends_with(".cnf")
            || n == "php.ini-development"
            || n == "php.ini-production"
            || n == ".editorconfig"
        {
            return Some(Self::Ini);
        }
        None
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Dockerfile => "Dockerfile",
            Self::Yaml => "YAML",
            Self::Ini => "INI",
            Self::Toml => "TOML",
            Self::Shell => "Shell Script",
            Self::PowerShell => "PowerShell",
            Self::Markdown => "Markdown",
            Self::Conf => "Config",
            Self::Ignore => "Ignore List",
            Self::Http => "HTTP Requests",
            Self::Sql => "SQL",
        }
    }

    /// Whether a file name is a Docker Compose file.
    pub fn is_compose_file(name: &str) -> bool {
        matches!(
            name.to_ascii_lowercase().as_str(),
            "compose.yaml" | "compose.yml" | "docker-compose.yml" | "docker-compose.yaml"
        ) || {
            let n = name.to_ascii_lowercase();
            (n.starts_with("docker-compose.") || n.starts_with("compose."))
                && (n.ends_with(".yml") || n.ends_with(".yaml"))
        }
    }
}

pub fn highlight(text: &str, lang: ConfigLang) -> Vec<HighlightSpan> {
    let mut out = Vec::new();
    match lang {
        ConfigLang::Dockerfile => dockerfile(text, &mut out),
        ConfigLang::Yaml => yaml(text, &mut out),
        ConfigLang::Ini => ini(text, &mut out),
        ConfigLang::Toml => crate::script_langs::toml(text, &mut out),
        ConfigLang::Shell => crate::script_langs::shell(text, &mut out),
        ConfigLang::PowerShell => crate::script_langs::powershell(text, &mut out),
        ConfigLang::Markdown => crate::script_langs::markdown(text, &mut out),
        ConfigLang::Conf => crate::script_langs::conf(text, &mut out),
        ConfigLang::Ignore => crate::script_langs::ignore(text, &mut out),
        ConfigLang::Http => crate::script_langs::http(text, &mut out),
        ConfigLang::Sql => crate::script_langs::sql(text, &mut out),
    }
    out.sort_by_key(|s| s.start);
    out
}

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

pub const DOCKER_INSTRUCTIONS: [&str; 18] = [
    "FROM",
    "RUN",
    "CMD",
    "LABEL",
    "EXPOSE",
    "ENV",
    "ADD",
    "COPY",
    "ENTRYPOINT",
    "VOLUME",
    "USER",
    "WORKDIR",
    "ARG",
    "ONBUILD",
    "STOPSIGNAL",
    "HEALTHCHECK",
    "SHELL",
    "MAINTAINER",
];

fn dockerfile(text: &str, out: &mut Vec<HighlightSpan>) {
    let mut continued = false;
    let mut instr = String::new();
    for (at, line) in lines(text) {
        let trimmed = line.trim_start();
        let lead = line.len() - trimmed.len();
        if trimmed.starts_with('#') {
            push(out, at + lead, at + line.len(), K::Comment);
            continue;
        }
        let mut i = lead;
        if !continued {
            let word_len = trimmed
                .find(|c: char| c.is_whitespace())
                .unwrap_or(trimmed.len());
            let word = &trimmed[..word_len];
            if DOCKER_INSTRUCTIONS
                .iter()
                .any(|k| k.eq_ignore_ascii_case(word))
            {
                push(out, at + i, at + i + word_len, K::Keyword);
                instr = word.to_ascii_uppercase();
                i += word_len;
                if instr == "FROM" {
                    from_args(&line[i..], at + i, out);
                    continued = line.ends_with('\\');
                    continue;
                }
            } else {
                instr.clear();
            }
        }
        args(&line[i..], at + i, &instr, out);
        continued = line.trim_end().ends_with('\\');
    }
}

/// `FROM [--platform=x] image[:tag] [AS name]`.
fn from_args(s: &str, at: usize, out: &mut Vec<HighlightSpan>) {
    let mut image_done = false;
    let mut after_as = false;
    for (start, word) in words(s) {
        let (a, b) = (at + start, at + start + word.len());
        if word.starts_with("--") {
            flag(word, a, out);
        } else if word.eq_ignore_ascii_case("as") && image_done {
            push(out, a, b, K::Keyword);
            after_as = true;
        } else if after_as {
            push(out, a, b, K::Function);
        } else if !image_done {
            push(out, a, b, K::Type);
            image_done = true;
        }
    }
}

fn flag(word: &str, at: usize, out: &mut Vec<HighlightSpan>) {
    let name_end = word.find('=').unwrap_or(word.len());
    push(out, at, at + name_end, K::Property);
}

/// Whitespace-separated words with their offsets.
fn words(s: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut i = 0;
    std::iter::from_fn(move || {
        let rest = &s[i..];
        let skip = rest.len() - rest.trim_start().len();
        let rest = &rest[skip..];
        if rest.is_empty() {
            return None;
        }
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let start = i + skip;
        i = start + len;
        Some((start, &s[start..start + len]))
    })
}

/// Instruction arguments: flags, strings, variables, `KEY=` names, numbers.
fn args(s: &str, at: usize, instr: &str, out: &mut Vec<HighlightSpan>) {
    let b = s.as_bytes();
    let mut i = 0;
    let mut word_start = true;
    while i < b.len() {
        let c = b[i];
        match c {
            b'"' | b'\'' => {
                let end = string_end(b, i);
                push(out, at + i, at + end, K::String);
                variables(&s[i..end], at + i, out, c == b'"');
                i = end;
                word_start = false;
                continue;
            }
            b'$' => {
                let end = variable_end(b, i);
                push(out, at + i, at + end, K::Variable);
                i = end.max(i + 1);
                word_start = false;
                continue;
            }
            b'-' if word_start && b.get(i + 1) == Some(&b'-') => {
                let end = s[i..].find(char::is_whitespace).map_or(b.len(), |j| i + j);
                flag(&s[i..end], at + i, out);
                i = end;
                continue;
            }
            b'#' if word_start && instr.is_empty() => {
                push(out, at + i, at + b.len(), K::Comment);
                return;
            }
            _ => {}
        }
        if word_start && matches!(instr, "ENV" | "ARG" | "LABEL") {
            let end = s[i..]
                .find(|ch: char| ch == '=' || ch.is_whitespace())
                .map_or(b.len(), |j| i + j);
            if end > i && b.get(end) == Some(&b'=') {
                push(out, at + i, at + end, K::Property);
                i = end + 1;
                word_start = false;
                continue;
            }
            if instr == "ARG" && end > i {
                push(out, at + i, at + end, K::Property);
            }
        }
        if word_start && c.is_ascii_digit() && instr == "EXPOSE" {
            let end = s[i..].find(char::is_whitespace).map_or(b.len(), |j| i + j);
            push(out, at + i, at + end, K::Number);
            i = end;
            continue;
        }
        word_start = c.is_ascii_whitespace() || (c == b'[' || c == b',');
        i += 1;
    }
}

fn string_end(b: &[u8], i: usize) -> usize {
    let q = b[i];
    let mut j = i + 1;
    while j < b.len() {
        if b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == q {
            return j + 1;
        }
        j += 1;
    }
    b.len()
}

/// End of `$NAME` or `${…}` starting at `i`.
fn variable_end(b: &[u8], i: usize) -> usize {
    if b.get(i + 1) == Some(&b'{') {
        return b[i..]
            .iter()
            .position(|&c| c == b'}')
            .map_or(b.len(), |j| i + j + 1);
    }
    let mut j = i + 1;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        j += 1;
    }
    if j == i + 1 { i } else { j }
}

/// `$VAR` inside a double-quoted string.
fn variables(s: &str, at: usize, out: &mut Vec<HighlightSpan>, expand: bool) {
    if !expand {
        return;
    }
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$' {
            let end = variable_end(b, i);
            if end > i {
                push(out, at + i, at + end, K::Variable);
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

fn yaml(text: &str, out: &mut Vec<HighlightSpan>) {
    let mut block_scalar: Option<usize> = None;
    for (at, line) in lines(text) {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some(min) = block_scalar {
            if trimmed.is_empty() || indent > min {
                push(out, at + indent, at + line.len(), K::String);
                continue;
            }
            block_scalar = None;
        }
        if trimmed.starts_with('#') {
            push(out, at + indent, at + line.len(), K::Comment);
            continue;
        }
        if trimmed == "---" || trimmed == "..." {
            push(out, at + indent, at + line.len(), K::Operator);
            continue;
        }
        let mut i = indent;
        let b = line.as_bytes();
        // List markers.
        while b.get(i) == Some(&b'-') && matches!(b.get(i + 1), Some(b' ') | None) {
            push(out, at + i, at + i + 1, K::Operator);
            i += 1;
            while b.get(i) == Some(&b' ') {
                i += 1;
            }
        }
        // `key:` (plain or quoted).
        if let Some(colon) = key_end(&line[i..]) {
            let kind = if indent == 0 && i == 0 {
                K::Keyword
            } else {
                K::Property
            };
            push(out, at + i, at + i + colon, kind);
            push(out, at + i + colon, at + i + colon + 1, K::Operator);
            i += colon + 1;
        }
        let rest = &line[i..];
        let value = rest.trim_start();
        let vstart = i + (rest.len() - value.len());
        if value.starts_with('|') || value.starts_with('>') {
            push(out, at + vstart, at + vstart + 1, K::Operator);
            block_scalar = Some(indent);
            continue;
        }
        yaml_value(value, at + vstart, out);
    }
}

/// Length of a mapping key before its `:`, if the line has one.
fn key_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.first().is_some_and(|c| *c == b'"' || *c == b'\'') {
        let end = string_end(b, 0);
        return (b.get(end) == Some(&b':')).then_some(end);
    }
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b':' if matches!(b.get(i + 1), None | Some(b' ' | b'\t')) => {
                return (i > 0).then_some(i);
            }
            b'#' if i > 0 && b[i - 1] == b' ' => return None,
            b'{' | b'[' | b'"' | b'\'' if i == 0 => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

fn yaml_value(v: &str, at: usize, out: &mut Vec<HighlightSpan>) {
    if v.is_empty() {
        return;
    }
    let b = v.as_bytes();
    // A trailing comment.
    let mut end = v.len();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                let e = string_end(b, i);
                push(out, at + i, at + e, K::String);
                variables(&v[i..e], at + i, out, b[i] == b'"');
                i = e;
                continue;
            }
            b'#' if i == 0 || b[i - 1] == b' ' => {
                push(out, at + i, at + b.len(), K::Comment);
                end = i;
                break;
            }
            b'$' => {
                let e = variable_end(b, i);
                if e > i {
                    push(out, at + i, at + e, K::Variable);
                    i = e;
                    continue;
                }
            }
            b'&' | b'*' if i == 0 || b[i - 1] == b' ' => {
                let e = v[i..].find(char::is_whitespace).map_or(b.len(), |j| i + j);
                push(out, at + i, at + e, K::Variable);
                i = e;
                continue;
            }
            b'!' if i == 0 => {
                let e = v[i..].find(char::is_whitespace).map_or(b.len(), |j| i + j);
                push(out, at + i, at + e, K::Type);
                i = e;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    let plain = v[..end].trim_end();
    if plain.is_empty() || plain.starts_with(['"', '\'', '&', '*', '!', '[', '{']) {
        return;
    }
    let kind = match plain.to_ascii_lowercase().as_str() {
        "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "~" => Some(K::Constant),
        _ if plain.parse::<f64>().is_ok() => Some(K::Number),
        _ => None,
    };
    if let Some(k) = kind {
        push(out, at, at + plain.len(), k);
    }
}

fn ini(text: &str, out: &mut Vec<HighlightSpan>) {
    for (at, line) in lines(text) {
        let trimmed = line.trim_start();
        let lead = line.len() - trimmed.len();
        let a = at + lead;
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            push(out, a, at + line.len(), K::Comment);
            continue;
        }
        if trimmed.starts_with('[') {
            push(out, a, at + line.trim_end().len(), K::Type);
            continue;
        }
        let body = trimmed.strip_prefix("export ").map_or(trimmed, |r| {
            push(out, a, a + 6, K::Keyword);
            r
        });
        let off = a + (trimmed.len() - body.len());
        let Some(eq) = body.find(['=', ':']) else {
            continue;
        };
        push(out, off, off + body[..eq].trim_end().len(), K::Property);
        push(out, off + eq, off + eq + 1, K::Operator);
        let rest = &body[eq + 1..];
        let value = rest.trim_start();
        let vstart = off + eq + 1 + (rest.len() - value.len());
        yaml_value(value, vstart, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str, lang: ConfigLang) -> Vec<(&str, K)> {
        highlight(text, lang)
            .into_iter()
            .map(|s| (&text[s.start..s.end], s.kind))
            .collect()
    }

    #[test]
    fn detects_file_names() {
        assert_eq!(
            ConfigLang::from_file_name("Dockerfile"),
            Some(ConfigLang::Dockerfile)
        );
        assert_eq!(
            ConfigLang::from_file_name("api.Dockerfile"),
            Some(ConfigLang::Dockerfile)
        );
        assert_eq!(
            ConfigLang::from_file_name("docker-compose.yml"),
            Some(ConfigLang::Yaml)
        );
        assert_eq!(
            ConfigLang::from_file_name(".env.local"),
            Some(ConfigLang::Ini)
        );
        assert_eq!(ConfigLang::from_file_name("main.rs"), None);
        assert!(ConfigLang::is_compose_file("compose.yaml"));
        assert!(ConfigLang::is_compose_file("docker-compose.prod.yml"));
        assert!(!ConfigLang::is_compose_file("ci.yml"));
    }

    #[test]
    fn dockerfile_instructions_images_and_variables() {
        let s = spans(
            "# build\nFROM --platform=$BUILDPLATFORM php:8.3-fpm AS base\nENV APP_ENV=prod\nRUN apt-get update \\\n  && echo \"$HOME\"\nEXPOSE 9000\n",
            ConfigLang::Dockerfile,
        );
        assert!(s.contains(&("# build", K::Comment)));
        assert!(s.contains(&("FROM", K::Keyword)));
        assert!(s.contains(&("--platform", K::Property)));
        assert!(s.contains(&("php:8.3-fpm", K::Type)));
        assert!(s.contains(&("AS", K::Keyword)));
        assert!(s.contains(&("base", K::Function)));
        assert!(s.contains(&("APP_ENV", K::Property)));
        assert!(s.contains(&("\"$HOME\"", K::String)));
        assert!(s.contains(&("$HOME", K::Variable)));
        assert!(s.contains(&("9000", K::Number)));
        // The continuation line is not an instruction.
        assert!(!s.iter().any(|(t, k)| *t == "&&" && *k == K::Keyword));
    }

    #[test]
    fn yaml_keys_values_and_comments() {
        let s = spans(
            "services:\n  app:\n    image: \"nginx:1.27\" # web\n    ports:\n      - 8080:80\n    restart: true\n    command: |\n      run it\nx: ${PORT:-80}\n",
            ConfigLang::Yaml,
        );
        assert!(s.contains(&("services", K::Keyword)));
        assert!(s.contains(&("app", K::Property)));
        assert!(s.contains(&("\"nginx:1.27\"", K::String)));
        assert!(s.contains(&("# web", K::Comment)));
        assert!(s.contains(&("-", K::Operator)));
        assert!(s.contains(&("true", K::Constant)));
        assert!(s.contains(&("run it", K::String)));
        assert!(s.contains(&("${PORT:-80}", K::Variable)));
    }

    #[test]
    fn ini_and_env() {
        let s = spans(
            "; c\n[mysqld]\nport = 3306\nexport DB_HOST=\"db\"\n",
            ConfigLang::Ini,
        );
        assert!(s.contains(&("; c", K::Comment)));
        assert!(s.contains(&("[mysqld]", K::Type)));
        assert!(s.contains(&("port", K::Property)));
        assert!(s.contains(&("3306", K::Number)));
        assert!(s.contains(&("export", K::Keyword)));
        assert!(s.contains(&("DB_HOST", K::Property)));
        assert!(s.contains(&("\"db\"", K::String)));
    }
}
