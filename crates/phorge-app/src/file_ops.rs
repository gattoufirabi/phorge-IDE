//! File and folder operations for the project tree: create, rename,
//! duplicate, delete. Pure file-system helpers, tested without a UI.

use std::io;
use std::path::{Component, Path, PathBuf};

/// Checks a name typed in the New File / New Folder / Rename dialogs.
/// `nested` allows `sub/dir/file.php` (created with its folders).
pub fn check_name(name: &str, nested: bool) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Enter a name".into());
    }
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || c.is_control())
    {
        return Err("Names cannot contain < > : \" | ? *".into());
    }
    let has_sep = name.contains(['/', '\\']);
    if has_sep && !nested {
        return Err("A name cannot contain / or \\".into());
    }
    let path = Path::new(name);
    if path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Use a name relative to the folder, without . or ..".into());
    }
    if name.ends_with(['.', ' ']) {
        return Err("A name cannot end with a dot or a space".into());
    }
    Ok(())
}

/// `a/b\\c` as a path with the platform's separators.
fn relative(name: &str) -> PathBuf {
    Path::new(name.trim()).components().collect()
}

fn exists_err(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{} already exists", path.display()),
    )
}

/// Creates an empty file (and any missing folders on the way).
pub fn create_file(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dir.join(relative(name));
    if path.exists() {
        return Err(exists_err(&path));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    Ok(path)
}

pub fn create_dir(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = dir.join(relative(name));
    if path.exists() {
        return Err(exists_err(&path));
    }
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

/// Renames a file or folder in place; returns the new path.
pub fn rename(path: &Path, new_name: &str) -> io::Result<PathBuf> {
    let parent = path.parent().unwrap_or(Path::new("."));
    let target = parent.join(new_name.trim());
    // A case-only rename ("a.php" → "A.php") is the same file on Windows.
    let same = target.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
    if target.exists() && !same {
        return Err(exists_err(&target));
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// The first free "name copy.ext", "name copy 2.ext"… next to `path`.
pub fn copy_name(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or(Path::new("."));
    let file = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // Dot-files (".env") have no extension; a folder keeps its whole name.
    let (stem, ext) = match file.rfind('.') {
        Some(i) if i > 0 && !path.is_dir() => (&file[..i], &file[i..]),
        _ => (file.as_str(), ""),
    };
    (1..)
        .map(|n| {
            let suffix = if n == 1 {
                " copy".to_owned()
            } else {
                format!(" copy {n}")
            };
            parent.join(format!("{stem}{suffix}{ext}"))
        })
        .find(|p| !p.exists())
        .unwrap_or_else(|| parent.join(format!("{stem} copy{ext}")))
}

/// Copies a file or folder next to itself; returns the copy's path.
pub fn duplicate(path: &Path) -> io::Result<PathBuf> {
    let target = copy_name(path);
    if path.is_dir() {
        copy_dir(path, &target)?;
    } else {
        std::fs::copy(path, &target)?;
    }
    Ok(target)
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            std::fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

/// Deletes a file, or a folder and everything in it.
pub fn delete(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Where `path` is after `from` was renamed to `to` (itself or inside it).
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    path.strip_prefix(from).ok().map(|rel| {
        if rel.as_os_str().is_empty() {
            to.to_path_buf()
        } else {
            to.join(rel)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("phorge-fileops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn names() {
        assert!(check_name("index.php", false).is_ok());
        assert!(check_name(".env", false).is_ok());
        assert!(check_name("", false).is_err());
        assert!(check_name("  ", false).is_err());
        assert!(check_name("a/b.php", false).is_err());
        assert!(check_name("a/b.php", true).is_ok());
        assert!(check_name("../x", true).is_err());
        assert!(check_name("./x", true).is_err());
        assert!(check_name("a:b", false).is_err());
        assert!(check_name("what?", false).is_err());
        assert!(check_name("trail.", false).is_err());
    }

    #[test]
    fn create_rename_duplicate_delete() {
        let d = tmp("ops");
        let f = create_file(&d, "src/app/main.rs").unwrap();
        assert!(f.is_file());
        assert!(create_file(&d, "src/app/main.rs").is_err());
        let sub = create_dir(&d, "assets").unwrap();
        assert!(sub.is_dir());
        assert!(create_dir(&d, "assets").is_err());

        let r = rename(&f, "lib.rs").unwrap();
        assert_eq!(r, d.join("src/app/lib.rs"));
        assert!(!f.exists() && r.is_file());
        std::fs::write(d.join("src/app/other.rs"), "x").unwrap();
        assert!(rename(&r, "other.rs").is_err());
        let upper = rename(&r, "LIB.rs").unwrap();
        assert!(upper.is_file());

        let c1 = duplicate(&upper).unwrap();
        assert_eq!(c1.file_name().unwrap(), "LIB copy.rs");
        let c2 = duplicate(&upper).unwrap();
        assert_eq!(c2.file_name().unwrap(), "LIB copy 2.rs");
        let dc = duplicate(&d.join("src")).unwrap();
        assert_eq!(dc.file_name().unwrap(), "src copy");
        assert!(dc.join("app/other.rs").is_file());

        delete(&c1).unwrap();
        assert!(!c1.exists());
        delete(&dc).unwrap();
        assert!(!dc.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dotfile_copy_name() {
        let d = tmp("dot");
        let env = d.join(".env");
        std::fs::write(&env, "").unwrap();
        assert_eq!(copy_name(&env).file_name().unwrap(), ".env copy");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn moved_paths() {
        let from = Path::new("/p/src");
        let to = Path::new("/p/lib");
        assert_eq!(
            moved(Path::new("/p/src/a.rs"), from, to),
            Some(PathBuf::from("/p/lib/a.rs"))
        );
        assert_eq!(moved(from, from, to), Some(to.to_path_buf()));
        assert_eq!(moved(Path::new("/p/srcx/a.rs"), from, to), None);
    }
}
