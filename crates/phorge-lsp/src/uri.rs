//! `file://` URI <-> filesystem path conversion, including Windows drives.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result};
use lsp_types::Uri;

pub fn from_path(path: &Path) -> Result<Uri> {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s);
    let mut out = String::from("file://");
    if !s.starts_with('/') {
        out.push('/');
    }
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Uri::from_str(&out).with_context(|| format!("invalid uri {out}"))
}

pub fn to_path(uri: &Uri) -> Option<PathBuf> {
    let rest = uri.as_str().strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let Ok(b) = u8::from_str_radix(std::str::from_utf8(&raw[i + 1..i + 3]).ok()?, 16) {
                bytes.push(b);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    // "/C:/x" -> "C:/x" on Windows.
    let is_drive = decoded.len() > 2 && decoded.as_bytes()[2] == b':' && decoded.starts_with('/');
    if is_drive {
        // Some servers send `f:/…`: use the upper-case drive letter Windows
        // paths have elsewhere, so the same file isn't opened twice.
        let mut p = decoded[1..].to_owned();
        p[..1].make_ascii_uppercase();
        return Some(PathBuf::from(p));
    }
    Some(PathBuf::from(decoded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_letters_are_upper_case() {
        let u = Uri::from_str("file:///f:/DEV/a.ts").unwrap();
        assert_eq!(to_path(&u), Some(PathBuf::from("F:/DEV/a.ts")));
    }

    #[test]
    fn round_trip_with_spaces_and_unicode() {
        let p = if cfg!(windows) {
            PathBuf::from(r"C:\My Projects\café\index.php")
        } else {
            PathBuf::from("/my projects/café/index.php")
        };
        let uri = from_path(&p).unwrap();
        assert!(uri.as_str().contains("My%20Projects") || uri.as_str().contains("my%20projects"));
        assert_eq!(
            to_path(&uri).unwrap().to_string_lossy().replace('\\', "/"),
            p.to_string_lossy().replace('\\', "/")
        );
    }
}
