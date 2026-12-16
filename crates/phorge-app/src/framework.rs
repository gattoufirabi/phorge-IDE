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
}

impl Framework {
    pub fn name(self) -> &'static str {
        match self {
            Self::Laravel => "Laravel",
            Self::Symfony => "Symfony",
        }
    }

    /// The console script, relative to the project root.
    pub fn console(self) -> &'static str {
        match self {
            Self::Laravel => "artisan",
            Self::Symfony => "bin/console",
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
    Commands(Result<Vec<ConsoleCommand>, String>),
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
fn literal_at(text: &str, byte: usize) -> Option<(&str, &str)> {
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
        None => None,
    }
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
        let msg = err
            .lines()
            .chain(stdout.lines())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("failed");
        Err(format!("{} failed: {msg}", fw.console()))
    }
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
        let _ = tx.send(TaskEvent::Framework(FrameworkResult::Routes(res)));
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
        let _ = tx.send(TaskEvent::Framework(FrameworkResult::Commands(res)));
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
        let root =
            std::env::temp_dir().join(format!("phorge-fw-{}-{}", std::process::id(), files.len()));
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
