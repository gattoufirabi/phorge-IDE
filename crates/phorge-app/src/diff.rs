//! Unified-diff parsing (hunks, partial patches, side-by-side rows) and
//! merge-conflict blocks.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// The `@@ -a,b +c,d @@` line.
    pub header: String,
    pub old_start: usize,
    pub new_start: usize,
    /// Body lines with their `' '`, `-`, `+` or `\` prefix.
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileDiff {
    /// `diff --git`, `index`, `---`, `+++` lines.
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
}

impl FileDiff {
    pub fn parse(text: &str) -> Self {
        let mut d = FileDiff::default();
        for line in text.lines() {
            if line.starts_with("@@") {
                let (old_start, new_start) = hunk_starts(line);
                d.hunks.push(Hunk {
                    header: line.to_owned(),
                    old_start,
                    new_start,
                    lines: Vec::new(),
                });
            } else if let Some(h) = d.hunks.last_mut() {
                h.lines.push(line.to_owned());
            } else {
                d.header.push(line.to_owned());
            }
        }
        d
    }

    /// Whether hunks can be applied on their own (a real `git diff`).
    pub fn has_patch_header(&self) -> bool {
        self.header.iter().any(|l| l.starts_with("+++")) && !self.hunks.is_empty()
    }

    /// A patch with only hunk `i`, for `git apply`.
    pub fn hunk_patch(&self, i: usize) -> Option<String> {
        let h = self.hunks.get(i)?;
        let mut out = String::new();
        for l in self
            .header
            .iter()
            .chain(std::iter::once(&h.header))
            .chain(&h.lines)
        {
            out.push_str(l);
            out.push('\n');
        }
        Some(out)
    }
}

fn hunk_starts(header: &str) -> (usize, usize) {
    // @@ -12,7 +12,8 @@ context
    let mut parts = header.split_whitespace().skip(1);
    let num = |p: Option<&str>| {
        p.and_then(|s| s[1..].split(',').next()?.parse::<usize>().ok())
            .unwrap_or(1)
    };
    let old = num(parts.next());
    let new = num(parts.next());
    (old, new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Context,
    Removed,
    Added,
    Empty,
}

/// One row of a side-by-side view: (old line number, text, kind) per side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub left: Option<(usize, String)>,
    pub right: Option<(usize, String)>,
    pub left_kind: Side,
    pub right_kind: Side,
}

/// Pairs removed and added lines of a hunk into side-by-side rows.
pub fn side_by_side(h: &Hunk) -> Vec<Row> {
    let mut rows = Vec::new();
    let (mut old, mut new) = (h.old_start, h.new_start);
    let mut removed: Vec<(usize, String)> = Vec::new();
    let mut added: Vec<(usize, String)> = Vec::new();
    let flush = |rows: &mut Vec<Row>,
                 removed: &mut Vec<(usize, String)>,
                 added: &mut Vec<(usize, String)>| {
        let n = removed.len().max(added.len());
        for k in 0..n {
            let l = removed.get(k).cloned();
            let r = added.get(k).cloned();
            rows.push(Row {
                left_kind: if l.is_some() {
                    Side::Removed
                } else {
                    Side::Empty
                },
                right_kind: if r.is_some() {
                    Side::Added
                } else {
                    Side::Empty
                },
                left: l,
                right: r,
            });
        }
        removed.clear();
        added.clear();
    };
    for line in &h.lines {
        let (tag, body) = line.split_at(line.len().min(1));
        match tag {
            "-" => {
                removed.push((old, body.to_owned()));
                old += 1;
            }
            "+" => {
                added.push((new, body.to_owned()));
                new += 1;
            }
            "\\" => {}
            _ => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(Row {
                    left: Some((old, body.to_owned())),
                    right: Some((new, body.to_owned())),
                    left_kind: Side::Context,
                    right_kind: Side::Context,
                });
                old += 1;
                new += 1;
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
}

/// The changed parts of a replaced line, as byte ranges of `old` and of
/// `new`: words, runs of spaces and single symbols are compared, so a
/// renamed variable lights up alone.
#[allow(clippy::single_range_in_vec_init)] // ranges, not a range's items
pub fn word_changes(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (a, b) = (tokens(old), tokens(new));
    // Long lines: not worth an LCS; the whole line is the change.
    if a.len() * b.len() > 250_000 {
        return (vec![0..old.len()], vec![0..new.len()]);
    }
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if old[a[i].clone()] == new[b[j].clone()] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut del, mut ins) = (Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    let add = |v: &mut Vec<Range<usize>>, r: Range<usize>| match v.last_mut() {
        Some(last) if last.end == r.start => last.end = r.end,
        _ => v.push(r),
    };
    while i < n || j < m {
        if i < n && j < m && old[a[i].clone()] == new[b[j].clone()] {
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            add(&mut ins, b[j].clone());
            j += 1;
        } else {
            add(&mut del, a[i].clone());
            i += 1;
        }
    }
    (del, ins)
}

fn tokens(s: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let class = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let mut prev: Option<u8> = None;
    for (i, c) in s.char_indices() {
        let k = class(c);
        if prev.is_some_and(|p| p != k || k == 2) {
            out.push(start..i);
            start = i;
        }
        prev = Some(k);
    }
    if start < s.len() {
        out.push(start..s.len());
    }
    out
}

// ----- merge conflicts --------------------------------------------------------------

/// A `<<<<<<< / ||||||| / ======= / >>>>>>>` block, as byte ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The whole block, markers included (to the end of the `>>>>>>>` line).
    pub whole: Range<usize>,
    pub ours: Range<usize>,
    pub base: Option<Range<usize>>,
    pub theirs: Range<usize>,
    pub ours_label: String,
    pub theirs_label: String,
}

pub fn conflicts(text: &str) -> Vec<Conflict> {
    let mut out = Vec::new();
    let mut pos = 0;
    // (start of block, ours start, ours label, base start / ours end, theirs start)
    let mut open: Option<(usize, usize, String)> = None;
    let mut base_at: Option<usize> = None;
    let mut sep: Option<(usize, usize)> = None; // (separator line start, theirs start)
    for line in text.split_inclusive('\n') {
        let start = pos;
        pos += line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        if let Some(label) = body.strip_prefix("<<<<<<<") {
            open = Some((start, pos, label.trim().to_owned()));
            base_at = None;
            sep = None;
        } else if body.starts_with("|||||||") && open.is_some() && sep.is_none() {
            base_at = Some(start);
        } else if body == "=======" && open.is_some() && sep.is_none() {
            sep = Some((start, pos));
        } else if let Some(label) = body.strip_prefix(">>>>>>>")
            && let (Some((block, ours_start, ours_label)), Some((sep_start, theirs_start))) =
                (open.take(), sep.take())
        {
            let ours_end = base_at.unwrap_or(sep_start);
            let base = base_at.map(|b| {
                let after = text[b..].find('\n').map_or(sep_start, |i| b + i + 1);
                after..sep_start
            });
            out.push(Conflict {
                whole: block..pos,
                ours: ours_start..ours_end,
                base,
                theirs: theirs_start..start,
                ours_label,
                theirs_label: label.trim().to_owned(),
            });
            base_at = None;
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Ours,
    Theirs,
    Both,
}

impl Conflict {
    pub fn resolved(&self, text: &str, r: Resolution) -> String {
        match r {
            Resolution::Ours => text[self.ours.clone()].to_owned(),
            Resolution::Theirs => text[self.theirs.clone()].to_owned(),
            Resolution::Both => {
                let mut s = text[self.ours.clone()].to_owned();
                if !s.is_empty() && !s.ends_with('\n') {
                    s.push('\n');
                }
                s.push_str(&text[self.theirs.clone()]);
                s
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn word_changes_mark_only_the_changed_words() {
        let (d, i) =
            super::word_changes("let total = price * qty;", "let total = price * quantity;");
        assert_eq!(d, [20..23]);
        assert_eq!(i, [20..28]);
        let (d, i) = super::word_changes("a b", "a b c");
        assert!(d.is_empty());
        assert_eq!(i, [3..5]);
    }

    use super::*;

    const DIFF: &str = "diff --git a/a.php b/a.php\nindex 1..2 100644\n--- a/a.php\n+++ b/a.php\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -10,2 +10,3 @@\n x\n+new\n y\n";

    #[test]
    fn hunks_patches_and_rows() {
        let d = FileDiff::parse(DIFF);
        assert!(d.has_patch_header());
        assert_eq!(d.hunks.len(), 2);
        assert_eq!(d.hunks[1].new_start, 10);
        let p = d.hunk_patch(1).unwrap();
        assert!(
            p.starts_with("diff --git")
                && p.contains("@@ -10,2 +10,3 @@\n x\n+new\n y\n")
                && !p.contains("-b")
        );
        let rows = side_by_side(&d.hunks[0]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].left, Some((2, "b".into())));
        assert_eq!(rows[1].right, Some((2, "B".into())));
        let rows = side_by_side(&d.hunks[1]);
        assert_eq!(rows[1].left_kind, Side::Empty);
        assert_eq!(rows[2].left, Some((11, "y".into())));
        assert!(!FileDiff::parse("+only\n").has_patch_header());
    }

    #[test]
    fn conflict_blocks_and_resolution() {
        let t = "a\n<<<<<<< HEAD\nours\n||||||| base\nold\n=======\ntheirs\n>>>>>>> feature\nz\n";
        let c = conflicts(t);
        assert_eq!(c.len(), 1);
        let c = &c[0];
        assert_eq!(&t[c.ours.clone()], "ours\n");
        assert_eq!(&t[c.base.clone().unwrap()], "old\n");
        assert_eq!(&t[c.theirs.clone()], "theirs\n");
        assert_eq!(c.theirs_label, "feature");
        let mut fixed = t.to_owned();
        fixed.replace_range(c.whole.clone(), &c.resolved(t, Resolution::Both));
        assert_eq!(fixed, "a\nours\ntheirs\nz\n");
        assert!(conflicts("=======\n").is_empty());
    }
}
