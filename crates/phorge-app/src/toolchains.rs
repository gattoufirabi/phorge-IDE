//! Installed language toolchains (PHP, Python, Go): finding every version
//! on the machine and reading each one's version, for the status-bar
//! version switcher.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Php,
    Python,
    Go,
    Node,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::Php, Tool::Python, Tool::Go, Tool::Node];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Php => "PHP",
            Tool::Python => "Python",
            Tool::Go => "Go",
            Tool::Node => "Node",
        }
    }

    /// The tool for a file's language.
    pub fn for_lang(lang: phorge_syntax::Lang) -> Option<Tool> {
        match lang {
            phorge_syntax::Lang::Php => Some(Tool::Php),
            phorge_syntax::Lang::Python => Some(Tool::Python),
            phorge_syntax::Lang::Go => Some(Tool::Go),
            l if l.is_script() => Some(Tool::Node),
            _ => None,
        }
    }

    fn command_name(self) -> &'static str {
        match self {
            Tool::Php => "php",
            Tool::Python => {
                if cfg!(windows) {
                    "python"
                } else {
                    "python3"
                }
            }
            Tool::Go => "go",
            Tool::Node => "node",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    pub tool: Tool,
    pub version: String,
    pub path: String,
}

/// `PHP_INI_SCAN_DIR` set for one PHP (Scoop sets it machine-wide) makes
/// every other PHP load that PHP's ini files and extensions, with startup
/// warnings. Drop it when running a PHP it does not belong to.
pub fn isolate_php_ini(cmd: &mut Command, exe: &str) {
    if let Some(scan) = std::env::var_os("PHP_INI_SCAN_DIR")
        && scan_dir_is_foreign(&scan, Path::new(exe))
    {
        cmd.env_remove("PHP_INI_SCAN_DIR");
    }
}

/// Whether none of the scan dirs lies in the PHP's own install folder.
/// Bare commands (`php`) and Scoop shims are left alone: they are the
/// install the variable was set for, or unknown.
pub fn scan_dir_is_foreign(scan: &std::ffi::OsStr, exe: &Path) -> bool {
    let Some(dir) = exe.parent().filter(|d| !d.as_os_str().is_empty()) else {
        return false;
    };
    if dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("shims"))
    {
        return false;
    }
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let home = canon(dir);
    !std::env::split_paths(scan)
        .filter(|p| !p.as_os_str().is_empty())
        .any(|p| canon(&p).starts_with(&home))
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    isolate_php_ini(&mut cmd, program);
    crate::tasks::no_window(&mut cmd);
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The version an executable reports (`8.3.21`, `3.13.0`, `1.23.4`).
pub fn version_of(tool: Tool, exe: &str) -> Option<String> {
    let v = match tool {
        Tool::Php => run(exe, &["-r", "echo PHP_VERSION;"])?,
        Tool::Python => run(
            exe,
            &["-c", "import sys; print('%d.%d.%d' % sys.version_info[:3])"],
        )?,
        Tool::Go => run(exe, &["env", "GOVERSION"])?
            .trim_start_matches("go")
            .to_owned(),
        Tool::Node => run(exe, &["--version"])?.trim_start_matches('v').to_owned(),
    };
    let v = v.lines().last().unwrap_or("").trim().to_owned();
    (!v.is_empty() && v.starts_with(|c: char| c.is_ascii_digit())).then_some(v)
}

/// Every executable of `program` on the PATH.
fn on_path(program: &str) -> Vec<PathBuf> {
    let finder = if cfg!(windows) { "where" } else { "which" };
    let args: &[&str] = if cfg!(windows) {
        &[program]
    } else {
        &["-a", program]
    };
    run(finder, args)
        .map(|o| o.lines().map(|l| PathBuf::from(l.trim())).collect())
        .unwrap_or_default()
}

/// Sub-directories of `dir` whose name starts with `prefix`.
fn dirs_starting(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with(prefix))
        })
        .collect();
    v.sort();
    v
}

fn candidates(tool: Tool) -> Vec<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default();
    let exe = |name: &str| {
        if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        }
    };
    let mut c = on_path(tool.command_name());
    match tool {
        Tool::Php => {
            if cfg!(windows) {
                for d in dirs_starting(&home.join("scoop").join("apps"), "php") {
                    c.push(d.join("current").join("php.exe"));
                }
                if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
                    for d in dirs_starting(
                        &local.join("Microsoft").join("WinGet").join("Packages"),
                        "php.php",
                    ) {
                        c.push(d.join("php.exe"));
                    }
                }
                for base in ["C:\\", "C:\\tools"] {
                    for d in dirs_starting(Path::new(base), "php") {
                        c.push(d.join("php.exe"));
                    }
                }
                for d in dirs_starting(Path::new("C:\\laragon\\bin\\php"), "php") {
                    c.push(d.join("php.exe"));
                }
                for d in dirs_starting(Path::new("C:\\wamp64\\bin\\php"), "php") {
                    c.push(d.join("php.exe"));
                }
                c.push(PathBuf::from("C:\\xampp\\php\\php.exe"));
                for d in dirs_starting(&home.join(".config").join("herd").join("bin"), "php") {
                    c.push(d.join("php.exe"));
                }
            } else {
                for base in ["/usr/bin", "/usr/local/bin"] {
                    if let Ok(entries) = std::fs::read_dir(base) {
                        for e in entries.flatten() {
                            let n = e.file_name().to_string_lossy().into_owned();
                            if n.starts_with("php")
                                && n[3..].chars().all(|ch| ch.is_ascii_digit() || ch == '.')
                            {
                                c.push(e.path());
                            }
                        }
                    }
                }
                for base in ["/opt/homebrew/opt", "/usr/local/opt"] {
                    for d in dirs_starting(Path::new(base), "php") {
                        c.push(d.join("bin").join("php"));
                    }
                }
            }
        }
        Tool::Python => {
            // uv and pyenv keep one folder per version.
            let uv = if cfg!(windows) {
                std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("uv").join("python"))
            } else {
                Some(home.join(".local").join("share").join("uv").join("python"))
            };
            for d in uv.iter().flat_map(|u| dirs_starting(u, "cpython-")) {
                c.push(if cfg!(windows) {
                    d.join("python.exe")
                } else {
                    d.join("bin").join("python3")
                });
            }
            let pyenv = if cfg!(windows) {
                home.join(".pyenv").join("pyenv-win").join("versions")
            } else {
                home.join(".pyenv").join("versions")
            };
            for d in dirs_starting(&pyenv, "3") {
                c.push(if cfg!(windows) {
                    d.join("python.exe")
                } else {
                    d.join("bin").join("python3")
                });
            }
            if cfg!(windows) {
                // The launcher lists every registered Python.
                if let Some(out) = run("py", &["-0p"]) {
                    for l in out.lines() {
                        if let Some(p) = l
                            .split_whitespace()
                            .last()
                            .filter(|p| p.to_lowercase().ends_with(".exe"))
                        {
                            c.push(PathBuf::from(p));
                        }
                    }
                }
                // The Microsoft Store stub only opens the Store.
                c.retain(|p| !p.to_string_lossy().contains("WindowsApps"));
            } else {
                for base in ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
                    if let Ok(entries) = std::fs::read_dir(base) {
                        for e in entries.flatten() {
                            let n = e.file_name().to_string_lossy().into_owned();
                            if n.starts_with("python3.")
                                && n[8..].chars().all(|ch| ch.is_ascii_digit())
                            {
                                c.push(e.path());
                            }
                        }
                    }
                }
            }
        }
        Tool::Node => {
            let node = |dir: &Path| {
                if cfg!(windows) {
                    dir.join("node.exe")
                } else {
                    dir.join("bin").join("node")
                }
            };
            // nvm-windows, nvm, fnm, Volta, Scoop, the official installer.
            if let Some(nvm) = std::env::var_os("NVM_HOME").map(PathBuf::from) {
                for d in dirs_starting(&nvm, "v") {
                    c.push(d.join("node.exe"));
                }
            }
            for d in dirs_starting(&home.join(".nvm").join("versions").join("node"), "v") {
                c.push(node(&d));
            }
            let fnm = [
                std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("fnm")),
                Some(home.join(".local").join("share").join("fnm")),
                Some(home.join(".fnm")),
            ];
            for base in fnm.into_iter().flatten() {
                for d in dirs_starting(&base.join("node-versions"), "v") {
                    c.push(node(&d.join("installation")));
                }
            }
            for d in dirs_starting(
                &home.join(".volta").join("tools").join("image").join("node"),
                "",
            ) {
                c.push(node(&d));
            }
            for d in dirs_starting(&home.join("scoop").join("apps"), "nodejs") {
                c.push(d.join("current").join("node.exe"));
            }
            c.push(if cfg!(windows) {
                PathBuf::from("C:\\Program Files\\nodejs\\node.exe")
            } else {
                PathBuf::from("/usr/local/bin/node")
            });
        }
        Tool::Go => {
            for d in dirs_starting(&home.join("sdk"), "go") {
                c.push(d.join("bin").join(exe("go")));
            }
            c.push(if cfg!(windows) {
                PathBuf::from("C:\\Program Files\\Go\\bin\\go.exe")
            } else {
                PathBuf::from("/usr/local/go/bin/go")
            });
        }
    }
    c
}

/// Every installed version of `tool`, newest first (one entry per version;
/// real install folders preferred over launcher shims).
pub fn detect(tool: Tool) -> Vec<Toolchain> {
    let mut found: Vec<Toolchain> = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();
    for p in candidates(tool) {
        if !p.is_file() {
            continue;
        }
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if !seen_paths.insert(key) {
            continue;
        }
        let path = p.display().to_string();
        let Some(version) = version_of(tool, &path) else {
            continue;
        };
        let shim = path.to_lowercase().contains("shims");
        match found.iter_mut().find(|t| t.version == version) {
            Some(t) if t.path.to_lowercase().contains("shims") && !shim => t.path = path,
            Some(_) => {}
            None => found.push(Toolchain {
                tool,
                version,
                path,
            }),
        }
    }
    found.sort_by(|a, b| cmp_versions(&b.version, &a.version));
    found
}

pub(crate) fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |s: &str| {
        s.split(|c: char| !c.is_ascii_digit())
            .filter_map(|x| x.parse::<u32>().ok())
            .collect::<Vec<_>>()
    };
    parts(a).cmp(&parts(b))
}

/// `8.3.21` -> `8.3`.
pub fn short(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_sort_numerically_and_shorten() {
        let mut v = vec!["8.10.0", "8.3.21", "8.4.1"];
        v.sort_by(|a, b| cmp_versions(b, a));
        assert_eq!(v, ["8.10.0", "8.4.1", "8.3.21"]);
        assert_eq!(short("3.13.0"), "3.13");
    }

    #[test]
    fn scan_dir_belongs_only_to_its_own_php() {
        // Native paths: the scan list is split with the OS separator.
        let base = std::env::temp_dir().join("phorge-scan");
        let scoop = base
            .join("scoop")
            .join("apps")
            .join("php83")
            .join("current");
        let scan = std::env::join_paths([scoop.join("cli").join("conf.d")]).unwrap();
        assert!(!scan_dir_is_foreign(&scan, &scoop.join("php.exe")));
        assert!(scan_dir_is_foreign(
            &scan,
            &base.join("php84").join("php.exe")
        ));
        assert!(!scan_dir_is_foreign(&scan, Path::new("php")));
        let shim = base.join("scoop").join("shims").join("php.exe");
        assert!(!scan_dir_is_foreign(&scan, &shim));
    }

    #[test]
    fn finds_the_php_running_the_tests() {
        // The machine running the tests has PHP (the test suite needs it).
        let found = detect(Tool::Php);
        assert!(!found.is_empty());
        assert!(
            found
                .iter()
                .all(|t| t.version.starts_with(|c: char| c.is_ascii_digit()))
        );
    }

    #[test]
    #[ignore = "prints what this machine has"]
    fn print_installed() {
        for t in Tool::ALL {
            for c in detect(t) {
                println!("{} {} {}", t.name(), c.version, c.path);
            }
        }
    }
}
