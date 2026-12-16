use std::ops::Range;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use regex::{Regex, RegexBuilder};

#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    pub regex: bool,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Only search files with these extensions (empty = all).
    pub extensions: Vec<String>,
    pub max_hits: usize,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub path: PathBuf,
    /// Zero-based line.
    pub line: usize,
    /// Byte column of the match within the line.
    pub column: usize,
    pub line_text: String,
}

/// Searches every non-ignored text file under `root`.
pub fn search_in_files(
    root: &Path,
    query: &str,
    opts: &SearchOptions,
) -> Result<Vec<SearchHit>, regex::Error> {
    let re = build_regex(query, opts)?;
    let max = if opts.max_hits == 0 {
        5_000
    } else {
        opts.max_hits
    };

    let mut hits = Vec::new();
    let walker = WalkBuilder::new(root).require_git(false).build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        if !opts.extensions.is_empty()
            && !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| opts.extensions.iter().any(|x| x == e))
        {
            continue;
        }
        // Skips binary / non-UTF-8 files.
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        for (line_no, line) in content.lines().enumerate() {
            if let Some(m) = re.find(line) {
                hits.push(SearchHit {
                    path: path.to_path_buf(),
                    line: line_no,
                    column: m.start(),
                    line_text: line.trim_end().to_owned(),
                });
                if hits.len() >= max {
                    return Ok(hits);
                }
            }
        }
    }
    Ok(hits)
}

/// Compiles the query honouring the regex / case / whole-word options.
pub fn build_regex(query: &str, opts: &SearchOptions) -> Result<Regex, regex::Error> {
    let pattern = if opts.regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let pattern = if opts.whole_word {
        format!(r"\b(?:{pattern})\b")
    } else {
        pattern
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!opts.case_sensitive)
        .multi_line(true)
        .build()
}

/// Byte ranges of every non-empty match in `text`.
pub fn find_all(text: &str, re: &Regex) -> Vec<Range<usize>> {
    re.find_iter(text)
        .filter(|m| !m.is_empty())
        .map(|m| m.range())
        .collect()
}

/// The text that replaces the match starting at `start`. In regex mode
/// `$1`/`${name}` refer to capture groups; otherwise it is literal.
pub fn replacement_for(
    text: &str,
    re: &Regex,
    start: usize,
    replacement: &str,
    regex_mode: bool,
) -> Option<String> {
    let caps = re
        .captures_at(text, start)
        .filter(|c| c.get(0).is_some_and(|m| m.start() == start))?;
    if !regex_mode {
        return Some(replacement.to_owned());
    }
    let mut out = String::new();
    caps.expand(replacement, &mut out);
    Some(out)
}

/// Replaces every match; returns the new text and the number of replacements.
pub fn replace_all(text: &str, re: &Regex, replacement: &str, regex_mode: bool) -> (String, usize) {
    let count = find_all(text, re).len();
    if count == 0 {
        return (text.to_owned(), 0);
    }
    let out = if regex_mode {
        re.replace_all(text, replacement).into_owned()
    } else {
        re.replace_all(text, regex::NoExpand(replacement))
            .into_owned()
    };
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(regex: bool, case_sensitive: bool, whole_word: bool) -> SearchOptions {
        SearchOptions {
            regex,
            case_sensitive,
            whole_word,
            ..Default::default()
        }
    }

    #[test]
    fn find_respects_options() {
        let text = "$user = new User(); $users = [];";
        let re = build_regex("user", &opts(false, false, true)).unwrap();
        assert_eq!(find_all(text, &re), vec![1..5, 12..16]);
        let re = build_regex("User", &opts(false, true, false)).unwrap();
        assert_eq!(find_all(text, &re), vec![12..16]);
        // Literal mode escapes metacharacters.
        let re = build_regex("User()", &opts(false, true, false)).unwrap();
        assert_eq!(find_all(text, &re), vec![12..18]);
    }

    #[test]
    fn replace_literal_and_with_captures() {
        let re = build_regex("$a", &opts(false, true, false)).unwrap();
        assert_eq!(
            replace_all("$a + $a", &re, "$1b", false),
            ("$1b + $1b".to_owned(), 2)
        );
        let re = build_regex(r"get(\w+)\(\)", &opts(true, true, false)).unwrap();
        let text = "getName(); getAge();";
        assert_eq!(replace_all(text, &re, "${1}()", true).0, "Name(); Age();");
        assert_eq!(
            replacement_for(text, &re, 11, "x_$1", true).as_deref(),
            Some("x_Age")
        );
        assert_eq!(replacement_for(text, &re, 3, "x", true), None);
    }

    #[test]
    fn search_in_files_finds_lines() {
        let dir = std::env::temp_dir().join(format!("phorge-search-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.php"), "<?php\necho 'needle';\n").unwrap();
        let hits = search_in_files(&dir, "needle", &opts(false, false, false)).unwrap();
        assert_eq!((hits.len(), hits[0].line, hits[0].column), (1, 1, 6));
        std::fs::remove_dir_all(dir).ok();
    }
}
