//! Local history: a copy of a file's text at each save (and before it is
//! deleted for good or restored), kept outside the project, so any earlier
//! version can be compared and restored — even without Git.
//!
//! ```text
//! <data>/history/<hash of the path>/path.txt         the file's path
//! <data>/history/<hash of the path>/<millis>_<label>.snap   one version
//! ```

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Versions kept per file; the oldest go first.
pub const MAX_VERSIONS: usize = 50;
/// Larger files are not copied.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Unix time in milliseconds.
    pub time_ms: u128,
    /// Why it was taken: "save", "before delete", "before restore"…
    pub label: String,
    pub file: PathBuf,
}

#[derive(Debug, Clone)]
pub struct LocalHistory {
    dir: PathBuf,
}

/// FNV-1a: a stable folder name for a path (case-blind on Windows).
fn key(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

impl LocalHistory {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn folder(&self, path: &Path) -> PathBuf {
        self.dir.join(key(path))
    }

    /// Records `text` as a version of `path`, unless it equals the latest
    /// one or is too large. Returns whether a version was written.
    pub fn snapshot(&self, path: &Path, text: &str, label: &str) -> std::io::Result<bool> {
        if text.len() > MAX_BYTES {
            return Ok(false);
        }
        let list = self.list(path);
        if let Some(last) = list.first()
            && std::fs::read_to_string(&last.file).is_ok_and(|t| t == text)
        {
            return Ok(false);
        }
        let folder = self.folder(path);
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("path.txt"), path.to_string_lossy().as_bytes())?;
        let slug: String = label
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        // Two versions in the same millisecond keep both.
        let mut ms = now_ms();
        if let Some(last) = list.first() {
            ms = ms.max(last.time_ms + 1);
        }
        std::fs::write(folder.join(format!("{ms}_{slug}.snap")), text)?;
        for old in list.iter().skip(MAX_VERSIONS - 1) {
            let _ = std::fs::remove_file(&old.file);
        }
        Ok(true)
    }

    /// Versions of `path`, newest first.
    pub fn list(&self, path: &Path) -> Vec<Snapshot> {
        let Ok(rd) = std::fs::read_dir(self.folder(path)) else {
            return Vec::new();
        };
        let mut out: Vec<Snapshot> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let stem = name.strip_suffix(".snap")?;
                let (ms, label) = stem.split_once('_').unwrap_or((stem, ""));
                Some(Snapshot {
                    time_ms: ms.parse().ok()?,
                    label: label.replace('-', " "),
                    file: e.path(),
                })
            })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.time_ms));
        out
    }

    /// Files under `root` that have versions but no longer exist on disk,
    /// most recently changed first.
    pub fn deleted(&self, root: &Path) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<(u128, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let path = PathBuf::from(std::fs::read_to_string(e.path().join("path.txt")).ok()?);
                if !path.starts_with(root) || path.exists() {
                    return None;
                }
                let newest = self.list(&path).first()?.time_ms;
                Some((newest, path))
            })
            .collect();
        out.sort_by_key(|e| std::cmp::Reverse(e.0));
        out.into_iter().map(|(_, p)| p).collect()
    }
}

/// "YYYY-MM-DD HH:MM:SS" (local time is not known without a time-zone
/// database, so UTC is shown and labelled).
pub fn format_time(ms: u128) -> String {
    let secs = i64::try_from(ms / 1000).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// How long ago, in words: "just now", "5 min ago", "3 h ago", "2 days ago".
pub fn ago(ms: u128) -> String {
    let secs = now_ms().saturating_sub(ms) / 1000;
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// A unified diff of `old` → `new`, for the history view.
pub fn unified(old: &str, new: &str, old_name: &str, new_name: &str) -> String {
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(old_name, new_name)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("phorge-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn versions_dedupe_cap_and_list() {
        let d = tmp("versions");
        let h = LocalHistory::new(d.join("history"));
        let f = d.join("project/a.php");
        assert!(h.snapshot(&f, "one", "save").unwrap());
        assert!(!h.snapshot(&f, "one", "save").unwrap(), "same text twice");
        assert!(h.snapshot(&f, "two", "before delete").unwrap());
        let list = h.list(&f);
        assert_eq!(list.len(), 2);
        assert_eq!(std::fs::read_to_string(&list[0].file).unwrap(), "two");
        assert_eq!(list[0].label, "before delete");
        assert!(list[0].time_ms > list[1].time_ms);
        for i in 0..MAX_VERSIONS + 5 {
            h.snapshot(&f, &format!("v{i}"), "save").unwrap();
        }
        assert_eq!(h.list(&f).len(), MAX_VERSIONS);
        assert!(h.list(&d.join("project/other.php")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn deleted_files_are_listed() {
        let d = tmp("deleted");
        let h = LocalHistory::new(d.join("history"));
        let root = d.join("project");
        std::fs::create_dir_all(&root).unwrap();
        let kept = root.join("kept.php");
        std::fs::write(&kept, "x").unwrap();
        h.snapshot(&kept, "x", "save").unwrap();
        let gone = root.join("gone.php");
        h.snapshot(&gone, "y", "before delete").unwrap();
        h.snapshot(&d.join("elsewhere/z.php"), "z", "save").unwrap();
        assert_eq!(h.deleted(&root), vec![gone]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn times_and_diffs() {
        assert_eq!(format_time(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_time(1_766_000_000_000), "2025-12-17 19:33:20 UTC");
        let d = unified("a\nb\n", "a\nc\n", "old", "new");
        assert!(d.contains("-b") && d.contains("+c"));
    }
}
