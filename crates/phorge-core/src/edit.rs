//! Multi-selection editing primitives and an undo history.
//!
//! All positions are byte offsets into the text. Edits are applied as
//! batches (one per user action, possibly one per cursor) and recorded as
//! [`Change`]s in *post-edit* coordinates, which makes undo/redo exact.

use std::ops::Range;

/// One selection: `anchor` stays put, `head` is the caret. Equal = caret only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub const fn caret(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

/// Sorts selections and merges overlapping ones. The last selection added
/// (the "primary") is kept last so callers can find it.
pub fn normalize(sels: &mut Vec<Sel>) {
    if sels.len() < 2 {
        return;
    }
    let primary = *sels.last().expect("len >= 2");
    sels.sort_by_key(|s| (s.range().start, s.range().end));
    let mut out: Vec<Sel> = Vec::with_capacity(sels.len());
    for s in sels.drain(..) {
        match out.last_mut() {
            Some(prev) if s.range().start < prev.range().end || (s.range() == prev.range()) => {
                let r = prev.range().start..prev.range().end.max(s.range().end);
                let forward = prev.head >= prev.anchor;
                *prev = if forward {
                    Sel {
                        anchor: r.start,
                        head: r.end,
                    }
                } else {
                    Sel {
                        anchor: r.end,
                        head: r.start,
                    }
                };
            }
            _ => out.push(s),
        }
    }
    // Move the selection containing the old primary to the end.
    if let Some(i) = out.iter().position(|s| {
        let r = s.range();
        r.start <= primary.head && primary.head <= r.end
    }) {
        let p = out.remove(i);
        out.push(p);
    }
    *sels = out;
}

/// A recorded replacement, in post-edit coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub at: usize,
    pub removed: String,
    pub inserted: String,
}

/// Applies non-overlapping edits (given in pre-edit coordinates, any order).
/// Returns the recorded changes and, for each edit in the *given* order, the
/// post-edit byte offset where its inserted text starts.
pub fn apply_batch(
    text: &mut String,
    edits: &[(Range<usize>, String)],
) -> (Vec<Change>, Vec<usize>) {
    let mut order: Vec<usize> = (0..edits.len()).collect();
    order.sort_by_key(|&i| (edits[i].0.start, edits[i].0.end));
    let mut out = String::with_capacity(text.len());
    let mut changes = Vec::with_capacity(edits.len());
    let mut starts = vec![0; edits.len()];
    let mut pos = 0;
    for &i in &order {
        let (r, ins) = &edits[i];
        let start = r.start.max(pos).min(text.len());
        let end = r.end.max(start).min(text.len());
        out.push_str(&text[pos..start]);
        starts[i] = out.len();
        changes.push(Change {
            at: out.len(),
            removed: text[start..end].to_owned(),
            inserted: ins.clone(),
        });
        out.push_str(ins);
        pos = end;
    }
    out.push_str(&text[pos..]);
    *text = out;
    changes.retain(|c| !(c.removed.is_empty() && c.inserted.is_empty()));
    (changes, starts)
}

/// Kind of edit, used to merge consecutive typing into one undo step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    Typing,
    Deleting,
    Other,
}

#[derive(Debug, Clone)]
pub struct Transaction {
    pub changes: Vec<Change>,
    pub sels_before: Vec<Sel>,
    pub sels_after: Vec<Sel>,
    pub kind: EditKind,
    pub time: f64,
}

/// Undo/redo stacks with typing coalescing.
#[derive(Debug, Default)]
pub struct History {
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
}

const MERGE_WINDOW_SECS: f64 = 1.0;
const MAX_STEPS: usize = 1_000;

impl History {
    /// Records a transaction; consecutive typing (or deleting) within a
    /// short window becomes a single undo step.
    pub fn record(&mut self, tx: Transaction) {
        if tx.changes.is_empty() {
            return;
        }
        self.redo.clear();
        if let Some(last) = self.undo.last_mut()
            && tx.kind != EditKind::Other
            && last.kind == tx.kind
            && tx.time - last.time < MERGE_WINDOW_SECS
            && last.sels_after == tx.sels_before
            && !tx.changes.iter().any(|c| c.inserted.contains('\n'))
        {
            last.changes = compose(&last.changes, &tx.changes);
            last.sels_after = tx.sels_after;
            last.time = tx.time;
            return;
        }
        self.undo.push(tx);
        if self.undo.len() > MAX_STEPS {
            self.undo.remove(0);
        }
    }

    /// Reverts the last step; returns the selections to restore.
    pub fn undo(&mut self, text: &mut String) -> Option<Vec<Sel>> {
        let tx = self.undo.pop()?;
        for c in tx.changes.iter().rev() {
            text.replace_range(c.at..c.at + c.inserted.len(), &c.removed);
        }
        let sels = tx.sels_before.clone();
        self.redo.push(tx);
        Some(sels)
    }

    pub fn redo(&mut self, text: &mut String) -> Option<Vec<Sel>> {
        let tx = self.redo.pop()?;
        for c in &tx.changes {
            text.replace_range(c.at..c.at + c.removed.len(), &c.inserted);
        }
        let sels = tx.sels_after.clone();
        self.undo.push(tx);
        Some(sels)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
}

/// Composes two consecutive change lists. `second`'s positions are relative
/// to the text after `first`, so plain concatenation is exact: undo walks
/// `second` backwards and then `first`, redo walks both forwards.
fn compose(first: &[Change], second: &[Change]) -> Vec<Change> {
    let mut out = first.to_vec();
    out.extend_from_slice(second);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_with_multiple_cursors_reports_positions() {
        let mut t = "ab\ncd\nef".to_owned();
        // Insert "X" at the start of each line (given out of order).
        let (changes, starts) = apply_batch(
            &mut t,
            &[(6..6, "X".into()), (0..0, "X".into()), (3..3, "X".into())],
        );
        assert_eq!(t, "Xab\nXcd\nXef");
        assert_eq!(starts, vec![8, 0, 4]);
        assert_eq!(changes.len(), 3);
    }

    #[test]
    fn undo_redo_round_trip_multi_cursor() {
        let original = "one two one".to_owned();
        let mut t = original.clone();
        let mut h = History::default();
        let before = vec![
            Sel { anchor: 0, head: 3 },
            Sel {
                anchor: 8,
                head: 11,
            },
        ];
        let (changes, _) = apply_batch(&mut t, &[(0..3, "1".into()), (8..11, "1".into())]);
        assert_eq!(t, "1 two 1");
        h.record(Transaction {
            changes,
            sels_before: before.clone(),
            sels_after: vec![],
            kind: EditKind::Other,
            time: 0.0,
        });
        assert_eq!(h.undo(&mut t), Some(before));
        assert_eq!(t, original);
        h.redo(&mut t);
        assert_eq!(t, "1 two 1");
    }

    #[test]
    fn typing_is_coalesced_and_undone_at_once() {
        let mut t = String::new();
        let mut h = History::default();
        let mut sels = vec![Sel::caret(0)];
        for (i, ch) in "hey".chars().enumerate() {
            let pos = sels[0].head;
            let (changes, _) = apply_batch(&mut t, &[(pos..pos, ch.to_string())]);
            let after = vec![Sel::caret(pos + 1)];
            h.record(Transaction {
                changes,
                sels_before: sels.clone(),
                sels_after: after.clone(),
                kind: EditKind::Typing,
                time: i as f64 * 0.1,
            });
            sels = after;
        }
        assert_eq!(t, "hey");
        h.undo(&mut t);
        assert_eq!(t, "");
        assert!(!h.can_undo());
    }

    #[test]
    fn normalize_merges_and_keeps_primary_last() {
        let mut s = vec![
            Sel { anchor: 5, head: 8 },
            Sel::caret(1),
            Sel {
                anchor: 7,
                head: 10,
            },
        ];
        normalize(&mut s);
        assert_eq!(
            s,
            vec![
                Sel::caret(1),
                Sel {
                    anchor: 5,
                    head: 10
                }
            ]
        );
        let mut s = vec![Sel::caret(4), Sel::caret(4)];
        normalize(&mut s);
        assert_eq!(s, vec![Sel::caret(4)]);
    }
}
