//! Laravel and Symfony awareness: detection, navigation from strings
//! (views, templates, config keys, translations, env vars, classes),
//! routes and console commands.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;

use crossbeam_channel::Sender;
use serde_json::Value;

use crate::tasks::{TaskEvent, no_window};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framework {
    Laravel,
    Symfony,
    WordPress,
}

impl Framework {
    pub fn name(self) -> &'static str {
        match self {
            Self::Laravel => "Laravel",
            Self::Symfony => "Symfony",
            Self::WordPress => "WordPress",
        }
    }

    /// The console script, relative to the project root.
    pub fn console(self) -> &'static str {
        match self {
            Self::Laravel => "artisan",
            Self::Symfony => "bin/console",
            Self::WordPress => "wp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub method: String,
    pub uri: String,
    pub name: String,
    /// `Class@method`, `Class::method`, or `Closure`.
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleCommand {
    pub name: String,
    pub description: String,
}

/// Routes, and a note when they come from the fallback scan.
pub type RouteList = Result<(Vec<Route>, Option<String>), String>;

#[derive(Debug, Clone)]
pub enum FrameworkResult {
    Routes(RouteList),
    /// A plugin framework's routes, by framework name.
    PluginRoutes(
        String,
        Result<Vec<crate::plugin_routes::PluginRoute>, String>,
    ),
    Commands(Result<Vec<ConsoleCommand>, String>),
    Models(Vec<Model>),
    Services(Result<Vec<Service>, String>),
    Hooks(Vec<Hook>),
}

/// An Eloquent model found in `app/Models` (or `app/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    pub class: String,
    pub file: PathBuf,
    pub table: String,
    /// (method, relation kind, related class).
    pub relations: Vec<(String, String, String)>,
}

/// A Symfony container service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub id: String,
    pub class: String,
    pub public: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookUse {
    /// `add_action` / `add_filter`.
    Registers,
    /// `do_action` / `apply_filters`.
    Fires,
}

/// One WordPress hook call site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub name: String,
    pub kind: HookUse,
    /// `action` or `filter`.
    pub filter: bool,
    pub file: PathBuf,
    /// 1-based.
    pub line: usize,
    /// The callback (for registrations), as written.
    pub callback: String,
}

/// A place to open: a file and an optional text to find in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub needle: Option<String>,
}

fn composer_json(root: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(root.join("composer.json")).ok()?).ok()
}

pub fn detect(root: &Path) -> Option<Framework> {
    let json = composer_json(root);
    let requires = |pkg: &str| {
        json.as_ref()
            .is_some_and(|j| j["require"].get(pkg).is_some() || j["require-dev"].get(pkg).is_some())
    };
    if root.join("artisan").is_file() || requires("laravel/framework") {
        Some(Framework::Laravel)
    } else if root.join("bin").join("console").is_file() || requires("symfony/framework-bundle") {
        Some(Framework::Symfony)
    } else if is_wordpress(root) {
        Some(Framework::WordPress)
    } else {
        None
    }
}

/// A class's file through the project's PSR-4 autoload map.
pub fn resolve_class(root: &Path, class: &str) -> Option<PathBuf> {
    let class = class.trim_start_matches('\\');
    let json = composer_json(root)?;
    let mut best: Option<(usize, PathBuf)> = None;
    for section in ["autoload", "autoload-dev"] {
        let Some(map) = json[section]["psr-4"].as_object() else {
            continue;
        };
        for (prefix, dirs) in map {
            if !class.starts_with(prefix.as_str())
                || best.as_ref().is_some_and(|(n, _)| *n > prefix.len())
            {
                continue;
            }
            let rest = class[prefix.len()..].replace('\\', "/") + ".php";
            let dirs: Vec<&str> = match dirs {
                Value::String(s) => vec![s.as_str()],
                Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                _ => Vec::new(),
            };
            for d in dirs {
                let p = root.join(d).join(&rest);
                if p.is_file() {
                    best = Some((prefix.len(), p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// The namespace a class in `file` should have, from the PSR-4 map.
pub fn namespace_for(root: &Path, file: &Path) -> Option<String> {
    let json = composer_json(root)?;
    let dir = file.parent()?;
    let mut best: Option<(usize, String)> = None;
    for section in ["autoload", "autoload-dev"] {
        let Some(map) = json[section]["psr-4"].as_object() else {
            continue;
        };
        for (prefix, dirs) in map {
            let dirs: Vec<&str> = match dirs {
                Value::String(s) => vec![s.as_str()],
                Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                _ => Vec::new(),
            };
            for d in dirs {
                let base = root.join(d.trim_end_matches('/'));
                let Ok(rest) = dir.strip_prefix(&base) else {
                    continue;
                };
                let depth = base.components().count();
                if best.as_ref().is_some_and(|(n, _)| *n >= depth) {
                    continue;
                }
                let mut ns = prefix.trim_end_matches('\\').to_owned();
                for part in rest.components() {
                    ns.push('\\');
                    ns.push_str(&part.as_os_str().to_string_lossy());
                }
                best = Some((depth, ns));
            }
        }
    }
    best.map(|(_, ns)| ns)
}

/// The controller of a route action (`Class@method` / `Class::method`).
pub fn controller_target(root: &Path, action: &str) -> Option<Target> {
    let (class, method) = action
        .split_once('@')
        .or_else(|| action.split_once("::"))
        .unwrap_or((action, "__invoke"));
    let path = resolve_class(root, class)?;
    Some(Target {
        path,
        needle: Some(format!("function {method}")),
    })
}

/// The string literal around `byte` on its line: (content, text before it).
pub(crate) fn literal_at(text: &str, byte: usize) -> Option<(&str, &str)> {
    let byte = byte.min(text.len());
    let line_start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[byte..].find('\n').map_or(text.len(), |i| byte + i);
    let line = &text[line_start..line_end];
    let at = byte - line_start;
    // Walk the line's string literals and find the one containing `at`.
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let q = b[i];
        if q == b'\'' || q == b'"' {
            let open = i;
            i += 1;
            while i < b.len() && b[i] != q {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            let close = i.min(b.len());
            if open < at && at <= close {
                return Some((&line[open + 1..close], &line[..open]));
            }
        }
        i += 1;
    }
    None
}

/// Where Ctrl+click on a string should go, if it names a framework thing.
pub fn string_target(
    fw: Option<Framework>,
    root: &Path,
    text: &str,
    byte: usize,
) -> Option<Target> {
    let (lit, before) = literal_at(text, byte)?;
    let before = before.trim_end();
    let called = |f: &str| before.ends_with(f);
    let file = |p: PathBuf| {
        p.is_file().then_some(Target {
            path: p,
            needle: None,
        })
    };
    if lit.is_empty() || lit.len() > 200 {
        return None;
    }
    // Class names (`'App\\Models\\User'`, `Class@method` actions).
    if lit.contains('\\') && !lit.contains(' ') {
        let unescaped = lit.replace("\\\\", "\\");
        if unescaped.contains('@') || unescaped.contains("::") {
            return controller_target(root, &unescaped);
        }
        if let Some(p) = resolve_class(root, &unescaped) {
            return Some(Target {
                path: p,
                needle: None,
            });
        }
    }
    match fw {
        Some(Framework::Laravel) => {
            if called("route(") || called("to_route(") || called("->route(") {
                return route_target(root, lit);
            }
            if called("env(") {
                return file(root.join(".env")).map(|t| Target {
                    needle: Some(format!("{lit}=")),
                    ..t
                });
            }
            if called("config(") || called("Config::get(") {
                let (head, rest) = lit.split_once('.').unwrap_or((lit, ""));
                let key = rest.split('.').next().filter(|k| !k.is_empty());
                return file(root.join("config").join(format!("{head}.php"))).map(|t| Target {
                    needle: key.map(|k| format!("'{k}'")),
                    ..t
                });
            }
            if called("__(") || called("trans(") || called("@lang(") || called("trans_choice(") {
                let (group, rest) = lit.split_once('.')?;
                let key = rest.split('.').next().map(|k| format!("'{k}'"));
                for dir in [root.join("lang"), root.join("resources").join("lang")] {
                    for locale in ["en"].into_iter().map(String::from).chain(
                        std::fs::read_dir(&dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| e.file_name().to_string_lossy().into_owned()),
                    ) {
                        let p = dir.join(&locale).join(format!("{group}.php"));
                        if p.is_file() {
                            return Some(Target {
                                path: p,
                                needle: key,
                            });
                        }
                    }
                }
                return None;
            }
            // Views: view('a.b'), @include('a.b'), @extends, View::make…
            if !lit.contains(' ') && !lit.contains('/') && !lit.contains("::") {
                let rel = lit.replace('.', "/");
                let views = root.join("resources").join("views");
                for ext in [".blade.php", ".php"] {
                    if let Some(t) = file(views.join(format!("{rel}{ext}"))) {
                        return Some(t);
                    }
                }
            }
            None
        }
        Some(Framework::Symfony) => {
            if lit.ends_with(".twig") {
                let rel = lit.trim_start_matches('/');
                return file(root.join("templates").join(rel));
            }
            if called("getParameter(") || lit.starts_with('%') {
                let name = lit.trim_matches('%');
                return file(root.join("config").join("services.yaml")).map(|t| Target {
                    needle: Some(format!("{name}:")),
                    ..t
                });
            }
            None
        }
        Some(Framework::WordPress) | None => None,
    }
}

// ----- Laravel route names and models ---------------------------------------------

/// `route('users.index')`: the route's controller, else its definition.
fn route_target(root: &Path, name: &str) -> Option<Target> {
    let route = scan_laravel_routes(root)
        .into_iter()
        .find(|r| r.name == name)?;
    controller_target(root, &route.action).or_else(|| {
        let dir = std::fs::read_dir(root.join("routes")).ok()?;
        dir.flatten()
            .map(|e| e.path())
            .find(|p| {
                std::fs::read_to_string(p).is_ok_and(|t| t.contains(&format!("name('{name}')")))
            })
            .map(|path| Target {
                path,
                needle: Some(format!("name('{name}')")),
            })
    })
}

/// Laravel's default table name: snake_case plural of the class.
pub fn table_name(class: &str) -> String {
    let mut snake = String::new();
    for (i, c) in class.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                snake.push('_');
            }
            snake.extend(c.to_lowercase());
        } else {
            snake.push(c);
        }
    }
    let vowel = |c: char| "aeiou".contains(c);
    if let Some(stem) = snake
        .strip_suffix('y')
        .filter(|s| s.chars().last().is_some_and(|c| !vowel(c)))
    {
        format!("{stem}ies")
    } else if ["s", "x", "z", "ch", "sh"]
        .iter()
        .any(|e| snake.ends_with(e))
    {
        format!("{snake}es")
    } else {
        format!("{snake}s")
    }
}

/// Eloquent models: classes extending `Model` / `Authenticatable` under `app/`.
pub fn scan_models(root: &Path) -> Vec<Model> {
    let mut files = Vec::new();
    collect_php(&root.join("app"), &mut files, 4);
    let mut out: Vec<Model> = files
        .into_iter()
        .filter_map(|file| {
            let text = std::fs::read_to_string(&file).ok()?;
            let class_at = text.find("class ")?;
            let decl = &text[class_at
                ..text[class_at..]
                    .find('{')
                    .map_or(text.len(), |i| class_at + i)];
            if ![
                "extends Model",
                "extends Authenticatable",
                "extends Pivot",
                "extends \\Illuminate",
            ]
            .iter()
            .any(|e| decl.contains(e))
            {
                return None;
            }
            let class: String = decl[6..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let table = text
                .find("$table")
                .and_then(|i| {
                    quoted_strings(&text[i..text[i..].find(';').map_or(text.len(), |e| i + e)])
                        .first()
                        .map(|s| (*s).to_owned())
                })
                .unwrap_or_else(|| table_name(&class));
            let mut relations = Vec::new();
            for (i, _) in text.match_indices("return $this->") {
                let rest = &text[i + 14..];
                let kind: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
                if ![
                    "hasOne",
                    "hasMany",
                    "belongsTo",
                    "belongsToMany",
                    "morphTo",
                    "morphMany",
                    "morphOne",
                    "hasManyThrough",
                    "hasOneThrough",
                    "morphToMany",
                ]
                .contains(&kind.as_str())
                {
                    continue;
                }
                let related: String = rest[kind.len()..]
                    .trim_start_matches('(')
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '\\')
                    .collect();
                // The method this return belongs to.
                let method = text[..i]
                    .rfind("function ")
                    .map(|f| {
                        text[f + 9..]
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect()
                    })
                    .unwrap_or_default();
                relations.push((
                    method,
                    kind,
                    related.rsplit('\\').next().unwrap_or("").to_owned(),
                ));
            }
            Some(Model {
                class,
                file,
                table,
                relations,
            })
        })
        .collect();
    out.sort_by(|a, b| a.class.cmp(&b.class));
    out
}

fn collect_php(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth > 0
                && !p.file_name().is_some_and(|n| {
                    n == "vendor" || n == "node_modules" || n.to_string_lossy().starts_with('.')
                })
            {
                collect_php(&p, out, depth - 1);
            }
        } else if p.extension().is_some_and(|x| x == "php") {
            out.push(p);
        }
    }
}

pub fn load_models(tx: &Sender<TaskEvent>, root: PathBuf) {
    let tx = tx.clone();
    thread::spawn(move || {
        let _ = tx.send(TaskEvent::Framework(
            root.clone(),
            FrameworkResult::Models(scan_models(&root)),
        ));
    });
}

// ----- Symfony services ------------------------------------------------------------

pub fn parse_services(json: &str) -> Option<Vec<Service>> {
    let v: Value = serde_json::from_str(json_start(json)).ok()?;
    let mut out: Vec<Service> = v["definitions"]
        .as_object()?
        .iter()
        .map(|(id, d)| Service {
            id: id.clone(),
            class: d["class"].as_str().unwrap_or("").to_owned(),
            public: d["public"].as_bool().unwrap_or(false),
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Some(out)
}

pub fn load_services(
    tx: &Sender<TaskEvent>,
    root: PathBuf,
    php: String,
    interp: crate::interpreter::Interp,
) {
    let tx = tx.clone();
    thread::spawn(move || {
        let res = console_cmd(
            &root,
            &php,
            Framework::Symfony,
            &["debug:container", "--format=json"],
            &interp,
        )
        .and_then(|j| parse_services(&j).ok_or_else(|| "unreadable service list".to_owned()));
        let _ = tx.send(TaskEvent::Framework(
            root.clone(),
            FrameworkResult::Services(res),
        ));
    });
}

// ----- WordPress hooks -------------------------------------------------------------

/// A WordPress site, or a plugin / theme folder.
pub fn is_wordpress(root: &Path) -> bool {
    if root.join("wp-config.php").is_file()
        || root.join("wp-load.php").is_file()
        || root.join("wp-content").is_dir()
    {
        return true;
    }
    let header = |p: PathBuf, key: &str| {
        std::fs::read_to_string(p)
            .is_ok_and(|t| t.chars().take(4000).collect::<String>().contains(key))
    };
    if header(root.join("style.css"), "Theme Name:") {
        return true;
    }
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            e.path().extension().is_some_and(|x| x == "php") && header(e.path(), "Plugin Name:")
        })
}

const HOOK_FNS: [(&str, HookUse, bool); 8] = [
    ("add_action(", HookUse::Registers, false),
    ("add_filter(", HookUse::Registers, true),
    ("do_action(", HookUse::Fires, false),
    ("do_action_ref_array(", HookUse::Fires, false),
    ("apply_filters(", HookUse::Fires, true),
    ("apply_filters_ref_array(", HookUse::Fires, true),
    ("remove_action(", HookUse::Registers, false),
    ("remove_filter(", HookUse::Registers, true),
];

/// Hook call sites in one file (literal hook names only).
pub fn hooks_in(text: &str, file: &Path) -> Vec<Hook> {
    let mut out = Vec::new();
    for (fname, kind, filter) in HOOK_FNS {
        for (i, _) in text.match_indices(fname) {
            // Skip method calls and longer names (e.g. my_add_action().
            let prev = text[..i].chars().next_back();
            if prev.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '>' || c == ':') {
                continue;
            }
            let args = &text[i + fname.len()..];
            let args = &args[..args.find(';').unwrap_or(args.len()).min(400)];
            let trimmed = args.trim_start();
            if !trimmed.starts_with(['\'', '"']) {
                continue; // dynamic hook name
            }
            let Some(name) = quoted_strings(trimmed).first().map(|s| (*s).to_owned()) else {
                continue;
            };
            let callback = if kind == HookUse::Registers {
                let after = &trimmed[name.len() + 2..];
                after
                    .trim_start()
                    .trim_start_matches(',')
                    .trim()
                    .trim_end_matches(')')
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            } else {
                String::new()
            };
            let line = text[..i].matches('\n').count() + 1;
            out.push(Hook {
                name,
                kind,
                filter,
                file: file.to_path_buf(),
                line,
                callback,
            });
        }
    }
    out.sort_by_key(|h| h.line);
    out
}

pub fn load_hooks(tx: &Sender<TaskEvent>, root: PathBuf, files: Vec<PathBuf>) {
    let tx = tx.clone();
    thread::spawn(move || {
        let mut hooks: Vec<Hook> = files
            .iter()
            .filter(|p| p.starts_with(&root) && p.extension().is_some_and(|x| x == "php"))
            .filter_map(|p| Some(hooks_in(&std::fs::read_to_string(p).ok()?, p)))
            .flatten()
            .collect();
        hooks.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then(a.file.cmp(&b.file))
                .then(a.line.cmp(&b.line))
        });
        let _ = tx.send(TaskEvent::Framework(
            root.clone(),
            FrameworkResult::Hooks(hooks),
        ));
    });
}

/// A hook name under the caret inside a hook call, for "find usages".
pub fn hook_at(text: &str, byte: usize) -> Option<String> {
    let (lit, before) = literal_at(text, byte)?;
    let before = before.trim_end();
    HOOK_FNS
        .iter()
        .any(|(f, ..)| before.ends_with(f))
        .then(|| lit.to_owned())
}

// ----- routes and commands ----------------------------------------------------

fn console_cmd(
    root: &Path,
    php: &str,
    fw: Framework,
    args: &[&str],
    interp: &crate::interpreter::Interp,
) -> Result<String, String> {
    let script = root.join(fw.console());
    if !script.is_file() {
        return Err(format!("{} not found", fw.console()));
    }
    let mut all = vec![script.display().to_string()];
    all.extend(args.iter().map(|a| (*a).to_owned()));
    let mut cmd = interp.command(php, &all, root, &[], php);
    if interp.is_local() {
        cmd.envs(crate::apps::php_env(root, php));
        // Messages without colours, on lines wide enough not to be cut.
        cmd.env("NO_COLOR", "1").env("COLUMNS", "500");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("cannot run {php}: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() || stdout.trim_start().starts_with(['[', '{']) {
        Ok(stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "{} failed: {}",
            fw.console(),
            console_error(&err, &stdout)
        ))
    }
}

/// The reason in a failed console command's output, on one line, with what
/// to do about the usual ones.
fn console_error(stderr: &str, stdout: &str) -> String {
    static ANSI: std::sync::LazyLock<Option<regex::Regex>> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").ok());
    let text = format!("{stderr}\n{stdout}");
    let text = match &*ANSI {
        Some(re) => re.replace_all(&text, "").into_owned(),
        None => text,
    };
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter(|l| !l.contains("PHP Startup:") && !l.starts_with("PHP Warning:"))
        .collect();
    // Symfony and Laravel: "In File.php line 12:", then the message.
    let is_place = |l: &str| l.starts_with("In ") && l.contains(" line ") && l.ends_with(':');
    let msg = match lines.iter().position(|l| is_place(l)) {
        Some(i) => lines[i + 1..]
            .iter()
            .take_while(|l| !is_place(l))
            .take(4)
            .copied()
            .collect::<Vec<_>>()
            .join(" "),
        None => lines.first().copied().unwrap_or_default().to_owned(),
    };
    if msg.is_empty() {
        return "no message".into();
    }
    let hint = if msg.contains("could not find driver") {
        "\nThis PHP has no driver for the project's database: enable it in Languages & Drivers, or pick another PHP in the status bar."
    } else if msg.contains("onnection refused") || msg.contains("[08006]") {
        "\nThe project's database is not running: start it (Apps panel, if Docker Compose runs it), then press ⟳."
    } else {
        ""
    };
    format!("{msg}{hint}")
}

pub fn load_routes(
    tx: &Sender<TaskEvent>,
    root: PathBuf,
    php: String,
    fw: Framework,
    interp: crate::interpreter::Interp,
) {
    let tx = tx.clone();
    thread::spawn(move || {
        let res = match fw {
            Framework::Laravel => console_cmd(&root, &php, fw, &["route:list", "--json"], &interp)
                .and_then(|j| {
                    parse_laravel_routes(&j).ok_or_else(|| "unreadable route list".to_owned())
                }),
            Framework::Symfony => {
                console_cmd(&root, &php, fw, &["debug:router", "--format=json"], &interp).and_then(
                    |j| parse_symfony_routes(&j).ok_or_else(|| "unreadable route list".to_owned()),
                )
            }
            Framework::WordPress => Err("WordPress has no route list".to_owned()),
        };
        let res = match (res, fw) {
            (Ok(r), _) => Ok((r, None)),
            // No vendor/ or no database: read the route files instead.
            (Err(e), Framework::Laravel) => {
                let scanned = scan_laravel_routes(&root);
                if scanned.is_empty() {
                    Err(e)
                } else {
                    Ok((
                        scanned,
                        Some(format!("{e}; showing routes read from routes/*.php")),
                    ))
                }
            }
            (Err(e), _) => Err(e),
        };
        let _ = tx.send(TaskEvent::Framework(
            root.clone(),
            FrameworkResult::Routes(res),
        ));
    });
}

pub fn load_commands(
    tx: &Sender<TaskEvent>,
    root: PathBuf,
    php: String,
    fw: Framework,
    interp: crate::interpreter::Interp,
) {
    let tx = tx.clone();
    thread::spawn(move || {
        let res = console_cmd(&root, &php, fw, &["list", "--format=json"], &interp)
            .and_then(|j| parse_commands(&j).ok_or_else(|| "unreadable command list".to_owned()));
        let _ = tx.send(TaskEvent::Framework(
            root.clone(),
            FrameworkResult::Commands(res),
        ));
    });
}

fn json_start(s: &str) -> &str {
    s.find(['[', '{']).map_or(s, |i| &s[i..])
}

pub fn parse_laravel_routes(json: &str) -> Option<Vec<Route>> {
    let v: Value = serde_json::from_str(json_start(json)).ok()?;
    Some(
        v.as_array()?
            .iter()
            .map(|r| Route {
                method: r["method"].as_str().unwrap_or("").replace("|HEAD", ""),
                uri: r["uri"].as_str().unwrap_or("").to_owned(),
                name: r["name"].as_str().unwrap_or("").to_owned(),
                action: r["action"].as_str().unwrap_or("").to_owned(),
            })
            .collect(),
    )
}

pub fn parse_symfony_routes(json: &str) -> Option<Vec<Route>> {
    let v: Value = serde_json::from_str(json_start(json)).ok()?;
    let mut out: Vec<Route> = v
        .as_object()?
        .iter()
        .map(|(name, r)| Route {
            method: r["method"].as_str().unwrap_or("ANY").to_owned(),
            uri: r["path"].as_str().unwrap_or("").to_owned(),
            name: name.clone(),
            action: r["defaults"]["_controller"]
                .as_str()
                .unwrap_or("")
                .to_owned(),
        })
        .collect();
    out.sort_by(|a, b| a.uri.cmp(&b.uri));
    Some(out)
}

pub fn parse_commands(json: &str) -> Option<Vec<ConsoleCommand>> {
    let v: Value = serde_json::from_str(json_start(json)).ok()?;
    Some(
        v["commands"]
            .as_array()?
            .iter()
            .filter(|c| c["hidden"].as_bool() != Some(true))
            .map(|c| ConsoleCommand {
                name: c["name"].as_str().unwrap_or("").to_owned(),
                description: c["description"].as_str().unwrap_or("").to_owned(),
            })
            .filter(|c| !c.name.is_empty())
            .collect(),
    )
}

/// Best-effort routes from `routes/*.php` when artisan cannot run:
/// `Route::get('/uri', [Controller::class, 'method'])->name('x')`.
pub fn scan_laravel_routes(root: &Path) -> Vec<Route> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(root.join("routes")) else {
        return out;
    };
    let mut files: Vec<PathBuf> = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "php"))
        .collect();
    files.sort();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let uses = use_map(&text);
        let api = file.file_stem().is_some_and(|s| s == "api");
        for stmt in text.split(';') {
            let Some(at) = stmt.find("Route::") else {
                continue;
            };
            let s = &stmt[at + 7..];
            let method: String = s.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if ![
                "get", "post", "put", "patch", "delete", "options", "any", "view", "redirect",
            ]
            .contains(&method.as_str())
            {
                continue;
            }
            let quoted: Vec<&str> = quoted_strings(s);
            let Some(uri) = quoted.first() else { continue };
            let uri = if api {
                format!("api/{}", uri.trim_start_matches('/'))
            } else {
                (*uri).to_owned()
            };
            let action = s
                .find("::class")
                .map(|i| {
                    let class: String = s[..i]
                        .chars()
                        .rev()
                        .take_while(|c| c.is_alphanumeric() || *c == '\\' || *c == '_')
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    let class = uses
                        .iter()
                        .find(|(short, _)| *short == class)
                        .map_or(class.clone(), |(_, full)| full.clone());
                    let after = &s[i..];
                    let m = quoted_strings(after)
                        .first()
                        .map_or("__invoke".to_owned(), |m| (*m).to_owned());
                    format!("{class}@{m}")
                })
                .unwrap_or_else(|| {
                    if method == "view" {
                        format!("view {}", quoted.get(1).unwrap_or(&""))
                    } else {
                        "Closure".into()
                    }
                });
            let name = s
                .find("->name(")
                .and_then(|i| quoted_strings(&s[i..]).first().map(|n| (*n).to_owned()))
                .unwrap_or_default();
            out.push(Route {
                method: method.to_uppercase(),
                uri,
                name,
                action,
            });
        }
    }
    out
}

fn quoted_strings(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\'' || b[i] == b'"' {
            let q = b[i];
            let start = i + 1;
            i += 1;
            while i < b.len() && b[i] != q {
                i += 1;
            }
            out.push(&s[start..i.min(b.len())]);
        }
        i += 1;
    }
    out
}

/// `use A\B\C;` / `use A\B\C as D;` -> (short name, full name).
fn use_map(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("use ")?
                .strip_suffix(';')
                .map(str::trim)
        })
        .map(|u| match u.split_once(" as ") {
            Some((full, alias)) => (alias.trim().to_owned(), full.trim().to_owned()),
            None => (u.rsplit('\\').next().unwrap_or(u).to_owned(), u.to_owned()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> PathBuf {
        let root = {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::env::temp_dir().join(format!("phorge-fw-{}-{n}", std::process::id()))
        };
        let _ = std::fs::remove_dir_all(&root);
        for (p, text) in files {
            let path = root.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn laravel_navigation_and_routes() {
        let root = project(&[
            ("artisan", ""),
            (
                "composer.json",
                r#"{"require":{"laravel/framework":"^11"},"autoload":{"psr-4":{"App\\":"app/"}}}"#,
            ),
            (
                "app/Http/Controllers/UserController.php",
                "<?php class UserController { public function index() {} }",
            ),
            (
                "resources/views/users/index.blade.php",
                "@extends('layouts.app')",
            ),
            ("config/app.php", "<?php return ['name' => 'x'];"),
            ("lang/en/messages.php", "<?php return ['welcome' => 'Hi'];"),
            (
                "routes/web.php",
                "<?php\nuse App\\Http\\Controllers\\UserController;\nRoute::get('/users', [UserController::class, 'index'])->name('users.index');\nRoute::view('/about', 'about');\n",
            ),
        ]);
        assert_eq!(detect(&root), Some(Framework::Laravel));
        let fw = Some(Framework::Laravel);
        let t = "return view('users.index');";
        let target = string_target(fw, &root, t, 15).unwrap();
        assert!(
            target
                .path
                .ends_with("resources/views/users/index.blade.php")
        );
        let t = "config('app.name')";
        assert_eq!(
            string_target(fw, &root, t, 9).unwrap().needle.as_deref(),
            Some("'name'")
        );
        let t = "__('messages.welcome')";
        assert!(
            string_target(fw, &root, t, 6)
                .unwrap()
                .path
                .ends_with("lang/en/messages.php")
        );
        let t = "'App\\\\Http\\\\Controllers\\\\UserController@index'";
        let target = string_target(fw, &root, t, 5).unwrap();
        assert_eq!(target.needle.as_deref(), Some("function index"));
        assert_eq!(string_target(fw, &root, "view('missing')", 7), None);

        let ctrl = root.join("app/Http/Controllers/UserController.php");
        assert_eq!(
            namespace_for(&root, &ctrl).as_deref(),
            Some("App\\Http\\Controllers")
        );
        let routes = scan_laravel_routes(&root);
        assert_eq!(routes.len(), 2);
        assert_eq!(
            routes[0].action,
            "App\\Http\\Controllers\\UserController@index"
        );
        assert_eq!(routes[0].name, "users.index");
        assert!(controller_target(&root, &routes[0].action).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn models_routes_hooks_and_services() {
        assert_eq!(table_name("User"), "users");
        assert_eq!(table_name("BlogCategory"), "blog_categories");
        assert_eq!(table_name("Address"), "addresses");
        assert_eq!(table_name("Key"), "keys");
        let root = project(&[
            ("artisan", ""),
            (
                "composer.json",
                r#"{"autoload":{"psr-4":{"App\\":"app/"}}}"#,
            ),
            (
                "app/Models/User.php",
                "<?php\nnamespace App\\Models;\nclass User extends Authenticatable\n{\n    public function posts()\n    {\n        return $this->hasMany(Post::class);\n    }\n}\n",
            ),
            (
                "app/Models/Post.php",
                "<?php\nclass Post extends Model\n{\n    protected $table = 'blog_posts';\n    public function author() { return $this->belongsTo(\\App\\Models\\User::class, 'user_id'); }\n}\n",
            ),
            ("app/Services/Mailer.php", "<?php\nclass Mailer {}\n"),
            (
                "app/Http/Controllers/UserController.php",
                "<?php class UserController { public function index() {} }",
            ),
            (
                "routes/web.php",
                "<?php\nuse App\\Http\\Controllers\\UserController;\nRoute::get('/users', [UserController::class, 'index'])->name('users.index');\nRoute::get('/', fn () => 'hi')->name('home');\n",
            ),
        ]);
        let models = scan_models(&root);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].class, "Post");
        assert_eq!(models[0].table, "blog_posts");
        assert_eq!(
            models[0].relations,
            vec![(
                "author".to_owned(),
                "belongsTo".to_owned(),
                "User".to_owned()
            )]
        );
        assert_eq!(models[1].table, "users");
        assert_eq!(
            models[1].relations[0],
            ("posts".to_owned(), "hasMany".to_owned(), "Post".to_owned())
        );
        let fw = Some(Framework::Laravel);
        let t = "return redirect()->route('users.index');";
        assert_eq!(
            string_target(fw, &root, t, 30).unwrap().needle.as_deref(),
            Some("function index")
        );
        let t = "route('home')";
        let target = string_target(fw, &root, t, 8).unwrap();
        assert!(
            target.path.ends_with("web.php") && target.needle.as_deref() == Some("name('home')")
        );

        let text = "<?php\nadd_action('init', 'my_setup');\nadd_filter( \"the_title\", [$this, 'title'], 10, 2 );\n$x->add_action('no', 'x');\ndo_action('init');\ndo_action($dynamic);\napply_filters('the_title', $t);\n";
        let hooks = hooks_in(text, Path::new("p.php"));
        let names: Vec<(&str, HookUse, usize)> = hooks
            .iter()
            .map(|h| (h.name.as_str(), h.kind, h.line))
            .collect();
        assert_eq!(
            names,
            vec![
                ("init", HookUse::Registers, 2),
                ("the_title", HookUse::Registers, 3),
                ("init", HookUse::Fires, 5),
                ("the_title", HookUse::Fires, 7)
            ]
        );
        assert_eq!(hooks[0].callback, "'my_setup'");
        assert!(hooks[1].filter);
        assert_eq!(hook_at(text, 18), Some("init".to_owned()));
        assert_eq!(hook_at(text, 26), None);

        let s = parse_services(r#"{"definitions":{"b.svc":{"class":"App\\B","public":true},"a.svc":{"class":"App\\A","public":false}},"aliases":{}}"#).unwrap();
        assert_eq!(s[0].id, "a.svc");
        assert!(s[1].public);
        let _ = std::fs::remove_dir_all(&root);

        let wp = project(&[
            ("my-plugin.php", "<?php\n/**\n * Plugin Name: Demo\n */\n"),
            ("x/y.txt", ""),
        ]);
        assert_eq!(detect(&wp), Some(Framework::WordPress));
        let _ = std::fs::remove_dir_all(&wp);
    }

    #[test]
    fn console_errors_say_why() {
        let err = "PHP Warning:  PHP Startup: Unable to load 'x'\n\n\u{1b}[33mIn ExceptionConverter.php line 89:\u{1b}[39m\n\u{1b}[37;41m    \u{1b}[39;49m\n\u{1b}[37;41m  An exception occurred in the driver: could not find driver  \u{1b}[39;49m\n\nIn Exception.php line 24:\n  could not find driver\n";
        let m = console_error(err, "");
        assert!(
            m.starts_with("An exception occurred in the driver: could not find driver\n"),
            "{m:?}"
        );
        assert!(m.contains("Languages & Drivers"));
        let m = console_error(
            "In A.php line 1:\n  SQLSTATE[08006] Connection refused\n  Is it on?\n",
            "",
        );
        assert!(m.starts_with("SQLSTATE[08006] Connection refused Is it on?\n"));
        assert_eq!(
            console_error("", "Could not open input file\nx"),
            "Could not open input file"
        );
        assert_eq!(console_error("", ""), "no message");
    }

    #[test]
    fn symfony_and_parsers() {
        let root = project(&[
            ("bin/console", ""),
            ("templates/base.html.twig", ""),
            (
                "composer.json",
                r#"{"autoload":{"psr-4":{"App\\":"src/"}}}"#,
            ),
            ("src/Controller/HomeController.php", "<?php"),
        ]);
        assert_eq!(detect(&root), Some(Framework::Symfony));
        let t = "{% extends 'base.html.twig' %}";
        assert!(string_target(Some(Framework::Symfony), &root, t, 14).is_some());
        let r = parse_symfony_routes(r#"{"home":{"path":"/","method":"GET","defaults":{"_controller":"App\\Controller\\HomeController::index"}}}"#).unwrap();
        assert_eq!(r[0].action, "App\\Controller\\HomeController::index");
        assert!(
            controller_target(&root, &r[0].action)
                .unwrap()
                .path
                .ends_with("HomeController.php")
        );
        let r = parse_laravel_routes(
            r#"[{"method":"GET|HEAD","uri":"/","name":null,"action":"Closure"}]"#,
        )
        .unwrap();
        assert_eq!(r[0].method, "GET");
        let c = parse_commands(r#"{"commands":[{"name":"migrate","description":"Run","hidden":false},{"name":"_x","hidden":true}]}"#).unwrap();
        assert_eq!(c.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
