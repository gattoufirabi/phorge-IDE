//! Installing community plugins: from a Git URL, a `.zip` / `.tar.gz`
//! (URL or file) or a local folder, through a staging folder, so the user
//! can review what a plugin runs before it lands in the plugins folder.
//! Also community indexes (`index.toml`) and the "new plugin" scaffold.

use std::path::{Path, PathBuf};
use std::process::Command;

use phorge_config::PluginManifest;
use serde::Deserialize;

/// The file next to an installed plugin's manifest that remembers where
/// it came from (for updates).
pub const SOURCE_FILE: &str = ".phorge-source";

fn run(mut cmd: Command, what: &str) -> Result<(), String> {
    crate::tasks::no_window(&mut cmd);
    let out = cmd
        .output()
        .map_err(|e| format!("cannot run {what}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "{what} failed: {}",
            err.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no output")
        ))
    }
}

fn is_archive(s: &str) -> bool {
    let l = s.to_lowercase();
    [".zip", ".tar.gz", ".tgz", ".tar"]
        .iter()
        .any(|e| l.ends_with(e))
}

fn is_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

/// Deletes a folder, read-only files included (Git marks its objects
/// read-only, which `remove_dir_all` refuses on Windows).
pub fn remove_tree(dir: &Path) -> std::io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    fn writable(p: &Path) {
        if let Ok(entries) = std::fs::read_dir(p) {
            for e in entries.flatten() {
                let path = e.path();
                if path.is_dir() {
                    writable(&path);
                }
                if let Ok(meta) = std::fs::symlink_metadata(&path) {
                    let mut perm = meta.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    if perm.readonly() {
                        perm.set_readonly(false);
                        let _ = std::fs::set_permissions(&path, perm);
                    }
                }
            }
        }
    }
    writable(dir);
    std::fs::remove_dir_all(dir)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let name = e.file_name();
        if name == ".git" {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        if e.file_type()?.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// The folder holding `plugin.toml`: the root, or one or two levels down
/// (archives usually wrap everything in a top folder).
pub fn find_plugin_root(dir: &Path) -> Option<PathBuf> {
    if dir.join("plugin.toml").is_file() {
        return Some(dir.to_path_buf());
    }
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n != ".git"))
        .collect();
    subdirs.sort();
    subdirs
        .iter()
        .find(|d| d.join("plugin.toml").is_file())
        .cloned()
        .or_else(|| match subdirs.as_slice() {
            [only] => find_plugin_root(only),
            _ => None,
        })
}

/// Fetches `source` into a fresh folder under `work` and returns the
/// plugin root inside it. Blocking: call from a worker thread.
pub fn stage(source: &str, work: &Path) -> Result<PathBuf, String> {
    let source = source.trim();
    if source.is_empty() {
        return Err("Enter a Git URL, a .zip / .tar.gz, or a folder".into());
    }
    let _ = remove_tree(work);
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let dest = work.join("plugin");
    let local = Path::new(source);
    if local.is_dir() {
        copy_tree(local, &dest).map_err(|e| format!("cannot copy {source}: {e}"))?;
    } else if is_archive(source) {
        let archive = if is_url(source) {
            let name = source.rsplit('/').next().unwrap_or("plugin.zip");
            let file = work.join(name);
            let mut cmd = Command::new("curl");
            cmd.args(["-fsSL", "--max-time", "120", "-o"])
                .arg(&file)
                .arg(source);
            run(cmd, "curl")?;
            file
        } else if local.is_file() {
            local.to_path_buf()
        } else {
            return Err(format!("{source} not found"));
        };
        std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(crate::deploy::tar_program());
        cmd.arg("-xf").arg(&archive).arg("-C").arg(&dest);
        run(cmd, "tar")?;
    } else if is_url(source) || source.starts_with("git@") || source.ends_with(".git") {
        let mut cmd = Command::new("git");
        cmd.args(["clone", "--depth", "1", "--quiet", source])
            .arg(&dest)
            .env("GIT_TERMINAL_PROMPT", "0");
        run(cmd, "git clone")?;
    } else {
        return Err(format!(
            "{source}: not a folder, an archive (.zip / .tar.gz) or a Git URL"
        ));
    }
    find_plugin_root(&dest).ok_or_else(|| "no plugin.toml in it: is this a Phorge plugin?".into())
}

/// Reads and checks a staged plugin with the same loader as installed ones.
pub fn read_staged(root: &Path) -> Result<PluginManifest, String> {
    // load_plugins looks at the subfolders of a folder: point it at the
    // parent and keep only this plugin.
    let parent = root.parent().ok_or("bad staging folder")?;
    let (plugins, errors) = phorge_config::load_plugins(parent);
    let name = root.file_name();
    let mine: Vec<String> = errors
        .into_iter()
        .filter(|e| e.contains(&*root.to_string_lossy()))
        .collect();
    if let Some(e) = mine.into_iter().next() {
        return Err(e);
    }
    plugins
        .into_iter()
        .find(|p| Some(p.dir.file_name().unwrap_or_default()) == name)
        .map(|p| p.manifest)
        .ok_or_else(|| "plugin.toml could not be read".into())
}

/// Folder name for a plugin: its name in lower case, words joined by `-`.
pub fn plugin_key(name: &str) -> String {
    let mut key = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            key.push(c.to_ascii_lowercase());
        } else if !key.ends_with('-') && !key.is_empty() {
            key.push('-');
        }
    }
    let key = key.trim_end_matches('-').to_owned();
    if key.is_empty() { "plugin".into() } else { key }
}

/// What a plugin would run on this machine, for the review before install.
/// Empty: it only brings themes, icons, snippets or languages.
pub fn runs(m: &PluginManifest) -> Vec<String> {
    let mut v = Vec::new();
    for c in &m.commands {
        if !c.run.trim().is_empty() {
            v.push(format!("Command “{}” runs: {}", c.title, c.run));
        }
    }
    for h in &m.on_save {
        v.push(format!(
            "Runs “{}” automatically when you save {} files",
            h.command, h.pattern
        ));
    }
    for s in &m.language_servers {
        v.push(format!(
            "Starts the language server `{} {}` for .{} files",
            s.command,
            s.args.join(" "),
            s.extensions.join(", .")
        ));
    }
    for f in &m.frameworks {
        if !f.console.is_empty() {
            v.push(format!(
                "{} console: {} <arguments> (when you run it)",
                f.name, f.console
            ));
        }
    }
    if let Some(w) = &m.wasm {
        v.push(format!(
            "WebAssembly module {w} (sandboxed: no file, network or clock access)"
        ));
    }
    v
}

/// "Theme · Icons · Language: Ruby · Framework: Rails".
pub fn kinds(m: &PluginManifest) -> Vec<String> {
    let mut k = Vec::new();
    if !m.themes.is_empty() {
        k.push(format!(
            "{} theme{}",
            m.themes.len(),
            if m.themes.len() == 1 { "" } else { "s" }
        ));
    }
    if m.icons.is_some() {
        k.push("Icons".into());
    }
    k.extend(m.languages.iter().map(|l| format!("Language: {}", l.name)));
    k.extend(
        m.frameworks
            .iter()
            .map(|f| format!("Framework: {}", f.name)),
    );
    if !m.templates.is_empty() {
        k.push("Snippets".into());
    }
    if !m.commands.is_empty() {
        k.push(format!(
            "{} command{}",
            m.commands.len(),
            if m.commands.len() == 1 { "" } else { "s" }
        ));
    }
    k
}

/// Moves a staged plugin into `plugins_dir/key` (replacing an older
/// copy) and remembers its source.
pub fn install(
    staged: &Path,
    plugins_dir: &Path,
    key: &str,
    source: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(plugins_dir).map_err(|e| e.to_string())?;
    let dest = plugins_dir.join(key);
    remove_tree(&dest).map_err(|e| format!("cannot replace {}: {e}", dest.display()))?;
    // A rename fails across drives: copy then.
    if std::fs::rename(staged, &dest).is_err() {
        copy_tree(staged, &dest).map_err(|e| e.to_string())?;
    }
    let _ = remove_tree(&dest.join(".git"));
    std::fs::write(dest.join(SOURCE_FILE), source.trim()).map_err(|e| e.to_string())?;
    Ok(dest)
}

/// Where an installed plugin came from, if it was installed from a source.
pub fn source_of(plugin_dir: &Path) -> Option<String> {
    std::fs::read_to_string(plugin_dir.join(SOURCE_FILE))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

// ----- community indexes ----------------------------------------------------

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub version: String,
    /// Git URL, archive URL, or a path (relative to a local index).
    pub source: String,
    /// Shown as tags: theme, icons, language, framework, snippets…
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub homepage: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexFile {
    #[serde(default)]
    plugin: Vec<IndexEntry>,
}

/// Parses an index; relative local sources are resolved from `base`.
pub fn parse_index(text: &str, base: Option<&Path>) -> Result<Vec<IndexEntry>, String> {
    let f: IndexFile = toml::from_str(text).map_err(|e| e.to_string())?;
    Ok(f.plugin
        .into_iter()
        .map(|mut e| {
            if let Some(b) = base
                && !is_url(&e.source)
                && !e.source.starts_with("git@")
                && Path::new(&e.source).is_relative()
            {
                e.source = b.join(&e.source).display().to_string();
            }
            e
        })
        .collect())
}

/// Reads an index from a URL (curl) or a file. Blocking.
pub fn fetch_index(location: &str) -> Result<Vec<IndexEntry>, String> {
    let location = location.trim();
    if is_url(location) {
        let mut cmd = Command::new("curl");
        cmd.args(["-fsSL", "--max-time", "30", location]);
        crate::tasks::no_window(&mut cmd);
        let out = cmd.output().map_err(|e| format!("cannot run curl: {e}"))?;
        if !out.status.success() {
            return Err(format!("{location}: download failed"));
        }
        parse_index(&String::from_utf8_lossy(&out.stdout), None)
            .map_err(|e| format!("{location}: {e}"))
    } else {
        let path = Path::new(location);
        let text = std::fs::read_to_string(path).map_err(|e| format!("{location}: {e}"))?;
        parse_index(&text, path.parent()).map_err(|e| format!("{location}: {e}"))
    }
}

// ----- new plugin scaffold --------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct Scaffold {
    pub theme: bool,
    pub icons: bool,
    pub language: bool,
    pub framework: bool,
    pub command: bool,
}

/// Writes a starter plugin; `theme_toml` is the current theme (renamed).
pub fn scaffold(dir: &Path, name: &str, s: Scaffold, theme_toml: &str) -> Result<PathBuf, String> {
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let w = |f: &str, text: &str| -> Result<(), String> {
        let p = dir.join(f);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, text).map_err(|e| e.to_string())
    };
    let mut m = format!(
        "# Phorge plugin. Reference: docs/PLUGINS.md\nname = \"{name}\"\ndescription = \"What it adds\"\nversion = \"0.1.0\"\nauthor = \"\"\nhomepage = \"\"\nlicense = \"MIT\"\n"
    );
    if s.theme {
        m.push_str("\n# Colour themes (pick them in Settings > Appearance).\nthemes = [\"themes/theme.toml\"]\n");
        w("themes/theme.toml", theme_toml)?;
    }
    if s.icons {
        m.push_str(
            "\n# A file icon pack (Settings > Appearance > File icons).\nicons = \"icons.toml\"\n",
        );
        w(
            "icons.toml",
            &format!(
                r##"name = "{name} icons"

# First match wins; unmatched files keep the built-in icons.
[[file]]
match = "*.php"
badge = "P"
color = "#777bb3"

[[file]]
match = "*.{{yml,yaml}}"
badge = "Y"
color = "#cb171e"

# A PNG (16 or 32 px) instead of a badge:
# [[file]]
# match = "Dockerfile"
# image = "icons/docker.png"

[[folder]]
match = "src"
color = "#4e8fd9"
"##
            ),
        )?;
    }
    if s.language {
        m.push_str(
            r##"
# A language: highlighting, Ctrl+/ comments and a file icon.
[[languages]]
name = "Example"
extensions = ["example"]
line_comment = "#"
block_comment = ["/*", "*/"]
keywords = ["if", "else", "for", "while", "return", "function"]
types = ["int", "string", "bool"]
constants = ["true", "false", "null"]
icon = { badge = "Ex", color = "#2f9ed8" }

# Its language server, if there is one:
# [[language_servers]]
# name = "Example LS"
# command = "example-language-server"
# args = ["--stdio"]
# extensions = ["example"]
"##,
        );
    }
    if s.framework {
        m.push_str(
            r##"
# A framework: detected by files or packages (any rule is enough).
[[frameworks]]
name = "Example Framework"
console = "php bin/console"
docs = "https://example.com/docs"
detect = { files = ["bin/console"], composer = ["vendor/framework"] }
"##,
        );
    }
    if s.command || s.framework {
        m.push_str(
            r##"
[[commands]]
id = "hello"
title = "Say hello"
run = "echo Hello from {file}"
output = "notify"
"##,
        );
        if s.framework {
            m.push_str("# Shown only in projects using this framework:\nframework = \"Example Framework\"\n");
        }
    }
    w("plugin.toml", &m)?;
    w(
        "README.md",
        &format!(
            "# {name}\n\nA Phorge plugin. Install it from this folder, a Git URL or a .zip in Plugins > Community.\n"
        ),
    )?;
    Ok(dir.join("plugin.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("phorge-pi-{name}-{}", std::process::id()));
        let _ = remove_tree(&d);
        d
    }

    #[test]
    fn keys_and_roots() {
        assert_eq!(plugin_key("Ruby & Rails!"), "ruby-rails");
        assert_eq!(plugin_key("  "), "plugin");
        let d = tmp("root");
        std::fs::create_dir_all(d.join("phorge-ruby-main")).unwrap();
        std::fs::write(d.join("phorge-ruby-main/plugin.toml"), "name='x'").unwrap();
        assert_eq!(find_plugin_root(&d), Some(d.join("phorge-ruby-main")));
        let _ = remove_tree(&d);
    }

    #[test]
    fn scaffold_review_install_update_uninstall() {
        let work = tmp("work");
        let plugins = tmp("plugins");
        let src = tmp("src");
        let all = Scaffold {
            theme: true,
            icons: true,
            language: true,
            framework: true,
            command: true,
        };
        let theme = toml::to_string(&phorge_config::builtin_themes().remove(0)).unwrap();
        scaffold(&src, "My Pack", all, &theme).unwrap();
        assert!(
            scaffold(&src, "My Pack", all, &theme).is_err(),
            "never overwrites"
        );

        // Stage from a folder, then review.
        let staged = stage(&src.display().to_string(), &work).unwrap();
        let m = read_staged(&staged).unwrap();
        assert_eq!(m.name, "My Pack");
        assert_eq!(m.languages[0].name, "Example");
        assert_eq!(m.frameworks[0].name, "Example Framework");
        assert_eq!(
            m.commands[0].framework.as_deref(),
            Some("Example Framework")
        );
        let k = kinds(&m);
        assert!(
            k.contains(&"Icons".to_owned()) && k.contains(&"Language: Example".to_owned()),
            "{k:?}"
        );
        let r = runs(&m);
        assert!(r.iter().any(|x| x.contains("echo Hello")), "{r:?}");
        assert!(r.iter().any(|x| x.contains("php bin/console")), "{r:?}");

        // Install, then reinstall over it (update).
        let key = plugin_key(&m.name);
        let dest = install(&staged, &plugins, &key, &src.display().to_string()).unwrap();
        assert!(dest.join("plugin.toml").is_file() && dest.join("icons.toml").is_file());
        assert_eq!(
            source_of(&dest).as_deref(),
            Some(&*src.display().to_string())
        );
        let (loaded, errors) = phorge_config::load_plugins(&plugins);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(loaded.len(), 1);
        let again = stage(&source_of(&dest).unwrap(), &work).unwrap();
        install(&again, &plugins, &key, &src.display().to_string()).unwrap();
        assert_eq!(phorge_config::load_plugins(&plugins).0.len(), 1);

        // A read-only file (like Git objects) does not block uninstall.
        let ro = dest.join("ro.txt");
        std::fs::write(&ro, "x").unwrap();
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm).unwrap();
        remove_tree(&dest).unwrap();
        assert!(!dest.exists());
        for d in [&work, &plugins, &src] {
            let _ = remove_tree(d);
        }
    }

    #[test]
    fn archives_and_bad_sources() {
        let work = tmp("arch");
        let src = tmp("arch-src");
        let top = src.join("phorge-x-main");
        scaffold(
            &top,
            "Zipped",
            Scaffold {
                language: true,
                ..Default::default()
            },
            "",
        )
        .unwrap();
        // A .zip with a top folder, made with the same tar as install.
        let zip = src.join("x.zip");
        let ok = Command::new(crate::deploy::tar_program())
            .arg("-a")
            .arg("-cf")
            .arg(&zip)
            .arg("-C")
            .arg(&src)
            .arg("phorge-x-main")
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            let staged = stage(&zip.display().to_string(), &work).unwrap();
            assert_eq!(read_staged(&staged).unwrap().name, "Zipped");
        }
        assert!(stage("", &work).is_err());
        assert!(
            stage("not a thing", &work)
                .unwrap_err()
                .contains("not a folder")
        );
        let empty = tmp("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(
            stage(&empty.display().to_string(), &work)
                .unwrap_err()
                .contains("plugin.toml")
        );
        for d in [&work, &src, &empty] {
            let _ = remove_tree(d);
        }
    }

    #[test]
    fn index_entries() {
        let text = r#"
[[plugin]]
name = "Ruby"
description = "Ruby and Rails"
version = "1.2.0"
source = "ruby"
kinds = ["language", "framework"]

[[plugin]]
name = "Remote"
source = "https://github.com/someone/phorge-remote.git"
"#;
        let base = Path::new("/idx");
        let e = parse_index(text, Some(base)).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].source, base.join("ruby").display().to_string());
        assert_eq!(e[1].source, "https://github.com/someone/phorge-remote.git");
        assert!(parse_index("[[plugin]]\nname = 1", None).is_err());
    }

    /// The example community plugins and their index stay valid.
    #[test]
    fn shipped_community_index() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../community");
        let (plugins, errors) = phorge_config::load_plugins(&dir.join("plugins"));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(plugins.len(), 4);
        let entries = fetch_index(&dir.join("index.toml").display().to_string()).unwrap();
        assert_eq!(entries.len(), 4);
        for e in &entries {
            let root = find_plugin_root(Path::new(&e.source)).expect(&e.source);
            let m = read_staged(&root).unwrap();
            assert_eq!(m.name, e.name);
            assert_eq!(m.version, e.version);
        }
        let ruby = plugins.iter().find(|p| p.key == "ruby").unwrap();
        let langs = crate::community::languages(std::slice::from_ref(ruby));
        let spans = phorge_syntax::GenericLang::new(langs[0].clone());
        assert!(spans.handles("Gemfile"));
        let (rules, errs) = crate::community::icon_rules(&plugins, "Vivid");
        assert!(errs.is_empty());
        assert!(rules.files.iter().any(|(p, _)| p == "Dockerfile"));
        assert!(
            rules.files.iter().any(|(p, _)| p == "*.rb"),
            "language icons too"
        );
    }
}
