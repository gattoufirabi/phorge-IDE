//! Plugins: folders under `<config>/plugins/`, each with a `plugin.toml`
//! declaring commands that run external tools (formatters, linters,
//! generators…). Commands get placeholders such as `{file}` and
//! `{selection}`, can feed the selection or file to the tool's stdin, and
//! choose where the output goes. They show up in the palette, the Plugins
//! menu and the keymap, and can run on save.
//!
//! ```toml
//! name = "PHP CS Fixer"
//! [[commands]]
//! id = "fix"
//! title = "Fix current file"
//! run = "vendor/bin/php-cs-fixer fix {file} --quiet"
//! keybinding = "Ctrl+Alt+F"
//! output = "reload"
//! save_before = true
//!
//! [[on_save]]
//! pattern = "*.php"
//! command = "fix"
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginInput {
    #[default]
    None,
    /// The selection (or the whole file if nothing is selected).
    Selection,
    File,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginOutput {
    /// Shown in the Run panel.
    #[default]
    Panel,
    /// Replaces the selection (or the whole file if nothing is selected).
    ReplaceSelection,
    ReplaceFile,
    /// First line shown in the status bar.
    Notify,
    /// The tool changed the file on disk: reload it.
    Reload,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginCommand {
    pub id: String,
    pub title: String,
    /// Shell command line; placeholders: {file} {dir} {project} {line}
    /// {column} {selection} {word} {plugin}. Empty for a WebAssembly
    /// plugin's command, which the module handles.
    #[serde(default)]
    pub run: String,
    #[serde(default)]
    pub keybinding: Option<String>,
    #[serde(default)]
    pub input: PluginInput,
    #[serde(default)]
    pub output: PluginOutput,
    #[serde(default)]
    pub save_before: bool,
    /// Only offered for files matching this glob (e.g. `*.php`).
    #[serde(default)]
    pub files: Option<String>,
    /// Only offered when this framework (one a plugin defines in
    /// `[[frameworks]]`) is detected in the project.
    #[serde(default)]
    pub framework: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveHook {
    pub pattern: String,
    pub command: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Community metadata, shown in the Plugin Manager.
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub commands: Vec<PluginCommand>,
    #[serde(default)]
    pub on_save: Vec<SaveHook>,
    /// A WebAssembly module (`.wasm`, or `.wat` text) in the plugin folder
    /// that handles commands without `run` and renders panels.
    #[serde(default)]
    pub wasm: Option<String>,
    #[serde(default)]
    pub panels: Vec<PanelDef>,
    /// Color themes (TOML files in the plugin folder, like user themes).
    #[serde(default)]
    pub themes: Vec<String>,
    /// Live-template files (TOML, like `templates.toml`).
    #[serde(default)]
    pub templates: Vec<String>,
    /// Language servers for other file types.
    #[serde(default)]
    pub language_servers: Vec<crate::LanguageServer>,
    /// A file / folder icon pack (TOML file in the plugin folder).
    #[serde(default)]
    pub icons: Option<String>,
    /// Languages: highlighting, comments and an optional file icon.
    #[serde(default)]
    pub languages: Vec<LanguageDef>,
    /// Frameworks: detection rules; commands can be tied to one.
    #[serde(default)]
    pub frameworks: Vec<FrameworkDef>,
}

/// A language highlighted by keywords (no grammar needed).
///
/// ```toml
/// [[languages]]
/// name = "Ruby"
/// extensions = ["rb", "rake"]
/// file_names = ["Gemfile", "Rakefile"]
/// line_comment = "#"
/// block_comment = ["=begin", "=end"]
/// keywords = ["def", "end", "class", "module", "if", "else", "do"]
/// constants = ["true", "false", "nil"]
/// icon = { badge = "Rb", color = "#cc342d" }
/// ```
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageDef {
    pub name: String,
    /// Without the dot.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Exact file names (`Gemfile`).
    #[serde(default)]
    pub file_names: Vec<String>,
    #[serde(default)]
    pub line_comment: String,
    /// `["/*", "*/"]`.
    #[serde(default)]
    pub block_comment: Vec<String>,
    /// String delimiters; default `"` and `'`.
    #[serde(default = "default_quotes")]
    pub strings: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default)]
    pub constants: Vec<String>,
    #[serde(default = "yes")]
    pub case_sensitive: bool,
    #[serde(default)]
    pub icon: Option<IconStyle>,
}

fn default_quotes() -> Vec<String> {
    vec!["\"".into(), "'".into()]
}

fn yes() -> bool {
    true
}

/// How a framework is recognised in a project; any rule is enough.
///
/// ```toml
/// [[frameworks]]
/// name = "Rails"
/// console = "bin/rails"
/// docs = "https://guides.rubyonrails.org"
/// detect = { files = ["bin/rails", "config/application.rb"] }
/// ```
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameworkDef {
    pub name: String,
    #[serde(default)]
    pub detect: Detect,
    /// A console command prefix (`php bin/cake`): the framework view
    /// offers a box to run `<console> <arguments>` in the terminal.
    #[serde(default)]
    pub console: String,
    #[serde(default)]
    pub docs: String,
    /// Where the app runs, for exported API docs (`http://localhost:8080`).
    #[serde(default)]
    pub base_url: String,
    /// How to find the HTTP routes: source scans and / or commands.
    #[serde(default)]
    pub routes: Vec<RouteSource>,
}

/// A way to list routes: a regex over source files (`files`) or over the
/// output of a command (`run`). Capture groups give the parts.
///
/// ```toml
/// [[frameworks.routes]]
/// files = "*.go"
/// pattern = '\.(GET|POST|PUT|PATCH|DELETE)\(\s*"([^"]+)"\s*,\s*([\w.]+)'
/// method = 1        # a group number, or fixed text such as "GET"
/// path = 2
/// handler = 3       # optional, like `name`
/// ```
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteSource {
    /// File-name glob of the sources to scan (`*.go`, `*.{js,ts}`).
    #[serde(default)]
    pub files: String,
    /// A command whose output lists the routes (run in the project root).
    #[serde(default)]
    pub run: String,
    pub pattern: String,
    #[serde(default)]
    pub method: RouteField,
    pub path: usize,
    #[serde(default)]
    pub name: usize,
    #[serde(default)]
    pub handler: usize,
    /// Prepended to every path found (`/api`).
    #[serde(default)]
    pub prefix: String,
    /// Route groups: a regex whose groups 1, 2 and 3 are the new
    /// variable, the parent variable and the prefix, like Gin's
    /// `api := r.Group("/api")`. Routes on `api` then get `/api`.
    #[serde(default)]
    pub group: String,
    /// The capture group holding the receiver of a route (`api` in
    /// `api.GET(…)`), to apply the group prefixes.
    #[serde(default)]
    pub receiver: usize,
}

/// A capture group number, or fixed text.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum RouteField {
    Group(usize),
    Text(String),
}

impl Default for RouteField {
    fn default() -> Self {
        Self::Text("GET".into())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Detect {
    /// Paths relative to the project root that must exist.
    #[serde(default)]
    pub files: Vec<String>,
    /// Packages in composer.json (require / require-dev).
    #[serde(default)]
    pub composer: Vec<String>,
    /// Packages in package.json (dependencies / devDependencies).
    #[serde(default)]
    pub npm: Vec<String>,
    /// Packages in requirements*.txt / pyproject.toml.
    #[serde(default)]
    pub pip: Vec<String>,
    /// Modules required in go.mod.
    #[serde(default)]
    pub go: Vec<String>,
    /// Gems in Gemfile.
    #[serde(default)]
    pub gem: Vec<String>,
    /// Crates in Cargo.toml ([dependencies], [dev-dependencies],
    /// [workspace.dependencies]).
    #[serde(default)]
    pub cargo: Vec<String>,
}

impl Detect {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
            && self.composer.is_empty()
            && self.npm.is_empty()
            && self.pip.is_empty()
            && self.go.is_empty()
            && self.gem.is_empty()
            && self.cargo.is_empty()
    }
}

/// A file icon: a letter badge on a colour, or a PNG image.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IconStyle {
    /// One or two characters.
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub color: Option<crate::Color>,
    /// Badge text colour (default white).
    #[serde(default)]
    pub text: Option<crate::Color>,
    /// A PNG file in the plugin folder (wins over the badge).
    #[serde(default)]
    pub image: Option<String>,
}

/// An icon pack file (`icons = "icons.toml"`).
///
/// ```toml
/// name = "Vivid icons"
/// [[file]]
/// match = "*.vue"
/// badge = "V"
/// color = "#41b883"
/// [[folder]]
/// match = "components"
/// color = "#4e8fd9"
/// ```
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IconPack {
    pub name: String,
    #[serde(default)]
    pub file: Vec<FileIconRule>,
    #[serde(default)]
    pub folder: Vec<FolderIconRule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileIconRule {
    /// Glob on the file name (`*.vue`, `Dockerfile`, `*.{yml,yaml}`).
    #[serde(rename = "match")]
    pub pattern: String,
    #[serde(default)]
    pub badge: String,
    #[serde(default)]
    pub color: Option<crate::Color>,
    #[serde(default)]
    pub text: Option<crate::Color>,
    #[serde(default)]
    pub image: Option<String>,
}

impl FileIconRule {
    pub fn style(&self) -> IconStyle {
        IconStyle {
            badge: self.badge.clone(),
            color: self.color,
            text: self.text,
            image: self.image.clone(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderIconRule {
    #[serde(rename = "match")]
    pub pattern: String,
    pub color: crate::Color,
}

pub fn load_icon_pack(path: &Path) -> Result<IconPack, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// A tool-window tab drawn by a WebAssembly plugin.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelDef {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct Plugin {
    /// Folder name, used in command ids.
    pub key: String,
    pub dir: PathBuf,
    pub manifest: PluginManifest,
}

impl Plugin {
    /// Global command id: `plugin.<folder>.<command>`.
    pub fn command_id(&self, cmd: &PluginCommand) -> String {
        format!("plugin.{}.{}", self.key, cmd.id)
    }

    pub fn command(&self, id: &str) -> Option<&PluginCommand> {
        self.manifest.commands.iter().find(|c| c.id == id)
    }
}

/// Loads every `*/plugin.toml` under `dir`; bad manifests are reported,
/// not fatal.
pub fn load_plugins(dir: &Path) -> (Vec<Plugin>, Vec<String>) {
    let (mut plugins, mut errors) = (Vec::new(), Vec::new());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (plugins, errors);
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for d in dirs {
        let file = d.join("plugin.toml");
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        match toml::from_str::<PluginManifest>(&text) {
            Ok(manifest) => {
                let key = d
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                for f in manifest.themes.iter().chain(&manifest.templates) {
                    if !d.join(f).is_file() {
                        errors.push(format!(
                            "{}: `{f}` not found in the plugin folder",
                            file.display()
                        ));
                    }
                }
                if manifest.wasm.is_none()
                    && let Some(c) = manifest.commands.iter().find(|c| c.run.trim().is_empty())
                {
                    errors.push(format!(
                        "{}: command `{}` has no `run` (and no `wasm` module)",
                        file.display(),
                        c.id
                    ));
                }
                if let Some(icons) = &manifest.icons {
                    match load_icon_pack(&d.join(icons)) {
                        Ok(pack) => {
                            for img in pack.file.iter().filter_map(|r| r.image.as_ref()) {
                                if !d.join(img).is_file() {
                                    errors.push(format!(
                                        "{}: icon `{img}` not found",
                                        file.display()
                                    ));
                                }
                            }
                        }
                        Err(e) => errors.push(e),
                    }
                }
                for l in &manifest.languages {
                    if l.extensions.is_empty() && l.file_names.is_empty() {
                        errors.push(format!(
                            "{}: language `{}` has no extensions or file_names",
                            file.display(),
                            l.name
                        ));
                    }
                }
                for f in &manifest.frameworks {
                    for r in &f.routes {
                        if r.files.trim().is_empty() == r.run.trim().is_empty() {
                            errors.push(format!(
                                "{}: a route source of `{}` needs either `files` or `run`",
                                file.display(),
                                f.name
                            ));
                        }
                    }
                    if f.detect.is_empty() {
                        errors.push(format!(
                            "{}: framework `{}` has no detect rule",
                            file.display(),
                            f.name
                        ));
                    }
                }
                if !manifest.panels.is_empty() && manifest.wasm.is_none() {
                    errors.push(format!("{}: panels need a `wasm` module", file.display()));
                }
                for hook in &manifest.on_save {
                    if !manifest.commands.iter().any(|c| c.id == hook.command) {
                        errors.push(format!(
                            "{}: on_save refers to unknown command `{}`",
                            file.display(),
                            hook.command
                        ));
                    }
                }
                plugins.push(Plugin {
                    key,
                    dir: d,
                    manifest,
                });
            }
            Err(e) => errors.push(format!("{}: {e}", file.display())),
        }
    }
    (plugins, errors)
}

/// Minimal glob for file names: `*` matches any run of characters.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    // `*.{js,ts}`: any of the alternatives.
    if let (Some(open), Some(close)) = (pattern.find('{'), pattern.find('}'))
        && open < close
    {
        let (head, tail) = (&pattern[..open], &pattern[close + 1..]);
        return pattern[open + 1..close]
            .split(',')
            .any(|alt| glob_match(&format!("{head}{}{tail}", alt.trim()), name));
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern.eq_ignore_ascii_case(name);
    }
    let name_l = name.to_ascii_lowercase();
    let mut rest = name_l.as_str();
    for (i, part) in parts.iter().enumerate() {
        let part = part.to_ascii_lowercase();
        if i == 0 {
            let Some(r) = rest.strip_prefix(&part) else {
                return false;
            };
            rest = r;
        } else if i == parts.len() - 1 {
            return rest.ends_with(&part);
        } else if let Some(at) = rest.find(&part) {
            rest = &rest[at + part.len()..];
        } else {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_manifests_and_reports_errors() {
        let dir = std::env::temp_dir().join(format!("phorge-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fixer")).unwrap();
        std::fs::create_dir_all(dir.join("broken")).unwrap();
        std::fs::write(
            dir.join("fixer/plugin.toml"),
            r#"name = "Fixer"
[[commands]]
id = "fix"
title = "Fix file"
run = "fixer {file}"
output = "reload"
[[on_save]]
pattern = "*.php"
command = "fix"
"#,
        )
        .unwrap();
        std::fs::write(dir.join("broken/plugin.toml"), "name = 1").unwrap();
        let (plugins, errors) = load_plugins(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(plugins.len(), 1);
        assert_eq!(errors.len(), 1);
        let p = &plugins[0];
        assert_eq!(p.command_id(&p.manifest.commands[0]), "plugin.fixer.fix");
        assert_eq!(p.manifest.commands[0].output, PluginOutput::Reload);
    }

    #[test]
    fn bundled_plugins_are_valid() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let (plugins, errors) = load_plugins(&dir);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(plugins.len(), 8);
        let mut themes = 0;
        for p in &plugins {
            for t in &p.manifest.themes {
                crate::load_theme_file(&p.dir.join(t)).expect("theme parses");
                themes += 1;
            }
            for t in &p.manifest.templates {
                let mut all = Vec::new();
                assert_eq!(
                    crate::templates::extend_templates(&mut all, &p.dir.join(t)),
                    None
                );
                assert!(all.len() >= 10, "{t}");
            }
        }
        assert_eq!(themes, 10);
        assert!(glob_match("*.{js,tsx}", "Page.TSX") && !glob_match("*.{js,tsx}", "a.ts"));
    }

    #[test]
    fn shipped_examples_are_valid() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins");
        let (plugins, errors) = load_plugins(&dir);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(plugins.len(), 4);
        for p in &plugins {
            for c in &p.manifest.commands {
                if let Some(k) = &c.keybinding {
                    k.parse::<crate::Shortcut>().expect("valid keybinding");
                }
            }
        }
    }

    #[test]
    fn globs() {
        assert!(glob_match("*.php", "User.PHP"));
        assert!(glob_match("*.blade.php", "a.blade.php"));
        assert!(!glob_match("*.blade.php", "a.php"));
        assert!(glob_match("composer.json", "composer.json"));
        assert!(glob_match("test*.php", "testUser.php"));
    }
}
