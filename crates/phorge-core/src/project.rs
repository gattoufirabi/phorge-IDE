use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

/// A node in the project tree. Directories sort before files.
#[derive(Debug, Clone)]
pub struct FileNode {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub children: Vec<FileNode>,
}

#[derive(Debug, Clone)]
pub struct ProjectTree {
    pub root: FileNode,
    /// Flat list of every file, for quick-open fuzzy matching.
    pub files: Vec<PathBuf>,
}

impl ProjectTree {
    /// Scans `root`, honouring .gitignore and skipping `excluded` directory names.
    pub fn scan(root: &Path, excluded: &[String], max_files: usize) -> Self {
        let excluded: Vec<String> = excluded.to_vec();
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .git_ignore(true)
            .require_git(false)
            .filter_entry(move |e| {
                let name = e.file_name().to_string_lossy();
                name != ".git" && !excluded.iter().any(|x| *x == name)
            })
            .sort_by_file_name(Ord::cmp)
            .build();

        let mut files = Vec::new();
        let mut dirs: BTreeMap<PathBuf, ()> = BTreeMap::new();
        for entry in walker.flatten() {
            if entry.depth() == 0 {
                continue;
            }
            let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
            if is_dir {
                dirs.insert(entry.into_path(), ());
            } else if files.len() < max_files {
                files.push(entry.into_path());
            }
        }

        let mut root_node = FileNode {
            name: root.file_name().map_or_else(
                || root.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            path: root.to_path_buf(),
            is_dir: true,
            children: Vec::new(),
        };
        for d in dirs.keys() {
            insert(&mut root_node, root, d, true);
        }
        for f in &files {
            insert(&mut root_node, root, f, false);
        }
        sort(&mut root_node);
        Self {
            root: root_node,
            files,
        }
    }
}

fn insert(root: &mut FileNode, base: &Path, path: &Path, is_dir: bool) {
    let Ok(rel) = path.strip_prefix(base) else {
        return;
    };
    let mut node = root;
    let mut current = base.to_path_buf();
    let comps: Vec<_> = rel.components().collect();
    for (i, comp) in comps.iter().enumerate() {
        current.push(comp);
        let last = i + 1 == comps.len();
        let name = comp.as_os_str().to_string_lossy().into_owned();
        let pos = node.children.iter().position(|c| c.name == name);
        let idx = pos.unwrap_or_else(|| {
            node.children.push(FileNode {
                name,
                path: current.clone(),
                is_dir: !last || is_dir,
                children: Vec::new(),
            });
            node.children.len() - 1
        });
        node = &mut node.children[idx];
    }
}

fn sort(node: &mut FileNode) {
    node.children.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    node.children.iter_mut().for_each(sort);
}

/// Nearest ancestor of `file` that looks like a PHP project root
/// (contains `composer.json`, or failing that, `.git`).
pub fn find_project_root(file: &Path) -> Option<PathBuf> {
    let ancestors = || file.ancestors().skip(usize::from(file.is_file()));
    ancestors()
        .find(|d| d.join("composer.json").is_file())
        .or_else(|| ancestors().find(|d| d.join(".git").exists()))
        .map(Path::to_path_buf)
}

/// Subsequence fuzzy score (higher is better); `None` when not a match.
pub fn fuzzy_score(candidate: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let cand: Vec<char> = candidate.to_lowercase().chars().collect();
    let mut score = 0i64;
    let mut last: Option<usize> = None;
    let mut ci = 0;
    for q in query.to_lowercase().chars() {
        let found = cand[ci..].iter().position(|&c| c == q)? + ci;
        score += 10;
        if last.is_some_and(|l| l + 1 == found) {
            score += 15; // consecutive
        }
        if found == 0 || matches!(cand[found - 1], '/' | '\\' | '_' | '-' | '.') {
            score += 20; // start of a segment
        }
        last = Some(found);
        ci = found + 1;
    }
    Some(score - cand.len() as i64 / 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_prefers_segment_starts() {
        let a = fuzzy_score("src/UserController.php", "uc").unwrap();
        let b = fuzzy_score("src/aaucbbbbbbbbbbbbb.php", "uc").unwrap();
        assert!(a > b);
        assert!(fuzzy_score("abc", "abd").is_none());
    }

    #[test]
    fn project_root_prefers_composer_json() {
        let dir = std::env::temp_dir().join(format!("phorge-root-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("app/src")).unwrap();
        std::fs::write(dir.join("app/composer.json"), "{}").unwrap();
        std::fs::write(dir.join("app/src/a.php"), "").unwrap();
        assert_eq!(
            find_project_root(&dir.join("app/src/a.php")),
            Some(dir.join("app"))
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn scan_builds_sorted_tree() {
        let dir = std::env::temp_dir().join(format!("phorge-tree-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src/Model")).unwrap();
        std::fs::create_dir_all(dir.join("vendor/x")).unwrap();
        std::fs::write(dir.join("src/Model/User.php"), "").unwrap();
        std::fs::write(dir.join("index.php"), "").unwrap();
        std::fs::write(dir.join("vendor/x/y.php"), "").unwrap();
        let tree = ProjectTree::scan(&dir, &["vendor".into()], 1000);
        let names: Vec<_> = tree.root.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["src", "index.php"]);
        assert_eq!(tree.files.len(), 2);
        std::fs::remove_dir_all(dir).ok();
    }
}
