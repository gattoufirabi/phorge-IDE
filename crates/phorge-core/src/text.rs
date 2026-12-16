//! Conversions between the coordinate systems an IDE juggles:
//! byte offsets (Rust strings, tree-sitter), char offsets (the editor widget)
//! and (line, UTF-16 column) pairs (the Language Server Protocol).

/// Pre-computed line starts for fast offset <-> position conversions.
#[derive(Debug, Clone)]
pub struct LineIndex {
    /// Byte offset of the start of every line.
    line_starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self { line_starts }
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Zero-based line containing `byte`.
    pub fn line_of_byte(&self, byte: usize) -> usize {
        match self.line_starts.binary_search(&byte) {
            Ok(line) => line,
            Err(next) => next - 1,
        }
    }

    pub fn line_start(&self, line: usize) -> Option<usize> {
        self.line_starts.get(line).copied()
    }

    /// Byte offset -> (line, UTF-16 column), as LSP expects.
    pub fn byte_to_lsp(&self, text: &str, byte: usize) -> (u32, u32) {
        let byte = clamp_to_char_boundary(text, byte);
        let line = self.line_of_byte(byte);
        let start = self.line_starts[line];
        let col: usize = text[start..byte].chars().map(char::len_utf16).sum();
        (line as u32, col as u32)
    }

    /// (line, UTF-16 column) -> byte offset, clamped to the line's end.
    pub fn lsp_to_byte(&self, text: &str, line: u32, utf16_col: u32) -> usize {
        let Some(start) = self.line_start(line as usize) else {
            return text.len();
        };
        let line_text = text[start..].split('\n').next().unwrap_or("");
        let mut units = 0u32;
        for (i, ch) in line_text.char_indices() {
            if units >= utf16_col {
                return start + i;
            }
            units += ch.len_utf16() as u32;
        }
        start + line_text.trim_end_matches('\r').len()
    }
}

/// Char index -> byte offset.
pub fn char_to_byte(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map_or(text.len(), |(b, _)| b)
}

/// Byte offset -> char index.
pub fn byte_to_char(text: &str, byte: usize) -> usize {
    text[..clamp_to_char_boundary(text, byte)].chars().count()
}

fn clamp_to_char_boundary(text: &str, mut byte: usize) -> usize {
    byte = byte.min(text.len());
    while !text.is_char_boundary(byte) {
        byte -= 1;
    }
    byte
}

/// Start (byte offset) of the identifier ending at `byte`, PHP-aware
/// (`$` and `\` are part of variable and namespaced names).
pub fn word_start(text: &str, byte: usize) -> usize {
    let byte = clamp_to_char_boundary(text, byte);
    text[..byte]
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || matches!(c, '_' | '$' | '\\'))
        .last()
        .map_or(byte, |(i, _)| i)
}

/// Applies non-overlapping byte-range edits (in any order) in one pass.
/// Fails without changing anything if edits overlap or fall outside `text`.
pub fn apply_edits(
    text: &str,
    mut edits: Vec<(std::ops::Range<usize>, String)>,
) -> Result<String, String> {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for (r, new) in &edits {
        if r.start < pos || r.end < r.start || r.end > text.len() {
            return Err(format!(
                "edit {r:?} overlaps another edit or is out of range"
            ));
        }
        if !text.is_char_boundary(r.start) || !text.is_char_boundary(r.end) {
            return Err(format!("edit {r:?} splits a character"));
        }
        out.push_str(&text[pos..r.start]);
        out.push_str(new);
        pos = r.end;
    }
    out.push_str(&text[pos..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_edits_in_any_order_and_rejects_overlaps() {
        let text = "$a = $a + 1;";
        let edits = vec![(5..7, "$b".to_owned()), (0..2, "$b".to_owned())];
        assert_eq!(apply_edits(text, edits).unwrap(), "$b = $b + 1;");
        assert!(apply_edits(text, vec![(0..3, "x".into()), (2..4, "y".into())]).is_err());
        assert!(apply_edits(text, vec![(10..99, "x".into())]).is_err());
    }

    #[test]
    fn lsp_round_trip_with_multibyte() {
        let text = "<?php\n$é = '😀';\necho $é;";
        let idx = LineIndex::new(text);
        let byte = text.find("'😀'").unwrap() + 1; // the emoji
        let (line, col) = idx.byte_to_lsp(text, byte);
        assert_eq!((line, col), (1, 6));
        assert_eq!(idx.lsp_to_byte(text, line, col), byte);
        assert_eq!(
            idx.lsp_to_byte(text, 1, 999),
            text.find(";\necho").unwrap() + 1
        );
    }

    #[test]
    fn word_start_handles_php_names() {
        let text = "$this->fooBar";
        assert_eq!(word_start(text, text.len()), 7);
        let text = "new App\\Model";
        assert_eq!(word_start(text, text.len()), 4);
    }

    #[test]
    fn char_byte_conversions() {
        let text = "aé😀b";
        assert_eq!(char_to_byte(text, 3), 7);
        assert_eq!(byte_to_char(text, 7), 3);
    }
}
