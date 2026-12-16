//! Snippet syntax (the LSP / TextMate subset): `$1`, `${1:default}`,
//! `${1|a,b|}`, `$0`, variables `$NAME` / `${NAME:default}`, and `\` escapes.
//! Expansion produces plain text plus the tab stops' ranges.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    pub text: String,
    /// Tab stops in visiting order (1, 2, …, then 0), each with every
    /// range where it appears (mirrors), relative to the text start.
    pub stops: Vec<Vec<Range<usize>>>,
}

/// Expands `body`. Lines after the first get `indent` prepended, and tab
/// characters become `tab`. `var` resolves variables (`None`: use the
/// default, else the name itself is dropped).
pub fn expand(
    body: &str,
    indent: &str,
    tab: &str,
    var: &dyn Fn(&str) -> Option<String>,
) -> Expansion {
    let mut out = String::new();
    let mut stops: Vec<(u32, Range<usize>)> = Vec::new();
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    parse(&chars, &mut i, None, &mut out, &mut stops, indent, tab, var);
    // Mirrors: an empty occurrence of a stop takes the placeholder text of
    // the first non-empty one.
    let mut order: Vec<u32> = stops.iter().map(|(n, _)| *n).collect();
    order.sort_unstable_by_key(|n| if *n == 0 { u32::MAX } else { *n });
    order.dedup();
    let mut text = out;
    for n in &order {
        let filled = stops
            .iter()
            .find(|(m, r)| m == n && !r.is_empty())
            .map(|(_, r)| text[r.clone()].to_owned());
        let Some(fill) = filled else { continue };
        // Fill empty mirrors from the back so earlier offsets stay valid.
        let mut empties: Vec<usize> = stops
            .iter()
            .enumerate()
            .filter(|(_, (m, r))| m == n && r.is_empty())
            .map(|(k, _)| k)
            .collect();
        empties.sort_by_key(|&k| std::cmp::Reverse(stops[k].1.start));
        for k in empties {
            let at = stops[k].1.start;
            text.insert_str(at, &fill);
            for (j, (_, r)) in stops.iter_mut().enumerate() {
                if j == k {
                    *r = at..at + fill.len();
                } else {
                    if r.start > at {
                        r.start += fill.len();
                    }
                    if r.end > at {
                        r.end += fill.len();
                    }
                }
            }
        }
    }
    let mut grouped: Vec<Vec<Range<usize>>> = order
        .iter()
        .map(|n| {
            stops
                .iter()
                .filter(|(m, _)| m == n)
                .map(|(_, r)| r.clone())
                .collect()
        })
        .collect();
    if !order.contains(&0) {
        let end = text.len();
        grouped.push(std::iter::once(end..end).collect());
    }
    Expansion {
        text,
        stops: grouped,
    }
}

#[allow(clippy::too_many_arguments)]
fn parse(
    c: &[char],
    i: &mut usize,
    stop_at: Option<char>,
    out: &mut String,
    stops: &mut Vec<(u32, Range<usize>)>,
    indent: &str,
    tab: &str,
    var: &dyn Fn(&str) -> Option<String>,
) {
    while *i < c.len() {
        let ch = c[*i];
        if Some(ch) == stop_at {
            return;
        }
        match ch {
            '\\' if *i + 1 < c.len() && matches!(c[*i + 1], '$' | '}' | '\\' | ',' | '|') => {
                out.push(c[*i + 1]);
                *i += 2;
            }
            '\n' => {
                out.push('\n');
                out.push_str(indent);
                *i += 1;
            }
            '\t' => {
                out.push_str(tab);
                *i += 1;
            }
            '$' => {
                *i += 1;
                if *i < c.len() && c[*i].is_ascii_digit() {
                    let n = number(c, i);
                    stops.push((n, out.len()..out.len()));
                } else if *i < c.len() && c[*i] == '{' {
                    *i += 1;
                    if *i < c.len() && c[*i].is_ascii_digit() {
                        let n = number(c, i);
                        let start = out.len();
                        match c.get(*i) {
                            Some(':') => {
                                *i += 1;
                                parse(c, i, Some('}'), out, stops, indent, tab, var);
                            }
                            Some('|') => {
                                // Choice: insert the first option.
                                *i += 1;
                                let mut first = String::new();
                                let mut in_first = true;
                                while *i < c.len() && c[*i] != '|' {
                                    if c[*i] == ',' {
                                        in_first = false;
                                    } else if in_first {
                                        first.push(c[*i]);
                                    }
                                    *i += 1;
                                }
                                out.push_str(&first);
                                *i += 1; // '|'
                            }
                            _ => {}
                        }
                        if c.get(*i) == Some(&'}') {
                            *i += 1;
                        }
                        stops.push((n, start..out.len()));
                    } else {
                        let name = ident(c, i);
                        let mut default = String::new();
                        if c.get(*i) == Some(&':') {
                            *i += 1;
                            let mut inner = Vec::new();
                            parse(c, i, Some('}'), &mut default, &mut inner, indent, tab, var);
                        }
                        if c.get(*i) == Some(&'}') {
                            *i += 1;
                        }
                        out.push_str(&var(&name).unwrap_or(default));
                    }
                } else if *i < c.len() && (c[*i].is_ascii_alphabetic() || c[*i] == '_') {
                    let name = ident(c, i);
                    out.push_str(&var(&name).unwrap_or_default());
                } else {
                    out.push('$');
                }
            }
            _ => {
                out.push(ch);
                *i += 1;
            }
        }
    }
}

fn number(c: &[char], i: &mut usize) -> u32 {
    let mut n = 0u32;
    while *i < c.len() && c[*i].is_ascii_digit() {
        n = n
            .saturating_mul(10)
            .saturating_add(c[*i].to_digit(10).unwrap_or(0));
        *i += 1;
    }
    n
}

fn ident(c: &[char], i: &mut usize) -> String {
    let mut s = String::new();
    while *i < c.len() && (c[*i].is_ascii_alphanumeric() || c[*i] == '_') {
        s.push(c[*i]);
        *i += 1;
    }
    s
}

/// Plain text of a snippet (for previews): placeholders kept, stops dropped.
pub fn plain(body: &str) -> String {
    expand(body, "", "    ", &|_| None).text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_placeholders_and_mirrors() {
        let e = expand(
            "foreach (${1:\\$items} as ${2:\\$item}) {\n\t$0\n}",
            "  ",
            "    ",
            &|_| None,
        );
        assert_eq!(e.text, "foreach ($items as $item) {\n      \n  }");
        assert_eq!(e.stops.len(), 3);
        assert_eq!(&e.text[e.stops[0][0].clone()], "$items");
        assert_eq!(&e.text[e.stops[1][0].clone()], "$item");
        assert_eq!(e.stops[2][0], 34..34);

        // A mirror repeats the placeholder; no $0 means "at the end".
        let e = expand("${1:name}: $1", "", "", &|_| None);
        assert_eq!(e.text, "name: name");
        assert_eq!(e.stops[0], vec![0..4, 6..10]);
        assert_eq!(e.stops[1], vec![10..10]);
    }

    #[test]
    fn variables_choices_and_escapes() {
        let var = |n: &str| (n == "TM_FILENAME_BASE").then(|| "User".to_owned());
        let e = expand(
            "class $TM_FILENAME_BASE ${MISSING:Base} ${1|public,private|} \\${x}",
            "",
            "",
            &var,
        );
        assert_eq!(e.text, "class User Base public ${x}");
        assert_eq!(&e.text[e.stops[0][0].clone()], "public");
        assert_eq!(plain("a ${1:b} $0"), "a b ");
    }
}
