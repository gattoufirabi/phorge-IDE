use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentId(u64);

impl DocumentId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("document has no path; use save_as")]
    NoPath,
    #[error("{0} is not text: it cannot be edited here")]
    Binary(PathBuf),
}

/// An open text buffer, optionally backed by a file.
#[derive(Debug)]
pub struct Document {
    pub id: DocumentId,
    pub path: Option<PathBuf>,
    pub text: String,
    /// Monotonic edit counter; sent to the language server as the version.
    pub version: i32,
    saved_version: i32,
    /// Whether the file used CRLF line endings; preserved on save.
    crlf: bool,
    /// A file shown but not edited, such as an image: `text` is empty and is
    /// never written.
    binary: bool,
}

impl Document {
    pub fn new_untitled() -> Self {
        Self::from_text(None, String::new())
    }

    pub fn open(path: impl Into<PathBuf>) -> Result<Self, DocumentError> {
        let path = path.into();
        let raw = fs::read_to_string(&path).map_err(|source| DocumentError::Read {
            path: path.clone(),
            source,
        })?;
        Ok(Self::from_text(Some(path), raw))
    }

    /// A tab for a file that is not text. It never changes and never saves.
    pub fn open_binary(path: impl Into<PathBuf>) -> Self {
        Self {
            binary: true,
            ..Self::from_text(Some(path.into()), String::new())
        }
    }

    pub fn is_binary(&self) -> bool {
        self.binary
    }

    fn from_text(path: Option<PathBuf>, raw: String) -> Self {
        let crlf = raw.contains("\r\n");
        // Normalise to LF internally; the editor and parsers only see '\n'.
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        Self {
            id: DocumentId::next(),
            path,
            text,
            version: 0,
            saved_version: 0,
            crlf,
            binary: false,
        }
    }

    pub fn title(&self) -> String {
        self.path.as_deref().and_then(Path::file_name).map_or_else(
            || "untitled".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    /// Marks the current text as matching the file on disk.
    pub fn mark_saved(&mut self) {
        self.saved_version = self.version;
    }

    pub fn is_dirty(&self) -> bool {
        !self.binary && self.version != self.saved_version
    }

    pub fn is_php(&self) -> bool {
        let blade = self
            .path
            .as_deref()
            .and_then(Path::file_name)
            .is_some_and(|n| {
                n.to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(".blade.php")
            });
        if blade {
            return false;
        }
        self.path
            .as_deref()
            .and_then(Path::extension)
            .is_some_and(|e| matches!(e.to_str(), Some("php" | "phtml" | "inc" | "module")))
            || self.text.starts_with("<?php")
    }

    /// Call after every change to `text`.
    pub fn mark_changed(&mut self) {
        self.version += 1;
    }

    pub fn save(&mut self) -> Result<(), DocumentError> {
        let path = self.path.clone().ok_or(DocumentError::NoPath)?;
        self.save_as(path)
    }

    /// Writes atomically (temp file + rename) so a crash never truncates code.
    pub fn save_as(&mut self, path: impl Into<PathBuf>) -> Result<(), DocumentError> {
        let path = path.into();
        if self.binary {
            return Err(DocumentError::Binary(path));
        }
        let err = |source| DocumentError::Write {
            path: path.clone(),
            source,
        };
        let contents = if self.crlf {
            self.text.replace('\n', "\r\n")
        } else {
            self.text.clone()
        };
        let tmp = path.with_extension(format!(
            "{}.phorge-tmp",
            path.extension().and_then(|e| e.to_str()).unwrap_or("")
        ));
        {
            let mut f = fs::File::create(&tmp).map_err(err)?;
            f.write_all(contents.as_bytes()).map_err(err)?;
            f.sync_all().map_err(err)?;
        }
        fs::rename(&tmp, &path).map_err(err)?;
        self.path = Some(path);
        self.saved_version = self.version;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_binary_file_is_never_written() {
        let file = std::env::temp_dir().join(format!("phorge-bin-{}.png", std::process::id()));
        fs::write(&file, [0x89, b'P', 0xff]).unwrap();
        assert!(Document::open(&file).is_err());
        let mut doc = Document::open_binary(&file);
        doc.text.push('x');
        doc.mark_changed();
        assert!(doc.is_binary() && !doc.is_dirty());
        assert!(doc.save().is_err());
        assert_eq!(fs::read(&file).unwrap(), [0x89, b'P', 0xff]);
        fs::remove_file(file).ok();
    }

    #[test]
    fn crlf_is_preserved_and_dirty_tracking_works() {
        let dir = std::env::temp_dir().join(format!("phorge-doc-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.php");
        fs::write(&file, "<?php\r\necho 1;\r\n").unwrap();

        let mut doc = Document::open(&file).unwrap();
        assert_eq!(doc.text, "<?php\necho 1;\n");
        assert!(doc.is_php() && !doc.is_dirty());
        doc.text.push_str("echo 2;\n");
        doc.mark_changed();
        assert!(doc.is_dirty());
        doc.save().unwrap();
        assert!(!doc.is_dirty());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "<?php\r\necho 1;\r\necho 2;\r\n"
        );
        fs::remove_dir_all(dir).ok();
    }
}
